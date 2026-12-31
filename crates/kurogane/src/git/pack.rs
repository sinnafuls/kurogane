//! Reads a pack and lists the files of one commit in it. Everything in a pack comes from a
//! stranger: sizes are counted as they are unpacked, names are checked, and nothing is followed
//! out of the pack. An object's ID is what its content hashes to, so what is asked for by ID is
//! what was written under it, or is not found.
//!
//! No object is held in memory to be unpacked: each is written to disk as it comes, and a delta
//! is applied from disk to disk. What is held is bounded: a commit, one folder's listing, the
//! paths of the commit and an index of the objects, under 100 MiB for one fetch.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
    time::Instant,
};

use flate2::bufread::ZlibDecoder;
use kurogane_core::git::{LeftOut, LeftOutReason};
use sha1::{Digest as _, Sha1};
use sha2::Sha256;
use time::OffsetDateTime;

pub(crate) type Oid = [u8; 20];

/// What a repository may come to, as `docs/api/git.md` says.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// Bytes from the server.
    pub received: u64,
    /// Of all objects unpacked, and also of all files of the commit.
    pub unpacked: u64,
    pub files: usize,
    pub file: u64,
}

impl Limits {
    pub(crate) const USUAL: Self = Self {
        received: 200 << 20,
        unpacked: 1 << 30,
        files: 20_000,
        file: 100 << 20,
    };
}

/// Objects beside the files: folders, the commit, and room for what a server sends along.
const MAX_OBJECTS: u32 = 100_000;
/// Deltas of deltas, and folders in folders. Git packs at most 250 deep unless told otherwise.
const MAX_DELTAS: u32 = 250;
const MAX_FOLDERS: usize = 64;
const MAX_PATH: usize = 4096;
const MAX_NAME: usize = 255;
/// Folders, links and submodules together; files have their own limit.
const MAX_OTHER_ENTRIES: usize = 40_000;
const MAX_SUBJECT: usize = 200;
/// The pieces that objects are read and written in.
const CHUNK: usize = 1 << 16;
/// What is read whole: a commit, and the listing of one folder.
const MAX_COMMIT: u64 = 1 << 20;
const MAX_TREE: u64 = 8 << 20;
/// All paths of a commit together.
const MAX_PATHS: usize = 8 << 20;
const LFS: &[u8] = b"version https://git-lfs.github.com/spec/";

/// Why a pack or a commit is not taken, in words for the person who linked it.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Refused(pub String);

const CORRUPT: &str = "The server sent a broken pack.";
const TOO_MUCH: &str = "The repository is larger unpacked than 1 GiB.";
const TOO_LARGE: &str = "The repository has a file larger than 100 MiB.";
const TOO_MANY: &str = "The repository has too many files.";
const SLOW: &str = "Reading the repository took longer than 2 minutes.";

fn refused(why: impl Into<String>) -> Refused {
    Refused(why.into())
}

fn corrupt() -> Refused {
    refused(CORRUPT)
}

fn disk(error: io::Error) -> Refused {
    tracing::warn!(%error, "could not use the panel's disk for a repository");
    refused("The panel could not use its disk.")
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Kind {
    Commit,
    Tree,
    Blob,
    Tag,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::Tree => "tree",
            Self::Blob => "blob",
            Self::Tag => "tag",
        }
    }
}

/// A stretch of the store.
#[derive(Clone, Copy)]
struct Span {
    at: u64,
    length: u64,
}

/// The unpacked objects, one after another in one file.
struct Store {
    file: File,
    length: u64,
}

impl Store {
    fn append(&mut self, data: &[u8]) -> Result<(), Refused> {
        self.file.seek(SeekFrom::Start(self.length)).map_err(disk)?;
        self.file.write_all(data).map_err(disk)?;
        self.length += data.len() as u64;
        Ok(())
    }

    fn read_at(&mut self, at: u64, into: &mut [u8]) -> Result<(), Refused> {
        self.file.seek(SeekFrom::Start(at)).map_err(disk)?;
        self.file.read_exact(into).map_err(disk)
    }

