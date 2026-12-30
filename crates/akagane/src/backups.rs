//! Backups: made from a server's files, kept on this node's disk or sent to storage, and put
//! back in the place of what the server has.
//!
//! A restore is a job of the server's own task, so nothing else can happen to the server
//! meanwhile. Only once the whole archive is unpacked beside the server's files and is the
//! right one is a marker written, and then the two directories change places. A daemon that
//! finds the marker when it starts finishes that. An import is a restore whose files are read
//! from a source instead of an archive.

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::Context as _;
use kurogane_core::lifecycle::State;
use kurogane_proto::v1::{
    BackupMade, BackupPlace, BackupRequest, BackupUrl, BackupUrlRequest, FileJobStatus,
    FileOutcome, ImportFiles, RestoreBackup, UploadBackup, backup_request::Operation,
};
use prost::bytes::Bytes;
use sha2::{Digest as _, Sha256};
use tokio::{runtime::Handle, sync::mpsc, time::Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    console::now_ms,
    docker::{Engine, Kind},
    files::{self, FileError, Files},
    identity::sync_dir,
    jobs::{self, Job, JobEnd, short_of_space},
    node::Node,
    requests::{self, Claim, Progress},
    server,
    storage::{self, Failure},
    store::Store,
    tree,
};

mod import;

pub use import::host_key;

const PART_BYTES: usize = 64 * 1024 * 1024;
/// Storage takes no more parts of one object.
const MAX_PARTS: u32 = 10_000;
/// Waited before a part, or the beginning of a download, is tried again.
const AGAIN: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(15),
];
/// How long the panel may be away while an address is needed.
const PANEL_AWAY: Duration = Duration::from_secs(5 * 60);
const PANEL_ANSWER: Duration = Duration::from_secs(30);
/// Written between two looks at how full the disk is.
const LOOK_EVERY: u64 = 16 * 1024 * 1024;
/// How long work waits for what is still going through or changing the server's files.
const SETTLE: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_secs(2);

const WRONG: FileError = FileError::Invalid("The archive is not the one that was backed up");

type Result<T, E = FileError> = std::result::Result<T, E>;

fn directory(data: &Path, server: Uuid) -> PathBuf {
    data.join("backups").join(server.to_string())
}

fn archive(data: &Path, server: Uuid, backup: Uuid) -> PathBuf {
    directory(data, server).join(format!("{backup}.tar.gz"))
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Held while a server's directory is made and gets its first file, and while an empty one is
/// removed, so that none goes from under a backup that begins.
static DIRECTORIES: Mutex<()> = Mutex::new(());

/// Removes a backup from this node's disk, and the directory with the last of a server's.
fn discard(data: &Path, server: Uuid, backup: Uuid) -> io::Result<()> {
    remove_file(&archive(data, server, backup))?;
    let _held = DIRECTORIES.lock().unwrap_or_else(PoisonError::into_inner);
    match fs::remove_dir(directory(data, server)) {
        Err(error)
            if !matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Err(error)
        }
        _ => Ok(()),
    }
}

