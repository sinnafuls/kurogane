//! Wipes, from `docs/api/rust.md`, with the manifest that ships as `rust-wipes`. The module is
//! a puppet, so that what the panel itself does and refuses is what is tested.

use axum::http::Method;
use kurogane::schedules::tick;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{FileEntry, FileKind, backup_request};
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    backups::made,
    changes::{
        backed_up, backup_asked, change, commanded, restart, started, started_again, stopped,
    },
    extensions::{asked, asks, install, manifest, package, puppet, upload},
    filenode::{World, operation},
    fleet::*,
    people::*,
};

const ID: &str = "rust-wipes";
const WORLD: [&str; 2] = ["server/my/a.1000.map", "server/my/a.1000.sav"];
const KEPT: [&str; 3] = [
    "server/my/player.blueprints.5.db",
    "server/my/cfg/server.cfg",
    "oxide/data/kits.sav",
];

/// The bundled manifest, without the page that the package here does not hold.
fn bundled() -> Value {
    let mut bundled: Value = serde_json::from_str(include_str!(
        "../../../../extensions/rust-wipes/extension.json"
    ))
    .expect("the manifest");
    bundled.as_object_mut().expect("an object").remove("slots");
    bundled
}

async fn rust(world: &World) {
    sqlx::query(
        "UPDATE templates SET definition = jsonb_set(definition, '{capabilities}', '[\"rust\"]')",
    )
    .execute(&world.fleet.pool)
    .await
    .expect("the capability");
}

/// A running Rust server with a world, and `wasm` installed with the bundled manifest.
pub(crate) async fn wiping(pool: &PgPool, wasm: &[u8]) -> World {
    let world = World::new(pool).await;
    rust(&world).await;
    world.node.script(|script| script.tree = true);
    for path in WORLD.iter().chain(&KEPT) {
        world.node.put(path, b"data".to_vec());
    }
    install(&world.fleet, package(&bundled(), wasm)).await;
    world
}

async fn ask(world: &World, user: &User, question: &Value) -> Value {
    asked(&world.fleet, user, world.server, ID, question).await
}

async fn preview(world: &World) -> Value {
    let question = json!({ "call": "wipe.preview", "wipe": "map" });
    ask(world, &world.owner, &question).await["ok"].clone()
}

/// The owner looks at the map wipe and confirms it.
pub(crate) async fn run(world: &World) -> Uuid {
    let seen = preview(world).await;
    let question = json!({ "call": "wipe.run", "wipe": "map", "digest": seen["digest"] });
    let answer = ask(world, &world.owner, &question).await;
    uuid(&answer["ok"])
}

fn there(world: &World, paths: &[&str]) -> Vec<bool> {
    paths
        .iter()
        .map(|path| world.node.file(path).is_some())
        .collect()
}

