//! File requests, archive jobs and transfers against the real daemon. Like the other
//! integration tests these need root and Docker.

// Each test binary uses its own part of the support code.
#[allow(dead_code)]
mod support;

use std::{
    ffi::OsStr,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use kurogane_proto::v1::{
    ArchiveFormat, Chunk, CompressFiles, CreateDirectory, Download, EmptyTrash, ExtractArchive,
    FileJobStatus, FileKind, FileOutcome, FileRequest, FileResponse, FileVersion, HashFiles,
    Install, ListDirectory, ListTrash, MeasurePaths, OpenTransfer, ReadFiles, RemoveFiles,
    RenameFile, RestoreTrash, ServerState, TransferEnd, TrashItem, Upload, chunk, command::Action,
    file_request::Operation, open_transfer::Direction, panel_message,
};
use sha2::{Digest, Sha256};
use support::{MIB, Rig, Transfer, new_id, spec};
use tokio::time::timeout;
use uuid::Uuid;

const LONG: Duration = Duration::from_secs(30);

fn list(path: &str) -> Operation {
    Operation::List(ListDirectory { path: path.into() })
}

fn mkdir(path: &str) -> Operation {
    Operation::CreateDirectory(CreateDirectory { path: path.into() })
}

fn rename(from: &str, to: &str) -> Operation {
    Operation::Rename(RenameFile {
        from: from.into(),
        to: to.into(),
    })
}

fn remove(paths: &[&str]) -> Operation {
    Operation::Remove(RemoveFiles {
        paths: paths.iter().map(|&p| p.to_owned()).collect(),
        trash: false,
    })
}

fn compress(names: &[&str], destination: &str, format: ArchiveFormat) -> Operation {
    Operation::Compress(CompressFiles {
        directory: String::new(),
        names: names.iter().map(|&n| n.to_owned()).collect(),
        destination: destination.into(),
        format: format.into(),
    })
}

fn extract(path: &str, destination: &str, format: ArchiveFormat) -> Operation {
    Operation::Extract(ExtractArchive {
        path: path.into(),
        destination: destination.into(),
        format: format.into(),
        folder: String::new(),
    })
}

fn download() -> Direction {
    Direction::Download(Download {})
}

fn upload(create_only: bool, expected: Option<&str>, size: Option<u64>) -> Direction {
    Direction::Upload(Upload {
        create_only,
        expected_version: expected.map(str::to_owned),
        size_bytes: size,
    })
}

async fn request(rig: &mut Rig, id: &str, server: Uuid, operation: Operation) -> FileResponse {
    rig.send(panel_message::Message::File(FileRequest {
        id: id.to_owned(),
        server_id: server.to_string(),
        operation: Some(operation),
    }));
    let key = id.to_owned();
    rig.wait("file response", 30, |rig| rig.responses.contains_key(&key))
        .await;
    rig.responses.remove(id).expect("response")
}

async fn ask(rig: &mut Rig, server: Uuid, operation: Operation) -> FileOutcome {
    let id = new_id().to_string();
    request(rig, &id, server, operation).await.outcome()
}

/// Waits for a job to end, and gives everything it reported.
async fn job_ended(rig: &mut Rig, id: &str, seconds: u64) -> Vec<FileJobStatus> {
    let of = |rig: &Rig| -> Vec<FileJobStatus> {
        rig.jobs
            .iter()
            .filter(|j| j.job_id == id)
            .cloned()
            .collect()
    };
    rig.wait("the end of a job", seconds, |rig| {
        of(rig).iter().any(|j| j.ended)
    })
    .await;
    of(rig)
}

async fn job(rig: &mut Rig, server: Uuid, operation: Operation) -> FileJobStatus {
    let id = new_id().to_string();
    let answer = request(rig, &id, server, operation).await;
    assert_eq!(answer.outcome(), FileOutcome::Ok, "{answer:?}");
    job_ended(rig, &id, 60).await.pop().expect("status")
}

async fn open(rig: &mut Rig, server: Uuid, path: &str, direction: Direction) -> Transfer {
    let id = new_id().to_string();
    rig.send(panel_message::Message::Transfer(OpenTransfer {
        id: id.clone(),
        server_id: server.to_string(),
        path: path.into(),
        direction: Some(direction),
    }));
    let transfer = timeout(LONG, rig.transfers.recv())
        .await
        .expect("a transfer in time")
        .expect("a transfer");
    assert_eq!(transfer.id, id);
    transfer
}

async fn next(transfer: &mut Transfer) -> Option<chunk::Chunk> {
    timeout(Duration::from_secs(90), transfer.inbound.message())
        .await
        .expect("a chunk in time")
        .ok()
        .flatten()
        .and_then(|c| c.chunk)
}

async fn end_of(transfer: &mut Transfer) -> TransferEnd {
    match next(transfer).await {
        Some(chunk::Chunk::End(end)) => end,
        other => panic!("not the end: {other:?}"),
    }
}

async fn give(transfer: &Transfer, chunk: chunk::Chunk) -> bool {
    let chunk = Chunk { chunk: Some(chunk) };
    transfer.out.send(Ok(chunk)).await.is_ok()
}

fn ok_end() -> chunk::Chunk {
    chunk::Chunk::End(TransferEnd {
        outcome: FileOutcome::Ok.into(),
        ..Default::default()
    })
}

/// The version and content of a file, or how it was refused.
async fn fetch(
    rig: &mut Rig,
    server: Uuid,
    path: &str,
) -> Result<(FileVersion, Vec<u8>), FileOutcome> {
    let mut transfer = open(rig, server, path, download()).await;
    let version = match next(&mut transfer).await {
        Some(chunk::Chunk::File(version)) => version,
        Some(chunk::Chunk::End(end)) => return Err(end.outcome()),
        other => panic!("{other:?}"),
    };
    let mut content = Vec::new();
    loop {
        match next(&mut transfer).await {
            Some(chunk::Chunk::Data(data)) => {
                assert!(data.len() <= 256 * 1024);
                content.extend(data);
            }
            Some(chunk::Chunk::End(end)) if end.outcome() == FileOutcome::Ok => break,
            Some(chunk::Chunk::End(end)) => return Err(end.outcome()),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(content.len() as u64, version.size_bytes);
    Ok((version, content))
}

/// Sends a whole file, unless the daemon refuses it first.
async fn store(
    rig: &mut Rig,
    server: Uuid,
    path: &str,
    content: &[u8],
    direction: Direction,
) -> TransferEnd {
    let mut transfer = open(rig, server, path, direction).await;
    for piece in content.chunks(256 * 1024) {
        if !give(&transfer, chunk::Chunk::Data(piece.to_vec())).await {
            break;
        }
    }
    give(&transfer, ok_end()).await;
    end_of(&mut transfer).await
}

/// A server with its directory, and the outside of it that nothing may reach.
async fn server(rig: &mut Rig, disk: u64) -> (Uuid, PathBuf) {
    let mut settings = spec("echo");
    settings.limits.as_mut().expect("limits").disk_bytes = disk;
    let id = rig.apply(&settings).await;
    assert_eq!(ask(rig, id, mkdir("made")).await, FileOutcome::Ok);
    assert_eq!(ask(rig, id, remove(&["made"])).await, FileOutcome::Ok);
    let dir = rig.server_dir(id);
    (id, dir)
}

fn canary(rig: &Rig) -> PathBuf {
    let outside = rig.data.join("outside");
    std::fs::create_dir(&outside).expect("mkdir");
    std::fs::write(outside.join("canary"), "safe").expect("canary");
    outside
}

fn untouched(outside: &Path) {
    let names: Vec<_> = std::fs::read_dir(outside)
        .expect("read")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(names, ["canary"]);
    let content = std::fs::read_to_string(outside.join("canary")).expect("canary");
    assert_eq!(content, "safe");
}

fn staged(rig: &Rig, server: Uuid) -> usize {
    let staging = rig.data.join("servers/.staging").join(server.to_string());
    std::fs::read_dir(staging).map_or(0, Iterator::count)
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_answer_every_outcome() {
    let mut rig = Rig::new("files-requests").await;
    let (id, dir) = server(&mut rig, 100 * MIB).await;
    let outside = canary(&rig);

    assert_eq!(
        ask(&mut rig, id, mkdir("world")).await,
        FileOutcome::Ok,
        "mkdir"
    );
    let owner = std::fs::metadata(dir.join("world"))
        .expect("metadata")
        .uid();
    assert_eq!(owner, 988);
    std::fs::write(dir.join("world/level.dat"), "level").expect("write");
    symlink("world", dir.join("to-world")).expect("link");
    symlink(&outside, dir.join("out")).expect("link");
    symlink("missing", dir.join("broken")).expect("link");
    std::fs::write(dir.join(OsStr::from_bytes(b"bad\xff")), "x").expect("write");

    let listed = request(&mut rig, &new_id().to_string(), id, list("")).await;
    assert_eq!(listed.outcome(), FileOutcome::Ok);
    assert!(!listed.truncated);
    let mut entries: Vec<_> = listed
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.kind(), e.target_kind()))
        .collect();
    entries.sort_by_key(|e| e.0);
    assert_eq!(
        entries,
        [
            ("bad\u{fffd}", FileKind::Other, FileKind::Unspecified),
            ("broken", FileKind::Symlink, FileKind::Unspecified),
            ("out", FileKind::Symlink, FileKind::Unspecified),
            ("to-world", FileKind::Symlink, FileKind::Directory),
            ("world", FileKind::Directory, FileKind::Unspecified),
        ]
    );
    let through = request(&mut rig, &new_id().to_string(), id, list("to-world")).await;
    assert_eq!(through.entries.len(), 1);
    assert_eq!(through.entries[0].size_bytes, 5);
    assert!(through.entries[0].modified_at_ms > 1_700_000_000_000);

    for (operation, wanted) in [
        (list("none"), FileOutcome::NotFound),
        (list("out"), FileOutcome::NotFound),
        (list("world/level.dat"), FileOutcome::WrongKind),
        (list("/etc"), FileOutcome::Invalid),
        (list("../.."), FileOutcome::Invalid),
        (mkdir("world"), FileOutcome::Exists),
        (mkdir("none/x"), FileOutcome::NotFound),
        (mkdir("out/x"), FileOutcome::NotFound),
        (mkdir(""), FileOutcome::Invalid),
        (mkdir("a\0b"), FileOutcome::Invalid),
        (rename("world", "broken"), FileOutcome::Exists),
        (rename("world", "to-world/in"), FileOutcome::Invalid),
        (rename("none", "x"), FileOutcome::NotFound),
        (rename("out/canary", "stolen"), FileOutcome::NotFound),
        (rename("world/level.dat", "out/in"), FileOutcome::NotFound),
        (rename("", "x"), FileOutcome::Invalid),
        // Outside the server there is nothing, so there is nothing to remove.
        (remove(&["out/canary"]), FileOutcome::Ok),
        (remove(&[]), FileOutcome::Invalid),
        (remove(&[""]), FileOutcome::Invalid),
        (remove(&["../outside"]), FileOutcome::Invalid),
    ] {
        let name = format!("{operation:?}");
        assert_eq!(ask(&mut rig, id, operation).await, wanted, "{name}");
    }
    untouched(&outside);
    // Links are removed and renamed themselves.
    assert_eq!(
        ask(&mut rig, id, rename("out", "moved")).await,
        FileOutcome::Ok
    );
    assert_eq!(
        ask(
            &mut rig,
            id,
            remove(&["moved", "to-world", "broken", "gone"])
        )
        .await,
        FileOutcome::Ok
    );
    assert!(dir.join("world/level.dat").exists());
    untouched(&outside);
    assert_eq!(
        ask(&mut rig, new_id(), list("")).await,
        FileOutcome::UnknownServer
    );

    std::fs::create_dir(dir.join("many")).expect("mkdir");
    for n in 0..10_001 {
        std::fs::File::create(dir.join(format!("many/{n}"))).expect("file");
    }
    let many = request(&mut rig, &new_id().to_string(), id, list("many")).await;
    assert_eq!(
        (many.outcome(), many.entries.len()),
        (FileOutcome::Ok, 10_000)
    );
    assert!(many.truncated);

    // While an install runs the files are read, and not changed.
    let mut slow = spec("echo");
    slow.install.as_mut().expect("install").script =
        "cd /mnt/server; echo started > marker; sleep 8".into();
    let busy = rig.apply(&slow).await;
    rig.accept(busy, Action::Install(Install {})).await;
    rig.state(busy, ServerState::Installing, 30).await;
    for _ in 0..300 {
        if rig.server_dir(busy).join("marker").exists() {
            break;
        }
        rig.pause(Duration::from_millis(100)).await;
    }
    assert_eq!(ask(&mut rig, busy, list("")).await, FileOutcome::Ok);
    let (_, content) = fetch(&mut rig, busy, "marker").await.expect("read");
    assert_eq!(content, b"started\n");
    for operation in [
        mkdir("x"),
        rename("marker", "x"),
        remove(&["marker"]),
        compress(&["marker"], "a.zip", ArchiveFormat::Zip),
        extract("marker", "", ArchiveFormat::Zip),
    ] {
        let name = format!("{operation:?}");
        assert_eq!(
            ask(&mut rig, busy, operation).await,
            FileOutcome::Busy,
            "{name}"
        );
    }
    let refused = store(&mut rig, busy, "x", b"x", upload(false, None, None)).await;
    assert_eq!(refused.outcome(), FileOutcome::Busy);
    rig.state(busy, ServerState::Offline, 30).await;
    assert_eq!(ask(&mut rig, busy, mkdir("x")).await, FileOutcome::Ok);
    rig.delete(busy).await;
    assert_eq!(
        ask(&mut rig, busy, list("")).await,
        FileOutcome::UnknownServer
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn transfers_move_files_whole_or_not_at_all() {
    let mut rig = Rig::new("files-transfers").await;
    let (id, dir) = server(&mut rig, 100 * MIB).await;
    let outside = canary(&rig);
    let content: Vec<u8> = (0..3_000_000_u32).map(|n| (n % 251) as u8).collect();

    let end = store(
        &mut rig,
        id,
        "a/b/file",
        &content,
        upload(false, None, None),
    )
    .await;
    assert_eq!(end.outcome(), FileOutcome::Ok, "{end:?}");
    let placed = end.file.expect("version");
    assert_eq!(placed.size_bytes, content.len() as u64);
    let (version, got) = fetch(&mut rig, id, "a/b/file").await.expect("download");
    assert!(got == content);
    assert_eq!(version, placed);
    let data = std::fs::metadata(dir.join("a/b/file")).expect("metadata");
    assert_eq!((data.uid(), data.mode() & 0o7777), (988, 0o644));

    let end = store(&mut rig, id, "empty", b"", upload(true, None, Some(0))).await;
    assert_eq!(end.outcome(), FileOutcome::Ok);
    assert_eq!(fetch(&mut rig, id, "empty").await.expect("empty").1, b"");

    symlink(&outside, dir.join("out")).expect("link");
    symlink(outside.join("canary"), dir.join("canary")).expect("link");
    symlink("/etc/shadow", dir.join("shadow")).expect("link");
    let made = std::process::Command::new("mkfifo")
        .arg(dir.join("pipe"))
        .status();
    assert!(made.expect("mkfifo").success());
    for (path, wanted) in [
        ("none", FileOutcome::NotFound),
        ("a", FileOutcome::WrongKind),
        ("", FileOutcome::WrongKind),
        ("pipe", FileOutcome::WrongKind),
        ("canary", FileOutcome::NotFound),
        ("out/canary", FileOutcome::NotFound),
        ("shadow", FileOutcome::NotFound),
        ("../outside/canary", FileOutcome::Invalid),
        ("/etc/passwd", FileOutcome::Invalid),
    ] {
        assert_eq!(
            fetch(&mut rig, id, path).await.map(drop),
            Err(wanted),
            "{path}"
        );
    }
    let current = version.version.clone();
    for (path, direction, wanted) in [
        ("a/b/file", upload(true, None, None), FileOutcome::Exists),
        (
            "a/b/file",
            upload(false, Some("1-2"), None),
            FileOutcome::Changed,
        ),
        (
            "none",
            upload(false, Some(&current), None),
            FileOutcome::Changed,
        ),
        ("canary", upload(true, None, None), FileOutcome::Exists),
        ("a", upload(false, None, None), FileOutcome::WrongKind),
        ("pipe", upload(false, None, None), FileOutcome::WrongKind),
        ("canary", upload(false, None, None), FileOutcome::NotFound),
        ("out/new", upload(false, None, None), FileOutcome::NotFound),
        ("shadow", upload(false, None, None), FileOutcome::NotFound),
        ("../x", upload(false, None, None), FileOutcome::Invalid),
        (
            "big",
            upload(false, None, Some(200 * MIB)),
            FileOutcome::DiskFull,
        ),
    ] {
        let end = store(&mut rig, id, path, b"new", direction).await;
        assert_eq!(end.outcome(), wanted, "{path}: {end:?}");
    }
    untouched(&outside);
    // A size that was not named is stopped as it arrives.
    let large = vec![7; 120 * MIB as usize];
    let end = store(&mut rig, id, "a/b/file", &large, upload(false, None, None)).await;
    assert_eq!(end.outcome(), FileOutcome::DiskFull);
    assert!(std::fs::read(dir.join("a/b/file")).expect("read") == content);
    assert_eq!(staged(&rig, id), 0);

    // Replaced only if it is still that version when it is put in place.
    let end = store(
        &mut rig,
        id,
        "a/b/file",
        b"two",
        upload(false, Some(&current), None),
    )
    .await;
    assert_eq!(end.outcome(), FileOutcome::Ok);
    let current = end.file.expect("version").version;
    let mut transfer = open(
        &mut rig,
        id,
        "a/b/file",
        upload(false, Some(&current), None),
    )
    .await;
    assert!(give(&transfer, chunk::Chunk::Data(b"three".to_vec())).await);
    rig.pause(Duration::from_millis(500)).await;
    assert_eq!(staged(&rig, id), 1);
    std::fs::write(dir.join("a/b/file"), "the game's").expect("write");
    give(&transfer, ok_end()).await;
    assert_eq!(end_of(&mut transfer).await.outcome(), FileOutcome::Changed);
    assert_eq!(
        std::fs::read(dir.join("a/b/file")).expect("read"),
        b"the game's"
    );

    // Cut off: by the stream ending, by the panel saying so, and by the daemon dying.
    for how in ["dropped", "refused"] {
        let transfer = open(&mut rig, id, "a/b/file", upload(false, None, None)).await;
        assert!(give(&transfer, chunk::Chunk::Data(vec![1; 100_000])).await);
        if how == "refused" {
            let end = TransferEnd {
                outcome: FileOutcome::Failed.into(),
                ..Default::default()
            };
            assert!(give(&transfer, chunk::Chunk::End(end)).await);
        }
        drop(transfer);
        rig.pause(Duration::from_secs(1)).await;
        assert_eq!(staged(&rig, id), 0, "{how}");
    }
    let transfer = open(&mut rig, id, "a/b/file", upload(false, None, None)).await;
    assert!(give(&transfer, chunk::Chunk::Data(vec![1; 100_000])).await);
    rig.pause(Duration::from_millis(500)).await;
    assert_eq!(staged(&rig, id), 1);
    rig.kill_daemon();
    rig.start_daemon().await;
    assert_eq!(staged(&rig, id), 0);
    assert_eq!(
        std::fs::read(dir.join("a/b/file")).expect("read"),
        b"the game's"
    );

    // Silence.
    let mut silent = open(&mut rig, id, "a/b/file", upload(false, None, None)).await;
    assert!(give(&silent, chunk::Chunk::Data(vec![1; 1000])).await);
    let started = tokio::time::Instant::now();
    assert!(next(&mut silent).await.is_none());
    let waited = started.elapsed();
    assert!(
        (Duration::from_secs(55)..Duration::from_secs(75)).contains(&waited),
        "{waited:?}"
    );
    assert_eq!(staged(&rig, id), 0);
    assert_eq!(
        std::fs::read(dir.join("a/b/file")).expect("read"),
        b"the game's"
    );
    assert_eq!(
        fetch(&mut rig, new_id(), "x").await.map(drop),
        Err(FileOutcome::UnknownServer)
    );
    untouched(&outside);
}

#[tokio::test(flavor = "multi_thread")]
async fn archives_are_jobs() {
    let mut rig = Rig::new("files-jobs").await;
    let (id, dir) = server(&mut rig, 6 * 1024 * MIB).await;
    std::fs::create_dir(dir.join("world")).expect("mkdir");
    std::fs::write(dir.join("world/level.dat"), "level").expect("write");
    std::fs::set_permissions(dir.join("world"), PermissionsExt::from_mode(0o755)).expect("mode");
    symlink("world", dir.join("shortcut")).expect("link");

    for (format, name) in [
        (ArchiveFormat::Zip, "a.zip"),
        (ArchiveFormat::TarGz, "a.tar.gz"),
        (ArchiveFormat::Tar, "a.tar"),
    ] {
        let done = job(&mut rig, id, compress(&["world"], name, format)).await;
        assert_eq!((done.progress, done.error.as_str()), (100, ""));
        let into = format!("out-{name}");
        let done = job(&mut rig, id, extract(name, &into, format)).await;
        assert_eq!(done.error, "");
        let level = std::fs::read_to_string(dir.join(into).join("world/level.dat"));
        assert_eq!(level.expect("level"), "level");
    }
    for (operation, wanted) in [
        (
            compress(&["world"], "a.zip", ArchiveFormat::Zip),
            FileOutcome::Exists,
        ),
        (
            compress(&["world"], "shortcut/b.zip", ArchiveFormat::Zip),
            FileOutcome::Invalid,
        ),
        (
            compress(&["none"], "b.zip", ArchiveFormat::Zip),
            FileOutcome::NotFound,
        ),
        (
            extract("none.zip", "", ArchiveFormat::Zip),
            FileOutcome::NotFound,
        ),
        (
            extract("world", "", ArchiveFormat::Zip),
            FileOutcome::WrongKind,
        ),
    ] {
        let name = format!("{operation:?}");
        assert_eq!(ask(&mut rig, id, operation).await, wanted, "{name}");
    }
    assert!(!dir.join("world/b.zip").exists());
    // A hostile archive fails its job.
    std::fs::write(dir.join("bad.zip"), "not a zip file at all, only text").expect("write");
    let done = job(&mut rig, id, extract("bad.zip", "", ArchiveFormat::Zip)).await;
    assert!(done.error.contains("not a zip file"), "{done:?}");

    // Long enough to be watched: 3 GiB of nothing, which takes no disk.
    let big = std::fs::File::create(dir.join("big")).expect("big");
    big.set_len(3 * 1024 * MIB).expect("hole");
    let first = new_id().to_string();
    let zip = || compress(&["big"], "big.zip", ArchiveFormat::Zip);
    let answer = request(&mut rig, &first, id, zip()).await;
    assert_eq!(answer.outcome(), FileOutcome::Ok, "{answer:?}");
    // Repeated, it is not begun again; another has to wait.
    let repeated = request(&mut rig, &first, id, zip()).await;
    assert_eq!(repeated.outcome(), FileOutcome::Ok);
    assert_eq!(ask(&mut rig, id, zip()).await, FileOutcome::Busy);
    // Nothing else waits for the job.
    assert_eq!(ask(&mut rig, id, list("")).await, FileOutcome::Ok);
    rig.wait("progress", 60, |rig| {
        rig.jobs.iter().any(|j| j.job_id == first && j.progress > 0)
    })
    .await;
    assert!(!dir.join("big.zip").exists());

    // A restart cuts it short, and Hello says so.
    rig.stop_daemon();
    let hellos = rig.hellos.len();
    rig.start_daemon().await;
    let jobs = &rig.hellos[hellos].file_jobs;
    let cut = jobs.iter().find(|j| j.job_id == first).expect("listed");
    assert!(cut.ended && !cut.error.is_empty(), "{cut:?}");
    assert_eq!(jobs.len(), 8);
    assert!(!dir.join("big.zip").exists());
    assert_eq!(staged(&rig, id), 0);
    // The same ID stays used.
    assert_eq!(
        request(&mut rig, &first, id, zip()).await.outcome(),
        FileOutcome::Ok
    );
    assert!(!dir.join("big.zip").exists());

    // A delete ends it.
    let second = new_id().to_string();
    let answer = request(&mut rig, &second, id, zip()).await;
    assert_eq!(answer.outcome(), FileOutcome::Ok, "{answer:?}");
    rig.delete(id).await;
    let ended = job_ended(&mut rig, &second, 30)
        .await
        .pop()
        .expect("status");
    assert!(ended.ended && !ended.error.is_empty(), "{ended:?}");
    assert!(!rig.server_dir(id).exists());
    assert!(
        !rig.data
            .join("servers/.staging")
            .join(id.to_string())
            .exists()
    );
}

fn peak_kib(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).expect("status");
    let line = status.lines().find(|l| l.starts_with("VmHWM:"));
    let kib = line.and_then(|l| l.split_whitespace().nth(1));
    kib.expect("VmHWM").parse().expect("number")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panel_that_asks_without_reading_costs_bounded_memory() {
    const REQUESTS: usize = 600;
    let mut rig = Rig::new("files-deaf").await;
    let (id, dir) = server(&mut rig, 500 * MIB).await;
    std::fs::create_dir(dir.join("many")).expect("mkdir");
    // Long names, so that one listing is over 2 MiB.
    for n in 0..10_000 {
        std::fs::File::create(dir.join(format!("many/{n:0>220}"))).expect("file");
    }
    let pid = rig.daemon_pid();
    let one = request(&mut rig, &new_id().to_string(), id, list("many")).await;
    assert_eq!(one.entries.len(), 10_000);
    let before = peak_kib(pid);

    rig.deafen(true);
    for n in 0..REQUESTS {
        rig.send(panel_message::Message::File(FileRequest {
            id: format!("flood-{n}"),
            server_id: id.to_string(),
            operation: Some(list("many")),
        }));
    }
    // Long enough for heartbeats and for everything that can be built to be built.
    tokio::time::sleep(Duration::from_secs(25)).await;
    let command = new_id().to_string();
    rig.send_command(&command, new_id(), Action::Input("x".into()));
    tokio::time::sleep(Duration::from_secs(2)).await;
    let after = peak_kib(pid);
    println!("daemon peak memory {before} KiB before, {after} KiB with {REQUESTS} listings asked");
    // Unbounded, the replies alone would take over 1 GiB.
    assert!(after < 200 * 1024, "{after} KiB");

    let heartbeats = rig.heartbeats.len();
    rig.deafen(false);
    let listed = |rig: &Rig| {
        let full = |r: &&FileResponse| r.outcome() == FileOutcome::Ok;
        rig.responses.values().filter(full).count()
    };
    rig.wait("the command result", 30, |rig| {
        rig.results.contains_key(&command)
    })
    .await;
    // It did not wait behind the listings, and neither did the heartbeats.
    let ahead = listed(&rig);
    assert!(ahead <= 5, "{ahead} listings came first");
    assert!(rig.heartbeats.len() > heartbeats);
    // Then the replies arrive: the listings that were held, and refusals for the rest.
    rig.wait("the last listing", 60, |rig| listed(rig) >= 64)
        .await;
    rig.pause(Duration::from_secs(2)).await;
    let refused = rig
        .responses
        .values()
        .filter(|r| r.outcome() == FileOutcome::Busy)
        .count();
    println!("{} listed, {refused} refused", listed(&rig));
    assert!(refused > 0);
    assert!(listed(&rig) < 120);
    let after_flood = ask(&mut rig, id, list("")).await;
    assert_eq!(after_flood, FileOutcome::Ok);
}

#[tokio::test(flavor = "multi_thread")]
async fn packing_a_hostile_tree_costs_bounded_memory() {
    let mut rig = Rig::new("files-names").await;
    let (id, dir) = server(&mut rig, 4 * 1024 * MIB).await;
    // Twelve directories of 250 bytes, and in the last one 60,000 names of 250 bytes: every
    // path is over 3 KiB, about 200 MiB of them together.
    let mut deep = dir.join("deep");
    for _ in 0..12 {
        deep.push("d".repeat(250));
    }
    std::fs::create_dir_all(&deep).expect("mkdir");
    for n in 0..60_000 {
        std::fs::File::create(deep.join(format!("{n:0>250}"))).expect("file");
    }
    let pid = rig.daemon_pid();
    let before = peak_kib(pid);
    let done = job(
        &mut rig,
        id,
        compress(&["deep"], "a.zip", ArchiveFormat::Zip),
    )
    .await;
    let after = peak_kib(pid);
    println!("daemon peak memory {before} KiB before, {after} KiB after");
    assert!(done.error.contains("too many files"), "{done:?}");
    assert!(!dir.join("a.zip").exists());
    assert!(after < 250 * 1024, "{after} KiB");

    // Just under the cap, where the zip writer holds every name too.
    for n in 18_000..60_000 {
        std::fs::remove_file(deep.join(format!("{n:0>250}"))).expect("remove");
    }
    let done = job(
        &mut rig,
        id,
        compress(&["deep"], "a.zip", ArchiveFormat::Zip),
    )
    .await;
    assert_eq!(done.error, "");
    let packed = peak_kib(pid);
    println!("daemon peak memory {packed} KiB after packing 18,000 such files");
    assert!(packed < 300 * 1024, "{packed} KiB");
}

/// Has the running "game" make folders in `d` as fast as it can, from `writers` processes.
async fn flood(rig: &mut Rig, id: Uuid, writers: u32) {
    let one =
        r#"perl -e 'mkdir "d"; for (;;) { mkdir "d"; mkdir "d/$$-" . $n++ }' >/dev/null 2>&1 &"#;
    for _ in 0..writers {
        rig.input(id, one).await;
    }
    rig.pause(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_keeps_refilling_a_folder_cannot_hold_on_to_it() {
    let mut rig = Rig::new("files-refill").await;
    let mut settings = spec("echo");
    let limits = settings.limits.as_mut().expect("limits");
    // Docker refuses more processors than the machine has. One writer for each: with more, the
    // limit pauses them all at once, and the folder can be removed in that pause.
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let cpus = u32::try_from(cpus.min(8)).expect("at most 8");
    (limits.disk_bytes, limits.cpu_percent) = (4 * 1024 * MIB, cpus * 100);
    let id = rig.running(&settings).await;
    flood(&mut rig, id, cpus).await;
    let started = tokio::time::Instant::now();
    assert_eq!(ask(&mut rig, id, remove(&["d"])).await, FileOutcome::Busy);
    let took = started.elapsed();
    println!("given up after {took:?}");
    // Before the panel stops waiting for the answer.
    assert!(took < Duration::from_secs(9), "{took:?}");

    // And a delete of the server does not wait for a removal that goes on.
    rig.send(panel_message::Message::File(FileRequest {
        id: "during-delete".into(),
        server_id: id.to_string(),
        operation: Some(remove(&["d"])),
    }));
    rig.delete(id).await;
    assert!(!rig.server_dir(id).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn hello_after_many_quick_jobs_tells_of_the_latest() {
    let mut rig = Rig::new("files-history").await;
    let (id, dir) = server(&mut rig, 500 * MIB).await;
    std::fs::write(dir.join("f"), "x").expect("write");
    let done = job(&mut rig, id, compress(&["f"], "a.zip", ArchiveFormat::Zip)).await;
    assert_eq!(done.error, "");
    let mut ids = Vec::new();
    for _ in 0..30 {
        let next = job(&mut rig, id, extract("a.zip", "out", ArchiveFormat::Zip)).await;
        assert_eq!(next.error, "");
        ids.push(next.job_id);
    }
    std::fs::remove_file(dir.join("out/f")).expect("remove");
    for restart in [false, true] {
        rig.stop_daemon();
        let hellos = rig.hellos.len();
        rig.start_daemon().await;
        let mut listed: Vec<_> = rig.hellos[hellos]
            .file_jobs
            .iter()
            .map(|j| j.job_id.clone())
            .collect();
        listed.sort();
        let mut latest = ids[22..].to_vec();
        latest.sort();
        assert_eq!(listed, latest, "after restart {restart}");
        // One that is no longer listed still does not begin again.
        let again = extract("a.zip", "out", ArchiveFormat::Zip);
        let answer = request(&mut rig, &ids[0], id, again).await;
        assert_eq!(answer.outcome(), FileOutcome::Ok);
        rig.pause(Duration::from_secs(1)).await;
        assert!(!dir.join("out/f").exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_works_on_4_archives_at_once() {
    let mut rig = Rig::new("files-queue").await;
    let mut servers = Vec::new();
    for _ in 0..7 {
        let (id, dir) = server(&mut rig, 4096 * MIB).await;
        let big = std::fs::File::create(dir.join("big")).expect("big");
        big.set_len(3 * 1024 * MIB).expect("hole");
        servers.push(id);
    }
    let zip = || compress(&["big"], "big.zip", ArchiveFormat::Zip);
    let mut jobs = Vec::new();
    for &id in &servers {
        let job = new_id().to_string();
        let answer = request(&mut rig, &job, id, zip()).await;
        assert_eq!(answer.outcome(), FileOutcome::Ok, "{answer:?}");
        jobs.push(job);
    }
    let working = |rig: &Rig| -> Vec<bool> {
        let at_work = |&id: &Uuid| staged(rig, id) == 1;
        servers.iter().map(at_work).collect()
    };
    rig.pause(Duration::from_secs(3)).await;
    assert_eq!(working(&rig), [true, true, true, true, false, false, false]);

    // The same server, however its ID is written.
    let other = new_id().to_string();
    rig.send(panel_message::Message::File(FileRequest {
        id: other.clone(),
        server_id: servers[0].simple().to_string().to_uppercase(),
        operation: Some(compress(&["big"], "other.zip", ArchiveFormat::Zip)),
    }));
    rig.wait("an answer", 30, |rig| rig.responses.contains_key(&other))
        .await;
    assert_eq!(rig.responses[&other].outcome(), FileOutcome::Busy);

    // A delete ends a job that waits, and one that runs makes room for the next.
    rig.delete(servers[4]).await;
    let ended = job_ended(&mut rig, &jobs[4], 30).await.pop().expect("end");
    assert!(!ended.error.is_empty(), "{ended:?}");
    rig.delete(servers[0]).await;
    rig.wait("the next job", 30, |rig| working(rig)[5]).await;
    assert!(!working(&rig)[6]);

    // A restart ends those that run and the one that waits, and Hello says so.
    rig.stop_daemon();
    let hellos = rig.hellos.len();
    rig.start_daemon().await;
    for n in [1, 2, 3, 5, 6] {
        let listed = &rig.hellos[hellos].file_jobs;
        let job = listed.iter().find(|j| j.job_id == jobs[n]).expect("listed");
        assert!(job.ended && !job.error.is_empty(), "{n}: {job:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn surplus_transfers_do_not_fill_the_log() {
    let mut rig = Rig::new("files-surplus").await;
    let (id, _) = server(&mut rig, 100 * MIB).await;
    let mut held = Vec::new();
    for n in 0..32 {
        held.push(open(&mut rig, id, &format!("f{n}"), upload(false, None, None)).await);
    }
    for _ in 0..50 {
        rig.send(panel_message::Message::Transfer(OpenTransfer {
            id: new_id().to_string(),
            server_id: id.to_string(),
            path: "more".into(),
            direction: Some(upload(false, None, None)),
        }));
    }
    rig.pause(Duration::from_secs(2)).await;
    assert!(rig.transfers.try_recv().is_err(), "a 33rd was opened");
    assert_eq!(rig.log().matches("too many transfers").count(), 0);
}

/// A game server swaps a directory for a link out of its own, over and over, while the
/// panel works in it.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_swapped_in_mid_operation_leads_nowhere_outside() {
    let mut rig = Rig::new("files-swap").await;
    let (id, dir) = server(&mut rig, 500 * MIB).await;
    let outside = canary(&rig);
    let stop = Arc::new(AtomicBool::new(false));
    let flipper = std::thread::spawn({
        let (stop, outside) = (stop.clone(), outside.clone());
        let (d, other, spare) = (dir.join("d"), dir.join("other"), dir.join("spare"));
        move || {
            while !stop.load(Ordering::Relaxed) {
                let _ = symlink(&outside, &other);
                let _ = std::fs::rename(&d, &spare);
                let _ = std::fs::rename(&other, &d);
                let _ = std::fs::rename(&spare, &other);
            }
        }
    });
    for _ in 0..100 {
        ask(&mut rig, id, mkdir("d")).await;
        store(
            &mut rig,
            id,
            "d/canary",
            b"inside",
            upload(false, None, None),
        )
        .await;
        if let Ok((_, content)) = fetch(&mut rig, id, "d/canary").await {
            assert_ne!(content, b"safe", "read outside the server");
        }
        let listed = request(&mut rig, &new_id().to_string(), id, list("d")).await;
        for entry in listed.entries {
            assert!(
                entry.size_bytes != 4 || entry.name != "canary",
                "listed outside"
            );
        }
        ask(&mut rig, id, mkdir("d/made")).await;
        ask(&mut rig, id, rename("d/canary", "d/renamed")).await;
        job_or_refusal(&mut rig, id, compress(&["d"], "d.zip", ArchiveFormat::Zip)).await;
        job_or_refusal(&mut rig, id, extract("d.zip", "d", ArchiveFormat::Zip)).await;
        ask(&mut rig, id, remove(&["d/canary", "d.zip"])).await;
        ask(&mut rig, id, remove(&["d"])).await;
    }
    stop.store(true, Ordering::Relaxed);
    flipper.join().expect("joined");
    untouched(&outside);
}

async fn job_or_refusal(rig: &mut Rig, server: Uuid, operation: Operation) {
    let id = new_id().to_string();
    if request(rig, &id, server, operation).await.outcome() == FileOutcome::Ok {
        job_ended(rig, &id, 60).await;
    }
}

/// 5 GiB each way. Run it on its own, with the daemon built as it ships:
/// `cargo test --release -p akagane --test files -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "moves 10 GiB"]
async fn five_gigabytes_each_way() {
    const PIECE: usize = 256 * 1024;
    const SIZE: u64 = 5 * 1024 * MIB;
    let mut rig = Rig::new("files-large").await;
    let (id, _) = server(&mut rig, 12 * 1024 * MIB).await;
    let pid = rig.daemon_pid();
    let before = peak_kib(pid);

    let started = tokio::time::Instant::now();
    let mut transfer = open(&mut rig, id, "large", upload(true, None, Some(SIZE))).await;
    let mut sent = Sha256::new();
    let mut piece = vec![0_u8; PIECE];
    getrandom::fill(&mut piece).expect("randomness");
    for n in 0..SIZE / PIECE as u64 {
        piece[..8].copy_from_slice(&n.to_le_bytes());
        sent.update(&piece);
        assert!(give(&transfer, chunk::Chunk::Data(piece.clone())).await);
    }
    give(&transfer, ok_end()).await;
    let end = end_of(&mut transfer).await;
    assert_eq!(end.outcome(), FileOutcome::Ok, "{end:?}");
    assert_eq!(end.file.expect("version").size_bytes, SIZE);
    let up = started.elapsed();

    let started = tokio::time::Instant::now();
    let mut transfer = open(&mut rig, id, "large", download()).await;
    let Some(chunk::Chunk::File(version)) = next(&mut transfer).await else {
        panic!("no version");
    };
    assert_eq!(version.size_bytes, SIZE);
    let (mut received, mut length) = (Sha256::new(), 0_u64);
    loop {
        match next(&mut transfer).await {
            Some(chunk::Chunk::Data(data)) => {
                length += data.len() as u64;
                received.update(&data);
            }
            Some(chunk::Chunk::End(end)) => {
                assert_eq!(end.outcome(), FileOutcome::Ok);
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(length, SIZE);
    assert_eq!(sent.finalize(), received.finalize());
    let after = peak_kib(pid);
    println!(
        "5 GiB up in {up:?}, down in {:?}; daemon peak memory {before} KiB before, {after} KiB after",
        started.elapsed()
    );
    assert!(after < 200 * 1024, "{after} KiB");
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_read_hashed_and_measured() {
    let mut rig = Rig::new("files-look").await;
    let (id, dir) = server(&mut rig, 100 * MIB).await;
    std::fs::create_dir(dir.join("mods")).expect("mkdir");
    std::fs::write(dir.join("mods/a.jar"), b"abc").expect("write");
    std::fs::write(dir.join("big"), vec![7; 2 * MIB as usize]).expect("write");

    let read = Operation::Read(ReadFiles {
        paths: vec!["mods/a.jar".into(), "none".into(), "big".into()],
        max_bytes: u32::MAX,
        tail: true,
    });
    let answer = request(&mut rig, &new_id().to_string(), id, read).await;
    assert_eq!(answer.outcome(), FileOutcome::Ok, "{answer:?}");
    let sizes: Vec<_> = answer
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.data.len(), f.size_bytes))
        .collect();
    assert_eq!(
        sizes,
        [("mods/a.jar", 3, 3), ("big", MIB as usize, 2 * MIB)]
    );

    let hash = Operation::Hash(HashFiles {
        directory: "mods".into(),
        known: Vec::new(),
    });
    let answer = request(&mut rig, &new_id().to_string(), id, hash).await;
    assert_eq!(answer.outcome(), FileOutcome::Ok, "{answer:?}");
    assert_eq!(answer.hashes.len(), 1);
    assert_eq!(answer.hashes[0].sha256, Sha256::digest(b"abc").to_vec());

    let measure = Operation::Measure(MeasurePaths {
        paths: vec!["mods".into(), "none".into(), String::new()],
    });
    let answer = request(&mut rig, &new_id().to_string(), id, measure).await;
    assert_eq!(answer.outcome(), FileOutcome::Ok, "{answer:?}");
    let sizes: Vec<_> = answer
        .sizes
        .iter()
        .map(|s| (s.path.as_str(), s.size_bytes))
        .collect();
    assert_eq!(sizes, [("mods", 3), ("", 2 * MIB + 3)]);
}

fn trashed(paths: &[&str]) -> Operation {
    Operation::Remove(RemoveFiles {
        paths: paths.iter().map(|&p| p.to_owned()).collect(),
        trash: true,
    })
}

async fn trash_of(rig: &mut Rig, server: Uuid) -> Vec<TrashItem> {
    let operation = Operation::ListTrash(ListTrash {});
    let answer = request(rig, &new_id().to_string(), server, operation).await;
    assert_eq!(answer.outcome(), FileOutcome::Ok, "{answer:?}");
    answer.trash
}

#[tokio::test(flavor = "multi_thread")]
async fn the_trash_keeps_counts_and_expires() {
    let mut rig = Rig::new("files-trash").await;
    let (id, dir) = server(&mut rig, 8 * MIB).await;
    std::fs::create_dir(dir.join("world")).expect("mkdir");
    std::fs::write(dir.join("world/big"), vec![1; 6 * MIB as usize]).expect("write");

    assert_eq!(
        ask(&mut rig, id, trashed(&["world"])).await,
        FileOutcome::Ok
    );
    assert!(!dir.join("world").exists());
    let listed = trash_of(&mut rig, id).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].path, "world");
    assert_eq!(listed[0].size_bytes, 6 * MIB);

    // It is there after a restart, and an install leaves it.
    rig.stop_daemon();
    rig.start_daemon().await;
    // It takes its room until it is emptied.
    let three = vec![2; 3 * MIB as usize];
    let refused = store(&mut rig, id, "new", &three, upload(false, None, None)).await;
    assert_eq!(refused.outcome(), FileOutcome::DiskFull);
    rig.accept(id, Action::Install(Install {})).await;
    rig.state(id, ServerState::Installing, 60).await;
    rig.state(id, ServerState::Offline, 60).await;
    assert_eq!(trash_of(&mut rig, id).await, listed);

    let restore = Operation::RestoreTrash(RestoreTrash {
        ids: vec![listed[0].id.clone()],
    });
    std::fs::create_dir(dir.join("world")).expect("mkdir");
    assert_eq!(
        ask(&mut rig, id, restore.clone()).await,
        FileOutcome::Exists
    );
    std::fs::remove_dir(dir.join("world")).expect("rmdir");
    assert_eq!(ask(&mut rig, id, restore).await, FileOutcome::Ok);
    assert!(dir.join("world/big").exists());
    assert_eq!(trash_of(&mut rig, id).await, []);

    assert_eq!(
        ask(&mut rig, id, trashed(&["world"])).await,
        FileOutcome::Ok
    );
    let empty = Operation::EmptyTrash(EmptyTrash {
        ids: Vec::new(),
        all: true,
    });
    assert_eq!(ask(&mut rig, id, empty).await, FileOutcome::Ok);
    assert_eq!(trash_of(&mut rig, id).await, []);

    // What is a week old goes by itself, also of a server that is off.
    std::fs::write(dir.join("old"), "old").expect("write");
    assert_eq!(ask(&mut rig, id, trashed(&["old"])).await, FileOutcome::Ok);
    let trash = rig.data.join("servers/.trash").join(id.to_string());
    let item = trash.join(&trash_of(&mut rig, id).await[0].id);
    rig.stop_daemon();
    let info = std::fs::read(item.join("info")).expect("info");
    let mut info: serde_json::Value = serde_json::from_slice(&info).expect("JSON");
    info["deleted_at_ms"] = 0.into();
    std::fs::write(item.join("info"), info.to_string()).expect("write");
    rig.start_daemon().await;
    for _ in 0..100 {
        if !item.exists() {
            break;
        }
        rig.pause(Duration::from_millis(100)).await;
    }
    assert!(!item.exists(), "{}", rig.log());

    // Deleting the server takes the trash with it.
    std::fs::write(dir.join("last"), "last").expect("write");
    assert_eq!(ask(&mut rig, id, trashed(&["last"])).await, FileOutcome::Ok);
    rig.delete(id).await;
    assert!(!trash.exists());
}
