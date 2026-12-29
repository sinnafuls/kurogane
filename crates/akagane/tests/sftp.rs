//! The daemon's SFTP server against a fake panel, with russh and OpenSSH as clients. Needs
//! root, Docker and `sftp`: `cargo test -p akagane --test sftp`.

#[allow(dead_code)]
mod support;

use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    os::unix::fs::{PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    process::{Command as Process, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use kurogane_proto::v1::{
    BackupPlace, BackupRequest, CreateBackup, Install, PanelMessage, ServerSpec, ServerState,
    SftpAccess, backup_request, command::Action, node_message, panel_message,
};
use russh::{
    ChannelMsg,
    client::{self, Handle},
    keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate},
};
use russh_sftp::{
    client::{RawSftpSession, error::Error as SftpError},
    protocol::{FileAttributes, OpenFlags, Packet, SftpHandle, StatusCode},
};
use support::*;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpSocket, TcpStream},
};
use uuid::Uuid;

const READ: &str = "files.read";
const WRITE: &str = "files.write";

#[derive(Default)]
struct State {
    /// What each username and password lets in: server and credential.
    accounts: HashMap<(String, String), (Uuid, String)>,
    permissions: HashMap<String, Vec<&'static str>>,
    /// What each username and public key lets in.
    keys: HashMap<(String, Vec<u8>), (Uuid, String)>,
    /// Every key that was asked about, and whether as proved.
    keys_asked: Vec<(Vec<u8>, bool)>,
    revoked: HashSet<String>,
    silent: bool,
    logins: usize,
    renewals: usize,
}

/// What the panel would answer about SFTP.
#[derive(Clone, Default)]
struct Panel(Arc<Mutex<State>>);

impl Panel {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().expect("lock")
    }

    fn account(&self, user: &str, server: Uuid, permissions: &[&'static str]) {
        let mut state = self.lock();
        let password = format!("pw-{user}");
        state
            .accounts
            .insert((user.to_owned(), password), (server, user.to_owned()));
        state
            .permissions
            .insert(user.to_owned(), permissions.to_vec());
    }

    /// `user` has to have an account already.
    fn key(&self, user: &str, key: &PrivateKey, server: Uuid) {
        let mut state = self.lock();
        let permissions = state.permissions[user].clone();
        let credential = format!("key-{user}");
        state.permissions.insert(credential.clone(), permissions);
        let public = key.public_key().to_bytes().expect("wire format");
        state
            .keys
            .insert((user.to_owned(), public), (server, credential));
    }

    fn attach(&self, rig: &Rig) {
        let panel = self.clone();
        rig.respond_with(Box::new(move |message| {
            let mut state = panel.lock();
            let (id, found) = match message.message.as_ref()? {
                node_message::Message::SftpLogin(login) => {
                    state.logins += 1;
                    let found = if login.public_key.is_empty() {
                        let key = (login.username.clone(), login.password.clone());
                        state.accounts.get(&key).cloned()
                    } else {
                        let asked = (login.public_key.clone(), login.key_proved);
                        state.keys_asked.push(asked);
                        let key = (login.username.clone(), login.public_key.clone());
                        let found = state.keys.get(&key).cloned();
                        // Until it is proved the answer says only whether it would do.
                        if !login.key_proved {
                            let access = SftpAccess {
                                id: login.id.clone(),
                                allowed: found.is_some(),
                                ..Default::default()
                            };
                            return Some(PanelMessage {
                                message: Some(panel_message::Message::SftpAccess(access)),
                            });
                        }
                        found
                    };
                    (login.id.clone(), found)
                }
                node_message::Message::SftpRenew(renew) => {
                    state.renewals += 1;
                    let server = Uuid::parse_str(&renew.server_id).ok()?;
                    (
                        renew.id.clone(),
                        Some((server, renew.credential_id.clone())),
                    )
                }
                _ => return None,
            };
            if state.silent {
                return None;
            }
            let found = found.filter(|(_, credential)| !state.revoked.contains(credential));
            let access = match found {
                Some((server, credential)) => SftpAccess {
                    id,
                    allowed: true,
                    server_id: server.to_string(),
                    permissions: state.permissions[&credential]
                        .iter()
                        .map(|p| (*p).to_owned())
                        .collect(),
                    credential_id: credential,
                },
                None => SftpAccess {
                    id,
                    ..Default::default()
                },
            };
            Some(PanelMessage {
                message: Some(panel_message::Message::SftpAccess(access)),
            })
        }));
    }
}

struct Node {
    rig: Rig,
    panel: Panel,
    port: u16,
}

impl Node {
    /// A daemon that serves SFTP on `port`. Each test has its own.
    async fn start(name: &str, port: u16) -> Self {
        let mut rig = Rig::new(&format!("kg-m3-sftp-{name}")).await;
        let panel = Panel::default();
        panel.attach(&rig);
        rig.stop_daemon();
        rig.sftp_listen = format!("127.0.0.1:{port}");
        rig.env = vec![("RUST_LOG", "debug")];
        rig.start_daemon().await;
        Self { rig, panel, port }
    }

    /// A server with a directory, and an account for it named `user`.
    async fn server(&mut self, user: &str, permissions: &[&'static str]) -> Uuid {
        self.server_of(&spec("echo"), user, permissions).await
    }

    async fn server_of(
        &mut self,
        spec: &ServerSpec,
        user: &str,
        permissions: &[&'static str],
    ) -> Uuid {
        let server = self.rig.apply(spec).await;
        self.rig.state(server, ServerState::Created, 10).await;
        std::fs::create_dir_all(self.rig.server_dir(server)).expect("server directory");
        self.panel.account(user, server, permissions);
        server
    }

    async fn sftp(&self, user: &str) -> Sftp {
        let mut client = Client::connect(self.port).await;
        assert!(client.sign_in(user, &format!("pw-{user}")).await);
        Sftp::open(client).await
    }
}

/// Remembers the host key it was shown, and why the server ended the connection.
struct Trust {
    host_key: Arc<Mutex<String>>,
    told: Arc<Mutex<Option<russh::Disconnect>>>,
}

impl client::Handler for Trust {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        *self.host_key.lock().expect("lock") = key.fingerprint(HashAlg::Sha256).to_string();
        Ok(true)
    }

    async fn disconnected(
        &mut self,
        reason: client::DisconnectReason<Self::Error>,
    ) -> Result<(), Self::Error> {
        match reason {
            client::DisconnectReason::ReceivedDisconnect(info) => {
                *self.told.lock().expect("lock") = Some(info.reason_code);
                Ok(())
            }
            client::DisconnectReason::Error(error) => Err(error),
        }
    }
}

struct Client {
    ssh: Handle<Trust>,
    host_key: Arc<Mutex<String>>,
    told: Arc<Mutex<Option<russh::Disconnect>>>,
}

impl Client {
    async fn connect(port: u16) -> Self {
        let host_key = Arc::new(Mutex::new(String::new()));
        let told = Arc::default();
        let trust = Trust {
            host_key: host_key.clone(),
            told: Arc::clone(&told),
        };
        let ssh = client::connect(Arc::default(), ("127.0.0.1", port), trust)
            .await
            .expect("connect");
        Self {
            ssh,
            host_key,
            told,
        }
    }

    async fn sign_in(&mut self, user: &str, password: &str) -> bool {
        self.ssh
            .authenticate_password(user, password)
            .await
            .expect("authentication runs")
            .success()
    }

    async fn channel(&self) -> russh::Channel<client::Msg> {
        self.ssh.channel_open_session().await.expect("channel")
    }

    /// A channel that the `sftp` subsystem has taken.
    async fn subsystem(&self) -> russh::Channel<client::Msg> {
        let mut channel = self.channel().await;
        channel.request_subsystem(true, "sftp").await.expect("ask");
        assert!(accepted(&mut channel).await, "no sftp subsystem");
        channel
    }
}

async fn accepted(channel: &mut russh::Channel<client::Msg>) -> bool {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), channel.wait()).await {
            Ok(Some(ChannelMsg::Success)) => return true,
            Ok(Some(ChannelMsg::Failure)) => return false,
            Ok(Some(_)) => {}
            other => panic!("no answer: {other:?}"),
        }
    }
}

