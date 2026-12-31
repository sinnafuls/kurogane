//! Changes that can be undone, from `docs/api/changes.md`. The node is a fake that says what the
//! test tells it to, and the lists of versions are answered from memory.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::http::Method;
use kurogane::AppState;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{FileOutcome, backup_request, file_request};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_rustls::{TlsAcceptor, rustls};
use uuid::Uuid;

use crate::{
    backups::made, filenode::*, fleet::*, people::assert_status, socket::listen, support::*,
};

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

pub(crate) fn seed(world: &World) {
    let described = |id: &str| format!("https://piston-meta.mojang.com/test/{id}.json");
    let versions: Vec<Value> = ["1.21.1", "1.20.1", "1.12.2"]
        .iter()
        .map(|id| json!({ "id": id, "type": "release", "url": described(id) }))
        .collect();
    let state = &world.fleet.state;
    let put = |url: &str, body: Value| state.seed_software(url, body.to_string().into_bytes());
    put(MANIFEST, json!({ "versions": versions }));
    for (id, java) in [("1.21.1", 21), ("1.20.1", 17), ("1.12.2", 8)] {
        put(
            &described(id),
            json!({ "javaVersion": { "majorVersion": java } }),
        );
    }
    let all = json!(["1.12.2", "1.20.1", "1.21.1"]);
    put(
        "https://fill.papermc.io/v3/projects/paper",
        json!({ "versions": { "1": all } }),
    );
    put(
        "https://api.purpurmc.org/v2/purpur",
        json!({ "versions": all }),
    );
    put(
        "https://meta.fabricmc.net/v2/versions/game",
        json!([{ "version": "1.21.1" }]),
    );
    put(
        "https://meta.fabricmc.net/v2/versions/loader/1.21.1",
        json!([
            { "loader": { "version": "0.19.0-beta.1", "stable": false } },
            { "loader": { "version": "0.18.4", "stable": true } }
        ]),
    );
}

pub(crate) async fn world(pool: &PgPool) -> World {
    let world = World::new(pool).await;
    seed(&world);
    world
}

fn count(node: &FileNode, wanted: &str) -> usize {
    let seen = node.seen.lock().expect("seen");
    seen.commands
        .iter()
        .filter(|command| kind(command) == wanted)
        .count()
}

pub(crate) async fn commanded(node: &FileNode, wanted: &str, nth: usize) {
    node.until(wanted, |seen| {
        let found = seen.commands.iter().filter(|c| kind(c) == wanted).count();
        (found >= nth).then_some(())
    })
    .await;
}

async fn ask(world: &World, kind: &str, version: &str) -> Reply {
    let path = format!("/servers/{}/software", world.server);
    let body = json!({ "kind": kind, "version": version });
    world.fleet.post(&world.owner, &path, &body).await
}

/// Asks for Purpur, and returns the change's ID.
pub(crate) async fn begin(world: &World) -> Uuid {
    let body = assert_status(&ask(world, "purpur", "1.20.1").await, 202).json();
    assert_eq!(body["status"], "preparing", "{body}");
    assert_eq!(body["title"], "Purpur 1.20.1");
    uuid(&body["id"])
}

pub(crate) async fn change(world: &World, id: Uuid, status: &str) -> Value {
    let path = format!("/servers/{}/changes", world.server);
    let of = |body: &Value| {
        body.as_array()
            .expect("the changes")
            .iter()
            .find(|change| change["id"] == json!(id))
            .cloned()
    };
    let body = world
        .fleet
        .until(&path, status, |body| {
            of(body).is_some_and(|change| change["status"] == status)
        })
        .await;
    of(&body).expect("the change")
}

pub(crate) async fn stopped(world: &World, id: Uuid) {
    change(world, id, "stopping").await;
    commanded(&world.node, "stop", 1).await;
    world.node.report(world.server, State::Offline).await;
}

/// Waits for the change's backup to be asked for, and returns its ID.
pub(crate) async fn backup_asked(world: &World, id: Uuid) -> Uuid {
    change(world, id, "backing_up").await;
    let request = world.node.backup_request("backup", 1).await;
    request.id.parse().expect("a backup")
}

