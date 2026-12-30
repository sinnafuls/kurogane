//! A whole server as a `.tar.gz`, for backups. Everything is read and written relative to
//! directory handles, and no link is followed in either direction.
//!
//! A directory's entry comes after what is in it, so that unpacking can give it its time and
//! mode at once: nothing is made in it afterwards, and no list of directories is kept.

use std::{
    cell::Cell,
    ffi::{OsStr, OsString},
    fs::{File, Permissions},
    io::{self, BufReader, ErrorKind, Read, Write},
    os::unix::{
        ffi::OsStrExt as _,
        fs::{PermissionsExt as _, lchown},
    },
    path::{Path, PathBuf},
    rc::Rc,
};

use cap_std::fs::Dir;
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use rustix::{
    fs::{
        AtFlags, FileType, Gid, Mode, OFlags, Timespec, Timestamps, UTIME_OMIT, Uid, chownat,
        mkdirat, openat, statat, symlinkat, syncfs, unlinkat, utimensat,
    },
    io::Errno,
};
use tar::{EntryType, Header};

use super::{
    FileError, Files, Kind, Meta, Result, Watch,
    archive::{Budget, Packing, failure, raw_parts},
};
use crate::{config::ContainerUser, tree::MAX_ENTRIES};

const MAX_NOTES: usize = 100;
/// Of all notes together: Hello carries them for an hour.
const MAX_NOTE_BYTES: usize = 16 * 1024;
/// The kernel takes no longer path, so neither does an archive.
pub const MAX_PATH_BYTES: usize = 4096;
/// What one entry may take before its content: its header, and a long name and link target.
const MAX_HEADER_BYTES: u64 = 64 * 1024;
/// About what an entry takes on the disk besides its content.
const ENTRY_BYTES: u64 = 4096;

const DAMAGED: FileError = FileError::Invalid("The archive is damaged");
pub const TOO_LARGE: FileError =
    FileError::Invalid("The files add up to more than the server's disk limit");
const TOO_LONG: FileError = FileError::Invalid("A path in the archive is too long");
pub const TOO_MANY: FileError =
    FileError::Invalid("There are more than 1,000,000 files and folders");

/// Adds a note about one path, while there is room for it.
pub fn note(notes: &mut Vec<String>, path: &Path, what: &str) {
    let path: String = path.to_string_lossy().chars().take(200).collect();
    let note = format!("{path}: {what}");
    let held: usize = notes.iter().map(String::len).sum();
    if notes.len() < MAX_NOTES && held + note.len() <= MAX_NOTE_BYTES && !notes.contains(&note) {
        notes.push(note);
    }
}

// Packing.

/// A directory that is being packed.
struct Folder {
    path: PathBuf,
    meta: Meta,
    /// The directories in it still to be packed, and which ones they were when listed.
    waiting: Vec<(OsString, (u64, u64))>,
}

struct Packer<'a, 'w, W: Write> {
    tar: tar::Builder<W>,
    watch: &'a mut Watch<'w>,
    done: u64,
    total: u64,
    /// What the files may still add up to.
    left: u64,
    entries: u64,
    notes: Vec<String>,
    /// False once anything is left out or changed, but for what is no file, folder or link.
    complete: bool,
}

/// What [`pack`] could not put in as it was.
pub struct Packed {
    pub notes: Vec<String>,
    pub complete: bool,
}

/// Names and link targets go in as they are: the `tar` crate's own way tidies them up.
fn seal(header: &mut Header, name: &[u8], link: &[u8]) {
    let old = header.as_old_mut();
    for (field, bytes) in [(&mut old.name, name), (&mut old.linkname, link)] {
        let length = bytes.len().min(field.len());
        field[..length].copy_from_slice(&bytes[..length]);
    }
    header.set_cksum();
}

struct Item<'a> {
    kind: EntryType,
    path: &'a Path,
    link: &'a [u8],
    meta: &'a Meta,
    size: u64,
}

