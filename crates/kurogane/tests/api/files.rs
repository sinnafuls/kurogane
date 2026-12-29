//! Listing, changing and archiving a server's files, from `docs/api/files.md` and `node.proto`.
//! Content is in `transfers.rs`, who may do what in `access.rs`.

use axum::http::Method;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{
    ArchiveFormat, FileEntry, FileJobStatus, FileKind, FileOutcome, file_request::Operation,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{filenode::*, fleet::kind, socket, support::*};

/// The problem a node's outcome becomes.
const OUTCOMES: [(FileOutcome, u16, &str); 6] = [
    (FileOutcome::NotFound, 404, "not_found"),
    (FileOutcome::WrongKind, 409, "conflict"),
    (FileOutcome::Busy, 409, "conflict"),
    (FileOutcome::UnknownServer, 409, "conflict"),
    (FileOutcome::Failed, 503, "unavailable"),
    (FileOutcome::DiskFull, 507, "disk_full"),
];

/// Each change with a body that is valid as it stands, its operation and its success.
fn changes() -> [(&'static str, Value, &'static str, u16); 5] {
    [
        (
            "directories",
            json!({ "path": "/new" }),
            "create_directory",
            204,
        ),
        ("rename", json!({ "from": "/a", "to": "/b" }), "rename", 204),
        ("delete", json!({ "paths": ["/a"] }), "remove", 204),
        (
            "compress",
            json!({ "paths": ["/a"], "destination": "/a.zip" }),
            "compress",
            202,
        ),
        (
            "extract",
            json!({ "path": "/a.zip", "destination": "/out" }),
            "extract",
            202,
        ),
    ]
}

fn only_operation(world: &World) -> Operation {
    let mut requests = world.node.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    let request = requests.remove(0);
    assert_eq!(request.server_id, world.server.to_string());
    assert!(Uuid::parse_str(&request.id).is_ok(), "{}", request.id);
    request.operation.expect("an operation")
}

fn forget(world: &World) {
    world.node.seen.lock().expect("seen").requests.clear();
}

/// Starts a compression and returns the job's ID.
async fn compress(world: &World, destination: &str) -> Uuid {
    let body = json!({ "paths": ["/world"], "destination": destination });
    let reply = world.change("compress", &body).await;
    assert_eq!(reply.status, 202, "{reply:?}");
    Uuid::parse_str(reply.json()["job"]["id"].as_str().expect("a job ID")).expect("a UUID")
}

async fn job(world: &World, id: Uuid) -> Value {
    let reply = world.fleet.get(&world.owner, &format!("/jobs/{id}")).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    reply.json()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_directory_is_listed_as_the_node_reports_it(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.script(|script| {
        script.entries = vec![
            entry("world", FileKind::Directory, 4096),
            entry("server.properties", FileKind::File, 1400),
            FileEntry {
                target_kind: FileKind::Directory.into(),
                ..entry("latest", FileKind::Symlink, 7)
            },
            entry("nowhere", FileKind::Symlink, 0),
            entry("pipe", FileKind::Other, 0),
        ];
    });

    let reply = world.list("//plugins//data/").await;

    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(reply.media_type(), "application/json");
    let body = reply.json();
    assert_eq!(body["truncated"], false);
    let shown = body["path"].as_str().expect("path");
    assert!(
        shown.starts_with('/') && shown.contains("plugins"),
        "{shown}"
    );
    let at = "2027-01-15T08:00:00Z";
    let entry = |name, kind, target: Option<&str>, size| json!({ "name": name, "kind": kind, "target_kind": target, "size_bytes": size, "modified_at": at });
    // Sizes are zero for anything but a file.
    assert_eq!(
        body["entries"],
        json!([
            entry("world", "directory", None, 0),
            entry("server.properties", "file", None, 1400),
            entry("latest", "symlink", Some("directory"), 0),
            entry("nowhere", "symlink", None, 0),
            entry("pipe", "other", None, 0),
        ])
    );
    match only_operation(&world) {
        Operation::List(list) => assert_eq!(list.path, "plugins/data"),
        other => panic!("{other:?}"),
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_server_directory_is_the_empty_path_to_the_node(pool: PgPool) {
    let world = World::new(&pool).await;

    let reply = world.list("/").await;

    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(
        reply.json(),
        json!({ "path": "/", "entries": [], "truncated": false })
    );
    match only_operation(&world) {
        Operation::List(list) => assert_eq!(list.path, ""),
        other => panic!("{other:?}"),
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn hostile_names_are_passed_on_as_text(pool: PgPool) {
    let world = World::new(&pool).await;
    let names = [
        "<img src=x onerror=alert(1)>",
        "\"},{\"name\":\"forged",
        "line\nbreak\r\tand \u{1b}[31m",
        "evil\u{202e}gpj.exe",
        "back\\slash",
        "\u{fffd}\u{fffd}",
        " spaces ",
        "%2e%2e",
    ];
    world.node.script(|script| {
        script.entries = names
            .iter()
            .map(|name| entry(name, FileKind::File, 1))
            .collect();
    });

    let reply = world.list("/").await;

    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(reply.media_type(), "application/json");
    let listed: Vec<String> = reply.json()["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| e["name"].as_str().expect("name").to_owned())
        .collect();
    assert_eq!(listed, names);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_listing_holds_at_most_ten_thousand_entries(pool: PgPool) {
    let world = World::new(&pool).await;
    let many = |count: usize| {
        (0..count)
            .map(|n| entry(&format!("f{n}"), FileKind::File, 1))
            .collect::<Vec<_>>()
    };
    let count = |reply: &Reply| reply.json()["entries"].as_array().map(Vec::len);

    world.node.script(|script| script.entries = many(10_000));
    let full = world.list("/").await;
    assert_eq!(count(&full), Some(10_000), "{}", full.status);
    assert_eq!(full.json()["truncated"], false);

    // The node cut the listing short.
    world.node.script(|script| script.truncated = true);
    assert_eq!(world.list("/").await.json()["truncated"], true);

    // A node that sends more than it may.
    world.node.script(|script| {
        script.entries = many(10_001);
        script.truncated = false;
    });
    let over = world.list("/").await;
    assert_eq!(count(&over), Some(10_000), "{}", over.status);
    assert_eq!(over.json()["truncated"], true);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_that_reports_nonsense_does_not_break_the_panel(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.script(|script| {
        script.entries = vec![FileEntry {
            name: "big".to_owned(),
            kind: 99,
            target_kind: -1,
            size_bytes: u64::MAX,
            modified_at_ms: i64::MAX,
        }];
    });

    let reply = world.list("/").await;

    assert_ne!(reply.status, 500, "{reply:?}");
    world.node.script(|script| script.entries.clear());
    assert_eq!(world.list("/").await.status, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn changes_reach_the_node_with_paths_relative_to_the_server(pool: PgPool) {
    let world = World::new(&pool).await;
    let sent = async |action: &str, body: Value, status: u16| {
        forget(&world);
        let reply = world.change(action, &body).await;
        assert_eq!(reply.status.as_u16(), status, "{action}: {reply:?}");
        if status == 204 {
            assert!(reply.body.is_empty(), "{reply:?}");
        }
        only_operation(&world)
    };

    match sent("directories", json!({ "path": "/a//b/" }), 204).await {
        Operation::CreateDirectory(made) => assert_eq!(made.path, "a/b"),
        other => panic!("{other:?}"),
    }
    match sent("rename", json!({ "from": "/a/b", "to": "/c d/..e" }), 204).await {
        Operation::Rename(rename) => {
            assert_eq!((rename.from, rename.to), ("a/b".into(), "c d/..e".into()))
        }
        other => panic!("{other:?}"),
    }
    match sent("delete", json!({ "paths": ["/a", "/b/c"] }), 204).await {
        Operation::Remove(remove) => assert_eq!(remove.paths, ["a", "b/c"]),
        other => panic!("{other:?}"),
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_the_node_answers_becomes_the_contracts_problem(pool: PgPool) {
    let world = World::new(&pool).await;

    for (action, body, operation, _) in changes() {
        let exists = (operation != "remove" && operation != "extract").then_some((
            FileOutcome::Exists,
            409,
            "file_exists",
        ));
        for (outcome, status, code) in OUTCOMES.into_iter().chain(exists) {
            world.node.script(|script| {
                script.outcomes.insert(operation, outcome);
            });
            let reply = world.change(action, &body).await;
            assert_eq!(
                reply.status.as_u16(),
                status,
                "{action} {outcome:?}: {reply:?}"
            );
            assert_problem(&reply, status, code);
        }
    }
    for (outcome, status, code) in OUTCOMES {
        world.node.script(|script| {
            script.outcomes.insert("list", outcome);
        });
        let reply = world.list("/a").await;
        assert_eq!(reply.status.as_u16(), status, "list {outcome:?}: {reply:?}");
        assert_problem(&reply, status, code);
    }
    // A refused archive job leaves nothing open behind it.
    world.node.script(|script| script.outcomes.clear());
    compress(&world, "/after.zip").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_that_does_not_answer_within_ten_seconds_is_offline(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.script(|script| script.silent = true);
    let start = std::time::Instant::now();

    let body = json!({ "path": "/a" });
    let (list, made) = tokio::join!(world.list("/"), world.change("directories", &body));

    assert_problem(&list, 503, "node_offline");
    assert_problem(&made, 503, "node_offline");
    let waited = start.elapsed().as_secs();
    assert!((9..=13).contains(&waited), "answered after {waited} s");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn without_its_node_nothing_can_be_done_with_files(pool: PgPool) {
    let world = World::new(&pool).await;
    let reply = world
        .fleet
        .request(
            Method::POST,
            &format!("/admin/nodes/{}/revoke", world.node.id),
            Some(&world.fleet.admin),
            None,
        )
        .await;
    assert_eq!(reply.status, 204, "{reply:?}");

    assert_problem(&world.list("/").await, 503, "node_offline");
    for (action, body, ..) in changes() {
        assert_problem(&world.change(action, &body).await, 503, "node_offline");
    }
    assert_problem(&world.download("/a").await, 503, "node_offline");
    assert_problem(&world.put("/a", b"x").await, 503, "node_offline");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn files_can_be_read_but_not_changed_during_install_and_removal(pool: PgPool) {
    let world = World::new(&pool).await;
    let installing = world.node.installing(&world.fleet, "fresh").await;
    world.fleet.set_owner(installing, &world.owner).await;
    world.node.put("a", "x");
    let refused = async |world: &World| {
        let before = world.node.asked();
        for (action, body, ..) in changes() {
            assert_problem(&world.change(action, &body).await, 409, "conflict");
        }
        assert_problem(&world.put("/a", b"new").await, 409, "conflict");
        assert_eq!(world.node.asked(), before, "a change reached the node");
        assert_eq!(world.list("/").await.status, 200);
        assert_eq!(world.download("/a").await.status, 200);
    };

    let world = World {
        server: installing,
        ..world
    };
    refused(&world).await;

    world.node.report(installing, State::Offline).await;
    world.fleet.server_state(installing, "offline").await;
    let reply = world
        .fleet
        .delete_server(&world.fleet.admin, installing, "fresh")
        .await;
    assert_eq!(reply.status, 202, "{reply:?}");
    // The node has not said that the server is gone.
    refused(&world).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn paths_that_climb_or_make_no_sense_are_refused_before_the_node_sees_them(pool: PgPool) {
    let world = World::new(&pool).await;
    let long_part = format!("/{}", "a".repeat(256));
    let long_path = "/a".repeat(2049);
    let bad = [
        "",
        "a",
        "../etc",
        "C:/a",
        "/..",
        "/../etc/passwd",
        "/a/../../b",
        "/a/..",
        "/.",
        "/a/./b",
        "/a\0b",
        long_part.as_str(),
        long_path.as_str(),
    ];

    for path in bad {
        assert_invalid_fields(&world.list(path).await, &["path"]);
        assert_invalid_fields(&world.download(path).await, &["path"]);
        assert_invalid_fields(&world.put(path, b"x").await, &["path"]);
        // The same fault in a path that ends as an archive must.
        let archive = match path {
            "" => String::new(),
            _ => format!("{path}/x.zip"),
        };
        for (action, body, field) in [
            ("directories", json!({ "path": path }), "path"),
            ("rename", json!({ "from": path, "to": "/b" }), "from"),
            ("rename", json!({ "from": "/a", "to": path }), "to"),
            ("delete", json!({ "paths": ["/ok", path] }), "paths"),
            (
                "compress",
                json!({ "paths": [path], "destination": "/a.zip" }),
                "paths",
            ),
            (
                "compress",
                json!({ "paths": ["/a"], "destination": archive }),
                "destination",
            ),
            (
                "extract",
                json!({ "path": archive, "destination": "/" }),
                "path",
            ),
            (
                "extract",
                json!({ "path": "/a.zip", "destination": path }),
                "destination",
            ),
        ] {
            assert_invalid_fields(&world.change(action, &body).await, &[field]);
        }
    }
    // The same, percent-encoded by hand.
    for raw in ["/%2e%2e/x", "%2F..%2Fx", "/a%00b"] {
        let call =
            Call::get(&world.at(&format!("/files/content?path={raw}"))).session(&world.owner.token);
        assert_invalid_fields(&world.fleet.panel.send(call).await, &["path"]);
    }
    assert_eq!(world.node.asked(), 0, "a bad path reached the node");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_server_directory_cannot_be_written_renamed_or_deleted(pool: PgPool) {
    let world = World::new(&pool).await;

    for root in ["/", "//"] {
        assert_invalid_fields(&world.put(root, b"x").await, &["path"]);
        for (action, body, field) in [
            ("directories", json!({ "path": root }), "path"),
            ("rename", json!({ "from": root, "to": "/b" }), "from"),
            ("rename", json!({ "from": "/a", "to": root }), "to"),
            ("delete", json!({ "paths": [root] }), "paths"),
            (
                "compress",
                json!({ "paths": [root], "destination": "/a.zip" }),
                "paths",
            ),
        ] {
            assert_invalid_fields(&world.change(action, &body).await, &[field]);
        }
    }
    assert_eq!(world.node.asked(), 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn delete_and_compress_take_one_to_a_thousand_paths(pool: PgPool) {
    let world = World::new(&pool).await;
    let paths = |count: usize| (0..count).map(|n| format!("/f{n}")).collect::<Vec<_>>();
    let delete = |count| json!({ "paths": paths(count) });
    let archive = |count| json!({ "paths": paths(count), "destination": "/a.zip" });

    for count in [0, 1001] {
        assert_invalid_fields(&world.change("delete", &delete(count)).await, &["paths"]);
        assert_invalid_fields(&world.change("compress", &archive(count)).await, &["paths"]);
    }
    assert_eq!(world.node.asked(), 0);
    let reply = world.change("delete", &delete(1000)).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    let reply = world.change("compress", &archive(1000)).await;
    assert_eq!(reply.status, 202, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn compressing_names_one_directory_and_an_archive_format(pool: PgPool) {
    let world = World::new(&pool).await;

    for paths in [["/a", "/b/c"], ["/b/c", "/a"], ["/b/c", "/d/c"]] {
        let body = json!({ "paths": paths, "destination": "/a.zip" });
        assert_invalid_fields(&world.change("compress", &body).await, &["paths"]);
    }
    for destination in ["/a", "/a.tar", "/a.tgz", "/a.rar", "/a.zip.txt", "/"] {
        let body = json!({ "paths": ["/a"], "destination": destination });
        assert_invalid_fields(&world.change("compress", &body).await, &["destination"]);
    }
    assert_eq!(world.node.asked(), 0);

    for (destination, format) in [
        ("/backups/w.zip", ArchiveFormat::Zip),
        ("/w.tar.gz", ArchiveFormat::TarGz),
    ] {
        forget(&world);
        let body = json!({ "paths": ["/data/world", "//data/logs/"], "destination": destination });
        let reply = world.change("compress", &body).await;
        assert_eq!(reply.status, 202, "{reply:?}");
        let started = reply.json()["job"].clone();
        assert_eq!(started["kind"], "compress");
        assert_eq!(started["server_id"], world.server.to_string());
        let request = world.node.requests().remove(0);
        assert_eq!(
            request.id,
            started["id"].as_str().expect("id"),
            "the job's ID"
        );
        match request.operation {
            Some(Operation::Compress(compress)) => {
                assert_eq!(compress.directory, "data");
                let mut names = compress.names.clone();
                names.sort();
                assert_eq!(names, ["logs", "world"]);
                assert_eq!(compress.destination, destination.trim_start_matches('/'));
                assert_eq!(compress.format, i32::from(format));
            }
            other => panic!("{other:?}"),
        }
        let id = Uuid::parse_str(&request.id).expect("a UUID");
        world.node.job(id, world.server, 100, true, "").await;
        world.fleet.job_status(id, "succeeded").await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn extracting_reads_four_kinds_of_archive(pool: PgPool) {
    let world = World::new(&pool).await;

    for path in ["/a.rar", "/a", "/a.gz", "/a.zip/b"] {
        let body = json!({ "path": path, "destination": "/" });
        assert_invalid_fields(&world.change("extract", &body).await, &["path"]);
    }
    assert_eq!(world.node.asked(), 0);

    for (path, format) in [
        ("/in/a.zip", ArchiveFormat::Zip),
        ("/in/a.tar", ArchiveFormat::Tar),
        ("/in/a.tar.gz", ArchiveFormat::TarGz),
        ("/in/a.tgz", ArchiveFormat::TarGz),
    ] {
        forget(&world);
        let body = json!({ "path": path, "destination": "/" });
        let reply = world.change("extract", &body).await;
        assert_eq!(reply.status, 202, "{path}: {reply:?}");
        assert_eq!(reply.json()["job"]["kind"], "extract");
        let id = Uuid::parse_str(reply.json()["job"]["id"].as_str().expect("id")).expect("UUID");
        match only_operation(&world) {
            Operation::Extract(extract) => {
                assert_eq!(extract.path, path.trim_start_matches('/'));
                assert_eq!(extract.destination, "");
                assert_eq!(extract.format, i32::from(format));
            }
            other => panic!("{other:?}"),
        }
        world.node.job(id, world.server, 100, true, "").await;
        world.fleet.job_status(id, "succeeded").await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_archive_job_reports_progress_and_how_it_ended(pool: PgPool) {
    let world = World::new(&pool).await;
    let id = compress(&world, "/a.zip").await;

    world.node.job(id, world.server, 40, false, "").await;
    let running = world
        .fleet
        .until(&format!("/jobs/{id}"), "progress", |j| j["progress"] == 40)
        .await;
    assert_eq!(running["status"], "running");
    assert_eq!(running["finished_at"], Value::Null);

    // One at a time, whichever kind.
    let body = json!({ "paths": ["/a"], "destination": "/b.zip" });
    assert_problem(&world.change("compress", &body).await, 409, "conflict");
    let body = json!({ "path": "/b.zip", "destination": "/" });
    assert_problem(&world.change("extract", &body).await, 409, "conflict");

    world.node.job(id, world.server, 100, true, "").await;
    let done = world.fleet.job_status(id, "succeeded").await;
    assert_eq!(done["progress"], 100);
    assert_eq!(done["error"], Value::Null);
    assert!(done["finished_at"].is_string(), "{done}");

    let failed = compress(&world, "/b.zip").await;
    world
        .node
        .job(
            failed,
            world.server,
            10,
            true,
            "The disk limit was reached.",
        )
        .await;
    let done = world.fleet.job_status(failed, "failed").await;
    assert_eq!(done["error"], "The disk limit was reached.");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_job_the_node_no_longer_lists_has_failed(pool: PgPool) {
    let world = World::new(&pool).await;
    let id = compress(&world, "/a.zip").await;

    let _again = world.node.reconnect(hello()).await;

    let done = world.fleet.job_status(id, "failed").await;
    assert!(done["error"].is_string(), "{done}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_hello_tells_the_panel_of_an_end_it_missed(pool: PgPool) {
    let world = World::new(&pool).await;
    let id = compress(&world, "/a.zip").await;
    let listed = |ended, progress| {
        let mut hello = hello();
        hello.file_jobs = vec![FileJobStatus {
            job_id: id.to_string(),
            server_id: world.server.to_string(),
            progress,
            ended,
            error: String::new(),
            backup: None,
        }];
        hello
    };

    // Still running: not cut short.
    let second = world.node.reconnect(listed(false, 30)).await;
    world
        .fleet
        .until(&format!("/jobs/{id}"), "progress", |j| j["progress"] == 30)
        .await;
    assert_eq!(job(&world, id).await["status"], "running");

    let _third = second.reconnect(listed(true, 100)).await;
    world.fleet.job_status(id, "succeeded").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_cannot_end_the_job_of_another_nodes_server(pool: PgPool) {
    let world = World::new(&pool).await;
    let id = compress(&world, "/a.zip").await;
    let intruder = FileNode::join(&world.fleet, world.port, "intruder").await;
    let before = job(&world, id).await;

    intruder.job(id, world.server, 100, true, "").await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let after = job(&world, id).await;
    assert_eq!(after, before);
    assert_eq!(after["finished_at"], Value::Null, "{after}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn archive_jobs_are_not_sent_over_the_console_socket(pool: PgPool) {
    let world = World::new(&pool).await;
    let web = socket::listen(&world.fleet).await;
    let mut console = web.open(world.server, &world.owner).await;

    let id = compress(&world, "/a.zip").await;
    world.node.job(id, world.server, 50, false, "").await;
    world.node.job(id, world.server, 100, true, "").await;
    world.fleet.job_status(id, "succeeded").await;

    let seen = console.for_a_while().await;
    // The install's job comes on connect.
    let archive = Value::from(id.to_string());
    assert!(
        seen.iter().all(|message| message["job"]["id"] != archive),
        "{seen:?}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nothing_is_moved_or_packed_into_itself(pool: PgPool) {
    let world = World::new(&pool).await;
    // The node refuses what only it can see, a link that leads back, with INVALID. The test
    // node answers so for the plain cases too: the contract leaves it open who notices those.
    world.node.script(|script| {
        script.outcomes.insert("rename", FileOutcome::Invalid);
        script.outcomes.insert("compress", FileOutcome::Invalid);
    });

    for (from, to) in [("/a", "/a/b"), ("/a", "/a/b/c"), ("/a", "/link-to-a/b")] {
        let body = json!({ "from": from, "to": to });
        assert_invalid_fields(&world.change("rename", &body).await, &["to"]);
    }
    for (paths, destination) in [
        (json!(["/a.zip"]), "/a.zip"),
        (json!(["/a"]), "/a/out.zip"),
        (json!(["/x", "/a"]), "/a/b/out.tar.gz"),
        (json!(["/a"]), "/link-to-a/out.zip"),
    ] {
        let body = json!({ "paths": paths, "destination": destination });
        assert_invalid_fields(&world.change("compress", &body).await, &["destination"]);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_name_that_only_starts_the_same_is_not_inside(pool: PgPool) {
    let world = World::new(&pool).await;

    let body = json!({ "from": "/a", "to": "/ab/a" });
    let reply = world.change("rename", &body).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    let body = json!({ "paths": ["/a"], "destination": "/a.zip" });
    let reply = world.change("compress", &body).await;
    assert_eq!(reply.status, 202, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_path_given_twice_may_be_compressed(pool: PgPool) {
    let world = World::new(&pool).await;
    let body = json!({ "paths": ["/a", "//a/", "/b"], "destination": "/w.zip" });

    let reply = world.change("compress", &body).await;

    assert_eq!(reply.status, 202, "{reply:?}");
    match only_operation(&world) {
        // Whether the panel or the node drops the second one is not said.
        Operation::Compress(compress) => {
            let mut names = compress.names;
            names.dedup();
            assert_eq!(names, ["a", "b"]);
        }
        other => panic!("{other:?}"),
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_with_thirty_two_file_requests_unanswered_takes_no_more(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.script(|script| script.silent = true);
    let waiting: Vec<_> = (0..32)
        .map(|_| {
            let path = world.at("/files?path=/");
            let call = Call::get(&path).session(&world.owner.token);
            let panel = world.fleet.panel.clone();
            tokio::spawn(async move { panel.send(call).await })
        })
        .collect();
    world
        .node
        .until("32 requests", |seen| {
            (seen.requests.len() == 32).then_some(())
        })
        .await;

    assert_problem(&world.list("/").await, 429, "rate_limited");
    let body = json!({ "path": "/a" });
    assert_problem(
        &world.change("directories", &body).await,
        429,
        "rate_limited",
    );
    assert_eq!(world.node.requests().len(), 32);

    for request in waiting {
        assert_problem(&request.await.expect("answered"), 503, "node_offline");
    }
    world.node.script(|script| script.silent = false);
    assert_eq!(world.list("/").await.status, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_destination_that_is_one_of_the_paths_is_refused(pool: PgPool) {
    let world = World::new(&pool).await;

    for (paths, destination) in [
        (json!(["/a.zip"]), "/a.zip"),
        (json!(["/x", "/a.tar.gz"]), "//a.tar.gz"),
        (json!(["/d/a.zip", "/d/b"]), "/d/a.zip"),
    ] {
        let body = json!({ "paths": paths, "destination": destination });
        assert_invalid_fields(&world.change("compress", &body).await, &["destination"]);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_is_not_reinstalled_while_an_archive_job_is_open(pool: PgPool) {
    let world = World::new(&pool).await;
    let installs = || {
        let server = world.server.to_string();
        let seen = world.node.seen.lock().expect("seen");
        let about = seen.commands.iter().filter(|c| c.server_id == server);
        about.filter(|c| kind(c) == "install").count()
    };
    let before = installs();
    let admin = &world.fleet.admin;
    // Only a stopped server can be reinstalled, so the archive job is all that stands in the way.
    let reply = world.fleet.power(admin, world.server, "stop").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    world.node.report(world.server, State::Stopping).await;
    world.node.report(world.server, State::Offline).await;
    world.fleet.server_state(world.server, "offline").await;

    for (action, body) in [
        (
            "compress",
            json!({ "paths": ["/a"], "destination": "/a.zip" }),
        ),
        ("extract", json!({ "path": "/a.zip", "destination": "/" })),
    ] {
        let reply = world.change(action, &body).await;
        assert_eq!(reply.status, 202, "{reply:?}");
        let id = Uuid::parse_str(reply.json()["job"]["id"].as_str().expect("id")).expect("UUID");

        let reply = world.fleet.reinstall(admin, world.server, "smp").await;
        assert_problem(&reply, 409, "conflict");
        assert_eq!(installs(), before, "a reinstall reached the node");

        world.node.job(id, world.server, 100, true, "").await;
        world.fleet.job_status(id, "succeeded").await;
    }
    let reply = world.fleet.reinstall(admin, world.server, "smp").await;
    assert_eq!(reply.status, 202, "{reply:?}");
}