struct Sftp {
    client: Client,
    raw: RawSftpSession,
}

impl std::ops::Deref for Sftp {
    type Target = RawSftpSession;

    fn deref(&self) -> &RawSftpSession {
        &self.raw
    }
}

impl Sftp {
    async fn open(client: Client) -> Self {
        let raw = RawSftpSession::new(client.subsystem().await.into_stream());
        raw.init().await.expect("init");
        Self { client, raw }
    }

    async fn put(&self, path: &str, data: &[u8]) -> Result<(), SftpError> {
        let handle = self
            .open_file(
                path,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
            )
            .await?;
        for (n, chunk) in data.chunks(32 * 1024).enumerate() {
            let offset = (n * 32 * 1024) as u64;
            self.raw
                .write(handle.clone(), offset, chunk.to_vec())
                .await?;
        }
        self.raw.close(handle.clone()).await?;
        Ok(())
    }

    async fn get(&self, path: &str) -> Result<Vec<u8>, SftpError> {
        let handle = self.open_file(path, OpenFlags::READ).await?;
        let mut data = Vec::new();
        loop {
            match self
                .raw
                .read(handle.clone(), data.len() as u64, 32 * 1024)
                .await
            {
                Ok(more) => data.extend(more.data),
                Err(error) if code(&error) == Some(StatusCode::Eof) => break,
                Err(error) => return Err(error),
            }
        }
        self.raw.close(handle.clone()).await?;
        Ok(data)
    }

    async fn open_file(&self, path: &str, flags: OpenFlags) -> Result<SftpHandle, SftpError> {
        let opened = self.raw.open(path, flags, FileAttributes::empty()).await?;
        Ok(opened.handle)
    }

    async fn names(&self, path: &str) -> Result<Vec<String>, SftpError> {
        let handle = self.raw.opendir(path).await?.handle;
        let mut names = Vec::new();
        loop {
            match self.raw.readdir(handle.clone()).await {
                Ok(batch) => {
                    assert!(batch.files.len() <= 100, "an unbounded batch");
                    names.extend(batch.files.into_iter().map(|f| f.filename));
                }
                Err(error) if code(&error) == Some(StatusCode::Eof) => break,
                Err(error) => return Err(error),
            }
        }
        self.raw.close(handle).await?;
        names.sort();
        Ok(names)
    }
}