fn put<W: Write>(tar: &mut tar::Builder<W>, item: &Item<'_>, content: &mut dyn Read) -> Result<()> {
    let mut name = item.path.as_os_str().as_bytes().to_vec();
    if item.kind.is_dir() {
        name.push(b'/');
    }
    for (kind, long) in [
        (EntryType::GNULongName, name.as_slice()),
        (EntryType::GNULongLink, item.link),
    ] {
        if long.len() > 100 {
            let mut header = Header::new_gnu();
            header.set_entry_type(kind);
            header.set_mode(0o644);
            header.set_uid(0);
            header.set_gid(0);
            header.set_mtime(0);
            header.set_size(long.len() as u64 + 1);
            seal(&mut header, b"././@LongLink", b"");
            tar.append(&header, long.chain(&[0_u8][..]))
                .map_err(failure)?;
        }
    }
    let mut header = Header::new_gnu();
    header.set_entry_type(item.kind);
    header.set_mode(item.meta.mode);
    header.set_mtime(u64::try_from(item.meta.modified).unwrap_or(0));
    header.set_uid(item.meta.uid.into());
    header.set_gid(item.meta.gid.into());
    header.set_size(item.size);
    seal(&mut header, &name, item.link);
    tar.append(&header, content).map_err(failure)
}

impl<W: Write> Packer<'_, '_, W> {
    /// Notes what is missing from the archive, or is not there as it was.
    fn miss(&mut self, path: &Path, what: &str) {
        // Also when there is no room left for the note.
        self.complete = false;
        self.note(path, what);
    }

    fn note(&mut self, path: &Path, what: &str) {
        note(&mut self.notes, path, what);
    }

