//! Packs built byte by byte, so that what no real Git would send can be tried.

use std::{
    collections::BTreeMap,
    io::Write as _,
    path::PathBuf,
    time::{Duration, Instant},
};

use flate2::{Compression, write::ZlibEncoder};
use kurogane_core::git::LeftOutReason;
use sha1::{Digest as _, Sha1};
use uuid::Uuid;

use super::{Checkout, Kind, Limits, Oid, Refused, checkout, oid_of};

/// A pack under construction.
#[derive(Default)]
pub(crate) struct Pack {
    count: u32,
    entries: Vec<u8>,
}

fn deflate(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data).expect("memory");
    encoder.finish().expect("memory")
}

fn header(kind: u8, mut size: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let mut next = (kind << 4) | (size & 0x0f) as u8;
    size >>= 4;
    while size > 0 {
        out.push(next | 0x80);
        next = (size & 0x7f) as u8;
        size >>= 7;
    }
    out.push(next);
    out
}

fn varint(mut size: usize, out: &mut Vec<u8>) {
    loop {
        let byte = (size & 0x7f) as u8;
        size >>= 7;
        out.push(if size > 0 { byte | 0x80 } else { byte });
        if size == 0 {
            break;
        }
    }
}

/// A delta that makes `result` of a base of `base` bytes by inserting it all.
fn inserting(base: usize, result: &[u8]) -> Vec<u8> {
    let mut delta = Vec::new();
    varint(base, &mut delta);
    varint(result.len(), &mut delta);
    for piece in result.chunks(127) {
        delta.push(piece.len() as u8);
        delta.extend_from_slice(piece);
    }
    delta
}

impl Pack {
    /// Where the next object will be, counted from the start of the pack.
    fn position(&self) -> u64 {
        12 + self.entries.len() as u64
    }

    fn raw(&mut self, head: Vec<u8>, data: &[u8]) {
        self.count += 1;
        self.entries.extend(head);
        self.entries.extend(deflate(data));
    }

    fn add(&mut self, kind: Kind, data: &[u8]) -> Oid {
        let number = match kind {
            Kind::Commit => 1,
            Kind::Tree => 2,
            Kind::Blob => 3,
            Kind::Tag => 4,
        };
        self.raw(header(number, data.len() as u64), data);
        oid_of(kind, data)
    }

    pub(crate) fn blob(&mut self, data: &[u8]) -> Oid {
        self.add(Kind::Blob, data)
    }

    /// Entries are `(mode, name, id)`, taken as they are.
    pub(crate) fn tree(&mut self, entries: &[(&str, &str, Oid)]) -> Oid {
        let mut data = Vec::new();
        for (mode, name, id) in entries {
            data.extend(format!("{mode} {name}\0").as_bytes());
            data.extend(id);
        }
        self.add(Kind::Tree, &data)
    }

    pub(crate) fn commit(&mut self, tree: Oid) -> Oid {
        let data = format!(
            "tree {}\nauthor Ada <ada@example.com> 1700000000 +0000\n\
             committer Ada <ada@example.com> 1700000000 +0000\n\nChange\n",
            super::hex(&tree)
        );
        self.add(Kind::Commit, data.as_bytes())
    }

    /// A delta on the object named `base`.
    fn on_id(&mut self, base: Oid, delta: &[u8]) {
        let mut head = header(7, delta.len() as u64);
        head.extend(base);
        self.raw(head, delta);
    }

    /// A delta on the object at `base`.
    fn on_position(&mut self, base: u64, delta: &[u8]) {
        let mut back = self.position() - base;
        let mut bytes = vec![(back & 0x7f) as u8];
        back >>= 7;
        while back > 0 {
            back -= 1;
            bytes.push(0x80 | (back & 0x7f) as u8);
            back >>= 7;
        }
        bytes.reverse();
        let mut head = header(6, delta.len() as u64);
        head.extend(bytes);
        self.raw(head, delta);
    }

