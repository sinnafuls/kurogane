//! Packing and unpacking. Every archive is hostile: an entry may not leave the destination,
//! links and special files are left out, nothing is believed about sizes, and no header
//! makes the daemon take memory for what it only claims to hold.
//!
//! Zip archives are written by the `zip` crate but read here: the crate reserves memory for
//! as many entries as an archive's trailer claims, which can stop the whole daemon.

use std::{
    cell::Cell,
    collections::BTreeMap,
    error::Error,
    io::{self, BufReader, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    rc::Rc,
};

use flate2::{
    Compression, Crc,
    read::{DeflateDecoder, MultiGzDecoder},
    write::GzEncoder,
};
use kurogane_proto::v1::ArchiveFormat;
use zip::{CompressionMethod, DateTime, ZipWriter, result::ZipError, write::SimpleFileOptions};

use super::{
    FileError, Files, Kind, Meta, Replace, Result, Staged,
    layer::{checked, options, split},
};

const MAX_ENTRIES: usize = 100_000;
const MAX_NAMES: usize = 1000;
/// What `tar` may read to find the next entry: its headers, long name and attributes.
const MAX_HEADER_BYTES: u64 = 1024 * 1024;
const MAX_PATH_BYTES: usize = 4096;
/// What one compress may keep in memory for the names it packs: each path twice, as the
/// list and the zip writer both hold it, and about what they need for an entry besides.
const MAX_HELD_BYTES: usize = 128 * 1024 * 1024;
const HELD_PER_ENTRY: usize = 256;

/// Called as a job works, with how far it is, and says whether it may go on.
pub type Watch<'a> = dyn FnMut(u64, u64) -> Result<()> + 'a;

/// A job that has passed every check that can be made before it begins.
pub enum Task {
    Compress {
        directory: String,
        names: Vec<String>,
        destination: String,
        format: ArchiveFormat,
    },
    Extract {
        path: String,
        destination: String,
        format: ArchiveFormat,
        /// The parts of the folder of the archive that is unpacked; none for everything.
        folder: Vec<String>,
    },
}

fn join(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        name.to_owned()
    } else {
        format!("{directory}/{name}")
    }
}

