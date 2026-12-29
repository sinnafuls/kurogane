use std::{
    ffi::OsStr,
    os::unix::{
        ffi::OsStrExt as _,
        fs::{MetadataExt, PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    process::Command,
};

use flate2::{Compression, write::GzEncoder};
use rustix::fs::{AtFlags, CWD, Timespec, Timestamps, utimensat};
use tar::{EntryType, Header};

use super::{FileError, Files, MAX_NOTES, MAX_PATH_BYTES, Packed, Result, pack, seal, unpack};
use crate::{config::ContainerUser, tree::tests::Scratch};

const MIB: u64 = 1024 * 1024;

struct Rig {
    scratch: Scratch,
    server: PathBuf,
    user: ContainerUser,
}

fn rig() -> Rig {
    let scratch = Scratch::new();
    let server = scratch.path().join("server");
    let outside = scratch.path().join("outside");
    for dir in [&server, &outside] {
        std::fs::create_dir(dir).expect("mkdir");
    }
    std::fs::write(outside.join("canary"), "safe").expect("canary");
    let mine = std::fs::metadata(&server).expect("metadata");
    let user = ContainerUser {
        uid: mine.uid(),
        gid: mine.gid(),
    };
    Rig {
        scratch,
        server,
        user,
    }
}

impl Rig {
    fn files(&self, limit: u64) -> Files {
        let staging = self.scratch.path().join("staging");
        Files::new(self.server.clone(), staging, self.user, limit)
    }

    fn pack(&self) -> (Vec<u8>, Vec<String>) {
        let (archive, packed) = self.packed();
        (archive, packed.notes)
    }

    fn packed(&self) -> (Vec<u8>, Packed) {
        pack(&self.files(10 * MIB), Vec::new(), &mut |_, _| Ok(())).expect("pack")
    }

    fn target(&self) -> PathBuf {
        self.scratch.path().join("target")
    }

    fn unpack(&self, archive: &[u8], limit: u64) -> Result<()> {
        let done = unpack(archive, &self.target(), self.user, limit, &mut |_| Ok(()));
        let outside = self.scratch.path().join("outside");
        let canary = std::fs::read_to_string(outside.join("canary"));
        assert_eq!(canary.expect("canary"), "safe");
        assert_eq!(std::fs::read_dir(outside).expect("read").count(), 1);
        done.map(|_| ())
    }
}

fn date(path: &Path, seconds: i64) {
    let time = Timespec {
        tv_sec: seconds,
        tv_nsec: 0,
    };
    let times = Timestamps {
        last_access: time,
        last_modification: time,
    };
    utimensat(CWD, path, &times, AtFlags::SYMLINK_NOFOLLOW).expect("utimensat");
}

/// Everything below a directory: path, mode, time, and content or what a link says.
fn listing(root: &Path) -> Vec<(PathBuf, u32, i64, Vec<u8>)> {
    let mut found = Vec::new();
    let mut open = vec![root.to_owned()];
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir).expect("read") {
            let path = entry.expect("entry").path();
            let meta = path.symlink_metadata().expect("metadata");
            let content = if meta.is_dir() {
                open.push(path.clone());
                b"directory".to_vec()
            } else if meta.is_symlink() {
                let link = std::fs::read_link(&path).expect("link");
                link.as_os_str().as_bytes().to_vec()
            } else {
                std::fs::read(&path).expect("read")
            };
            let name = path.strip_prefix(root).expect("below").to_owned();
            found.push((name, meta.mode(), meta.mtime(), content));
        }
    }
    found.sort();
    found
}

#[test]
fn what_is_packed_comes_back_as_it_was() {
    let rig = rig();
    let at = |path: &str| rig.server.join(path);
    let long = "n".repeat(200);
    std::fs::create_dir_all(at("world/empty")).expect("mkdir");
    std::fs::create_dir_all(at(&format!("{long}/{long}"))).expect("mkdir");
    std::fs::write(at("world/level.dat"), vec![7; 300_000]).expect("write");
    std::fs::write(at("nothing"), "").expect("write");
    std::fs::write(at(&format!("{long}/{long}/{long}")), "deep").expect("write");
    std::fs::write(rig.server.join(OsStr::from_bytes(b"not\xffunicode")), "x").expect("write");
    let targets = [
        "world/level.dat",
        "../outside/canary",
        "/etc//passwd",
        "./gone/",
        &long,
    ];
    for (n, target) in targets.iter().enumerate() {
        symlink(target, at(&format!("link{n}"))).expect("link");
    }
    for (path, mode) in [
        ("nothing", 0o600),
        ("world/level.dat", 0o751),
        ("world/empty", 0o700),
        ("world", 0o1770),
    ] {
        std::fs::set_permissions(at(path), PermissionsExt::from_mode(mode)).expect("chmod");
    }
    for (time, (path, ..)) in (1_000_000_000..).zip(listing(&rig.server)) {
        date(&at(".").join(path), time);
    }
    let before = listing(&rig.server);
    let (archive, notes) = rig.pack();
    assert!(notes.is_empty(), "{notes:?}");
    rig.unpack(&archive, 10 * MIB).expect("unpack");
    assert_eq!(listing(&rig.target()), before);
    // Other programs can read it too.
    let path = rig.scratch.path().join("archive");
    std::fs::write(&path, &archive).expect("write");
    let listed = Command::new("tar").arg("-tzf").arg(path).output();
    let listed = listed.expect("tar");
    assert!(listed.status.success(), "{listed:?}");
}

