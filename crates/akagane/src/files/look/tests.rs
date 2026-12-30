use std::os::unix::fs::{MetadataExt as _, symlink};

use kurogane_proto::v1::{HashFiles, KnownFile, ReadFiles};

use super::{FileError, Fingerprint, Result, hash_files, measure_paths, read_files};
use crate::{config::ContainerUser, files::Files, tree::tests::Scratch};

const GO: fn() -> Result<()> = || Ok(());

struct Server {
    scratch: Scratch,
    files: Files,
}

impl Server {
    fn new() -> Self {
        let scratch = Scratch::new();
        let path = scratch.path().join("server");
        std::fs::create_dir(&path).expect("mkdir");
        std::fs::create_dir(scratch.path().join("outside")).expect("mkdir");
        std::fs::write(scratch.path().join("outside/secret"), "secret").expect("write");
        let mine = std::fs::metadata(&path).expect("metadata");
        let user = ContainerUser {
            uid: mine.uid(),
            gid: mine.gid(),
        };
        let files = Files::new(path, scratch.path().join("staging"), user, 1 << 30);
        Self { scratch, files }
    }

    fn write(&self, name: &str, content: &[u8]) {
        let path = self.scratch.path().join("server").join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, content).expect("write");
    }

    fn link(&self, target: &str, name: &str) {
        symlink(target, self.scratch.path().join("server").join(name)).expect("link");
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn the_fingerprint_is_curseforges() {
    let long: Vec<u8> = (0..1000 * 256).map(|n| (n % 256) as u8).collect();
    for (bytes, wanted) in [
        (&b""[..], 1_540_447_798),
        (b"abc", 1_621_425_345),
        (b"abcd", 3_376_380_438),
        (b"Hello, World!", 1_961_219_979),
        // The same as "abc": whitespace is left out.
        (b" a\tb\r\nc ", 1_621_425_345),
        (&long, 1_929_747_237),
    ] {
        let length = bytes.iter().filter(|b| !super::is_space(**b)).count();
        let mut fingerprint = Fingerprint::new(length.try_into().expect("small"));
        // However the bytes come.
        for piece in bytes.chunks(3) {
            fingerprint.update(piece);
        }
        assert_eq!(fingerprint.finish(), wanted, "{} bytes", bytes.len());
    }
}

#[test]
fn files_are_read_from_either_end_and_missing_ones_left_out() {
    let server = Server::new();
    server.write("logs/latest.log", b"0123456789");
    server.link("../outside/secret", "out");
    server.link("logs/latest.log", "inside");
    let paths = ["logs/latest.log", "missing", "logs", "out", "inside"];
    let mut wanted = ReadFiles {
        paths: paths.map(str::to_owned).into(),
        max_bytes: 4,
        tail: false,
    };
    let (found, truncated) = read_files(&server.files, &wanted).expect("read");
    assert!(!truncated);
    let read: Vec<_> = found
        .iter()
        .map(|f| (f.path.as_str(), f.data.as_slice(), f.size_bytes))
        .collect();
    assert_eq!(
        read,
        [
            ("logs/latest.log", &b"0123"[..], 10),
            ("inside", &b"0123"[..], 10)
        ]
    );
    wanted.tail = true;
    let (found, _) = read_files(&server.files, &wanted).expect("read");
    assert_eq!(found[0].data, b"6789");
    let version = server.files.metadata("logs/latest.log").expect("there");
    assert_eq!(found[0].version, version.version());

    server.write("big", &vec![b'x'; 1 << 20]);
    let all = ReadFiles {
        paths: vec!["big".into(); 4],
        max_bytes: u32::MAX,
        tail: false,
    };
    let (found, truncated) = read_files(&server.files, &all).expect("read");
    assert!(truncated && found.len() == 3);
    let too_many = ReadFiles {
        paths: vec![String::new(); 257],
        ..all
    };
    assert!(read_files(&server.files, &too_many).is_err());
}

#[test]
fn the_files_of_a_directory_are_hashed_but_for_those_known() {
    let server = Server::new();
    server.write("mods/a.jar", b"abc");
    server.write("mods/b.jar", b"abcd");
    server.write("mods/sub/c.jar", b"abc");
    server.link("../../outside/secret", "mods/out.jar");
    let mut wanted = HashFiles {
        directory: "mods".into(),
        known: Vec::new(),
    };
    let (hashes, truncated) = hash_files(&server.files, &wanted, &GO).expect("hash");
    assert!(!truncated);
    let names: Vec<_> = hashes.iter().map(|h| h.name.as_str()).collect();
    assert_eq!(names, ["a.jar", "b.jar"]);
    let first = &hashes[0];
    assert_eq!(hex(&first.sha1), "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(
        hex(&first.sha256),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert!(hex(&first.sha512).starts_with("ddaf35a193617aba"));
    assert_eq!(first.fingerprint, 1_621_425_345);
    assert_eq!(first.size_bytes, 3);

    wanted.known = vec![
        KnownFile {
            name: "a.jar".into(),
            size_bytes: 3,
            modified_at_ms: first.modified_at_ms,
        },
        // Another time: hashed again.
        KnownFile {
            name: "b.jar".into(),
            size_bytes: 4,
            modified_at_ms: 0,
        },
    ];
    let (hashes, _) = hash_files(&server.files, &wanted, &GO).expect("hash");
    assert_eq!(hashes.len(), 1);
    assert_eq!(hashes[0].name, "b.jar");

    let gone = || Err(FileError::Busy);
    assert!(matches!(
        hash_files(&server.files, &wanted, &gone),
        Err(FileError::Busy)
    ));
    wanted.directory = "../outside".into();
    assert!(hash_files(&server.files, &wanted, &GO).is_err());
}

#[test]
fn paths_are_measured_without_following_links() {
    let server = Server::new();
    server.write("world/a", b"12345");
    server.write("world/region/b", b"123");
    server.link("../../outside", "world/out");
    server.link("world", "to-world");
    let asked = ["world", "world/a", "", "to-world", "missing", "world/a/b"].map(str::to_owned);
    let (sizes, truncated) = measure_paths(&server.files, &asked, &GO).expect("measure");
    assert!(!truncated);
    let found: Vec<_> = sizes
        .iter()
        .map(|s| (s.path.as_str(), s.size_bytes))
        .collect();
    assert_eq!(found, [("world", 8), ("world/a", 5), ("", 8)]);
    assert!(sizes[0].modified_at_ms > 0);
}