fn is_within(path: &str, directory: &str) -> bool {
    directory.is_empty()
        || path
            .strip_prefix(directory)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn known(format: ArchiveFormat) -> Result<ArchiveFormat> {
    match format {
        ArchiveFormat::Unspecified => Err(FileError::Invalid("That archive format is not known")),
        format => Ok(format),
    }
}

pub fn prepare_compress(
    files: &Files,
    directory: &str,
    names: &[String],
    destination: &str,
    format: ArchiveFormat,
) -> Result<Task> {
    if files.is_busy() {
        return Err(FileError::Busy);
    }
    let format = known(format)?;
    let (directory, destination) = (checked(directory)?, checked(destination)?);
    if names.is_empty() || names.len() > MAX_NAMES {
        return Err(FileError::Invalid("Name 1 to 1000 files"));
    }
    let mut names = names.to_vec();
    names.sort();
    names.dedup();
    if names
        .iter()
        .any(|n| n.is_empty() || n.contains('/') || checked(n).is_err())
    {
        return Err(FileError::Invalid("That is not a file name"));
    }
    if files.metadata(&directory)?.kind != Kind::Directory {
        return Err(FileError::WrongKind);
    }
    let entries: Vec<(String, Meta)> = names
        .iter()
        .map(|name| {
            let path = join(&directory, name);
            Ok((path.clone(), files.symlink_metadata(&path)?))
        })
        .collect::<Result<_>>()?;

    let (parent, name) = split(&destination)?;
    // Where the archive would really be: links on the way are followed.
    let parent = files.real_path(parent)?;
    let mut places = vec![join(&parent, name)];
    places.extend(
        parent
            .match_indices('/')
            .map(|(end, _)| parent[..end].to_owned()),
    );
    places.push(parent);
    let itself = FileError::Invalid("The archive cannot be packed into itself");
    if entries
        .iter()
        .any(|(path, _)| is_within(&destination, path))
    {
        return Err(itself);
    }
    for place in places.iter().filter(|place| !place.is_empty()) {
        match files.symlink_metadata(place) {
            Ok(there) if entries.iter().any(|(_, m)| m.same_file(&there)) => return Err(itself),
            Ok(_) | Err(FileError::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    match files.symlink_metadata(&destination) {
        Ok(_) => return Err(FileError::Exists),
        Err(FileError::NotFound) => {}
        Err(error) => return Err(error),
    }
    files.check_room(1)?;
    Ok(Task::Compress {
        directory,
        names,
        destination,
        format,
    })
}

const NO_FOLDER: FileError = FileError::Invalid("The archive has no folder of that name");

/// What an entry is called below `folder`; none when it is not in it. A file that has the
/// folder's own name is not in it.
fn below<'a>(entry: &'a [String], folder: &[String], directory: bool) -> Option<&'a [String]> {
    let rest = entry.strip_prefix(folder)?;
    (directory || folder.is_empty() || !rest.is_empty()).then_some(rest)
}

/// Makes the destination if it is not there.
pub fn prepare_extract(
    files: &Files,
    path: &str,
    destination: &str,
    format: ArchiveFormat,
    folder: &str,
) -> Result<Task> {
    if files.is_busy() {
        return Err(FileError::Busy);
    }
    let format = known(format)?;
    let (path, destination) = (checked(path)?, checked(destination)?);
    let folder: Vec<String> = checked(folder)?
        .split('/')
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect();
    let archive = files.open_read(&path)?;
    // A zip file lists what it has, so this is known before anything is made. A tar does
    // not, and its job says so.
    if format == ArchiveFormat::Zip && !folder.is_empty() && !zip_has(archive, &folder)? {
        return Err(NO_FOLDER);
    }
    files.check_room(1)?;
    files.create_dir_all(&destination)?;
    Ok(Task::Extract {
        path,
        destination,
        format,
        folder,
    })
}

pub fn run(files: &Files, task: &Task, watch: &mut Watch<'_>) -> Result<()> {
    match task {
        Task::Compress {
            directory,
            names,
            destination,
            format,
        } => compress(files, directory, names, destination, *format, watch),
        Task::Extract {
            path,
            destination,
            format,
            folder,
        } => {
            let destination = files.real_path(destination)?;
            let archive = files.open_read(path)?;
            match format {
                ArchiveFormat::Zip => unzip(files, archive, &destination, folder, watch),
                _ => untar(files, archive, *format, &destination, folder, watch),
            }?;
            // Once for them all, rather than a flush for each file.
            files.flush_file_system()
        }
    }
}

/// The error of an archive library, which may have wrapped one of ours several times.
pub(super) fn failure(error: io::Error) -> FileError {
    let mut cause: Option<&(dyn Error + 'static)> = Some(&error);
    while let Some(at) = cause {
        if let Some(ours) = at.downcast_ref::<FileError>() {
            return match ours {
                FileError::Busy => FileError::Busy,
                FileError::DiskFull => FileError::DiskFull,
                FileError::Invalid(text) => FileError::Invalid(text),
                FileError::Told(text) => FileError::Told(text.clone()),
                _ => break,
            };
        }
        cause = match at.downcast_ref::<io::Error>() {
            Some(io) => match io.get_ref() {
                Some(inner) => Some(inner),
                None => break,
            },
            None => at.source(),
        };
    }
    error.into()
}

fn zip_failure(error: ZipError) -> FileError {
    match error {
        ZipError::Io(error) => failure(error),
        _ => FileError::Invalid("The zip file could not be written"),
    }
}

// Packing.

struct Source {
    /// Relative to the server's directory.
    path: PathBuf,
    meta: Meta,
}

/// Everything below the named entries but links and special files.
fn collect(
    files: &Files,
    directory: &str,
    names: &[String],
    watch: &mut Watch<'_>,
) -> Result<Vec<Source>> {
    let root = files.root()?;
    let mut found = Vec::new();
    let mut waiting: Vec<PathBuf> = names
        .iter()
        .map(|name| PathBuf::from(join(directory, name)))
        .collect();
    let cost = |path: &Path| 2 * path.as_os_str().len() + HELD_PER_ENTRY;
    let mut held: usize = waiting.iter().map(|path| cost(path)).sum();
    while let Some(path) = waiting.pop() {
        watch(0, 1)?;
        if path.as_os_str().len() > MAX_PATH_BYTES {
            return Err(FileError::Invalid("A path is too long to be packed"));
        }
        let meta = match root.symlink_metadata(&path) {
            Ok(meta) => Meta::from(&meta),
            // Removed meanwhile.
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        match meta.kind {
            Kind::File => {}
            Kind::Directory => {
                for entry in root.read_dir(&path)? {
                    let mut child = path.join(entry?.file_name());
                    // `join` leaves room for about as much again.
                    child.shrink_to_fit();
                    held += cost(&child);
                    if held > MAX_HELD_BYTES {
                        return Err(FileError::Invalid(
                            "There are too many files to pack at once; pack fewer folders",
                        ));
                    }
                    waiting.push(child);
                }
            }
            Kind::Symlink | Kind::Other => continue,
        }
        found.push(Source { path, meta });
    }
    Ok(found)
}

/// Reads one file for packing: as long as it was when it was looked at, whatever happens to
/// it meanwhile.
pub(super) struct Packing<'a, 'w> {
    pub file: std::fs::File,
    pub left: u64,
    pub done: &'a mut u64,
    pub total: u64,
    pub watch: &'a mut Watch<'w>,
    /// Zeros stand where the file ended early.
    pub padded: bool,
}

impl Read for Packing<'_, '_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        (self.watch)(*self.done, self.total).map_err(io::Error::other)?;
        let most = usize::try_from(self.left).map_or(buffer.len(), |left| left.min(buffer.len()));
        let mut read = self.file.read(&mut buffer[..most])?;
        if read == 0 && most > 0 {
            // It was cut short: the archive already says how long it is.
            buffer[..most].fill(0);
            read = most;
            self.padded = true;
        }
        self.left -= read as u64;
        *self.done += read as u64;
        Ok(read)
    }
}

/// None for what is gone or no longer a file.
fn open_source(files: &Files, source: &Source) -> Result<Option<std::fs::File>> {
    let mut options = options();
    let file = match files.root()?.open_with(&source.path, options.read(true)) {
        Ok(file) => file.into_std(),
        Err(error) => match FileError::from(error) {
            FileError::NotFound | FileError::WrongKind => return Ok(None),
            error => return Err(error),
        },
    };
    Ok(file.metadata()?.is_file().then_some(file))
}

fn zip_time(seconds: i64) -> DateTime {
    time::OffsetDateTime::from_unix_timestamp(seconds)
        .ok()
        .and_then(|at| {
            DateTime::from_date_and_time(
                u16::try_from(at.year()).ok()?,
                at.month().into(),
                at.day(),
                at.hour(),
                at.minute(),
                at.second(),
            )
            .ok()
        })
        .unwrap_or_default()
}

/// The name in the archive: the path below the directory that is packed.
fn name<'a>(source: &'a Source, directory: &str) -> &'a Path {
    source.path.strip_prefix(directory).unwrap_or(&source.path)
}

