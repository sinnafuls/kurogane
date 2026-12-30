//! Measuring and removing trees a game server has shaped: as deep and as large as it likes,
//! and changing meanwhile. Everything is done relative to directory handles, so no path grows
//! too long for the kernel, links are never followed, and the number of open handles does not
//! grow with the depth.

use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    fs::{File, Permissions},
    io::{self, ErrorKind, Read as _},
    os::unix::fs::{MetadataExt as _, PermissionsExt as _, fchown},
    path::Path,
    time::{Duration, Instant, SystemTime},
};

use cap_std::{
    ambient_authority,
    fs::{Dir, Metadata, MetadataExt},
};
use rustix::fs::{AtFlags, Gid, Mode, OFlags, Uid, chownat, openat, renameat};
use uuid::Uuid;

/// Files and folders one server may have: an empty one takes no space, but it takes an inode.
pub const MAX_ENTRIES: u64 = 1_000_000;

/// How often a measurement starts again because the tree changed under it.
const ATTEMPTS: u32 = 3;
/// How many changes under it a removal puts up with. None are expected: the containers are
/// gone by then.
const CHANGES: u32 = 1000;
/// How many entries made after a removal began, or gone before it reached them, it puts up
/// with. A tree may be as large as it likes; this bounds only what is being refilled.
const REFILLS: u32 = 10_000;
/// A removal that is being refilled, by more than a few files, also gives up after this
/// long, while whoever asked for it still waits for the answer.
const PATIENCE: Duration = Duration::from_secs(5);
const FEW: u32 = 100;
/// Folders taken from one listing. Listing again for each one would read past everything
/// removed before it, which takes ever longer in a wide folder.
const BATCH: usize = 1024;

#[derive(Clone, Copy, Debug)]
pub struct Usage {
    pub bytes: u64,
    /// Counting stops once this is above the limit.
    pub entries: u64,
}

/// A hand-over found more than it goes through.
#[derive(Debug, thiserror::Error)]
#[error("The server has more than {MAX_ENTRIES} files and folders")]
pub struct TooMany;

/// A removal gave up: something kept putting new things in the way.
#[derive(Debug, thiserror::Error)]
#[error("The files kept changing while they were being removed")]
pub struct Changing;

fn changing() -> io::Error {
    io::Error::other(Changing)
}

/// A directory's identity, whatever it is called and wherever it is moved.
type Id = (u64, u64);

fn id(data: &Metadata) -> Id {
    (data.dev(), data.ino())
}

fn changed() -> io::Error {
    io::Error::new(
        ErrorKind::Interrupted,
        "the files changed while they were being looked at",
    )
}

fn is_change(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Interrupted
            | ErrorKind::NotADirectory
            | ErrorKind::IsADirectory
            | ErrorKind::DirectoryNotEmpty
    )
}