fn there(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Opens a backup on this node's disk, for its download.
pub fn open(data: &Path, server: &str, backup: &str) -> Result<File> {
    let id = |text| Uuid::parse_str(text).map_err(|_| FileError::Invalid("That is not a UUID"));
    Ok(File::open(archive(data, id(server)?, id(backup)?))?)
}

/// Removes what earlier runs did not finish writing, and directories without backups.
pub fn sweep(data: &Path) -> io::Result<()> {
    let servers = match fs::read_dir(data.join("backups")) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        servers => servers?,
    };
    for server in servers {
        let server = server?;
        // Anything else there is not the daemon's.
        let name = server.file_name();
        if name
            .to_str()
            .is_none_or(|name| Uuid::parse_str(name).is_err())
        {
            continue;
        }
        let server = server.path();
        for entry in fs::read_dir(&server)? {
            let entry = entry?;
            if entry.file_name().as_encoded_bytes().starts_with(b".") {
                remove_file(&entry.path())?;
            }
        }
        match fs::remove_dir(&server) {
            Err(error) if error.kind() != ErrorKind::DirectoryNotEmpty => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

/// Takes a request in, without waiting: what it begins is known before the next request, so
/// a cancel never overtakes what it cancels.
pub fn accept(node: &Arc<Node>, request: BackupRequest) {
    let answer = |outcome, detail: &str| requests::answer(node, &request.id, outcome, detail);
    let (Ok(id), Ok(server)) = (
        Uuid::parse_str(&request.id),
        Uuid::parse_str(&request.server_id),
    ) else {
        return answer(FileOutcome::Invalid, "The IDs are not UUIDs");
    };
    match request.operation {
        None => answer(FileOutcome::Invalid, "Nothing was asked for"),
        Some(Operation::Import(source)) => {
            if source.fingerprint.is_empty() {
                return answer(FileOutcome::Invalid, "The source's host key is not named");
            }
            put_back(node, id, server, Order::Source(source));
        }
        Some(Operation::Cancel(cancel)) => {
            if let Ok(backup) = Uuid::parse_str(&cancel.backup_id)
                && let Some(stop) = node.shared().creating.get(&backup)
            {
                stop.cancel();
            }
            answer(FileOutcome::Ok, "");
        }
        Some(Operation::Remove(remove)) => {
            let Ok(backup) = Uuid::parse_str(&remove.backup_id) else {
                return answer(FileOutcome::Invalid, "The backup ID is not a UUID");
            };
            let Ok(place) = node.waiting.clone().try_acquire_owned() else {
                return answer(FileOutcome::Busy, "The node has too many requests waiting");
            };
            let node = node.clone();
            tokio::task::spawn_blocking(move || {
                let _place = place;
                match discard(&node.engine.settings.data_dir, server, backup) {
                    Ok(()) => requests::answer(&node, &request.id, FileOutcome::Ok, ""),
                    Err(error) => {
                        tracing::error!(%server, %backup, %error, "could not remove a backup");
                        let detail = error.to_string();
                        requests::answer(&node, &request.id, FileOutcome::Failed, &detail);
                    }
                }
            });
        }
        Some(Operation::Create(create)) => {
            let Some(files) = node.files(server) else {
                return answer(
                    FileOutcome::UnknownServer,
                    "This node does not hold that server",
                );
            };
            let place = create.place();
            if place == BackupPlace::Unspecified {
                return answer(FileOutcome::Invalid, "The backup has no place");
            }
            let stop = node.stopping.child_token();
            let claimed = {
                let mut shared = node.shared();
                // An earlier one, repeated, is answered whatever the server does now.
                if !shared.jobs.known(&id.to_string()) && files.is_busy() {
                    drop(shared);
                    return answer(FileOutcome::Busy, &FileError::Busy.to_string());
                }
                let claimed = shared.jobs.claim(&id.to_string(), &server.to_string());
                if matches!(claimed, Claim::Begin(_)) {
                    shared.creating.insert(id, stop.clone());
                }
                claimed
            };
            let status = match claimed {
                Claim::Begin(status) => status,
                Claim::Known => return answer(FileOutcome::Ok, ""),
                Claim::Busy => return answer(FileOutcome::Busy, requests::ANOTHER),
            };
            let moving = create.moving;
            let create = Create {
                node: node.clone(),
                files,
                server,
                backup: id,
                stop,
            };
            if !moving {
                tokio::spawn(create.run(place, status));
                return;
            }
            // The server itself has to say whether it is off.
            let departure = Departure {
                status,
                place,
                create,
            };
            if !node.pass(server, server::Message::Leave(Box::new(departure))) {
                refuse(node, id);
            }
        }
        Some(Operation::Restore(order)) => {
            let wrong = Uuid::parse_str(&order.backup_id).is_err()
                || order.place() == BackupPlace::Unspecified
                || order.sha256.len() != 32;
            if wrong {
                return answer(FileOutcome::Invalid, "The backup is not fully named");
            }
            put_back(node, id, server, Order::Backup(order));
        }
    }
}

/// Hands a restore or an import to its server, which alone can say whether it may begin.
fn put_back(node: &Arc<Node>, id: Uuid, server: Uuid, order: Order) {
    let answer = |outcome, detail: &str| requests::answer(node, &id.to_string(), outcome, detail);
    let stop = node.stopping.child_token();
    let claimed = {
        let mut shared = node.shared();
        let claimed = shared.jobs.claim(&id.to_string(), &server.to_string());
        // A cancel finds it from here on.
        if matches!(claimed, Claim::Begin(_)) && matches!(order, Order::Source(_)) {
            shared.creating.insert(id, stop.clone());
        }
        claimed
    };
    let status = match claimed {
        Claim::Begin(status) => status,
        Claim::Known => return answer(FileOutcome::Ok, ""),
        Claim::Busy => return answer(FileOutcome::Busy, requests::ANOTHER),
    };
    let message = server::Message::Restore(Box::new(Restore {
        status,
        order,
        stop,
    }));
    if !node.pass(server, message) {
        {
            let mut shared = node.shared();
            shared.jobs.unclaim(&id.to_string());
            shared.creating.remove(&id);
        }
        let outcome = match node.files(server) {
            Some(_) => FileOutcome::Busy,
            None => FileOutcome::UnknownServer,
        };
        answer(outcome, "The server cannot be restored now");
    }
}

/// Refuses to fill the node's disk.
struct Room {
    path: PathBuf,
    unchecked: u64,
}

impl Room {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            // The first byte is already looked at.
            unchecked: LOOK_EVERY,
        }
    }

    fn take(&mut self, bytes: u64) -> Result<()> {
        self.unchecked = self.unchecked.saturating_add(bytes);
        if self.unchecked < LOOK_EVERY {
            return Ok(());
        }
        self.unchecked = 0;
        let space = rustix::fs::statvfs(self.path.as_path())?;
        let size = |blocks: u64| blocks.saturating_mul(space.f_frsize);
        let left = size(space.f_bavail).saturating_sub(LOOK_EVERY);
        if short_of_space(left, size(space.f_blocks)) {
            return Err(FileError::Invalid("The node's disk is nearly full"));
        }
        Ok(())
    }
}

/// Counts and hashes what goes through it.
struct Counted<T> {
    inner: T,
    hash: Sha256,
    size: u64,
    /// The size, for others to see.
    seen: Arc<AtomicU64>,
    /// More than this is not the archive that was meant.
    most: u64,
}

impl<T> Counted<T> {
    fn new(inner: T, most: u64) -> Self {
        Self {
            inner,
            hash: Sha256::new(),
            size: 0,
            seen: Arc::default(),
            most,
        }
    }

    fn count(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.hash.update(bytes);
        self.size += bytes.len() as u64;
        self.seen.store(self.size, Ordering::Relaxed);
        if self.size > self.most {
            return Err(io::Error::other(WRONG));
        }
        Ok(())
    }
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(bytes)?;
        self.count(&bytes[..written])?;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.count(&buffer[..read])?;
        Ok(read)
    }
}