    /// Packs what is in `dir`, but for the directories, which are left for later.
    fn folder(&mut self, dir: &Dir, path: PathBuf, meta: Meta) -> Result<Folder> {
        let mut waiting = Vec::new();
        for entry in dir.entries()? {
            (self.watch)(self.done, self.total)?;
            let entry = entry?;
            let name = entry.file_name();
            let meta = match entry.metadata() {
                Ok(data) => Meta::from(&data),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    self.complete = false;
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            self.entries += 1;
            if self.entries > MAX_ENTRIES {
                return Err(TOO_MANY);
            }
            let path = path.join(&name);
            if path.as_os_str().len() >= MAX_PATH_BYTES {
                self.miss(&path, "left out, because its path is too long");
                continue;
            }
            match meta.kind {
                Kind::File => self.file(dir, &name, &path)?,
                Kind::Directory => waiting.push((name, meta.identity())),
                Kind::Symlink => match dir.read_link_contents(&name) {
                    Ok(target) => {
                        let item = Item {
                            kind: EntryType::Symlink,
                            path: &path,
                            link: target.as_os_str().as_bytes(),
                            meta: &meta,
                            size: 0,
                        };
                        put(&mut self.tar, &item, &mut io::empty())?;
                    }
                    Err(_) => self.miss(&path, "left out, because it changed meanwhile"),
                },
                Kind::Other => self.note(&path, "left out, because it is not a file"),
            }
        }
        Ok(Folder {
            path,
            meta,
            waiting,
        })
    }

    fn file(&mut self, dir: &Dir, name: &OsStr, path: &Path) -> Result<()> {
        let flags =
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
        let file = match openat(dir, name, flags, Mode::empty()) {
            Ok(file) => File::from(file),
            Err(Errno::NOENT | Errno::LOOP | Errno::NXIO) => {
                self.miss(path, "left out, because it was removed meanwhile");
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        // Of what was opened: a game often puts a new file in the place of an old one.
        let before = Meta::from(&file.metadata()?);
        if before.kind != Kind::File {
            self.miss(path, "left out, because it changed meanwhile");
            return Ok(());
        }
        // A sparse file can claim any size, and a restore could not hold it either.
        self.left = self.left.checked_sub(before.size).ok_or(TOO_LARGE)?;
        let item = Item {
            kind: EntryType::Regular,
            path,
            link: b"",
            meta: &before,
            size: before.size,
        };
        let mut read = Packing {
            file,
            left: before.size,
            done: &mut self.done,
            total: self.total,
            watch: &mut *self.watch,
            padded: false,
        };
        put(&mut self.tar, &item, &mut read)?;
        let after = Meta::from(&read.file.metadata()?);
        let state = |m: &Meta| (m.size, m.modified, m.modified_nanos);
        // Padded with zeros where it was cut short, even if it looks the same again.
        if read.padded || state(&after) != state(&before) {
            self.miss(path, "changed while it was read");
        }
        Ok(())
    }
}

/// Packs everything the server has. Also returns what was left out or changed meanwhile.
pub fn pack<W: Write>(files: &Files, out: W, watch: &mut Watch<'_>) -> Result<(W, Packed)> {
    // A tree that keeps changing may have no measure.
    let used = files
        .measure_server()
        .ok()
        .flatten()
        .map(|usage| usage.bytes);
    let mut packer = Packer {
        tar: tar::Builder::new(GzEncoder::new(out, Compression::default())),
        watch,
        done: 0,
        total: used.unwrap_or(files.limit()),
        // The limit may have been lowered below what is there.
        left: files.limit().max(used.unwrap_or(0)),
        entries: 0,
        notes: Vec::new(),
        complete: true,
    };
    let root = match files.root() {
        Ok(root) => Some(root),
        // Nothing was ever installed or written.
        Err(FileError::NotFound) => None,
        Err(error) => return Err(error),
    };
    if let Some(root) = root {
        let meta = Meta::from(&root.dir_metadata()?);
        let mut open = vec![packer.folder(&root, PathBuf::new(), meta)?];
        while let Some(at) = open.last_mut() {
            if let Some((name, listed)) = at.waiting.pop() {
                let path = at.path.join(name);
                // By its path, so that no more handles are open the deeper it goes. A link in
                // the way leads to another directory than the one that was listed.
                let inside = match root.open_dir(&path) {
                    Ok(dir) => {
                        let meta = Meta::from(&dir.dir_metadata()?);
                        (meta.identity() == listed).then_some((dir, meta))
                    }
                    Err(error) => match FileError::from(error) {
                        FileError::NotFound | FileError::WrongKind => None,
                        error => return Err(error),
                    },
                };
                match inside {
                    Some((dir, meta)) => {
                        let folder = packer.folder(&dir, path, meta)?;
                        open.push(folder);
                    }
                    None => packer.miss(&path, "left out, because it was moved meanwhile"),
                }
            } else if let Some(done) = open.pop()
                && !done.path.as_os_str().is_empty()
            {
                let item = Item {
                    kind: EntryType::Directory,
                    path: &done.path,
                    link: b"",
                    meta: &done.meta,
                    size: 0,
                };
                put(&mut packer.tar, &item, &mut io::empty())?;
            }
        }
    }
    let gzip = packer.tar.into_inner().map_err(failure)?;
    let packed = Packed {
        notes: packer.notes,
        complete: packer.complete,
    };
    Ok((gzip.finish().map_err(failure)?, packed))
}

// Unpacking.

/// The tree that is being made, which only this process can reach.
struct Tree {
    root: File,
    user: ContainerUser,
    /// The directory that was last written to, which the next entry is likely in as well.
    at: Option<(Vec<u8>, File)>,
    /// Entries of the archive, and directories made for them that are not entries themselves.
    count: u64,
}

impl Tree {
    /// A new directory at `target`, to be filled.
    fn create(target: &Path, user: ContainerUser) -> Result<Self> {
        std::fs::create_dir(target)?;
        std::fs::set_permissions(target, Permissions::from_mode(0o755))?;
        lchown(target, Some(user.uid), Some(user.gid))?;
        Ok(Self {
            root: File::open(target)?,
            user,
            at: None,
            count: 0,
        })
    }

    fn count(&mut self, room: &mut dyn FnMut(u64) -> Result<()>) -> Result<()> {
        self.count += 1;
        if self.count > MAX_ENTRIES {
            return Err(TOO_MANY);
        }
        room(ENTRY_BYTES)
    }

    fn own(&self, dir: &File, name: &OsStr) -> Result<()> {
        let (uid, gid) = (Uid::from_raw(self.user.uid), Gid::from_raw(self.user.gid));
        chownat(dir, name, Some(uid), Some(gid), AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(())
    }

    /// The directory of that path, made if it is not there. Anything else in the way, a link
    /// above all, is an error. With `counted`, one that is made was counted as an entry.
    fn directory(
        &mut self,
        parts: &[&[u8]],
        mut counted: bool,
        room: &mut dyn FnMut(u64) -> Result<()>,
    ) -> Result<File> {
        let path = parts.join(&b'/');
        if let Some((at, dir)) = &self.at
            && *at == path
        {
            return Ok(dir.try_clone()?);
        }
        let mut dir = self.root.try_clone()?;
        for part in parts {
            let part = OsStr::from_bytes(part);
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let next = match openat(&dir, part, flags, Mode::empty()) {
                Err(Errno::NOENT) => {
                    if !std::mem::take(&mut counted) {
                        self.count(room)?;
                    }
                    mkdirat(&dir, part, Mode::from_raw_mode(0o755))?;
                    self.own(&dir, part)?;
                    openat(&dir, part, flags, Mode::empty())
                }
                there => there,
            };
            dir = match next {
                Ok(next) => File::from(next),
                Err(Errno::NOTDIR | Errno::LOOP) => {
                    return Err(FileError::Invalid(
                        "An entry of the archive goes through something that is not a directory",
                    ));
                }
                Err(error) => return Err(error.into()),
            };
        }
        self.at = Some((path, dir.try_clone()?));
        Ok(dir)
    }

    /// Makes a file or link, in the place of one of the same name if there is one: a file
    /// that a game moved while it was packed can be in the archive twice.
    fn make<T>(
        &self,
        dir: &File,
        name: &OsStr,
        make: impl Fn() -> rustix::io::Result<T>,
    ) -> Result<T> {
        let made = match make() {
            Err(Errno::EXIST) => {
                unlinkat(dir, name, AtFlags::empty())?;
                make()?
            }
            made => made?,
        };
        self.own(dir, name)?;
        Ok(made)
    }
}

fn stamp(dir: &File, name: &OsStr, modified: i64) -> Result<()> {
    let time = |tv_sec, tv_nsec| Timespec { tv_sec, tv_nsec };
    let times = Timestamps {
        last_access: time(0, UTIME_OMIT),
        last_modification: time(modified, 0),
    };
    utimensat(dir, name, &times, AtFlags::SYMLINK_NOFOLLOW)?;
    Ok(())
}

/// What went wrong while the archive was read.
fn unread(error: io::Error) -> FileError {
    match failure(error) {
        FileError::Io(_) => DAMAGED,
        error => error,
    }
}

/// What a mirror has under a name.
pub enum Held {
    Nothing,
    File { size: u64, modified: i64 },
    Folder,
    Other,
}

/// A tree made one name at a time, as another machine lists it. A name is a single name,
/// which the caller has checked, and no link is made or followed. `room` is as for [`unpack`].
pub struct Mirror(Tree);

impl Mirror {
    pub fn new(target: &Path, user: ContainerUser) -> Result<Self> {
        Ok(Self(Tree::create(target, user)?))
    }

    /// What is under `name` in the folder at `parents`, which has to be there.
    pub fn held(&mut self, parents: &[&[u8]], name: &[u8]) -> Result<Held> {
        let dir = self.0.directory(parents, false, &mut |_| Ok(()))?;
        let stat = match statat(&dir, OsStr::from_bytes(name), AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => return Ok(Held::Nothing),
            stat => stat?,
        };
        Ok(match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile => Held::File {
                size: u64::try_from(stat.st_size).unwrap_or(0),
                modified: stat.st_mtime,
            },
            FileType::Directory => Held::Folder,
            _ => Held::Other,
        })
    }

    /// Makes the folder at `parts`, if it is not there.
    pub fn folder(
        &mut self,
        parts: &[&[u8]],
        room: &mut dyn FnMut(u64) -> Result<()>,
    ) -> Result<()> {
        self.0.directory(parts, false, room)?;
        Ok(())
    }

    /// An empty file, in the place of one that is there already when not `new`.
    pub fn file(
        &mut self,
        parents: &[&[u8]],
        name: &[u8],
        new: bool,
        room: &mut dyn FnMut(u64) -> Result<()>,
    ) -> Result<File> {
        let dir = self.0.directory(parents, false, room)?;
        if new {
            self.0.count(room)?;
        }
        let name = OsStr::from_bytes(name);
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW;
        let made = self.0.make(&dir, name, || {
            openat(&dir, name, flags | OFlags::CLOEXEC, Mode::RUSR | Mode::WUSR)
        })?;
        Ok(File::from(made))
    }

    /// Gives what is at `name` its mode and time, once nothing more is written into it.
    pub fn settle(
        &mut self,
        parents: &[&[u8]],
        name: &[u8],
        mode: u32,
        modified: i64,
    ) -> Result<()> {
        let dir = self.0.directory(parents, false, &mut |_| Ok(()))?;
        let name = OsStr::from_bytes(name);
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = File::from(openat(&dir, name, flags, Mode::empty())?);
        file.set_permissions(Permissions::from_mode(mode & 0o1777))?;
        stamp(&dir, name, modified)
    }

    /// Waits until all of it is on the disk.
    pub fn flush(&self) -> Result<()> {
        Ok(syncfs(&self.0.root)?)
    }
}

/// Unpacks a backup into the new directory `target` and waits until it is on the disk. `room`
/// is told how much is about to be written, and says whether to go on. Gives `archive` back,
/// which may not be at its end: nothing here says that the archive is the right one.
pub fn unpack<R: Read>(
    archive: R,
    target: &Path,
    user: ContainerUser,
    limit: u64,
    room: &mut dyn FnMut(u64) -> Result<()>,
) -> Result<R> {
    let mut tree = Tree::create(target, user)?;
    let left = Rc::new(Cell::new(MAX_HEADER_BYTES));
    let mut tar = tar::Archive::new(Budget {
        inner: MultiGzDecoder::new(BufReader::new(archive)),
        left: left.clone(),
    });
    let mut unpacked = limit;
    let mut buffer = vec![0; 64 * 1024];
    let mut entries = tar.entries().map_err(unread)?;
    loop {
        left.set(MAX_HEADER_BYTES);
        let Some(entry) = entries.next() else { break };
        let mut entry = entry.map_err(unread)?;
        left.set(u64::MAX);
        tree.count(room)?;
        let path = entry.path_bytes().into_owned();
        // Also of what is left out below: no entry may lead outside.
        let parts = raw_parts(&path)?;
        // With the separators, and the zero that ends it.
        if parts.iter().map(|part| part.len() + 1).sum::<usize>() > MAX_PATH_BYTES {
            return Err(TOO_LONG);
        }
        let kind = entry.header().entry_type();
        let mode = entry.header().mode().map_err(|_| DAMAGED)? & 0o1777;
        let modified = entry.header().mtime().map_err(|_| DAMAGED)?;
        let modified = i64::try_from(modified).map_err(|_| DAMAGED)?;
        let mut file = None;
        if let Some((name, parents)) = parts.split_last() {
            let name = OsStr::from_bytes(name);
            if kind.is_dir() {
                let dir = tree.directory(&parts, true, room)?;
                dir.set_permissions(Permissions::from_mode(mode))?;
                stamp(&tree.directory(parents, false, room)?, name, modified)?;
            } else if kind.is_symlink() {
                let link = entry.link_name_bytes().ok_or(DAMAGED)?;
                let dir = tree.directory(parents, false, room)?;
                tree.make(&dir, name, || {
                    symlinkat(OsStr::from_bytes(&link), &dir, name)
                })?;
                stamp(&dir, name, modified)?;
            } else if kind.is_file() {
                let dir = tree.directory(parents, false, room)?;
                let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW;
                let made = tree.make(&dir, name, || {
                    openat(&dir, name, flags | OFlags::CLOEXEC, Mode::RUSR | Mode::WUSR)
                })?;
                file = Some((File::from(made), dir, name));
            }
        } else if !kind.is_dir() {
            return Err(FileError::Invalid("An entry of the archive has no name"));
        }
        // The content of what is left out, as hard links and devices are, is read as well.
        let mut missing = entry.size();
        loop {
            let read = match entry.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(unread(error)),
            };
            missing = missing.saturating_sub(read as u64);
            unpacked = unpacked.checked_sub(read as u64).ok_or(TOO_LARGE)?;
            room(if file.is_some() { read as u64 } else { 0 })?;
            if let Some((file, ..)) = &mut file {
                file.write_all(&buffer[..read])?;
            }
        }
        if missing > 0 {
            return Err(DAMAGED);
        }
        if let Some((file, dir, name)) = file {
            file.set_permissions(Permissions::from_mode(mode))?;
            stamp(&dir, name, modified)?;
        }
    }
    // Once for them all, rather than a flush for each file.
    syncfs(&tree.root)?;
    Ok(tar.into_inner().inner.into_inner().into_inner())
}

#[cfg(test)]
mod tests;