    /// Reads all of a span that may be at most `most` long.
    fn get(&mut self, span: Span, most: u64, over: &str) -> Result<Vec<u8>, Refused> {
        if span.length > most {
            return Err(refused(over));
        }
        let mut data = vec![0; usize::try_from(span.length).map_err(|_| corrupt())?];
        self.read_at(span.at, &mut data)?;
        Ok(data)
    }
}

/// The piece of a span that was last read.
#[derive(Default)]
struct Window {
    from: u64,
    data: Vec<u8>,
}

impl Window {
    /// What follows in the span at `offset`, which is inside it: never nothing.
    fn at(&mut self, store: &mut Store, span: Span, offset: u64) -> Result<&[u8], Refused> {
        if offset < self.from || offset >= self.from + self.data.len() as u64 {
            self.from = offset;
            let length = (span.length - offset).min(CHUNK as u64);
            self.data.resize(length as usize, 0);
            store.read_at(span.at + offset, &mut self.data)?;
        }
        Ok(&self.data[(offset - self.from) as usize..])
    }
}

/// The instructions of a delta, in order.
struct Delta {
    span: Span,
    offset: u64,
    window: Window,
}

impl Delta {
    fn next(&mut self, store: &mut Store) -> Result<Option<u8>, Refused> {
        if self.offset >= self.span.length {
            return Ok(None);
        }
        let byte = self.window.at(store, self.span, self.offset)?[0];
        self.offset += 1;
        Ok(Some(byte))
    }

    fn byte(&mut self, store: &mut Store) -> Result<u8, Refused> {
        self.next(store)?.ok_or_else(corrupt)
    }

    /// A number at the front of a delta.
    fn size(&mut self, store: &mut Store) -> Result<u64, Refused> {
        let mut size = 0_u64;
        for shift in (0..=56).step_by(7) {
            let next = self.byte(store)?;
            size |= u64::from(next & 0x7f) << shift;
            if next & 0x80 == 0 {
                return Ok(size);
            }
        }
        Err(corrupt())
    }
}

#[derive(Clone, Copy)]
struct Object {
    kind: Kind,
    data: Span,
    /// How many deltas lead to it.
    deltas: u32,
}

/// A delta whose base has not been unpacked yet.
struct Waiting {
    /// Where the pack had it.
    position: u64,
    delta: Span,
}

/// Counts what is taken from a buffered reader.
struct Counted<R> {
    inner: R,
    position: u64,
}

impl<R: BufRead> Read for Counted<R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(into)?;
        self.position += read as u64;
        Ok(read)
    }
}

impl<R: BufRead> BufRead for Counted<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.inner.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.position += amount as u64;
        self.inner.consume(amount);
    }
}

fn byte(from: &mut impl Read) -> Result<u8, Refused> {
    let mut one = [0];
    from.read_exact(&mut one).map_err(|_| corrupt())?;
    Ok(one[0])
}

fn late(deadline: Instant) -> Result<(), Refused> {
    if Instant::now() >= deadline {
        Err(refused(SLOW))
    } else {
        Ok(())
    }
}

/// What an object's ID is the hash of, before its content.
fn object_hash(kind: Kind, length: u64) -> Sha1 {
    let mut hash = Sha1::new();
    hash.update(format!("{} {length}\0", kind.name()).as_bytes());
    hash
}

#[cfg(test)]
fn oid_of(kind: Kind, data: &[u8]) -> Oid {
    let mut hash = object_hash(kind, data.len() as u64);
    hash.update(data);
    hash.finalize().into()
}

