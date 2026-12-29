use std::{
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime},
};

use super::{FileError, Files, Kind, Moment, Replace, SCANS, SCANS_AT_ONCE, WriteOptions};
use crate::{config::ContainerUser, tree::tests::Scratch};

const MIB: u64 = 1024 * 1024;

/// A server with a canary file beside its directory, which nothing may reach.
struct Rig {
    scratch: Scratch,
    server: PathBuf,
    files: Files,
}

fn rig(limit: u64) -> Rig {
    let scratch = Scratch::new();
    let server = scratch.path().join("server");
    let outside = scratch.path().join("outside");
    for dir in [&server, &outside] {
        std::fs::create_dir(dir).expect("mkdir");
    }
    std::fs::write(outside.join("canary"), "safe").expect("canary");
    // Root can give files away, so it is checked that they are.
    let mine = std::fs::metadata(&server).expect("metadata");
    let user = if mine.uid() == 0 {
        ContainerUser { uid: 988, gid: 988 }
    } else {
        ContainerUser {
            uid: mine.uid(),
            gid: mine.gid(),
        }
    };
    let staging = scratch.path().join("staging");
    let files = Files::new(server.clone(), staging, user, limit);
    Rig {
        scratch,
        server,
        files,
    }
}

impl Rig {
    fn outside(&self) -> PathBuf {
        self.scratch.path().join("outside")
    }

    fn untouched(&self) {
        let outside = self.outside();
        let names: Vec<_> = std::fs::read_dir(&outside)
            .expect("read")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(names, ["canary"]);
        let canary = std::fs::read_to_string(outside.join("canary")).expect("canary");
        assert_eq!(canary, "safe");
        let data = std::fs::metadata(outside.join("canary")).expect("canary");
        assert_eq!(data.permissions().mode() & 0o777, 0o644);
    }

    fn write(&self, path: &str, content: &str) {
        let how = WriteOptions {
            create: true,
            truncate: true,
            ..Default::default()
        };
        let file = self.files.open_write(path, how).expect("open");
        file.write_at(0, content.as_bytes()).expect("write");
    }

    fn read(&self, path: &str) -> String {
        let mut content = String::new();
        let mut file = self.files.open_read(path).expect("open");
        file.read_to_string(&mut content).expect("read");
        content
    }