/// None when there is nothing there.
fn found<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The directory `name` in `parent`, and nothing that a link leads to. None when it has gone.
fn enter(parent: &Dir, name: &OsStr) -> io::Result<Option<Dir>> {
    let Some(before) = found(parent.symlink_metadata(name))? else {
        return Ok(None);
    };
    if !before.is_dir() {
        return Err(changed());
    }
    // cap-std follows a link that stays below `parent`, so what was opened is compared.
    match parent.open_dir(name) {
        Ok(dir) if id(&dir.dir_metadata()?) == id(&before) => Ok(Some(dir)),
        Ok(_) => Err(changed()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => match parent.symlink_metadata(name) {
            Ok(now) if id(&now) == id(&before) => Err(error),
            _ => Err(changed()),
        },
    }
}

/// Goes back up from `dir`. It may have been moved since it was entered, so the parent has to
/// be the one that was left, or the walk could climb out of the tree.
fn leave(dir: &Dir, parent: Id) -> io::Result<Dir> {
    let up = dir.open_parent_dir(ambient_authority())?;
    if id(&up.dir_metadata()?) != parent {
        return Err(changed());
    }
    Ok(up)
}

/// What the files below `path` take. Links are counted, not followed. None when there is no
/// such directory. An error means that the answer is not known, never that less is used.
pub fn measure(path: &Path) -> io::Result<Option<Usage>> {
    measure_up_to(path, MAX_ENTRIES)
}

fn measure_up_to(path: &Path, max_entries: u64) -> io::Result<Option<Usage>> {
    let Some(root) = found(Dir::open_ambient_dir(path, ambient_authority()))? else {
        return Ok(None);
    };
    let mut attempt = 1;
    loop {
        match measure_once(&root, max_entries) {
            Err(_) if attempt < ATTEMPTS => attempt += 1,
            result => return result.map(Some),
        }
    }
}

fn measure_once(root: &Dir, max_entries: u64) -> io::Result<Usage> {
    let mut bytes = 0_u64;
    let entries = visit(root, max_entries, &mut |data| {
        bytes = bytes.saturating_add(data.blocks().saturating_mul(512));
        Ok(())
    })?;
    Ok(Usage { bytes, entries })
}

/// Shows `seen` everything below `root`, following no link, and says how many there were.
/// Stops one past `max_entries`, which is not shown.
pub fn visit(
    root: &Dir,
    max_entries: u64,
    seen: &mut dyn FnMut(&Metadata) -> io::Result<()>,
) -> io::Result<u64> {
    let mut entries = 0;
    let mut dir = root.try_clone()?;
    // The directories still to be looked at in `dir`, and for each one above it.
    let mut here = list(&dir, max_entries, &mut entries, seen)?;
    let mut above: Vec<(Id, Vec<OsString>)> = Vec::new();
    while entries <= max_entries {
        if let Some(name) = here.pop() {
            if let Some(child) = enter(&dir, &name)? {
                let inside = list(&child, max_entries, &mut entries, seen)?;
                above.push((
                    id(&dir.dir_metadata()?),
                    std::mem::replace(&mut here, inside),
                ));
                dir = child;
            }
        } else if let Some((parent, rest)) = above.pop() {
            dir = leave(&dir, parent)?;
            here = rest;
        } else {
            break;
        }
    }
    Ok(entries)
}

/// Counts what is in `dir` and returns the directories among it.
fn list(
    dir: &Dir,
    max_entries: u64,
    count: &mut u64,
    seen: &mut dyn FnMut(&Metadata) -> io::Result<()>,
) -> io::Result<Vec<OsString>> {
    let mut directories = Vec::new();
    // A directory that was removed after it was entered holds nothing.
    let Some(entries) = found(dir.entries())? else {
        return Ok(directories);
    };
    for entry in entries {
        let Some(entry) = found(entry)? else { break };
        let Some(data) = found(entry.metadata())? else {
            continue;
        };
        *count += 1;
        if *count > max_entries {
            break;
        }
        seen(&data)?;
        if data.is_dir() {
            directories.push(entry.file_name());
        }
    }
    Ok(directories)
}

/// Visits everything below `root` with the directory that holds it, following no link. Fails
/// with `TooMany` rather than hold more than `max_entries` of them.
fn walk(
    root: &Dir,
    max_entries: u64,
    visit: &mut dyn FnMut(&Dir, &OsStr, &Metadata) -> io::Result<()>,
) -> io::Result<()> {
    let mut seen = 0;
    let mut list = |dir: &Dir| -> io::Result<Vec<OsString>> {
        let mut folders = Vec::new();
        // Read before anything is visited, which may add and rename entries.
        let mut entries = Vec::new();
        for entry in dir.entries()? {
            seen += 1;
            if seen > max_entries {
                return Err(io::Error::other(TooMany));
            }
            entries.push(entry?);
        }
        for entry in entries {
            let data = entry.metadata()?;
            let name = entry.file_name();
            visit(dir, &name, &data)?;
            if data.is_dir() {
                folders.push(name);
            }
        }
        Ok(folders)
    };
    let mut dir = root.try_clone()?;
    let mut here = list(&dir)?;
    let mut above: Vec<(Id, Vec<OsString>)> = Vec::new();
    loop {
        if let Some(name) = here.pop() {
            if let Some(child) = enter(&dir, &name)? {
                let inside = list(&child)?;
                above.push((
                    id(&dir.dir_metadata()?),
                    std::mem::replace(&mut here, inside),
                ));
                dir = child;
            }
        } else if let Some((parent, rest)) = above.pop() {
            dir = leave(&dir, parent)?;
            here = rest;
        } else {
            return Ok(());
        }
    }
}

/// Who a server's files belong to, and how much they may take.
#[derive(Clone, Copy)]
pub struct HandOver {
    pub uid: u32,
    pub gid: u32,
    pub limit: u64,
}

impl HandOver {
    fn wants(&self, data: &Metadata) -> bool {
        data.uid() != self.uid
            || data.gid() != self.gid
            || (!data.is_symlink() && data.mode() & 0o6000 != 0)
    }
}

const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

/// Opens one name in `dir` itself, never what a link points to, and only if it is still what
/// was listed there.
fn open_listed(dir: &Dir, name: &OsStr, listed: &Metadata) -> io::Result<File> {
    const TYPE: u32 = 0o170_000;
    let file = File::from(openat(dir, name, READ, Mode::empty())?);
    let now = file.metadata()?;
    if (now.dev(), now.ino()) != id(listed) || now.mode() & TYPE != listed.mode() & TYPE {
        return Err(changed());
    }
    Ok(file)
}

/// Gives what was listed as `name` to the user, without its setuid and setgid bits.
fn give(dir: &Dir, name: &OsStr, listed: &Metadata, to: HandOver) -> io::Result<()> {
    let file = open_listed(dir, name, listed)?;
    // The owner first: changing it can clear the bits by itself, but not those of folders.
    fchown(&file, Some(to.uid), Some(to.gid))?;
    let mode = file.metadata()?.permissions().mode();
    file.set_permissions(Permissions::from_mode(mode & 0o1777))
}

fn chown_entry(dir: &Dir, name: &OsStr, to: HandOver) -> io::Result<()> {
    let (uid, gid) = (Uid::from_raw(to.uid), Gid::from_raw(to.gid));
    chownat(dir, name, Some(uid), Some(gid), AtFlags::SYMLINK_NOFOLLOW)?;
    Ok(())
}

/// What the tree takes. One with more entries than can be counted is full.
fn used_by(path: &Path, max_entries: u64) -> io::Result<u64> {
    Ok(match measure_up_to(path, max_entries)? {
        Some(usage) if usage.entries > max_entries => u64::MAX,
        Some(usage) => usage.bytes,
        None => 0,
    })
}

/// Puts a new file or link of the user's own in the place of `name`, so that the one that
/// also has a name elsewhere is left as it is. It is made in `staging`, so that one cut short
/// does not stay in the server's directory. `used` is what the whole tree takes.
fn replace_with_copy(
    staging: &Path,
    dir: &Dir,
    name: &OsStr,
    data: &Metadata,
    to: HandOver,
    used: &mut u64,
) -> io::Result<()> {
    if !data.is_symlink() && !data.is_file() {
        // A pipe or socket holds nothing.
        return dir.remove_file(name);
    }
    std::fs::create_dir_all(staging)?;
    let staging = Dir::open_ambient_dir(staging, ambient_authority())?;
    let temporary = OsString::from(Uuid::now_v7().simple().to_string());
    let made = if data.is_symlink() {
        dir.read_link_contents(name)
            .and_then(|target| staging.symlink_contents(target, &temporary))
            .and_then(|()| chown_entry(&staging, &temporary, to))
    } else {
        copy(dir, name, data, &staging, &temporary, to, used)
    };
    let done = made.and_then(|()| Ok(renameat(&staging, &temporary, dir, name)?));
    if done.is_err() {
        let _ = staging.remove_file(&temporary);
    }
    done
}

fn copy(
    dir: &Dir,
    name: &OsStr,
    listed: &Metadata,
    staging: &Dir,
    temporary: &OsStr,
    to: HandOver,
    used: &mut u64,
) -> io::Result<()> {
    let from = open_listed(dir, name, listed)?;
    let data = from.metadata()?;
    *used = used
        .saturating_sub(data.blocks().saturating_mul(512))
        .saturating_add(data.len());
    if *used > to.limit {
        return Err(io::Error::new(
            ErrorKind::StorageFull,
            format!(
                "{} has another name outside the server's directory, and a copy of its own \
                 does not fit in the disk limit",
                name.display()
            ),
        ));
    }
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW;
    let mut copy = File::from(openat(
        staging,
        temporary,
        flags | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    io::copy(&mut (&from).take(data.len()), &mut copy)?;
    fchown(&copy, Some(to.uid), Some(to.gid))?;
    copy.set_permissions(Permissions::from_mode(data.permissions().mode() & 0o1777))?;
    copy.set_modified(data.modified()?)?;
    copy.sync_all()
}

/// Gives `path` and everything below it to the user, and takes setuid and setgid bits away.
/// What is already so is not touched. A file that also has a name outside the tree is not
/// changed, since that would change it there too: a copy takes its place in here. The caller
/// keeps others from changing the tree. `staging` is a directory outside it, on the same file
/// system, that is emptied when the daemon starts. Returns how many were replaced.
pub fn hand_over(path: &Path, staging: &Path, to: HandOver) -> io::Result<u64> {
    hand_over_up_to(path, staging, to, MAX_ENTRIES)
}

fn hand_over_up_to(path: &Path, staging: &Path, to: HandOver, max_entries: u64) -> io::Result<u64> {
    let Some(root) = found(Dir::open_ambient_dir(path, ambient_authority()))? else {
        return Ok(0);
    };
    // For files with several names: how many are in here, and how many there are.
    let mut linked: HashMap<Id, (u64, u64)> = HashMap::new();
    walk(&root, max_entries, &mut |_, _, data| {
        if !data.is_dir() && data.nlink() > 1 {
            linked
                .entry((data.dev(), data.ino()))
                .or_insert((0, data.nlink()))
                .0 += 1;
        }
        Ok(())
    })?;
    let mut replaced = 0;
    // Measured when the first copy is needed.
    let mut used = None;
    walk(&root, max_entries, &mut |dir, name, data| {
        if !to.wants(data) {
            Ok(())
        } else if linked.get(&id(data)).is_some_and(|(here, all)| here < all) {
            let used = match &mut used {
                Some(used) => used,
                None => used.insert(used_by(path, max_entries)?),
            };
            replaced += 1;
            replace_with_copy(staging, dir, name, data, to, used)
        } else if data.is_file() || data.is_dir() {
            give(dir, name, data, to)
        } else {
            // Links, pipes and sockets: the bits mean nothing on these.
            chown_entry(dir, name, to)
        }
    })?;
    let data = root.dir_metadata()?;
    if to.wants(&data) {
        give(&root, ".".as_ref(), &data, to)?;
    }
    Ok(replaced)
}

/// Removes `path` and everything below it, without following any link.
pub fn remove(path: &Path) -> io::Result<()> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(ErrorKind::InvalidInput.into());
    };
    let Some(parent) = found(Dir::open_ambient_dir(parent, ambient_authority()))? else {
        return Ok(());
    };
    remove_in(&parent, name, &|| false)
}

/// As `remove`, for the entry `name` of an open directory, and gives up once `stop` says so.
pub fn remove_in(parent: &Dir, name: &OsStr, stop: &dyn Fn() -> bool) -> io::Result<()> {
    remove_patiently(parent, name, PATIENCE, stop)
}

fn remove_patiently(
    parent: &Dir,
    name: &OsStr,
    patience: Duration,
    stop: &dyn Fn() -> bool,
) -> io::Result<()> {
    let mut removal = Removal {
        patience,
        began: SystemTime::now(),
        started: Instant::now(),
        refills: 0,
        changes: 0,
        stop,
    };
    loop {
        match removal.once(parent, name) {
            Err(error) if is_change(&error) => {
                if removal.changes >= CHANGES {
                    return Err(changing());
                }
                removal.changes += 1;
            }
            result => return result,
        }
    }
}

struct Removal<'a> {
    /// How long one that is being refilled goes on.
    patience: Duration,
    /// Compared with the times of entries.
    began: SystemTime,
    /// Measures `patience`, whatever happens to the clock.
    started: Instant,
    refills: u32,
    changes: u32,
    stop: &'a dyn Fn() -> bool,
}

