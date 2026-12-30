//! One server's files, for everything that reads or changes them: file requests, transfers,
//! archives, SFTP and backups. A game server controls everything below its directory,
//! so every path is opened through a cap-std handle on that directory, which no `..`, absolute
//! path or link, planted before or swapped in meanwhile, can lead out of.
//!
//! Get a [`Files`] with `Node::files`. It is cheap to clone. Everything here blocks, so call
//! it from `spawn_blocking`.
//!
//! - **Paths** are relative to the server's directory, with `/` between the parts. The empty
//!   path is the directory itself, which can be listed and looked at but not changed.
//! - **Busy.** While the server is installed, restored or deleted every change answers
//!   [`FileError::Busy`], also on a [`Writer`] that was already open. Reads go on.
//! - **Moving.** Packing a server that is about to move raises a fence: what was taken
//!   before it answers `Busy` for good.
//! - **Disk limit.** Writers reserve space before they write and answer
//!   [`FileError::DiskFull`]; all writers of a server share what is left.
//! - What is made belongs to the container's user.

use std::{
    ffi::OsString,
    io::{self, ErrorKind, Write as _},
    os::unix::fs::{FileExt as _, fchown},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions, OpenOptionsExt as _, PermissionsExt as _},
};
use kurogane_proto::v1::FileOutcome;
use rustix::{
    fs::{AtFlags, Gid, OFlags, RenameFlags, Uid, chownat, renameat, renameat_with},
    io::Errno,
};
use tokio::sync::watch;
use uuid::Uuid;

use crate::{
    config::ContainerUser,
    tree::{self, MAX_ENTRIES, Usage},
};

/// What a new file or directory costs before anything is written to it.
const ENTRY_BYTES: u64 = 4096;
const FILE_MODE: u32 = 0o644;
const DIRECTORY_MODE: u32 = 0o755;
/// Measurements at once on this node: each walks all of a server's files.
pub const SCANS_AT_ONCE: usize = 4;
/// Writers ask for a new measurement of one server no more often than this.
const SCAN_INTERVAL: Duration = Duration::from_secs(1);

static SCANS: Slots = Slots {
    taken: Mutex::new(0),
    freed: Condvar::new(),
};

struct Slots {
    taken: Mutex<usize>,
    freed: Condvar,
}

impl Slots {
    /// Waits for one of the `SCANS_AT_ONCE`.
    fn take(&self) -> Slot<'_> {
        let taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        let mut taken = self
            .freed
            .wait_while(taken, |taken| *taken >= SCANS_AT_ONCE)
            .unwrap_or_else(PoisonError::into_inner);
        *taken += 1;
        Slot(self)
    }
}

struct Slot<'a>(&'a Slots);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *self.0.taken.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        self.0.freed.notify_one();
    }
}

/// The last measurement: when it began and what it found.
type Scanned = Option<(Instant, Option<Usage>)>;

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    /// Also what a link that leads outside the server's directory answers.
    #[error("There is no such file or directory")]
    NotFound,
    #[error("There is already something with that name")]
    Exists,
    #[error("That is not the right kind of file for this")]
    WrongKind,
    #[error("The directory is not empty")]
    NotEmpty,
    #[error("The file has changed since it was read")]
    Changed,
    #[error("The server's disk limit is reached")]
    DiskFull,
    #[error("The server is being installed, restored or deleted")]
    Busy,
    #[error("The files kept changing while they were being removed")]
    Changing,
    #[error("{0}")]
    Invalid(&'static str),
    /// Something apart from the files went wrong, in words for people.
    #[error("{0}")]
    Told(String),
    #[error("The files could not be accessed: {0}")]
    Io(io::Error),
}

impl FileError {
    pub fn outcome(&self) -> FileOutcome {
        match self {
            Self::NotFound => FileOutcome::NotFound,
            Self::Exists => FileOutcome::Exists,
            Self::WrongKind => FileOutcome::WrongKind,
            Self::Changed => FileOutcome::Changed,
            Self::DiskFull => FileOutcome::DiskFull,
            Self::Busy | Self::Changing => FileOutcome::Busy,
            Self::Invalid(_) => FileOutcome::Invalid,
            Self::NotEmpty | Self::Told(_) | Self::Io(_) => FileOutcome::Failed,
        }
    }
}

