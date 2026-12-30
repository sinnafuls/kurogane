//! What was removed and can be put back for a week. It lies beside the server's directory, on
//! the same file system, out of the server's reach:
//!
//! `servers/.trash/<server>/<item>/info` says where it was, and `.../item` is what was there.
//!
//! `info` is on the disk before anything is moved, and `item` comes and goes by rename alone,
//! so that whenever the daemon stops, whatever is here is listed and nothing is lost. An
//! `info` without its `item` is what is left of a move that did not happen.

use std::{
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{MutexGuard, PoisonError},
};

use cap_std::{ambient_authority, fs::Dir};
use kurogane_proto::v1::{FileKind, TrashItem};
use rustix::{
    fs::{RenameFlags, renameat, renameat_with},
    io::Errno,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{FileError, Files, Kind, Meta, Result, checked, split, subdirectory, sync_directory};
use crate::{files::look, tree};

/// How long something stays in the trash.
const KEPT_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// Items of one listing, and IDs of one request.
const MAX_ITEMS: usize = 1000;
const INFO: &str = "info";
const UNFINISHED: &str = "info.new";
const ITEM: &str = "item";

/// Where the trash of the server with the directory `server` is.
pub fn trash_dir(server: &Path) -> PathBuf {
    server
        .with_file_name(".trash")
        .join(server.file_name().unwrap_or_default())
}

#[derive(Deserialize, Serialize)]
struct Info {
    path: String,
    kind: i32,
    size: u64,
    deleted_at_ms: i64,
}

fn read_info(entry: &Dir) -> Option<Info> {
    serde_json::from_slice(&entry.read(INFO).ok()?).ok()
}

/// Removes what says where something was, and its folder, once the thing itself is gone.
fn forget(trash: &Dir, name: &str) -> Result<()> {
    let entry = trash.open_dir(name)?;
    for file in [INFO, UNFINISHED] {
        match entry.remove_file(file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(trash.remove_dir(name)?)
}

impl Files {
    pub(super) fn trash_lock(&self) -> MutexGuard<'_, ()> {
        self.0
            .trashing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn open_trash(&self) -> Result<Option<Dir>> {
        match Dir::open_ambient_dir(&self.0.trash, ambient_authority()) {
            Ok(trash) => Ok(Some(trash)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// A new folder in the trash that says what is about to be moved into it.
    fn new_entry(&self, info: &Info) -> Result<(Dir, String)> {
        fs::create_dir_all(&self.0.trash)?;
        // The names of the folders just made have to last as well.
        for above in self.0.trash.ancestors().take(4).skip(1) {
            fs::File::open(above)?.sync_all()?;
        }
        let trash = Dir::open_ambient_dir(&self.0.trash, ambient_authority())?;
        let name = Uuid::now_v7().to_string();
        trash.create_dir(&name)?;
        let written = || -> Result<Dir> {
            let entry = trash.open_dir(&name)?;
            let mut file = entry.create(UNFINISHED)?;
            file.write_all(&serde_json::to_vec(info).map_err(io::Error::other)?)?;
            file.sync_all()?;
            entry.rename(UNFINISHED, &entry, INFO)?;
            sync_directory(&entry)?;
            sync_directory(&trash)?;
            Ok(entry)
        };
        match written() {
            Ok(entry) => Ok((entry, name)),
            Err(error) => {
                let _ = forget(&trash, &name);
                Err(error)
            }
        }
    }

    /// Moves a file, a folder or a link itself into the trash. Nothing there is no error,
    /// and what cannot be moved stays where it is.
    pub fn trash(&self, path: &str, now_ms: i64, go_on: &look::GoOn<'_>) -> Result<()> {
        let path = checked(path)?;
        let (parent, name) = split(&path)?;
        let gone = |error| match error {
            FileError::NotFound | FileError::WrongKind => Ok(()),
            error => Err(error),
        };
        let found = || -> Result<(Dir, Meta)> {
            let from = subdirectory(&self.root()?, parent)?;
            let meta = Meta::from(&from.symlink_metadata(name)?);
            Ok((from, meta))
        };
        let (from, meta) = match found() {
            Ok(found) => found,
            Err(error) => return gone(error),
        };
        // Before it is moved, so that what is listed has its size.
        let size = match look::measure(&self.root()?, &path, &mut 0, go_on) {
            Ok(found) => found.map_or(0, |(size, _)| size),
            Err(error) if go_on().is_err() => return Err(error),
            // One that changes as it is added up is moved all the same. If it is gone, the
            // move says so.
            Err(_) => 0,
        };
        let kind = match meta.kind {
            Kind::File => FileKind::File,
            Kind::Directory => FileKind::Directory,
            Kind::Symlink => FileKind::Symlink,
            Kind::Other => FileKind::Other,
        };
        let info = Info {
            path: path.clone(),
            kind: kind.into(),
            size,
            deleted_at_ms: now_ms,
        };
        let _change = self.change()?;
        let _one = self.trash_lock();
        let (entry, id) = self.new_entry(&info)?;
        if let Err(error) = renameat(&from, name, &entry, ITEM) {
            if let Some(trash) = self.open_trash()? {
                let _ = forget(&trash, &id);
            }
            return match error {
                Errno::NOENT => Ok(()),
                Errno::NOSPC | Errno::DQUOT => Err(FileError::DiskFull),
                error => Err(FileError::Told(format!(
                    "It could not be moved into the trash: {}",
                    io::Error::from(error)
                ))),
            };
        }
        sync_directory(&entry)?;
        sync_directory(&from)?;
        Ok(())
    }

    /// What is in the trash with where it was, newest first. Clears up what a move that did
    /// not happen left. The caller holds the trash lock.
    fn items(&self, trash: &Dir) -> Result<Vec<(String, Info)>> {
        let mut items = Vec::new();
        let mut leftovers = Vec::new();
        for found in trash.entries()? {
            let Ok(name) = found?.file_name().into_string() else {
                continue;
            };
            let entry = trash.open_dir(&name)?;
            if let Err(error) = entry.symlink_metadata(ITEM) {
                if error.kind() != io::ErrorKind::NotFound {
                    return Err(error.into());
                }
                leftovers.push(name);
                continue;
            }
            match read_info(&entry) {
                Some(info) => items.push((name, info)),
                // Only a damaged disk does this: `info` is flushed before the move.
                None => tracing::warn!(item = name, "something in the trash cannot be read"),
            }
        }
        if let Ok(_change) = self.change() {
            for name in leftovers {
                forget(trash, &name)?;
            }
        }
        items.sort_by(|a, b| (b.1.deleted_at_ms, &b.0).cmp(&(a.1.deleted_at_ms, &a.0)));
        Ok(items)
    }

    /// At most 1000 items, and whether there are more.
    pub fn list_trash(&self) -> Result<(Vec<TrashItem>, bool)> {
        let _one = self.trash_lock();
        let Some(trash) = self.open_trash()? else {
            return Ok((Vec::new(), false));
        };
        let items = self.items(&trash)?;
        let more = items.len() > MAX_ITEMS;
        let items = items.into_iter().take(MAX_ITEMS);
        let listed = items
            .map(|(id, info)| TrashItem {
                id,
                path: info.path,
                kind: info.kind,
                size_bytes: info.size,
                deleted_at_ms: info.deleted_at_ms,
                expires_at_ms: info.deleted_at_ms.saturating_add(KEPT_MS),
            })
            .collect();
        Ok((listed, more))
    }

    /// Puts things back where they were, one after another, until one cannot be. Nothing
    /// is ever replaced.
    pub fn restore_trash(&self, ids: &[String]) -> Result<()> {
        if ids.len() > MAX_ITEMS {
            return Err(FileError::Invalid("Name at most 1000 items"));
        }
        for id in ids {
            self.restore_one(&item_name(id).ok_or(FileError::NotFound)?)?;
        }
        Ok(())
    }

    fn restore_one(&self, id: &str) -> Result<()> {
        let _change = self.change()?;
        let trash = self.open_trash()?.ok_or(FileError::NotFound)?;
        let info = read_info(&trash.open_dir(id)?).ok_or(FileError::NotFound)?;
        let path = checked(&info.path)?;
        let (parent, name) = split(&path)?;
        // Before the lock: making a folder may measure the server, which takes that lock.
        let root = self.root_for_change()?;
        self.make_directories(&root, parent)?;
        let to = subdirectory(&root, parent)?;
        let _one = self.trash_lock();
        let entry = trash.open_dir(id)?;
        renameat_with(&entry, ITEM, &to, name, RenameFlags::NOREPLACE)?;
        sync_directory(&to)?;
        sync_directory(&entry)?;
        forget(&trash, id)
    }

    /// Removes one item for good. One that is not there is no error.
    fn discard(&self, trash: &Dir, id: &str) -> Result<()> {
        let entry = match trash.open_dir(id) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            entry => entry?,
        };
        // The thing first: stopped halfway, it is still listed.
        let removed = tree::remove_in(&entry, ITEM.as_ref(), &|| self.is_busy());
        self.freed();
        removed.map_err(|error| {
            if self.is_busy() {
                FileError::Busy
            } else {
                error.into()
            }
        })?;
        forget(trash, id)
    }

    /// Removes the named items for good, or all of them.
    pub fn empty_trash(&self, ids: &[String], all: bool) -> Result<()> {
        if !all && ids.len() > MAX_ITEMS {
            return Err(FileError::Invalid("Name at most 1000 items"));
        }
        let _change = self.change()?;
        let _one = self.trash_lock();
        let Some(trash) = self.open_trash()? else {
            return Ok(());
        };
        let ids: Vec<String> = if all {
            let names = trash.entries()?.map(|e| Ok(e?.file_name()));
            let names = names.collect::<io::Result<Vec<_>>>()?;
            names
                .into_iter()
                .filter_map(|n| n.into_string().ok())
                .collect()
        } else {
            ids.iter().filter_map(|id| item_name(id)).collect()
        };
        ids.iter().try_for_each(|id| self.discard(&trash, id))
    }

    /// Removes what has been in the trash for a week.
    pub fn expire_trash(&self, now_ms: i64) -> Result<()> {
        let _change = self.change()?;
        let _one = self.trash_lock();
        let Some(trash) = self.open_trash()? else {
            return Ok(());
        };
        for (id, info) in self.items(&trash)? {
            if info.deleted_at_ms.saturating_add(KEPT_MS) <= now_ms {
                self.discard(&trash, &id)?;
            }
        }
        Ok(())
    }
}

/// An ID as the folders are named. Nothing else becomes part of a path.
fn item_name(id: &str) -> Option<String> {
    Uuid::parse_str(id).ok().map(|id| id.to_string())
}

#[cfg(test)]
mod tests;