/// Unpacks one zlib stream that has to come to `size` bytes, no more and no fewer, into the
/// store.
fn inflate(
    from: &mut impl BufRead,
    store: &mut Store,
    size: u64,
    mut hash: Option<&mut Sha1>,
    deadline: Instant,
) -> Result<Span, Refused> {
    let at = store.length;
    let mut decoder = ZlibDecoder::new(from);
    let mut piece = vec![0; CHUNK];
    loop {
        late(deadline)?;
        let read = decoder.read(&mut piece).map_err(|_| corrupt())?;
        if read == 0 {
            break;
        }
        if store.length - at + read as u64 > size {
            return Err(corrupt());
        }
        if let Some(hash) = hash.as_deref_mut() {
            hash.update(&piece[..read]);
        }
        store.append(&piece[..read])?;
    }
    if store.length - at != size {
        return Err(corrupt());
    }
    Ok(Span { at, length: size })
}

/// Where the base of a delta is.
enum Base {
    Position(u64),
    Id(Oid),
}

struct Unpacking {
    store: Store,
    objects: HashMap<Oid, Object>,
    at_position: HashMap<u64, Oid>,
    by_position: HashMap<u64, Vec<Waiting>>,
    by_id: HashMap<Oid, Vec<Waiting>>,
    left: u64,
    limits: Limits,
}

impl Unpacking {
    fn count(&mut self, bytes: u64) -> Result<(), Refused> {
        self.left = self
            .left
            .checked_sub(bytes)
            .ok_or_else(|| refused(TOO_MUCH))?;
        Ok(())
    }

    fn add(
        &mut self,
        position: u64,
        id: Oid,
        object: Object,
        queue: &mut VecDeque<(Waiting, Object)>,
    ) {
        self.objects.insert(id, object);
        self.at_position.insert(position, id);
        let by_position = self.by_position.remove(&position).into_iter().flatten();
        let by_id = self.by_id.remove(&id).into_iter().flatten();
        queue.extend(by_position.chain(by_id).map(|waiting| (waiting, object)));
    }

    /// Applies the deltas that have their base, and those that waited for what they make.
    fn settle(
        &mut self,
        mut queue: VecDeque<(Waiting, Object)>,
        deadline: Instant,
    ) -> Result<(), Refused> {
        while let Some((waiting, base)) = queue.pop_front() {
            late(deadline)?;
            if base.deltas >= MAX_DELTAS {
                return Err(corrupt());
            }
            let (id, data) = self.apply(base, waiting.delta, deadline)?;
            let object = Object {
                kind: base.kind,
                data,
                deltas: base.deltas + 1,
            };
            self.add(waiting.position, id, object, &mut queue);
        }
        Ok(())
    }

    /// Writes what the delta makes of its base to the end of the store.
    fn apply(
        &mut self,
        base: Object,
        delta: Span,
        deadline: Instant,
    ) -> Result<(Oid, Span), Refused> {
        let mut delta = Delta {
            span: delta,
            offset: 0,
            window: Window::default(),
        };
        if delta.size(&mut self.store)? != base.data.length {
            return Err(corrupt());
        }
        let size = delta.size(&mut self.store)?;
        if size > self.limits.file {
            return Err(refused(TOO_LARGE));
        }
        self.count(size)?;
        let at = self.store.length;
        let mut hash = object_hash(base.kind, size);
        let mut window = Window::default();
        let mut out = Vec::with_capacity(CHUNK);
        let mut made = 0_u64;
        while let Some(op) = delta.next(&mut self.store)? {
            late(deadline)?;
            // Where the piece is in the base, or None when the delta carries it itself.
            let (mut from, mut left) = if op & 0x80 != 0 {
                let mut numbers = [0_u64; 7];
                for (bit, number) in numbers.iter_mut().enumerate() {
                    if op & (1 << bit) != 0 {
                        *number = u64::from(delta.byte(&mut self.store)?);
                    }
                }
                let [a, b, c, d, e, f, g] = numbers;
                let from = a | b << 8 | c << 16 | d << 24;
                let length = match e | f << 8 | g << 16 {
                    0 => 0x10000,
                    length => length,
                };
                if from + length > base.data.length {
                    return Err(corrupt());
                }
                (Some(from), length)
            } else if op != 0 {
                (None, u64::from(op))
            } else {
                return Err(corrupt());
            };
            if left > size - made {
                return Err(corrupt());
            }
            made += left;
            while left > 0 {
                if out.len() == CHUNK {
                    hash.update(&out);
                    self.store.append(&out)?;
                    out.clear();
                }
                match from {
                    Some(offset) => {
                        let piece = window.at(&mut self.store, base.data, offset)?;
                        let take = piece.len().min(left as usize).min(CHUNK - out.len());
                        out.extend_from_slice(&piece[..take]);
                        from = Some(offset + take as u64);
                        left -= take as u64;
                    }
                    None => {
                        out.push(delta.byte(&mut self.store)?);
                        left -= 1;
                    }
                }
            }
        }
        if made != size {
            return Err(corrupt());
        }
        hash.update(&out);
        self.store.append(&out)?;
        Ok((hash.finalize().into(), Span { at, length: size }))
    }

