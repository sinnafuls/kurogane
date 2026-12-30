use std::{
    io::{Cursor, Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
};

use flate2::{Compression, write::GzEncoder};
use kurogane_proto::v1::ArchiveFormat;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::{FileError, Files, MAX_ENTRIES, Result, prepare_compress, prepare_extract, run};
use crate::{config::ContainerUser, tree::tests::Scratch};

const MIB: u64 = 1024 * 1024;
const FORMATS: [(ArchiveFormat, &str); 3] = [
    (ArchiveFormat::Zip, "zip"),
    (ArchiveFormat::Tar, "tar"),
    (ArchiveFormat::TarGz, "tar.gz"),
];

struct Rig {
    scratch: Scratch,
    server: PathBuf,
    files: Files,
}

fn rig(limit: u64) -> Rig {
    let scratch = Scratch::new();
    let server = scratch.path().join("server");
    for dir in [&server, &scratch.path().join("outside")] {
        std::fs::create_dir(dir).expect("mkdir");
    }
    std::fs::write(scratch.path().join("outside/canary"), "safe").expect("canary");
    let mine = std::fs::metadata(&server).expect("metadata");
    let user = ContainerUser {
        uid: mine.uid(),
        gid: mine.gid(),
    };
    let files = Files::new(server.clone(), scratch.path().join("staging"), user, limit);
    Rig {
        scratch,
        server,
        files,
    }
}

impl Rig {
    fn put(&self, path: &str, content: &[u8]) {
        let path = self.server.join(path);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, content).expect("write");
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.server.join(path)).expect("read")
    }

    fn exists(&self, path: &str) -> bool {
        self.server.join(path).symlink_metadata().is_ok()
    }

    fn extract(&self, archive: &str, destination: &str) -> Result<()> {
        let format = match archive.rsplit_once('.').expect("extension").1 {
            "zip" => ArchiveFormat::Zip,
            "tar" => ArchiveFormat::Tar,
            _ => ArchiveFormat::TarGz,
        };
        let task = prepare_extract(&self.files, archive, destination, format, "")?;
        run(&self.files, &task, &mut |_, _| Ok(()))
    }

    fn compress(&self, names: &[&str], destination: &str, format: ArchiveFormat) -> Result<()> {
        let names: Vec<_> = names.iter().map(|&n| n.to_owned()).collect();
        let task = prepare_compress(&self.files, "", &names, destination, format)?;
        run(&self.files, &task, &mut |_, _| Ok(()))
    }

    /// Nothing left behind and nothing touched outside.
    fn clean(&self) {
        let staging = self.scratch.path().join("staging");
        let waiting = std::fs::read_dir(staging).map_or(0, Iterator::count);
        assert_eq!(waiting, 0, "staged files were left");
        let outside = self.scratch.path().join("outside");
        assert_eq!(std::fs::read_dir(&outside).expect("read").count(), 1);
        let canary = std::fs::read_to_string(outside.join("canary")).expect("canary");
        assert_eq!(canary, "safe");
    }
}

fn invalid(done: Result<()>) -> &'static str {
    match done {
        Err(FileError::Invalid(why)) => why,
        other => panic!("{other:?}"),
    }
}