impl Removal<'_> {
    fn go_on(&self) -> io::Result<()> {
        // Looked at for every entry: refills come in bursts, with old entries in between.
        let too_long = self.refills > FEW && self.started.elapsed() > self.patience;
        if too_long || (self.stop)() {
            return Err(changing());
        }
        Ok(())
    }

    fn refill(&mut self) -> io::Result<()> {
        self.refills += 1;
        if self.refills > REFILLS {
            return Err(changing());
        }
        Ok(())
    }

    /// Whether an entry was made after the removal began: by its time of birth, or where
    /// the file system keeps none, of its last change. Nobody can set either. A time that is
    /// still to come says only that the clock was set back since.
    fn is_new(&self, data: &Metadata) -> bool {
        let made = data.created().map_or_else(
            |_| {
                let changed = u64::try_from(data.ctime()).unwrap_or(0);
                SystemTime::UNIX_EPOCH + Duration::from_secs(changed)
            },
            cap_std::time::SystemTime::into_std,
        );
        made > self.began && made <= SystemTime::now()
    }

    fn once(&mut self, parent: &Dir, name: &OsStr) -> io::Result<()> {
        let Some(data) = found(parent.symlink_metadata(name))? else {
            return Ok(());
        };
        if !data.is_dir() {
            return found(parent.remove_file(name)).map(drop);
        }
        let Some(mut dir) = enter(parent, name)? else {
            return Ok(());
        };
        // The folders still to be removed from `dir`, and for each directory entered below
        // the first: what it was entered from, its name, and what is still to be removed
        // there.
        let mut here: Vec<OsString> = Vec::new();
        let mut above: Vec<(Id, OsString, Vec<OsString>)> = Vec::new();
        loop {
            self.go_on()?;
            if let Some(inside) = here.pop() {
                if let Some(child) = enter(&dir, &inside)? {
                    above.push((id(&dir.dir_metadata()?), inside, std::mem::take(&mut here)));
                    dir = child;
                } else {
                    self.refill()?;
                }
                continue;
            }
            here = self.clear(&dir)?;
            if !here.is_empty() {
                continue;
            }
            let Some((up, own, rest)) = above.pop() else {
                return found(parent.remove_dir(name)).map(drop);
            };
            dir = leave(&dir, up)?;
            match found(dir.remove_dir(own)) {
                // Something was put into it meanwhile: a later listing finds it again.
                Err(error) if is_change(&error) && self.changes < CHANGES => self.changes += 1,
                result => drop(result?),
            }
            here = rest;
        }
    }

    /// Removes the files in `dir` and returns up to a batch of its folders. None are left
    /// when it returns none.
    fn clear(&mut self, dir: &Dir) -> io::Result<Vec<OsString>> {
        let mut folders = Vec::new();
        let Some(entries) = found(dir.entries())? else {
            return Ok(folders);
        };
        for entry in entries {
            // A directory that is filled as fast as it is read has no end.
            self.go_on()?;
            let Some(entry) = found(entry)? else { break };
            let Some(data) = found(entry.metadata())? else {
                continue;
            };
            if self.is_new(&data) {
                self.refill()?;
            }
            if !data.is_dir() {
                found(dir.remove_file(entry.file_name()))?;
            } else if folders.len() < BATCH {
                folders.push(entry.file_name());
            } else {
                break;
            }
        }
        Ok(folders)
    }
}