fn code(error: &SftpError) -> Option<StatusCode> {
    match error {
        SftpError::Status(status) => Some(status.status_code),
        _ => None,
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T, SftpError>, wanted: StatusCode) {
    match result {
        Err(error) if code(&error) == Some(wanted) => {}
        other => panic!("wanted {wanted}, got {other:?}"),
    }
}

fn empty() -> FileAttributes {
    FileAttributes::empty()
}

fn sized(size: u64) -> FileAttributes {
    FileAttributes {
        size: Some(size),
        ..empty()
    }
}

/// OpenSSH's client, running `batch`. Returns whether it worked, and what it printed.
async fn openssh(node: &Node, user: &str, directory: &Path, batch: &str) -> (bool, String) {
    let askpass = directory.join("askpass");
    std::fs::write(&askpass, "#!/bin/sh\necho \"$SFTP_PASSWORD\"\n").expect("askpass");
    std::fs::set_permissions(&askpass, std::fs::Permissions::from_mode(0o700)).expect("mode");
    let commands = directory.join("batch");
    std::fs::write(&commands, batch).expect("batch");
    let mut sftp = Process::new("sftp");
    sftp.current_dir(directory)
        .env("SSH_ASKPASS", askpass)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("SFTP_PASSWORD", format!("pw-{user}"))
        .args(["-P", &node.port.to_string()])
        .args(["-o", "BatchMode=no"])
        .args(["-o", "StrictHostKeyChecking=no"])
        .args(["-o", "UserKnownHostsFile=/dev/null"])
        .args(["-o", "PubkeyAuthentication=no"])
        .args(["-o", "NumberOfPasswordPrompts=1"])
        .arg("-b")
        .arg(commands)
        .arg(format!("{user}@127.0.0.1"))
        .stdin(Stdio::null());
    // The fake panel runs on this runtime, so the wait must not block it.
    let out = tokio::task::spawn_blocking(move || sftp.output().expect("sftp"))
        .await
        .expect("join");
    let log = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&log).into_owned(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_panel_lets_in_and_the_host_key_stays() {
    let mut node = Node::start("signin", 20220).await;
    node.server("ada", &[READ]).await;
    node.panel.account("stray", new_id(), &[READ]);
    // No password may be logged, however much is.
    node.rig.stop_daemon();
    node.rig.env = vec![("RUST_LOG", "trace")];
    node.rig.start_daemon().await;
    let offered = node.rig.hellos.last().and_then(|h| h.sftp.clone());
    let offered = offered.expect("SFTP is offered");
    assert_eq!(offered.port, u32::from(node.port));

    let key = node.rig.data.join("sftp_host_key");
    let mode = std::fs::metadata(&key).expect("host key").permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);

    let mut client = Client::connect(node.port).await;
    assert_eq!(
        *client.host_key.lock().expect("lock"),
        offered.host_key_fingerprint
    );
    // A wrong password can be followed by the right one.
    assert!(!client.sign_in("ada", "not-it-secret").await);
    assert!(client.sign_in("ada", "pw-ada").await);

    // A server that this node does not hold.
    let mut client = Client::connect(node.port).await;
    assert!(!client.sign_in("stray", "pw-stray").await);

    // Neither a name nor a password that is too long reaches the panel.
    let asked = node.panel.lock().logins;
    let mut client = Client::connect(node.port).await;
    assert!(!client.sign_in(&"n".repeat(65), "pw").await);
    assert!(!client.sign_in("ada", &"p".repeat(129)).await);
    assert_eq!(node.panel.lock().logins, asked);

    // Six attempts, and then the connection ends.
    let mut client = Client::connect(node.port).await;
    for _ in 0..6 {
        assert!(!client.sign_in("ada", "wrong-secret").await);
    }
    let seventh = client.ssh.authenticate_password("ada", "pw-ada").await;
    assert!(!seventh.is_ok_and(|result| result.success()));

    // A panel that does not answer.
    node.panel.lock().silent = true;
    let mut client = Client::connect(node.port).await;
    let started = Instant::now();
    assert!(!client.sign_in("ada", "pw-ada").await);
    let waited = started.elapsed();
    assert!(
        (Duration::from_secs(9)..Duration::from_secs(15)).contains(&waited),
        "{waited:?}"
    );

    // Disconnected while a sign-in waits, and afterwards.
    let asked = node.panel.lock().logins;
    let mut client = Client::connect(node.port).await;
    let started = Instant::now();
    let waiting = tokio::spawn(async move { client.sign_in("ada", "pw-ada").await });
    while node.panel.lock().logins == asked {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    node.rig.hang_up();
    assert!(!waiting.await.expect("join"));
    assert!(started.elapsed() < Duration::from_secs(8));
    node.panel.lock().silent = false;
    let mut client = Client::connect(node.port).await;
    assert!(!client.sign_in("ada", "pw-ada").await);
    assert_eq!(node.panel.lock().logins, asked + 1);
    node.rig.come_back();

    node.rig.stop_daemon();
    node.rig.start_daemon().await;
    let again = node.rig.hellos.last().and_then(|h| h.sftp.clone());
    assert_eq!(again, Some(offered.clone()));

    let log = node.rig.log();
    assert!(log.contains("SFTP sign-in"));
    for secret in ["pw-ada", "pw-stray", "not-it-secret", "wrong-secret"] {
        assert!(!log.contains(secret), "{secret} is in the log");
    }

    // A key that cannot be read is left alone, and there is no SFTP until it is gone.
    node.rig.stop_daemon();
    std::fs::write(&key, "not a key").expect("spoil the key");
    node.rig.start_daemon().await;
    assert_eq!(node.rig.hellos.last().and_then(|h| h.sftp.clone()), None);
    assert!(node.rig.log().contains("there is no SFTP"));
    assert_eq!(std::fs::read(&key).expect("key"), b"not a key");
    node.rig.stop_daemon();
    std::fs::remove_file(&key).expect("remove the key");
    node.rig.start_daemon().await;
    let fresh = node.rig.hellos.last().and_then(|h| h.sftp.clone());
    let fresh = fresh.expect("SFTP is offered again");
    assert_ne!(
        Some(fresh.host_key_fingerprint),
        again.map(|a| a.host_key_fingerprint)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_port_in_use_is_tried_again() {
    let mut node = Node::start("port", 20221).await;
    node.rig.stop_daemon();
    let taken = std::net::TcpListener::bind("127.0.0.1:20221").expect("take the port");
    node.rig.start_daemon().await;
    assert_eq!(node.rig.hellos.last().and_then(|h| h.sftp.clone()), None);
    assert!(node.rig.log().contains("Address already in use"));
    drop(taken);
    node.rig
        .wait("Hello with SFTP", 30, |rig| {
            rig.hellos.last().is_some_and(|h| h.sftp.is_some())
        })
        .await;
    Client::connect(node.port).await;

    // And none at all when it is not wanted.
    node.rig.stop_daemon();
    node.rig.sftp_listen = String::new();
    node.rig.start_daemon().await;
    assert_eq!(node.rig.hellos.last().and_then(|h| h.sftp.clone()), None);
    assert!(TcpStream::connect("127.0.0.1:20221").await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_but_sftp_is_offered() {
    let mut node = Node::start("only", 20222).await;
    node.server("ada", &[READ, WRITE]).await;

    // Without a password there is no channel.
    let mut client = Client::connect(node.port).await;
    let none = client.ssh.authenticate_none("ada").await.expect("asks");
    assert!(!none.success());

    assert!(client.sign_in("ada", "pw-ada").await);
    let mut channel = client.channel().await;
    channel.exec(true, "id").await.expect("ask");
    assert!(!accepted(&mut channel).await, "exec");
    channel.request_shell(true).await.expect("ask");
    assert!(!accepted(&mut channel).await, "shell");
    channel
        .request_pty(true, "xterm", 80, 24, 0, 0, &[])
        .await
        .expect("ask");
    assert!(!accepted(&mut channel).await, "pty");
    channel.set_env(true, "LD_PRELOAD", "x").await.expect("ask");
    assert!(!accepted(&mut channel).await, "env");
    channel
        .request_x11(true, false, "MIT-MAGIC-COOKIE-1", "00", 0)
        .await
        .expect("ask");
    assert!(!accepted(&mut channel).await, "x11");
    channel.agent_forward(true).await.expect("ask");
    assert!(!accepted(&mut channel).await, "agent");
    channel
        .request_subsystem(true, "netconf")
        .await
        .expect("ask");
    assert!(!accepted(&mut channel).await, "another subsystem");

    let ssh = &client.ssh;
    assert!(
        ssh.channel_open_direct_tcpip("127.0.0.1", 22, "127.0.0.1", 1)
            .await
            .is_err()
    );
    assert!(
        ssh.channel_open_direct_streamlocal("/run/docker.sock")
            .await
            .is_err()
    );
    assert!(ssh.tcpip_forward("127.0.0.1", 20219).await.is_err());
    assert!(TcpStream::connect("127.0.0.1:20219").await.is_err());

    // Four channels, and no more.
    let mut client = Client::connect(node.port).await;
    assert!(client.sign_in("ada", "pw-ada").await);
    let mut open = Vec::new();
    for _ in 0..4 {
        open.push(client.subsystem().await);
    }
    assert!(client.ssh.channel_open_session().await.is_err());
}

/// What a session with some permissions may do. Everything it may not is `PermissionDenied`.
async fn check_operations(node: &Node, user: &str, server: Uuid, read: bool, write: bool) {
    let dir = node.rig.server_dir(server);
    std::fs::write(dir.join("there"), "content").expect("write");
    std::fs::create_dir_all(dir.join("folder")).expect("mkdir");
    let _ = std::fs::remove_file(dir.join("link"));
    symlink("there", dir.join("link")).expect("link");
    let sftp = node.sftp(user).await;
    let denied = StatusCode::PermissionDenied;
    let allowed = |yes: bool, result: Result<(), SftpError>, what: &str| match result {
        Ok(()) => assert!(yes, "{user} may {what}"),
        Err(error) => assert!(
            !yes && code(&error) == Some(denied),
            "{user} {what}: {error}"
        ),
    };

    // Always: without it a client cannot begin.
    sftp.realpath(".").await.expect("realpath");
    allowed(read, sftp.stat("there").await.map(drop), "stat");
    allowed(read, sftp.lstat("link").await.map(drop), "lstat");
    allowed(read, sftp.readlink("link").await.map(drop), "readlink");
    allowed(read, sftp.names("/").await.map(drop), "list");
    allowed(read, sftp.get("there").await.map(drop), "read");

    allowed(write, sftp.put("new", b"x").await, "write");
    allowed(write, sftp.mkdir("made", empty()).await.map(drop), "mkdir");
    allowed(write, sftp.rmdir("made").await.map(drop), "rmdir");
    allowed(
        write,
        sftp.rename("there", "moved").await.map(drop),
        "rename",
    );
    allowed(write, sftp.remove("new").await.map(drop), "remove");
    allowed(
        write,
        sftp.setstat(
            "folder",
            FileAttributes {
                permissions: Some(0o700),
                ..empty()
            },
        )
        .await
        .map(drop),
        "setstat",
    );
    let both = OpenFlags::READ | OpenFlags::WRITE | OpenFlags::CREATE;
    allowed(
        read && write,
        sftp.open_file("both", both).await.map(drop),
        "open to read and write",
    );
    if write {
        let handle = sftp.open_file("handled", OpenFlags::WRITE | OpenFlags::CREATE);
        let handle = handle.await.expect("open");
        sftp.fsetstat(handle.clone(), sized(3))
            .await
            .expect("fsetstat");
        allowed(read, sftp.fstat(handle.clone()).await.map(drop), "fstat");
        // A handle for writing does not read.
        refused(
            sftp.read(handle.clone(), 0, 1).await,
            if read { StatusCode::Failure } else { denied },
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_permission_allows_its_own_operations() {
    let mut node = Node::start("perms", 20223).await;
    let cases: [(&str, &[&str], bool, bool); 4] = [
        ("none", &["files.sftp"], false, false),
        ("reader", &["files.sftp", READ], true, false),
        ("writer", &["files.sftp", WRITE], false, true),
        ("both", &["files.sftp", READ, WRITE], true, true),
    ];
    for (user, permissions, read, write) in cases {
        let server = node.server(user, permissions).await;
        check_operations(&node, user, server, read, write).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_panel_takes_back_is_gone_within_seconds() {
    let mut node = Node::start("revoke", 20224).await;
    let server = node.server("ada", &[READ, WRITE]).await;
    node.panel.account("eve", server, &[READ, WRITE]);
    node.panel.account("bob", server, &[READ]);
    let sftp = node.sftp("ada").await;
    sftp.put("file", b"0123456789").await.expect("write");
    let writing = sftp
        .open_file("file", OpenFlags::READ | OpenFlags::WRITE)
        .await
        .expect("open");
    let listing = sftp.opendir("/").await.expect("opendir").handle;

    // A permission taken away holds for files that are open.
    node.panel
        .lock()
        .permissions
        .insert("ada".into(), vec![READ]);
    let started = Instant::now();
    while sftp.write(writing.clone(), 0, b"x".to_vec()).await.is_ok() {
        assert!(started.elapsed() < Duration::from_secs(10), "still writing");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    refused(
        sftp.fsetstat(writing.clone(), sized(0)).await,
        StatusCode::PermissionDenied,
    );
    sftp.read(writing.clone(), 0, 4).await.expect("still reads");
    node.panel.lock().permissions.insert("ada".into(), vec![]);
    let started = Instant::now();
    while sftp.read(writing.clone(), 0, 4).await.is_ok() {
        assert!(started.elapsed() < Duration::from_secs(10), "still reading");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    refused(sftp.readdir(listing).await, StatusCode::PermissionDenied);

    // Suspension, a new password and lost access all look like this to the daemon.
    let other = node.sftp("bob").await;
    node.panel.lock().revoked.insert("ada".into());
    let started = Instant::now();
    while !sftp.client.ssh.is_closed() {
        assert!(started.elapsed() < Duration::from_secs(10), "not ended");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    println!("a refused session ended after {:?}", started.elapsed());
    // Nobody else's.
    other.stat("file").await.expect("goes on");

    // A panel that goes quiet, or away, is waited for 30 seconds.
    let quiet = node.sftp("eve").await;
    let started = Instant::now();
    node.rig.hang_up();
    tokio::time::sleep(Duration::from_secs(20)).await;
    other.stat("file").await.expect("goes on without the panel");
    while !(other.client.ssh.is_closed() && quiet.client.ssh.is_closed()) {
        assert!(started.elapsed() < Duration::from_secs(40), "not ended");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    println!(
        "without the panel sessions ended after {:?}",
        started.elapsed()
    );
    assert!(started.elapsed() > Duration::from_secs(22));
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_leads_out_of_the_server() {
    let mut node = Node::start("escape", 20225).await;
    let server = node.server("ada", &[READ, WRITE]).await;
    let dir = node.rig.server_dir(server);
    let outside = node.rig.data.join("outside");
    std::fs::create_dir_all(&outside).expect("mkdir");
    std::fs::write(outside.join("secret"), "SECRET").expect("write");
    std::fs::create_dir_all(dir.join("inner")).expect("mkdir");
    std::fs::write(dir.join("inner/secret"), "mine").expect("write");
    symlink(&outside, dir.join("absolute")).expect("link");
    symlink("../../outside", dir.join("relative")).expect("link");
    symlink("../../outside/secret", dir.join("file")).expect("link");
    symlink("../../outside/missing", dir.join("dangling")).expect("link");
    symlink("inner/secret", dir.join("within")).expect("link");
    let sftp = node.sftp("ada").await;
    // What changing the mode or the times of anything out there would show.
    let stamp = |path: &Path| {
        use std::os::unix::fs::MetadataExt as _;
        let meta = std::fs::metadata(path).expect("there");
        (meta.mode(), meta.mtime(), meta.atime())
    };
    let secret = stamp(&outside.join("secret"));
    let folder = stamp(&outside);
    let mode = || FileAttributes {
        permissions: Some(0o777),
        ..empty()
    };
    let times = || FileAttributes {
        atime: Some(1_000_000),
        mtime: Some(1_000_000),
        ..empty()
    };

    for path in ["..", "../../outside/secret", "/inner/../../outside/secret"] {
        refused(sftp.stat(path).await, StatusCode::Failure);
        refused(sftp.put(path, b"x").await, StatusCode::Failure);
    }
    // An absolute path starts at the server, not at the node.
    refused(sftp.stat("/etc/passwd").await, StatusCode::NoSuchFile);
    let up = sftp.realpath("/../../../..").await.expect("realpath");
    assert_eq!(up.files[0].filename, "/");

    for path in ["file", "absolute/secret", "relative/secret", "dangling"] {
        refused(sftp.get(path).await, StatusCode::NoSuchFile);
        refused(sftp.stat(path).await, StatusCode::NoSuchFile);
        refused(sftp.put(path, b"x").await, StatusCode::NoSuchFile);
        for attributes in [sized(0), mode(), times()] {
            refused(sftp.setstat(path, attributes).await, StatusCode::NoSuchFile);
        }
        // And there is no handle to change them through.
        refused(
            sftp.open_file(path, OpenFlags::WRITE).await,
            StatusCode::NoSuchFile,
        );
    }
    for path in ["absolute", "relative"] {
        refused(sftp.opendir(path).await, StatusCode::NoSuchFile);
        for attributes in [mode(), times()] {
            refused(sftp.setstat(path, attributes).await, StatusCode::NoSuchFile);
        }
        refused(sftp.readlink(path).await, StatusCode::NoSuchFile);
        refused(
            sftp.rename("inner/secret", format!("{path}/taken")).await,
            StatusCode::NoSuchFile,
        );
        let resolved = sftp.realpath(path).await.expect("realpath");
        assert_eq!(resolved.files[0].filename, format!("/{path}"));
    }
    refused(sftp.readlink("file").await, StatusCode::NoSuchFile);
    let inside = sftp.readlink("within").await.expect("readlink");
    assert_eq!(inside.files[0].filename, "/inner/secret");
    assert_eq!(sftp.get("within").await.expect("read"), b"mine");
    refused(
        sftp.symlink("made", "/etc").await,
        StatusCode::OpUnsupported,
    );
    for extension in ["posix-rename@openssh.com", "hardlink@openssh.com"] {
        match sftp.extended(extension, Vec::new()).await {
            Ok(Packet::Status(status)) => {
                assert_eq!(status.status_code, StatusCode::OpUnsupported);
            }
            other => panic!("{extension}: {other:?}"),
        }
    }
    // A link itself can be listed and removed.
    let listed = sftp.names("/").await.expect("list");
    assert!(listed.contains(&"absolute".to_owned()));
    sftp.remove("absolute").await.expect("remove the link");

    // A game server that swaps a directory for a link while it is being used.
    std::fs::create_dir(dir.join("swap")).expect("mkdir");
    std::fs::write(dir.join("swap/secret"), "mine").expect("write");
    let stop = Arc::new(AtomicBool::new(false));
    let swapping = std::thread::spawn({
        let (stop, dir, outside) = (stop.clone(), dir.clone(), outside.clone());
        move || {
            let mut swaps = 0u32;
            while !stop.load(Ordering::Relaxed) {
                let _ = std::fs::rename(dir.join("swap"), dir.join("aside"));
                let _ = symlink(&outside, dir.join("swap"));
                std::thread::yield_now();
                let _ = std::fs::remove_file(dir.join("swap"));
                let _ = std::fs::rename(dir.join("aside"), dir.join("swap"));
                std::thread::yield_now();
                swaps += 1;
            }
            swaps
        }
    });
    let mut reached = 0;
    let mut changed = 0;
    for _ in 0..500 {
        if let Ok(data) = sftp.get("swap/secret").await {
            assert_eq!(data, b"mine");
            reached += 1;
        }
        let _ = sftp.put("swap/planted", b"x").await;
        let _ = sftp.put("swap/secret", b"mine").await;
        for attributes in [sized(4), mode(), times()] {
            let _ = sftp.setstat("swap/secret", attributes).await;
        }
        for path in ["swap", "swap/."] {
            let _ = sftp.setstat(path, mode()).await;
            let _ = sftp.setstat(path, times()).await;
        }
        if let Ok(handle) = sftp.open_file("swap/secret", OpenFlags::WRITE).await {
            for attributes in [sized(4), mode(), times()] {
                if sftp.fsetstat(handle.clone(), attributes).await.is_ok() {
                    changed += 1;
                }
            }
            sftp.close(handle).await.expect("close");
        }
        let _ = sftp.rename("swap/planted", "swap/moved").await;
        let _ = sftp.remove("swap/moved").await;
        if let Ok(names) = sftp.names("swap").await {
            assert!(!names.iter().any(|n| n == "outside"), "{names:?}");
        }
    }
    stop.store(true, Ordering::Relaxed);
    let swaps = swapping.join().expect("join");
    println!("{reached} of 500 reads and {changed} changes got through {swaps} swaps");
    assert!(reached > 0 && changed > 0);
    assert_eq!(stamp(&outside.join("secret")), secret);
    let now = stamp(&outside);
    assert_eq!((now.0, now.1), (folder.0, folder.1));
    let left: Vec<_> = std::fs::read_dir(&outside)
        .expect("outside")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(left, ["secret"]);
    assert_eq!(
        std::fs::read_to_string(outside.join("secret")).expect("read"),
        "SECRET"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_disk_limit_and_a_busy_server_stop_changes() {
    let mut node = Node::start("full", 20226).await;
    let mut small = spec("echo");
    small.limits.as_mut().expect("limits").disk_bytes = MIB;
    let server = node.server_of(&small, "ada", &[READ, WRITE]).await;
    let sftp = node.sftp("ada").await;
    sftp.put("fits", &vec![1; 512 * 1024]).await.expect("fits");
    let full = sftp.put("more", &vec![1; 700 * 1024]).await;
    let message = full.expect_err("over the limit").to_string();
    assert!(message.contains("disk limit"), "{message}");
    // A hole takes no space, and filling it is counted like any other write.
    sftp.setstat("fits", sized(10 * MIB)).await.expect("a hole");
    let handle = sftp
        .open_file("fits", OpenFlags::WRITE)
        .await
        .expect("open");
    let mut filled = 0;
    let stopped = loop {
        assert!(filled < 2 * MIB, "the hole took more than the limit");
        let offset = 512 * 1024 + filled;
        match sftp.write(handle.clone(), offset, vec![1; 32 * 1024]).await {
            Ok(_) => filled += 32 * 1024,
            Err(error) => break error,
        }
    };
    assert!(stopped.to_string().contains("disk limit"), "{stopped}");
    let size = std::fs::metadata(node.rig.server_dir(server).join("more"))
        .expect("there")
        .len();
    assert!(size <= 512 * 1024, "{size}");
    sftp.remove("fits").await.expect("removing makes room");
    sftp.put("again", &vec![1; 256 * 1024]).await.expect("room");

    let mut slow = spec("echo");
    slow.install.as_mut().expect("install").script = "sleep 25".into();
    let server = node.server_of(&slow, "bea", &[READ, WRITE]).await;
    let sftp = node.sftp("bea").await;
    sftp.put("kept", b"before").await.expect("write");
    let handle = sftp
        .open_file("kept", OpenFlags::WRITE)
        .await
        .expect("open");
    node.rig.accept(server, Action::Install(Install {})).await;
    node.rig.state(server, ServerState::Installing, 10).await;
    for result in [
        sftp.write(handle.clone(), 0, b"after".to_vec())
            .await
            .map(drop),
        sftp.put("new", b"x").await,
        sftp.mkdir("new", empty()).await.map(drop),
        sftp.remove("kept").await.map(drop),
        sftp.rename("kept", "moved").await.map(drop),
        sftp.setstat("kept", sized(0)).await.map(drop),
    ] {
        let message = result.expect_err("busy").to_string();
        assert!(message.contains("being installed"), "{message}");
    }
    assert_eq!(sftp.get("kept").await.expect("reads go on"), b"before");
    node.rig.state(server, ServerState::Offline, 90).await;
    sftp.put("new", b"x").await.expect("writes again");
}

/// A connection from a loopback address of its own, up to the server's greeting.
async fn from(address: u8, port: u16) -> Option<TcpStream> {
    between([127, 0, 0, address].into(), [127, 0, 0, 1].into(), port).await
}

/// A connection from `source` to `destination`, both of this machine.
async fn between(source: IpAddr, destination: IpAddr, port: u16) -> Option<TcpStream> {
    let socket = match source {
        IpAddr::V4(_) => TcpSocket::new_v4(),
        IpAddr::V6(_) => TcpSocket::new_v6(),
    }
    .expect("socket");
    socket.bind(SocketAddr::new(source, 0)).expect("bind");
    let server = SocketAddr::new(destination, port);
    let mut stream = socket.connect(server).await.expect("connect");
    let mut greeting = [0; 16];
    match stream.read(&mut greeting).await {
        Ok(read) if read > 0 => Some(stream),
        _ => None,
    }
}

/// Waits until the server closes it.
async fn closed(mut stream: TcpStream) {
    let mut rest = [0; 4096];
    while stream.read(&mut rest).await.is_ok_and(|read| read > 0) {}
}

#[tokio::test(flavor = "multi_thread")]
async fn connections_that_do_not_sign_in_are_limited() {
    let mut node = Node::start("limits", 20227).await;
    node.server("ada", &[READ, WRITE]).await;
    let signed_in = node.sftp("ada").await;

    let started = Instant::now();
    let mut waiting = Vec::new();
    for _ in 0..10 {
        waiting.push(from(2, node.port).await.expect("within the limit"));
    }
    assert!(from(2, node.port).await.is_none(), "an eleventh from one");
    // Five more addresses of ten and one of four fill the 64, which the signed-in one is
    // not among.
    for address in 3..8 {
        for _ in 0..10 {
            waiting.push(from(address, node.port).await.expect("within the limit"));
        }
    }
    for _ in 0..4 {
        waiting.push(from(8, node.port).await.expect("within the limit"));
    }
    assert!(from(9, node.port).await.is_none(), "a 65th");
    signed_in.stat("/").await.expect("goes on");

    // Thirty seconds to sign in.
    for stream in waiting {
        tokio::time::timeout(Duration::from_secs(40), closed(stream))
            .await
            .expect("closed");
    }
    let took = started.elapsed();
    assert!(took > Duration::from_secs(28), "{took:?}");
    from(2, node.port).await.expect("the places are free again");
    signed_in.stat("/").await.expect("signed in, so not timed");

    // Open handles, over all channels of a connection.
    signed_in.put("file", b"x").await.expect("write");
    let second = RawSftpSession::new(signed_in.client.subsystem().await.into_stream());
    second.init().await.expect("init");
    let mut held = Vec::new();
    for _ in 0..100 {
        let handle = signed_in.open_file("file", OpenFlags::READ);
        held.push(handle.await.expect("open"));
    }
    refused(second.opendir("/").await, StatusCode::Failure);
    let over = signed_in.open_file("over", OpenFlags::WRITE | OpenFlags::CREATE);
    refused(over.await, StatusCode::Failure);
    signed_in
        .close(held.pop().expect("one"))
        .await
        .expect("close");
    second.opendir("/").await.expect("room again");
    refused(signed_in.stat("over").await, StatusCode::NoSuchFile);
}

/// One SFTP packet.
fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut packet = u32::try_from(body.len() + 1)
        .expect("fits")
        .to_be_bytes()
        .to_vec();
    packet.push(kind);
    packet.extend(body);
    packet
}

fn string(text: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(text.len())
        .expect("fits")
        .to_be_bytes()
        .to_vec();
    out.extend(text);
    out
}

/// A request's ID followed by its fields.
fn request(id: u32, fields: &[&[u8]]) -> Vec<u8> {
    let mut body = id.to_be_bytes().to_vec();
    fields.iter().for_each(|field| body.extend(*field));
    body
}

async fn reply(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> Option<(u8, Vec<u8>)> {
    let read = async {
        let length = stream.read_u32().await.ok()?;
        let mut packet = vec![0; length as usize];
        stream.read_exact(&mut packet).await.ok()?;
        Some((packet[0], packet.split_off(1)))
    };
    tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .expect("a reply or the end")
}

/// The ID and code of a STATUS.
fn status(reply: Option<(u8, Vec<u8>)>) -> (u32, u32) {
    let (kind, body) = reply.expect("a reply");
    assert_eq!(kind, 101, "{body:?}");
    let number = |at: usize| u32::from_be_bytes(body[at..at + 4].try_into().expect("four"));
    (number(0), number(4))
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_packets_are_answered_or_end_the_channel_and_nothing_else() {
    const INIT: u8 = 1;
    const CLOSE: u8 = 4;
    const READDIR: u8 = 12;
    const OPENDIR: u8 = 11;
    let mut node = Node::start("hostile", 20228).await;
    node.server("ada", &[READ, WRITE]).await;
    let healthy = node.sftp("ada").await;
    healthy
        .put("big", &vec![7; 4 * 1024 * 1024])
        .await
        .expect("write");
    let version = 3u32.to_be_bytes();
    let raw = async || {
        let mut stream = healthy.client.subsystem().await.into_stream();
        stream
            .write_all(&packet(INIT, &version))
            .await
            .expect("send");
        assert_eq!(reply(&mut stream).await.expect("version").0, 2);
        stream
    };

    // Answered, and the channel goes on.
    let mut stream = raw().await;
    for (sent, id, code) in [
        (packet(99, &request(1, &[])), 1, 8),
        (packet(5, &request(2, &[&[0]])), 2, 5),
        (
            packet(3, &request(3, &[&u32::MAX.to_be_bytes(), b"a"])),
            3,
            5,
        ),
        (packet(CLOSE, &request(4, &[&string(b"nonsense")])), 4, 4),
        (
            packet(READDIR, &request(5, &[&string(&[0, 0, 0, 9])])),
            5,
            4,
        ),
    ] {
        stream.write_all(&sent).await.expect("send");
        assert_eq!(status(reply(&mut stream).await), (id, code));
    }
    // A handle that was closed, and one of another channel.
    stream
        .write_all(&packet(OPENDIR, &request(6, &[&string(b"/")])))
        .await
        .expect("send");
    let (kind, body) = reply(&mut stream).await.expect("handle");
    assert_eq!(kind, 102);
    let handle = &body[4..];
    let mut other = raw().await;
    other
        .write_all(&packet(READDIR, &request(7, &[handle])))
        .await
        .expect("send");
    assert_eq!(status(reply(&mut other).await), (7, 4));
    for (id, code) in [(8, 0), (9, 4)] {
        stream
            .write_all(&packet(CLOSE, &request(id, &[handle])))
            .await
            .expect("send");
        assert_eq!(status(reply(&mut stream).await), (id, code));
    }
    stream
        .write_all(&packet(READDIR, &request(10, &[handle])))
        .await
        .expect("send");
    assert_eq!(status(reply(&mut stream).await), (10, 4));

    // These end the channel: what follows cannot be trusted.
    let mut second_init = raw().await;
    second_init
        .write_all(&packet(INIT, &version))
        .await
        .expect("send");
    assert!(reply(&mut second_init).await.is_none());
    for bytes in [
        u32::MAX.to_be_bytes().to_vec(),
        (10 * 1024 * 1024u32).to_be_bytes().to_vec(),
        0u32.to_be_bytes().to_vec(),
    ] {
        let mut stream = raw().await;
        stream.write_all(&bytes).await.expect("send");
        assert!(reply(&mut stream).await.is_none(), "{bytes:?}");
    }
    // A request before INIT.
    let mut early = healthy.client.subsystem().await.into_stream();
    early
        .write_all(&packet(OPENDIR, &request(1, &[&string(b"/")])))
        .await
        .expect("send");
    assert!(reply(&mut early).await.is_none());
    // Truncated: the length says more than ever comes.
    let mut stream = raw().await;
    stream.write_all(&[0, 0, 1, 0, 3]).await.expect("send");
    stream.shutdown().await.expect("eof");
    assert!(reply(&mut stream).await.is_none());

    // A flood of large reads whose answers are never taken.
    let mut flood = raw().await;
    flood
        .write_all(&packet(
            3,
            &request(1, &[&string(b"big"), &1u32.to_be_bytes(), &[0; 4]]),
        ))
        .await
        .expect("send");
    let (kind, body) = reply(&mut flood).await.expect("handle");
    assert_eq!(kind, 102);
    let handle = body[4..].to_vec();
    let sent = tokio::spawn(async move {
        for id in 0..200_000u32 {
            let read = packet(
                5,
                &request(id, &[&handle, &[0; 8], &(1u32 << 20).to_be_bytes()]),
            );
            if flood.write_all(&read).await.is_err() {
                break;
            }
        }
        flood
    });
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(!sent.is_finished(), "the daemon took in every request");
    let status = std::fs::read_to_string(format!("/proc/{}/status", node.rig.daemon_pid()));
    let peak: u64 = status
        .expect("status")
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|l| l.split_whitespace().next()?.parse().ok())
        .expect("peak");
    println!("peak memory under a flood: {peak} KiB");
    assert!(peak < 150 * 1024, "{peak} KiB");
    healthy.stat("big").await.expect("others are not held up");
    assert_eq!(
        healthy.get("big").await.expect("read").len(),
        4 * 1024 * 1024
    );
    sent.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn openssh_can_do_its_work() {
    let mut node = Node::start("openssh", 20229).await;
    let server = node.server("ada", &[READ, WRITE]).await;
    let dir = node.rig.server_dir(server);
    let local = tempfile::tempdir().expect("tempdir");
    let data: Vec<u8> = (0..3_000_000u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(local.path().join("up"), &data).expect("write");
    std::fs::set_permissions(
        local.path().join("up"),
        std::fs::Permissions::from_mode(0o750),
    )
    .expect("mode");
    std::fs::create_dir_all(local.path().join("tree/deeper")).expect("mkdir");
    std::fs::write(local.path().join("tree/deeper/leaf"), "leaf").expect("write");

    let (ok, log) = openssh(
        &node,
        "ada",
        local.path(),
        "pwd\nput -p up copy\nls -l\nmkdir folder\nrename copy folder/moved\ncd folder\n\
         get moved down\nchmod 600 moved\nput -r tree\nget -r tree back\nls -la tree\n\
         rm tree/deeper/leaf\nrmdir tree/deeper\n",
    )
    .await;
    assert!(ok, "{log}");
    assert_eq!(
        std::fs::read(local.path().join("down")).expect("down"),
        data
    );
    assert_eq!(
        std::fs::read_to_string(local.path().join("back/deeper/leaf")).expect("leaf"),
        "leaf"
    );
    let moved = std::fs::metadata(dir.join("folder/moved")).expect("moved");
    assert_eq!(moved.permissions().mode() & 0o7777, 0o600);
    let up = std::fs::metadata(local.path().join("up")).expect("up");
    // To the second, which is all version 3 carries.
    let seconds = |meta: &std::fs::Metadata| std::os::unix::fs::MetadataExt::mtime(meta);
    assert_eq!(seconds(&moved), seconds(&up));
    assert!(dir.join("folder/tree").exists() && !dir.join("folder/tree/deeper").exists());

    // Refused, without breaking the session.
    let (ok, log) = openssh(
        &node,
        "ada",
        local.path(),
        "-ln -s folder link\n-chown 0 folder/moved\n-chgrp 0 folder/moved\nput up other\n\
         -rename other folder/moved\nls\n",
    )
    .await;
    assert!(ok, "{log}");
    assert!(!dir.join("link").exists());
    assert!(
        dir.join("other").exists(),
        "a rename replaced a file: {log}"
    );
}

/// Writes 15 GB: `cargo test -p akagane --test sftp --release -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "writes 15 GB to the temporary directory"]
async fn five_gigabytes_go_up_and_down_unchanged() {
    let mut node = Node::start("large", 20229).await;
    let mut large = spec("echo");
    large.limits.as_mut().expect("limits").disk_bytes = 8 * 1024 * MIB;
    node.server_of(&large, "ada", &[READ, WRITE]).await;
    let local = tempfile::tempdir().expect("tempdir");
    let path = local.path().join("up");
    run(
        "bash",
        &[
            "-c",
            &format!("head -c 5G /dev/urandom > '{}'", path.display()),
        ],
    );
    let started = Instant::now();
    let (ok, log) = openssh(&node, "ada", local.path(), "put up big\n").await;
    assert!(ok, "{log}");
    println!("put took {:?}", started.elapsed());
    let started = Instant::now();
    let (ok, log) = openssh(&node, "ada", local.path(), "get big down\n").await;
    assert!(ok, "{log}");
    println!("get took {:?}", started.elapsed());
    let hash = |name: &str| {
        let path = local.path().join(name);
        let out = run("sha256sum", &[path.to_str().expect("utf8")]);
        out.split_whitespace().next().expect("hash").to_owned()
    };
    assert_eq!(hash("up"), hash("down"));
    println!("sha256 {}", hash("up"));
    let status = std::fs::read_to_string(format!("/proc/{}/status", node.rig.daemon_pid()));
    for line in status.expect("status").lines() {
        if line.starts_with("VmHWM") {
            println!("daemon {line}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_fails_by_the_clients_doing_is_not_a_warning() {
    let mut node = Node::start("quiet", 20231).await;
    node.server("ada", &[READ, WRITE]).await;
    node.rig.stop_daemon();
    node.rig.env = vec![("RUST_LOG", "info")];
    node.rig.start_daemon().await;
    let sftp = node.sftp("ada").await;
    sftp.put("file", b"x").await.expect("write");
    let handle = sftp.open_file("file", OpenFlags::READ).await.expect("open");
    // No file has this place, and the system says so.
    for _ in 0..20 {
        let read = sftp.read(handle.clone(), u64::MAX, 1).await;
        refused(read, StatusCode::Failure);
    }
    let log = node.rig.log();
    assert!(!log.contains("an SFTP request failed"), "{log}");
}

/// Signs in with the right password and is told that there is no place.
async fn turned_away(port: u16, user: &str) {
    let mut client = Client::connect(port).await;
    let password = format!("pw-{user}");
    let _ = client.ssh.authenticate_password(user, password).await;
    let started = Instant::now();
    while !client.ssh.is_closed() {
        assert!(started.elapsed() < Duration::from_secs(5), "{user} got in");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The client counts as closed a moment before it passes on what it was told.
    let told = loop {
        let told = client.told.lock().expect("lock").take();
        if told.is_some() || started.elapsed() > Duration::from_secs(5) {
            break told;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(
        matches!(told, Some(russh::Disconnect::TooManyConnections)),
        "{told:?}"
    );
}

async fn many(port: u16, user: &str, count: usize) -> Vec<Client> {
    let mut clients = Vec::new();
    for n in 0..count {
        let mut client = Client::connect(port).await;
        let password = format!("pw-{user}");
        assert!(client.sign_in(user, &password).await, "{user} {n}");
        clients.push(client);
    }
    clients
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_server_leaves_room_for_the_others() {
    let mut node = Node::start("per-server", 20232).await;
    node.server("ada", &[READ]).await;
    node.server("bob", &[READ]).await;
    let mut held = many(node.port, "ada", 32).await;
    turned_away(node.port, "ada").await;
    let other = node.sftp("bob").await;
    other.stat("/").await.expect("another server's works");

    let gone = held.pop().expect("one");
    gone.ssh
        .disconnect(russh::Disconnect::ByApplication, "", "en")
        .await
        .expect("leave");
    tokio::time::sleep(Duration::from_millis(500)).await;
    node.sftp("ada").await.stat("/").await.expect("its place");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_node_still_takes_connections_that_have_not_signed_in() {
    let mut node = Node::start("per-node", 20233).await;
    let users = ["s0", "s1", "s2", "s3", "s4"];
    for user in users {
        node.server(user, &[READ]).await;
    }
    let mut held = Vec::new();
    for user in &users[..4] {
        held.extend(many(node.port, user, 32).await);
    }
    turned_away(node.port, "s4").await;
    from(2, node.port).await.expect("room to try");
    let first = Sftp::open(held.swap_remove(0)).await;
    first.stat("/").await.expect("the signed in work");
}

/// Addresses on the loopback interface for as long as this lives.
struct Addresses(Vec<&'static str>);

impl Addresses {
    fn add(addresses: &[&'static str]) -> Self {
        let added = Self(addresses.to_vec());
        for address in addresses {
            let prefix = format!("{address}/128");
            let args = ["-6", "addr", "replace", &prefix, "dev", "lo", "nodad"];
            run("ip", &args);
        }
        added
    }
}

impl Drop for Addresses {
    fn drop(&mut self) {
        for address in &self.0 {
            let prefix = format!("{address}/128");
            let _ = Process::new("ip")
                .args(["-6", "addr", "del", &prefix, "dev", "lo"])
                .status();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ipv6_is_counted_by_the_network_and_mapped_ipv4_by_the_address() {
    let mut node = Node::start("sources", 20234).await;
    node.rig.stop_daemon();
    node.rig.sftp_listen = format!("[::]:{}", node.port);
    node.rig.start_daemon().await;
    let near = ["fd6b:6700:0:1::1", "fd6b:6700:0:1::2"];
    let far = "fd6b:6700:0:2::1";
    let _addresses = Addresses::add(&[near[0], near[1], far]);
    let connect = async |address: &str| {
        let address: IpAddr = address.parse().expect("address");
        between(address, address, node.port).await
    };

    let mut held = Vec::new();
    for address in near {
        for _ in 0..5 {
            held.push(connect(address).await.expect("within the limit"));
        }
    }
    assert!(connect(near[0]).await.is_none(), "an eleventh of a /64");
    held.push(connect(far).await.expect("another network"));

    // Both of these reach an IPv6 socket as mapped addresses.
    for _ in 0..10 {
        held.push(from(2, node.port).await.expect("within the limit"));
    }
    assert!(from(2, node.port).await.is_none(), "an eleventh from one");
    held.push(from(3, node.port).await.expect("another address"));
}

/// A filesystem of its own on `at`, which can be frozen: whatever would change it then
/// waits in the kernel, as on a disk that has stalled.
struct Disk {
    at: PathBuf,
    _image: tempfile::TempDir,
}

impl Disk {
    fn mount(at: &Path) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let image = dir.path().join("disk").display().to_string();
        run("truncate", &["-s", "64M", &image]);
        run("mkfs.ext4", &["-q", &image]);
        let to = at.to_str().expect("utf8");
        run("mount", &["-o", "loop", &image, to]);
        Self {
            at: at.to_owned(),
            _image: dir,
        }
    }

    fn freeze(&self) {
        run("fsfreeze", &["-f", self.at.to_str().expect("utf8")]);
    }

    fn thaw(&self) {
        run("fsfreeze", &["-u", self.at.to_str().expect("utf8")]);
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        // A failed test must not leave it frozen: nothing could end the daemon.
        let _ = Process::new("fsfreeze")
            .arg("-u")
            .arg(&self.at)
            .stderr(Stdio::null())
            .status();
        let _ = Process::new("umount").arg("-l").arg(&self.at).status();
    }
}

/// Threads of a process that wait in the kernel for a disk.
fn stalled(pid: u32) -> usize {
    let tasks = std::fs::read_dir(format!("/proc/{pid}/task")).expect("tasks");
    tasks
        .filter(|task| {
            let status = task.as_ref().expect("task").path().join("status");
            std::fs::read_to_string(status).is_ok_and(|s| s.contains("State:\tD"))
        })
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_disk_keeps_64_threads_and_waiting_sessions_can_end() {
    let mut node = Node::start("stall", 20235).await;
    let server = node.server("ada", &[READ, WRITE]).await;
    node.panel.account("eve", server, &[READ]);
    let disk = Disk::mount(&node.rig.server_dir(server));
    let eve = node.sftp("eve").await;
    let clients = many(node.port, "ada", 20).await;
    let mut channels = Vec::new();
    for client in &clients {
        for _ in 0..4 {
            let raw = RawSftpSession::new(client.subsystem().await.into_stream());
            raw.init().await.expect("init");
            channels.push(Arc::new(raw));
        }
    }

    disk.freeze();
    for (n, raw) in channels.iter().enumerate() {
        let raw = raw.clone();
        tokio::spawn(async move { raw.mkdir(format!("d{n}"), empty()).await });
    }
    let pid = node.rig.daemon_pid();
    let started = Instant::now();
    while stalled(pid) < 64 {
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "{}",
            stalled(pid)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(stalled(pid), 64, "of 80 requests");

    // Even a request that would not touch the disk waits for its turn, and a session
    // that waits still ends when the panel says so.
    let waiting = tokio::time::timeout(Duration::from_secs(2), eve.stat("/")).await;
    assert!(waiting.is_err(), "{waiting:?}");
    node.panel.lock().revoked.insert("eve".into());
    let started = Instant::now();
    while !eve.client.ssh.is_closed() {
        assert!(started.elapsed() < Duration::from_secs(10), "not ended");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(stalled(pid), 64);

    disk.thaw();
    let after = node.sftp("ada").await;
    after.mkdir("after", empty()).await.expect("turns are free");
}

#[tokio::test(flavor = "multi_thread")]
async fn why_it_cannot_listen_is_logged_once_and_again_when_it_changes() {
    let mut node = Node::start("why", 20236).await;
    node.rig.stop_daemon();
    let address = "fd6b:6700:0:3::1";
    node.rig.sftp_listen = format!("[{address}]:{}", node.port);
    node.rig.start_daemon().await;
    let absent = "Cannot assign requested address";
    assert!(node.rig.log().contains(absent), "{}", node.rig.log());
    // The same reason again is not news.
    tokio::time::sleep(Duration::from_secs(12)).await;
    assert_eq!(node.rig.log().matches(absent).count(), 1);

    let added = Addresses::add(&[address]);
    let taken = std::net::TcpListener::bind((address, node.port)).expect("take the port");
    node.rig
        .wait("the new reason", 15, |rig| {
            rig.log().contains("Address already in use")
        })
        .await;
    drop(taken);
    node.rig
        .wait("Hello with SFTP", 15, |rig| {
            rig.hellos.last().is_some_and(|h| h.sftp.is_some())
        })
        .await;
    drop(added);
}

/// A key made by OpenSSH, and the file it is in.
fn key(directory: &Path, name: &str, kind: &[&str]) -> (PathBuf, PrivateKey) {
    let path = directory.join(name);
    let file = path.to_str().expect("text");
    let mut args = vec!["-q", "-N", "", "-C", name, "-f", file];
    args.extend_from_slice(kind);
    run("ssh-keygen", &args);
    let key = russh::keys::load_secret_key(&path, None).expect("a key");
    (path, key)
}

/// Signs with nothing that fits, as someone who only knows the public key.
struct Forger;

impl russh::Signer for Forger {
    type Error = russh::AgentAuthError;

    async fn auth_sign(
        &mut self,
        _key: &russh::keys::agent::AgentIdentity,
        _hash_alg: Option<HashAlg>,
        mut data: Vec<u8>,
    ) -> Result<Vec<u8>, Self::Error> {
        let signature = [string(b"ssh-ed25519"), string(&[1; 64])].concat();
        data.extend(string(&signature));
        Ok(data)
    }
}

async fn sign_in_with(client: &mut Client, user: &str, key: &PrivateKey) -> bool {
    let key = PrivateKeyWithHashAlg::new(Arc::new(key.clone()), None);
    let done = client.ssh.authenticate_publickey(user, key).await;
    done.is_ok_and(|result| result.success())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_lets_in_once_it_is_proved() {
    let mut node = Node::start("keys", 20261).await;
    let server = node.server("ada", &[READ, WRITE]).await;
    let temp = tempfile::tempdir().expect("keys");
    let ed25519 = ["-t", "ed25519"];
    let (right_file, right) = key(temp.path(), "right", &ed25519);
    let (_, p256) = key(temp.path(), "p256", &["-t", "ecdsa", "-b", "256"]);
    let (_, p384) = key(temp.path(), "p384", &["-t", "ecdsa", "-b", "384"]);
    let (_, p521) = key(temp.path(), "p521", &["-t", "ecdsa", "-b", "521"]);
    let (wrong_file, wrong) = key(temp.path(), "wrong", &ed25519);
    // The panel would take all of these, so it is the daemon that refuses a kind.
    for key in [&right, &p256, &p384, &p521] {
        node.panel.key("ada", key, server);
    }
    let asked = |node: &Node| std::mem::take(&mut node.panel.lock().keys_asked);
    let wire = |key: &PrivateKey| key.public_key().to_bytes().expect("wire format");

    for key in [&right, &p256, &p384] {
        let mut client = Client::connect(node.port).await;
        assert!(sign_in_with(&mut client, "ada", key).await);
        // Asked twice: whether it would do, and once it was proved.
        assert_eq!(asked(&node), [(wire(key), false), (wire(key), true)]);
        let sftp = Sftp::open(client).await;
        sftp.put("by-key", b"x").await.expect("write");
    }

    let mut client = Client::connect(node.port).await;
    assert!(!sign_in_with(&mut client, "ada", &p521).await);
    assert!(!sign_in_with(&mut client, "ada", &wrong).await);
    assert!(!sign_in_with(&mut client, "eve", &right).await);
    // p521 never reaches the panel.
    assert_eq!(asked(&node), [(wire(&wrong), false), (wire(&right), false)]);

    // The right public key, and a signature that is not its own.
    let done = client
        .ssh
        .authenticate_publickey_with("ada", right.public_key().clone(), None, &mut Forger)
        .await
        .expect("runs");
    assert!(!done.success());
    assert_eq!(asked(&node), [(wire(&right), false)], "never as proved");
    assert!(
        client.ssh.channel_open_session().await.is_err(),
        "not signed in"
    );

    // Many keys that are refused do not end the connection before the right one, nor do
    // they use up the passwords.
    let mut client = Client::connect(node.port).await;
    for _ in 0..10 {
        assert!(!sign_in_with(&mut client, "ada", &wrong).await);
    }
    assert!(client.sign_in("ada", "pw-ada").await);
    // But there is a bound.
    let mut client = Client::connect(node.port).await;
    for _ in 0..20 {
        assert!(!sign_in_with(&mut client, "ada", &wrong).await);
    }
    assert!(!sign_in_with(&mut client, "ada", &right).await);

    // OpenSSH, which offers each key before it signs.
    let identities = [
        "-oPubkeyAuthentication=yes".to_owned(),
        "-oPasswordAuthentication=no".to_owned(),
        "-oIdentitiesOnly=yes".to_owned(),
        format!("-oIdentityFile={}", wrong_file.display()),
        format!("-oIdentityFile={}", right_file.display()),
    ];
    asked(&node);
    let mut sftp = Process::new("sftp");
    std::fs::write(temp.path().join("batch"), "ls\n").expect("batch");
    sftp.current_dir(temp.path())
        .args([
            "-F",
            "/dev/null",
            "-b",
            "batch",
            "-P",
            &node.port.to_string(),
        ])
        .args(&identities)
        .args(["-o", "StrictHostKeyChecking=no"])
        .args(["-o", "UserKnownHostsFile=/dev/null"])
        .arg("ada@127.0.0.1")
        .env_remove("SSH_AUTH_SOCK")
        .stdin(Stdio::null());
    let out = tokio::task::spawn_blocking(move || sftp.output().expect("sftp"))
        .await
        .expect("join");
    let log = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{log}");
    assert_eq!(
        asked(&node),
        [
            (wire(&wrong), false),
            (wire(&right), false),
            (wire(&right), true)
        ]
    );

    // A session opened with a key is renewed and ended like any other.
    let mut client = Client::connect(node.port).await;
    assert!(sign_in_with(&mut client, "ada", &right).await);
    let sftp = Sftp::open(client).await;
    node.panel.lock().revoked.insert("key-ada".to_owned());
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(sftp.stat("/").await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn packing_a_server_to_move_it_ends_its_sessions() {
    let mut node = Node::start("leaving", 20262).await;
    let server = node.server("ada", &[READ, WRITE]).await;
    let mut client = Client::connect(node.port).await;
    assert!(client.sign_in("ada", "pw-ada").await);
    let sftp = Sftp::open(client).await;
    let flags = OpenFlags::WRITE | OpenFlags::CREATE;
    let handle = sftp.open_file("world", flags).await.expect("open");
    sftp.raw
        .write(handle.clone(), 0, b"before".to_vec())
        .await
        .expect("write");

    let id = Uuid::now_v7().to_string();
    let create = CreateBackup {
        place: BackupPlace::Node.into(),
        moving: true,
    };
    node.rig.send(panel_message::Message::Backup(BackupRequest {
        id: id.clone(),
        server_id: server.to_string(),
        operation: Some(backup_request::Operation::Create(create)),
    }));
    node.rig
        .wait("the backup", 30, |rig| {
            rig.jobs.iter().any(|j| j.job_id == id && j.ended)
        })
        .await;
    assert!(sftp.raw.write(handle, 0, b"after!".to_vec()).await.is_err());
    assert!(sftp.stat("/").await.is_err(), "the session goes on");
    let file = node.rig.server_dir(server).join("world");
    assert_eq!(std::fs::read(&file).expect("read"), b"before");

    // A new sign-in gets what the panel allows now.
    let mut client = Client::connect(node.port).await;
    assert!(client.sign_in("ada", "pw-ada").await);
    let again = Sftp::open(client).await;
    again.put("world", b"after!").await.expect("write");
    assert_eq!(std::fs::read(&file).expect("read"), b"after!");
}