    /// A delta of the pack: applied now if its base is there, and later if not.
    fn delta(
        &mut self,
        position: u64,
        base: Base,
        delta: Span,
        deadline: Instant,
    ) -> Result<(), Refused> {
        let found = match &base {
            Base::Position(at) => self.at_position.get(at),
            Base::Id(id) => Some(id),
        }
        .and_then(|id| self.objects.get(id))
        .copied();
        let waiting = Waiting { position, delta };
        match (found, base) {
            (Some(object), _) => {
                return self.settle(VecDeque::from([(waiting, object)]), deadline);
            }
            (None, Base::Position(at)) => self.by_position.entry(at).or_default().push(waiting),
            (None, Base::Id(id)) => self.by_id.entry(id).or_default().push(waiting),
        }
        Ok(())
    }
}

/// The trailer of a pack is the hash of all that is before it.
fn check_trailer(file: &mut File, length: u64, deadline: Instant) -> Result<(), Refused> {
    let mut left = length.checked_sub(20).ok_or_else(corrupt)?;
    let mut hash = Sha1::new();
    let mut piece = vec![0; 1 << 16];
    file.seek(SeekFrom::Start(0)).map_err(disk)?;
    while left > 0 {
        late(deadline)?;
        let take = left.min(piece.len() as u64) as usize;
        file.read_exact(&mut piece[..take]).map_err(disk)?;
        hash.update(&piece[..take]);
        left -= take as u64;
    }
    let mut stated = [0; 20];
    file.read_exact(&mut stated).map_err(disk)?;
    let computed: Oid = hash.finalize().into();
    if computed == stated {
        Ok(())
    } else {
        Err(corrupt())
    }
}