impl From<io::Error> for FileError {
    fn from(error: io::Error) -> Self {
        // One that went through `std::io::Write` comes back as it was.
        if error.get_ref().is_some_and(|inner| inner.is::<Self>()) {
            let inner = error.into_inner().and_then(|e| e.downcast::<Self>().ok());
            return inner.map_or_else(|| Self::Io(ErrorKind::Other.into()), |e| *e);
        }
        if error
            .get_ref()
            .is_some_and(|inner| inner.is::<tree::Changing>())
        {
            return Self::Changing;
        }
        // cap-std's refusal to leave the directory is the one such error that no system call
        // made.
        if error.kind() == ErrorKind::PermissionDenied && error.raw_os_error().is_none() {
            return Self::NotFound;
        }
        match Errno::from_io_error(&error) {
            Some(Errno::NOENT | Errno::LOOP | Errno::XDEV) => Self::NotFound,
            Some(Errno::EXIST) => Self::Exists,
            // NXIO is a socket, or a pipe that nobody reads.
            Some(Errno::NOTDIR | Errno::ISDIR | Errno::NXIO) => Self::WrongKind,
            Some(Errno::NOTEMPTY) => Self::NotEmpty,
            Some(Errno::NOSPC | Errno::DQUOT | Errno::FBIG) => Self::DiskFull,
            Some(Errno::NAMETOOLONG) => Self::Invalid("The name is too long"),
            _ => Self::Io(error),
        }
    }
}

impl From<Errno> for FileError {
    fn from(error: Errno) -> Self {
        io::Error::from(error).into()
    }
}

pub type Result<T, E = FileError> = std::result::Result<T, E>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    File,
    Directory,
    Symlink,
    /// A pipe, socket or device.
    Other,
}

#[derive(Clone, Copy, Debug)]
pub struct Meta {
    pub kind: Kind,
    pub size: u64,
    /// Permission bits, with setuid, setgid and sticky.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    /// Seconds since the epoch.
    pub accessed: i64,
    pub modified: i64,
    pub modified_nanos: i64,
    /// The last change of any kind, which nobody can set back.
    changed: (i64, i64),
    dev: u64,
    ino: u64,
}

impl Meta {
    pub fn modified_ms(&self) -> i64 {
        self.modified
            .saturating_mul(1000)
            .saturating_add(self.modified_nanos / 1_000_000)
    }

    pub fn same_file(&self, other: &Self) -> bool {
        (self.dev, self.ino) == (other.dev, other.ino)
    }

    /// The same for as long as the file is there, whatever it is called.
    pub(super) fn identity(&self) -> (u64, u64) {
        (self.dev, self.ino)
    }

    /// Changes when the file is written or replaced.
    pub fn version(&self) -> String {
        format!(
            "{:x}-{:x}-{:x}-{:x}.{:x}-{:x}.{:x}",
            self.dev,
            self.ino,
            self.size,
            self.modified,
            self.modified_nanos,
            self.changed.0,
            self.changed.1
        )
    }
}

macro_rules! meta_from {
    ($metadata:ty, $ext:path) => {
        impl From<&$metadata> for Meta {
            fn from(data: &$metadata) -> Self {
                use $ext as _;
                Self {
                    kind: if data.is_file() {
                        Kind::File
                    } else if data.is_dir() {
                        Kind::Directory
                    } else if data.file_type().is_symlink() {
                        Kind::Symlink
                    } else {
                        Kind::Other
                    },
                    size: data.len(),
                    mode: data.mode() & 0o7777,
                    uid: data.uid(),
                    gid: data.gid(),
                    accessed: data.atime(),
                    modified: data.mtime(),
                    modified_nanos: data.mtime_nsec(),
                    changed: (data.ctime(), data.ctime_nsec()),
                    dev: data.dev(),
                    ino: data.ino(),
                }
            }
        }
    };
}
meta_from!(std::fs::Metadata, std::os::unix::fs::MetadataExt);
meta_from!(cap_std::fs::Metadata, cap_std::fs::MetadataExt);

/// One name in a directory. A link is described itself, not what it leads to.
#[derive(Debug)]
pub struct Entry {
    /// Untrusted, and not necessarily Unicode.
    pub name: OsString,
    pub meta: Meta,
}

/// The entries of one directory, in no particular order, read as they are asked for.
pub struct Entries(Option<cap_std::fs::ReadDir>);