    fn names(&self, path: &str) -> Vec<String> {
        let mut names: Vec<String> = self
            .files
            .read_dir(path)
            .expect("list")
            .map(|e| e.expect("entry").name.to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn mine(&self, path: &str) {
        let data = std::fs::symlink_metadata(self.server.join(path)).expect("metadata");
        let owner = self.files.0.user;
        assert_eq!((data.uid(), data.gid()), (owner.uid, owner.gid), "{path}");
    }
}

fn error<T>(result: Result<T, FileError>) -> FileError {
    match result {
        Ok(_) => panic!("succeeded"),
        Err(error) => error,
    }
}

macro_rules! assert_error {
    ($result:expr, $wanted:pat) => {
        match error($result) {
            $wanted => {}
            other => panic!("{other:?}"),
        }
    };
}

#[test]
fn files_are_made_listed_renamed_and_removed() {
    let r = rig(64 * MIB);
    r.files.create_dir("world").expect("mkdir");
    r.files.create_dir_all("world/region/a/b").expect("mkdir");
    r.files.create_dir_all("world/region").expect("there");
    r.write("world/level.dat", "level");
    for path in [
        "world",
        "world/region",
        "world/region/a/b",
        "world/level.dat",
    ] {
        r.mine(path);
    }
    assert_eq!(r.names(""), ["world"]);
    assert_eq!(r.names("world"), ["level.dat", "region"]);
    let meta = r.files.metadata("world/level.dat").expect("metadata");
    assert_eq!((meta.kind, meta.size, meta.mode), (Kind::File, 5, 0o644));

    assert_error!(r.files.create_dir("world"), FileError::Exists);
    assert_error!(r.files.create_dir("none/x"), FileError::NotFound);
    assert_error!(
        r.files.create_dir_all("world/level.dat/x"),
        FileError::WrongKind
    );
    assert_error!(r.files.read_dir("world/level.dat"), FileError::WrongKind);
    assert_error!(r.files.open_read("world"), FileError::WrongKind);
    assert_error!(r.files.open_read("none"), FileError::NotFound);
    assert_error!(r.files.remove_dir("world"), FileError::NotEmpty);

    // Nothing is replaced, not even an empty directory.
    r.write("other", "other");
    r.files.create_dir("empty").expect("mkdir");
    for to in ["other", "empty", "world"] {
        assert_error!(r.files.rename("world/level.dat", to), FileError::Exists);
    }
    assert_error!(r.files.rename("none", "x"), FileError::NotFound);
    assert_error!(r.files.rename("other", "none/x"), FileError::NotFound);
    assert_error!(
        r.files.rename("world", "world/region/w"),
        FileError::Invalid(_)
    );
    r.files
        .rename("world/level.dat", "empty/level")
        .expect("moved");
    assert_eq!(r.read("empty/level"), "level");

    r.files.remove_file("other").expect("removed");
    assert_error!(r.files.remove_file("empty"), FileError::WrongKind);
    r.files.remove_all("world").expect("removed");
    r.files.remove_all("world").expect("already gone");
    r.files.remove_all("none/deeper").expect("already gone");
    r.files.remove_all("empty/level").expect("a file");
    r.files.remove_dir("empty").expect("removed");
    assert!(r.names("").is_empty());

    for path in ["", "..", "a/../..", "/etc/passwd", ".", "a\0"] {
        assert_error!(r.files.remove_all(path), FileError::Invalid(_));
        assert_error!(r.files.create_dir(path), FileError::Invalid(_));
    }
    r.untouched();
}

#[test]
fn open_for_writing_creates_truncates_appends_and_is_exclusive() {
    let r = rig(64 * MIB);
    let plain = WriteOptions::default();
    assert_error!(r.files.open_write("a", plain), FileError::NotFound);
    let exclusive = WriteOptions {
        exclusive: true,
        read: true,
        ..plain
    };
    let file = r.files.open_write("a", exclusive).expect("made");
    r.mine("a");
    file.write_at(0, b"hello world").expect("write");
    file.write_at(6, b"there").expect("write");
    let mut buffer = [0; 32];
    let read = file.read_at(0, &mut buffer).expect("read");
    assert_eq!(&buffer[..read], b"hello there");
    assert_error!(r.files.open_write("a", exclusive), FileError::Exists);

    let append = WriteOptions {
        append: true,
        ..plain
    };
    r.files
        .open_write("a", append)
        .and_then(|f| f.write_at(0, b"!"))
        .expect("appended");
    assert_eq!(r.read("a"), "hello there!");
    file.set_len(5).expect("cut");
    assert_eq!(r.read("a"), "hello");
    let create = WriteOptions {
        create: true,
        ..plain
    };
    r.files.open_write("a", create).expect("kept");
    assert_eq!(r.read("a"), "hello");
    r.write("a", "new");
    assert_eq!(r.read("a"), "new");

    file.set_permissions(0o7750).expect("mode");
    assert_eq!(r.files.metadata("a").expect("metadata").mode, 0o750);
    r.files.set_permissions("a", 0o6711).expect("mode");
    assert_eq!(r.files.metadata("a").expect("metadata").mode, 0o711);
    let then = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
    r.files.set_times("a", None, Some(then)).expect("times");
    assert_eq!(r.files.metadata("a").expect("metadata").modified, 1000);
}

#[test]
fn links_are_followed_only_inside_the_server() {
    let r = rig(64 * MIB);
    r.files.create_dir("dir").expect("mkdir");
    r.write("dir/file", "inside");
    let link = |name: &str, target: &Path| symlink(target, r.server.join(name)).expect("link");
    link("to-dir", Path::new("dir"));
    link("to-file", Path::new("dir/file"));
    link("nowhere", Path::new("missing"));
    link("absolute", &r.outside().join("canary"));
    link("relative", Path::new("../outside/canary"));
    link("out", &r.outside());
    link("up", Path::new(".."));
    link("dir/home", Path::new("/etc"));
    link("loop", Path::new("loop"));

    assert_eq!(r.read("to-file"), "inside");
    assert_eq!(r.read("to-dir/file"), "inside");
    assert_eq!(r.names("to-dir"), ["file", "home"]);
    assert_eq!(r.files.real_path("to-file").expect("real"), "dir/file");
    assert_eq!(
        r.files
            .real_path("to-dir/..")
            .map(drop)
            .map_err(|e| e.outcome()),
        Err(kurogane_proto::v1::FileOutcome::Invalid)
    );
    assert_eq!(
        r.files.symlink_metadata("to-file").expect("link").kind,
        Kind::Symlink
    );
    assert_eq!(
        r.files.metadata("to-file").expect("target").kind,
        Kind::File
    );

    let create = WriteOptions {
        create: true,
        truncate: true,
        ..Default::default()
    };
    for path in [
        "absolute",
        "relative",
        "out",
        "out/canary",
        "out/new",
        "up/outside/canary",
        "dir/home/passwd",
        "loop",
    ] {
        assert_error!(r.files.open_read(path), FileError::NotFound);
        assert_error!(r.files.metadata(path), FileError::NotFound);
        assert_error!(r.files.real_path(path), FileError::NotFound);
        assert!(r.files.open_write(path, create).is_err(), "{path}");
        assert!(r.files.set_permissions(path, 0o777).is_err(), "{path}");
        assert!(
            r.files
                .set_times(path, None, Some(SystemTime::now()))
                .is_err(),
            "{path}"
        );
        let staged = r.files.stage().expect("staged");
        assert!(
            staged.commit(path, Replace::Any).is_err() || path == "loop",
            "{path}"
        );
    }
    for path in ["out", "out/new", "up/outside"] {
        assert!(r.files.read_dir(path).is_err(), "{path}");
        assert!(
            r.files.create_dir_all(&format!("{path}/made")).is_err(),
            "{path}"
        );
    }
    for path in ["out/canary", "up/outside/canary"] {
        assert_error!(r.files.remove_file(path), FileError::NotFound);
        assert_error!(r.files.rename(path, "stolen"), FileError::NotFound);
        assert_error!(
            r.files.rename("dir/file", &format!("{path}-2")),
            FileError::NotFound
        );
        assert!(r.files.remove_all(path).is_ok() || r.outside().join("canary").exists());
    }
    r.untouched();
    // Into itself, however the new path is written.
    symlink(".", r.server.join("dir/me")).expect("link");
    for to in ["dir/inner", "to-dir/inner", "dir/me/inner"] {
        assert_error!(r.files.rename("dir", to), FileError::Invalid(_));
    }
    r.files.remove_file("dir/me").expect("removed");
    // Links themselves are moved and removed, never what they lead to.
    r.files.rename("relative", "dir/moved").expect("moved");
    r.files.remove_file("absolute").expect("removed");
    r.files.remove_all("out").expect("removed");
    r.files.remove_all("to-dir").expect("removed");
    assert_eq!(r.read("dir/file"), "inside");
    r.untouched();
}

#[test]
fn pipes_and_sockets_neither_hang_nor_open() {
    let r = rig(64 * MIB);
    let made = Command::new("mkfifo").arg(r.server.join("pipe")).status();
    assert!(made.expect("mkfifo").success());
    let _socket = std::os::unix::net::UnixListener::bind(r.server.join("socket")).expect("bind");
    symlink("pipe", r.server.join("to-pipe")).expect("link");
    let how = WriteOptions {
        create: true,
        truncate: true,
        read: true,
        ..Default::default()
    };
    for path in ["pipe", "socket", "to-pipe"] {
        assert_error!(r.files.open_read(path), FileError::WrongKind);
        assert_error!(r.files.open_write(path, how), FileError::WrongKind);
        assert_error!(r.files.set_times(path, None, None), FileError::WrongKind);
        let staged = r.files.stage().expect("staged");
        if path != "to-pipe" {
            assert_error!(staged.commit(path, Replace::Any), FileError::WrongKind);
        }
    }
    assert_eq!(
        r.files.metadata("pipe").expect("metadata").kind,
        Kind::Other
    );
    r.files.remove_all("pipe").expect("removed");
}

#[test]
fn a_link_swapped_in_mid_operation_leads_nowhere_outside() {
    let r = rig(1 << 30);
    let stop = AtomicBool::new(false);
    let (dir, other, spare) = (
        r.server.join("d"),
        r.server.join("other"),
        r.server.join("spare"),
    );
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                let _ = symlink(r.outside(), &other);
                let _ = std::fs::rename(&dir, &spare);
                let _ = std::fs::rename(&other, &dir);
                let _ = std::fs::rename(&spare, &other);
            }
        });
        let how = WriteOptions {
            create: true,
            truncate: true,
            ..Default::default()
        };
        for _ in 0..500 {
            let _ = r.files.create_dir_all("d");
            if let Ok(file) = r.files.open_write("d/canary", how) {
                let _ = file.write_at(0, b"inside");
            }
            if let Ok(mut file) = r.files.open_read("d/canary") {
                let mut content = String::new();
                file.read_to_string(&mut content).expect("read");
                assert_ne!(content, "safe", "read outside the server");
            }
            let _ = r.files.set_permissions("d/canary", 0o777);
            let _ = r
                .files
                .set_times("d/canary", None, Some(SystemTime::UNIX_EPOCH));
            let _ = r.files.create_dir("d/made");
            let _ = r.files.rename("d/canary", "d/renamed");
            let mut staged = r.files.stage().expect("staged");
            staged.write_all(b"inside").expect("write");
            let _ = staged.commit("d/canary", Replace::Any);
            let _ = r.files.remove_file("d/canary");
            let _ = r.files.remove_all("d");
        }
        stop.store(true, Ordering::Relaxed);
    });
    r.untouched();
}