#[test]
fn pipes_are_left_out_and_setuid_does_not_come_back() {
    let rig = rig();
    let file = rig.server.join("tool");
    std::fs::write(&file, "x").expect("write");
    std::fs::set_permissions(&file, PermissionsExt::from_mode(0o6755)).expect("chmod");
    let made = Command::new("mkfifo").arg(rig.server.join("pipe")).status();
    assert!(made.expect("mkfifo").success());
    let (archive, packed) = rig.packed();
    assert_eq!(packed.notes, ["pipe: left out, because it is not a file"]);
    assert!(
        packed.complete,
        "nothing that can be put in an archive is missing"
    );
    rig.unpack(&archive, MIB).expect("unpack");
    let found = listing(&rig.target());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].1 & 0o7777, 0o755);
}

#[test]
fn a_file_that_changes_while_it_is_read_does_not_break_the_archive() {
    for size in [1000, 900_000] {
        let rig = rig();
        let log = rig.server.join("log");
        std::fs::write(&log, vec![1; 500_000]).expect("write");
        let mut changed = false;
        let (archive, packed) = pack(&rig.files(MIB), Vec::new(), &mut |done, _| {
            if done > 0 && !changed {
                changed = true;
                let file = std::fs::File::options().write(true).open(&log)?;
                file.set_len(size)?;
            }
            Ok(())
        })
        .expect("pack");
        assert!(changed);
        assert_eq!(packed.notes, ["log: changed while it was read"], "{size}");
        assert!(!packed.complete, "{size}");
        rig.unpack(&archive, MIB).expect("unpack");
        let content = std::fs::read(rig.target().join("log")).expect("read");
        assert_eq!(content.len(), 500_000);
    }
}

#[test]
fn notes_have_an_end() {
    let rig = rig();
    for n in 0..MAX_NOTES + 5 {
        let made = std::os::unix::net::UnixListener::bind(rig.server.join(n.to_string()));
        drop(made.expect("socket"));
    }
    let (_, packed) = rig.packed();
    assert_eq!(packed.notes.len(), MAX_NOTES);
    assert!(packed.complete, "only sockets are left out");
    // Left out after the list is full, or while it is filling: it is said all the same.
    too_long_a_path(&rig.server);
    let (_, packed) = rig.packed();
    assert_eq!(packed.notes.len(), MAX_NOTES);
    assert!(!packed.complete);
}

/// Folders in folders until the path is longer than an archive takes.
fn too_long_a_path(server: &std::path::Path) {
    let name = "d".repeat(200);
    let mut dir =
        cap_std::fs::Dir::open_ambient_dir(server, cap_std::ambient_authority()).expect("open");
    for _ in 0..=MAX_PATH_BYTES / name.len() {
        dir.create_dir(&name).expect("mkdir");
        dir = dir.open_dir(&name).expect("open");
    }
}

#[test]
fn a_path_that_is_too_long_makes_the_archive_incomplete() {
    let rig = rig();
    too_long_a_path(&rig.server);
    let (archive, packed) = rig.packed();
    assert!(
        packed.notes[0].ends_with("its path is too long"),
        "{:?}",
        packed.notes
    );
    assert!(!packed.complete);
    rig.unpack(&archive, MIB).expect("unpack");
}

#[test]
fn a_server_without_files_has_an_empty_backup() {
    let rig = rig();
    std::fs::remove_dir(&rig.server).expect("rmdir");
    let (archive, _) = rig.pack();
    rig.unpack(&archive, 0).expect("unpack");
    assert!(listing(&rig.target()).is_empty());
}