pub(crate) async fn backed_up(world: &World, id: Uuid) -> Uuid {
    let backup = backup_asked(world, id).await;
    world
        .node
        .made(backup, world.server, made(b"archive", Vec::new()))
        .await;
    backup
}

/// Waits for the reinstall of the change, and ends it in `end`.
pub(crate) async fn installed(world: &World, id: Uuid, end: State) {
    change(world, id, "installing").await;
    commanded(&world.node, "install", 2).await;
    world.node.report(world.server, State::Installing).await;
    world.fleet.server_state(world.server, "installing").await;
    world.node.report(world.server, end).await;
}

pub(crate) async fn started(world: &World, id: Uuid, nth: usize, end: State) {
    change(world, id, "starting").await;
    commanded(&world.node, "start", nth).await;
    world.node.report(world.server, State::Starting).await;
    world.node.report(world.server, end).await;
}

/// A rollback stays `rolling_back` while it starts the server again.
pub(crate) async fn started_again(world: &World, nth: usize) {
    commanded(&world.node, "start", nth).await;
    world.node.report(world.server, State::Starting).await;
    world.node.report(world.server, State::Running).await;
}

/// Asks for the rollback, and lets the node restore.
async fn roll_back(world: &World, id: Uuid, nth: usize, error: &str) {
    let path = format!("/servers/{}/changes/{id}/rollback", world.server);
    let reply = world.fleet.post(&world.owner, &path, &json!({})).await;
    assert_status(&reply, 202);
    let restore = world.node.backup_request("restore", nth).await;
    assert!(matches!(
        restore.operation,
        Some(backup_request::Operation::Restore(_))
    ));
    let job = restore.id.parse().expect("a job");
    world.node.job(job, world.server, 100, true, error).await;
}

async fn startup(world: &World) -> Value {
    world
        .fleet
        .read(&format!("/servers/{}/startup", world.server))
        .await
}