fn unpack(
    pack: &Path,
    store: &Path,
    limits: Limits,
    deadline: Instant,
) -> Result<Unpacking, Refused> {
    let mut file = File::open(pack).map_err(disk)?;
    let length = file.metadata().map_err(disk)?.len();
    check_trailer(&mut file, length, deadline)?;
    file.seek(SeekFrom::Start(0)).map_err(disk)?;
    let mut from = Counted {
        inner: BufReader::new(file),
        position: 0,
    };
    let mut header = [0; 12];
    from.read_exact(&mut header).map_err(|_| corrupt())?;
    let version = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
    let count = u32::from_be_bytes([header[8], header[9], header[10], header[11]]);
    if &header[..4] != b"PACK" || !matches!(version, 2 | 3) {
        return Err(corrupt());
    }
    if count > MAX_OBJECTS {
        return Err(refused(TOO_MANY));
    }
    let store = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(store)
        .map_err(disk)?;
    let mut unpacking = Unpacking {
        store: Store {
            file: store,
            length: 0,
        },
        objects: HashMap::new(),
        at_position: HashMap::new(),
        by_position: HashMap::new(),
        by_id: HashMap::new(),
        left: limits.unpacked,
        limits,
    };
    for _ in 0..count {
        late(deadline)?;
        let position = from.position;
        let mut next = byte(&mut from)?;
        let kind = (next >> 4) & 7;
        let mut size = u64::from(next & 0x0f);
        let mut shift = 4;
        while next & 0x80 != 0 {
            next = byte(&mut from)?;
            if shift > 53 {
                return Err(corrupt());
            }
            size |= u64::from(next & 0x7f) << shift;
            shift += 7;
        }
        if size > limits.file {
            return Err(refused(TOO_LARGE));
        }
        let base = match kind {
            6 => {
                let mut next = byte(&mut from)?;
                let mut back = u64::from(next & 0x7f);
                while next & 0x80 != 0 {
                    next = byte(&mut from)?;
                    if back > u64::MAX >> 8 {
                        return Err(corrupt());
                    }
                    back = ((back + 1) << 7) | u64::from(next & 0x7f);
                }
                let at = position
                    .checked_sub(back)
                    .filter(|_| back > 0)
                    .ok_or_else(corrupt)?;
                Some(Base::Position(at))
            }
            7 => {
                let mut id = [0; 20];
                from.read_exact(&mut id).map_err(|_| corrupt())?;
                Some(Base::Id(id))
            }
            _ => None,
        };
        unpacking.count(size)?;
        let kind = match (kind, base) {
            (6 | 7, Some(base)) => {
                let store = &mut unpacking.store;
                let delta = inflate(&mut from, store, size, None, deadline)?;
                unpacking.delta(position, base, delta, deadline)?;
                continue;
            }
            (1, _) => Kind::Commit,
            (2, _) => Kind::Tree,
            (3, _) => Kind::Blob,
            (4, _) => Kind::Tag,
            _ => return Err(corrupt()),
        };
        let mut hash = object_hash(kind, size);
        let store = &mut unpacking.store;
        let data = inflate(&mut from, store, size, Some(&mut hash), deadline)?;
        let object = Object {
            kind,
            data,
            deltas: 0,
        };
        let mut queue = VecDeque::new();
        unpacking.add(position, hash.finalize().into(), object, &mut queue);
        unpacking.settle(queue, deadline)?;
    }
    // Nothing but the trailer is left, and no delta is without its base: a cycle never gets one.
    if from.position != length - 20
        || !unpacking.by_position.is_empty()
        || !unpacking.by_id.is_empty()
    {
        return Err(corrupt());
    }
    Ok(unpacking)
}

/// A file of the commit.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Content {
    at: u64,
    pub length: u64,
    pub sha256: [u8; 32],
}

/// What one commit holds below the folder that was asked for.
#[derive(Debug)]
pub(crate) struct Checkout {
    pub commit: String,
    pub subject: String,
    pub author: String,
    pub at: OffsetDateTime,
    /// By their path below the folder.
    pub files: BTreeMap<String, Content>,
    pub left_out: Vec<LeftOut>,
    store: File,
}

impl Checkout {
    /// Writes one of the files to a new file.
    pub(crate) fn copy(&mut self, content: Content, to: &Path) -> Result<(), Refused> {
        self.store.seek(SeekFrom::Start(content.at)).map_err(disk)?;
        let mut into = File::create_new(to).map_err(disk)?;
        let copied = io::copy(&mut (&mut self.store).take(content.length), &mut into);
        if copied.map_err(disk)? != content.length {
            return Err(corrupt());
        }
        Ok(())
    }
}

/// The text of a line, without what could make a page or a log say something else.
fn line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(MAX_SUBJECT)
        .collect()
}

struct Commit {
    tree: Oid,
    subject: String,
    author: String,
    at: OffsetDateTime,
}