fn pack_zip(
    files: &Files,
    directory: &str,
    sources: &[Source],
    total: u64,
    out: BufWriter<Staged>,
    watch: &mut Watch<'_>,
) -> Result<BufWriter<Staged>> {
    let mut zip = ZipWriter::new(out);
    let mut done = 0;
    for source in sources {
        watch(done, total)?;
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(source.meta.mode & 0o777)
            .last_modified_time(zip_time(source.meta.modified))
            // Sizes past 4 GiB need room made for them before the file is written.
            .large_file(source.meta.size >= 0xf000_0000);
        let name = name(source, directory).to_string_lossy();
        if source.meta.kind == Kind::Directory {
            zip.add_directory(name, options).map_err(zip_failure)?;
            continue;
        }
        let Some(file) = open_source(files, source)? else {
            continue;
        };
        zip.start_file(name, options).map_err(zip_failure)?;
        let mut read = Packing {
            file,
            left: source.meta.size,
            done: &mut done,
            total,
            watch: &mut *watch,
            padded: false,
        };
        io::copy(&mut read, &mut zip).map_err(failure)?;
    }
    zip.finish().map_err(zip_failure)
}

fn pack_tar<W: Write>(
    files: &Files,
    directory: &str,
    sources: &[Source],
    total: u64,
    out: W,
    watch: &mut Watch<'_>,
) -> Result<W> {
    let mut tar = tar::Builder::new(out);
    let mut done = 0;
    for source in sources {
        watch(done, total)?;
        let mut header = tar::Header::new_gnu();
        header.set_mode(source.meta.mode & 0o777);
        header.set_mtime(u64::try_from(source.meta.modified).unwrap_or(0));
        header.set_uid(source.meta.uid.into());
        header.set_gid(source.meta.gid.into());
        if source.meta.kind == Kind::Directory {
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            tar.append_data(&mut header, name(source, directory), io::empty())
                .map_err(failure)?;
            continue;
        }
        let Some(file) = open_source(files, source)? else {
            continue;
        };
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(source.meta.size);
        let read = Packing {
            file,
            left: source.meta.size,
            done: &mut done,
            total,
            watch: &mut *watch,
            padded: false,
        };
        tar.append_data(&mut header, name(source, directory), read)
            .map_err(failure)?;
    }
    tar.into_inner().map_err(failure)
}

