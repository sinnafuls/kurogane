use std::{
    fs,
    io::Write as _,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

use kurogane_proto::v1::RestoreBackup;
use sha2::{Digest as _, Sha256};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{
    Counted, Exchange, FileError, PART_BYTES, Stored, Unpacking, archive, discard, in_time, open,
    sweep, time_to_fetch,
};
use crate::{
    config::ContainerUser,
    files::{Files, pack},
    storage,
    tree::tests::Scratch,
};

const MIB: u64 = 1024 * 1024;

/// A server with the file `old`, and what a restore needs.
fn exchange(root: &Path) -> Exchange {
    let at = |path: &str| root.join(path);
    fs::create_dir_all(at("servers/.staging")).expect("mkdir");
    fs::create_dir(at("servers/id")).expect("mkdir");
    fs::create_dir(at("install")).expect("mkdir");
    fs::write(at("servers/id/old"), "").expect("write");
    Exchange {
        server: at("servers/id"),
        unpacked: at("servers/.staging/restored-id"),
        replaced: at("servers/.staging/replaced-id"),
        marker: at("restores/id"),
        hand_over: at("install/id.root"),
    }
}

fn names(path: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(path).expect("read");
    entries
        .map(|e| e.expect("entry").file_name().into())
        .collect()
}

#[test]
fn an_exchange_can_be_repeated_from_wherever_it_was_cut_short() {
    for step in 0..4 {
        let scratch = Scratch::new();
        let exchange = exchange(scratch.path());
        fs::create_dir(&exchange.unpacked).expect("mkdir");
        fs::write(exchange.unpacked.join("new"), "").expect("write");
        fs::write(&exchange.hand_over, "").expect("write");
        exchange.mark("job").expect("mark");
        assert_eq!(fs::read_to_string(&exchange.marker).expect("read"), "job");
        if step > 0 {
            fs::rename(&exchange.server, &exchange.replaced).expect("rename");
        }
        if step > 1 {
            fs::rename(&exchange.unpacked, &exchange.server).expect("rename");
        }
        if step > 2 {
            fs::remove_file(&exchange.hand_over).expect("remove");
        }
        exchange.run().expect("run");
        exchange.run().expect("again");
        assert_eq!(names(&exchange.server), [Path::new("new")], "step {step}");
        assert_eq!(names(&exchange.replaced), [Path::new("old")]);
        assert!(!exchange.hand_over.exists());
        exchange.clear().expect("clear");
        assert!(!exchange.replaced.exists() && !exchange.marker.exists());
        assert_eq!(names(&exchange.server), [Path::new("new")]);
    }
}

#[test]
fn only_the_archive_that_was_meant_is_unpacked() {
    let scratch = Scratch::new();
    let exchange = exchange(scratch.path());
    let mine = fs::metadata(scratch.path()).expect("metadata");
    let user = ContainerUser {
        uid: mine.uid(),
        gid: mine.gid(),
    };
    let staging = scratch.path().join("staging");
    let files = Files::new(exchange.server.clone(), staging, user, MIB);
    let (good, _) = pack(&files, Vec::new(), &mut |_, _| Ok(())).expect("pack");
    let order = |archive: &[u8]| RestoreBackup {
        size_bytes: archive.len() as u64,
        sha256: Sha256::digest(archive).to_vec(),
        ..Default::default()
    };
    let mut longer = good.clone();
    longer.extend(vec![0; 100_000]);
    let mut other = order(&good);
    other.sha256[0] ^= 1;
    let mut unpacking = Unpacking {
        exchange,
        user,
        limit: MIB,
        order: order(&good),
    };
    for (order, archive, right) in [
        (order(&good), &good[..], true),
        // Whatever follows the files counts too.
        (order(&longer), &longer, true),
        (other, &good, false),
        (order(&good), &good[..good.len() - 1], false),
        (order(&good), &longer, false),
        (order(&longer), &good, false),
    ] {
        unpacking.order = order;
        match unpacking.run(archive, &mut |_| Ok(())) {
            Ok(()) => assert!(right),
            Err(error) => assert!(!right, "{error}"),
        }
        assert_eq!(names(&unpacking.exchange.server), [Path::new("old")]);
        unpacking.exchange.clear().expect("clear");
    }
}

#[test]
fn a_backup_has_its_name_only_once_it_is_complete() {
    let scratch = Scratch::new();
    let data = scratch.path();
    let (server, backup) = (Uuid::now_v7(), Uuid::now_v7());
    let path = archive(data, server, backup);
    let begin = || {
        let mut stored = Stored::new(data, server, backup).expect("stored");
        stored.write_all(b"content").expect("write");
        assert!(!path.exists());
        stored
    };
    drop(begin());
    let directory = data.join("backups").join(server.to_string());
    assert!(names(&directory).is_empty());
    begin().keep().expect("keep");
    assert_eq!(fs::read(&path).expect("read"), b"content");
    assert_eq!(names(&directory).len(), 1);

    // What a daemon that was killed left is swept up, and nothing else.
    std::mem::forget(Stored::new(data, server, Uuid::now_v7()).expect("stored"));
    std::mem::forget(Stored::new(data, Uuid::now_v7(), backup).expect("stored"));
    fs::create_dir(data.join("backups/.mine")).expect("mkdir");
    sweep(data).expect("sweep");
    assert_eq!(names(&directory).len(), 1);
    assert_eq!(names(&data.join("backups")).len(), 2);
    assert!(path.exists());
}

#[test]
fn only_uuids_become_a_path() {
    let scratch = Scratch::new();
    let id = Uuid::now_v7().to_string();
    for (server, backup) in [("..", &*id), (&*id, "../../lock"), (&*id, ""), ("/", "/")] {
        let opened = open(scratch.path(), server, backup);
        assert!(matches!(opened, Err(FileError::Invalid(_))));
    }
    let missing = open(scratch.path(), &id, &id);
    assert!(matches!(missing, Err(FileError::NotFound)));
}

#[test]
fn reading_stops_past_the_size_that_was_meant() {
    let mut counted = Counted::new(std::io::repeat(1), 1000);
    assert!(std::io::copy(&mut counted, &mut std::io::sink()).is_err());
    assert!(counted.size < 100_000);
}

#[test]
fn the_last_backup_takes_its_directory_with_it() {
    let scratch = Scratch::new();
    let data = scratch.path();
    let (server, first, second) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    for backup in [first, second] {
        let stored = Stored::new(data, server, backup).expect("stored");
        stored.keep().expect("keep");
    }
    discard(data, server, first).expect("remove");
    assert!(archive(data, server, second).exists());
    // One that is being written keeps the directory.
    let writing = Stored::new(data, server, first).expect("stored");
    discard(data, server, second).expect("remove");
    writing.keep().expect("keep");
    discard(data, server, first).expect("remove");
    assert!(names(&data.join("backups")).is_empty());
    discard(data, server, first).expect("again");
}

#[tokio::test(start_paused = true)]
async fn a_storage_that_never_ends_is_given_up() {
    assert_eq!(time_to_fetch(1), storage::PUT_TIME);
    assert_eq!(time_to_fetch(PART_BYTES as u64 * 3), storage::PUT_TIME * 4);
    let (pieces, mut arriving) = mpsc::channel(1);
    in_time(time_to_fetch(1), &pieces, std::future::pending()).await;
    let told = arriving.recv().await.expect("a piece");
    assert!(told.expect_err("late").to_string().contains("too slowly"));
    in_time(time_to_fetch(1), &pieces, async {}).await;
    assert!(arriving.try_recv().is_err());
}