/// An archive being written to this node's disk. It has no name of its own until it is
/// complete, and is gone when it is dropped before that.
struct Stored {
    file: File,
    room: Room,
    temporary: Option<PathBuf>,
    path: PathBuf,
}

impl Stored {
    fn new(data: &Path, server: Uuid, backup: Uuid) -> Result<Self> {
        let directory = directory(data, server);
        let _held = DIRECTORIES.lock().unwrap_or_else(PoisonError::into_inner);
        fs::create_dir_all(&directory)?;
        // Their names too have to outlast a power cut.
        sync_dir(data)?;
        sync_dir(&data.join("backups"))?;
        let mut room = Room::new(directory.clone());
        room.take(0)?;
        // Its own name: one backup can arrive twice at once, and neither may take the other's.
        let temporary = directory.join(format!(".{backup}-{}", Uuid::now_v7().simple()));
        Ok(Self {
            file: File::create_new(&temporary)?,
            room,
            temporary: Some(temporary),
            path: archive(data, server, backup),
        })
    }

    fn keep(mut self) -> Result<()> {
        self.file.sync_all()?;
        if let Some(temporary) = &self.temporary {
            fs::rename(temporary, &self.path)?;
            self.temporary = None;
        }
        if let Some(directory) = self.path.parent()
            && let Err(error) = sync_dir(directory)
        {
            // What did not work is not left behind.
            let _ = fs::remove_file(&self.path);
            return Err(error.into());
        }
        Ok(())
    }
}

