//! Looking into many files at once: reading small ones, hashing those in a directory, and
//! adding up what is below some paths. Everything goes through the server's directory handle,
//! and nothing here changes anything.

use std::{
    ffi::OsStr,
    fs::File,
    io::{self, ErrorKind, Read, Seek as _, SeekFrom},
};

use cap_std::fs::Dir;
use kurogane_proto::v1::{FileContent, FileHash, HashFiles, PathSize, ReadFiles};
use sha1::Sha1;
use sha2::{Digest as _, Sha256, Sha512};

use super::{FileError, Files, Meta, Result, checked, options, split, subdirectory};
use crate::tree::{self, MAX_ENTRIES};

const MAX_READ_PATHS: usize = 256;
const MAX_FILE_BYTES: u64 = 1 << 20;
/// Of all files of one answer together.
const MAX_READ_BYTES: u64 = 3 << 20;
const MAX_HASHED: usize = 2000;
const MAX_HASHED_BYTES: u64 = 1 << 30;
const MAX_MEASURED: usize = 64;
/// How often a measurement starts again because the tree changed under it.
const ATTEMPTS: u32 = 3;
const BUFFER: usize = 64 * 1024;

/// Says why to give up what takes long, if there is a reason.
pub type GoOn<'a> = dyn Fn() -> Result<()> + 'a;

/// Missing, and what is no file, is not an error where many are asked for.
fn there<T>(found: Result<T>) -> Result<Option<T>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(FileError::NotFound | FileError::WrongKind) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The beginning or the end of each file that is there. Says whether some were left out
/// because the answer was full.
pub fn read_files(files: &Files, wanted: &ReadFiles) -> Result<(Vec<FileContent>, bool)> {
    if wanted.paths.len() > MAX_READ_PATHS {
        return Err(FileError::Invalid("Name at most 256 paths"));
    }
    let largest = u64::from(wanted.max_bytes).min(MAX_FILE_BYTES);
    let mut left = MAX_READ_BYTES;
    let mut found = Vec::new();
    for path in &wanted.paths {
        let Some(mut file) = there(files.open_read(path))? else {
            continue;
        };
        let meta = Meta::from(&file.metadata()?);
        let length = meta.size.min(largest);
        if length > left {
            return Ok((found, true));
        }
        if wanted.tail {
            file.seek(SeekFrom::Start(meta.size - length))?;
        }
        let mut data = Vec::new();
        file.take(length).read_to_end(&mut data)?;
        left -= data.len() as u64;
        found.push(FileContent {
            path: path.clone(),
            data,
            size_bytes: meta.size,
            modified_at_ms: meta.modified_ms(),
            version: meta.version(),
        });
    }
    Ok((found, false))
}

