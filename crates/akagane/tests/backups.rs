//! Backups and restores against the real daemon. Like the other integration tests these need
//! root and Docker.

// Each test binary uses its own part of the support code.
#[allow(dead_code)]
mod support;

use std::{
    collections::BTreeMap,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use kurogane_proto::v1::{
    BackupMade, BackupPlace, BackupRequest, BackupUrl, CancelBackup, Chunk, CommandOutcome,
    CreateBackup, CreateDirectory, Delete, DownloadBackup, FileJobStatus, FileOutcome, FileRequest,
    Install, NodeMessage, OpenTransfer, PanelMessage, PowerAction, RemoveBackup, RestoreBackup,
    ServerState, TransferEnd, Upload, UploadBackup, backup_request::Operation, chunk,
    command::Action, file_request, node_message, open_transfer::Direction, panel_message,
};
use sha2::{Digest, Sha256};
use support::{MIB, Rig, new_id, spec};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use uuid::Uuid;

const NODE: BackupPlace = BackupPlace::Node;
const STORAGE: BackupPlace = BackupPlace::Storage;

fn create(place: BackupPlace) -> Operation {
    Operation::Create(CreateBackup {
        place: place.into(),
        moving: false,
    })
}

fn restore(backup: &str, place: BackupPlace, made: &BackupMade) -> Operation {
    Operation::Restore(RestoreBackup {
        backup_id: backup.into(),
        place: place.into(),
        size_bytes: made.size_bytes,
        sha256: made.sha256.clone(),
    })
}

fn cancel(backup: &str) -> Operation {
    Operation::Cancel(CancelBackup {
        backup_id: backup.into(),
    })
}

fn remove(backup: &str) -> Operation {
    Operation::Remove(RemoveBackup {
        backup_id: backup.into(),
    })
}

fn send(rig: &Rig, id: &str, server: Uuid, operation: Operation) {
    rig.send(panel_message::Message::Backup(BackupRequest {
        id: id.into(),
        server_id: server.to_string(),
        operation: Some(operation),
    }));
}

async fn answer(rig: &mut Rig, id: &str) -> FileOutcome {
    let key = id.to_owned();
    rig.wait("an answer", 30, |rig| rig.responses.contains_key(&key))
        .await;
    rig.responses.remove(id).expect("response").outcome()
}

async fn ask(rig: &mut Rig, server: Uuid, operation: Operation) -> FileOutcome {
    let id = new_id().to_string();
    send(rig, &id, server, operation);
    answer(rig, &id).await
}

async fn begin(rig: &mut Rig, server: Uuid, operation: Operation) -> String {
    let id = new_id().to_string();
    send(rig, &id, server, operation);
    assert_eq!(answer(rig, &id).await, FileOutcome::Ok);
    id
}

async fn ended(rig: &mut Rig, id: &str) -> FileJobStatus {
    let of = |rig: &Rig| {
        let mut jobs = rig.jobs.iter();
        jobs.find(|j| j.job_id == id && j.ended).cloned()
    };
    rig.wait("the end of a job", 90, |rig| of(rig).is_some())
        .await;
    of(rig).expect("job")
}

async fn job(rig: &mut Rig, server: Uuid, operation: Operation) -> FileJobStatus {
    let id = begin(rig, server, operation).await;
    ended(rig, &id).await
}

async fn back_up(rig: &mut Rig, server: Uuid, place: BackupPlace) -> (String, BackupMade) {
    let ended = job(rig, server, create(place)).await;
    assert_eq!(ended.error, "");
    assert_eq!(ended.progress, 100);
    (ended.job_id, ended.backup.expect("a backup"))
}

fn stored(rig: &Rig, server: Uuid, backup: &str) -> PathBuf {
    let directory = rig.data.join("backups").join(server.to_string());
    directory.join(format!("{backup}.tar.gz"))
}

/// What restores have in the staging area.
fn staged(rig: &Rig) -> usize {
    let staging = std::fs::read_dir(rig.data.join("servers/.staging"));
    staging.map_or(0, |entries| {
        let names = entries.map(|e| e.expect("entry").file_name());
        names
            .filter(|n| n.to_string_lossy().starts_with("re"))
            .count()
    })
}

type Tree = BTreeMap<PathBuf, (u32, u32, i64, Vec<u8>)>;

/// Everything below a directory: owner, mode, time, and a hash, or what a link says.
fn tree(root: &Path) -> Tree {
    let mut found = Tree::new();
    let mut open = vec![root.to_owned()];
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir).expect("read") {
            let path = entry.expect("entry").path();
            let meta = path.symlink_metadata().expect("metadata");
            let content = if meta.is_dir() {
                open.push(path.clone());
                Vec::new()
            } else if meta.is_symlink() {
                let target = std::fs::read_link(&path).expect("link");
                target.into_os_string().into_encoded_bytes()
            } else {
                Sha256::digest(std::fs::read(&path).expect("read")).to_vec()
            };
            let name = path.strip_prefix(root).expect("below").to_owned();
            found.insert(name, (meta.uid(), meta.mode(), meta.mtime(), content));
        }
    }
    found
}