impl Iterator for Entries {
    type Item = Result<Entry>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let found = self.0.as_mut()?.next()?.and_then(|entry| {
                Ok(Entry {
                    meta: Meta::from(&entry.metadata()?),
                    name: entry.file_name(),
                })
            });
            match found.map_err(FileError::from) {
                // Removed while the directory was read.
                Err(FileError::NotFound) => {}
                found => return Some(found),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WriteOptions {
    pub create: bool,
    /// Make a new file, or answer `Exists`. Implies `create`.
    pub exclusive: bool,
    pub truncate: bool,
    pub append: bool,
    /// Also open for [`Writer::read_at`].
    pub read: bool,
}

/// What a staged file may take the place of.
#[derive(Clone, Copy, Debug)]
pub enum Replace<'a> {
    Never,
    Any,
    /// Only the file of this [`Meta::version`].
    Version(&'a str),
    /// The file or link of that name itself, which is not followed, and give the new file
    /// this mode. For unpacking: the file is not flushed to the disk first.
    Entry {
        mode: u32,
    },
}

#[derive(Default)]
struct Gate {
    busy: bool,
    /// Changes under way, which a server that becomes busy waits for.
    changes: usize,
    /// Holders of `freeze`, whatever `busy` says.
    frozen: usize,
    /// When `fence` was last called.
    fenced: u64,
}

/// A point in the order in which handles were taken and fences raised.
#[derive(Clone, Copy)]
pub struct Moment(u64);

impl Moment {
    pub fn now() -> Self {
        static CLOCK: AtomicU64 = AtomicU64::new(1);
        Self(CLOCK.fetch_add(1, Ordering::SeqCst))
    }
}

/// Refuses changes while it is held.
pub struct Freeze(watch::Sender<Gate>);

impl Drop for Freeze {
    fn drop(&mut self) {
        self.0.send_modify(|gate| gate.frozen -= 1);
    }
}

/// Held for as long as one change takes.
struct Change(watch::Sender<Gate>);

impl Drop for Change {
    fn drop(&mut self) {
        self.0.send_modify(|gate| gate.changes -= 1);
    }
}

#[derive(Default)]
struct Quota {
    limit: u64,
    /// What the last measurement found. None before the first.
    measured: Option<u64>,
    /// Everything ever reserved for the server's directory, and how much of it there was
    /// when that measurement began.
    written: u64,
    at_measurement: u64,
    /// Held by staged files, which lie outside the directory and are never measured.
    staged: u64,
    /// Something was removed or cut short since that measurement.
    freed: bool,
}

impl Quota {
    fn fits(&self, bytes: u64) -> bool {
        self.measured.is_some_and(|measured| {
            let used = measured
                .saturating_add(self.written - self.at_measurement)
                .saturating_add(self.staged);
            used.saturating_add(bytes) <= self.limit
        })
    }
}

struct Area {
    path: PathBuf,
    /// What was removed and can be put back: see `trash`.
    trash: PathBuf,
    /// Held while something goes into or out of the trash, and while the server is measured,
    /// so that nothing is counted in both places or in neither.
    trashing: Mutex<()>,
    staging: PathBuf,
    user: ContainerUser,
    gate: watch::Sender<Gate>,
    quota: Mutex<Quota>,
    /// Held while a version is compared and the file replaced.
    replacing: Mutex<()>,
    /// Held by work on the whole tree, until it ends.
    walking: Arc<tokio::sync::Mutex<()>>,
    /// Held while the server is measured, so that those who wait share the answer.
    measuring: Mutex<Scanned>,
    #[cfg(test)]
    scans: std::sync::atomic::AtomicUsize,
}

/// One server's files. See the module's documentation. A handle made by `as_of`, and
/// everything opened through it, can change nothing once a `fence` was raised after that.
#[derive(Clone)]
pub struct Files(Arc<Area>, u64);

/// Pipes and devices must not make an open wait.
pub(super) fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    let flags = OFlags::NONBLOCK | OFlags::NOCTTY;
    options.custom_flags(flags.bits().cast_signed());
    options
}

/// The parts of a path that is to be changed: not the server's directory itself.
pub(super) fn split(path: &str) -> Result<(&str, &str)> {
    if path.is_empty() {
        return Err(FileError::Invalid(
            "The server's directory itself cannot be changed",
        ));
    }
    Ok(path.rsplit_once('/').unwrap_or(("", path)))
}

/// Refuses what is not a path inside a server. This does not confine it: cap-std does.
pub(super) fn checked(path: &str) -> Result<String> {
    if path.starts_with('/') {
        return Err(FileError::Invalid(
            "The path is not relative to the server's directory",
        ));
    }
    kurogane_core::files::relative_path(&format!("/{path}"))
        .map_err(|_| FileError::Invalid("The path is too long or has parts that are not allowed"))
}

pub(super) fn subdirectory(root: &Dir, path: &str) -> Result<Dir> {
    if path.is_empty() {
        Ok(root.try_clone()?)
    } else {
        Ok(root.open_dir(path)?)
    }
}

impl Files {
    pub fn new(path: PathBuf, staging: PathBuf, user: ContainerUser, limit: u64) -> Self {
        let area = Arc::new(Area {
            trash: trash_dir(&path),
            trashing: Mutex::default(),
            path,
            staging,
            user,
            gate: watch::Sender::default(),
            quota: Mutex::new(Quota {
                limit,
                ..Quota::default()
            }),
            replacing: Mutex::default(),
            walking: Arc::default(),
            measuring: Mutex::default(),
            #[cfg(test)]
            scans: Default::default(),
        });
        Self(area, u64::MAX)
    }

    /// A handle that dates from `moment`.
    pub fn as_of(&self, moment: Moment) -> Self {
        Self(self.0.clone(), moment.0)
    }

    /// Makes every handle that dates from before now fail every change, for good.
    pub fn fence(&self) {
        self.0
            .gate
            .send_modify(|gate| gate.fenced = Moment::now().0);
    }

    /// Waits until a fence has passed this handle.
    pub async fn fenced(&self) {
        let _ = self
            .0
            .gate
            .subscribe()
            .wait_for(|gate| gate.fenced > self.1)
            .await;
    }

