//! Git deploy, from `docs/api/git.md`, against a Git server of the test's own that speaks
//! protocol 2 over HTTPS and SSH. The module is a puppet, with the bundled manifest, so that what
//! the panel itself does and refuses is what is tested.

use std::{
    collections::BTreeMap,
    io::Write as _,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{body::Body, http::Method};
use flate2::{Compression, write::ZlibEncoder};
use futures_util::future::join_all;
use hmac::{Hmac, KeyInit as _, Mac as _};
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use russh::{
    Channel, ChannelId,
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server,
};
use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};
use sha2::Sha256;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_rustls::{TlsAcceptor, rustls};
use uuid::Uuid;

use crate::{
    backups::made,
    changes::{change, commanded, restart},
    extensions::{asked, call, install, package, puppet},
    filenode::{Up, World},
    fleet::*,
    people::*,
    support::*,
};

const ID: &str = "git-deploy";

// What the server holds.

#[derive(Default)]
struct Repo {
    /// Mode and content by path.
    files: BTreeMap<String, (&'static str, Vec<u8>)>,
    subject: String,
    /// The line of the public key that SSH takes.
    authorized: String,
    host_seed: u8,
    /// Sign-ins that were tried over SSH.
    sign_ins: usize,
    /// Commands that were asked for, over both.
    fetched: usize,
}

#[derive(Clone)]
pub(crate) struct Git {
    repo: Arc<Mutex<Repo>>,
    /// Written to by a test, it holds back the pack over HTTPS.
    gate: Arc<tokio::sync::RwLock<()>>,
    /// Requests for a command that have arrived there.
    arrived: Arc<AtomicUsize>,
    https: u16,
    ssh: u16,
    certificate: Vec<u8>,
}

fn object(objects: &mut Vec<(u8, Vec<u8>)>, kind: u8, data: Vec<u8>) -> [u8; 20] {
    let name = ["", "commit", "tree", "blob"][usize::from(kind)];
    let mut hash = Sha1::new();
    hash.update(format!("{name} {}\0", data.len()));
    hash.update(&data);
    objects.push((kind, data));
    hash.finalize().into()
}

/// A file as a tree has it: its path, mode and content.
type Entry<'a> = (&'a str, &'a str, &'a [u8]);

