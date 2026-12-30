//! Imports from an SFTP server in this process into the real daemon. Like the other
//! integration tests these need root and Docker.

// Each test binary uses its own part of the support code.
#[allow(dead_code)]
mod support;

use std::{
    collections::{BTreeMap, HashMap},
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{Arc, Mutex},
};

use kurogane_proto::v1::{
    BackupRequest, CancelBackup, FileJobStatus, FileOutcome, HostKey, HostKeyRequest, ImportFiles,
    ServerState, backup_request::Operation, panel_message,
};
use russh::{
    Channel, ChannelId,
    keys::{HashAlg, PrivateKey, ssh_key::private::Ed25519Keypair},
    server::{self, Auth, ChannelOpenHandle, Msg, Session},
};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, Status, StatusCode,
    Version,
};
use support::{MIB, Rig, new_id, spec};
use tokio::net::TcpListener;
use uuid::Uuid;

const PASSWORD: &str = "a secret only the source may see";
const TIME: u32 = 1_600_000_000;
const DIRECTORY: u32 = 0o040_000;
const REGULAR: u32 = 0o100_000;
const LINK: u32 = 0o120_000;
const FIFO: u32 = 0o010_000;

#[derive(Clone)]
enum Entry {
    Folder,
    File(Vec<u8>, u32),
    /// Listed with a small size, and never ends.
    Endless,
    /// Never answers a read.
    Silent,
    Link,
    Fifo,
}

#[derive(Default)]
struct Source {
    tree: BTreeMap<String, (Entry, u32)>,
    /// Listed in the root beside the tree, as they are written.
    also: Vec<String>,
    /// A folder that holds itself.
    loops: bool,
    /// How many more times a file changes once it was read.
    changes: HashMap<String, usize>,
    passwords: Vec<String>,
    writes: Vec<String>,
    reading_silent: bool,
}

type Shared = Arc<Mutex<Source>>;

impl Source {
    fn put(&mut self, path: &str, entry: Entry) {
        let mode = match entry {
            Entry::Folder => 0o755,
            _ => 0o644,
        };
        self.tree.insert(path.into(), (entry, mode));
    }

    fn attrs(entry: &Entry, mode: u32) -> FileAttributes {
        let (kind, size, mtime) = match entry {
            Entry::Folder => (DIRECTORY, 4096, TIME),
            Entry::File(content, mtime) => (REGULAR, content.len() as u64, *mtime),
            Entry::Endless | Entry::Silent => (REGULAR, 1, TIME),
            Entry::Link => (LINK, 1, TIME),
            Entry::Fifo => (FIFO, 0, TIME),
        };
        FileAttributes {
            size: Some(size),
            permissions: Some(kind | mode),
            mtime: Some(mtime),
            ..FileAttributes::default()
        }
    }

    fn listing(&self, folder: &str) -> Vec<File> {
        let prefix = format!("{}/", folder.trim_end_matches('/'));
        let mut files: Vec<File> = self
            .tree
            .iter()
            .filter_map(|(path, (entry, mode))| {
                let name = path.strip_prefix(&prefix)?;
                (!name.contains('/')).then(|| File::new(name, Self::attrs(entry, *mode)))
            })
            .collect();
        // As OpenSSH and every other real server do.
        for dot in [".", ".."] {
            files.push(File::new(dot, Self::attrs(&Entry::Folder, 0o755)));
        }
        if folder == "/" {
            let odd = |name: &String| {
                File::new(
                    name.as_str(),
                    Self::attrs(&Entry::File(Vec::new(), TIME), 0o644),
                )
            };
            files.extend(self.also.iter().map(odd));
        }
        if self.loops {
            files.push(File::new("loop", Self::attrs(&Entry::Folder, 0o755)));
        }
        files
    }
}

struct Sftp {
    source: Shared,
    listings: HashMap<String, Vec<File>>,
    next: u32,
}

impl Sftp {
    fn handle(id: u32, name: impl Into<String>) -> Handle {
        Handle {
            id,
            handle: name.into().into(),
        }
    }

    fn refuse<T>(&self, what: &str) -> Result<T, StatusCode> {
        self.source.lock().expect("lock").writes.push(what.into());
        Err(StatusCode::PermissionDenied)
    }
}

fn done(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}