enum Item<'a> {
    File(&'a [u8], u32, &'a [u8]),
    Dir(&'a [u8]),
    Link(&'a [u8], &'a str),
    Hard(&'a [u8], &'a str),
    Fifo(&'a [u8]),
}

/// A tar written byte by byte, so that its names can be anything.
fn tar(items: &[Item<'_>]) -> Vec<u8> {
    let mut out = tar::Builder::new(Vec::new());
    for item in items {
        let mut header = tar::Header::new_gnu();
        let (kind, name, mode, link, content): (_, &[u8], _, &str, &[u8]) = match *item {
            Item::File(name, mode, content) => (tar::EntryType::Regular, name, mode, "", content),
            Item::Dir(name) => (tar::EntryType::Directory, name, 0o755, "", b""),
            Item::Link(name, to) => (tar::EntryType::Symlink, name, 0o777, to, b""),
            Item::Hard(name, to) => (tar::EntryType::Link, name, 0o777, to, b""),
            Item::Fifo(name) => (tar::EntryType::Fifo, name, 0o644, "", b""),
        };
        header.set_entry_type(kind);
        header.set_mode(mode);
        header.set_size(content.len() as u64);
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        header.as_old_mut().linkname[..link.len()].copy_from_slice(link.as_bytes());
        header.set_cksum();
        out.append(&header, content).expect("append");
    }
    out.into_inner().expect("tar")
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = GzEncoder::new(Vec::new(), Compression::best());
    out.write_all(data).expect("gzip");
    out.finish().expect("gzip")
}

fn zip(items: &[Item<'_>]) -> Vec<u8> {
    let text = |name| std::str::from_utf8(name).expect("name");
    let mut out = ZipWriter::new(Cursor::new(Vec::new()));
    for item in items {
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        match *item {
            Item::File(name, mode, content) => {
                out.start_file(text(name), options.unix_permissions(mode))
                    .expect("start");
                out.write_all(content).expect("write");
            }
            Item::Dir(name) => out.add_directory(text(name), options).expect("dir"),
            Item::Link(name, to) => out.add_symlink(text(name), to, options).expect("link"),
            Item::Hard(..) | Item::Fifo(..) => {}
        }
    }
    out.finish().expect("zip").into_inner()
}

/// The same items as each kind of archive.
fn each(items: &[Item<'_>]) -> [(&'static str, Vec<u8>); 3] {
    [
        ("a.zip", zip(items)),
        ("a.tar", tar(items)),
        ("a.tar.gz", gzip(&tar(items))),
    ]
}

#[test]
fn every_format_packs_and_unpacks_a_tree() {
    let r = rig(64 * MIB);
    r.put("world/region/r.0.mca", &[7; 300_000]);
    r.put("world/level.dat", b"level");
    r.put("run.sh", b"#!/bin/sh");
    std::fs::set_permissions(r.server.join("run.sh"), PermissionsExt::from_mode(0o4755))
        .expect("mode");
    std::fs::create_dir(r.server.join("world/empty")).expect("mkdir");
    symlink("../run.sh", r.server.join("world/link")).expect("link");
    symlink("/etc", r.server.join("world/out")).expect("link");
    let made = Command::new("mkfifo")
        .arg(r.server.join("world/pipe"))
        .status();
    assert!(made.expect("mkfifo").success());
    let mut percents = Vec::new();
    for (format, extension) in FORMATS {
        let archive = format!("backup.{extension}");
        let names = ["world".to_owned(), "run.sh".to_owned(), "world".to_owned()];
        let task = prepare_compress(&r.files, "", &names, &archive, format).expect("prepared");
        run(&r.files, &task, &mut |done, total| {
            percents.push(done * 100 / total.max(1));
            Ok(())
        })
        .expect("packed");
        r.extract(&archive, extension).expect("unpacked");
        let at = |path: &str| format!("{extension}/{path}");
        assert_eq!(r.read(&at("world/level.dat")), "level");
        assert_eq!(
            std::fs::read(r.server.join(at("world/region/r.0.mca"))).expect("read"),
            vec![7; 300_000]
        );
        assert!(r.server.join(at("world/empty")).is_dir());
        for left_out in ["world/link", "world/out", "world/pipe"] {
            assert!(!r.exists(&at(left_out)), "{extension} {left_out}");
        }
        let mode = std::fs::metadata(r.server.join(at("run.sh")))
            .expect("metadata")
            .mode();
        assert_eq!(mode & 0o7777, 0o755, "{extension}");
        r.clean();
    }
    assert!(percents.contains(&100));
}

#[test]
fn what_a_job_cannot_do_is_refused_before_it_begins() {
    let r = rig(64 * MIB);
    r.put("world/sub/file", b"x");
    r.put("other", b"x");
    symlink("world", r.server.join("shortcut")).expect("link");
    symlink("world/sub", r.server.join("deep")).expect("link");
    let zip = ArchiveFormat::Zip;
    // Into itself, however the destination is written.
    for destination in [
        "world/a.zip",
        "shortcut/a.zip",
        "deep/a.zip",
        "world/sub/a.zip",
    ] {
        invalid(r.compress(&["world"], destination, zip));
    }
    invalid(r.compress(&["other"], "other", zip));
    invalid(r.compress(&[], "a.zip", zip));
    for name in ["..", "world/sub", ""] {
        invalid(r.compress(&[name], "a.zip", zip));
    }
    invalid(r.compress(&["other"], "a.zip", ArchiveFormat::Unspecified));
    assert!(matches!(
        r.compress(&["other"], "shortcut/sub/file", zip),
        Err(FileError::Exists)
    ));
    assert!(matches!(
        r.compress(&["none"], "a.zip", zip),
        Err(FileError::NotFound)
    ));
    assert!(matches!(
        r.compress(&["other"], "none/a.zip", zip),
        Err(FileError::NotFound)
    ));
    assert!(matches!(
        r.extract("none.zip", ""),
        Err(FileError::NotFound)
    ));
    r.files.set_busy(true);
    for done in [
        r.compress(&["other"], "a.zip", zip),
        r.extract("other.zip", ""),
    ] {
        assert!(matches!(done, Err(FileError::Busy)), "{done:?}");
    }
    assert!(!r.exists("a.zip") && !r.exists("world/a.zip"));
    r.clean();
}

#[test]
fn a_compress_that_fails_leaves_nothing() {
    let r = rig(8 * MIB);
    let mut noise = vec![0; 3 * MIB as usize];
    getrandom::fill(&mut noise).expect("randomness");
    r.put("big", &noise);
    r.put("bigger", &noise);
    for (format, extension) in FORMATS {
        let destination = format!("a.{extension}");
        let done = r.compress(&["big", "bigger"], &destination, format);
        assert!(matches!(done, Err(FileError::DiskFull)), "{done:?}");
        assert!(!r.exists(&destination));
        r.clean();
    }
    // Cut short from outside, halfway through.
    for (format, extension) in FORMATS {
        let destination = format!("a.{extension}");
        let names = ["big".to_owned()];
        let task = prepare_compress(&r.files, "", &names, &destination, format).expect("ready");
        let done = run(&r.files, &task, &mut |done, _| {
            if done > MIB {
                Err(FileError::Busy)
            } else {
                Ok(())
            }
        });
        assert!(matches!(done, Err(FileError::Busy)), "{done:?}");
        assert!(!r.exists(&destination));
        r.clean();
    }
}

#[test]
fn files_that_claim_more_than_the_disk_are_not_packed() {
    let r = rig(8 * MIB);
    r.put("world/level.dat", b"level");
    let sparse = std::fs::File::create(r.server.join("world/sparse")).expect("sparse");
    sparse.set_len(1 << 40).expect("hole");
    for (format, extension) in FORMATS {
        let destination = format!("a.{extension}");
        let why = invalid(r.compress(&["world"], &destination, format));
        assert!(why.contains("disk limit"), "{why}");
        assert!(!r.exists(&destination));
        r.clean();
    }
}

/// A zip whose list names its only entry `times` times.
fn repeated_zip(content: &[u8], times: u16) -> Vec<u8> {
    let bytes = zip(&[Item::File(b"same", 0o644, content)]);
    let find = |signature: &[u8]| {
        bytes
            .windows(4)
            .position(|w| w == signature)
            .expect("signature")
    };
    let (list, end) = (find(b"PK\x01\x02"), find(b"PK\x05\x06"));
    let one = bytes[list..end].to_vec();
    let mut out = bytes[..list].to_vec();
    out.extend(one.repeat(times.into()));
    let mut tail = bytes[end..].to_vec();
    tail[8..10].copy_from_slice(&times.to_le_bytes());
    tail[10..12].copy_from_slice(&times.to_le_bytes());
    let size = u32::try_from(one.len()).expect("size") * u32::from(times);
    tail[12..16].copy_from_slice(&size.to_le_bytes());
    out.extend(tail);
    out
}

#[test]
fn a_zip_entry_named_twice_is_refused() {
    let r = rig(64 * MIB);
    r.put("a.zip", &repeated_zip(&[5; 1000], 1000));
    assert_eq!(
        invalid(r.extract("a.zip", "")),
        "Entries of the archive share their content"
    );
    r.put("a.zip", &repeated_zip(b"", 2));
    invalid(r.extract("a.zip", ""));
    r.clean();
}

#[test]
fn all_that_is_unpacked_or_skipped_counts_against_the_disk_limit() {
    let r = rig(16 * MIB);
    let over = "The archive unpacks to more than the server's disk limit";
    let mib = vec![0; MIB as usize];
    // One name over and over takes 1 MiB of disk, and 40 MiB of work.
    let items: Vec<_> = (0..40).map(|_| Item::File(b"same", 0o644, &mib)).collect();
    r.put("a.tar.gz", &gzip(&tar(&items)));
    assert_eq!(invalid(r.extract("a.tar.gz", "")), over);
    assert!(r.exists("same"), "what was unpacked before stays");
    // Entries that are skipped are decompressed all the same.
    let mut out = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::best()));
    for _ in 0..40 {
        let mut header = tar::Header::new_gnu();
        header.set_path("skipped").expect("path");
        header.set_entry_type(tar::EntryType::new(b'Z'));
        header.set_size(MIB);
        header.set_cksum();
        out.append(&header, mib.as_slice()).expect("append");
    }
    let bytes = out.into_inner().and_then(GzEncoder::finish).expect("gzip");
    r.put("a.tar.gz", &bytes);
    assert_eq!(invalid(r.extract("a.tar.gz", "")), over);
    r.clean();
}

#[test]
fn a_sparse_entry_given_over_and_over_counts_its_whole_size() {
    let r = rig(16 * MIB);
    let file = std::fs::File::create(r.server.join("holes")).expect("create");
    file.set_len(6 * MIB).expect("hole");
    let tar = |mode: &str| {
        let done = Command::new("tar")
            .args(["--format=gnu", "--sparse", mode, "a.tar", "holes"])
            .current_dir(&r.server)
            .status();
        assert!(done.expect("tar").success());
    };
    tar("-cf");
    for _ in 0..5 {
        tar("-rf");
    }
    assert!(
        std::fs::metadata(r.server.join("a.tar"))
            .expect("tar")
            .len()
            < MIB
    );
    r.files.remove_file("holes").expect("removed");
    assert_eq!(
        invalid(r.extract("a.tar", "")),
        "The archive unpacks to more than the server's disk limit"
    );
    r.clean();
}

#[test]
fn entries_that_lead_outside_fail_the_job() {
    let r = rig(64 * MIB);
    let names: [&[u8]; 4] = [
        b"../escaped",
        b"/etc/escaped",
        b"a/../../escaped",
        b"a/b/..",
    ];
    for name in names {
        for (archive, bytes) in each(&[Item::File(name, 0o644, b"x")]) {
            r.put(archive, &bytes);
            invalid(r.extract(archive, "into"));
            r.clean();
        }
    }
    assert!(!r.exists("escaped") && !Path::new("/etc/escaped").exists());
    // A name no file can have fails too, rather than becoming another.
    r.put("a.tar", &tar(&[Item::File(b"", 0o644, b"x")]));
    invalid(r.extract("a.tar", "into"));
}

fn extract_folder(r: &Rig, archive: &str, format: ArchiveFormat, folder: &str) -> Result<()> {
    let task = prepare_extract(&r.files, archive, "into", format, folder)?;
    run(&r.files, &task, &mut |_, _| Ok(()))
}

#[test]
fn only_one_folder_of_an_archive_is_unpacked() {
    let items = [
        Item::File(b"overrides/config/a", 0o644, b"a"),
        Item::File(b"overrides2/x", 0o644, b"x"),
        Item::File(b"other", 0o644, &[1; 200_000]),
        Item::File(b"flat", 0o644, b"flat"),
    ];
    let [zip_bytes, _, tar_bytes] = each(&items);
    for ((archive, bytes), format) in [
        (zip_bytes, ArchiveFormat::Zip),
        (tar_bytes, ArchiveFormat::TarGz),
    ] {
        let r = rig(64 * MIB);
        r.put(archive, &bytes);
        r.put("into/config/a", b"old");
        extract_folder(&r, archive, format, "overrides/").expect("unpacked");
        assert_eq!(r.read("into/config/a"), "a");
        for left in ["into/overrides", "into/x", "into/other", "into/2"] {
            assert!(!r.exists(left), "{archive} {left}");
        }
        // Neither a folder that is not there nor a file by that name.
        for folder in ["none", "flat", "over"] {
            invalid(extract_folder(&r, archive, format, folder));
        }
        invalid(extract_folder(&r, archive, format, "../overrides"));
        // What is skipped counts as well.
        let small = rig(100_000);
        small.put(archive, &bytes);
        invalid(extract_folder(&small, archive, format, "overrides"));
        r.clean();
    }
    for name in [&b"overrides/../../escaped"[..], b"../escaped"] {
        let items = [
            Item::File(b"overrides/a", 0o644, b"a"),
            Item::File(name, 0o644, b"x"),
        ];
        let [zip_bytes, _, tar_bytes] = each(&items);
        for ((archive, bytes), format) in [
            (zip_bytes, ArchiveFormat::Zip),
            (tar_bytes, ArchiveFormat::TarGz),
        ] {
            let r = rig(64 * MIB);
            r.put(archive, &bytes);
            invalid(extract_folder(&r, archive, format, "overrides"));
            assert!(!r.exists("escaped"));
            r.clean();
        }
    }
}

#[test]
fn links_and_special_files_in_an_archive_are_left_out() {
    let r = rig(64 * MIB);
    let out = r.scratch.path().join("outside");
    let out = out.to_str().expect("path");
    // Each link would lead the write after it outside, if it were made.
    let items = [
        Item::Link(b"out", out),
        Item::File(b"out/canary", 0o644, b"overwritten"),
        Item::Link(b"file", "/etc/passwd"),
        Item::Hard(b"hard", "/etc/passwd"),
        Item::Fifo(b"pipe"),
    ];
    for (archive, bytes) in each(&items) {
        r.put(archive, &bytes);
        let destination = format!("into-{archive}");
        r.extract(archive, &destination).expect("unpacked");
        let inside = |path: &str| format!("{destination}/{path}");
        assert_eq!(r.read(&inside("out/canary")), "overwritten");
        for left_out in ["file", "hard", "pipe"] {
            assert!(!r.exists(&inside(left_out)), "{archive} {left_out}");
        }
        r.clean();
    }
}

#[test]
fn links_already_there_do_not_carry_writes_outside() {
    let r = rig(64 * MIB);
    r.put("keep/file", b"kept");
    let into = r.server.join("into");
    std::fs::create_dir(&into).expect("mkdir");
    symlink(r.scratch.path().join("outside"), into.join("out")).expect("link");
    // Inside the server, but not inside the destination.
    symlink("../keep", into.join("sideways")).expect("link");
    symlink("../keep/file", into.join("leaf")).expect("link");
    std::fs::create_dir(into.join("real")).expect("mkdir");
    symlink("real", into.join("within")).expect("link");
    for name in [b"out/canary".as_slice(), b"sideways/file"] {
        r.put("a.tar", &tar(&[Item::File(name, 0o644, b"x")]));
        assert!(r.extract("a.tar", "into").is_err());
    }
    let items = [
        Item::File(b"within/file", 0o644, b"through"),
        // The link itself is replaced, not what it leads to.
        Item::File(b"leaf", 0o644, b"new"),
    ];
    r.put("a.tar", &tar(&items));
    r.extract("a.tar", "into").expect("unpacked");
    assert_eq!(r.read("into/real/file"), "through");
    assert_eq!(r.read("into/leaf"), "new");
    assert_eq!(r.read("keep/file"), "kept");
    r.clean();
}

#[test]
fn names_modes_and_duplicates() {
    let r = rig(64 * MIB);
    let items = [
        Item::Dir(b"./d/"),
        Item::File(b"./d//suid", 0o6755, b"x"),
        Item::File(b"d/bad\xff\xfe", 0o644, b"x"),
        Item::File(b"twice", 0o600, b"first"),
        Item::File(b"twice", 0o644, b"second"),
    ];
    r.put("a.tar", &tar(&items));
    r.extract("a.tar", "").expect("unpacked");
    let mode = |path: &str| {
        std::fs::metadata(r.server.join(path))
            .expect("metadata")
            .mode()
            & 0o7777
    };
    assert_eq!(mode("d/suid"), 0o755);
    assert_eq!(mode("twice"), 0o644);
    assert_eq!(r.read("twice"), "second");
    assert!(r.exists("d/bad\u{fffd}\u{fffd}"));
    r.clean();
}

#[test]
fn bombs_stop_at_the_disk_limit() {
    let r = rig(16 * MIB);
    let zeros = vec![0; 64 * MIB as usize];
    for (archive, bytes) in each(&[Item::File(b"bomb", 0o644, &zeros)]) {
        if archive == "a.tar" {
            continue;
        }
        r.put(archive, &bytes);
        let done = r.extract(archive, "");
        assert!(matches!(done, Err(FileError::DiskFull)), "{done:?}");
        assert!(!r.exists("bomb"));
        r.clean();
        r.files.remove_file(archive).expect("removed");
    }
}

#[test]
fn sizes_that_archives_only_claim_cost_nothing() {
    let r = rig(64 * MIB);
    // A tar entry of 2^60 bytes with four behind it.
    let mut header = tar::Header::new_gnu();
    header.set_path("huge").expect("path");
    header.set_size(1 << 60);
    header.set_mode(0o644);
    header.set_cksum();
    let mut bytes = header.as_bytes().to_vec();
    bytes.extend_from_slice(b"data");
    r.put("a.tar", &bytes);
    assert!(r.extract("a.tar", "").is_err());
    // A long name of 1 GiB.
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::GNULongName);
    header.set_size(1 << 30);
    header.set_cksum();
    let mut bytes = header.as_bytes().to_vec();
    bytes.resize(4 * MIB as usize, b'a');
    r.put("a.tar", &bytes);
    invalid(r.extract("a.tar", ""));
    // A zip64 trailer that claims 2^60 entries.
    let mut bytes = Vec::from(*b"PK\x06\x06");
    bytes.extend(44_u64.to_le_bytes());
    bytes.extend([45, 0, 45, 0]);
    bytes.extend([0; 8]);
    for value in [1_u64 << 60, 1 << 60, 0, 0] {
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(b"PK\x06\x07\0\0\0\0\0\0\0\0\0\0\0\0\x01\0\0\0");
    bytes.extend(b"PK\x05\x06\0\0\0\0\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\0\0");
    r.put("a.zip", &bytes);
    assert_eq!(
        invalid(r.extract("a.zip", "")),
        "The archive has more than 100,000 entries"
    );
    // A zip entry that says it is smaller than it unpacks to.
    let mut bytes = zip(&[Item::File(b"lies", 0o644, &[1; 100_000])]);
    let central = bytes
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .expect("central");
    bytes[central + 24..central + 28].copy_from_slice(&5_u32.to_le_bytes());
    r.put("a.zip", &bytes);
    invalid(r.extract("a.zip", ""));
    assert!(!r.exists("lies") && !r.exists("huge"));
    // Cut short, and not an archive at all.
    for (archive, bytes) in each(&[Item::File(b"f", 0o644, &[9; 100_000])]) {
        r.put(archive, &bytes[..bytes.len() / 2]);
        assert!(r.extract(archive, "").is_err(), "{archive}");
        r.put(archive, &[b'n'; 2000]);
        assert!(r.extract(archive, "").is_err(), "{archive}");
    }
    assert!(!r.exists("f"));
    r.clean();
}

#[test]
fn more_than_100_000_entries_fail() {
    let r = rig(1 << 30);
    let items: Vec<_> = (0..=MAX_ENTRIES).map(|_| Item::Dir(b"same")).collect();
    r.put("a.tar.gz", &gzip(&tar(&items)));
    assert_eq!(
        invalid(r.extract("a.tar.gz", "")),
        "The archive has more than 100,000 entries"
    );
}

#[test]
fn archives_from_other_tools_are_read() {
    let r = rig(64 * MIB);
    r.put("tree/dir/file", &b"content ".repeat(10_000));
    let run = |program: &str, arguments: &[&str]| {
        let done = Command::new(program)
            .args(arguments)
            .current_dir(&r.server)
            .output()
            .expect("run");
        assert!(done.status.success(), "{program}: {done:?}");
    };
    run("tar", &["--format=pax", "-cf", "pax.tar", "tree"]);
    run(
        "tar",
        &["--format=gnu", "--sparse", "-czf", "gnu.tar.gz", "tree"],
    );
    // Something in front of the archive, as self-extracting ones have, and Zip64.
    run(
        "python3",
        &[
            "-c",
            "import zipfile\n\
             open('sfx.zip','wb').write(b'#!/bin/sh\\n')\n\
             z = zipfile.ZipFile('sfx.zip','a',zipfile.ZIP_DEFLATED)\n\
             z.write('tree/dir/file'); z.close()\n\
             z = zipfile.ZipFile('zip64.zip','w')\n\
             f = z.open('tree/dir/file','w',force_zip64=True)\n\
             f.write(open('tree/dir/file','rb').read()); f.close(); z.close()",
        ],
    );
    for archive in ["pax.tar", "gnu.tar.gz", "sfx.zip", "zip64.zip"] {
        r.extract(archive, &format!("out-{archive}"))
            .unwrap_or_else(|e| panic!("{archive}: {e:?}"));
        let got = r.read(&format!("out-{archive}/tree/dir/file"));
        assert_eq!(got.len(), 80_000, "{archive}");
    }
    // And what this packs, they read.
    r.compress(&["tree"], "mine.zip", ArchiveFormat::Zip)
        .expect("zip");
    r.compress(&["tree"], "mine.tar.gz", ArchiveFormat::TarGz)
        .expect("tar");
    run(
        "python3",
        &[
            "-c",
            "import zipfile; assert zipfile.ZipFile('mine.zip').testzip() is None",
        ],
    );
    run("tar", &["-tzf", "mine.tar.gz"]);
    let mut first = [0; 2];
    std::fs::File::open(r.server.join("mine.zip"))
        .and_then(|mut f| f.read_exact(&mut first))
        .expect("read");
    assert_eq!(&first, b"PK");
    r.clean();
}