/// Adds `mebibytes` that do not compress, and one of every kind of entry.
fn fill(dir: &Path, mebibytes: u64) {
    std::fs::create_dir_all(dir.join("world/empty")).expect("mkdir");
    let mut content = vec![0; usize::try_from(mebibytes * MIB).expect("size")];
    getrandom::fill(&mut content).expect("randomness");
    std::fs::write(dir.join("world/region"), content).expect("write");
    std::fs::write(dir.join("start"), "#!/bin/sh\n").expect("write");
    let mode = PermissionsExt::from_mode(0o750);
    std::fs::set_permissions(dir.join("start"), mode).expect("chmod");
    symlink("world/region", dir.join("inside")).expect("link");
    symlink("/etc/passwd", dir.join("outside")).expect("link");
    let all = dir.to_string_lossy().into_owned();
    support::run("chown", &["-hR", "988:988", &all]);
    for (path, date) in [
        ("world/region", "2001-02-03"),
        ("world/empty", "2002-02-03"),
        ("world", "2003-02-03"),
        ("inside", "2004-02-03"),
    ] {
        let path = dir.join(path).to_string_lossy().into_owned();
        support::run("touch", &["-h", "-d", date, &path]);
    }
}

/// Changes, removes and adds something.
fn spoil(dir: &Path) {
    std::fs::write(dir.join("start"), "changed").expect("write");
    std::fs::remove_file(dir.join("world/region")).expect("remove");
    std::fs::write(dir.join("world/new"), "new").expect("write");
}

/// Storage that keeps the parts of one object, and redirects what is asked of `/moved`.
#[derive(Clone, Default)]
struct Storage {
    parts: Arc<Mutex<BTreeMap<u32, Vec<u8>>>>,
    asked: Arc<Mutex<Vec<String>>>,
    /// Turns the next request away.
    failing: Arc<AtomicBool>,
    /// While true, nothing is answered.
    silent: Arc<AtomicBool>,
}

impl Storage {
    async fn start() -> (Self, String) {
        let storage = Self::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
        let address = format!("http://{}", listener.local_addr().expect("address"));
        let serving = storage.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let serving = serving.clone();
                tokio::spawn(async move { serving.serve(stream).await });
            }
        });
        (storage, address)
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().expect("lock").clone()
    }

    async fn serve(self, mut stream: TcpStream) -> Option<()> {
        let mut data = Vec::new();
        let end = loop {
            if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                break at + 4;
            }
            if stream.read_buf(&mut data).await.ok()? == 0 {
                return None;
            }
        };
        let head = String::from_utf8_lossy(&data[..end]).into_owned();
        let line = head.lines().next()?.to_owned();
        self.asked.lock().expect("lock").push(line.clone());
        let length = head.lines().find_map(|l| {
            let (name, value) = l.split_once(':')?;
            let found = name.eq_ignore_ascii_case("content-length");
            found.then(|| value.trim().parse::<usize>().ok())?
        });
        let mut body = data.split_off(end);
        while body.len() < length.unwrap_or(0) {
            if stream.read_buf(&mut body).await.ok()? == 0 {
                return None;
            }
        }
        while self.silent.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let refused = self.failing.swap(false, Ordering::SeqCst);
        let (status, header, content) = if refused {
            ("503 Slow Down", String::new(), Vec::new())
        } else if line.contains("/moved") {
            let to = "Location: /object?part=0\r\n".to_owned();
            ("302 Found", to, Vec::new())
        } else if line.starts_with("PUT") {
            let part = line.split("part=").nth(1)?.split('&').next()?;
            let part = part.parse().ok()?;
            self.parts.lock().expect("lock").insert(part, body);
            ("200 OK", format!("ETag: \"tag{part}\"\r\n"), Vec::new())
        } else {
            let parts = self.parts.lock().expect("lock");
            let whole = parts.values().flatten().copied().collect();
            ("200 OK", String::new(), whole)
        };
        let length = content.len();
        let answer = format!(
            "HTTP/1.1 {status}\r\n{header}Content-Length: {length}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(answer.as_bytes()).await.ok()?;
        stream.write_all(&content).await.ok()
    }
}