    pub(crate) fn finish(&self) -> Vec<u8> {
        let mut pack = b"PACK".to_vec();
        pack.extend(2_u32.to_be_bytes());
        pack.extend(self.count.to_be_bytes());
        pack.extend(&self.entries);
        let trailer = Sha1::digest(&pack);
        pack.extend(trailer);
        pack
    }
}

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn read_with(
    pack: &[u8],
    want: Oid,
    subfolder: &str,
    limits: Limits,
) -> (Result<Checkout, Refused>, Dir) {
    let dir = Dir(std::env::temp_dir().join(format!("kurogane-pack-{}", Uuid::now_v7())));
    std::fs::create_dir_all(&dir.0).expect("a directory");
    let at = dir.0.join("pack");
    std::fs::write(&at, pack).expect("written");
    let deadline = Instant::now() + Duration::from_secs(30);
    let read = checkout(
        &at,
        &dir.0.join("objects"),
        want,
        subfolder,
        limits,
        deadline,
    );
    (read, dir)
}

fn read(pack: &Pack, want: Oid) -> (Result<Checkout, Refused>, Dir) {
    read_with(&pack.finish(), want, "", Limits::USUAL)
}

fn why(read: (Result<Checkout, Refused>, Dir)) -> String {
    read.0.expect_err("refused").0
}

/// The contents of all files of a checkout.
fn contents(found: &mut Checkout, dir: &Dir) -> BTreeMap<String, Vec<u8>> {
    let files: Vec<_> = found.files.clone().into_iter().collect();
    files
        .into_iter()
        .enumerate()
        .map(|(index, (path, content))| {
            let to = dir.0.join(format!("out{index}"));
            found.copy(content, &to).expect("copied");
            (path, std::fs::read(to).expect("read"))
        })
        .collect()
}

#[test]
fn a_commit_is_read_through_its_deltas() {
    let mut pack = Pack::default();
    let base_at = pack.position();
    let base = pack.blob(b"one\n");
    let by_position = b"two\n";
    let second_at = pack.position();
    pack.on_position(base_at, &inserting(4, by_position));
    let by_id = b"three\n";
    pack.on_id(base, &inserting(4, by_id));
    // A delta of a delta.
    let fourth = b"four\n";
    pack.on_position(second_at, &inserting(4, fourth));
    let inner = pack.tree(&[("100755", "d", oid_of(Kind::Blob, fourth))]);
    let tree = pack.tree(&[
        ("100644", "a", base),
        ("100644", "b", oid_of(Kind::Blob, by_position)),
        ("100644", "c", oid_of(Kind::Blob, by_id)),
        ("40000", "sub", inner),
    ]);
    let commit = pack.commit(tree);
    let (found, dir) = read(&pack, commit);
    let mut found = found.expect("read");
    assert_eq!(found.subject, "Change");
    assert_eq!(found.author, "Ada");
    assert_eq!(found.at.unix_timestamp(), 1_700_000_000);
    let got = contents(&mut found, &dir);
    let expected: BTreeMap<String, Vec<u8>> = [
        ("a", &b"one\n"[..]),
        ("b", b"two\n"),
        ("c", b"three\n"),
        ("sub/d", b"four\n"),
    ]
    .map(|(path, data)| (path.to_owned(), data.to_vec()))
    .into();
    assert_eq!(got, expected);
}

#[test]
fn a_delta_before_its_base_is_read() {
    let mut pack = Pack::default();
    let base = oid_of(Kind::Blob, b"one\n");
    pack.on_id(base, &inserting(4, b"two\n"));
    pack.blob(b"one\n");
    let tree = pack.tree(&[("100644", "b", oid_of(Kind::Blob, b"two\n"))]);
    let commit = pack.commit(tree);
    let (found, dir) = read(&pack, commit);
    let got = contents(&mut found.expect("read"), &dir);
    assert_eq!(got["b"], b"two\n");
}

#[test]
fn only_the_folder_that_was_asked_for_is_taken() {
    let mut pack = Pack::default();
    let file = pack.blob(b"x");
    let plugins = pack.tree(&[("100644", "p.cs", file)]);
    let tree = pack.tree(&[("100644", "README", file), ("40000", "plugins", plugins)]);
    let commit = pack.commit(tree);
    let bytes = pack.finish();
    let (found, _dir) = read_with(&bytes, commit, "plugins", Limits::USUAL);
    let names: Vec<_> = found.expect("read").files.into_keys().collect();
    assert_eq!(names, ["p.cs"]);
    for missing in ["nothing", "README"] {
        assert!(
            why(read_with(&bytes, commit, missing, Limits::USUAL)).contains("no folder"),
            "{missing}"
        );
    }
}