impl russh_sftp::server::Handler for Sftp {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusCode> {
        Ok(Version::new())
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
        let files = self.source.lock().expect("lock").listing(&path);
        self.next += 1;
        let handle = format!("d{}", self.next);
        self.listings.insert(handle.clone(), files);
        Ok(Self::handle(id, handle))
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, StatusCode> {
        let handle = String::from_utf8_lossy(handle.as_bytes()).into_owned();
        let files = self.listings.get_mut(&handle).ok_or(StatusCode::Failure)?;
        if files.is_empty() {
            return Err(StatusCode::Eof);
        }
        let files = files.drain(..files.len().min(3)).collect();
        Ok(Name { id, files })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let source = self.source.lock().expect("lock");
        let (entry, mode) = source.tree.get(&path).ok_or(StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: Source::attrs(entry, *mode),
        })
    }

    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        if flags.bits() != OpenFlags::READ.bits() {
            return self.refuse("open for writing");
        }
        if !self.source.lock().expect("lock").tree.contains_key(&path) {
            return Err(StatusCode::NoSuchFile);
        }
        Ok(Self::handle(id, path))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        let path = String::from_utf8_lossy(handle.as_bytes()).into_owned();
        let entry = self.source.lock().expect("lock").tree[&path].0.clone();
        let data = match entry {
            Entry::File(content, _) => {
                let start = usize::try_from(offset).expect("offset");
                if start >= content.len() {
                    return Err(StatusCode::Eof);
                }
                // Shorter than was asked for, which a server may do.
                let end = content.len().min(start + (len as usize).min(20_000));
                content[start..end].to_vec()
            }
            Entry::Endless => vec![0; len as usize],
            Entry::Silent => {
                self.source.lock().expect("lock").reading_silent = true;
                std::future::pending().await
            }
            _ => return Err(StatusCode::Failure),
        };
        Ok(Data { id, data })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, StatusCode> {
        let name = String::from_utf8_lossy(handle.as_bytes()).into_owned();
        let mut source = self.source.lock().expect("lock");
        if let Some(left) = source.changes.get_mut(&name)
            && *left > 0
        {
            *left -= 1;
            if let Some((Entry::File(content, mtime), _)) = source.tree.get_mut(&name) {
                content.extend_from_slice(b" and more");
                *mtime += 1;
            }
        }
        Ok(done(id))
    }

    async fn write(
        &mut self,
        _: u32,
        _: SftpHandle,
        _: u64,
        _: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        self.refuse("write")
    }

    async fn setstat(
        &mut self,
        _: u32,
        _: String,
        _: FileAttributes,
    ) -> Result<Status, StatusCode> {
        self.refuse("setstat")
    }

    async fn fsetstat(
        &mut self,
        _: u32,
        _: SftpHandle,
        _: FileAttributes,
    ) -> Result<Status, StatusCode> {
        self.refuse("fsetstat")
    }

    async fn remove(&mut self, _: u32, _: String) -> Result<Status, StatusCode> {
        self.refuse("remove")
    }

    async fn mkdir(&mut self, _: u32, _: String, _: FileAttributes) -> Result<Status, StatusCode> {
        self.refuse("mkdir")
    }

    async fn rmdir(&mut self, _: u32, _: String) -> Result<Status, StatusCode> {
        self.refuse("rmdir")
    }

    async fn rename(&mut self, _: u32, _: String, _: String) -> Result<Status, StatusCode> {
        self.refuse("rename")
    }

    async fn symlink(&mut self, _: u32, _: String, _: String) -> Result<Status, StatusCode> {
        self.refuse("symlink")
    }
}