    fn quota(&self) -> MutexGuard<'_, Quota> {
        self.0.quota.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn limit(&self) -> u64 {
        self.quota().limit
    }

    pub fn set_limit(&self, limit: u64) {
        self.quota().limit = limit;
    }

    /// Refuses changes from now on, or allows them again. Those under way go on: see `idle`.
    pub fn set_busy(&self, busy: bool) {
        self.0.gate.send_modify(|gate| gate.busy = busy);
    }

    /// Refuses changes until the answer is dropped, and leaves `set_busy` as it is.
    pub fn freeze(&self) -> Freeze {
        self.0.gate.send_modify(|gate| gate.frozen += 1);
        Freeze(self.0.gate.clone())
    }

    pub fn is_busy(&self) -> bool {
        self.0.gate.borrow().busy
    }

    /// Runs `work`, which goes through the whole tree, once no earlier such work is left, for
    /// which it waits no longer than `limit`. Dropping the answer does not stop work that has
    /// begun, so it keeps its turn until it ends.
    pub async fn in_turn<T: Send + 'static>(
        &self,
        limit: Duration,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, String> {
        let turn = tokio::time::timeout(limit, self.0.walking.clone().lock_owned())
            .await
            .map_err(|_| {
                "Something is still going through the server's files; try again".to_owned()
            })?;
        tokio::task::spawn_blocking(move || {
            let _turn = turn;
            work()
        })
        .await
        .map_err(|e| e.to_string())
    }

    /// As `idle`, but not for ever.
    pub async fn idle_within(&self, limit: Duration) -> Result<(), String> {
        tokio::time::timeout(limit, self.idle())
            .await
            .map_err(|_| "Something is still changing the server's files; try again".to_owned())
    }

    /// Waits until the server is busy.
    pub async fn busy(&self) {
        let _ = self.0.gate.subscribe().wait_for(|gate| gate.busy).await;
    }

    /// Waits until no change is under way.
    pub async fn idle(&self) {
        // The sender is held by `self`, so the channel cannot close.
        let _ = self
            .0
            .gate
            .subscribe()
            .wait_for(|gate| gate.changes == 0)
            .await;
    }

    fn change(&self) -> Result<Change> {
        let allowed = self.0.gate.send_if_modified(|gate| {
            let open = !gate.busy && gate.frozen == 0 && gate.fenced <= self.1;
            if open {
                gate.changes += 1;
            }
            open
        });
        if allowed {
            Ok(Change(self.0.gate.clone()))
        } else {
            Err(FileError::Busy)
        }
    }

    fn measuring(&self) -> MutexGuard<'_, Scanned> {
        self.0
            .measuring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Measures what the server takes on disk, with what is in its trash. None when it has
    /// neither. One that began after this was asked for serves as well.
    pub fn measure(&self) -> io::Result<Option<Usage>> {
        let asked = Instant::now();
        let mut last = self.measuring();
        match *last {
            Some((began, usage)) if began > asked => Ok(usage),
            _ => self.scan(&mut last),
        }
    }

    /// As `measure`, without what is in the trash, which no backup packs.
    pub fn measure_server(&self) -> io::Result<Option<Usage>> {
        tree::measure(&self.0.path)
    }

    fn scan(&self, last: &mut Scanned) -> io::Result<Option<Usage>> {
        let _slot = SCANS.take();
        #[cfg(test)]
        self.0
            .scans
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let began = Instant::now();
        let at = {
            let mut quota = self.quota();
            quota.freed = false;
            quota.written
        };
        let measured = {
            let _still = self.trash_lock();
            let server = tree::measure(&self.0.path)?;
            match (server, tree::measure(&self.0.trash)?) {
                (Some(server), Some(trash)) => Some(Usage {
                    bytes: server.bytes.saturating_add(trash.bytes),
                    entries: server.entries.saturating_add(trash.entries),
                }),
                (server, trash) => server.or(trash),
            }
        };
        let mut quota = self.quota();
        quota.measured = Some(match &measured {
            Some(usage) if usage.entries > MAX_ENTRIES => u64::MAX,
            Some(usage) => usage.bytes,
            None => 0,
        });
        quota.at_measurement = at;
        *last = Some((began, measured));
        Ok(measured)
    }

    /// Runs `take` if `bytes` more fit, measuring first when that may change the answer.
    fn with_room(&self, bytes: u64, take: impl FnOnce(&mut Quota)) -> Result<()> {
        let stale = || {
            let quota = self.quota();
            quota.measured.is_none() || (quota.freed && !quota.fits(bytes))
        };
        if stale() {
            let mut last = self.measuring();
            // Unless the one that was waited for has answered it.
            if stale() {
                if let Some((began, _)) = *last {
                    std::thread::sleep(SCAN_INTERVAL.saturating_sub(began.elapsed()));
                }
                self.scan(&mut last)?;
            }
        }
        let mut quota = self.quota();
        if !quota.fits(bytes) {
            return Err(FileError::DiskFull);
        }
        take(&mut quota);
        Ok(())
    }