fn compress(
    files: &Files,
    directory: &str,
    names: &[String],
    destination: &str,
    format: ArchiveFormat,
    watch: &mut Watch<'_>,
) -> Result<()> {
    let sources = collect(files, directory, names, watch)?;
    let total = sources
        .iter()
        .filter(|s| s.meta.kind == Kind::File)
        .map(|s| s.meta.size)
        .fold(0, u64::saturating_add);
    // A sparse file can claim any size, and packing it would hardly end.
    if total > files.limit() {
        return Err(FileError::Invalid(
            "The files add up to more than the server's disk limit",
        ));
    }
    // Outside the server's directory until it is whole, and gone if anything fails.
    let out = BufWriter::new(files.stage()?);
    let out = match format {
        ArchiveFormat::Zip => pack_zip(files, directory, &sources, total, out, watch)?,
        ArchiveFormat::TarGz => {
            let gzip = GzEncoder::new(out, Compression::default());
            let gzip = pack_tar(files, directory, &sources, total, gzip, watch)?;
            gzip.finish().map_err(failure)?
        }
        _ => pack_tar(files, directory, &sources, total, out, watch)?,
    };
    let staged = out.into_inner().map_err(|e| failure(e.into_error()))?;
    watch(total, total)?;
    staged.commit(destination, Replace::Never)?;
    Ok(())
}

// Unpacking.

/// The parts of an entry's name, which may not lead anywhere but down.
pub(super) fn raw_parts(name: &[u8]) -> Result<Vec<&[u8]>> {
    let outside = FileError::Invalid("An entry of the archive leads outside the destination");
    if name.starts_with(b"/") {
        return Err(outside);
    }
    let mut parts = Vec::new();
    for part in name.split(|byte| *byte == b'/') {
        match part {
            b"" | b"." => {}
            b".." => return Err(outside),
            part => parts.push(part),
        }
    }
    Ok(parts)
}