async fn wished(world: &World) -> String {
    sqlx::query_scalar("SELECT desired_state FROM servers WHERE id = $1")
        .bind(world.server)
        .fetch_one(&world.fleet.pool)
        .await
        .expect("the server")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_wipe_backs_up_removes_what_its_patterns_name_and_can_be_rolled_back(pool: PgPool) {
    let world = wiping(&pool, &puppet()).await;
    // A wipe backs up whatever this says.
    sqlx::query("UPDATE integration_settings SET backup_first = false")
        .execute(&world.fleet.pool)
        .await
        .expect("off");

    let seen = preview(&world).await;
    let listed = json!([
        { "path": WORLD[0], "size_bytes": 4 },
        { "path": WORLD[1], "size_bytes": 4 },
    ]);
    assert_eq!(seen["files"], listed, "{seen}");

    let blind = json!({ "call": "wipe.run", "wipe": "map" });
    let answer = ask(&world, &world.owner, &blind).await;
    assert_eq!(answer["error"]["code"], "validation_failed", "{answer}");
    world.node.put("server/my/a.1000.sav.1", b"older".to_vec());
    let stale = json!({ "call": "wipe.run", "wipe": "map", "digest": seen["digest"] });
    let answer = ask(&world, &world.owner, &stale).await;
    assert_eq!(answer["error"]["code"], "conflict", "{answer}");

    let id = run(&world).await;
    change(&world, id, "stopping").await;
    // The game writes as it stops.
    world.node.put("server/my/a.1000.sav.2", b"last".to_vec());
    stopped(&world, id).await;
    let backup = backup_asked(&world, id).await;
    assert_eq!(there(&world, &WORLD), [true, true], "before the backup");
    world
        .node
        .made(backup, world.server, made(b"archive", Vec::new()))
        .await;
    started(&world, id, 2, State::Running).await;

    let done = change(&world, id, "succeeded").await;
    assert_eq!(done["kind"], "wipe");
    assert_eq!(done["title"], "Map wipe");
    assert_eq!(done["can_roll_back"], true);
    assert_eq!(
        done["notes"],
        json!([
            "Removed 4 files.",
            "1 of them appeared after the wipe was asked for, while the server stopped.",
            WORLD[0],
            WORLD[1],
            "server/my/a.1000.sav.1",
            "server/my/a.1000.sav.2",
        ])
    );
    assert_eq!(there(&world, &WORLD), [false, false]);
    assert_eq!(there(&world, &KEPT), [true, true, true]);

    let entry = audited(&world.fleet.pool, "wipe.run").await;
    assert_eq!(entry.len(), 1, "{entry:?}");

    world.fleet.server_state(world.server, "running").await;
    let path = format!("/servers/{}/changes/{id}/rollback", world.server);
    let reply = world.fleet.post(&world.owner, &path, &json!({})).await;
    assert_status(&reply, 202);
    commanded(&world.node, "stop", 2).await;
    world.node.report(world.server, State::Offline).await;
    // The restore is what brings the files back.
    let restore = world.node.backup_request("restore", 1).await;
    let Some(backup_request::Operation::Restore(_)) = restore.operation else {
        panic!("no restore: {restore:?}");
    };
    let job = restore.id.parse().expect("a job");
    world.node.job(job, world.server, 100, true, "").await;
    started_again(&world, 3).await;
    change(&world, id, "rolled_back").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nothing_is_removed_without_a_complete_backup(pool: PgPool) {
    let world = wiping(&pool, &puppet()).await;
    let id = run(&world).await;
    stopped(&world, id).await;
    let backup = backup_asked(&world, id).await;
    let mut short = made(b"archive", Vec::new());
    short.complete = false;
    short.notes = vec!["server/my/a.1000.sav: left out".to_owned()];
    world.node.made(backup, world.server, short).await;
    let failed = change(&world, id, "failed").await;
    let why = failed["error"].as_str().expect("why");
    assert!(why.contains("Not everything could be packed"), "{why}");
    assert_eq!(there(&world, &WORLD), [true, true]);
    // It was on, so it is started again.
    started_again(&world, 2).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_list_that_cannot_be_made_whole_removes_nothing(pool: PgPool) {
    let world = wiping(&pool, &puppet()).await;
    let id = run(&world).await;
    change(&world, id, "stopping").await;
    world.node.script(|script| script.truncated = true);
    stopped(&world, id).await;
    let failed = change(&world, id, "failed").await;
    let why = failed["error"].as_str().expect("why");
    assert!(why.contains("could not be listed"), "{why}");
    assert_eq!(there(&world, &WORLD), [true, true]);
    started_again(&world, 2).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_wipe_needs_its_permissions_and_a_rust_server(pool: PgPool) {
    let world = wiping(&pool, &puppet()).await;
    let all = [
        "files.read",
        "files.write",
        "backups.create",
        "power.stop",
        "power.start",
    ];
    let code = |answer: Value| answer["error"]["code"].as_str().unwrap_or("").to_owned();
    let look = json!({ "call": "wipe.preview", "wipe": "map" });
    let blind = world.fleet.user("blind").await;
    world
        .fleet
        .share(world.server, &blind, &["console.read"])
        .await;
    assert_eq!(code(ask(&world, &blind, &look).await), "forbidden");
    let digest = preview(&world).await["digest"].clone();
    let go = json!({ "call": "wipe.run", "wipe": "map", "digest": digest });
    for missing in &all[1..] {
        let user = world.fleet.user(&missing.replace('.', "")).await;
        let held: Vec<&str> = all.iter().copied().filter(|one| one != missing).collect();
        world.fleet.share(world.server, &user, &held).await;
        assert_eq!(
            code(ask(&world, &user, &go).await),
            "forbidden",
            "{missing}"
        );
    }
    let other = json!({ "call": "wipe.preview", "wipe": "everything" });
    assert_eq!(code(ask(&world, &world.owner, &other).await), "not_found");
    sqlx::query("UPDATE templates SET definition = jsonb_set(definition, '{capabilities}', '[]')")
        .execute(&world.fleet.pool)
        .await
        .expect("not rust");
    assert_eq!(code(ask(&world, &world.owner, &look).await), "conflict");
    assert_eq!(code(ask(&world, &world.owner, &go).await), "conflict");
    assert_eq!(world.fleet.count("server_changes").await, 0);
    assert_eq!(there(&world, &WORLD), [true, true]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_a_node_lists_cannot_lead_a_wipe_elsewhere(pool: PgPool) {
    let world = wiping(&pool, &puppet()).await;
    let entry = |name: &str, kind: FileKind| {
        let mut entry = FileEntry {
            name: name.to_owned(),
            ..Default::default()
        };
        entry.set_kind(kind);
        entry
    };
    // Every folder is said to hold these.
    world.node.script(|script| {
        script.tree = false;
        script.entries = vec![
            entry("server", FileKind::Directory),
            entry("ok.map", FileKind::File),
            entry("../../etc.map", FileKind::File),
            entry("..", FileKind::Directory),
            entry("link.map", FileKind::Symlink),
            entry("away", FileKind::Symlink),
            entry("pipe.map", FileKind::Other),
        ];
    });
    let files = preview(&world).await["files"].clone();
    assert_eq!(
        files,
        json!([{ "path": "server/server/ok.map", "size_bytes": 0 }])
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_package_with_a_pattern_that_reaches_too_far_is_refused(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let with = |grants: &[&str], path: &str| {
        let mut wanted = manifest("tool", grants);
        wanted["wipes"] =
            json!([{ "id": "go", "title": "Go", "capability": "rust", "paths": [path] }]);
        package(&wanted, &puppet())
    };
    for path in ["*", "*/*", "../x", "/etc/passwd", "server//x", "a/../../b"] {
        let reply = upload(&fleet, &fleet.admin, with(&["wipe"], path)).await;
        assert_eq!(reply.status, 422, "{path}: {reply:?}");
    }
    let reply = upload(&fleet, &fleet.admin, with(&[], "server/*/*.map")).await;
    assert_eq!(reply.status, 422, "{reply:?}");
    let reply = upload(&fleet, &fleet.admin, with(&["wipe"], "server/*/*.map")).await;
    assert_status(&reply, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_schedule_wipes_and_a_wipe_of_nothing_says_so(pool: PgPool) {
    let wasm = asks(&json!({ "call": "wipe.run", "wipe": "map" }));
    let world = wiping(&pool, &wasm).await;
    let planner = world.fleet.user("planner").await;
    let held = ["schedules.read", "schedules.write", "files.write"];
    world.fleet.share(world.server, &planner, &held).await;
    let path = format!("/servers/{}/schedules", world.server);
    let body = json!({
        "name": "monthly", "cron": "0 4 * * *", "time_zone": "UTC", "enabled": true,
        "tasks": [{ "kind": "extension", "value": "rust-wipes/map", "delay_seconds": 0 }]
    });
    let reply = world.fleet.post(&planner, &path, &body).await;
    assert_eq!(reply.status, 403, "{reply:?}");
    let reply = world.fleet.post(&world.owner, &path, &body).await;
    let schedule = uuid(&assert_status(&reply, 201).json()["id"]);
    // Nothing that a map wipe names is left.
    world.node.script(|script| script.tree = true);
    for path in WORLD {
        world.node.seen.lock().expect("seen").files.remove(path);
    }

    let run = format!("{path}/{schedule}/run");
    let reply = world
        .fleet
        .request(Method::POST, &run, Some(&world.owner), None)
        .await;
    assert!(reply.status.is_success(), "{reply:?}");
    for task in tick(&world.fleet.state, OffsetDateTime::now_utc()).await {
        task.await.expect("the step");
    }
    let runs = world.fleet.read(&format!("{path}/{schedule}/runs")).await;
    assert_eq!(runs[0]["status"], "succeeded", "{runs}");
    let entry = audited(&world.fleet.pool, "wipe.run").await;
    assert_eq!(entry[0]["actor_kind"], "system", "{entry:?}");
    assert_eq!(entry[0]["details"]["schedule"], "monthly");
    assert_eq!(entry[0]["details"]["files"], 0);

    let id: Uuid = sqlx::query_scalar("SELECT id FROM server_changes")
        .fetch_one(&world.fleet.pool)
        .await
        .expect("the change");
    stopped(&world, id).await;
    backed_up(&world, id).await;
    started(&world, id, 2, State::Running).await;
    let done = change(&world, id, "succeeded").await;
    assert_eq!(
        done["notes"],
        json!(["No file matched, so nothing was removed."])
    );
    assert_eq!(there(&world, &KEPT), [true, true, true]);
}

/// The panel is killed at `step` of a wipe.
async fn restarted(pool: PgPool, step: &str) {
    let mut world = wiping(&pool, &puppet()).await;
    let id = run(&world).await;
    change(&world, id, "stopping").await;
    match step {
        "stopping" => {}
        "backing_up" => {
            stopped(&world, id).await;
            backup_asked(&world, id).await;
        }
        "installing" => {
            stopped(&world, id).await;
            let backup = backup_asked(&world, id).await;
            // The node removes, and its answer never comes.
            world.node.script(|script| script.silent = true);
            world
                .node
                .made(backup, world.server, made(b"archive", Vec::new()))
                .await;
            world
                .node
                .until("the removal", |seen| {
                    let mut asked = seen.requests.iter();
                    asked.any(|one| operation(one) == "remove").then_some(())
                })
                .await;
        }
        _ => {
            stopped(&world, id).await;
            backed_up(&world, id).await;
            change(&world, id, "starting").await;
        }
    }
    restart(&mut world).await;

    let failed = change(&world, id, "failed").await;
    assert_eq!(
        failed["error"],
        "The panel was restarted while it was at work."
    );
    let backed = matches!(step, "installing" | "starting");
    assert_eq!(failed["can_roll_back"], backed, "{step}");
    // Removed only once there was a backup to bring it back.
    let removed = backed;
    assert_eq!(there(&world, &WORLD), [!removed, !removed], "{step}");
    // Between the two the files may be half removed: left off, to be rolled back.
    let wanted = if step == "installing" {
        "offline"
    } else {
        "running"
    };
    assert_eq!(wished(&world).await, wanted, "{step}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_while_a_wipe_stops_the_server(pool: PgPool) {
    restarted(pool, "stopping").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_while_a_wipe_backs_up(pool: PgPool) {
    restarted(pool, "backing_up").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_while_a_wipe_removes(pool: PgPool) {
    restarted(pool, "installing").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_while_a_wiped_server_starts(pool: PgPool) {
    restarted(pool, "starting").await;
}