struct Ssh {
    source: Shared,
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl server::Handler for Ssh {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, password: &str) -> Result<Auth, Self::Error> {
        self.source
            .lock()
            .expect("lock")
            .passwords
            .push(password.into());
        Ok(if password == PASSWORD {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some(open) = self.channels.remove(&channel).filter(|_| name == "sftp") else {
            return session.channel_failure(channel);
        };
        session.channel_success(channel)?;
        let sftp = Sftp {
            source: self.source.clone(),
            listings: HashMap::new(),
            next: 0,
        };
        russh_sftp::server::run(open.into_stream(), sftp).await;
        Ok(())
    }
}

/// Serves `source` for as long as the test runs.
async fn serve(source: Source) -> (Shared, ImportFiles) {
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
    let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
    let mut config = server::Config::default();
    config.keys = vec![key];
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
    let port = listener.local_addr().expect("address").port();
    let source: Shared = Arc::new(Mutex::new(source));
    let shared = source.clone();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.expect("accept");
            let handler = Ssh {
                source: shared.clone(),
                channels: HashMap::new(),
            };
            let config = config.clone();
            tokio::spawn(async move {
                if let Ok(session) = server::run_stream(config, stream, handler).await {
                    let _ = session.await;
                }
            });
        }
    });
    let from = ImportFiles {
        host: "127.0.0.1".into(),
        port: port.into(),
        fingerprint,
        username: "someone.1a2b3c4d".into(),
        password: PASSWORD.into(),
        directory: "/".into(),
        private_allowed: true,
    };
    (source, from)
}

async fn begin(rig: &mut Rig, server: Uuid, operation: Operation) -> String {
    let id = new_id().to_string();
    rig.send(panel_message::Message::Backup(BackupRequest {
        id: id.clone(),
        server_id: server.to_string(),
        operation: Some(operation),
    }));
    let key = id.clone();
    rig.wait("an answer", 30, |rig| rig.responses.contains_key(&key))
        .await;
    let response = rig.responses.remove(&id).expect("response");
    assert_eq!(response.outcome(), FileOutcome::Ok, "{response:?}");
    id
}

async fn ended(rig: &mut Rig, id: &str) -> FileJobStatus {
    let of = |rig: &Rig| {
        let mut jobs = rig.jobs.iter();
        jobs.find(|j| j.job_id == id && j.ended).cloned()
    };
    rig.wait("the end of a job", 120, |rig| of(rig).is_some())
        .await;
    of(rig).expect("job")
}

async fn import(rig: &mut Rig, server: Uuid, from: &ImportFiles) -> FileJobStatus {
    let id = begin(rig, server, Operation::Import(from.clone())).await;
    ended(rig, &id).await
}

async fn silent(source: &Shared, rig: &mut Rig) {
    for _ in 0..300 {
        if source.lock().expect("lock").reading_silent {
            return;
        }
        rig.pause(std::time::Duration::from_millis(100)).await;
    }
    panic!("the silent file was not read\n{}", rig.log());
}

/// What imports have in the staging area.
fn staged(rig: &Rig) -> Vec<String> {
    let staging = std::fs::read_dir(rig.data.join("servers/.staging"));
    staging.map_or_else(
        |_| Vec::new(),
        |entries| {
            entries
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("re"))
                .collect()
        },
    )
}

fn file(content: &[u8]) -> Entry {
    Entry::File(content.to_vec(), TIME)
}

fn read(root: &Path, path: &str) -> Vec<u8> {
    std::fs::read(root.join(path)).expect(path)
}