#[test]
fn links_submodules_and_lfs_pointers_are_left_out_and_named() {
    let mut pack = Pack::default();
    let target = pack.blob(b"/etc/passwd");
    let pointer = pack.blob(b"version https://git-lfs.github.com/spec/v1\noid sha256:00\n");
    let file = pack.blob(b"x");
    let tree = pack.tree(&[
        ("100644", "big", pointer),
        ("120000", "link", target),
        ("160000", "module", [7; 20]),
        ("100644", "plain", file),
    ]);
    let commit = pack.commit(tree);
    let (found, _dir) = read(&pack, commit);
    let found = found.expect("read");
    assert_eq!(found.files.into_keys().collect::<Vec<_>>(), ["plain"]);
    let left: Vec<_> = found
        .left_out
        .iter()
        .map(|out| (out.path.as_str(), out.reason))
        .collect();
    assert_eq!(
        left,
        [
            ("big", LeftOutReason::Lfs),
            ("link", LeftOutReason::Link),
            ("module", LeftOutReason::Submodule),
        ]
    );
}

#[test]
fn a_path_that_could_leave_its_folder_refuses_the_pull() {
    for name in [
        "..", ".", "", ".git", ".GIT", ".GiT", "a/b", "a\nb", "a\u{1}",
    ] {
        let mut pack = Pack::default();
        let file = pack.blob(b"x");
        // Also outside the folder that is asked for.
        let inner = pack.tree(&[("100644", name, file)]);
        let other = pack.tree(&[("100644", "fine", file)]);
        let tree = pack.tree(&[("40000", "bad", inner), ("40000", "ok", other)]);
        let commit = pack.commit(tree);
        let bytes = pack.finish();
        let (found, _dir) = read_with(&bytes, commit, "ok", Limits::USUAL);
        assert!(found.is_err(), "{name:?}");
    }
}

#[test]
fn names_that_differ_only_by_case_refuse_the_pull() {
    let mut pack = Pack::default();
    let file = pack.blob(b"x");
    let tree = pack.tree(&[("100644", "Config", file), ("100644", "config", file)]);
    let commit = pack.commit(tree);
    assert!(why(read(&pack, commit)).contains("case"));
}

#[test]
fn the_limits_count_what_is_unpacked() {
    let limits = Limits {
        received: 1 << 20,
        unpacked: 10_000,
        files: 3,
        file: 4000,
    };
    let tried = |pack: &Pack, commit| why(read_with(&pack.finish(), commit, "", limits));

    // A bomb: much unpacked from little.
    let mut pack = Pack::default();
    let big = pack.blob(&[0; 4001]);
    let tree = pack.tree(&[("100644", "big", big)]);
    let commit = pack.commit(tree);
    assert!(tried(&pack, commit).contains("file larger"));

    let mut pack = Pack::default();
    for byte in 0..3 {
        pack.blob(&[byte; 3999]);
    }
    assert!(tried(&pack, [0; 20]).contains("unpacked"));

    // A small delta that copies its base many times over.
    let mut pack = Pack::default();
    let base = pack.blob(&[1; 1000]);
    let mut delta = Vec::new();
    varint(1000, &mut delta);
    varint(4001, &mut delta);
    pack.on_id(base, &delta);
    assert!(tried(&pack, [0; 20]).contains("file larger"));

    // One blob under many names is small in the pack and large on a disk.
    let mut pack = Pack::default();
    let file = pack.blob(&[2; 3999]);
    let tree = pack.tree(&[
        ("100644", "a", file),
        ("100644", "b", file),
        ("100644", "c", file),
    ]);
    let commit = pack.commit(tree);
    assert!(tried(&pack, commit).contains("unpacked"));

    let mut pack = Pack::default();
    let file = pack.blob(b"x");
    let names = ["a", "b", "c", "d"].map(|name| ("100644", name, file));
    let tree = pack.tree(&names);
    let commit = pack.commit(tree);
    assert!(tried(&pack, commit).contains("too many files"));
}