#[cfg(test)]
pub mod tests {
    use super::HandOver;
    use std::io::ErrorKind;
    use std::{
        os::unix::fs::{MetadataExt, PermissionsExt, symlink},
        path::{Path, PathBuf},
        process::Command,
        sync::atomic::{AtomicBool, Ordering},
    };

    use cap_std::{ambient_authority, fs::Dir};

    use super::{measure, measure_up_to, remove};

    /// A temporary directory that `rm` removes, whatever a test left in it.
    pub struct Scratch(tempfile::TempDir);

    impl Scratch {
        pub fn new() -> Self {
            Self(tempfile::tempdir().expect("tempdir"))
        }

        pub fn path(&self) -> &Path {
            self.0.path()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = Command::new("rm")
                .arg("-rf")
                .args(
                    std::fs::read_dir(self.path())
                        .into_iter()
                        .flatten()
                        .map(|e| e.map_or_else(|_| PathBuf::new(), |e| e.path())),
                )
                .status();
        }
    }

    /// `levels` directories inside each other, with a file of `bytes` in the last.
    fn deep(root: &Path, levels: usize, bytes: usize) {
        let mut dir = Dir::open_ambient_dir(root, ambient_authority()).expect("root");
        for _ in 0..levels {
            dir.create_dir("d").expect("mkdir");
            dir = dir.open_dir("d").expect("open");
        }
        dir.write("big", vec![1; bytes]).expect("write");
    }