async fn software(world: &World) -> Value {
    world
        .fleet
        .read(&format!("/servers/{}/software", world.server))
        .await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn software_and_its_versions_are_listed(pool: PgPool) {
    let world = world(&pool).await;
    let now = software(&world).await;
    assert_eq!(now["kind"], "paper", "{now}");
    assert_eq!(now["kinds"].as_array().expect("kinds").len(), 7);

    let path = format!("/servers/{}/software/fabric/versions", world.server);
    let body = world.fleet.read(&path).await;
    assert_eq!(
        body["versions"],
        json!([{ "version": "1.21.1", "java": 21 }])
    );
    assert_eq!(
        body["loaders"][0],
        json!({ "version": "0.19.0-beta.1", "stable": false })
    );
    assert_eq!(body["loaders"][1]["stable"], true);

    assert_invalid_fields(&ask(&world, "purpur", "1.99").await, &["version"]);
    let path = format!("/servers/{}/software", world.server);
    let body = json!({ "kind": "fabric", "version": "1.21.1", "loader": "9.9" });
    let reply = world.fleet.post(&world.owner, &path, &body).await;
    assert_invalid_fields(&reply, &["loader"]);
    assert_eq!(world.fleet.count("server_changes").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_change_stops_backs_up_installs_and_starts(pool: PgPool) {
    let world = world(&pool).await;
    let web = listen(&world.fleet).await;
    let mut socket = web.open(world.server, &world.owner).await;

    let id = begin(&world).await;
    let sent = socket.of_type("change").await;
    assert_eq!(sent["change"]["id"], json!(id), "{sent}");
    stopped(&world, id).await;
    let backup = backed_up(&world, id).await;
    installed(&world, id, State::Offline).await;
    started(&world, id, 2, State::Running).await;
    let done = change(&world, id, "succeeded").await;

    assert_eq!(done["can_roll_back"], true, "{done}");
    assert_eq!(done["created_by"], "owner");
    assert_eq!(done["progress"], 100);
    // The server had a newer Minecraft.
    assert!(
        done["notes"][0].as_str().expect("a note").contains("older"),
        "{done}"
    );
    let now = software(&world).await;
    assert_eq!(now["kind"], "purpur", "{now}");
    assert_eq!(now["version"], "1.20.1");
    assert_eq!(
        startup(&world).await["image"],
        "ghcr.io/pterodactyl/yolks:java_17"
    );
    let backups = world
        .fleet
        .read(&format!("/servers/{}/backups", world.server))
        .await;
    assert_eq!(backups["items"][0]["id"], json!(backup), "{backups}");
    assert_eq!(backups["items"][0]["name"], "Before Purpur 1.20.1");
    // A socket opened later is told of it.
    let mut later = web.open(world.server, &world.owner).await;
    assert_eq!(
        later.of_type("change").await["change"]["status"],
        "succeeded"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_backup_that_is_not_complete_fails_the_change(pool: PgPool) {
    let world = world(&pool).await;
    let before = startup(&world).await;

    let id = begin(&world).await;
    stopped(&world, id).await;
    let backup = backup_asked(&world, id).await;
    let mut partial = made(b"archive", Vec::new());
    partial.complete = false;
    world.node.made(backup, world.server, partial).await;

    let failed = change(&world, id, "failed").await;
    assert!(
        failed["error"].as_str().expect("why").contains("backup"),
        "{failed}"
    );
    assert_eq!(failed["can_roll_back"], false);
    // It was on, so it is started again with everything as it was.
    commanded(&world.node, "start", 2).await;
    assert_eq!(startup(&world).await, before);
    assert_eq!(count(&world.node, "install"), 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_failed_install_is_rolled_back_also_after_a_failed_restore(pool: PgPool) {
    let world = world(&pool).await;
    let before = startup(&world).await;

    let id = begin(&world).await;
    stopped(&world, id).await;
    backed_up(&world, id).await;
    installed(&world, id, State::InstallFailed).await;
    let failed = change(&world, id, "failed").await;
    assert_eq!(failed["can_roll_back"], true, "{failed}");

    roll_back(&world, id, 1, "The archive is damaged.").await;
    let failed = change(&world, id, "failed").await;
    assert!(
        failed["error"].as_str().expect("why").contains("damaged"),
        "{failed}"
    );
    // None of the settings is put back while the files are not.
    assert_eq!(software(&world).await["kind"], "purpur");
    assert_eq!(failed["can_roll_back"], true);

    roll_back(&world, id, 2, "").await;
    started_again(&world, 2).await;
    change(&world, id, "rolled_back").await;
    assert_eq!(startup(&world).await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_crash_and_a_slow_start_fail_and_both_can_be_rolled_back(pool: PgPool) {
    let world = world(&pool).await;
    let before = startup(&world).await;

    let id = begin(&world).await;
    stopped(&world, id).await;
    backed_up(&world, id).await;
    installed(&world, id, State::Offline).await;
    started(&world, id, 2, State::Crashed).await;
    let failed = change(&world, id, "failed").await;
    assert_eq!(failed["error"], "The server crashed while starting.");

    world.fleet.state.set_start_within(Duration::from_secs(1));
    roll_back(&world, id, 1, "").await;
    // It is never ready.
    let failed = change(&world, id, "failed").await;
    assert_eq!(failed["error"], "The server was not ready in time.");
    assert_eq!(startup(&world).await, before);
    assert_eq!(failed["can_roll_back"], true);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_successful_change_is_rolled_back_once(pool: PgPool) {
    let world = world(&pool).await;
    let before = startup(&world).await;
    let id = begin(&world).await;
    stopped(&world, id).await;
    backed_up(&world, id).await;
    installed(&world, id, State::Offline).await;
    started(&world, id, 2, State::Running).await;
    change(&world, id, "succeeded").await;

    let path = format!("/servers/{}/changes/{id}/rollback", world.server);
    assert_status(
        &world.fleet.post(&world.owner, &path, &json!({})).await,
        202,
    );
    change(&world, id, "rolling_back").await;
    commanded(&world.node, "stop", 2).await;
    world.node.report(world.server, State::Offline).await;
    let restore = world.node.backup_request("restore", 1).await;
    let job = restore.id.parse().expect("a job");
    world.node.job(job, world.server, 100, true, "").await;
    started_again(&world, 3).await;
    change(&world, id, "rolled_back").await;
    assert_eq!(startup(&world).await, before);

    // Once rolled back there is nothing more to undo.
    let reply = world.fleet.post(&world.owner, &path, &json!({})).await;
    assert_problem(&reply, 409, "conflict");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn everything_that_would_get_in_the_way_is_refused(pool: PgPool) {
    let world = world(&pool).await;
    let spare = FileNode::join(&world.fleet, world.port, "paris-01").await;
    let id = begin(&world).await;
    change(&world, id, "stopping").await;
    let server = world.server;
    let at = |rest: &str| format!("/servers/{server}{rest}");
    let admin = &world.fleet.admin;
    let refused = [
        ("/power", json!({ "action": "start" })),
        ("/power", json!({ "action": "stop" })),
        ("/power", json!({ "action": "restart" })),
        ("/reinstall", json!({ "name": "smp" })),
        ("/move", json!({ "node_id": spare.id })),
        ("/backups", json!({ "name": "mine" })),
        ("/files/directories", json!({ "path": "/new" })),
        ("/software", json!({ "kind": "paper", "version": "1.21.1" })),
    ];
    for (path, body) in refused {
        let reply = world.fleet.post(admin, &at(path), &body).await;
        assert_eq!(reply.status, 409, "{path}: {reply:?}");
    }
    let settings = json!({ "variables": { "MINECRAFT_VERSION": "1.21.1" } });
    let patch = world
        .fleet
        .request(
            Method::PATCH,
            &at("/startup"),
            Some(&world.owner),
            Some(&settings),
        )
        .await;
    assert_problem(&patch, 409, "conflict");
    assert_problem(&world.put("/a.txt", b"x").await, 409, "conflict");
    stopped(&world, id).await;
    let backup = backup_asked(&world, id).await;
    let delete = world
        .fleet
        .request(
            Method::DELETE,
            &at(&format!("/backups/{backup}")),
            Some(admin),
            None,
        )
        .await;
    assert_problem(&delete, 409, "conflict");
    change(&world, id, "backing_up").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_change_is_cancelled_only_before_files_are_changed(pool: PgPool) {
    let world = world(&pool).await;
    let id = begin(&world).await;
    let cancel = format!("/servers/{}/changes/{id}/cancel", world.server);
    stopped(&world, id).await;
    backup_asked(&world, id).await;

    let reply = world.fleet.post(&world.owner, &cancel, &json!({})).await;
    assert_status(&reply, 204);
    let failed = change(&world, id, "failed").await;
    assert_eq!(failed["error"], "It was cancelled.");
    world.node.backup_request("cancel", 1).await;
    commanded(&world.node, "start", 2).await;
    assert_eq!(count(&world.node, "install"), 1);

    world.node.report(world.server, State::Running).await;
    world.fleet.server_state(world.server, "running").await;
    let second = begin(&world).await;
    change(&world, second, "stopping").await;
    commanded(&world.node, "stop", 2).await;
    world.node.report(world.server, State::Offline).await;
    change(&world, second, "backing_up").await;
    let request = world.node.backup_request("backup", 2).await;
    let backup = request.id.parse().expect("a backup");
    let done = made(b"archive", Vec::new());
    world.node.made(backup, world.server, done).await;
    change(&world, second, "installing").await;
    let cancel = format!("/servers/{}/changes/{second}/cancel", world.server);
    let reply = world.fleet.post(&world.owner, &cancel, &json!({})).await;
    assert_problem(&reply, 409, "conflict");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_kill_and_an_admins_delete_fail_the_change(pool: PgPool) {
    let world = world(&pool).await;
    let id = begin(&world).await;
    change(&world, id, "stopping").await;
    let reply = world.fleet.power(&world.owner, world.server, "kill").await;
    assert_status(&reply, 202);
    let failed = change(&world, id, "failed").await;
    assert_eq!(failed["error"], "The server was killed.");
    commanded(&world.node, "kill", 1).await;
    world.node.report(world.server, State::Offline).await;
    world.fleet.server_state(world.server, "offline").await;

    let second = begin(&world).await;
    change(&world, second, "backing_up").await;
    let admin = &world.fleet.admin;
    let reply = world.fleet.delete_server(admin, world.server, "smp").await;
    assert_status(&reply, 202);
}

/// A process that is killed says goodbye to nobody, so the old panel is not told.
pub(crate) async fn restart(world: &mut World) {
    let config = fleet_config(&world.fleet.data);
    world.fleet.state = AppState::new(world.fleet.pool.clone(), config);
    start_services(&world.fleet.state).await;
    world.fleet.panel = Panel::from_state(world.fleet.state.clone());
}

/// A restart fails whatever is past waiting, and what it failed can be rolled back.
async fn restarted(pool: PgPool, step: &str) {
    let mut world = world(&pool).await;
    let id = begin(&world).await;
    change(&world, id, "stopping").await;
    if step != "stopping" {
        stopped(&world, id).await;
        change(&world, id, "backing_up").await;
    }
    if matches!(step, "installing" | "starting" | "rolling_back") {
        backed_up(&world, id).await;
        change(&world, id, "installing").await;
    }
    if matches!(step, "starting" | "rolling_back") {
        installed(&world, id, State::Offline).await;
        change(&world, id, "starting").await;
    }
    if step == "rolling_back" {
        started(&world, id, 2, State::Crashed).await;
        change(&world, id, "failed").await;
        let path = format!("/servers/{}/changes/{id}/rollback", world.server);
        assert_status(
            &world.fleet.post(&world.owner, &path, &json!({})).await,
            202,
        );
        world.node.backup_request("restore", 1).await;
    }

    restart(&mut world).await;

    let failed = change(&world, id, "failed").await;
    assert_eq!(
        failed["error"], "The panel was restarted while it was at work.",
        "{step}"
    );
    let has_backup = !matches!(step, "stopping" | "backing_up");
    assert_eq!(failed["can_roll_back"], has_backup, "{step}");
    if !has_backup {
        // Nothing was changed, so a server that was on is still wanted on.
        let wished: String = sqlx::query_scalar("SELECT desired_state FROM servers WHERE id = $1")
            .bind(world.server)
            .fetch_one(&world.fleet.pool)
            .await
            .expect("the server");
        assert_eq!(wished, "running", "{step}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_while_stopping(pool: PgPool) {
    restarted(pool, "stopping").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_while_backing_up(pool: PgPool) {
    restarted(pool, "backing_up").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_while_installing(pool: PgPool) {
    restarted(pool, "installing").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_while_starting(pool: PgPool) {
    restarted(pool, "starting").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_while_rolling_back(pool: PgPool) {
    restarted(pool, "rolling_back").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_while_preparing_goes_on(pool: PgPool) {
    let mut world = world(&pool).await;
    let id = begin(&world).await;
    change(&world, id, "stopping").await;
    sqlx::query("UPDATE server_changes SET status = 'preparing' WHERE id = $1")
        .bind(id)
        .execute(&world.fleet.pool)
        .await
        .expect("set back");
    restart(&mut world).await;
    // Past preparing, to where it needs the node that has not come back.
    let failed = change(&world, id, "failed").await;
    assert_eq!(failed["error"], "The node is not connected.");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn changes_need_their_permissions(pool: PgPool) {
    let world = world(&pool).await;
    let reader = world.fleet.user("reader").await;
    let stranger = world.fleet.user("stranger").await;
    world
        .fleet
        .share(world.server, &reader, &["startup.read", "startup.write"])
        .await;
    let base = format!("/servers/{}", world.server);
    let id = Uuid::now_v7();
    let ask = json!({ "kind": "purpur", "version": "1.20.1" });
    for path in ["/software", "/changes", "/software/paper/versions"] {
        let path = format!("{base}{path}");
        assert_eq!(world.fleet.get(&reader, &path).await.status, 200, "{path}");
        let hidden = world.fleet.get(&stranger, &path).await;
        assert_problem(&hidden, 404, "not_found");
    }
    for (path, body) in [
        ("/software".to_owned(), ask),
        (format!("/changes/{id}/rollback"), json!({})),
        (format!("/changes/{id}/cancel"), json!({})),
    ] {
        let path = format!("{base}{path}");
        let refused = world.fleet.post(&reader, &path, &body).await;
        assert_problem(&refused, 403, "forbidden");
    }
}

// The file steps, against a small HTTPS server of the test's own.

/// What was asked of the test's server: each path, with the key that came with it.
type Asked = Arc<Mutex<Vec<(String, Option<String>)>>>;

async fn sources(world: &World) -> (u16, Asked) {
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])
            .expect("a certificate");
    world.fleet.state.trust_for_downloads(cert.der().to_vec());
    #[expect(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            signing_key.serialize_der().try_into().expect("a key"),
        )
        .expect("a server");
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let asked = Asked::default();
    let noted = asked.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let noted = noted.clone();
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(stream).await else {
                    return;
                };
                let mut request = [0; 4096];
                let read = stream.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]);
                let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
                let key = request
                    .lines()
                    .find_map(|line| line.strip_prefix("x-api-key: "))
                    .map(str::to_owned);
                noted.lock().expect("asked").push((path.clone(), key));
                let moved = |to: &str| {
                    format!(
                        "302 Found\r\nLocation: https://{to}:{port}/mod.jar\r\n\
                         Content-Length: 0\r\n\r\n"
                    )
                };
                let answer = match Some(path.as_str()) {
                    Some("/mod.jar") => "200 OK\r\nContent-Length: 3\r\n\r\nabc".to_owned(),
                    Some("/moved") => moved("localhost"),
                    Some("/away") => moved("127.0.0.1"),
                    _ => "404 Not Found\r\nContent-Length: 0\r\n\r\n".to_owned(),
                };
                let answer = format!("HTTP/1.1 {answer}");
                let _ = stream.write_all(answer.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (port, asked)
}

const SHA1_OF_ABC: &str = "a9993e364706816aba3e25717850c26c9cd0d89d";

fn download(port: u16, path: &str, sha1: &str, max: u64) -> Value {
    json!({
        "step": "download",
        "url": format!("https://localhost:{port}{path}"),
        "path": "mods/mod.jar",
        "hashes": [{ "kind": "sha1", "hex": sha1 }],
        "hosts": ["localhost"],
        "max_bytes": max
    })
}

/// Runs the steps as a change on the server, up to where they begin.
async fn files(world: &World, steps: Value, nth: usize) -> Uuid {
    let id = world
        .fleet
        .state
        .begin_file_change(world.server, world.owner.id, steps)
        .await
        .expect("a change");
    change(world, id, "stopping").await;
    commanded(&world.node, "stop", nth).await;
    world.node.report(world.server, State::Offline).await;
    change(world, id, "backing_up").await;
    let request = world.node.backup_request("backup", nth).await;
    let backup = request.id.parse().expect("a backup");
    let done = made(b"archive", Vec::new());
    world.node.made(backup, world.server, done).await;
    id
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn file_steps_remove_download_unpack_and_trash(pool: PgPool) {
    let world = world(&pool).await;
    let (port, _) = sources(&world).await;
    let steps = json!([
        { "step": "remove", "paths": ["mods/old.jar"] },
        download(port, "/moved", SHA1_OF_ABC, 1000),
        { "step": "unpack", "archive": "pack.zip", "folder": "overrides",
          "destination": "", "format": "zip" },
        { "step": "trash", "paths": ["pack.zip"] }
    ]);
    let id = files(&world, steps, 1).await;

    let extract = world
        .node
        .until("the unpacking", |seen| {
            seen.requests
                .iter()
                .find(|request| operation(request) == "extract")
                .cloned()
        })
        .await;
    match &extract.operation {
        Some(file_request::Operation::Extract(extract)) => {
            assert_eq!(extract.folder, "overrides");
        }
        other => panic!("{other:?}"),
    }
    let job = extract.id.parse().expect("a job");
    world.node.job(job, world.server, 100, true, "").await;
    started(&world, id, 2, State::Running).await;
    change(&world, id, "succeeded").await;

    assert_eq!(
        world.node.file("mods/mod.jar").expect("the mod").data,
        b"abc"
    );
    let trashed: Vec<bool> = world
        .node
        .requests()
        .iter()
        .filter_map(|request| match &request.operation {
            Some(file_request::Operation::Remove(remove)) => Some(remove.trash),
            _ => None,
        })
        .collect();
    assert_eq!(trashed, [false, true]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_refused_second_change_leaves_the_first_its_hold(pool: PgPool) {
    let world = world(&pool).await;
    let steps = json!([{ "step": "remove", "paths": ["mods/old.jar"] }]);
    let state = &world.fleet.state;
    let id = state
        .begin_file_change(world.server, world.owner.id, steps)
        .await
        .expect("a change");
    change(&world, id, "stopping").await;
    let second = ask(&world, "paper", "1.21.1").await;
    assert_problem(&second, 409, "conflict");

    stopped(&world, id).await;
    backed_up(&world, id).await;
    started(&world, id, 2, State::Running).await;
    change(&world, id, "succeeded").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_download_that_is_not_what_it_should_be_is_never_put_in_place(pool: PgPool) {
    let world = world(&pool).await;
    let (port, _) = sources(&world).await;
    let wrong = "0".repeat(40);
    let cases = [
        ("/mod.jar", wrong.as_str(), 1000, "hash differs"),
        ("/away", SHA1_OF_ABC, 1000, "may not be downloaded"),
        ("/mod.jar", SHA1_OF_ABC, 2, "larger than it may be"),
        ("/nothing", SHA1_OF_ABC, 1000, "answered 404"),
    ];
    for (at, (path, sha1, max, why)) in cases.into_iter().enumerate() {
        let id = files(&world, json!([download(port, path, sha1, max)]), at + 1).await;
        let failed = change(&world, id, "failed").await;
        assert!(
            failed["error"].as_str().expect("why").contains(why),
            "{failed}"
        );
        assert!(world.node.file("mods/mod.jar").is_none(), "{why}");
        world.node.report(world.server, State::Running).await;
        world.fleet.server_state(world.server, "running").await;
    }
    let upload = world.node.uploaded().await;
    assert_eq!(upload.end, Some(i32::from(FileOutcome::Failed)));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_sources_key_stays_with_the_first_host(pool: PgPool) {
    let world = world(&pool).await;
    let (port, asked) = sources(&world).await;
    world.fleet.state.set_download_key("curseforge", "secret");
    // Redirected to a host that may serve the file but must not see the key.
    let mut step = download(port, "/away", SHA1_OF_ABC, 1000);
    step["hosts"] = json!(["localhost", "127.0.0.1"]);
    step["key_from"] = json!("curseforge");

    let id = files(&world, json!([step]), 1).await;
    started(&world, id, 2, State::Running).await;
    change(&world, id, "succeeded").await;

    let asked = asked.lock().expect("asked").clone();
    let wanted = [
        ("/away".to_owned(), Some("secret".to_owned())),
        ("/mod.jar".to_owned(), None),
    ];
    assert_eq!(asked, wanted);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_the_latest_backup_of_a_change_is_kept_and_it_counts_for_no_limit(pool: PgPool) {
    let world = world(&pool).await;
    sqlx::query("UPDATE servers SET backup_limit = 0")
        .execute(&world.fleet.pool)
        .await
        .expect("no backups");
    let first = files(&world, json!([]), 1).await;
    started(&world, first, 2, State::Running).await;
    change(&world, first, "succeeded").await;

    let second = files(&world, json!([]), 2).await;
    started(&world, second, 3, State::Running).await;
    change(&world, second, "succeeded").await;

    assert_eq!(
        change(&world, first, "succeeded").await["can_roll_back"],
        false
    );
    let replaced: Vec<bool> = sqlx::query_scalar(
        "SELECT status = 'complete' FROM backups WHERE change_id IS NOT NULL ORDER BY id",
    )
    .fetch_all(&world.fleet.pool)
    .await
    .expect("the backups");
    assert_eq!(replaced.last(), Some(&true), "{replaced:?}");
    assert_eq!(
        replaced.iter().filter(|kept| **kept).count(),
        1,
        "{replaced:?}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_download_without_a_hash_is_not_asked_for(pool: PgPool) {
    let world = world(&pool).await;
    let (port, asked) = sources(&world).await;
    let mut step = download(port, "/mod.jar", SHA1_OF_ABC, 1000);
    step["hashes"] = json!([]);

    let id = files(&world, json!([step]), 1).await;

    let failed = change(&world, id, "failed").await;
    assert_eq!(
        failed["error"],
        "mods/mod.jar has no published hash, so it cannot be checked."
    );
    assert!(asked.lock().expect("asked").is_empty());
    assert!(world.node.file("mods/mod.jar").is_none());
}
