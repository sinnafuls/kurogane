use std::{
    fs,
    os::unix::fs::{MetadataExt as _, symlink},
    path::PathBuf,
};

use kurogane_proto::v1::{FileKind, TrashItem};

use super::{KEPT_MS, trash_dir};
use crate::{
    config::ContainerUser,
    files::{FileError, Files, Result},
    tree::tests::Scratch,
};

const MIB: u64 = 1024 * 1024;
const NOW: i64 = 1_700_000_000_000;
const GO: fn() -> Result<()> = || Ok(());

struct Server {
    scratch: Scratch,
    server: PathBuf,
    files: Files,
}

impl Server {
    fn new() -> Self {
        let scratch = Scratch::new();
        let server = scratch.path().join("server");
        fs::create_dir(&server).expect("mkdir");
        let mine = fs::metadata(&server).expect("metadata");
        let user = ContainerUser {
            uid: mine.uid(),
            gid: mine.gid(),
        };
        let staging = scratch.path().join("staging");
        let files = Files::new(server.clone(), staging, user, 8 * MIB);
        Self {
            scratch,
            server,
            files,
        }
    }

    fn write(&self, name: &str, content: &[u8]) {
        let path = self.server.join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, content).expect("write");
    }

    fn trash(&self, path: &str) {
        self.files.trash(path, NOW, &GO).expect("trash");
    }

    fn listed(&self) -> Vec<TrashItem> {
        self.files.list_trash().expect("list").0
    }

    fn entries(&self) -> usize {
        fs::read_dir(trash_dir(&self.server)).map_or(0, Iterator::count)
    }
}

#[test]
fn what_is_trashed_is_listed_counted_and_put_back_without_replacing() {
    let server = Server::new();
    server.write("world/region/r.mca", &vec![1; 2 * MIB as usize]);
    server.write("keep", b"keep");
    fs::write(server.scratch.path().join("secret"), "secret").expect("write");
    symlink("../secret", server.server.join("out")).expect("link");

    server.trash("world/region");
    server.trash("out");
    server.trash("missing");
    server.trash("keep/below");
    assert!(!server.server.join("world/region").exists());
    assert!(server.server.join("out").symlink_metadata().is_err());
    assert!(server.scratch.path().join("secret").exists());
    let listed = server.listed();
    let found: Vec<_> = listed
        .iter()
        .map(|i| (i.path.as_str(), i.kind(), i.size_bytes))
        .collect();
    assert_eq!(
        found,
        [
            ("out", FileKind::Symlink, 0),
            ("world/region", FileKind::Directory, 2 * MIB)
        ]
    );
    assert_eq!(listed[0].deleted_at_ms, NOW);
    assert_eq!(listed[0].expires_at_ms, NOW + KEPT_MS);
    // It still takes its place on the disk.
    let used = server.files.measure().expect("measure").expect("there");
    assert!(used.bytes >= 2 * MIB, "{}", used.bytes);
    assert!(matches!(
        server.files.check_room(7 * MIB),
        Err(FileError::DiskFull)
    ));

    // Its place is taken: it stays, and so does what is there.
    server.write("out", b"new");
    let link = listed[0].id.clone();
    assert!(matches!(
        server.files.restore_trash(std::slice::from_ref(&link)),
        Err(FileError::Exists)
    ));
    assert_eq!(fs::read(server.server.join("out")).expect("read"), b"new");
    assert_eq!(server.listed().len(), 2);

    // The parents are made again. What comes after the first failure is not restored.
    fs::remove_dir(server.server.join("world")).expect("rmdir");
    let region = listed[1].id.clone();
    server
        .files
        .restore_trash(std::slice::from_ref(&region))
        .expect("restore");
    assert!(server.server.join("world/region/r.mca").exists());
    fs::remove_file(server.server.join("out")).expect("rm");
    let unknown = uuid::Uuid::now_v7().to_string();
    assert!(matches!(
        server.files.restore_trash(&[unknown, link.clone()]),
        Err(FileError::NotFound)
    ));
    assert!(matches!(
        server.files.restore_trash(&["..".into()]),
        Err(FileError::NotFound)
    ));
    server.files.restore_trash(&[link]).expect("restore");
    assert_eq!(server.listed(), []);
    assert_eq!(server.entries(), 0);
}

#[test]
fn a_move_that_was_cut_short_leaves_nothing_unlisted() {
    let server = Server::new();
    server.write("a", b"a");
    server.trash("a");
    let trash = trash_dir(&server.server);
    // Stopped before the move, and before the note was whole.
    for (name, info) in [("one", "info"), ("two", "info.new")] {
        fs::create_dir(trash.join(name)).expect("mkdir");
        fs::write(trash.join(name).join(info), "{}").expect("write");
    }
    assert_eq!(server.listed().len(), 1);
    assert_eq!(server.entries(), 1);
}

#[test]
fn a_week_later_it_is_gone_and_emptying_removes_the_named_ones_or_all() {
    let server = Server::new();
    for name in ["old", "new", "named", "other"] {
        server.write(name, b"x");
        let at = if name == "old" { NOW - KEPT_MS } else { NOW };
        server.files.trash(name, at, &GO).expect("trash");
    }
    server.files.expire_trash(NOW).expect("expire");
    let listed = server.listed();
    assert_eq!(listed.len(), 3);
    let named = listed.iter().find(|i| i.path == "named").expect("there");
    let ids = [named.id.clone(), "../server".into()];
    server.files.empty_trash(&ids, false).expect("empty");
    assert_eq!(server.listed().len(), 2);
    server.files.empty_trash(&[], true).expect("empty");
    assert_eq!(server.entries(), 0);
    assert!(server.server.exists());
}

#[test]
fn what_cannot_be_moved_stays() {
    let server = Server::new();
    server.write("a", b"a");
    // Something in the way of the trash.
    fs::write(server.scratch.path().join(".trash"), "").expect("write");
    assert!(server.files.trash("a", NOW, &GO).is_err());
    assert!(server.server.join("a").exists());
    let _busy = server.files.freeze();
    assert!(matches!(
        server.files.trash("a", NOW, &GO),
        Err(FileError::Busy)
    ));
}