fn tree(objects: &mut Vec<(u8, Vec<u8>)>, files: &[Entry<'_>]) -> [u8; 20] {
    let mut data = Vec::new();
    let mut folders: BTreeMap<&str, Vec<Entry<'_>>> = BTreeMap::new();
    for &(path, mode, content) in files {
        match path.split_once('/') {
            Some((folder, rest)) => folders
                .entry(folder)
                .or_default()
                .push((rest, mode, content)),
            None => {
                // A submodule names a commit that is somewhere else.
                let id = if mode == "160000" {
                    [7; 20]
                } else {
                    object(objects, 3, content.to_vec())
                };
                data.extend(format!("{mode} {path}\0").as_bytes());
                data.extend(id);
            }
        }
    }
    for (folder, files) in folders {
        let id = tree(objects, &files);
        data.extend(format!("40000 {folder}\0").as_bytes());
        data.extend(id);
    }
    object(objects, 2, data)
}

fn pack_of(objects: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut pack = b"PACK".to_vec();
    pack.extend(2_u32.to_be_bytes());
    pack.extend(u32::try_from(objects.len()).expect("few").to_be_bytes());
    for (kind, data) in objects {
        let mut size = data.len() as u64 >> 4;
        let mut next = (kind << 4) | (data.len() & 0x0f) as u8;
        while size > 0 {
            pack.push(next | 0x80);
            next = (size & 0x7f) as u8;
            size >>= 7;
        }
        pack.push(next);
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(data).expect("memory");
        pack.extend(encoder.finish().expect("memory"));
    }
    let trailer = Sha1::digest(&pack);
    pack.extend(trailer);
    pack
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Repo {
    /// The commit of what is held, and everything in it.
    fn build(&self) -> (String, Vec<(u8, Vec<u8>)>) {
        let mut objects = Vec::new();
        let files: Vec<_> = self
            .files
            .iter()
            .map(|(path, (mode, data))| (path.as_str(), *mode, data.as_slice()))
            .collect();
        let tree = tree(&mut objects, &files);
        let commit = format!(
            "tree {}\nauthor Ada <ada@example.com> 1700000000 +0000\n\
             committer Ada <ada@example.com> 1700000000 +0000\n\n{}\n",
            hex(&tree),
            self.subject
        );
        let commit = object(&mut objects, 1, commit.into_bytes());
        (hex(&commit), objects)
    }
}

fn line(into: &mut Vec<u8>, data: &[u8]) {
    into.extend(format!("{:04x}", data.len() + 4).as_bytes());
    into.extend(data);
}

fn advertisement() -> Vec<u8> {
    let mut out = Vec::new();
    for said in [
        "version 2",
        "agent=fake",
        "ls-refs",
        "fetch=shallow",
        "object-format=sha1",
    ] {
        line(&mut out, format!("{said}\n").as_bytes());
    }
    out.extend(b"0000");
    out
}

/// The answer to one command of the protocol.
fn command(repo: &Mutex<Repo>, request: &[u8]) -> Vec<u8> {
    let mut repo = repo.lock().expect("repo");
    repo.fetched += 1;
    let (commit, objects) = repo.build();
    let text = String::from_utf8_lossy(request);
    let mut out = Vec::new();
    if text.contains("command=ls-refs") {
        line(
            &mut out,
            format!("{} refs/heads/main-old\n", "1".repeat(40)).as_bytes(),
        );
        line(&mut out, format!("{commit} refs/heads/main\n").as_bytes());
    } else if text.contains(&format!("want {commit}")) && text.contains("deepen 1") {
        line(&mut out, b"shallow-info\n");
        line(&mut out, format!("shallow {commit}\n").as_bytes());
        out.extend(b"0001");
        line(&mut out, b"packfile\n");
        line(&mut out, b"\x02Counting objects\n");
        for piece in pack_of(&objects).chunks(1000) {
            line(&mut out, &[&[1], piece].concat());
        }
    } else {
        line(&mut out, b"ERR not that\n");
    }
    out.extend(b"0000");
    out
}

/// One request over HTTPS, and the connection closed after the answer.
async fn web(git: Git, mut stream: tokio_rustls::server::TlsStream<tokio::net::TcpStream>) {
    let mut request = Vec::new();
    let mut piece = [0; 4096];
    let (head, body) = loop {
        let Ok(read @ 1..) = stream.read(&mut piece).await else {
            return;
        };
        request.extend_from_slice(&piece[..read]);
        let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
        let length: usize = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .and_then(|length| length.parse().ok())
            .unwrap_or(0);
        if request.len() >= end + 4 + length {
            break (head, request[end + 4..].to_vec());
        }
    };
    let path = head.split(' ').nth(1).unwrap_or_default();
    let (status, kind, body) = if path.starts_with("/moved/") {
        (
            "302 Found\r\nLocation: /repo/info/refs",
            "text/plain",
            Vec::new(),
        )
    } else if path.starts_with("/slow/") {
        return std::future::pending().await;
    } else if path == "/repo/info/refs?service=git-upload-pack" && head.contains("version=2") {
        let mut out = Vec::new();
        line(&mut out, b"# service=git-upload-pack\n");
        out.extend(b"0000");
        out.extend(advertisement());
        ("200 OK", "application/x-git-upload-pack-advertisement", out)
    } else if path == "/repo/git-upload-pack" {
        git.arrived.fetch_add(1, Ordering::SeqCst);
        drop(git.gate.read().await);
        (
            "200 OK",
            "application/x-git-upload-pack-result",
            command(&git.repo, &body),
        )
    } else {
        ("404 Not Found", "text/plain", Vec::new())
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&body).await;
    let _ = stream.shutdown().await;
}

struct Shell {
    repo: Arc<Mutex<Repo>>,
    asked: Vec<u8>,
}

impl server::Handler for Shell {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<server::Auth, Self::Error> {
        let mut repo = self.repo.lock().expect("repo");
        repo.sign_ins += 1;
        let offered = key.public_key.to_openssh().unwrap_or_default();
        if user == "git" && repo.authorized.starts_with(&offered) {
            Ok(server::Auth::Accept)
        } else {
            Ok(server::Auth::reject())
        }
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if data == b"git-upload-pack '/me/repo.git'" {
            session.channel_success(channel)?;
            session.data(channel, advertisement())?;
        } else {
            session.channel_failure(channel)?;
        }
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.asked.extend_from_slice(data);
        if self.asked.ends_with(b"0000") {
            let answer = command(&self.repo, &std::mem::take(&mut self.asked));
            session.data(channel, answer)?;
        }
        Ok(())
    }
}

impl Git {
    async fn start() -> Self {
        let repo = Arc::new(Mutex::new(Repo {
            subject: "First".to_owned(),
            host_seed: 1,
            ..Repo::default()
        }));
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("certificate");
        #[expect(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                signing_key.serialize_der().try_into().expect("a key"),
            )
            .expect("a server");
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let https = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let ssh = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let git = Self {
            https: https.local_addr().expect("address").port(),
            ssh: ssh.local_addr().expect("address").port(),
            certificate: cert.der().to_vec(),
            repo: repo.clone(),
            gate: Arc::default(),
            arrived: Arc::default(),
        };
        let served = git.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = https.accept().await {
                let acceptor = acceptor.clone();
                let git = served.clone();
                tokio::spawn(async move {
                    if let Ok(stream) = acceptor.accept(stream).await {
                        web(git, stream).await;
                    }
                });
            }
        });
        tokio::spawn(async move {
            while let Ok((stream, _)) = ssh.accept().await {
                let seed = repo.lock().expect("repo").host_seed;
                let mut config = server::Config::default();
                config.keys = vec![PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))];
                config.auth_rejection_time = Duration::ZERO;
                let shell = Shell {
                    repo: repo.clone(),
                    asked: Vec::new(),
                };
                tokio::spawn(async move {
                    if let Ok(session) = server::run_stream(Arc::new(config), stream, shell).await {
                        let _ = session.await;
                    }
                });
            }
        });
        git
    }

    fn put(&self, path: &str, data: &str) {
        self.entry(path, "100644", data);
    }

    fn entry(&self, path: &str, mode: &'static str, data: &str) {
        let mut repo = self.repo.lock().expect("repo");
        repo.files
            .insert(path.to_owned(), (mode, data.as_bytes().to_vec()));
    }

    fn remove(&self, path: &str) {
        self.repo.lock().expect("repo").files.remove(path);
    }

    pub(crate) fn authorize(&self, key: &str) {
        self.repo.lock().expect("repo").authorized = key.to_owned();
    }

    pub(crate) fn commit(&self) -> String {
        self.repo.lock().expect("repo").build().0
    }

    fn url(&self) -> String {
        format!("https://localhost:{}/repo", self.https)
    }

    pub(crate) fn ssh_url(&self) -> String {
        format!("ssh://git@localhost:{}/me/repo.git", self.ssh)
    }
}

// The panel's side.

/// A running server, the extension with its bundled manifest, and a repository with two files.
pub(crate) async fn linked(pool: &PgPool) -> (World, Git) {
    let world = World::new(pool).await;
    let mut manifest: Value = serde_json::from_str(include_str!(
        "../../../../extensions/git-deploy/extension.json"
    ))
    .expect("the manifest");
    manifest.as_object_mut().expect("an object").remove("slots");
    install(&world.fleet, package(&manifest, &puppet())).await;
    world.node.script(|script| script.tree = true);
    let git = Git::start().await;
    git.put("config.cfg", "one");
    git.put("sub/plugin.cs", "two");
    world
        .fleet
        .state
        .allow_git_on_localhost(vec![git.certificate.clone()]);
    (world, git)
}