/// The same, where names that are not Unicode get replacement characters, so that they can
/// be managed afterwards.
fn parts(name: &[u8]) -> Result<Vec<String>> {
    let text = |part: &[u8]| String::from_utf8_lossy(part).into_owned();
    Ok(raw_parts(name)?.into_iter().map(text).collect())
}

/// Where entries go.
struct Destination<'a> {
    files: &'a Files,
    /// With no link in it.
    base: String,
    /// What may still be unpacked or skipped, counted whether or not it replaces something:
    /// without this, one entry given over and over would be written without end.
    left: Cell<u64>,
}

impl<'a> Destination<'a> {
    fn new(files: &'a Files, base: &str) -> Self {
        Self {
            files,
            base: base.to_owned(),
            left: Cell::new(files.limit()),
        }
    }

    fn charge(&self, bytes: u64) -> Result<()> {
        let left = self
            .left
            .get()
            .checked_sub(bytes)
            .ok_or(FileError::Invalid(
                "The archive unpacks to more than the server's disk limit",
            ))?;
        self.left.set(left);
        Ok(())
    }

    /// Makes the directories for `parts`, and says where they really are. A link that is
    /// already there is followed only while it stays inside the destination.
    fn directory(&self, parts: &[String]) -> Result<String> {
        let mut at = self.base.clone();
        for part in parts {
            let next = join(&at, part);
            at = match self.files.symlink_metadata(&next) {
                Ok(meta) if meta.kind == Kind::Directory => next,
                Ok(meta) if meta.kind == Kind::Symlink => {
                    let real = self.files.real_path(&next)?;
                    if !is_within(&real, &self.base) {
                        return Err(FileError::Invalid(
                            "A link in the way leads outside the destination",
                        ));
                    }
                    if self.files.metadata(&real)?.kind != Kind::Directory {
                        return Err(FileError::WrongKind);
                    }
                    real
                }
                Ok(_) => return Err(FileError::WrongKind),
                Err(FileError::NotFound) => {
                    self.files.create_dir(&next)?;
                    next
                }
                Err(error) => return Err(error),
            };
        }
        Ok(at)
    }

    /// Writes one file, which takes the place of one of the same name only once it is whole.
    fn file(
        &self,
        parts: &[String],
        mode: u32,
        content: &mut dyn Read,
        progress: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        let Some((name, parents)) = parts.split_last() else {
            return Err(FileError::Invalid("An entry of the archive has no name"));
        };
        let path = join(&self.directory(parents)?, name);
        let mut staged = self.files.stage()?;
        let mut buffer = vec![0; 64 * 1024];
        loop {
            progress()?;
            let read = match content.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return Err(FileError::Invalid("The archive is damaged")),
            };
            self.charge(read as u64)?;
            staged.write_all(&buffer[..read])?;
        }
        // Not the bits that would let a file run as its owner.
        let mode = match mode & 0o777 {
            0 => 0o644,
            mode => mode,
        };
        staged.commit(&path, Replace::Entry { mode })?;
        Ok(())
    }
}

fn too_many() -> FileError {
    FileError::Invalid("The archive has more than 100,000 entries")
}

/// Lets only so much be read, and counts how far into the archive file it is.
pub(super) struct Budget<R> {
    pub inner: R,
    pub left: Rc<Cell<u64>>,
}

impl<R: Read> Read for Budget<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let left = self.left.get();
        if left == 0 && !buffer.is_empty() {
            return Err(io::Error::other("a header of the archive is too large"));
        }
        let most = usize::try_from(left).map_or(buffer.len(), |left| left.min(buffer.len()));
        let read = self.inner.read(&mut buffer[..most])?;
        self.left.set(left - read as u64);
        Ok(read)
    }
}

struct Counted {
    file: std::fs::File,
    read: Rc<Cell<u64>>,
}