#[test]
fn writers_share_what_is_left_of_the_disk() {
    let r = rig(8 * MIB);
    let how = WriteOptions {
        create: true,
        ..Default::default()
    };
    let chunk = vec![1; MIB as usize];
    let (a, b) = (
        r.files.open_write("a", how).expect("a"),
        r.files.open_write("b", how).expect("b"),
    );
    let mut written = 0;
    'full: for at in 0..16 {
        for file in [&a, &b] {
            match file.write_at(at * MIB, &chunk) {
                Ok(()) => written += 1,
                Err(FileError::DiskFull) => break 'full,
                Err(other) => panic!("{other:?}"),
            }
        }
    }
    assert_eq!(written, 7);
    // What is there can still be written over, and the hole a sparse file leaves counts.
    a.write_at(0, &chunk).expect("in place");
    let sparse = r.files.open_write("sparse", how).expect("made");
    sparse.set_len(64 * MIB).expect("hole");
    assert_error!(sparse.write_at(0, &chunk), FileError::DiskFull);
    let mut staged = r.files.stage().expect("staged");
    let full = FileError::from(staged.write_all(&chunk).expect_err("full"));
    assert!(matches!(full, FileError::DiskFull), "{full:?}");
    drop(staged);
    // Removing makes room at once.
    r.files.remove_file("a").expect("removed");
    let mut staged = r.files.stage().expect("staged");
    staged.write_all(&chunk).expect("room again");
    staged.seek(SeekFrom::Start(0)).expect("seek");
    staged.write_all(&chunk).expect("the same bytes again");
    r.files.set_limit(MIB);
    assert_error!(r.files.create_dir("full"), FileError::DiskFull);
}