impl Write for Stored {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.room
            .take(bytes.len() as u64)
            .map_err(io::Error::other)?;
        self.file.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Stored {
    fn drop(&mut self) {
        if let Some(temporary) = &self.temporary
            && let Err(error) = fs::remove_file(temporary)
        {
            tracing::warn!(%error, "could not remove an unfinished backup");
        }
    }
}

/// A backup made on another node, arriving through the panel. It has no name of its own
/// unless it is complete and the right one.
pub struct Incoming {
    out: Counted<Stored>,
    sha256: Vec<u8>,
}

impl Incoming {
    /// None when this node has it already. The server need not be one it holds. Blocks.
    pub fn new(data: &Path, server: &str, upload: &UploadBackup) -> Result<Option<Self>> {
        let id = |text| Uuid::parse_str(text).map_err(|_| FileError::Invalid("That is not a UUID"));
        let (server, backup) = (id(server)?, id(&upload.backup_id)?);
        let (size, sha256) = (upload.size_bytes, &upload.sha256);
        if sha256.len() != 32 {
            return Err(FileError::Invalid("The backup is not fully named"));
        }
        match File::open(archive(data, server, backup)) {
            Ok(file) if file.metadata()?.len() == size => {
                let mut there = Counted::new(file, size);
                io::copy(&mut there, &mut io::sink())?;
                if there.hash.finalize().as_slice() == sha256 {
                    return Ok(None);
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(Some(Self {
            out: Counted::new(Stored::new(data, server, backup)?, size),
            sha256: sha256.clone(),
        }))
    }

    /// Fails as soon as there is more than was meant. Blocks.
    pub fn write(mut self, data: &[u8]) -> Result<Self> {
        self.out.write_all(data)?;
        Ok(self)
    }

    /// Gives it its name, if it is the archive that was meant. Blocks.
    pub fn keep(self) -> Result<()> {
        let right =
            self.out.size == self.out.most && self.out.hash.finalize().as_slice() == self.sha256;
        if !right {
            return Err(WRONG);
        }
        self.out.inner.keep()
    }
}

/// Asks the panel for an address, also when it is away for a while.
async fn address(node: &Node, job: &str, part: u32) -> Result<BackupUrl, Failure> {
    let give_up = Instant::now() + PANEL_AWAY;
    loop {
        let request = BackupUrlRequest {
            id: Uuid::now_v7().to_string(),
            job_id: job.to_owned(),
            part,
        };
        let asked = node.shared().ask_for_url(request);
        let answer = match asked {
            Some(answer) => tokio::time::timeout(PANEL_ANSWER, answer)
                .await
                .ok()
                .and_then(std::result::Result::ok),
            None => None,
        };
        match answer {
            Some(given) if given.url.is_empty() => {
                return Err(Failure::for_good(
                    "The panel gave no address for the storage",
                ));
            }
            Some(given) => return Ok(given),
            None if Instant::now() >= give_up => {
                return Err(Failure::for_good(
                    "The panel could not be asked for the address of the storage",
                ));
            }
            None => tokio::time::sleep(Duration::from_secs(1)).await,
        }
    }
}

/// Tries a few times, each with a fresh address.
async fn persist<T>(
    node: &Node,
    job: &str,
    part: u32,
    attempt: impl AsyncFn(BackupUrl) -> Result<T, Failure>,
) -> Result<T> {
    let mut waits = AGAIN.iter();
    loop {
        let failure = match address(node, job, part).await {
            Ok(given) => match attempt(given).await {
                Ok(done) => return Ok(done),
                Err(failure) => failure,
            },
            Err(failure) => failure,
        };
        match waits.next() {
            Some(wait) if !failure.for_good => {
                tracing::warn!(
                    job,
                    part,
                    problem = failure.text,
                    "trying the storage again"
                );
                tokio::time::sleep(*wait).await;
            }
            _ => return Err(FileError::Told(failure.text)),
        }
    }
}

/// An archive being sent in parts, of which one is in memory at a time.
struct Sent<'a> {
    create: &'a Create,
    job: String,
    runtime: Handle,
    part: Vec<u8>,
    etags: Vec<String>,
}

impl Sent<'_> {
    fn send(&mut self) -> Result<()> {
        let number = u32::try_from(self.etags.len()).map_or(u32::MAX, |sent| sent + 1);
        if number > MAX_PARTS {
            return Err(FileError::Invalid(
                "The backup is too large for the storage",
            ));
        }
        let part = Bytes::from(std::mem::take(&mut self.part));
        let create = self.create;
        let sent = async {
            tokio::select! {
                biased;
                () = create.stop.cancelled() => Err(create.stopped()),
                () = create.files.busy() => Err(FileError::Busy),
                sent = persist(&create.node, &self.job, number, async |given| {
                    storage::put(&given, part.clone()).await
                }) => sent,
            }
        };
        self.etags.push(self.runtime.block_on(sent)?);
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<String>> {
        if !self.part.is_empty() {
            self.send()?;
        }
        Ok(self.etags)
    }
}

impl Write for Sent<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.part.capacity() == 0 {
            self.part.reserve_exact(PART_BYTES);
        }
        let taken = bytes.len().min(PART_BYTES - self.part.len());
        self.part.extend_from_slice(&bytes[..taken]);
        if self.part.len() == PART_BYTES {
            self.send().map_err(io::Error::other)?;
        }
        Ok(taken)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
struct Create {
    node: Arc<Node>,
    files: Files,
    server: Uuid,
    backup: Uuid,
    stop: CancellationToken,
}

impl Create {
    fn stopped(&self) -> FileError {
        FileError::Invalid(if self.node.stopping.is_cancelled() {
            "The node was stopped"
        } else {
            "The backup was cancelled"
        })
    }

    async fn run(self, place: BackupPlace, status: FileJobStatus) {
        let node = self.node.clone();
        requests::begun(&node, &status).await;
        let made = self.archive(place, status.clone()).await;
        requests::finish(&node, status, made).await;
    }

    async fn archive(
        self,
        place: BackupPlace,
        status: FileJobStatus,
    ) -> std::result::Result<Option<BackupMade>, String> {
        let (node, backup) = (self.node.clone(), self.backup);
        let slot = tokio::select! {
            biased;
            () = self.stop.cancelled() => Err(self.stopped()),
            // An install or a removal ends one that waits, as it ends one that runs.
            () = self.files.busy() => Err(FileError::Busy),
            slot = node.archives.acquire() => slot.map_err(|_| FileError::Busy),
        };
        let made = match slot {
            Err(error) => Err(error),
            Ok(_slot) => {
                let files = self.files.clone();
                let runtime = Handle::current();
                // A removal waits until this has let go of the files.
                files
                    .in_turn(SETTLE, move || self.make(place, runtime, status))
                    .await
                    .unwrap_or_else(|problem| Err(FileError::Told(problem)))
            }
        };
        node.shared().creating.remove(&backup);
        made.map(Some).map_err(|e| e.to_string())
    }

    /// Blocks.
    fn make(
        &self,
        place: BackupPlace,
        runtime: Handle,
        status: FileJobStatus,
    ) -> Result<BackupMade> {
        let job = status.job_id.clone();
        let mut progress = Progress::new(self.node.clone(), status);
        let mut watch = |done, total| {
            if self.stop.is_cancelled() {
                return Err(self.stopped());
            }
            if self.files.is_busy() {
                return Err(FileError::Busy);
            }
            progress.at(done, total);
            Ok(())
        };
        watch(0, 1)?;
        if place == BackupPlace::Node {
            let data = &self.node.engine.settings.data_dir;
            let out = Counted::new(Stored::new(data, self.server, self.backup)?, u64::MAX);
            let (out, packed) = files::pack(&self.files, out, &mut watch)?;
            watch(0, 1)?;
            out.inner.keep()?;
            return Ok(BackupMade {
                size_bytes: out.size,
                sha256: out.hash.finalize().to_vec(),
                etags: Vec::new(),
                notes: packed.notes,
                complete: packed.complete,
            });
        }
        let sent = Sent {
            create: self,
            job,
            runtime,
            part: Vec::new(),
            etags: Vec::new(),
        };
        let (out, packed) = files::pack(&self.files, Counted::new(sent, u64::MAX), &mut watch)?;
        Ok(BackupMade {
            size_bytes: out.size,
            sha256: out.hash.finalize().to_vec(),
            etags: out.inner.finish()?,
            notes: packed.notes,
            complete: packed.complete,
        })
    }
}

/// A backup of a server that is about to leave this node.
pub struct Departure {
    pub status: FileJobStatus,
    place: BackupPlace,
    create: Create,
}

impl Departure {
    pub fn refuse(self) {
        refuse(&self.create.node, self.create.backup);
    }
}

/// Forgets a backup of a server that is leaving, which the server cannot make now.
fn refuse(node: &Node, id: Uuid) {
    let id_text = id.to_string();
    {
        let mut shared = node.shared();
        shared.jobs.unclaim(&id_text);
        shared.creating.remove(&id);
    }
    let why = "The server has to be off, with nothing else being done to it";
    requests::answer(node, &id_text, FileOutcome::Busy, why);
}

/// Packs a server that nothing changes until this ends: the caller has frozen its files.
pub fn depart(departure: Departure) -> Job {
    let Departure {
        status,
        place,
        create,
    } = departure;
    jobs::spawn(|_, _| async move {
        // What had begun to change the files ends first.
        let made = match create.files.idle_within(SETTLE).await {
            Ok(()) => create.archive(place, status).await,
            Err(problem) => {
                create.node.shared().creating.remove(&create.backup);
                Err(problem)
            }
        };
        JobEnd::Packed(made)
    })
}

/// A restore or an import the panel asked for.
pub struct Restore {
    pub status: FileJobStatus,
    order: Order,
    /// Cancelled when an import is, and when the daemon stops.
    stop: CancellationToken,
}

/// Where the files come from.
enum Order {
    Backup(RestoreBackup),
    Source(ImportFiles),
}

impl Restore {
    pub fn imports(&self) -> bool {
        matches!(self.order, Order::Source(_))
    }
}

/// The two directories that change places in a restore, on one file system, and the marker.
pub struct Exchange {
    server: PathBuf,
    unpacked: PathBuf,
    replaced: PathBuf,
    marker: PathBuf,
    /// Of an install as root: what it left goes away with the old files.
    hand_over: PathBuf,
}

impl Exchange {
    pub fn new(engine: &Engine, server: Uuid) -> Self {
        let data = &engine.settings.data_dir;
        // No server ID looks like these.
        let staged = |what: &str| data.join(format!("servers/.staging/{what}-{server}"));
        Self {
            server: engine.server_dir(server),
            unpacked: staged("restored"),
            replaced: staged("replaced"),
            marker: data.join("restores").join(server.to_string()),
            hand_over: engine.hand_over_marker(server),
        }
    }

    pub fn unmark(&self) -> io::Result<()> {
        remove_file(&self.marker)?;
        match self.marker.parent().map(sync_dir) {
            Some(Err(error)) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Removes whatever a restore may have left. The marker goes first: with it, a part of an
    /// archive would be taken for a whole one.
    pub fn clear(&self) -> io::Result<()> {
        self.unmark()?;
        tree::remove(&self.unpacked)?;
        tree::remove(&self.replaced)
    }

    /// From here on the exchange is finished, whatever happens to the daemon.
    fn mark(&self, job: &str) -> io::Result<()> {
        let written = || {
            let directory = self.marker.parent().ok_or(ErrorKind::InvalidInput)?;
            fs::create_dir_all(directory)?;
            if let Some(data) = directory.parent() {
                sync_dir(data)?;
            }
            let temporary = self.marker.with_extension("new");
            let mut file = File::create(&temporary)?;
            file.write_all(job.as_bytes())?;
            file.sync_all()?;
            fs::rename(&temporary, &self.marker)?;
            sync_dir(directory)
        };
        written().inspect_err(|_| {
            let _ = self.unmark();
        })
    }

    /// Puts the unpacked files in the place of the server's. It can be repeated after it was
    /// cut short anywhere.
    fn run(&self) -> io::Result<()> {
        let sync = || -> io::Result<()> {
            for path in [&self.server, &self.unpacked] {
                if let Some(parent) = path.parent() {
                    sync_dir(parent)?;
                }
            }
            Ok(())
        };
        if there(&self.unpacked)? {
            if there(&self.server)? {
                fs::rename(&self.server, &self.replaced)?;
                sync()?;
            }
            fs::rename(&self.unpacked, &self.server)?;
        }
        sync()?;
        remove_file(&self.hand_over)
    }
}

/// Finishes the restores that were cut short while the files changed places. Gives the
/// servers for which that did not work: their files are to be left as they are.
pub async fn finish_restores(engine: &Engine, store: &Store) -> anyhow::Result<HashSet<Uuid>> {
    let mut failed = HashSet::new();
    let markers = match fs::read_dir(engine.settings.data_dir.join("restores")) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(failed),
        markers => markers?,
    };
    for marker in markers {
        let marker = marker?;
        let name = marker.file_name();
        let Some(server) = name.to_str().and_then(|name| Uuid::parse_str(name).ok()) else {
            // One that was still being written, so nothing had changed places.
            remove_file(&marker.path())?;
            continue;
        };
        if let Err(error) = finish_restore(engine, store, server, &marker.path()).await {
            let error = format!("{error:#}");
            tracing::error!(%server, error, "could not finish a restore; its files are kept");
            failed.insert(server);
        }
    }
    Ok(failed)
}

async fn finish_restore(
    engine: &Engine,
    store: &Store,
    server: Uuid,
    marker: &Path,
) -> anyhow::Result<()> {
    let job = fs::read_to_string(marker)?;
    let exchange = Exchange::new(engine, server);
    exchange
        .run()
        .context("the files could not change places")?;
    for mut stored in store.servers().await?.into_iter().flatten() {
        // One that runs was restored earlier, and only its marker was left.
        if stored.id == server && !stored.record.state.is_live() {
            restored(&mut stored.record);
            store.save(server, &stored.spec, &stored.record).await?;
        }
    }
    let status = FileJobStatus {
        job_id: job,
        server_id: server.to_string(),
        progress: 100,
        ended: true,
        ..Default::default()
    };
    store.save_job(&status, Some(now_ms())).await?;
    exchange.unmark()?;
    tracing::info!(%server, "finished a restore that was cut short");
    Ok(())
}

/// What a server is after a restore, also one whose install had failed.
pub fn restored(record: &mut crate::store::Record) {
    record.state = State::Offline;
    record.changed_at_ms = now_ms();
    record.exit_code = None;
    record.out_of_memory = false;
    record.problem.clear();
}

/// The archive as it arrives from storage.
struct Arriving {
    pieces: mpsc::Receiver<Result<Bytes>>,
    piece: Bytes,
}

impl Read for Arriving {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.piece.is_empty() {
            match self.pieces.blocking_recv() {
                Some(piece) => self.piece = piece.map_err(io::Error::other)?,
                None => return Ok(0),
            }
        }
        let taken = self.piece.split_to(buffer.len().min(self.piece.len()));
        buffer[..taken.len()].copy_from_slice(&taken);
        Ok(taken.len())
    }
}

// shortcut: a download that breaks off fails the restore, and the files stay as they were;
// upgrade to going on where it stopped when large restores fail for it.
async fn fetch(node: &Node, job: &str, pieces: &mpsc::Sender<Result<Bytes>>) {
    let opened = persist(node, job, 0, async |given| storage::get(&given).await).await;
    let mut object = match opened {
        Ok(object) => object,
        Err(error) => {
            // Nobody is left to tell when this fails.
            let _ = pieces.send(Err(error)).await;
            return;
        }
    };
    loop {
        let piece = match object.next().await {
            Ok(None) => return,
            Ok(Some(piece)) => Ok(piece),
            Err(failure) => Err(FileError::Told(failure.text)),
        };
        if pieces.send(piece).await.is_err() {
            return;
        }
    }
}

/// How long a backup of this size may be on its way: as slow as a part may be sent. A storage
/// that sends a byte now and then would else keep others from their backups for ever.
fn time_to_fetch(size: u64) -> Duration {
    let parts = u32::try_from(size / PART_BYTES as u64).unwrap_or(u32::MAX);
    storage::PUT_TIME.saturating_mul(parts.saturating_add(1))
}

/// Ends `fetching` after `limit`, and says so to whoever waits for the pieces.
async fn in_time(
    limit: Duration,
    pieces: &mpsc::Sender<Result<Bytes>>,
    fetching: impl Future<Output = ()>,
) {
    if tokio::time::timeout(limit, fetching).await.is_err() {
        let late = FileError::Invalid("The storage sent the backup too slowly");
        // Nobody is left to tell when this fails.
        let _ = pieces.send(Err(late)).await;
    }
}

/// Unpacks the archive beside the server's files, and checks that it was the right one.
struct Unpacking {
    exchange: Exchange,
    user: crate::config::ContainerUser,
    limit: u64,
    order: RestoreBackup,
}

impl Unpacking {
    /// Blocks. `go_on` is told how much of the archive was read.
    fn run(&self, archive: impl Read, go_on: &mut dyn FnMut(u64) -> Result<()>) -> Result<()> {
        let archive = Counted::new(archive, self.order.size_bytes);
        let read = archive.seen.clone();
        let staging = self.exchange.unpacked.parent().map(Path::to_owned);
        let mut room = Room::new(staging.unwrap_or_default());
        let mut watch = |bytes| {
            go_on(read.load(Ordering::Relaxed))?;
            room.take(bytes)
        };
        let to = &self.exchange.unpacked;
        let mut archive = files::unpack(archive, to, self.user, self.limit, &mut watch)?;
        // What follows the files belongs to the archive too.
        io::copy(&mut archive, &mut io::sink())?;
        let right = archive.size == self.order.size_bytes
            && archive.hash.finalize().as_slice() == self.order.sha256;
        if right { Ok(()) } else { Err(WRONG) }
    }
}

/// Restores a server that is off and that nothing else touches until this ends.
pub fn restore(node: Arc<Node>, context: jobs::Context, restore: Restore) -> Job {
    jobs::spawn(|_, cancel| async move {
        let exchange = Arc::new(Exchange::new(&context.engine, context.server));
        let Restore {
            status,
            order,
            stop,
        } = restore;
        let id = Uuid::parse_str(&status.job_id);
        let turns = match &order {
            Order::Backup(_) => &node.archives,
            Order::Source(_) => &node.imports,
        };
        let unpacked = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(None),
            () = stop.cancelled() => Err(Some(import::stopped(&node).to_string())),
            slot = turns.acquire() => match slot {
                Ok(_slot) => match order {
                    Order::Backup(order) => prepare(&node, &context, status, order, &cancel)
                        .await
                        .map(|()| None),
                    Order::Source(source) => {
                        import::read(&node, &context, status, source, stop.clone(), &cancel)
                            .await
                            .map(Some)
                    }
                }
                .map_err(Some),
                Err(_) => Err(Some("The node was stopped".into())),
            },
        };
        // Nothing can be cancelled from here on.
        if let Ok(id) = id {
            node.shared().creating.remove(&id);
        }
        let failed = match unpacked {
            Ok(made) => Ok(made),
            // It was ended before it began.
            Err(None) => return JobEnd::Cancelled,
            Err(Some(problem)) => Err(problem),
        };
        if let Err(problem) = failed {
            // Were a marker left, a later start would put in place what was given up here.
            while let Err(error) = exchange.unmark() {
                tracing::error!(server = %context.server, %error, "could not give up a restore");
                tokio::select! {
                    () = cancel.cancelled() => return JobEnd::Cancelled,
                    () = tokio::time::sleep(RETRY) => {}
                }
            }
            let left = exchange.clone();
            let cleared = tokio::task::spawn_blocking(move || left.clear()).await;
            if !matches!(cleared, Ok(Ok(()))) {
                tracing::warn!(server = %context.server, ?cleared, "a restore left files behind");
            }
            return JobEnd::Restored(Err(problem));
        }
        // The marker is there, so this is finished now or when the daemon starts again.
        let mut told = false;
        loop {
            let work = exchange.clone();
            let done = context.files.in_turn(SETTLE, move || work.run()).await;
            let problem = match done {
                Ok(Ok(())) => break,
                Ok(Err(error)) => error.to_string(),
                Err(problem) => problem,
            };
            tracing::error!(server = %context.server, problem, "could not finish a restore");
            if !std::mem::replace(&mut told, true) {
                let line = format!("Still putting the files in place: {problem}");
                context.console.say(line).await;
            }
            tokio::select! {
                () = cancel.cancelled() => return JobEnd::Cancelled,
                () = tokio::time::sleep(RETRY) => {}
            }
        }
        let old = exchange.clone();
        let removed = tokio::task::spawn_blocking(move || tree::remove(&old.replaced)).await;
        if !matches!(removed, Ok(Ok(()))) {
            // The next restore or start tries again.
            tracing::warn!(server = %context.server, ?removed, "could not remove the old files");
        }
        JobEnd::Restored(failed)
    })
}

/// Nothing may still write to the files that are about to go.
async fn let_go(context: &jobs::Context) -> Result<(), String> {
    context.engine.remove(context.server, Kind::Install).await?;
    context.engine.remove(context.server, Kind::Run).await?;
    context.files.idle_within(SETTLE).await
}

/// Everything up to the marker. The error is for people, and nothing was changed then.
async fn prepare(
    node: &Arc<Node>,
    context: &jobs::Context,
    status: FileJobStatus,
    order: RestoreBackup,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let engine = &context.engine;
    let_go(context).await?;
    let (pieces, arriving) = mpsc::channel(4);
    let place = order.place();
    let asking = status.job_id.clone();
    let limit = time_to_fetch(order.size_bytes);
    let work =
        {
            let (node, cancel, job) = (node.clone(), cancel.clone(), status.job_id.clone());
            let data = engine.settings.data_dir.clone();
            let server = context.server;
            let unpacking = Unpacking {
                exchange: Exchange::new(engine, server),
                user: engine.settings.container_user,
                limit: context.files.limit(),
                order,
            };
            move || -> Result<()> {
                let exchange = &unpacking.exchange;
                exchange.clear()?;
                if let Some(staging) = exchange.unpacked.parent() {
                    fs::create_dir_all(staging)?;
                }
                let size = unpacking.order.size_bytes;
                let mut progress = Progress::new(node.clone(), status);
                let mut go_on = |read| {
                    if cancel.is_cancelled() || node.stopping.is_cancelled() {
                        return Err(FileError::Invalid("The restore was stopped"));
                    }
                    progress.at(read, size);
                    Ok(())
                };
                if place == BackupPlace::Node {
                    let file = open(&data, &server.to_string(), &unpacking.order.backup_id)
                        .map_err(|e| match e {
                            FileError::NotFound => {
                                FileError::Invalid("The backup is not on this node's disk")
                            }
                            e => e,
                        })?;
                    unpacking.run(file, &mut go_on)?;
                } else {
                    let arriving = Arriving {
                        pieces: arriving,
                        piece: Bytes::new(),
                    };
                    unpacking.run(arriving, &mut go_on)?;
                }
                go_on(size)?;
                Ok(exchange.mark(&job)?)
            }
        };
    let work = tokio::task::spawn_blocking(work);
    let feed = async {
        if place == BackupPlace::Storage {
            tokio::select! {
                () = cancel.cancelled() => {}
                () = node.stopping.cancelled() => {}
                // It failed, and waits for no more.
                () = pieces.closed() => {}
                () = in_time(limit, &pieces, fetch(node, &asking, &pieces)) => {}
            }
        }
        drop(pieces);
    };
    let (done, ()) = tokio::join!(work, feed);
    done.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