impl Read for Counted {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(buffer)?;
        self.read.set(self.read.get() + read as u64);
        Ok(read)
    }
}

fn untar(
    files: &Files,
    archive: std::fs::File,
    format: ArchiveFormat,
    destination: &str,
    folder: &[String],
    watch: &mut Watch<'_>,
) -> Result<()> {
    let damaged = || FileError::Invalid("The archive is damaged");
    let total = archive.metadata()?.len();
    let done = Rc::new(Cell::new(0));
    let counted = BufReader::new(Counted {
        file: archive,
        read: done.clone(),
    });
    let reader: Box<dyn Read> = if format == ArchiveFormat::TarGz {
        Box::new(MultiGzDecoder::new(counted))
    } else {
        Box::new(counted)
    };
    let left = Rc::new(Cell::new(MAX_HEADER_BYTES));
    let mut tar = tar::Archive::new(Budget {
        inner: reader,
        left: left.clone(),
    });
    let destination = Destination::new(files, destination);
    let mut entries = tar.entries().map_err(|_| damaged())?;
    let mut count = 0;
    let mut found = folder.is_empty();
    loop {
        watch(done.get(), total)?;
        left.set(MAX_HEADER_BYTES);
        let Some(entry) = entries.next() else { break };
        let mut entry = entry.map_err(|_| damaged())?;
        // Long names and attributes: what was read beyond a header and its padding.
        destination.charge((MAX_HEADER_BYTES - left.get()).saturating_sub(1024))?;
        left.set(u64::MAX);
        count += 1;
        if count > MAX_ENTRIES {
            return Err(too_many());
        }
        let kind = entry.header().entry_type();
        let name = entry.path_bytes().into_owned();
        let is_file = kind.is_file() || kind.is_contiguous() || kind.is_gnu_sparse();
        if kind.is_dir() || (is_file && name.ends_with(b"/")) {
            if let Some(inside) = below(&parts(&name)?, folder, true) {
                found = true;
                destination.directory(inside)?;
            }
        } else if is_file && let Some(inside) = below(&parts(&name)?, folder, false) {
            found = true;
            let mode = entry.header().mode().map_err(|_| damaged())?;
            let size = entry.size();
            let mut seen = Exact {
                inner: &mut entry,
                left: size,
            };
            destination.file(inside, mode, &mut seen, &mut || watch(done.get(), total))?;
        }
        // What was not read is read here, where it is not taken for a header.
        let mut rest = [0; 64 * 1024];
        loop {
            let read = entry.read(&mut rest).map_err(|_| damaged())?;
            if read == 0 {
                break;
            }
            destination.charge(read as u64)?;
            watch(done.get(), total)?;
        }
    }
    if found { Ok(()) } else { Err(NO_FOLDER) }
}

/// An entry that ends before the size it gave is an archive that was cut short.
struct Exact<R> {
    inner: R,
    left: u64,
}

impl<R: Read> Read for Exact<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        if read == 0 && self.left > 0 && !buffer.is_empty() {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        self.left = self.left.saturating_sub(read as u64);
        Ok(read)
    }
}

fn number(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .rev()
        .fold(0, |all, byte| all << 8 | u64::from(*byte))
}

fn read_at(file: &mut (impl Read + Seek), at: u64, length: usize) -> Result<Vec<u8>> {
    let mut bytes = vec![0; length];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut bytes)
        .map_err(|error| match error.kind() {
            ErrorKind::UnexpectedEof => FileError::Invalid("The archive is damaged"),
            _ => error.into(),
        })?;
    Ok(bytes)
}

/// Where the list of entries is.
struct Central {
    start: u64,
    entries: u64,
    /// What precedes the archive in its file, which its offsets do not count.
    prefix: u64,
}