#[test]
fn a_staged_file_appears_whole_or_not_at_all() {
    let r = rig(64 * MIB);
    let staging = r.scratch.path().join("staging");
    let waiting = || std::fs::read_dir(&staging).expect("staging").count();
    let staged = |content: &str| {
        let mut staged = r.files.stage().expect("staged");
        staged.write_all(content.as_bytes()).expect("write");
        staged
    };
    let first = staged("one");
    assert!(r.names("").is_empty());
    drop(first);
    assert_eq!(waiting(), 0);

    let meta = staged("one")
        .commit("a/b/c", Replace::Never)
        .expect("in place");
    r.mine("a/b/c");
    r.mine("a/b");
    assert_eq!(r.read("a/b/c"), "one");
    assert_eq!(
        meta.version(),
        r.files.metadata("a/b/c").expect("metadata").version()
    );
    assert_error!(
        staged("two").commit("a/b/c", Replace::Never),
        FileError::Exists
    );
    assert_error!(
        staged("two").commit("a/b", Replace::Any),
        FileError::WrongKind
    );
    assert_error!(
        staged("two").commit("gone", Replace::Version("1")),
        FileError::Changed
    );

    r.files.set_permissions("a/b/c", 0o700).expect("mode");
    let version = r.files.metadata("a/b/c").expect("metadata").version();
    assert_error!(
        staged("two").commit("a/b/c", Replace::Version("1")),
        FileError::Changed
    );
    staged("two")
        .commit("a/b/c", Replace::Version(&version))
        .expect("replaced");
    assert_eq!(r.files.metadata("a/b/c").expect("metadata").mode, 0o700);
    assert_error!(
        staged("three").commit("a/b/c", Replace::Version(&version)),
        FileError::Changed
    );
    // Written in place with its old size and time: the version changes all the same.
    let before = r.files.metadata("a/b/c").expect("metadata");
    let then = SystemTime::UNIX_EPOCH
        + Duration::from_secs(before.modified.unsigned_abs())
        + Duration::from_nanos(before.modified_nanos.unsigned_abs());
    std::thread::sleep(Duration::from_millis(20));
    r.write("a/b/c", "owt");
    r.files.set_times("a/b/c", None, Some(then)).expect("times");
    assert_ne!(
        before.version(),
        r.files.metadata("a/b/c").expect("metadata").version()
    );

    symlink("a/b/c", r.server.join("link")).expect("link");
    staged("linked")
        .commit("link", Replace::Any)
        .expect("through");
    assert_eq!(r.read("a/b/c"), "linked");
    assert_eq!(
        r.files.symlink_metadata("link").expect("link").kind,
        Kind::Symlink
    );
    assert_eq!(waiting(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_server_is_read_but_not_changed() {
    let r = rig(64 * MIB);
    r.write("a", "a");
    let open = r
        .files
        .open_write("a", WriteOptions::default())
        .expect("open");
    let mut staged = r.files.stage().expect("staged");
    staged.write_all(b"b").expect("write");

    // A change under way is waited for.
    let change = r.files.change().expect("free");
    r.files.set_busy(true);
    let files = r.files.clone();
    let idle = tokio::spawn(async move { files.idle().await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!idle.is_finished());
    drop(change);
    tokio::time::timeout(Duration::from_secs(5), idle)
        .await
        .expect("idle")
        .expect("joined");

    assert_eq!(r.read("a"), "a");
    assert_eq!(r.names(""), ["a"]);
    let how = WriteOptions::default();
    assert_error!(r.files.open_write("a", how), FileError::Busy);
    assert_error!(open.write_at(0, b"x"), FileError::Busy);
    assert_error!(open.set_len(0), FileError::Busy);
    assert_error!(open.set_permissions(0o600), FileError::Busy);
    assert_error!(open.set_times(None, None), FileError::Busy);
    assert_error!(r.files.create_dir("d"), FileError::Busy);
    assert_error!(r.files.create_dir_all("d"), FileError::Busy);
    assert_error!(r.files.rename("a", "b"), FileError::Busy);
    assert_error!(r.files.remove_file("a"), FileError::Busy);
    assert_error!(r.files.remove_dir("a"), FileError::Busy);
    assert_error!(r.files.remove_all("a"), FileError::Busy);
    assert_error!(r.files.set_permissions("a", 0o600), FileError::Busy);
    assert_error!(r.files.set_times("a", None, None), FileError::Busy);
    assert_error!(r.files.stage(), FileError::Busy);
    assert_error!(staged.commit("b", Replace::Any), FileError::Busy);
    assert_eq!(r.names(""), ["a"]);

    r.files.set_busy(false);
    open.write_at(0, b"x").expect("write");
}

#[test]
fn a_server_without_a_directory_is_empty() {
    let r = rig(64 * MIB);
    std::fs::remove_dir(&r.server).expect("rmdir");
    assert!(r.names("").is_empty());
    assert_error!(r.files.open_read("a"), FileError::NotFound);
    r.files.remove_all("a").expect("nothing there");
    r.files.create_dir("a").expect("made with its server");
    r.mine("a");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_ends_when_its_server_becomes_busy() {
    const FOLDERS: usize = 20_000;
    let r = rig(1 << 30);
    for n in 0..FOLDERS {
        std::fs::create_dir_all(r.server.join(format!("d/{n}"))).expect("mkdir");
    }
    let left = || std::fs::read_dir(r.server.join("d")).map_or(0, Iterator::count);
    let files = r.files.clone();
    let removal = tokio::task::spawn_blocking(move || files.remove_all("d"));
    while left() == FOLDERS {
        std::thread::yield_now();
    }
    r.files.set_busy(true);
    r.files
        .idle_within(Duration::from_secs(10))
        .await
        .expect("idle");
    assert_error!(removal.await.expect("joined"), FileError::Busy);
    assert!(left() > 0, "it went on to the end");

    // What does not end is not waited for without end.
    r.files.set_busy(false);
    let _change = r.files.change().expect("free");
    let waited = r.files.idle_within(Duration::from_millis(50)).await;
    assert!(waited.is_err());
}

#[tokio::test]
async fn work_on_the_whole_tree_does_not_overlap_when_no_longer_waited_for() {
    let r = rig(MIB);
    let (go, wait) = std::sync::mpsc::channel::<()>();
    // Its own freeze does not keep it from its turn.
    let frozen = r.files.freeze();
    let first = r.files.in_turn(Duration::from_secs(10), move || {
        let _frozen = frozen;
        let _ = wait.recv();
    });
    // Given up on, as by an install that is cancelled or takes too long.
    let given_up = tokio::time::timeout(Duration::from_millis(50), first).await;
    assert!(given_up.is_err());
    let second = r.files.in_turn(Duration::from_millis(50), || ()).await;
    assert!(second.is_err(), "it began beside the first");
    go.send(()).expect("still working");
    r.files
        .in_turn(Duration::from_secs(10), || ())
        .await
        .expect("its turn");
}

#[test]
fn a_large_quiet_tree_is_removed() {
    let r = rig(1 << 30);
    // More folders and more files than a refilled one may make.
    for n in 0..12_000 {
        std::fs::create_dir_all(r.server.join(format!("d/{n}"))).expect("mkdir");
        std::fs::write(r.server.join(format!("d/f{n}")), "").expect("file");
    }
    r.files.remove_all("d").expect("removed");
    assert!(r.names("").is_empty());
}

#[test]
fn writers_that_wait_share_one_new_measurement() {
    let r = rig(MIB);
    r.files.check_room(1).expect("measured");
    std::thread::scope(|scope| {
        for _ in 0..16 {
            // Full, and something was just freed: each would have it measured again.
            scope.spawn(|| {
                r.files.freed();
                assert_error!(r.files.check_room(2 * MIB), FileError::DiskFull);
            });
        }
    });
    let scans = r.files.0.scans.load(Ordering::Relaxed);
    assert!(scans <= 3, "{scans} measurements");
}

#[test]
fn a_writer_measures_within_the_node_wide_limit() {
    let r = rig(MIB);
    let held: Vec<_> = (0..SCANS_AT_ONCE).map(|_| SCANS.take()).collect();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| r.files.check_room(1));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!writer.is_finished(), "it did not wait");
        drop(held);
        writer.join().expect("joined").expect("room");
    });
}

#[test]
fn config_files_are_patched_under_the_rules_of_the_layer() {
    let r = rig(MIB);
    let wanted = [("a".to_owned(), "b".to_owned())].into();
    r.write("real.properties", "keep=me\n");
    r.files
        .set_permissions("real.properties", 0o600)
        .expect("mode");
    symlink("real.properties", r.server.join("server.properties")).expect("link");
    r.files
        .set_properties("server.properties", &wanted)
        .expect("patched");
    // The link stays one, and the file keeps its mode.
    assert_eq!(r.read("real.properties"), "keep=me\na=b\n");
    let link = r.files.symlink_metadata("server.properties").expect("link");
    assert_eq!(link.kind, Kind::Symlink);
    assert_eq!(
        r.files.metadata("real.properties").expect("metadata").mode,
        0o600
    );
    r.mine("real.properties");

    let refused = |files: &Files| {
        let error = files.set_properties("new/x.properties", &wanted);
        error.expect_err("refused").downcast::<FileError>()
    };
    r.files.set_busy(true);
    assert!(matches!(refused(&r.files), Ok(FileError::Busy)));
    r.files.set_busy(false);
    r.files.set_limit(0);
    assert!(matches!(refused(&r.files), Ok(FileError::DiskFull)));
    assert_eq!(r.names(""), ["real.properties", "server.properties"]);
}

#[test]
fn config_edits_keep_to_the_busy_and_disk_rules() {
    let r = rig(64 * MIB);
    r.write("c.yml", "a: 1\n");
    let file = kurogane_proto::v1::ConfigFile {
        path: "c.yml".into(),
        parser: kurogane_proto::v1::ConfigParser::Yaml.into(),
        set: [("a".to_owned(), "2".to_owned())].into(),
        booleans: Vec::new(),
    };
    let refused = || {
        let error = r.files.configure(&file, &|| Ok(())).expect_err("refused");
        assert_eq!(r.read("c.yml"), "a: 1\n");
        error.downcast::<FileError>().expect("a file error")
    };
    r.files.set_busy(true);
    assert!(matches!(refused(), FileError::Busy));
    r.files.set_busy(false);
    let frozen = r.files.freeze();
    assert!(matches!(refused(), FileError::Busy));
    drop(frozen);
    r.files.set_limit(0);
    assert!(matches!(refused(), FileError::DiskFull));
    r.files.set_limit(64 * MIB);
    r.files.configure(&file, &|| Ok(())).expect("set");
    assert_eq!(r.read("c.yml"), "a: 2\n");
}

#[test]
fn what_dates_from_before_a_fence_changes_nothing_more() {
    let rig = rig(MIB);
    let how = WriteOptions {
        create: true,
        ..Default::default()
    };
    let old = rig.files.as_of(Moment::now());
    let writer = old.open_write("a", how).expect("open");
    let staged = old.stage().expect("stage");
    rig.files.fence();
    assert!(matches!(writer.write_at(0, b"x"), Err(FileError::Busy)));
    let committed = staged.commit("b", Replace::Never);
    assert!(matches!(committed, Err(FileError::Busy)));
    assert!(matches!(old.create_dir("c"), Err(FileError::Busy)));
    // One taken now can, and so can the server's own.
    let new = rig.files.as_of(Moment::now());
    new.create_dir("d").expect("mkdir");
    rig.files.create_dir("e").expect("mkdir");
    rig.untouched();
}