fn oid_from_hex(hex: &[u8]) -> Option<Oid> {
    let text = std::str::from_utf8(hex).ok()?;
    if text.len() != 40 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut id = [0; 20];
    for (index, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(id)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_commit(data: &[u8]) -> Option<Commit> {
    let mut tree = None;
    let mut author = String::new();
    let mut at = OffsetDateTime::UNIX_EPOCH;
    let mut lines = data.split(|b| *b == b'\n');
    for next in lines.by_ref() {
        if next.is_empty() {
            break;
        }
        if let Some(id) = next.strip_prefix(b"tree ") {
            tree = oid_from_hex(id);
        } else if let Some(who) = next.strip_prefix(b"author ") {
            let name = who.split(|b| *b == b'<').next().unwrap_or_default();
            author = line(name).trim().to_owned();
        } else if let Some(who) = next.strip_prefix(b"committer ") {
            // `Name <email> seconds zone`.
            let text = String::from_utf8_lossy(who);
            let seconds = text.rsplit(' ').nth(1).and_then(|s| s.parse().ok());
            at = seconds
                .and_then(|s| OffsetDateTime::from_unix_timestamp(s).ok())
                .unwrap_or(at);
        }
    }
    Some(Commit {
        tree: tree?,
        subject: line(lines.next().unwrap_or_default()),
        author,
        at,
    })
}

/// A name that may be a part of a path on a server.
fn name_of(bytes: &[u8]) -> Result<&str, Refused> {
    let name = std::str::from_utf8(bytes)
        .map_err(|_| refused("The repository has a file name that is not UTF-8."))?;
    let shown = || line(bytes);
    if name.is_empty() || name.len() > MAX_NAME || matches!(name, "." | "..") || name.contains('/')
    {
        return Err(refused(format!(
            "The repository has a path that is not allowed: {:?}.",
            shown()
        )));
    }
    if name.eq_ignore_ascii_case(".git") {
        return Err(refused("The repository has a path with a part named .git."));
    }
    if name.chars().any(char::is_control) {
        return Err(refused(
            "The repository has a file name with a control character.",
        ));
    }
    Ok(name)
}

fn object(unpacking: &mut Unpacking, id: &Oid, kind: Kind) -> Result<Object, Refused> {
    unpacking
        .objects
        .get(id)
        .copied()
        .filter(|object| object.kind == kind)
        .ok_or_else(corrupt)
}

struct Entry<'a> {
    mode: &'a [u8],
    name: &'a [u8],
    id: Oid,
}

fn entries(mut tree: &[u8]) -> impl Iterator<Item = Result<Entry<'_>, Refused>> {
    std::iter::from_fn(move || {
        if tree.is_empty() {
            return None;
        }
        let parse = || {
            let space = tree.iter().position(|b| *b == b' ')?;
            let nul = space + tree[space..].iter().position(|b| *b == 0)?;
            let id: Oid = tree.get(nul + 1..nul + 21)?.try_into().ok()?;
            let entry = Entry {
                mode: &tree[..space],
                name: &tree[space + 1..nul],
                id,
            };
            Some((entry, nul + 21))
        };
        Some(match parse() {
            Some((entry, used)) => {
                tree = &tree[used..];
                Ok(entry)
            }
            None => {
                tree = &[];
                Err(corrupt())
            }
        })
    })
}

/// The hash of a file, and whether it is only a pointer to what Git LFS stores.
fn read_blob(
    store: &mut Store,
    data: Span,
    deadline: Instant,
) -> Result<([u8; 32], bool), Refused> {
    let mut hash = Sha256::new();
    let mut window = Window::default();
    let mut pointer = false;
    let mut offset = 0;
    while offset < data.length {
        late(deadline)?;
        let piece = window.at(store, data, offset)?;
        pointer |= offset == 0 && data.length < 1024 && piece.starts_with(LFS);
        hash.update(piece);
        offset += piece.len() as u64;
    }
    Ok((hash.finalize().into(), pointer))
}