    /// Counts `bytes` that are about to be written into the server's directory.
    fn reserve(&self, bytes: u64) -> Result<()> {
        if bytes == 0 {
            return Ok(());
        }
        self.with_room(bytes, |quota| quota.written += bytes)
    }

    /// Whether `bytes` more would fit now, without taking them.
    pub fn check_room(&self, bytes: u64) -> Result<()> {
        self.with_room(bytes, |_| {})
    }

    /// The server has other files now, so what was measured says nothing any more.
    pub fn replaced(&self) {
        self.quota().measured = None;
    }

    fn freed(&self) {
        self.quota().freed = true;
    }

    pub(super) fn root(&self) -> Result<Dir> {
        Ok(Dir::open_ambient_dir(&self.0.path, ambient_authority())?)
    }

    /// The server's directory, made if it is not there yet. Only for a change, which the
    /// busy rule keeps away from a server that is being deleted.
    fn root_for_change(&self) -> Result<Dir> {
        match self.root() {
            Err(FileError::NotFound) => crate::files::create_server_dir(&self.0.path, self.0.user)
                .map_err(|error| FileError::Io(io::Error::other(error))),
            root => root,
        }
    }

    fn chown(&self, dir: &Dir, name: &str) -> Result<()> {
        let user = self.0.user;
        chownat(
            dir,
            name,
            Some(Uid::from_raw(user.uid)),
            Some(Gid::from_raw(user.gid)),
            AtFlags::SYMLINK_NOFOLLOW,
        )?;
        Ok(())
    }

    fn own(&self, file: &std::fs::File, mode: u32) -> Result<()> {
        use std::os::unix::fs::PermissionsExt as _;
        fchown(file, Some(self.0.user.uid), Some(self.0.user.gid))?;
        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        Ok(())
    }

    pub fn read_dir(&self, path: &str) -> Result<Entries> {
        let path = checked(path)?;
        let root = match self.root() {
            // Nothing was ever installed or written.
            Err(FileError::NotFound) if path.is_empty() => return Ok(Entries(None)),
            root => root?,
        };
        Ok(Entries(Some(if path.is_empty() {
            root.entries()?
        } else {
            root.read_dir(path)?
        })))
    }

    /// Of what a link leads to.
    pub fn metadata(&self, path: &str) -> Result<Meta> {
        let path = checked(path)?;
        let root = self.root()?;
        Ok(if path.is_empty() {
            Meta::from(&root.dir_metadata()?)
        } else {
            Meta::from(&root.metadata(path)?)
        })
    }

    /// Of a link itself.
    pub fn symlink_metadata(&self, path: &str) -> Result<Meta> {
        let path = checked(path)?;
        let root = self.root()?;
        Ok(if path.is_empty() {
            Meta::from(&root.dir_metadata()?)
        } else {
            Meta::from(&root.symlink_metadata(path)?)
        })
    }

    /// Where a path ends up once its links are followed, relative to the server's directory.
    /// `NotFound` when that is nowhere or outside, so it reveals nothing about the node.
    pub fn real_path(&self, path: &str) -> Result<String> {
        let path = checked(path)?;
        if path.is_empty() {
            return Ok(path);
        }
        let real = self.root()?.canonicalize(path)?;
        let real = real.into_os_string().into_string();
        // cap-std writes the directory itself as ".".
        real.map(|real| if real == "." { String::new() } else { real })
            .map_err(|_| FileError::Invalid("The link leads to a name that is not Unicode"))
    }

    /// Opens a regular file. Anything else is `WrongKind`.
    pub fn open_read(&self, path: &str) -> Result<std::fs::File> {
        let path = checked(path)?;
        if path.is_empty() {
            return Err(FileError::WrongKind);
        }
        let root = self.root()?;
        // Looked at first, so that a device is not even opened.
        if !root.metadata(&path)?.is_file() {
            return Err(FileError::WrongKind);
        }
        let file = root.open_with(&path, options().read(true))?.into_std();
        if !file.metadata()?.is_file() {
            return Err(FileError::WrongKind);
        }
        Ok(file)
    }

    /// Opens a regular file to be changed in place.
    pub fn open_write(&self, path: &str, how: WriteOptions) -> Result<Writer> {
        let path = checked(path)?;
        let (parent, name) = split(&path)?;
        let _change = self.change()?;
        let root = self.root_for_change()?;
        let mut wanted = options();
        wanted.write(true).append(how.append).read(how.read);
        if how.create || how.exclusive {
            let dir = subdirectory(&root, parent)?;
            let mut new = wanted.clone();
            new.create_new(true);
            match dir.symlink_metadata(name) {
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    self.reserve(ENTRY_BYTES)?;
                }
                _ if how.exclusive => return Err(FileError::Exists),
                _ => {}
            }
            match dir.open_with(name, &new) {
                Ok(file) => {
                    let file = file.into_std();
                    self.own(&file, FILE_MODE)?;
                    return Ok(Writer::new(self, file, how.append));
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists && !how.exclusive => {}
                Err(error) => return Err(error.into()),
            }
        }
        // Looked at first, so that a device is not even opened.
        if !root.metadata(&path)?.is_file() {
            return Err(FileError::WrongKind);
        }
        let file = root.open_with(&path, &wanted)?.into_std();
        if !file.metadata()?.is_file() {
            return Err(FileError::WrongKind);
        }
        if how.truncate {
            file.set_len(0)?;
            self.freed();
        }
        Ok(Writer::new(self, file, how.append))
    }