/// Gives the daemon the addresses it asks for.
fn give_addresses(rig: &Rig, base: &str, private_allowed: bool) {
    let base = base.to_owned();
    rig.respond_with(Box::new(move |message: &NodeMessage| {
        let Some(node_message::Message::BackupUrl(asked)) = &message.message else {
            return None;
        };
        let url = BackupUrl {
            id: asked.id.clone(),
            url: format!("{base}?part={}&Signature=verysecret", asked.part),
            private_allowed,
        };
        Some(PanelMessage {
            message: Some(panel_message::Message::BackupUrl(url)),
        })
    }));
}

/// An installed server that is off, with room for `disk` MiB.
async fn server(rig: &mut Rig, disk: u64) -> (Uuid, PathBuf) {
    let mut settings = spec("echo");
    settings.limits.as_mut().expect("limits").disk_bytes = disk * MIB;
    let id = rig.installed(&settings).await;
    (id, rig.server_dir(id))
}

/// The backup as the panel downloads it, or how it was refused.
async fn download(rig: &mut Rig, server: Uuid, backup: &str) -> Result<Vec<u8>, FileOutcome> {
    let direction = Direction::DownloadBackup(DownloadBackup {
        backup_id: backup.into(),
    });
    rig.send(panel_message::Message::Transfer(OpenTransfer {
        id: new_id().to_string(),
        server_id: server.to_string(),
        path: String::new(),
        direction: Some(direction),
    }));
    let long = Duration::from_secs(30);
    let opened = timeout(long, rig.transfers.recv()).await.expect("in time");
    let mut transfer = opened.expect("a transfer");
    let mut content = Vec::new();
    loop {
        let next = timeout(long, transfer.inbound.message()).await;
        let next = next.expect("in time").expect("a chunk").expect("no end");
        match next.chunk.expect("a chunk") {
            chunk::Chunk::Data(data) => content.extend(data),
            chunk::Chunk::End(end) if end.outcome() == FileOutcome::Ok => return Ok(content),
            chunk::Chunk::End(end) => return Err(end.outcome()),
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_on_the_nodes_disk_is_restored_downloaded_and_removed() {
    let mut rig = Rig::new("backups-node").await;
    let (id, dir) = server(&mut rig, 100).await;
    fill(&dir, 5);
    let before = tree(&dir);
    let (backup, made) = back_up(&mut rig, id, NODE).await;
    let path = stored(&rig, id, &backup);
    let content = std::fs::read(&path).expect("archive");
    assert_eq!(made.size_bytes, content.len() as u64);
    assert_eq!(made.sha256, Sha256::digest(&content).to_vec());
    assert!(made.etags.is_empty() && made.notes.is_empty(), "{made:?}");
    // The same request again begins nothing.
    let count = rig.jobs.len();
    send(&rig, &backup, id, create(NODE));
    assert_eq!(answer(&mut rig, &backup).await, FileOutcome::Ok);
    rig.pause(Duration::from_millis(500)).await;
    assert_eq!(rig.jobs.len(), count);

    // Not while it runs.
    rig.accept(id, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(id, ServerState::Running, 60).await;
    let refused = ask(&mut rig, id, restore(&backup, NODE, &made)).await;
    assert_eq!(refused, FileOutcome::Busy);
    rig.accept(id, Action::Power(PowerAction::Kill.into()))
        .await;
    rig.state(id, ServerState::Offline, 60).await;

    spoil(&dir);
    assert_ne!(tree(&dir), before);
    let done = job(&mut rig, id, restore(&backup, NODE, &made)).await;
    assert_eq!(done.error, "");
    assert_eq!(tree(&dir), before);
    assert_eq!(staged(&rig), 0);
    assert!(!rig.data.join("restores").join(id.to_string()).exists());
    // It still runs.
    rig.accept(id, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(id, ServerState::Running, 60).await;
    rig.accept(id, Action::Power(PowerAction::Kill.into()))
        .await;
    rig.state(id, ServerState::Offline, 60).await;

    // An archive that is not the one that was made changes nothing.
    spoil(&dir);
    let spoiled = tree(&dir);
    let mut wrong = made.clone();
    wrong.sha256[0] ^= 1;
    let failed = job(&mut rig, id, restore(&backup, NODE, &wrong)).await;
    assert!(failed.error.contains("not the one"), "{failed:?}");
    std::fs::write(&path, &content[..content.len() - 100]).expect("write");
    let failed = job(&mut rig, id, restore(&backup, NODE, &made)).await;
    assert_ne!(failed.error, "");
    std::fs::write(&path, &content).expect("write");
    let missing = restore(&new_id().to_string(), NODE, &made);
    let failed = job(&mut rig, id, missing).await;
    assert!(failed.error.contains("not on this node"), "{failed:?}");
    assert_eq!(tree(&dir), spoiled);
    assert_eq!(staged(&rig), 0);

    // The server goes, and its backup stays until it is removed.
    rig.delete(id).await;
    let got = download(&mut rig, id, &backup).await.expect("download");
    assert!(got == content);
    let escaping = download(&mut rig, id, "../../state").await;
    assert_eq!(escaping, Err(FileOutcome::Invalid));
    let escaping = ask(&mut rig, id, remove("../../state")).await;
    assert_eq!(escaping, FileOutcome::Invalid);
    assert_eq!(ask(&mut rig, id, remove(&backup)).await, FileOutcome::Ok);
    assert!(!path.exists());
    assert_eq!(ask(&mut rig, id, remove(&backup)).await, FileOutcome::Ok);
    let gone = download(&mut rig, id, &backup).await;
    assert_eq!(gone, Err(FileOutcome::NotFound));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_in_storage_is_sent_in_parts_and_restored() {
    let mut rig = Rig::new("backups-storage").await;
    // The address is a secret, however much is logged.
    rig.kill_daemon();
    rig.env = vec![("RUST_LOG", "trace")];
    rig.start_daemon().await;
    let (storage, address) = Storage::start().await;
    give_addresses(&rig, &format!("{address}/object"), true);
    let (id, dir) = server(&mut rig, 200).await;
    fill(&dir, 70);
    let before = tree(&dir);
    storage.failing.store(true, Ordering::SeqCst);
    let (backup, made) = back_up(&mut rig, id, STORAGE).await;
    assert_eq!(made.etags, ["\"tag1\"", "\"tag2\""]);
    {
        let parts = storage.parts.lock().expect("lock");
        assert_eq!(parts[&1].len() as u64, 64 * MIB);
        let whole: Vec<u8> = parts.values().flatten().copied().collect();
        assert_eq!(made.size_bytes, whole.len() as u64);
        assert_eq!(made.sha256, Sha256::digest(&whole).to_vec());
    }
    assert!(!rig.data.join("backups").join(id.to_string()).exists());

    spoil(&dir);
    let spoiled = tree(&dir);
    // A private address nobody allowed is not even connected to.
    let asked = storage.asked().len();
    let https = address.replace("http:", "https:");
    give_addresses(&rig, &format!("{https}/object"), false);
    let failed = job(&mut rig, id, restore(&backup, STORAGE, &made)).await;
    assert!(failed.error.contains("not public"), "{failed:?}");
    let failed = job(&mut rig, id, create(STORAGE)).await;
    assert!(failed.error.contains("not public"), "{failed:?}");
    assert_eq!(storage.asked().len(), asked);
    // A redirect is not followed.
    give_addresses(&rig, &format!("{address}/moved"), true);
    let failed = job(&mut rig, id, restore(&backup, STORAGE, &made)).await;
    assert!(failed.error.contains("302"), "{failed:?}");
    assert!(
        storage.asked()[asked..]
            .iter()
            .all(|l| l.contains("/moved"))
    );
    assert_eq!(tree(&dir), spoiled);

    give_addresses(&rig, &format!("{address}/object"), true);
    let done = job(&mut rig, id, restore(&backup, STORAGE, &made)).await;
    assert_eq!(done.error, "");
    assert_eq!(tree(&dir), before);
    // One that is cut short changes nothing.
    storage.parts.lock().expect("lock").remove(&2);
    let failed = job(&mut rig, id, restore(&backup, STORAGE, &made)).await;
    assert_ne!(failed.error, "");
    assert_eq!(tree(&dir), before);
    assert_eq!(staged(&rig), 0);
    assert!(rig.jobs.iter().all(|j| !j.error.contains("verysecret")));
    assert!(!rig.log().contains("verysecret"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_backup_leaves_nothing() {
    let mut rig = Rig::new("backups-cancel").await;
    let (storage, address) = Storage::start().await;
    give_addresses(&rig, &format!("{address}/object"), true);
    let (id, dir) = server(&mut rig, 200).await;
    fill(&dir, 60);
    let backup = begin(&mut rig, id, create(NODE)).await;
    let other = ask(&mut rig, id, create(NODE)).await;
    assert_eq!(other, FileOutcome::Busy);
    let directory = rig.data.join("backups").join(id.to_string());
    let partial = format!(".{backup}-");
    rig.wait("a part of the archive", 30, |_| {
        let entries = std::fs::read_dir(&directory)
            .into_iter()
            .flatten()
            .flatten();
        entries
            .filter(|e| e.file_name().to_string_lossy().starts_with(&partial))
            .any(|e| e.metadata().is_ok_and(|m| m.len() > 0))
    })
    .await;
    assert_eq!(ask(&mut rig, id, cancel(&backup)).await, FileOutcome::Ok);
    let status = ended(&mut rig, &backup).await;
    assert!(status.error.contains("cancelled"), "{status:?}");
    let left = std::fs::read_dir(rig.data.join("backups").join(id.to_string()));
    assert_eq!(left.map_or(0, Iterator::count), 0);

    // Also while the storage does not answer.
    storage.silent.store(true, Ordering::SeqCst);
    let backup = begin(&mut rig, id, create(STORAGE)).await;
    let sent = storage.clone();
    rig.wait("a part", 60, |_| !sent.asked().is_empty()).await;
    assert_eq!(ask(&mut rig, id, cancel(&backup)).await, FileOutcome::Ok);
    let status = ended(&mut rig, &backup).await;
    assert!(status.error.contains("cancelled"), "{status:?}");

    // Deleting the server ends one too.
    let count = storage.asked().len();
    let backup = begin(&mut rig, id, create(STORAGE)).await;
    let sent = storage.clone();
    rig.wait("a part", 60, |_| sent.asked().len() > count).await;
    rig.delete(id).await;
    assert_ne!(ended(&mut rig, &backup).await.error, "");
    assert!(!dir.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_else_happens_to_a_server_that_is_being_restored() {
    let mut rig = Rig::new("backups-busy").await;
    let (storage, address) = Storage::start().await;
    give_addresses(&rig, &format!("{address}/object"), true);
    let (id, dir) = server(&mut rig, 100).await;
    fill(&dir, 1);
    let before = tree(&dir);
    let (backup, made) = back_up(&mut rig, id, STORAGE).await;
    let asked = storage.asked().len();
    storage.silent.store(true, Ordering::SeqCst);
    let first = begin(&mut rig, id, restore(&backup, STORAGE, &made)).await;
    let conflict = CommandOutcome::Conflict;
    assert_eq!(rig.power(id, PowerAction::Start).await, conflict);
    let install = Action::Install(Install {});
    assert_eq!(rig.command(id, install.clone()).await, conflict);
    assert_eq!(ask(&mut rig, id, create(NODE)).await, FileOutcome::Busy);
    let request = new_id().to_string();
    let path = "made".into();
    rig.send(panel_message::Message::File(FileRequest {
        id: request.clone(),
        server_id: id.to_string(),
        operation: Some(file_request::Operation::CreateDirectory(CreateDirectory {
            path,
        })),
    }));
    assert_eq!(answer(&mut rig, &request).await, FileOutcome::Busy);
    let sent = storage.clone();
    rig.wait("a request", 30, |_| sent.asked().len() > asked)
        .await;

    // A daemon that dies now has changed nothing, and says that the job ended.
    rig.kill_daemon();
    rig.start_daemon().await;
    let hello = rig.hellos.last().expect("hello");
    let mut jobs = hello.file_jobs.iter();
    let job_of = jobs.find(|j| j.job_id == first).expect("job");
    assert!(job_of.ended && !job_of.error.is_empty(), "{job_of:?}");
    assert_eq!(tree(&dir), before);
    assert_eq!(staged(&rig), 0);

    // Deleting the server ends a restore.
    let asked = storage.asked().len();
    let second = begin(&mut rig, id, restore(&backup, STORAGE, &made)).await;
    let sent = storage.clone();
    rig.wait("a request", 30, |_| sent.asked().len() > asked)
        .await;
    let delete = rig.command(id, Action::Delete(Delete {})).await;
    assert_eq!(delete, CommandOutcome::Accepted);
    assert_ne!(ended(&mut rig, &second).await.error, "");
    rig.delete(id).await;
    assert!(!dir.exists());
    assert_eq!(staged(&rig), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exchange_is_finished_at_the_next_start_or_was_never_begun() {
    let mut rig = Rig::new("backups-crash").await;
    let (id, dir) = server(&mut rig, 100).await;
    let staging = rig.data.join("servers/.staging");
    let marker = rig.data.join("restores").join(id.to_string());
    let unpacked = staging.join(format!("restored-{id}"));
    let replaced = staging.join(format!("replaced-{id}"));
    let unpack = |name: &str| {
        std::fs::create_dir_all(&unpacked).expect("mkdir");
        std::fs::write(unpacked.join(name), "new").expect("write");
    };
    let before = tree(&dir);

    // Without the marker, what was unpacked may be a part.
    rig.kill_daemon();
    unpack("partial");
    rig.start_daemon().await;
    assert_eq!(tree(&dir), before);
    assert_eq!(staged(&rig), 0);

    // With it, from before the first rename and from between the two.
    for (name, between) in [("one", false), ("two", true)] {
        rig.kill_daemon();
        unpack(name);
        std::fs::create_dir_all(marker.parent().expect("parent")).expect("mkdir");
        let job = new_id().to_string();
        std::fs::write(&marker, &job).expect("marker");
        if between {
            std::fs::rename(&dir, &replaced).expect("rename");
        }
        rig.start_daemon().await;
        let names: Vec<_> = tree(&dir).into_keys().collect();
        assert_eq!(names, [Path::new(name)]);
        assert_eq!(staged(&rig), 0);
        assert!(!marker.exists());
        let hello = rig.hellos.last().expect("hello");
        let mut jobs = hello.file_jobs.iter();
        let status = jobs.find(|j| j.job_id == job).expect("job");
        assert!(status.ended && status.error.is_empty(), "{status:?}");
        rig.state(id, ServerState::Offline, 10).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_whose_install_failed_is_off_after_a_restore() {
    let mut rig = Rig::new("backups-failed").await;
    let (id, dir) = server(&mut rig, 100).await;
    let before = tree(&dir);
    let (backup, made) = back_up(&mut rig, id, NODE).await;
    let mut settings = spec("echo");
    settings.install.as_mut().expect("install").script = "touch half; exit 1".into();
    rig.accept(id, Action::Apply(settings)).await;
    rig.accept(id, Action::Install(Install {})).await;
    rig.state(id, ServerState::InstallFailed, 60).await;
    let done = job(&mut rig, id, restore(&backup, NODE, &made)).await;
    assert_eq!(done.error, "");
    rig.state(id, ServerState::Offline, 10).await;
    assert_eq!(tree(&dir), before);
    assert_eq!(
        rig.power(id, PowerAction::Start).await,
        CommandOutcome::Accepted
    );
    rig.state(id, ServerState::Running, 60).await;
}

/// The panel sending a backup of another node to this one. `ended` false leaves off the end.
async fn upload(
    rig: &mut Rig,
    server: Uuid,
    backup: &str,
    size: u64,
    sha256: &[u8],
    content: &[u8],
    ended: bool,
) -> Option<(FileOutcome, String)> {
    let direction = Direction::UploadBackup(UploadBackup {
        backup_id: backup.into(),
        size_bytes: size,
        sha256: sha256.to_vec(),
    });
    rig.send(panel_message::Message::Transfer(OpenTransfer {
        id: new_id().to_string(),
        server_id: server.to_string(),
        path: String::new(),
        direction: Some(direction),
    }));
    let long = Duration::from_secs(30);
    let opened = timeout(long, rig.transfers.recv()).await.expect("in time");
    let mut transfer = opened.expect("a transfer");
    for data in content.chunks(64 * 1024) {
        let chunk = Chunk {
            chunk: Some(chunk::Chunk::Data(data.to_vec())),
        };
        if transfer.out.send(Ok(chunk)).await.is_err() {
            break;
        }
    }
    if !ended {
        return None;
    }
    let end = TransferEnd {
        outcome: FileOutcome::Ok.into(),
        ..Default::default()
    };
    let chunk = Chunk {
        chunk: Some(chunk::Chunk::End(end)),
    };
    // One that is answered at once may have gone already.
    let _ = transfer.out.send(Ok(chunk)).await;
    let next = timeout(long, transfer.inbound.message()).await;
    let next = next.expect("in time").expect("a chunk").expect("an end");
    match next.chunk {
        Some(chunk::Chunk::End(end)) => Some((end.outcome(), end.detail)),
        other => panic!("not an end: {other:?}"),
    }
}

/// The names in a server's directory of backups.
fn kept(rig: &Rig, server: Uuid) -> Vec<String> {
    let directory = rig.data.join("backups").join(server.to_string());
    let entries = std::fs::read_dir(directory).into_iter().flatten();
    entries
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_from_another_node_is_taken_and_restored_on_a_server_never_installed() {
    let mut rig = Rig::new("backups-move").await;
    let (old, dir) = server(&mut rig, 100).await;
    fill(&dir, 5);
    let before = tree(&dir);
    let (backup, made) = back_up(&mut rig, old, NODE).await;
    let content = std::fs::read(stored(&rig, old, &backup)).expect("archive");
    let (size, hash) = (made.size_bytes, made.sha256.as_slice());

    // A server this daemon has never heard of.
    let new = new_id();
    let mut wrong = hash.to_vec();
    wrong[0] ^= 1;
    let refused = upload(&mut rig, new, &backup, size, &wrong, &content, true).await;
    assert_eq!(refused.expect("answer").0, FileOutcome::Invalid);
    assert_eq!(kept(&rig, new), [""; 0]);
    let mut longer = content.clone();
    longer.extend(vec![0; 1 << 20]);
    let refused = upload(&mut rig, new, &backup, size, hash, &longer, true).await;
    assert_eq!(refused.expect("answer").0, FileOutcome::Invalid);
    assert_eq!(kept(&rig, new), [""; 0]);
    let short = &content[..content.len() - 1];
    let refused = upload(&mut rig, new, &backup, size, hash, short, true).await;
    assert_eq!(refused.expect("answer").0, FileOutcome::Invalid);
    assert_eq!(kept(&rig, new), [""; 0]);
    let refused = upload(&mut rig, new, "../../state", size, hash, &content, true).await;
    assert_eq!(refused.expect("answer").0, FileOutcome::Invalid);
    // Broken off before the end.
    assert!(
        upload(&mut rig, new, &backup, size, hash, short, false)
            .await
            .is_none()
    );
    rig.wait("nothing left", 30, |rig| kept(rig, new).is_empty())
        .await;

    let taken = upload(&mut rig, new, &backup, size, hash, &content, true).await;
    assert_eq!(taken, Some((FileOutcome::Ok, String::new())));
    let path = stored(&rig, new, &backup);
    assert_eq!(std::fs::read(&path).expect("archive"), content);
    assert_eq!(kept(&rig, new), [format!("{backup}.tar.gz")]);
    // Again, and answered without the content.
    let again = upload(&mut rig, new, &backup, size, hash, &[], true).await;
    assert_eq!(again, Some((FileOutcome::Ok, String::new())));
    assert_eq!(std::fs::read(&path).expect("archive"), content);

    // Still not held: a removal of the server knows nothing of it.
    let delete = Action::Delete(Delete {});
    assert_eq!(
        rig.command(new, delete).await,
        CommandOutcome::UnknownServer
    );
    assert!(path.exists());

    let mut wanted = spec("echo");
    wanted.limits.as_mut().expect("limits").disk_bytes = 100 * MIB;
    rig.accept(new, Action::Apply(wanted)).await;
    rig.state(new, ServerState::Created, 10).await;
    let done = job(&mut rig, new, restore(&backup, NODE, &made)).await;
    assert_eq!(done.error, "");
    rig.state(new, ServerState::Offline, 30).await;
    assert_eq!(tree(&rig.server_dir(new)), before);
    assert_eq!(staged(&rig), 0);
    rig.accept(new, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(new, ServerState::Running, 60).await;
    rig.delete(new).await;
    assert_eq!(ask(&mut rig, new, remove(&backup)).await, FileOutcome::Ok);
    assert_eq!(kept(&rig, new), [""; 0]);

    // One that was added and never installed can be deleted too, and its backup removed
    // when the node never held the server.
    let never = rig.apply(&spec("echo")).await;
    rig.delete(never).await;
    let stranger = new_id();
    let taken = upload(&mut rig, stranger, &backup, size, hash, &content, true).await;
    assert_eq!(taken.expect("answer").0, FileOutcome::Ok);
    assert_eq!(
        ask(&mut rig, stranger, remove(&backup)).await,
        FileOutcome::Ok
    );
    assert!(!stored(&rig, stranger, &backup).exists());
    rig.delete(old).await;
}

/// What the panel asks for before it moves a server away.
fn depart() -> Operation {
    Operation::Create(CreateBackup {
        place: NODE.into(),
        moving: true,
    })
}

/// Asks for an upload, as a browser's would come through the panel.
fn ask_upload(rig: &Rig, server: Uuid, path: &str) {
    rig.send(panel_message::Message::Transfer(OpenTransfer {
        id: new_id().to_string(),
        server_id: server.to_string(),
        path: path.into(),
        direction: Some(Direction::Upload(Upload {
            create_only: false,
            expected_version: None,
            size_bytes: None,
        })),
    }));
}

async fn opened(rig: &mut Rig) -> support::Transfer {
    let opened = timeout(Duration::from_secs(30), rig.transfers.recv()).await;
    opened.expect("in time").expect("a transfer")
}

/// Sends the rest of an upload and ends it. Returns what the daemon said.
async fn finish(mut transfer: support::Transfer) -> FileOutcome {
    let end = TransferEnd {
        outcome: FileOutcome::Ok.into(),
        ..Default::default()
    };
    for part in [
        chunk::Chunk::Data(b"the rest".to_vec()),
        chunk::Chunk::End(end),
    ] {
        // One that was refused may have gone already.
        let _ = transfer.out.send(Ok(Chunk { chunk: Some(part) })).await;
    }
    let next = timeout(Duration::from_secs(30), transfer.inbound.message()).await;
    let next = next.expect("in time").expect("a chunk").expect("an end");
    match next.chunk {
        Some(chunk::Chunk::End(end)) => end.outcome(),
        other => panic!("not an end: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_leaves_is_not_changed_by_what_began_before() {
    let mut rig = Rig::new("backups-leave").await;
    let (id, dir) = server(&mut rig, 100).await;
    let start = PowerAction::Start;
    assert_eq!(rig.power(id, start).await, CommandOutcome::Accepted);
    rig.state(id, ServerState::Running, 60).await;
    assert_eq!(ask(&mut rig, id, depart()).await, FileOutcome::Busy);
    assert_eq!(
        rig.status(id).map(|s| s.state()),
        Some(ServerState::Running)
    );
    let stop = PowerAction::Stop;
    assert_eq!(rig.power(id, stop).await, CommandOutcome::Accepted);
    rig.state(id, ServerState::Offline, 60).await;

    // One that has sent a part and stalls, and one that may not have begun at all.
    ask_upload(&rig, id, "stalled");
    let stalled = opened(&mut rig).await;
    let part = Chunk {
        chunk: Some(chunk::Chunk::Data(b"a part".to_vec())),
    };
    stalled.out.send(Ok(part)).await.expect("sent");
    rig.pause(Duration::from_secs(1)).await;
    ask_upload(&rig, id, "late");
    let done = job(&mut rig, id, depart()).await;
    assert_eq!(done.error, "");
    assert!(done.backup.expect("a backup").complete);
    let late = opened(&mut rig).await;
    assert_eq!(finish(stalled).await, FileOutcome::Busy);
    assert_eq!(finish(late).await, FileOutcome::Busy);
    assert!(!dir.join("stalled").exists());
    assert!(!dir.join("late").exists());

    // The move failed, say: it is used again at once.
    ask_upload(&rig, id, "after");
    let after = opened(&mut rig).await;
    assert_eq!(finish(after).await, FileOutcome::Ok);
    assert!(dir.join("after").exists());
    assert_eq!(rig.power(id, start).await, CommandOutcome::Accepted);
    rig.state(id, ServerState::Running, 60).await;

    // One that waits to be started again after a crash does not.
    let crashing = rig.installed(&spec("crash")).await;
    assert_eq!(rig.power(crashing, start).await, CommandOutcome::Accepted);
    rig.state(crashing, ServerState::Crashed, 60).await;
    assert_eq!(job(&mut rig, crashing, depart()).await.error, "");
    rig.line(crashing, "automatic restart was cancelled", 10)
        .await;
    rig.pause(Duration::from_secs(8)).await;
    let state = rig.status(crashing).map(|s| s.state());
    assert_eq!(state, Some(ServerState::Crashed));

    // What the panel is told after a restart says the same.
    rig.stop_daemon();
    rig.start_daemon().await;
    let hello = rig.hellos.last().expect("hello");
    let mut jobs = hello.file_jobs.iter();
    let told = jobs.find(|j| j.job_id == done.job_id).expect("job");
    assert!(told.backup.as_ref().is_some_and(|b| b.complete), "{told:?}");
    rig.delete(id).await;
    rig.delete(crashing).await;
}