    /// The limit a service gets unless it asks for more.
    fn few_descriptors() {
        let done = Command::new("prlimit")
            .arg(format!("--pid={}", std::process::id()))
            .arg("--nofile=1024:")
            .status()
            .expect("prlimit");
        assert!(done.success());
    }

    #[test]
    fn a_tree_deeper_than_any_path_is_measured_and_removed() {
        few_descriptors();
        let scratch = Scratch::new();
        let tree = scratch.path().join("tree");
        std::fs::create_dir(&tree).expect("mkdir");
        deep(&tree, 5000, 4 << 20);
        let usage = measure(&tree).expect("measured").expect("there");
        assert_eq!(usage.entries, 5001);
        assert!(usage.bytes >= (4 << 20) + 5000 * 512, "{usage:?}");
        remove(&tree).expect("removed");
        assert!(!tree.exists());
    }

    #[test]
    fn counting_stops_above_the_limit_on_entries() {
        let scratch = Scratch::new();
        for name in 0..30 {
            std::fs::write(scratch.path().join(name.to_string()), "").expect("write");
        }
        let usage = |max| {
            measure_up_to(scratch.path(), max)
                .expect("measured")
                .expect("there")
                .entries
        };
        assert_eq!(usage(30), 30);
        assert_eq!(usage(10), 11);
        // Cut short, the count of bytes is too low to go by.
        assert!(super::used_by(scratch.path(), 30).expect("measured") < 1 << 30);
        assert_eq!(
            super::used_by(scratch.path(), 10).expect("measured"),
            u64::MAX
        );
        assert!(measure(&scratch.path().join("none")).expect("ok").is_none());
    }