async fn host_key(rig: &mut Rig, port: u32) -> HostKey {
    let id = new_id().to_string();
    rig.send(panel_message::Message::HostKey(HostKeyRequest {
        id: id.clone(),
        host: "127.0.0.1".into(),
        port,
        private_allowed: true,
    }));
    let key = id.clone();
    rig.wait("a host key", 15, |rig| rig.host_keys.contains_key(&key))
        .await;
    rig.host_keys.remove(&id).expect("host key")
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_copied_as_they_are() {
    let mut rig = Rig::new("import-good").await;
    // The password is a secret, however much is logged.
    rig.kill_daemon();
    rig.env = vec![("RUST_LOG", "trace")];
    rig.start_daemon().await;
    let big: Vec<u8> = (0..700_000_u32).map(|i| (i % 251) as u8).collect();
    let mut tree = Source::default();
    tree.put("/server.properties", file(b"motd=hello"));
    tree.put("/world", Entry::Folder);
    tree.put("/world/region", Entry::Folder);
    tree.put("/world/region/r.0.0.mca", file(&big));
    tree.put("/empty", Entry::Folder);
    tree.put("/nothing", file(b""));
    tree.put("/run.sh", file(b"echo"));
    tree.tree.get_mut("/run.sh").expect("entry").1 = 0o6755;
    tree.put("/shortcut", Entry::Link);
    tree.put("/pipe", Entry::Fifo);
    tree.put("/once.log", file(b"first"));
    tree.put("/always.log", file(b"first"));
    tree.changes.insert("/once.log".into(), 1);
    tree.changes.insert("/always.log".into(), usize::MAX);
    tree.also.push("lost\u{fffd}".into());
    let (source, from) = serve(tree).await;

    // Never installed.
    let server = rig.apply(&spec("normal")).await;
    let found = host_key(&mut rig, from.port).await;
    assert_eq!(found.fingerprint, from.fingerprint, "{}", found.error);
    let closed = host_key(&mut rig, 1).await;
    assert!(closed.fingerprint.is_empty() && !closed.error.is_empty());
    assert!(source.lock().expect("lock").passwords.is_empty());

    let ended = import(&mut rig, server, &from).await;
    assert_eq!(ended.error, "", "{}", rig.log());
    assert_eq!(ended.progress, 100);
    rig.state(server, ServerState::Offline, 30).await;

    let files = rig.server_dir(server);
    assert_eq!(read(&files, "server.properties"), b"motd=hello");
    assert_eq!(read(&files, "world/region/r.0.0.mca"), big);
    assert_eq!(read(&files, "once.log"), b"first and more");
    assert!(read(&files, "always.log").starts_with(b"first and more"));
    assert_eq!(read(&files, "nothing"), b"");
    assert!(files.join("empty").is_dir());
    for left_out in ["shortcut", "pipe", "lost\u{fffd}"] {
        assert!(
            files.join(left_out).symlink_metadata().is_err(),
            "{left_out}"
        );
    }
    let script = files.join("run.sh").metadata().expect("run.sh");
    assert_eq!(script.mode() & 0o7777, 0o755);
    assert_eq!(script.mtime(), i64::from(TIME));
    let folder = files.join("world").metadata().expect("world");
    assert_eq!(folder.mtime(), i64::from(TIME));

    let made = ended.backup.expect("what was made");
    assert!(made.sha256.is_empty() && !made.complete);
    let held: u64 = [
        "server.properties",
        "world/region/r.0.0.mca",
        "once.log",
        "always.log",
        "run.sh",
    ]
    .iter()
    .map(|path| files.join(path).metadata().expect("file").len())
    .sum();
    assert_eq!(made.size_bytes, held);
    let noted = |name: &str| made.notes.iter().filter(|n| n.starts_with(name)).count();
    for name in ["shortcut", "pipe", "lost", "always.log"] {
        assert_eq!(noted(name), 1, "{name}: {:?}", made.notes);
    }
    assert_eq!(made.notes.len(), 4, "{:?}", made.notes);
    assert_eq!(source.lock().expect("lock").writes, Vec::<String>::new());
    assert_eq!(staged(&rig), Vec::<String>::new());
    assert!(!rig.log().contains(PASSWORD));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hostile_source_changes_nothing() {
    let mut rig = Rig::new("import-hostile").await;
    let mut small = spec("normal");
    small.limits.as_mut().expect("limits").disk_bytes = 8 * MIB;
    let server = rig.installed(&small).await;
    let files = rig.server_dir(server);
    std::fs::write(files.join("kept"), b"kept").expect("write");

    let refused = |ended: FileJobStatus, why: &str, rig: &Rig| {
        assert!(ended.error.contains(why), "{why}: {}", ended.error);
        assert_eq!(read(&files, "kept"), b"kept", "{why}");
        assert_eq!(staged(rig), Vec::<String>::new(), "{why}");
    };

    // Another host key than the one that was confirmed: the password stays here.
    let (source, mut from) = serve(Source::default()).await;
    let right = from.fingerprint.clone();
    from.fingerprint = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into();
    let ended = import(&mut rig, server, &from).await;
    refused(ended, "host key", &rig);
    assert!(source.lock().expect("lock").passwords.is_empty());

    from.fingerprint = right;
    from.password = "wrong".into();
    let ended = import(&mut rig, server, &from).await;
    refused(ended, "did not accept", &rig);

    for name in ["a/b", "", "../../escape", "x\0y"] {
        let mut tree = Source::default();
        tree.put("/first", file(b"first"));
        tree.also.push(name.into());
        let (_, from) = serve(tree).await;
        let ended = import(&mut rig, server, &from).await;
        refused(ended, "no file can have", &rig);
    }

    let tree = Source {
        loops: true,
        ..Source::default()
    };
    let (_, from) = serve(tree).await;
    // Every path under it is in the tree, as far as anyone can tell.
    let ended = import(&mut rig, server, &from).await;
    refused(ended, "too long", &rig);

    // Listed as one byte, and without end.
    let mut tree = Source::default();
    tree.put("/endless", Entry::Endless);
    let (source, from) = serve(tree).await;
    let ended = import(&mut rig, server, &from).await;
    refused(ended, "disk limit", &rig);
    assert_eq!(source.lock().expect("lock").writes, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_that_is_ended_leaves_nothing() {
    let mut rig = Rig::new("import-ended").await;
    let server = rig.installed(&spec("normal")).await;
    let files = rig.server_dir(server);
    std::fs::write(files.join("kept"), b"kept").expect("write");
    let quiet = || {
        let mut tree = Source::default();
        tree.put("/a", file(b"a"));
        tree.put("/b", Entry::Silent);
        tree
    };

    let (source, from) = serve(quiet()).await;
    let id = begin(&mut rig, server, Operation::Import(from)).await;
    silent(&source, &mut rig).await;
    let cancel = Operation::Cancel(CancelBackup {
        backup_id: id.clone(),
    });
    begin(&mut rig, server, cancel).await;
    let cancelled = ended(&mut rig, &id).await;
    assert!(cancelled.error.contains("cancelled"), "{}", cancelled.error);
    assert_eq!(staged(&rig), Vec::<String>::new());

    let (_, from) = serve(quiet()).await;
    let started = std::time::Instant::now();
    let gave_up = import(&mut rig, server, &from).await;
    assert!(gave_up.error.contains("60 seconds"), "{}", gave_up.error);
    assert!(started.elapsed().as_secs() >= 55);
    assert_eq!(staged(&rig), Vec::<String>::new());
    assert_eq!(read(&files, "kept"), b"kept");

    let (source, from) = serve(quiet()).await;
    begin(&mut rig, server, Operation::Import(from)).await;
    silent(&source, &mut rig).await;
    rig.stop_daemon();
    assert_eq!(staged(&rig), Vec::<String>::new(), "{}", rig.log());
    assert_eq!(read(&files, "kept"), b"kept");
    rig.start_daemon().await;

    let (source, from) = serve(quiet()).await;
    begin(&mut rig, server, Operation::Import(from)).await;
    silent(&source, &mut rig).await;
    rig.delete(server).await;
    assert_eq!(staged(&rig), Vec::<String>::new());
    assert!(!files.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_directory_is_copied_and_private_addresses_need_leave() {
    let mut rig = Rig::new("import-directory").await;
    let server = rig.installed(&spec("normal")).await;
    let files = rig.server_dir(server);
    let tree = || {
        let mut tree = Source::default();
        tree.put("/outside", file(b"no"));
        for folder in ["/pack", "/pack/game", "/pack/game/in"] {
            tree.put(folder, Entry::Folder);
        }
        tree.put("/pack/game/a", file(b"a"));
        tree.put("/pack/game/in/b", file(b"b"));
        tree
    };

    let (_, mut from) = serve(tree()).await;
    from.private_allowed = false;
    let refused = import(&mut rig, server, &from).await;
    assert!(
        refused.error.contains("public address"),
        "{}",
        refused.error
    );
    let id = new_id().to_string();
    rig.send(panel_message::Message::HostKey(HostKeyRequest {
        id: id.clone(),
        host: "localhost".into(),
        port: from.port,
        private_allowed: false,
    }));
    rig.wait("a host key", 15, |rig| rig.host_keys.contains_key(&id))
        .await;
    let answer = rig.host_keys.remove(&id).expect("host key");
    assert!(answer.fingerprint.is_empty() && answer.error.contains("public address"));

    from.private_allowed = true;
    from.directory = "/pack/game".into();
    let done = import(&mut rig, server, &from).await;
    assert_eq!(done.error, "");
    assert_eq!(read(&files, "a"), b"a");
    assert_eq!(read(&files, "in/b"), b"b");
    assert!(!files.join("outside").exists() && !files.join("pack").exists());

    let (_, mut from) = serve(tree()).await;
    from.directory = String::new();
    let done = import(&mut rig, server, &from).await;
    assert_eq!(done.error, "");
    assert_eq!(read(&files, "outside"), b"no");
    assert_eq!(read(&files, "pack/game/a"), b"a");
}