#[test]
fn a_commit_over_its_limit_is_named_as_such() {
    let mut pack = Pack::default();
    let commit = pack.add(Kind::Commit, &[b'x'; (1 << 20) + 1]);
    assert!(why(read(&pack, commit)).contains("commit is larger than 1 MiB"));
}

#[test]
fn an_object_that_announces_another_size_is_broken() {
    for announced in [3, 5] {
        let mut pack = Pack::default();
        pack.raw(header(3, announced), b"four");
        assert!(why(read(&pack, [0; 20])).contains("broken"), "{announced}");
    }
}

#[test]
fn chains_of_deltas_end_and_cycles_are_broken() {
    let mut pack = Pack::default();
    let mut at = pack.position();
    pack.blob(b"0");
    let mut length = 1;
    for step in 1..=300 {
        let data = step.to_string();
        let next = pack.position();
        pack.on_position(at, &inserting(length, data.as_bytes()));
        (at, length) = (next, data.len());
    }
    assert!(why(read(&pack, [0; 20])).contains("broken"));

    // Two deltas that are each other's base never get one.
    let mut pack = Pack::default();
    let (one, two) = (oid_of(Kind::Blob, b"one"), oid_of(Kind::Blob, b"two"));
    pack.on_id(one, &inserting(3, b"two"));
    pack.on_id(two, &inserting(3, b"one"));
    assert!(why(read(&pack, one)).contains("broken"));
}

#[test]
fn a_damaged_pack_or_a_wrong_hash_is_broken() {
    let mut pack = Pack::default();
    let file = pack.blob(b"data");
    let tree = pack.tree(&[("100644", "a", file)]);
    let commit = pack.commit(tree);
    let good = pack.finish();
    let tried = |bytes: &[u8], want| why(read_with(bytes, want, "", Limits::USUAL));

    let mut flipped = good.clone();
    flipped[20] ^= 0xff;
    assert!(tried(&flipped, commit).contains("broken"));
    assert!(tried(&good[..good.len() - 3], commit).contains("broken"));
    assert!(tried(b"PACK", commit).contains("broken"));
    // What the server was asked for is not in what it sent.
    assert!(tried(&good, [9; 20]).contains("broken"));
    // A tree that names an object by a hash that nothing in the pack has.
    let mut pack = Pack::default();
    pack.blob(b"data");
    let tree = pack.tree(&[("100644", "a", [1; 20])]);
    let commit = pack.commit(tree);
    assert!(why(read(&pack, commit)).contains("broken"));
    // A tree where a file is named a folder.
    let mut pack = Pack::default();
    let file = pack.blob(b"data");
    let tree = pack.tree(&[("40000", "a", file)]);
    let commit = pack.commit(tree);
    assert!(why(read(&pack, commit)).contains("broken"));
}

#[test]
fn folders_do_not_nest_without_end() {
    let mut pack = Pack::default();
    let mut tree = pack.tree(&[]);
    for _ in 0..70 {
        tree = pack.tree(&[("40000", "d", tree)]);
    }
    let commit = pack.commit(tree);
    assert!(why(read(&pack, commit)).contains("too many"));
}

#[test]
fn a_large_file_is_made_from_its_delta_piece_by_piece() {
    // Longer than several of the pieces that are read at once, copied out of order.
    let base: Vec<u8> = (0..300_000_u32).map(|n| (n % 251) as u8).collect();
    let mut expected = base[200_000..265_536].to_vec();
    expected.extend(b"new");
    expected.extend(&base[..0x10000]);
    let mut pack = Pack::default();
    let id = pack.blob(&base);
    let mut delta = Vec::new();
    varint(base.len(), &mut delta);
    varint(expected.len(), &mut delta);
    // 65,536 bytes from 200,000, three of its own, and 65,536 from the start.
    delta.extend([0x87, 0x40, 0x0d, 0x03]);
    delta.extend([3, b'n', b'e', b'w']);
    delta.push(0x80);
    pack.on_id(id, &delta);
    let tree = pack.tree(&[("100644", "made", oid_of(Kind::Blob, &expected))]);
    let commit = pack.commit(tree);
    let (found, dir) = read(&pack, commit);
    let got = contents(&mut found.expect("read"), &dir);
    assert_eq!(got["made"], expected);
}