/// An archive as someone else could make it.
fn made(entries: &[(EntryType, &str, &str, &str)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (kind, name, link, content) in entries {
        let mut header = Header::new_gnu();
        header.set_entry_type(*kind);
        // Only root gets into a directory that nobody may enter.
        header.set_mode(if kind.is_dir() { 0o755 } else { 0o644 });
        header.set_mtime(1);
        header.set_uid(0);
        header.set_gid(0);
        header.set_size(content.len() as u64);
        seal(&mut header, name.as_bytes(), link.as_bytes());
        tar.append(&header, content.as_bytes()).expect("append");
    }
    tar.into_inner().expect("tar").finish().expect("gzip")
}

#[test]
fn no_entry_gets_outside() {
    use EntryType::{Directory, Link, Regular, Symlink};
    let outside = "../outside";
    for entries in [
        &[(Regular, "../outside/canary", "", "bad")][..],
        &[(Regular, "a/../../outside/canary", "", "bad")],
        &[(Regular, "/etc/akagane-test", "", "bad")],
        &[(Link, "../outside/new", "canary", "")],
        &[
            (Symlink, "way", outside, ""),
            (Regular, "way/canary", "", "bad"),
        ],
        &[(Symlink, "way", outside, ""), (Directory, "way", "", "")],
        &[
            (Symlink, "way", outside, ""),
            (Directory, "way/new", "", ""),
        ],
    ] {
        let done = rig().unpack(&made(entries), MIB);
        assert!(matches!(done, Err(FileError::Invalid(_))), "{entries:?}");
    }
    // A file takes the place of a link, and is not written through it.
    let rig = rig();
    let entries = [
        (Symlink, "way", "../outside/canary", ""),
        (Regular, "way", "", "mine"),
    ];
    rig.unpack(&made(&entries), MIB).expect("unpack");
    let way = rig.target().join("way");
    assert!(way.symlink_metadata().expect("metadata").is_file());
    assert_eq!(std::fs::read_to_string(way).expect("read"), "mine");
}

#[test]
fn hard_links_and_devices_are_not_honoured() {
    let rig = rig();
    let entries = [
        (EntryType::Regular, "a", "", "a"),
        (EntryType::Link, "b", "a", ""),
        (EntryType::Char, "null", "", ""),
        (EntryType::Fifo, "pipe", "", ""),
    ];
    rig.unpack(&made(&entries), MIB).expect("unpack");
    let names: Vec<_> = listing(&rig.target()).into_iter().map(|e| e.0).collect();
    assert_eq!(names, [Path::new("a")]);
}

#[test]
fn what_is_too_large_or_cut_short_is_refused() {
    let content = "x".repeat(2000);
    let archive = made(&[(EntryType::Regular, "a", "", &content)]);
    assert!(rig().unpack(&archive, 2000).is_ok());
    let over = rig().unpack(&archive, 1999);
    assert!(matches!(over, Err(FileError::Invalid(_))));
    for length in [archive.len() / 2, 5] {
        let cut = rig().unpack(&archive[..length], MIB);
        assert!(cut.is_err(), "{length}");
    }
}

#[test]
fn directories_that_are_no_entries_are_counted_and_paid_for() {
    // A header holds 100 bytes of a name, so a longer one goes before it.
    let long = |kind, name: &str| {
        let before = (EntryType::GNULongName, "././@LongLink", "", name);
        made(&[before, (kind, "cut", "", "")])
    };
    let paid = |archive: &[u8]| {
        let rig = rig();
        let mut paid = 0;
        let mut room = |bytes| {
            paid += bytes;
            Ok(())
        };
        unpack(archive, &rig.target(), rig.user, MIB, &mut room).expect("unpack");
        paid / super::ENTRY_BYTES
    };
    let deep = "d/".repeat(100);
    let file = long(EntryType::Regular, &format!("{deep}f"));
    assert_eq!(paid(&file), 101);
    assert_eq!(paid(&long(EntryType::Directory, &deep)), 100);
    // As a backup has them: each directory before what is in it.
    let entries = [
        (EntryType::Directory, "a", "", ""),
        (EntryType::Directory, "a/b", "", ""),
        (EntryType::Regular, "a/b/f", "", ""),
    ];
    assert_eq!(paid(&made(&entries)), 3);

    // Refused before anything is made for it, or when there is no more room.
    let too_long = format!("{}f", "d/".repeat(super::MAX_PATH_BYTES / 2));
    let refused = rig();
    let done = refused.unpack(&long(EntryType::Regular, &too_long), MIB);
    assert!(matches!(done, Err(FileError::Invalid(_))));
    assert!(listing(&refused.target()).is_empty());
    let mut left = 10;
    let mut room = |_| {
        left -= 1;
        if left == 0 {
            Err(FileError::Invalid("full"))
        } else {
            Ok(())
        }
    };
    let full = rig();
    let done = unpack(&*file, &full.target(), full.user, MIB, &mut room);
    assert!(matches!(done, Err(FileError::Invalid("full"))));
    assert_eq!(listing(&full.target()).len(), 8);
}