/// The hashes of the regular files directly in a directory, but for those already known.
/// Links are not among them. Says whether some were left out for being too many or too large.
pub fn hash_files(
    files: &Files,
    wanted: &HashFiles,
    go_on: &GoOn<'_>,
) -> Result<(Vec<FileHash>, bool)> {
    let path = checked(&wanted.directory)?;
    let root = match files.root() {
        // Nothing was ever installed or written.
        Err(FileError::NotFound) if path.is_empty() => return Ok((Vec::new(), false)),
        root => root?,
    };
    let directory = subdirectory(&root, &path)?;
    let known: std::collections::HashMap<&str, (u64, i64)> = wanted
        .known
        .iter()
        .map(|k| (k.name.as_str(), (k.size_bytes, k.modified_at_ms)))
        .collect();
    let (mut hashes, mut truncated) = (Vec::new(), false);
    let mut buffer = vec![0; BUFFER];
    for entry in directory.entries()? {
        go_on()?;
        let entry = entry?;
        let name = entry.file_name();
        let listed = match entry.metadata() {
            Ok(data) => Meta::from(&data),
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        // A name that is not Unicode cannot be named in another request.
        let Some(text) = name.to_str().filter(|_| listed.kind == super::Kind::File) else {
            continue;
        };
        if known.get(text) == Some(&(listed.size, listed.modified_ms())) {
            continue;
        }
        if hashes.len() == MAX_HASHED || listed.size > MAX_HASHED_BYTES {
            truncated = true;
            continue;
        }
        if let Some(hash) = hash(&directory, &name, &listed, &mut buffer, go_on)? {
            hashes.push(FileHash {
                name: text.to_owned(),
                ..hash
            });
        }
    }
    hashes.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((hashes, truncated))
}

/// None when it is no longer the file that was listed, or it changed while it was read.
fn hash(
    directory: &Dir,
    name: &OsStr,
    listed: &Meta,
    buffer: &mut [u8],
    go_on: &GoOn<'_>,
) -> Result<Option<FileHash>> {
    let opened = directory.open_with(name, options().read(true));
    let Some(file) = there(opened.map_err(FileError::from))? else {
        return Ok(None);
    };
    let mut file = file.into_std();
    let before = Meta::from(&file.metadata()?);
    if before.kind != super::Kind::File || !before.same_file(listed) {
        return Ok(None);
    }
    let (mut sha1, mut sha256, mut sha512) = (Sha1::new(), Sha256::new(), Sha512::new());
    // CurseForge leaves whitespace out, and its hash begins with what is left: so two passes.
    let mut length = 0_u64;
    let read = stream(&mut file, before.size, buffer, go_on, |piece| {
        sha1.update(piece);
        sha256.update(piece);
        sha512.update(piece);
        length += piece.iter().filter(|b| !is_space(**b)).count() as u64;
    })?;
    file.seek(SeekFrom::Start(0))?;
    // The length it takes is of 32 bits, and no file here is longer.
    let mut fingerprint = Fingerprint::new(u32::try_from(length).unwrap_or(u32::MAX));
    stream(&mut file, before.size, buffer, go_on, |piece| {
        fingerprint.update(piece);
    })?;
    let after = Meta::from(&file.metadata()?);
    if read != before.size || after.version() != before.version() {
        return Ok(None);
    }
    Ok(Some(FileHash {
        name: String::new(),
        size_bytes: before.size,
        modified_at_ms: before.modified_ms(),
        sha1: sha1.finalize().to_vec(),
        sha256: sha256.finalize().to_vec(),
        sha512: sha512.finalize().to_vec(),
        fingerprint: fingerprint.finish(),
    }))
}

/// Gives `size` bytes of the file, or what it has of them, piece by piece.
fn stream(
    file: &mut File,
    size: u64,
    buffer: &mut [u8],
    go_on: &GoOn<'_>,
    mut take: impl FnMut(&[u8]),
) -> Result<u64> {
    let mut read = file.take(size);
    let mut total = 0;
    loop {
        go_on()?;
        match read.read(buffer) {
            Ok(0) => return Ok(total),
            Ok(n) => {
                total += n as u64;
                take(&buffer[..n]);
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
}

fn is_space(byte: u8) -> bool {
    matches!(byte, 9 | 10 | 13 | 32)
}

/// 32-bit MurmurHash2 with seed 1 over the bytes that are not whitespace, whose number has to
/// be known from the start.
struct Fingerprint {
    hash: u32,
    block: [u8; 4],
    held: usize,
}

const M: u32 = 0x5bd1_e995;

impl Fingerprint {
    fn new(length: u32) -> Self {
        Self {
            hash: 1 ^ length,
            block: [0; 4],
            held: 0,
        }
    }

    fn update(&mut self, bytes: &[u8]) {
        for &byte in bytes.iter().filter(|b| !is_space(**b)) {
            self.block[self.held] = byte;
            self.held += 1;
            if self.held == 4 {
                let mut k = u32::from_le_bytes(self.block).wrapping_mul(M);
                k ^= k >> 24;
                self.hash = self.hash.wrapping_mul(M) ^ k.wrapping_mul(M);
                self.held = 0;
            }
        }
    }

    fn finish(self) -> u32 {
        let mut hash = self.hash;
        if self.held > 0 {
            let mut tail = [0; 4];
            tail[..self.held].copy_from_slice(&self.block[..self.held]);
            hash = (hash ^ u32::from_le_bytes(tail)).wrapping_mul(M);
        }
        hash ^= hash >> 13;
        hash = hash.wrapping_mul(M);
        hash ^ (hash >> 15)
    }
}

/// What the files in each path add up to, and when one of them last changed. Links are not
/// followed, and missing paths are left out. Says whether it stopped at too many files.
pub fn measure_paths(
    files: &Files,
    paths: &[String],
    go_on: &GoOn<'_>,
) -> Result<(Vec<PathSize>, bool)> {
    if paths.len() > MAX_MEASURED {
        return Err(FileError::Invalid("Name at most 64 paths"));
    }
    let paths = paths
        .iter()
        .map(|path| Ok((path, checked(path)?)))
        .collect::<Result<Vec<_>>>()?;
    let root = match files.root() {
        Err(FileError::NotFound) => return Ok((Vec::new(), false)),
        root => root?,
    };
    let (mut sizes, mut entries) = (Vec::new(), 0);
    for (asked, path) in paths {
        let Some(found) = there(measure(&root, &path, &mut entries, go_on))? else {
            continue;
        };
        if entries > MAX_ENTRIES {
            return Ok((sizes, true));
        }
        sizes.extend(found.map(|(size_bytes, modified_at_ms)| PathSize {
            path: asked.clone(),
            size_bytes,
            modified_at_ms,
        }));
    }
    Ok((sizes, false))
}

/// None for a link, and for a pipe, socket or device.
pub(super) fn measure(
    root: &Dir,
    path: &str,
    entries: &mut u64,
    go_on: &GoOn<'_>,
) -> Result<Option<(u64, i64)>> {
    let directory = if path.is_empty() {
        root.try_clone()?
    } else {
        let (parent, name) = split(path)?;
        let parent = subdirectory(root, parent)?;
        let listed = Meta::from(&parent.symlink_metadata(name)?);
        match listed.kind {
            super::Kind::File => return Ok(Some((listed.size, listed.modified_ms()))),
            super::Kind::Directory => {
                let opened = parent.open_dir(name)?;
                // cap-std follows a link that stays inside, so what was opened is compared.
                if !Meta::from(&opened.dir_metadata()?).same_file(&listed) {
                    return Err(FileError::NotFound);
                }
                opened
            }
            _ => return Ok(None),
        }
    };
    let mut attempt = 1;
    loop {
        let (mut bytes, mut latest, mut stopped) = (0_u64, 0_i64, None);
        let walked = tree::visit(
            &directory,
            MAX_ENTRIES.saturating_sub(*entries),
            &mut |data| {
                if let Err(error) = go_on() {
                    stopped = Some(error);
                    return Err(io::Error::other("stopped"));
                }
                if data.is_file() {
                    let meta = Meta::from(data);
                    bytes = bytes.saturating_add(meta.size);
                    latest = latest.max(meta.modified_ms());
                }
                Ok(())
            },
        );
        if let Some(error) = stopped {
            return Err(error);
        }
        match walked {
            Ok(counted) => {
                *entries += counted;
                return Ok(Some((bytes, latest)));
            }
            Err(_) if attempt < ATTEMPTS => attempt += 1,
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests;