fn central(file: &mut std::fs::File, length: u64) -> Result<Central> {
    let damaged = || FileError::Invalid("That is not a zip file, or it is damaged");
    let tail_start = length.saturating_sub(22 + 0xffff);
    let tail = read_at(
        file,
        tail_start,
        usize::try_from(length - tail_start).map_err(|_| damaged())?,
    )?;
    let at = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&at| {
            tail[at..].starts_with(b"PK\x05\x06")
                && at + 22 + number(&tail[at + 20..at + 22]) as usize <= tail.len()
        })
        .ok_or_else(damaged)?;
    let end = &tail[at..at + 22];
    let mut entries = number(&end[10..12]);
    let mut size = number(&end[12..16]);
    let mut offset = number(&end[16..20]);
    let mut list_end = tail_start + at as u64;
    if entries == 0xffff || size == 0xffff_ffff || offset == 0xffff_ffff {
        let locator_at = list_end.checked_sub(20).ok_or_else(damaged)?;
        let locator = read_at(file, locator_at, 20)?;
        if locator.starts_with(b"PK\x06\x07") {
            let mut record_at = number(&locator[8..16]);
            let mut record = if record_at < locator_at {
                read_at(file, record_at, 4)?
            } else {
                Vec::new()
            };
            // Something precedes the archive: the record is right before its locator.
            if record != b"PK\x06\x06" {
                record_at = locator_at.checked_sub(56).ok_or_else(damaged)?;
            }
            record = read_at(file, record_at, 56)?;
            if !record.starts_with(b"PK\x06\x06") {
                return Err(damaged());
            }
            entries = number(&record[32..40]);
            size = number(&record[40..48]);
            offset = number(&record[48..56]);
            list_end = record_at;
        }
    }
    let start = list_end.checked_sub(size).ok_or_else(damaged)?;
    let prefix = start.checked_sub(offset).ok_or_else(damaged)?;
    Ok(Central {
        start,
        entries,
        prefix,
    })
}

struct Entry {
    name: Vec<u8>,
    mode: u32,
    flags: u64,
    method: u64,
    crc: u32,
    packed: u64,
    size: u64,
    offset: u64,
}

/// Reads the entry of the list at `at`, and says where the next one is.
fn entry(file: &mut std::fs::File, at: u64) -> Result<(Entry, u64)> {
    let damaged = || FileError::Invalid("The archive is damaged");
    let head = read_at(file, at, 46)?;
    if !head.starts_with(b"PK\x01\x02") {
        return Err(damaged());
    }
    let field = |from: usize, to: usize| number(&head[from..to]);
    let (name_length, extra_length, comment_length) = (
        field(28, 30) as usize,
        field(30, 32) as usize,
        field(32, 34),
    );
    let mut name = read_at(file, at + 46, name_length + extra_length)?;
    let extra = name.split_off(name_length);
    let unix = head[5] == 3;
    let mut entry = Entry {
        name,
        mode: if unix {
            (field(38, 42) >> 16) as u32
        } else {
            0
        },
        flags: field(8, 10),
        method: field(10, 12),
        crc: field(16, 20) as u32,
        packed: field(20, 24),
        size: field(24, 28),
        offset: field(42, 46),
    };
    let mut rest = extra.as_slice();
    while let Some((tag, after)) = rest.split_at_checked(4) {
        let Some((mut data, next)) = after.split_at_checked(number(&tag[2..]) as usize) else {
            break;
        };
        rest = next;
        if number(&tag[..2]) != 1 {
            continue;
        }
        // Zip64: the values too large for their fields, in this order.
        for value in [&mut entry.size, &mut entry.packed, &mut entry.offset] {
            if *value == 0xffff_ffff {
                let (bytes, left) = data.split_at_checked(8).ok_or_else(damaged)?;
                *value = number(bytes);
                data = left;
            }
        }
    }
    let next = at + 46 + (name_length + extra_length) as u64 + comment_length;
    Ok((entry, next))
}