/// The files of the commit `want` below `subfolder`, out of the pack at `pack`. The objects
/// are unpacked into `store`, which must not exist. The whole tree is checked, also outside
/// the folder.
pub(crate) fn checkout(
    pack: &Path,
    store: &Path,
    want: Oid,
    subfolder: &str,
    limits: Limits,
    deadline: Instant,
) -> Result<Checkout, Refused> {
    let mut unpacking = unpack(pack, store, limits, deadline)?;
    let commit = object(&mut unpacking, &want, Kind::Commit)?;
    let commit = unpacking.store.get(
        commit.data,
        MAX_COMMIT,
        "The repository's commit is larger than 1 MiB.",
    )?;
    let commit = read_commit(&commit).ok_or_else(corrupt)?;

    let mut files = BTreeMap::new();
    let mut left_out = Vec::new();
    let mut hashed: HashMap<Oid, (Content, bool)> = HashMap::new();
    let (mut count, mut other, mut bytes) = (0_usize, 0_usize, 0_u64);
    let mut paths = 0_usize;
    let mut folder_found = subfolder.is_empty();
    let mut folders = vec![(String::new(), commit.tree, 0_usize)];
    while let Some((prefix, id, depth)) = folders.pop() {
        late(deadline)?;
        let tree = object(&mut unpacking, &id, Kind::Tree)?;
        let tree = unpacking.store.get(tree.data, MAX_TREE, TOO_MANY)?;
        // Some games run where case does not matter, and there one would take the other's place.
        let mut names = HashSet::new();
        for entry in entries(&tree) {
            late(deadline)?;
            let entry = entry?;
            let name = name_of(entry.name)?;
            if !names.insert(name.to_lowercase()) {
                return Err(refused(format!(
                    "The repository has two names that differ only by case, or are the same: \
                     {name:?}."
                )));
            }
            let path = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            if path.len() > MAX_PATH {
                return Err(refused("The repository has a path that is too long."));
            }
            paths += path.len();
            if paths > MAX_PATHS {
                return Err(refused(
                    "The repository's paths are longer than 8 MiB together.",
                ));
            }
            // What is below the folder, by its path in it.
            let below = if subfolder.is_empty() {
                Some(path.as_str())
            } else {
                path.strip_prefix(subfolder)
                    .and_then(|rest| rest.strip_prefix('/'))
            };
            let reason = match entry.mode {
                b"40000" => {
                    folder_found |= path == subfolder;
                    other += 1;
                    if depth >= MAX_FOLDERS || other > MAX_OTHER_ENTRIES {
                        return Err(refused(TOO_MANY));
                    }
                    folders.push((path, entry.id, depth + 1));
                    continue;
                }
                b"100644" | b"100755" | b"100664" => {
                    count += 1;
                    if count > limits.files {
                        return Err(refused(TOO_MANY));
                    }
                    let (content, pointer) = match hashed.get(&entry.id) {
                        Some(known) => *known,
                        None => {
                            let blob = object(&mut unpacking, &entry.id, Kind::Blob)?;
                            let (sha256, pointer) =
                                read_blob(&mut unpacking.store, blob.data, deadline)?;
                            let content = Content {
                                at: blob.data.at,
                                length: blob.data.length,
                                sha256,
                            };
                            hashed.insert(entry.id, (content, pointer));
                            (content, pointer)
                        }
                    };
                    // The same content many times is small in the pack and not on a disk.
                    bytes += content.length;
                    if bytes > limits.unpacked {
                        return Err(refused(TOO_MUCH));
                    }
                    if !pointer {
                        if let Some(below) = below {
                            files.insert(below.to_owned(), content);
                        }
                        continue;
                    }
                    LeftOutReason::Lfs
                }
                b"120000" => LeftOutReason::Link,
                b"160000" => LeftOutReason::Submodule,
                _ => return Err(corrupt()),
            };
            other += 1;
            if other > MAX_OTHER_ENTRIES {
                return Err(refused(TOO_MANY));
            }
            if let Some(below) = below {
                left_out.push(LeftOut {
                    path: below.to_owned(),
                    reason,
                });
            }
        }
    }
    if !folder_found {
        return Err(refused(format!(
            "The repository has no folder {subfolder:?}."
        )));
    }
    left_out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Checkout {
        commit: hex(&want),
        subject: commit.subject,
        author: commit.author,
        at: commit.at,
        files,
        left_out,
        store: unpacking.store.file,
    })
}

#[cfg(test)]
pub(crate) mod tests;