/// Asks, and asks again for as long as it is worked on.
async fn ask_as(world: &World, user: &User, question: &Value) -> Value {
    for _ in 0..200 {
        let answer = asked(&world.fleet, user, world.server, ID, question).await;
        if answer["ok"]["working"] != true {
            return answer;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("still working: {question}");
}

async fn ask(world: &World, question: &Value) -> Value {
    ask_as(world, &world.owner, question).await
}

pub(crate) async fn ok(world: &World, question: &Value) -> Value {
    let answer = ask(world, question).await;
    assert!(answer.get("ok").is_some(), "{question}: {answer}");
    answer["ok"].clone()
}

async fn error(world: &World, question: &Value) -> String {
    let answer = ask(world, question).await;
    let error = answer["error"]["message"].as_str();
    error
        .unwrap_or_else(|| panic!("{question}: {answer}"))
        .to_owned()
}

pub(crate) fn link_of(url: &str, more: Value) -> Value {
    let mut link = json!({ "url": url, "branch": "main", "folder": "addons" });
    for (name, value) in more.as_object().expect("an object") {
        link[name] = value.clone();
    }
    json!({ "call": "git.save", "link": link })
}

pub(crate) async fn save(world: &World, url: &str, more: Value) -> Value {
    ok(world, &link_of(url, more)).await
}

pub(crate) async fn preview(world: &World, link: &Value) -> Value {
    ok(world, &json!({ "call": "git.preview", "id": link["id"] })).await
}

pub(crate) async fn deploy(world: &World, link: &Value, seen: &Value) -> Value {
    let question = json!({ "call": "git.deploy", "id": link["id"], "digest": seen["digest"] });
    ok(world, &question).await
}

async fn links(world: &World) -> Value {
    ok(world, &json!({ "call": "git.list" })).await
}

/// Finishes the `nth` backup, of the change.
async fn back_up(world: &World, change_id: Uuid, nth: usize) {
    change(world, change_id, "backing_up").await;
    let request = world.node.backup_request("backup", nth).await;
    let backup = request.id.parse().expect("a backup");
    world
        .node
        .made(backup, world.server, made(b"archive", Vec::new()))
        .await;
}

/// Looks, deploys and lets the backup be made.
async fn deployed(world: &World, link: &Value, nth: usize) -> Uuid {
    let seen = preview(world, link).await;
    let id = uuid(&deploy(world, link, &seen).await);
    back_up(world, id, nth).await;
    change(world, id, "succeeded").await;
    id
}

fn content(world: &World, path: &str) -> Option<String> {
    let file = world.node.file(path)?;
    Some(String::from_utf8(file.data).expect("text"))
}

fn fetched_nothing(world: &World) {
    let dir = world.fleet.data.path().join("git");
    let left = std::fs::read_dir(&dir).map_or(0, Iterator::count);
    assert_eq!(left, 0, "{}", dir.display());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_deploy_shows_what_it_would_change_and_backs_up_first(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    world.node.put("addons/mine.cfg", "kept");
    git.put(
        "sub/big.bin",
        "version https://git-lfs.github.com/spec/v1\n",
    );
    git.entry("link", "120000", "/etc/passwd");
    git.entry("module", "160000", "");
    let saved = save(&world, &git.url(), json!({})).await;

    let seen = preview(&world, &saved).await;
    assert_eq!(seen["commit"], git.commit());
    assert_eq!(seen["subject"], "First");
    assert_eq!(seen["author"], "Ada");
    assert_eq!(seen["added"], json!(["config.cfg", "sub/plugin.cs"]));
    for list in ["changed", "removed", "edited"] {
        assert_eq!(seen[list], json!([]), "{list}");
    }
    assert_eq!(
        seen["left_out"],
        json!([
            { "path": "link", "reason": "link" },
            { "path": "module", "reason": "submodule" },
            { "path": "sub/big.bin", "reason": "lfs" },
        ])
    );
    assert!(world.node.transfers().is_empty());
    fetched_nothing(&world);

    let id = uuid(&deploy(&world, &saved, &seen).await);
    let shown = change(&world, id, "backing_up").await;
    assert_eq!(shown["kind"], "deploy");
    // Nothing is touched until the backup is complete.
    assert!(world.node.transfers().is_empty());
    // Asking again is the same change, not another deploy.
    assert_eq!(deploy(&world, &saved, &seen).await, json!(id));
    back_up(&world, id, 1).await;
    change(&world, id, "succeeded").await;

    assert_eq!(content(&world, "addons/config.cfg").as_deref(), Some("one"));
    assert_eq!(
        content(&world, "addons/sub/plugin.cs").as_deref(),
        Some("two")
    );
    assert_eq!(content(&world, "addons/mine.cfg").as_deref(), Some("kept"));
    assert_eq!(content(&world, "addons/link"), None);
    let link = &links(&world).await[0];
    assert_eq!(link["commit"], git.commit());
    assert!(link["deployed_at"].is_string(), "{link}");
    assert_eq!(link["problem"], Value::Null);
    fetched_nothing(&world);
    // The server was never stopped.
    let stops = {
        let seen = world.node.seen.lock().expect("seen");
        seen.commands.iter().filter(|c| kind(c) == "stop").count()
    };
    assert_eq!(stops, 0);

    for action in ["git.link", "git.deploy"] {
        let rows = audited(&world.fleet.pool, action).await;
        assert_eq!(rows.len(), 1, "{action}");
        assert_eq!(rows[0]["area"], "files");
        assert_eq!(rows[0]["details"]["host"], "localhost");
        assert_eq!(rows[0]["details"]["folder"], "addons");
    }
    let row = &audited(&world.fleet.pool, "git.deploy").await[0];
    assert_eq!(row["details"]["commit"], git.commit());

    // Nothing differs: no change, no backup.
    let seen = preview(&world, &saved).await;
    assert_eq!(deploy(&world, &saved, &seen).await, Value::Null);
    let changes: i64 = sqlx::query_scalar("SELECT count(*) FROM server_changes")
        .fetch_one(&world.fleet.pool)
        .await
        .expect("counted");
    assert_eq!(changes, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_what_a_deploy_wrote_is_removed_and_a_rollback_puts_the_record_back(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    // There before the link, and the same as the repository has it.
    world.node.put("addons/config.cfg", "one");
    world.node.put("addons/mine.cfg", "kept");
    let saved = save(&world, &git.url(), json!({})).await;
    deployed(&world, &saved, 1).await;
    let first = git.commit();

    git.remove("config.cfg");
    git.remove("sub/plugin.cs");
    git.put("new.cfg", "three");
    world.node.put("addons/sub/plugin.cs", "edited here");
    let seen = preview(&world, &saved).await;
    assert_eq!(seen["added"], json!(["new.cfg"]));
    // The file that was there already is not the link's to remove.
    assert_eq!(seen["removed"], json!(["sub/plugin.cs"]));
    assert_eq!(seen["edited"], json!(["sub/plugin.cs"]));

    // The server's side changes after the look.
    world.node.put("addons/new.cfg", "someone's");
    let stale = json!({ "call": "git.deploy", "id": saved["id"], "digest": seen["digest"] });
    assert!(
        error(&world, &stale)
            .await
            .contains("changed since you looked")
    );
    world
        .node
        .seen
        .lock()
        .expect("seen")
        .files
        .remove("addons/new.cfg");
    // The repository's side changes after the look.
    let seen = preview(&world, &saved).await;
    git.put("new.cfg", "four");
    let stale = json!({ "call": "git.deploy", "id": saved["id"], "digest": seen["digest"] });
    assert!(
        error(&world, &stale)
            .await
            .contains("changed since you looked")
    );

    let id = deployed(&world, &saved, 2).await;
    assert_eq!(content(&world, "addons/new.cfg").as_deref(), Some("four"));
    assert_eq!(content(&world, "addons/sub/plugin.cs"), None);
    assert_eq!(content(&world, "addons/config.cfg").as_deref(), Some("one"));
    assert_eq!(content(&world, "addons/mine.cfg").as_deref(), Some("kept"));

    let path = format!("/servers/{}/changes/{id}/rollback", world.server);
    let reply = world.fleet.post(&world.owner, &path, &json!({})).await;
    assert_status(&reply, 202);
    commanded(&world.node, "stop", 1).await;
    world.node.report(world.server, State::Offline).await;
    let request = world.node.backup_request("restore", 1).await;
    let job = request.id.parse().expect("a backup");
    world.node.job(job, world.server, 100, true, "").await;
    commanded(&world.node, "start", 1).await;
    world.node.report(world.server, State::Starting).await;
    world.node.report(world.server, State::Running).await;
    change(&world, id, "rolled_back").await;
    assert_eq!(links(&world).await[0]["commit"], first);
    let recorded: Vec<String> = sqlx::query_scalar("SELECT path FROM git_files ORDER BY path")
        .fetch_all(&world.fleet.pool)
        .await
        .expect("the record");
    assert_eq!(recorded, ["sub/plugin.cs"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_backup_that_is_not_complete_touches_nothing(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    let saved = save(&world, &git.url(), json!({})).await;
    let seen = preview(&world, &saved).await;
    let id = uuid(&deploy(&world, &saved, &seen).await);
    change(&world, id, "backing_up").await;
    let request = world.node.backup_request("backup", 1).await;
    let mut partial = made(b"archive", Vec::new());
    partial.complete = false;
    let backup = request.id.parse().expect("a backup");
    world.node.made(backup, world.server, partial).await;
    change(&world, id, "failed").await;
    assert!(world.node.transfers().is_empty());
    assert_eq!(content(&world, "addons/config.cfg"), None);
    assert_eq!(links(&world).await[0]["commit"], Value::Null);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_of_the_panel_keeps_what_was_written_as_the_links(pool: PgPool) {
    let (mut world, git) = linked(&pool).await;
    let saved = save(&world, &git.url(), json!({})).await;
    let seen = preview(&world, &saved).await;
    let id = uuid(&deploy(&world, &saved, &seen).await);
    world.node.script(|script| script.up = Up::Stall);
    back_up(&world, id, 1).await;
    change(&world, id, "installing").await;
    world
        .node
        .until("an upload", |seen| (!seen.uploads.is_empty()).then_some(()))
        .await;

    restart(&mut world).await;

    let failed = change(&world, id, "failed").await;
    assert_eq!(failed["can_roll_back"], true);
    let wished: String = sqlx::query_scalar("SELECT desired_state FROM servers WHERE id = $1")
        .bind(world.server)
        .fetch_one(&world.fleet.pool)
        .await
        .expect("the server");
    assert_eq!(wished, "running");
    let record: Vec<(String, bool)> =
        sqlx::query_as("SELECT path, pending IS NOT NULL FROM git_files ORDER BY path")
            .fetch_all(&world.fleet.pool)
            .await
            .expect("the record");
    let meant = [
        ("config.cfg".to_owned(), true),
        ("sub/plugin.cs".to_owned(), true),
    ];
    assert_eq!(record, meant);
}

fn sign(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("a key");
    mac.update(body);
    format!("sha256={}", hex(&mac.finalize().into_bytes()))
}

async fn push(world: &World, link: &str, secret: &str, body: &str, event: &str) -> Reply {
    let call = Call::new(Method::POST, &format!("/api/v1/hooks/git/{link}"))
        .header("x-hub-signature-256", &sign(secret, body.as_bytes()))
        .header("x-github-event", event)
        .body(body);
    world.fleet.panel.send(call).await
}

const PUSH: &str = r#"{"ref":"refs/heads/main","after":"a"}"#;

fn pushed(number: usize) -> String {
    format!(r#"{{"ref":"refs/heads/main","after":"{number}"}}"#)
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_push_has_to_be_signed_and_counts_once(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    let saved = save(&world, &git.url(), json!({ "on_push": "check" })).await;
    let id = saved["id"].as_str().expect("an id");
    let secret = saved["hook"]["secret"].as_str().expect("a secret");
    let url = saved["hook"]["url"].as_str().expect("a url");
    assert!(url.ends_with(&format!("/api/v1/hooks/git/{id}")), "{url}");
    assert!(saved["public_key"].is_null());
    assert!(links(&world).await[0].get("hook").is_none());

    // A wrong signature, an unknown link and no signature look the same.
    let wrong = push(&world, id, "guessed", PUSH, "push").await;
    let unknown = push(&world, &Uuid::now_v7().to_string(), secret, PUSH, "push").await;
    let odd = push(&world, "not-an-id", secret, PUSH, "push").await;
    let call = Call::new(Method::POST, &format!("/api/v1/hooks/git/{id}")).body(PUSH);
    let unsigned = world.fleet.panel.send(call).await;
    for reply in [&wrong, &unknown, &odd, &unsigned] {
        assert_problem(reply, 404, "not_found");
        assert_eq!(reply.text(), wrong.text());
    }
    let large = "x".repeat((1 << 20) + 1);
    assert_eq!(push(&world, id, secret, &large, "push").await.status, 413);

    // Another branch and another event do nothing.
    let other = r#"{"ref":"refs/heads/other"}"#;
    assert_status_is(&push(&world, id, secret, other, "push").await, 202);
    assert_status_is(&push(&world, id, secret, PUSH, "ping").await, 202);
    let before = git.repo.lock().expect("repo").fetched;
    kurogane::git::act_on_pushes(&world.fleet.state).await;
    assert_eq!(git.repo.lock().expect("repo").fetched, before);

    assert_status_is(&push(&world, id, secret, PUSH, "push").await, 202);
    kurogane::git::act_on_pushes(&world.fleet.state).await;
    let link = &links(&world).await[0];
    assert_eq!(link["waiting"], git.commit());
    assert!(world.node.transfers().is_empty());
    // The same delivery again is not looked at.
    let before = git.repo.lock().expect("repo").fetched;
    assert_status_is(&push(&world, id, secret, PUSH, "push").await, 202);
    kurogane::git::act_on_pushes(&world.fleet.state).await;
    assert_eq!(git.repo.lock().expect("repo").fetched, before);

    // Ten a minute, the two above among them.
    for number in 0..8 {
        assert_status_is(
            &push(&world, id, secret, &pushed(number), "push").await,
            202,
        );
    }
    let reply = push(&world, id, secret, &pushed(9), "push").await;
    assert_rate_limited(&reply);

    // A new secret, and the old one is nothing.
    let hook = ok(&world, &json!({ "call": "git.new_secret", "id": id })).await;
    let new = hook["secret"].as_str().expect("a secret");
    assert_ne!(new, secret);
    assert_problem(
        &push(&world, id, secret, PUSH, "push").await,
        404,
        "not_found",
    );

    // Neither secret is in what is recorded or given to the node.
    for row in audit_rows(&world.fleet.pool).await {
        let row = row.to_string();
        assert!(!row.contains(secret) && !row.contains(new), "{row}");
    }
}

fn assert_status_is(reply: &Reply, status: u16) {
    assert_eq!(reply.status.as_u16(), status, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_push_deploys_unless_it_would_replace_edits(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    let saved = save(&world, &git.url(), json!({ "on_push": "deploy" })).await;
    let id = saved["id"].as_str().expect("an id");
    let secret = saved["hook"]["secret"].as_str().expect("a secret");

    assert_status_is(&push(&world, id, secret, &pushed(1), "push").await, 202);
    kurogane::git::act_on_pushes(&world.fleet.state).await;
    let change_id: Uuid = sqlx::query_scalar("SELECT id FROM server_changes")
        .fetch_one(&world.fleet.pool)
        .await
        .expect("a change");
    // A push that comes during a deploy waits for it.
    assert_status_is(&push(&world, id, secret, &pushed(2), "push").await, 202);
    kurogane::git::act_on_pushes(&world.fleet.state).await;
    back_up(&world, change_id, 1).await;
    change(&world, change_id, "succeeded").await;
    assert_eq!(content(&world, "addons/config.cfg").as_deref(), Some("one"));
    let row = &audited(&world.fleet.pool, "git.deploy").await[0];
    assert_eq!(row["actor_kind"], "system", "{row}");

    // Then it is acted on: the edited file stops it.
    world.node.put("addons/config.cfg", "edited here");
    git.put("config.cfg", "newer");
    kurogane::git::act_on_pushes(&world.fleet.state).await;
    let link = &links(&world).await[0];
    assert_eq!(link["waiting"], git.commit(), "{link}");
    assert!(
        link["problem"]
            .as_str()
            .is_some_and(|p| p.contains("edited")),
        "{link}"
    );
    assert_eq!(
        content(&world, "addons/config.cfg").as_deref(),
        Some("edited here")
    );

    // Turned off, or on a suspended server, a push does nothing.
    let before = git.repo.lock().expect("repo").fetched;
    let off = json!({ "enabled": false });
    let path = format!("/admin/extensions/{ID}");
    let admin = &world.fleet.admin;
    let reply = world
        .fleet
        .request(Method::PATCH, &path, Some(admin), Some(&off))
        .await;
    assert_status(&reply, 200);
    assert_status_is(&push(&world, id, secret, &pushed(3), "push").await, 202);
    kurogane::git::act_on_pushes(&world.fleet.state).await;
    assert_eq!(git.repo.lock().expect("repo").fetched, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_ssh_link_fetches_only_from_the_confirmed_host(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    let saved = save(&world, &git.ssh_url(), json!({})).await;
    let key = saved["public_key"].as_str().expect("a key").to_owned();
    assert!(key.starts_with("ssh-ed25519 "), "{key}");
    let fingerprint = saved["host_key"].as_str().expect("read at once");
    assert!(fingerprint.starts_with("SHA256:"), "{fingerprint}");
    assert_eq!(saved["host_confirmed"], false);
    git.repo.lock().expect("repo").authorized = key;

    let look = json!({ "call": "git.preview", "id": saved["id"] });
    assert!(error(&world, &look).await.contains("Confirm"));
    assert_eq!(git.repo.lock().expect("repo").sign_ins, 0);
    let wrong = json!({ "call": "git.confirm_host", "id": saved["id"], "host_key": "SHA256:x" });
    error(&world, &wrong).await;
    let confirm = json!({ "call": "git.confirm_host", "id": saved["id"], "host_key": fingerprint });
    assert_eq!(ok(&world, &confirm).await["host_confirmed"], true);
    let seen = preview(&world, &saved).await;
    assert_eq!(seen["added"], json!(["config.cfg", "sub/plugin.cs"]));
    let id = uuid(&deploy(&world, &saved, &seen).await);
    back_up(&world, id, 1).await;
    change(&world, id, "succeeded").await;
    assert_eq!(content(&world, "addons/config.cfg").as_deref(), Some("one"));

    // Another key stops the link, and nothing is sent to that host.
    git.repo.lock().expect("repo").host_seed = 2;
    let sign_ins = git.repo.lock().expect("repo").sign_ins;
    assert!(error(&world, &look).await.contains("another key"));
    // Looking again says the same, and still signs in nowhere.
    assert!(error(&world, &look).await.contains("another key"));
    assert_eq!(git.repo.lock().expect("repo").sign_ins, sign_ins);
    let link = &links(&world).await[0];
    assert_eq!(link["host_confirmed"], false);
    assert!(
        link["problem"]
            .as_str()
            .is_some_and(|p| p.contains("another key"))
    );
    assert_ne!(link["host_key"].as_str(), Some(fingerprint));
    error(&world, &confirm).await;

    // The private key is stored sealed, and nowhere else.
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT private_key FROM git_links")
        .fetch_one(&world.fleet.pool)
        .await
        .expect("a key");
    assert!(sealed.len() > 32);
    let said = links(&world).await.to_string();
    assert!(!said.contains("private"), "{said}");
    let mut files: Vec<String> = {
        let seen = world.node.seen.lock().expect("seen");
        seen.files.keys().cloned().collect()
    };
    files.sort();
    assert_eq!(files, ["addons/config.cfg", "addons/sub/plugin.cs"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn hostile_addresses_and_repositories_are_refused(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    for url in [
        "http://localhost/repo",
        "file:///etc",
        "https://token@localhost/repo",
        "ssh://root@localhost/repo",
    ] {
        error(&world, &link_of(url, json!({}))).await;
    }
    for folder in ["..", "a/../b", ".git", "a/.GIT"] {
        error(&world, &link_of(&git.url(), json!({ "folder": folder }))).await;
    }
    let moved = format!("https://localhost:{}/moved", git.https);
    let saved = save(&world, &moved, json!({ "folder": "moved" })).await;
    let look = json!({ "call": "git.preview", "id": saved["id"] });
    assert!(error(&world, &look).await.contains("redirect"));

    let saved = save(&world, &git.url(), json!({})).await;
    let look = json!({ "call": "git.preview", "id": saved["id"] });
    git.put("sub/.GIT/config", "x");
    assert!(error(&world, &look).await.contains(".git"));
    git.remove("sub/.GIT/config");
    git.put("CONFIG.cfg", "x");
    assert!(error(&world, &look).await.contains("case"));
    let link = &links(&world).await[1];
    assert!(
        link["problem"].as_str().is_some_and(|p| p.contains("case")),
        "{link}"
    );
    git.remove("CONFIG.cfg");
    let missing = save(
        &world,
        &git.url(),
        json!({ "folder": "other", "branch": "gone" }),
    )
    .await;
    let look = json!({ "call": "git.preview", "id": missing["id"] });
    assert!(error(&world, &look).await.contains("no such branch"));
    // Nothing of any of it reached the server.
    assert!(world.node.transfers().is_empty());
    fetched_nothing(&world);

    // Five links at most, and no folder in another's.
    let inside = link_of(&git.url(), json!({ "folder": "addons/sub" }));
    assert!(error(&world, &inside).await.contains("folder"));
    for folder in ["d", "e"] {
        save(&world, &git.url(), json!({ "folder": folder })).await;
    }
    let sixth = link_of(&git.url(), json!({ "folder": "f" }));
    assert!(error(&world, &sixth).await.contains("at most 5"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_private_address_is_never_connected_to(pool: PgPool) {
    let (mut world, git) = linked(&pool).await;
    // A panel that was not told that tests may reach this machine.
    restart(&mut world).await;
    let mut folder = 0;
    for url in [
        "https://127.0.0.1/repo",
        "https://localhost/repo",
        "https://[::1]/repo",
        "git@127.0.0.1:repo",
        "git@localhost:repo",
    ] {
        folder += 1;
        let saved = save(&world, url, json!({ "folder": folder.to_string() })).await;
        let look = json!({ "call": "git.preview", "id": saved["id"] });
        let why = error(&world, &look).await;
        assert!(why.contains("private"), "{url}: {why}");
    }
    let tests = link_of(&git.url(), json!({ "folder": "z" }));
    assert!(error(&world, &tests).await.contains("443"));
    assert_eq!(git.repo.lock().expect("repo").fetched, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn each_call_takes_its_permissions(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    let saved = save(&world, &git.url(), json!({})).await;
    let id = &saved["id"];
    let member = world.fleet.user("member").await;
    let refused = async |question: &Value| {
        let answer = ask_as(&world, &member, question).await;
        assert!(answer.get("error").is_some(), "{question}: {answer}");
    };
    let seen = preview(&world, &saved).await;
    let deploy = json!({ "call": "git.deploy", "id": id, "digest": seen["digest"] });
    let changed = |more: Value| {
        let mut question = link_of(&git.url(), more);
        question["link"]["id"] = id.clone();
        question
    };

    world
        .fleet
        .share(world.server, &member, &["files.read"])
        .await;
    for question in [
        json!({ "call": "git.list" }),
        json!({ "call": "git.preview", "id": id }),
    ] {
        let answer = ask_as(&world, &member, &question).await;
        assert!(answer.get("ok").is_some(), "{question}: {answer}");
    }
    for question in [
        changed(json!({})),
        deploy.clone(),
        json!({ "call": "git.new_secret", "id": id }),
        json!({ "call": "git.remove", "id": id }),
        json!({ "call": "git.confirm_host", "id": id, "host_key": "x" }),
    ] {
        refused(&question).await;
    }
    sqlx::query("UPDATE server_members SET permissions = '{files.read,files.write}'")
        .execute(&world.fleet.pool)
        .await
        .expect("permissions");
    for question in [
        deploy,
        changed(json!({ "on_push": "deploy" })),
        changed(json!({ "after": { "kind": "restart" } })),
        changed(json!({ "after": { "kind": "command", "value": "reload" } })),
    ] {
        refused(&question).await;
    }
    assert!(world.node.transfers().is_empty());

    // Removing keeps the files.
    world.node.put("addons/config.cfg", "one");
    ok(&world, &json!({ "call": "git.remove", "id": id })).await;
    assert_eq!(links(&world).await, json!([]));
    assert_eq!(content(&world, "addons/config.cfg").as_deref(), Some("one"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_deploy_restarts_or_commands_a_running_server(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    let after = json!({ "after": { "kind": "restart" } });
    let saved = save(&world, &git.url(), after).await;
    let seen = preview(&world, &saved).await;
    let id = uuid(&deploy(&world, &saved, &seen).await);
    back_up(&world, id, 1).await;
    change(&world, id, "starting").await;
    commanded(&world.node, "stop", 1).await;
    world.node.report(world.server, State::Offline).await;
    commanded(&world.node, "start", 2).await;
    world.node.report(world.server, State::Starting).await;
    world.node.report(world.server, State::Running).await;
    change(&world, id, "succeeded").await;

    let mut question = link_of(
        &git.url(),
        json!({ "after": { "kind": "command", "value": "oxide.reload *" } }),
    );
    question["link"]["id"] = saved["id"].clone();
    ok(&world, &question).await;
    git.put("config.cfg", "newer");
    deployed(&world, &saved, 2).await;
    commanded(&world.node, "input", 1).await;
}

/// A deploy by `user` of what they saw while they might.
async fn refused_deploy(world: &World, user: &User, link: &Value, seen: &Value) -> Value {
    let question = json!({ "call": "git.deploy", "id": link["id"], "digest": seen["digest"] });
    let answer = ask_as(world, user, &question).await;
    assert!(answer.get("ok").is_none(), "{answer}");
    answer
}

/// Sends a push and lets it be acted on: nothing is fetched and no change is made.
async fn ignored_push(world: &World, git: &Git, link: &Value, number: usize) {
    let id = link["id"].as_str().expect("an id");
    let secret = link["hook"]["secret"].as_str().expect("a secret");
    let before = git.repo.lock().expect("repo").fetched;
    assert_status_is(&push(world, id, secret, &pushed(number), "push").await, 202);
    kurogane::git::act_on_pushes(&world.fleet.state).await;
    assert_eq!(git.repo.lock().expect("repo").fetched, before);
    assert_eq!(world.fleet.count("server_changes").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_suspended_server_takes_no_push_and_no_deploy(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    let saved = save(&world, &git.url(), json!({ "on_push": "deploy" })).await;
    let seen = preview(&world, &saved).await;
    world.fleet.suspend(world.server).await;
    ignored_push(&world, &git, &saved, 1).await;
    refused_deploy(&world, &world.owner, &saved, &seen).await;
    // An admin may do much on a suspended server, and not this.
    let said = refused_deploy(&world, &world.fleet.admin, &saved, &seen).await;
    let why = said["error"]["message"].as_str().unwrap_or_default();
    assert!(why.contains("suspended"), "{said}");
    assert_eq!(world.fleet.count("server_changes").await, 0);
    assert!(world.node.transfers().is_empty());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn turned_off_or_in_safe_mode_nothing_is_pushed_or_deployed(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    let saved = save(&world, &git.url(), json!({ "on_push": "deploy" })).await;
    let seen = preview(&world, &saved).await;

    kurogane::extensions::start(&world.fleet.state, None, true);
    ignored_push(&world, &git, &saved, 1).await;
    let question = json!({ "call": "git.deploy", "id": saved["id"], "digest": seen["digest"] });
    let owner = &world.owner;
    let reply = call(&world.fleet, owner, world.server, ID, &question).await;
    assert_problem(&reply, 404, "not_found");
    kurogane::extensions::start(&world.fleet.state, None, false);

    let path = format!("/admin/extensions/{ID}");
    let off = json!({ "enabled": false });
    let admin = &world.fleet.admin;
    let reply = world
        .fleet
        .request(Method::PATCH, &path, Some(admin), Some(&off))
        .await;
    assert_status(&reply, 200);
    ignored_push(&world, &git, &saved, 2).await;
    let reply = call(&world.fleet, owner, world.server, ID, &question).await;
    assert_problem(&reply, 404, "not_found");
    assert!(world.node.transfers().is_empty());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn deleting_a_server_deletes_its_links_and_keys(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    let saved = save(&world, &git.ssh_url(), json!({})).await;
    git.authorize(saved["public_key"].as_str().expect("a key"));
    let confirm =
        json!({ "call": "git.confirm_host", "id": saved["id"], "host_key": saved["host_key"] });
    ok(&world, &confirm).await;
    deployed(&world, &saved, 1).await;
    let id = saved["id"].as_str().expect("an id");
    let secret = saved["hook"]["secret"].as_str().expect("a secret");
    assert_status_is(&push(&world, id, secret, PUSH, "push").await, 202);
    let tables = ["git_links", "git_files", "git_deploys", "git_deliveries"];
    for table in tables {
        assert!(world.fleet.count(table).await > 0, "{table}");
    }

    let name: String = sqlx::query_scalar("SELECT name FROM servers WHERE id = $1")
        .bind(world.server)
        .fetch_one(&world.fleet.pool)
        .await
        .expect("the server");
    world.node.script(|script| script.deleted = true);
    let admin = &world.fleet.admin;
    let reply = world.fleet.delete_server(admin, world.server, &name).await;
    assert!(reply.status.is_success(), "{reply:?}");
    for _ in 0..200 {
        if world.fleet.count("servers").await == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for table in tables {
        assert_eq!(world.fleet.count(table).await, 0, "{table}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_fetch_ends_at_its_limit_of_bytes(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    world.fleet.state.limit_git(64, Duration::from_secs(30));
    for (url, folder) in [(git.url(), "a"), (git.ssh_url(), "b")] {
        let saved = save(&world, &url, json!({ "folder": folder })).await;
        if let Some(key) = saved["public_key"].as_str() {
            git.authorize(key);
            let confirm = json!({
                "call": "git.confirm_host", "id": saved["id"], "host_key": saved["host_key"]
            });
            ok(&world, &confirm).await;
        }
        let look = json!({ "call": "git.preview", "id": saved["id"] });
        let why = error(&world, &look).await;
        assert!(why.contains("larger"), "{url}: {why}");
    }
    fetched_nothing(&world);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_fetch_ends_when_its_time_is_over(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    world.fleet.state.limit_git(1 << 20, Duration::from_secs(1));
    let url = format!("https://localhost:{}/slow/repo", git.https);
    let saved = save(&world, &url, json!({})).await;
    let look = json!({ "call": "git.preview", "id": saved["id"] });
    let why = error(&world, &look).await;
    assert!(why.contains("took longer"), "{why}");
    fetched_nothing(&world);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn one_persons_stalled_fetches_stop_nobody_else(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    world
        .fleet
        .state
        .limit_git(1 << 20, Duration::from_secs(60));
    let slow = format!("https://localhost:{}/slow/repo", git.https);
    let mut links = Vec::new();
    for folder in ["a", "b", "c"] {
        links.push(save(&world, &slow, json!({ "folder": folder })).await);
    }
    let other_server = world.node.server(&world.fleet, "other").await;
    let other = world.fleet.user("other").await;
    world.fleet.set_owner(other_server, &other).await;
    let question = link_of(&git.url(), json!({}));
    let saved = asked(&world.fleet, &other, other_server, ID, &question).await;

    // Two of one server: one fetches, the other waits for the server's turn.
    for link in &links[..2] {
        let look = json!({ "call": "git.preview", "id": link["id"] });
        let answer = asked(&world.fleet, &world.owner, world.server, ID, &look).await;
        assert_eq!(answer["ok"]["working"], true, "{answer}");
        // The same again joins it.
        let answer = asked(&world.fleet, &world.owner, world.server, ID, &look).await;
        assert_eq!(answer["ok"]["working"], true, "{answer}");
    }
    for (link, digest) in [(&links[0], "0"), (&links[0], "1"), (&links[2], "0")] {
        let question =
            json!({ "call": "git.deploy", "id": link["id"], "digest": digest.repeat(64) });
        let why = error(&world, &question).await;
        assert!(why.contains("still being worked on"), "{why}");
    }

    let look = json!({ "call": "git.preview", "id": saved["ok"]["id"] });
    let answer = asked(&world.fleet, &other, other_server, ID, &look).await;
    assert_eq!(answer["ok"]["commit"], git.commit(), "{answer}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_cancelled_deploy_leaves_nothing_fetched(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    let saved = save(&world, &git.url(), json!({})).await;
    let seen = preview(&world, &saved).await;
    let held = world.fleet.state.hold_git_deploys().await;
    let id = uuid(&deploy(&world, &saved, &seen).await);
    change(&world, id, "preparing").await;
    let cancel = format!("/servers/{}/changes/{id}/cancel", world.server);
    let reply = world.fleet.post(&world.owner, &cancel, &json!({})).await;
    assert!(reply.status.is_success(), "{reply:?}");
    fetched_nothing(&world);
    drop(held);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_push_is_not_deployed_by_a_link_that_changed_meanwhile(pool: PgPool) {
    let (world, git) = linked(&pool).await;
    let saved = save(&world, &git.url(), json!({ "on_push": "deploy" })).await;
    let id = saved["id"].as_str().expect("an id");
    let secret = saved["hook"]["secret"].as_str().expect("a secret");
    let held = git.gate.write().await;
    assert_status_is(&push(&world, id, secret, PUSH, "push").await, 202);
    let state = world.fleet.state.clone();
    let acting = tokio::spawn(async move { kurogane::git::act_on_pushes(&state).await });
    for _ in 0..200 {
        if git.arrived.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(git.arrived.load(Ordering::SeqCst), 1);
    save(
        &world,
        &git.url(),
        json!({ "id": saved["id"], "on_push": "nothing" }),
    )
    .await;
    drop(held);
    acting.await.expect("acted");
    assert_eq!(world.fleet.count("server_changes").await, 0);
    let problem = links(&world).await[0]["problem"].clone();
    assert!(
        problem
            .as_str()
            .is_some_and(|why| why.contains("was changed")),
        "{problem}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_so_many_pushes_are_received_at_once(pool: PgPool) {
    let (world, _git) = linked(&pool).await;
    let path = format!("/api/v1/hooks/git/{}", Uuid::now_v7());
    let panel = &world.fleet.panel;
    let from = |host: usize| Call::new(Method::POST, &path).from(&format!("203.0.113.{host}"));
    // Bodies that never arrive, 8 from each of four addresses.
    let stalled: Vec<_> = (0..32)
        .map(|n| panel.send(from(1 + n / 8).stream(Body::from_stream(Silent))))
        .collect();
    let checked = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        for host in [1, 9] {
            let reply = panel.send(from(host).body(PUSH)).await;
            assert_status_is(&reply, 429);
            assert!(reply.headers.contains_key("retry-after"), "{reply:?}");
        }
    };
    tokio::select! {
        _ = join_all(stalled) => panic!("the bodies never end"),
        () = checked => {}
    }
    // What was given up has given its place back.
    assert_status_is(&panel.send(from(1).body(PUSH)).await, 404);
}

/// A body of which nothing ever comes.
struct Silent;

impl futures_util::Stream for Silent {
    type Item = Result<Vec<u8>, std::io::Error>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Pending
    }
}