/// Whether the list of a zip file has anything in `folder`.
fn zip_has(mut archive: std::fs::File, folder: &[String]) -> Result<bool> {
    let length = archive.metadata()?.len();
    let central = central(&mut archive, length)?;
    if central.entries > MAX_ENTRIES as u64 {
        return Err(too_many());
    }
    let mut next = central.start;
    for _ in 0..central.entries {
        let (entry, after) = entry(&mut archive, next)?;
        next = after;
        let directory = entry.name.ends_with(b"/") || entry.mode & 0o170_000 == 0o040_000;
        // One that leads outside fails the job, not this.
        if parts(&entry.name).is_ok_and(|name| below(&name, folder, directory).is_some()) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn unzip(
    files: &Files,
    mut archive: std::fs::File,
    destination: &str,
    folder: &[String],
    watch: &mut Watch<'_>,
) -> Result<()> {
    let damaged = || FileError::Invalid("The archive is damaged");
    let length = archive.metadata()?.len();
    let central = central(&mut archive, length)?;
    if central.entries > MAX_ENTRIES as u64 {
        return Err(too_many());
    }
    let destination = Destination::new(files, destination);
    let mut next = central.start;
    let mut done = 0;
    // Where each entry that was read begins and ends in the file.
    let mut taken = BTreeMap::new();
    for _ in 0..central.entries {
        watch(done, length)?;
        let (entry, after) = entry(&mut archive, next)?;
        next = after;
        let kind = entry.mode & 0o170_000;
        if entry.name.ends_with(b"/") || kind == 0o040_000 {
            if let Some(inside) = below(&parts(&entry.name)?, folder, true) {
                destination.directory(inside)?;
            }
            continue;
        }
        // Links, pipes and devices.
        if kind != 0 && kind != 0o100_000 {
            continue;
        }
        let name = parts(&entry.name)?;
        let Some(inside) = below(&name, folder, false) else {
            // Counted as it says it is, though it is not unpacked.
            destination.charge(entry.size)?;
            continue;
        };
        if entry.flags & 1 != 0 {
            return Err(FileError::Invalid("Encrypted archives cannot be read"));
        }
        let at = central
            .prefix
            .checked_add(entry.offset)
            .ok_or_else(damaged)?;
        let local = read_at(&mut archive, at, 30)?;
        if !local.starts_with(b"PK\x03\x04") {
            return Err(damaged());
        }
        let data = at + 30 + number(&local[26..28]) + number(&local[28..30]);
        let end = data.checked_add(entry.packed).ok_or_else(damaged)?;
        let before = taken.range(..end).next_back();
        if before.is_some_and(|(_, &other_end)| other_end > at) {
            return Err(FileError::Invalid(
                "Entries of the archive share their content",
            ));
        }
        taken.insert(at, end);
        archive.seek(SeekFrom::Start(data))?;
        let packed = BufReader::new((&mut archive).take(entry.packed));
        let content: Box<dyn Read> = match entry.method {
            0 => Box::new(packed),
            8 => Box::new(DeflateDecoder::new(packed)),
            _ => {
                return Err(FileError::Invalid(
                    "The archive uses a compression that cannot be read",
                ));
            }
        };
        let mut content = Checked {
            inner: content,
            crc: Crc::new(),
            size: 0,
            wanted: (entry.crc, entry.size),
        };
        destination.file(inside, entry.mode, &mut content, &mut || {
            watch(done, length)
        })?;
        done = done.saturating_add(entry.packed).min(length);
    }
    Ok(())
}

/// Fails at the end of an entry that is not what the list said.
struct Checked<R> {
    inner: R,
    crc: Crc,
    size: u64,
    wanted: (u32, u64),
}

impl<R: Read> Read for Checked<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.crc.update(&buffer[..read]);
        self.size += read as u64;
        if self.size > self.wanted.1
            || (read == 0 && !buffer.is_empty() && (self.crc.sum(), self.size) != self.wanted)
        {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(read)
    }
}

#[cfg(test)]
mod tests;