    fn make_directory(&self, root: &Dir, path: &str) -> Result<()> {
        let (parent, name) = split(path)?;
        let dir = subdirectory(root, parent)?;
        self.reserve(ENTRY_BYTES)?;
        dir.create_dir(name)?;
        self.chown(&dir, name)?;
        dir.set_permissions(name, cap_std::fs::Permissions::from_mode(DIRECTORY_MODE))?;
        Ok(())
    }

    fn make_directories(&self, root: &Dir, path: &str) -> Result<()> {
        let ends = path.match_indices('/').map(|(at, _)| at);
        for end in ends.chain((!path.is_empty()).then_some(path.len())) {
            let so_far = &path[..end];
            match root.metadata(so_far).map_err(FileError::from) {
                Ok(data) if data.is_dir() => {}
                Ok(_) => return Err(FileError::WrongKind),
                Err(FileError::NotFound) => match self.make_directory(root, so_far) {
                    // Made meanwhile, or a link that leads nowhere: the next step tells.
                    Ok(()) | Err(FileError::Exists) => {}
                    Err(error) => return Err(error),
                },
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Makes one directory, whose parent exists.
    pub fn create_dir(&self, path: &str) -> Result<()> {
        let path = checked(path)?;
        split(&path)?;
        let _change = self.change()?;
        self.make_directory(&self.root_for_change()?, &path)
    }

    /// Makes a directory and those on the way. One that is there is no error.
    pub fn create_dir_all(&self, path: &str) -> Result<()> {
        let path = checked(path)?;
        let _change = self.change()?;
        let root = self.root_for_change()?;
        self.make_directories(&root, &path)?;
        if !path.is_empty() && !root.metadata(&path)?.is_dir() {
            return Err(FileError::WrongKind);
        }
        Ok(())
    }

    /// Renames or moves, and never replaces anything. Links are moved, not followed.
    pub fn rename(&self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (checked(from)?, checked(to)?);
        let ((from_parent, from_name), (to_parent, to_name)) = (split(&from)?, split(&to)?);
        let _change = self.change()?;
        let root = self.root()?;
        let from_dir = subdirectory(&root, from_parent)?;
        let to_dir = subdirectory(&root, to_parent)?;
        renameat_with(
            &from_dir,
            from_name,
            &to_dir,
            to_name,
            RenameFlags::NOREPLACE,
        )
        .map_err(|error| match error {
            Errno::INVAL => FileError::Invalid("A directory cannot be moved into itself"),
            error => error.into(),
        })
    }

    /// Removes a file, or a link itself.
    pub fn remove_file(&self, path: &str) -> Result<()> {
        let path = checked(path)?;
        let (parent, name) = split(&path)?;
        let _change = self.change()?;
        subdirectory(&self.root()?, parent)?.remove_file(name)?;
        self.freed();
        Ok(())
    }

    /// Removes an empty directory.
    pub fn remove_dir(&self, path: &str) -> Result<()> {
        let path = checked(path)?;
        let (parent, name) = split(&path)?;
        let _change = self.change()?;
        subdirectory(&self.root()?, parent)?.remove_dir(name)?;
        self.freed();
        Ok(())
    }

    /// Removes whatever is there with all it holds, without following any link. Nothing
    /// there is no error.
    pub fn remove_all(&self, path: &str) -> Result<()> {
        let path = checked(path)?;
        let (parent, name) = split(&path)?;
        let _change = self.change()?;
        let dir = match self.root().and_then(|root| subdirectory(&root, parent)) {
            Err(FileError::NotFound | FileError::WrongKind) => return Ok(()),
            dir => dir?,
        };
        // Given up when the server becomes busy, which is waiting for this.
        let removed = tree::remove_in(&dir, name.as_ref(), &|| self.is_busy());
        self.freed();
        removed.map_err(|error| {
            if self.is_busy() {
                FileError::Busy
            } else {
                error.into()
            }
        })
    }

    /// Sets the read, write and execute bits of what a path leads to. The other bits of
    /// `mode` are ignored.
    pub fn set_permissions(&self, path: &str, mode: u32) -> Result<()> {
        let path = checked(path)?;
        split(&path)?;
        let _change = self.change()?;
        let mode = cap_std::fs::Permissions::from_mode(mode & 0o777);
        Ok(self.root()?.set_permissions(path, mode)?)
    }

    /// Sets the times of a file or directory, following links. None leaves a time as it is.
    pub fn set_times(
        &self,
        path: &str,
        accessed: Option<SystemTime>,
        modified: Option<SystemTime>,
    ) -> Result<()> {
        let path = checked(path)?;
        split(&path)?;
        let _change = self.change()?;
        let root = self.root()?;
        let data = root.metadata(&path)?;
        if !data.is_file() && !data.is_dir() {
            return Err(FileError::WrongKind);
        }
        let file = root.open_with(&path, options().read(true))?.into_std();
        Ok(set_times(&file, accessed, modified)?)
    }

    /// Flushes the name of a file that was put at `path`, in `dir`, and those of the
    /// directories that may have been made for it.
    fn sync_names(&self, root: &Dir, dir: &Dir, path: &str) -> Result<()> {
        sync_directory(dir)?;
        let mut at = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        while !at.is_empty() {
            at = at.rsplit_once('/').map_or("", |(parent, _)| parent);
            match subdirectory(root, at) {
                Ok(above) => sync_directory(&above)?,
                // Moved by the game server meanwhile. The file is in place all the same.
                Err(FileError::NotFound | FileError::WrongKind) => {}
                Err(error) => return Err(error),
            }
        }
        // The server's own directory may be new as well.
        if let Some(above) = self.0.path.parent() {
            std::fs::File::open(above)?.sync_all()?;
        }
        Ok(())
    }

    /// Flushes everything written so far to the file system that holds the server.
    pub fn flush_file_system(&self) -> Result<()> {
        let directory = self.root()?.open(".")?;
        Ok(rustix::fs::syncfs(&directory)?)
    }

    /// A new file outside the server's directory, on the same file system, that `commit`
    /// moves into it. It counts towards the disk limit, and goes away unless committed.
    pub fn stage(&self) -> Result<Staged> {
        let _change = self.change()?;
        std::fs::create_dir_all(&self.0.staging)?;
        let path = self.0.staging.join(Uuid::now_v7().simple().to_string());
        let file = std::fs::File::create_new(&path)?;
        Ok(Staged {
            files: self.clone(),
            file,
            path: Some(path),
            position: 0,
            length: 0,
        })
    }
}

fn sync_directory(directory: &Dir) -> io::Result<()> {
    // The handle itself may only name the directory, which cannot be flushed.
    directory.open(".")?.sync_all()
}

fn set_times(
    file: &std::fs::File,
    accessed: Option<SystemTime>,
    modified: Option<SystemTime>,
) -> io::Result<()> {
    let mut times = std::fs::FileTimes::new();
    if let Some(accessed) = accessed {
        times = times.set_accessed(accessed);
    }
    if let Some(modified) = modified {
        times = times.set_modified(modified);
    }
    file.set_times(times)
}

/// A file open to be changed in place. Every change is checked against the busy rule and
/// the disk limit when it is made.
pub struct Writer {
    files: Files,
    file: std::fs::File,
    append: bool,
}

impl Writer {
    fn new(files: &Files, file: std::fs::File, append: bool) -> Self {
        Self {
            files: files.clone(),
            file,
            append,
        }
    }

    /// Writes all of `data` at `offset`, or at the end of a file opened to append.
    pub fn write_at(&self, offset: u64, data: &[u8]) -> Result<()> {
        let _change = self.files.change()?;
        let meta = self.file.metadata()?;
        let size = meta.len();
        let start = if self.append { size } else { offset };
        let end = start
            .checked_add(data.len() as u64)
            .ok_or(FileError::DiskFull)?;
        // Writing into a hole takes new space, wherever it is.
        let sparse = std::os::unix::fs::MetadataExt::blocks(&meta).saturating_mul(512) < size;
        let grows = if sparse {
            data.len() as u64
        } else {
            end.saturating_sub(size).min(data.len() as u64)
        };
        self.files.reserve(grows)?;
        if self.append {
            (&self.file).write_all(data)?;
        } else {
            self.file.write_all_at(data, offset)?;
        }
        Ok(())
    }

    /// Reads from a file opened with [`WriteOptions::read`].
    pub fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize> {
        Ok(self.file.read_at(buffer, offset)?)
    }

    pub fn metadata(&self) -> Result<Meta> {
        Ok(Meta::from(&self.file.metadata()?))
    }

    /// Cuts the file short or lengthens it with a hole.
    pub fn set_len(&self, size: u64) -> Result<()> {
        let _change = self.files.change()?;
        let before = self.file.metadata()?.len();
        self.file.set_len(size)?;
        if size < before {
            self.files.freed();
        }
        Ok(())
    }

    /// Only the read, write and execute bits.
    pub fn set_permissions(&self, mode: u32) -> Result<()> {
        use std::os::unix::fs::PermissionsExt as _;
        let _change = self.files.change()?;
        let mode = std::fs::Permissions::from_mode(mode & 0o777);
        Ok(self.file.set_permissions(mode)?)
    }

    pub fn set_times(
        &self,
        accessed: Option<SystemTime>,
        modified: Option<SystemTime>,
    ) -> Result<()> {
        let _change = self.files.change()?;
        Ok(set_times(&self.file, accessed, modified)?)
    }
}

/// A file being written outside the server's directory. See [`Files::stage`].
pub struct Staged {
    files: Files,
    file: std::fs::File,
    /// None once it has been moved into the server's directory.
    path: Option<PathBuf>,
    position: u64,
    length: u64,
}

impl Staged {
    /// Puts the file in place at `path`, making the directories on the way, and returns what
    /// it is now. A link at `path` is followed, so that it stays a link. A file that is
    /// replaced passes its permission bits on.
    pub fn commit(mut self, path: &str, replace: Replace<'_>) -> Result<Meta> {
        let mut path = checked(path)?;
        split(&path)?;
        let files = self.files.clone();
        let _change = files.change()?;
        let root = files.root_for_change()?;
        // A file of a given version is already there, so nothing has to be made for it.
        if !matches!(replace, Replace::Version(_)) {
            files.make_directories(&root, split(&path)?.0)?;
        }
        // Before the lock: a large file takes long to reach the disk.
        if !matches!(replace, Replace::Entry { .. }) {
            self.file.sync_all()?;
        }
        // A new name's room is asked for first: that may take a measurement.
        let reserved = root.symlink_metadata(&path).is_err();
        if reserved {
            files.reserve(ENTRY_BYTES)?;
        }
        // Held over the rename only, not over the flushes after it.
        let one = files
            .0
            .replacing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if matches!(replace, Replace::Any | Replace::Version(_))
            && root.symlink_metadata(&path).is_ok_and(|m| m.is_symlink())
        {
            path = files.real_path(&path)?;
        }
        let (parent, name) = split(&path)?;
        let dir = match (subdirectory(&root, parent), replace) {
            (Err(FileError::NotFound), Replace::Version(_)) => return Err(FileError::Changed),
            (dir, _) => dir?,
        };
        let existing = match dir.symlink_metadata(name) {
            Ok(data) => Some(Meta::from(&data)),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        match (replace, existing) {
            (Replace::Never, Some(_)) => return Err(FileError::Exists),
            // shortcut: the game server can still write between this and the rename, which
            // Linux cannot make one step; upgrade when it gains a compare and rename.
            (Replace::Version(wanted), now) if now.is_none_or(|m| m.version() != wanted) => {
                return Err(FileError::Changed);
            }
            (Replace::Entry { .. }, Some(now)) if now.kind == Kind::Symlink => {}
            (_, Some(now)) if now.kind != Kind::File => return Err(FileError::WrongKind),
            _ => {}
        }
        let mode = match replace {
            Replace::Entry { mode } => mode,
            _ => existing.map_or(FILE_MODE, |m| m.mode),
        };
        files.own(&self.file, mode & 0o777)?;
        let durable = !matches!(replace, Replace::Entry { .. });
        if durable {
            // The owner and mode too; the content is on the disk already.
            self.file.sync_all()?;
        }
        if existing.is_none() && !reserved {
            // It was removed just now: counted, without asking.
            files.quota().written += ENTRY_BYTES;
        }
        let Some(staged) = &self.path else {
            return Err(FileError::NotFound);
        };
        match replace {
            Replace::Never => {
                renameat_with(rustix::fs::CWD, staged, &dir, name, RenameFlags::NOREPLACE)?
            }
            Replace::Any | Replace::Version(_) | Replace::Entry { .. } => {
                renameat(rustix::fs::CWD, staged, &dir, name)?;
            }
        }
        self.path = None;
        let mut quota = files.quota();
        quota.staged -= self.length;
        quota.written += self.length;
        quota.freed |= existing.is_some();
        drop(quota);
        drop(one);
        if durable {
            files.sync_names(&root, &dir, &path)?;
        }
        Ok(Meta::from(&self.file.metadata()?))
    }
}

impl io::Write for Staged {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let end = self.position.saturating_add(data.len() as u64);
        let grows = end.saturating_sub(self.length);
        if grows > 0 {
            self.files
                .with_room(grows, |quota| quota.staged += grows)
                .map_err(io::Error::other)?;
            self.length = end;
        }
        self.file.write_all(data)?;
        self.position = end;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// For archive formats that go back to fill in sizes.
impl io::Seek for Staged {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        self.position = self.file.seek(to)?;
        Ok(self.position)
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            self.files.quota().staged -= self.length;
            // A delete of the server takes the staged files with it.
            if let Err(error) = std::fs::remove_file(&path)
                && error.kind() != ErrorKind::NotFound
            {
                tracing::warn!(%error, "could not remove a staged file");
            }
        }
    }
}

mod trash;
pub use trash::trash_dir;

#[cfg(test)]
mod tests;