    #[test]
    fn a_folder_that_cannot_be_read_is_not_counted_as_empty() {
        let scratch = Scratch::new();
        let hidden = scratch.path().join("hidden");
        std::fs::create_dir(&hidden).expect("mkdir");
        std::fs::write(hidden.join("big"), vec![1; 1 << 20]).expect("write");
        std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        // Root reads it all the same, and then it has to be counted.
        match measure(scratch.path()) {
            Ok(usage) => assert!(usage.expect("there").bytes >= 1 << 20),
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied),
        }
        std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    }

    #[test]
    fn a_hostile_tree_is_removed_and_its_links_are_not_followed() {
        let scratch = Scratch::new();
        let outside = scratch.path().join("outside");
        std::fs::create_dir(&outside).expect("mkdir");
        std::fs::write(outside.join("canary"), "safe").expect("write");
        let tree = scratch.path().join("tree");
        std::fs::create_dir_all(tree.join("a/b/c")).expect("mkdir");
        std::fs::write(tree.join("a/b/c/file"), "x").expect("write");
        for (link, target) in [
            ("out", outside.as_path()),
            ("a/up", Path::new("..")),
            ("a/b/root", Path::new("/")),
            ("loop", Path::new("loop")),
            ("sibling", Path::new("a")),
            ("nowhere", Path::new("../none")),
        ] {
            symlink(target, tree.join(link)).expect("link");
        }
        let fifo = Command::new("mkfifo").arg(tree.join("a/pipe")).status();
        assert!(fifo.expect("mkfifo").success());
        remove(&tree).expect("removed");
        assert!(!tree.exists());
        assert_eq!(
            std::fs::read_to_string(outside.join("canary")).expect("read"),
            "safe"
        );
        // A link in place of the tree itself is removed, not what it points to.
        symlink(&outside, &tree).expect("link");
        remove(&tree).expect("removed");
        assert!(outside.join("canary").exists());
        remove(&tree).expect("nothing there is fine");
    }

    /// Everything that reading, writing, chowning or deleting would change.
    fn traces(path: &Path) -> (u64, u32, u32, u32, i64, i64, i64, i64) {
        let data = std::fs::symlink_metadata(path).expect("outside");
        (
            data.len(),
            data.uid(),
            data.gid(),
            data.mode(),
            data.mtime(),
            data.mtime_nsec(),
            data.ctime(),
            data.ctime_nsec(),
        )
    }

    #[test]
    fn a_hand_over_takes_the_bits_and_changes_nothing_outside() {
        let scratch = Scratch::new();
        let outside = scratch.path().join("outside");
        std::fs::write(&outside, "theirs").expect("write");
        let mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
        };
        mode(&outside, 0o4755);
        let tree = scratch.path().join("tree");
        std::fs::create_dir_all(tree.join("a/b")).expect("mkdir");
        for name in ["suid", "a/b/sgid", "a/kept"] {
            std::fs::write(tree.join(name), "x").expect("write");
        }
        mode(&tree.join("suid"), 0o4755);
        // Only root, as the daemon is, can open a file that nobody may read.
        let root = std::fs::metadata(scratch.path()).expect("metadata").uid() == 0;
        let sgid = if root { 0 } else { 0o600 };
        mode(&tree.join("a/b/sgid"), 0o2000 | sgid);
        mode(&tree.join("a"), 0o3775);
        mode(&tree, 0o2755);
        std::fs::hard_link(tree.join("a/kept"), tree.join("a/b/kept")).expect("link");
        std::fs::hard_link(&outside, tree.join("in1")).expect("link");
        std::fs::hard_link(&outside, tree.join("a/in2")).expect("link");
        symlink(&outside, tree.join("way-out")).expect("link");
        symlink(scratch.path(), tree.join("a/way-up")).expect("link");
        let data = std::fs::metadata(scratch.path()).expect("metadata");
        // As root the files can be given to someone else, which shows that they were.
        let (uid, gid) = if data.uid() == 0 {
            (988, 987)
        } else {
            (data.uid(), data.gid())
        };
        let to = HandOver {
            uid,
            gid,
            limit: 1 << 30,
        };
        let before = traces(&outside);
        let staging = scratch.path().join("staging");
        assert_eq!(super::hand_over(&tree, &staging, to).expect("done"), 2);
        let after = traces(&outside);
        // Only its count of names changed, and with that its ctime.
        assert_eq!(
            (after.0, after.1, after.2, after.3, after.4),
            (before.0, before.1, before.2, before.3, before.4)
        );
        for name in ["in1", "a/in2"] {
            assert_eq!(
                std::fs::read_to_string(tree.join(name)).expect("kept"),
                "theirs"
            );
            let data = std::fs::metadata(tree.join(name)).expect("there");
            assert_eq!((data.nlink(), data.mode() & 0o7777), (1, 0o755), "{name}");
            assert_eq!((data.uid(), data.gid()), (uid, gid), "{name}");
        }
        for (name, wanted) in [
            ("", 0o755),
            ("suid", 0o755),
            ("a", 0o1775),
            ("a/b/sgid", sgid),
        ] {
            let data = std::fs::symlink_metadata(tree.join(name)).expect("there");
            assert_eq!(data.mode() & 0o7777, wanted, "{name}");
            assert_eq!((data.uid(), data.gid()), (uid, gid), "{name}");
        }
        for name in ["way-out", "a/way-up"] {
            let data = std::fs::symlink_metadata(tree.join(name)).expect("there");
            assert_eq!((data.uid(), data.gid()), (uid, gid), "{name}");
        }
        assert_eq!(
            std::fs::metadata(tree.join("a/b/kept"))
                .expect("kept")
                .nlink(),
            2
        );
        // No temporary copy is left.
        assert_eq!(std::fs::read_dir(&staging).expect("read").count(), 0);
        for folder in ["", "a"] {
            assert_eq!(
                std::fs::read_dir(tree.join(folder)).expect("read").count(),
                4
            );
        }
    }

    /// A snapshot made of hard links, as `cp -al` makes one.
    #[test]
    fn a_hand_over_leaves_linked_files_that_are_already_right() {
        let scratch = Scratch::new();
        let tree = scratch.path().join("tree");
        std::fs::create_dir(&tree).expect("mkdir");
        std::fs::write(tree.join("world"), "x").expect("write");
        std::fs::hard_link(tree.join("world"), scratch.path().join("snapshot")).expect("link");
        let data = std::fs::metadata(tree.join("world")).expect("there");
        let to = HandOver {
            uid: data.uid(),
            gid: data.gid(),
            limit: 0,
        };
        let staging = scratch.path().join("staging");
        assert_eq!(super::hand_over(&tree, &staging, to).expect("done"), 0);
        assert_eq!(
            std::fs::metadata(tree.join("world")).expect("there").ino(),
            data.ino()
        );
    }

    #[test]
    fn a_copy_that_passes_the_disk_limit_is_not_made() {
        let scratch = Scratch::new();
        let tree = scratch.path().join("tree");
        std::fs::create_dir(&tree).expect("mkdir");
        let outside = scratch.path().join("outside");
        std::fs::File::create(&outside)
            .and_then(|f| f.set_len(10 << 20))
            .expect("sparse");
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o4755)).expect("chmod");
        std::fs::hard_link(&outside, tree.join("in")).expect("link");
        let data = std::fs::metadata(&outside).expect("there");
        let to = HandOver {
            uid: data.uid(),
            gid: data.gid(),
            limit: 1 << 20,
        };
        let staging = scratch.path().join("staging");
        let error = super::hand_over(&tree, &staging, to).expect_err("does not fit");
        assert_eq!(error.kind(), ErrorKind::StorageFull);
        assert_eq!(std::fs::read_dir(&tree).expect("read").count(), 1);
        assert_eq!(
            std::fs::metadata(&outside).expect("there").mode() & 0o7777,
            0o4755
        );
    }

    #[test]
    fn a_hand_over_of_too_many_entries_stops_before_it_changes_anything() {
        let scratch = Scratch::new();
        let tree = scratch.path().join("tree");
        std::fs::create_dir_all(tree.join("a")).expect("mkdir");
        for name in ["one", "a/two", "a/three"] {
            std::fs::write(tree.join(name), "x").expect("write");
            let bits = std::fs::Permissions::from_mode(0o4755);
            std::fs::set_permissions(tree.join(name), bits).expect("chmod");
        }
        let data = std::fs::metadata(&tree).expect("there");
        let to = HandOver {
            uid: data.uid(),
            gid: data.gid(),
            limit: 1 << 30,
        };
        let staging = scratch.path().join("staging");
        let error = super::hand_over_up_to(&tree, &staging, to, 3).expect_err("four are there");
        assert!(
            error.get_ref().is_some_and(|e| e.is::<super::TooMany>()),
            "{error}"
        );
        let mode = std::fs::metadata(tree.join("one")).expect("there").mode();
        assert_eq!(mode & 0o7777, 0o4755);
        super::hand_over_up_to(&tree, &staging, to, 4).expect("all four");
    }

    #[test]
    fn a_copy_is_made_outside_the_tree() {
        let scratch = Scratch::new();
        let (tree, staging) = (scratch.path().join("tree"), scratch.path().join("staging"));
        std::fs::create_dir_all(tree.join(".kurogane-mine")).expect("mkdir");
        std::fs::write(scratch.path().join("outside"), "x").expect("write");
        std::fs::hard_link(scratch.path().join("outside"), tree.join("in")).expect("link");
        let data = std::fs::metadata(&tree).expect("there");
        let mut to = HandOver {
            uid: data.uid(),
            gid: data.gid(),
            limit: 1 << 30,
        };
        // Makes the linked file one that is not right yet.
        let bits = std::fs::Permissions::from_mode(0o4755);
        std::fs::set_permissions(tree.join("in"), bits).expect("chmod");
        // Nowhere to make the copy, so none is made: in the tree least of all.
        std::fs::write(&staging, "").expect("in the way");
        super::hand_over(&tree, &staging, to).expect_err("no staging");
        assert_eq!(std::fs::read_dir(&tree).expect("read").count(), 2);
        std::fs::remove_file(&staging).expect("remove");
        assert_eq!(super::hand_over(&tree, &staging, to).expect("done"), 1);
        // A name of the user's own that looks like a temporary stays.
        assert!(tree.join(".kurogane-mine").exists());
        // A link with a name outside is made anew the same way. Only root can give it to
        // another user, which is what calls for that.
        if to.uid == 0 {
            (to.uid, to.gid) = (988, 987);
            let outside = scratch.path().join("link");
            symlink("nowhere", &outside).expect("link");
            std::fs::hard_link(&outside, tree.join("way")).expect("link");
            super::hand_over(&tree, &staging, to).expect("done");
            let made = std::fs::symlink_metadata(tree.join("way")).expect("there");
            assert_eq!((made.nlink(), made.uid(), made.gid()), (1, 988, 987));
            let left = std::fs::symlink_metadata(&outside).expect("there");
            assert_eq!(left.uid(), 0);
            assert_eq!(std::fs::read_dir(&staging).expect("read").count(), 0);
        }
    }

    #[test]
    fn what_is_not_what_was_listed_is_left_alone() {
        let scratch = Scratch::new();
        for name in ["listed", "other"] {
            std::fs::write(scratch.path().join(name), name).expect("write");
        }
        let other = scratch.path().join("other");
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o4755)).expect("chmod");
        let dir = Dir::open_ambient_dir(scratch.path(), ambient_authority()).expect("open");
        let listed = dir.symlink_metadata("listed").expect("listed");
        let to = HandOver {
            uid: 988,
            gid: 987,
            limit: 1 << 30,
        };
        let before = traces(&other);
        let error = super::give(&dir, "other".as_ref(), &listed, to).expect_err("not listed");
        assert_eq!(error.kind(), ErrorKind::Interrupted);
        let mut used = 0;
        let copy = "copy".as_ref();
        let error = super::copy(&dir, "other".as_ref(), &listed, &dir, copy, to, &mut used)
            .expect_err("not listed");
        assert_eq!(error.kind(), ErrorKind::Interrupted);
        assert_eq!(traces(&other), before);
        assert!(!scratch.path().join("copy").exists());
    }

    #[test]
    fn a_folder_swapped_with_a_link_leads_nowhere_outside() {
        const BIG: usize = 8 << 20;
        let scratch = Scratch::new();
        let outside = scratch.path().join("outside");
        std::fs::create_dir(&outside).expect("mkdir");
        for name in ["canary", "server.properties"] {
            std::fs::write(outside.join(name), vec![b'#'; BIG]).expect("write");
        }
        let server = scratch.path().join("server");
        let data = std::fs::metadata(scratch.path()).expect("metadata");
        let user = crate::config::ContainerUser {
            uid: data.uid(),
            gid: data.gid(),
        };
        let paths = [
            outside.clone(),
            outside.join("canary"),
            outside.join("server.properties"),
        ];
        let before: Vec<_> = paths.iter().map(|p| traces(p)).collect();
        let set = [("a".to_owned(), "b".to_owned())].into();
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let (dir, other) = (server.join("d"), server.join("other"));
                let spare = server.join("spare");
                // Fails now and then, while the tree is being removed.
                while !stop.load(Ordering::Relaxed) {
                    let _ = symlink(&outside, &other);
                    let _ = std::fs::rename(&dir, &spare);
                    let _ = std::fs::rename(&other, &dir);
                    let _ = std::fs::rename(&spare, &other);
                }
            });
            for _ in 0..300 {
                // Through cap-std, or the test itself would follow the link outside.
                let _ = std::fs::create_dir(&server);
                if let Ok(root) = Dir::open_ambient_dir(&server, ambient_authority()) {
                    let _ = root.create_dir_all("d/in/deeper");
                    let _ = root.write("d/in/deeper/file", "x");
                }
                if let Ok(Some(usage)) = measure(&server) {
                    assert!(usage.bytes < BIG as u64 / 2, "read outside: {usage:?}");
                }
                if let Ok(root) = crate::files::create_server_dir(&server, user) {
                    let _ = crate::files::set_properties(&root, "d/server.properties", &set, user);
                }
                let _ = remove(&server);
            }
            stop.store(true, Ordering::Relaxed);
        });
        let after: Vec<_> = paths.iter().map(|p| traces(p)).collect();
        assert_eq!(before, after);
        assert_eq!(std::fs::read_dir(&outside).expect("read").count(), 2);
        remove(&server).expect("removed");
        assert!(!server.exists());
    }

    #[test]
    fn a_removal_that_is_refilled_as_it_goes_gives_up() {
        let scratch = Scratch::new();
        let dir = scratch.path().join("d");
        std::fs::create_dir(&dir).expect("mkdir");
        std::fs::create_dir(dir.join("first")).expect("mkdir");
        let parent =
            cap_std::fs::Dir::open_ambient_dir(scratch.path(), cap_std::ambient_authority())
                .expect("open");
        let made = std::cell::Cell::new(0_u32);
        // Puts a folder in before every step, so there is never an end.
        let refill = || {
            made.set(made.get() + 1);
            std::fs::create_dir(dir.join(made.get().to_string())).expect("mkdir");
            made.get() >= 100_000
        };
        // Time does not end it here, so the count has to.
        let error =
            super::remove_patiently(&parent, "d".as_ref(), std::time::Duration::MAX, &refill)
                .expect_err("given up");
        assert!(
            error.get_ref().is_some_and(|e| e.is::<super::Changing>()),
            "{error}"
        );
        assert!(made.get() < 100_000, "only `stop` ended it");
    }
}
