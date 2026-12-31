//! Creating, running, reinstalling and deleting servers, from `docs/api/servers.md` and the
//! reconciliation rules of `docs/nodes.md`.

use std::{collections::HashSet, time::Duration};

use axum::http::Method;
use futures_util::future::join_all;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{CommandOutcome, ServerSpec, StopMethod, command::Action, stop_method};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{fleet::*, support::*};

// The contract does not settle these. The lead leans this way.

/// A `port` that is not one of the node's allocations.
const NO_SUCH_PORT: u16 = 422;
/// The node is connected but does not answer the command in time.
const NO_ANSWER: u16 = 503;
/// Deleting a server whose delete is already under way.
const DELETE_TWICE: (u16, &str) = (409, "conflict");

/// Long enough for a command that should not have been sent to show up.
pub async fn settle() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}

const PERMISSIONS: [&str; 32] = [
    "console.read",
    "console.write",
    "power.start",
    "power.stop",
    "power.restart",
    "power.kill",
    "files.read",
    "files.write",
    "files.sftp",
    "startup.read",
    "startup.write",
    "startup.command",
    "backups.read",
    "backups.create",
    "backups.restore",
    "backups.download",
    "backups.delete",
    "backups.settings",
    "schedules.read",
    "schedules.write",
    "alerts.write",
    "network.read",
    "network.write",
    "databases.read",
    "databases.write",
    "databases.password",
    "mods.install",
    "members.manage",
    "activity.read",
    "server.rename",
    "server.reinstall",
    "server.delete",
];

fn assert_all_permissions(server: &Value) {
    let mut got: Vec<&str> = server["permissions"]
        .as_array()
        .expect("permissions")
        .iter()
        .map(|p| p.as_str().expect("a permission"))
        .collect();
    got.sort_unstable();
    let mut all = PERMISSIONS;
    all.sort_unstable();
    assert_eq!(got, all);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn creating_returns_the_server_and_its_install_job(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let template = fleet.template().await;
    let body = fleet.server_body(node.id, "Survival SMP").await;

    let created = fleet.create(&body).await;

    let server = &created.body["server"];
    assert_eq!(server["name"], "Survival SMP");
    assert_eq!(server["owner_id"], fleet.admin.id.to_string());
    assert_eq!(
        server["node"],
        json!({ "id": node.id, "name": "london-01" })
    );
    assert_eq!(
        server["template"],
        json!({
            "id": template["id"],
            "name": "Minecraft (Paper)",
            "symbol": "Mc",
            "capabilities": ["minecraft-java", "plugins"]
        })
    );
    assert_eq!(server["image"], "ghcr.io/pterodactyl/yolks:java_25");
    assert_eq!(server["address"], format!("203.0.113.10:{FIRST_PORT}"));
    assert_eq!(server["limits"], body["limits"]);
    assert!(server["stats"].is_null());
    assert_eq!(server["suspended"], false);
    assert_all_permissions(server);
    timestamp(&server["created_at"]);
    timestamp(&server["status"]["changed_at"]);
    assert!(
        ["created", "installing"].contains(&server["status"]["state"].as_str().expect("state")),
        "{server}"
    );

    let job = &created.body["job"];
    assert_eq!(job["kind"], "install");
    assert_eq!(job["server_id"], server["id"]);
    assert!(["pending", "running"].contains(&job["status"].as_str().expect("status")));
    assert!(job["error"].is_null());
    assert!(job["finished_at"].is_null());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_node_gets_the_settings_and_then_the_install(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let created = fleet.create(&fleet.server_body(node.id, "smp").await).await;
    node.wait_for(created.server, "install", 1).await;

    let commands = node.commands();
    let kinds: Vec<&str> = commands.iter().map(kind).collect();
    assert_eq!(kinds, ["apply", "install"]);
    let ids: HashSet<&str> = commands.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids.len(), 2);
    for id in ids {
        Uuid::parse_str(id).expect("a command ID is a UUID");
    }
    let Some(Action::Apply(spec)) = &commands[0].action else {
        panic!("not an apply: {:?}", commands[0]);
    };
    let ServerSpec {
        image,
        startup,
        environment,
        ports,
        limits,
        ready_contains,
        stop,
        install,
        config_files,
        mounts,
        sleep,
        private_network,
    } = spec;
    assert!(private_network.is_none(), "{private_network:?}");
    assert!(sleep.is_none(), "{sleep:?}");
    assert!(mounts.is_empty(), "{mounts:?}");
    assert_eq!(image, "ghcr.io/pterodactyl/yolks:java_25");
    assert_eq!(
        startup,
        "java -Xms128M -XX:MaxRAMPercentage=75.0 -jar server.jar nogui"
    );
    for (key, value) in [
        ("EULA", "true"),
        ("MINECRAFT_VERSION", "26.3"),
        ("SERVER_MEMORY", "2048"),
        // A container is on a bridge network and cannot bind the node's own address.
        ("SERVER_IP", "0.0.0.0"),
        ("SERVER_PORT", "25640"),
    ] {
        assert_eq!(
            environment.get(key).map(String::as_str),
            Some(value),
            "{key}"
        );
    }
    let mut bound: Vec<(&str, u32, bool)> = ports
        .iter()
        .map(|p| (p.ip.as_str(), p.port, p.udp))
        .collect();
    bound.sort_unstable();
    assert_eq!(
        bound,
        [("127.0.0.1", 25640, false), ("127.0.0.1", 25640, true)]
    );
    let limits = limits.expect("limits");
    assert_eq!(limits.memory_bytes, 2 * GIB as u64);
    assert_eq!(limits.cpu_percent, 200);
    assert_eq!(limits.disk_bytes, 10 * GIB as u64);
    assert!(limits.processes > 0, "a process limit is always set");
    assert_eq!(ready_contains, &["Done ("]);
    assert_eq!(
        stop,
        &Some(StopMethod {
            method: Some(stop_method::Method::Command("stop".to_owned())),
            timeout_seconds: 60,
        })
    );
    let install = install.as_ref().expect("an install");
    assert_eq!(install.image, "ghcr.io/pterodactyl/yolks:java_25");
    assert_eq!(install.entrypoint, "bash");
    assert!(
        install.script.starts_with("#!/bin/bash"),
        "the script itself"
    );
    assert_eq!(install.timeout_seconds, 600);
    let set = |path: &str, key: &str| {
        config_files
            .iter()
            .find(|file| file.path == path)
            .and_then(|file| file.set.get(key))
            .map(String::as_str)
    };
    assert_eq!(set("eula.txt", "eula"), Some("true"));
    assert_eq!(set("server.properties", "server-port"), Some("25640"));
    assert_eq!(set("server.properties", "server-ip"), Some(""));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn chosen_image_port_and_variables_are_used(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let mut body = fleet.server_body(node.id, "smp").await;
    body["image"] = json!("ghcr.io/pterodactyl/yolks:java_21");
    body["port"] = json!(25645);
    body["variables"]["MINECRAFT_VERSION"] = json!("1.21.4");

    let created = fleet.create(&body).await;

    assert_eq!(
        created.body["server"]["image"],
        "ghcr.io/pterodactyl/yolks:java_21"
    );
    assert_eq!(created.body["server"]["address"], "203.0.113.10:25645");
    let apply = node.wait_for(created.server, "apply", 1).await;
    let Some(Action::Apply(spec)) = apply.action else {
        panic!("not an apply");
    };
    assert_eq!(spec.image, "ghcr.io/pterodactyl/yolks:java_21");
    assert_eq!(spec.environment["MINECRAFT_VERSION"], "1.21.4");
    assert_eq!(spec.environment["SERVER_PORT"], "25645");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_install_that_succeeds_is_followed_by_a_start(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let created = fleet.installing(&node, "smp").await;
    fleet.job_status(created.job, "running").await;
    assert_eq!(node.kinds(created.server), ["apply", "install"]);

    node.report(created.server, State::Offline).await;
    node.wait_for(created.server, "start", 1).await;
    node.report(created.server, State::Starting).await;
    fleet.server_state(created.server, "starting").await;
    node.report(created.server, State::Running).await;

    let server = fleet.server_state(created.server, "running").await;
    timestamp(&server["status"]["started_at"]);
    let job = fleet.job_status(created.job, "succeeded").await;
    assert!(job["error"].is_null());
    timestamp(&job["finished_at"]);
    settle().await;
    assert_eq!(node.kinds(created.server), ["apply", "install", "start"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_failed_install_fails_the_job_and_starts_nothing(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let created = fleet.installing(&node, "smp").await;
    let mut failed = FakeNode::status(created.server, State::InstallFailed);
    failed.exit_code = Some(1);
    failed.problem = "The install script exited with code 1.".to_owned();

    node.report_status(created.server, State::InstallFailed, failed)
        .await;

    let server = fleet.server_state(created.server, "install_failed").await;
    assert_eq!(
        server["status"]["problem"],
        "The install script exited with code 1."
    );
    assert_eq!(server["status"]["exit_code"], 1);
    let job = fleet.job_status(created.job, "failed").await;
    assert!(
        job["error"].as_str().is_some_and(|e| !e.is_empty()),
        "{job}"
    );
    timestamp(&job["finished_at"]);
    let reply = fleet.power(&fleet.admin, created.server, "start").await;
    assert_problem(&reply, 409, "conflict");
    settle().await;
    assert_eq!(node.kinds(created.server), ["apply", "install"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_the_node_reports_about_a_crash_is_shown(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let created = fleet.running(&node, "smp").await;
    let mut crashed = FakeNode::status(created.server, State::Crashed);
    crashed.exit_code = Some(137);
    crashed.out_of_memory = true;
    // In the past: the panel does not take a node's word for the future.
    let an_hour_ago = time::OffsetDateTime::now_utc().unix_timestamp() - 3600;
    crashed.changed_at_ms = an_hour_ago * 1000;

    node.report_status(created.server, State::Crashed, crashed)
        .await;

    let status = fleet.server_state(created.server, "crashed").await["status"].clone();
    assert_eq!(status["exit_code"], 137);
    assert_eq!(status["out_of_memory"], true);
    assert!(status["started_at"].is_null());
    assert_eq!(
        timestamp(&status["changed_at"]).unix_timestamp(),
        an_hour_ago
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn absurd_values_from_a_node_do_not_break_the_server(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let created = fleet.running(&node, "smp").await;
    let mut absurd = FakeNode::status(created.server, State::Stopping);
    absurd.changed_at_ms = i64::MAX;
    absurd.started_at_ms = Some(i64::MIN);
    absurd.exit_code = Some(i64::MIN);
    absurd.problem = "x\u{0}y".to_owned() + &"z".repeat(1 << 20);

    node.report_status(created.server, State::Stopping, absurd)
        .await;

    let server = fleet.server_state(created.server, "stopping").await;
    timestamp(&server["status"]["changed_at"]);
    assert_eq!(fleet.read("/servers").await["items"][0]["id"], server["id"]);
    // And the node is still listened to.
    node.report(created.server, State::Offline).await;
    fleet.server_state(created.server, "offline").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn bad_fields_of_a_new_server_are_named(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let good = fleet.server_body(node.id, "smp").await;
    let nobody = json!(Uuid::now_v7());
    let cases: [(&str, Value, &str); 16] = [
        ("/name", json!(""), "name"),
        ("/name", json!("a".repeat(65)), "name"),
        ("/name", json!("a\u{0}b"), "name"),
        ("/template_id", nobody.clone(), "template_id"),
        ("/node_id", nobody, "node_id"),
        ("/image", json!("docker.io/library/alpine"), "image"),
        ("/limits/memory_bytes", json!(0), "limits.memory_bytes"),
        ("/limits/memory_bytes", json!(-1), "limits.memory_bytes"),
        ("/limits/cpu_percent", json!(0), "limits.cpu_percent"),
        ("/limits/disk_bytes", json!(0), "limits.disk_bytes"),
        ("/variables/EULA", json!("false"), "variables.EULA"),
        ("/variables/EULA", json!("yes"), "variables.EULA"),
        (
            "/variables/MINECRAFT_VERSION",
            json!(""),
            "variables.MINECRAFT_VERSION",
        ),
        (
            "/variables/MINECRAFT_VERSION",
            json!("1".repeat(33)),
            "variables.MINECRAFT_VERSION",
        ),
        (
            "/variables/MINECRAFT_VERSION",
            json!("26.3\nevil=1"),
            "variables.MINECRAFT_VERSION",
        ),
        (
            "/variables/NOT_A_VARIABLE",
            json!("x"),
            "variables.NOT_A_VARIABLE",
        ),
    ];

    for (pointer, value, field) in cases {
        let mut body = good.clone();
        let (parent, key) = pointer.rsplit_once('/').expect("a pointer");
        body.pointer_mut(parent).expect("parent")[key] = value;
        let reply = fleet.post(&fleet.admin, "/servers", &body).await;
        assert_eq!(reply.status, 422, "{pointer} {body}: {reply:?}");
        assert_invalid_fields(&reply, &[field]);
    }
    assert_eq!(fleet.count("servers").await, 0);
    assert_eq!(fleet.count("jobs").await, 0);
    assert!(node.commands().is_empty());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn several_bad_fields_are_reported_together(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let mut body = fleet.server_body(node.id, "").await;
    body["limits"]["memory_bytes"] = json!(0);
    // Left out, so the default `false` applies.
    body["variables"] = json!({});

    let reply = fleet.post(&fleet.admin, "/servers", &body).await;

    assert_invalid_fields(&reply, &["name", "limits.memory_bytes", "variables.EULA"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_body_of_the_wrong_shape_is_a_bad_request(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let good = fleet.server_body(node.id, "smp").await;
    let mut wrong_type = good.clone();
    wrong_type["node_id"] = json!(5);
    let mut missing = good.clone();
    missing.as_object_mut().expect("object").remove("limits");

    for body in [wrong_type, missing] {
        let reply = fleet.post(&fleet.admin, "/servers", &body).await;
        assert_problem(&reply, 400, "bad_request");
    }
    // A number that does not fit its type is still a value out of range, not a wrong shape.
    let mut too_big = good.clone();
    too_big["port"] = json!(65536);
    let reply = fleet.post(&fleet.admin, "/servers", &too_big).await;
    assert_problem(&reply, 422, "validation_failed");
    assert_eq!(reply.json()["errors"][0]["field"], "port");
    let call = Call::new(Method::POST, "/api/v1/servers")
        .origin(ORIGIN)
        .session(&fleet.admin.token)
        .body(good.to_string());
    assert_problem(&fleet.panel.send(call).await, 415, "unsupported_media_type");
    assert_eq!(fleet.count("servers").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn without_a_port_the_lowest_free_one_takes_tcp_and_udp(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let port_of = |created: &Created| created.body["server"]["address"].clone();

    let first = fleet
        .create(&fleet.server_body(node.id, "first").await)
        .await;
    let mut body = fleet.server_body(node.id, "chosen").await;
    body["port"] = json!(25642);
    let chosen = fleet.create(&body).await;
    let second = fleet
        .create(&fleet.server_body(node.id, "second").await)
        .await;
    let third = fleet
        .create(&fleet.server_body(node.id, "third").await)
        .await;

    assert_eq!(port_of(&first), "203.0.113.10:25640");
    assert_eq!(port_of(&chosen), "203.0.113.10:25642");
    assert_eq!(port_of(&second), "203.0.113.10:25641");
    assert_eq!(port_of(&third), "203.0.113.10:25643");
    assert_eq!(
        fleet.ports_of(node.id, first.server).await,
        [(25640, "tcp".to_owned()), (25640, "udp".to_owned())]
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_port_in_use_is_refused_and_other_nodes_keep_theirs(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let other = fleet.node("london-02").await;
    let mut body = fleet.server_body(node.id, "first").await;
    body["port"] = json!(25645);
    fleet.create(&body).await;

    let reply = fleet.post(&fleet.admin, "/servers", &body).await;
    assert_problem(&reply, 409, "port_taken");
    assert_eq!(fleet.count("servers").await, 1);
    assert_eq!(fleet.count("jobs").await, 1);

    body["node_id"] = json!(other.id);
    fleet.create(&body).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_port_the_node_does_not_have_is_refused(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let mut body = fleet.server_body(node.id, "smp").await;
    body["port"] = json!(26000);

    let reply = fleet.post(&fleet.admin, "/servers", &body).await;

    assert_eq!(reply.status.as_u16(), NO_SUCH_PORT, "{reply:?}");
    assert_invalid_fields(&reply, &["port"]);
    assert_eq!(fleet.count("servers").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_without_a_free_port_takes_no_server(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let created = fleet.new_node("full").await;
    let id = uuid(&created["node"]["id"]);
    fleet.mark_enrolled(id).await;
    let node = FakeNode::connect(fleet.state.hub.clone(), id, Vec::new()).await;
    let body = fleet.server_body(node.id, "smp").await;

    let reply = fleet.post(&fleet.admin, "/servers", &body).await;

    assert_problem(&reply, 409, "port_taken");
    assert_eq!(fleet.count("servers").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_creates_for_one_port_at_once_make_one_server(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;

    for port in FIRST_PORT..=LAST_PORT {
        let mut body = fleet.server_body(node.id, "raced").await;
        body["port"] = json!(port);
        let replies = join_all([
            fleet.post(&fleet.admin, "/servers", &body),
            fleet.post(&fleet.admin, "/servers", &body),
        ])
        .await;

        let accepted = replies.iter().filter(|r| r.status == 202).count();
        assert_eq!(accepted, 1, "port {port}: {replies:?}");
        for refused in replies.iter().filter(|r| r.status != 202) {
            assert_problem(refused, 409, "port_taken");
        }
    }
    assert_eq!(fleet.count("servers").await, 10);
    assert_eq!(fleet.count("jobs").await, 10);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn many_creates_at_once_get_different_ports(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let body = fleet.server_body(node.id, "one of many").await;

    let replies = join_all((0..10).map(|_| fleet.post(&fleet.admin, "/servers", &body))).await;

    let mut addresses = HashSet::new();
    for reply in &replies {
        assert_eq!(reply.status, 202, "ten ports for ten servers: {reply:?}");
        addresses.insert(reply.json()["server"]["address"].to_string());
    }
    assert_eq!(addresses.len(), 10);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_cannot_be_made_on_a_node_that_is_not_connected(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let pending = uuid(&fleet.new_node("pending").await["node"]["id"]);
    let offline = uuid(&fleet.new_node("offline").await["node"]["id"]);
    fleet.mark_enrolled(offline).await;

    for node in [pending, offline] {
        fleet.allocate(node, "25640").await;
        let body = fleet.server_body(node, "smp").await;
        let reply = fleet.post(&fleet.admin, "/servers", &body).await;
        assert_problem(&reply, 503, "node_offline");
    }
    assert_eq!(fleet.count("servers").await, 0);
    assert_eq!(fleet.count("jobs").await, 0);
}

async fn create_with_key(fleet: &Fleet, user: &User, key: &str, body: &Value) -> Reply {
    let call = Call::new(Method::POST, "/api/v1/servers")
        .origin(ORIGIN)
        .session(&user.token)
        .header("idempotency-key", key)
        .json(body);
    fleet.panel.send(call).await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_repeated_idempotency_key_creates_nothing_more(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let body = fleet.server_body(node.id, "smp").await;

    let first = create_with_key(&fleet, &fleet.admin, "key-1", &body).await;
    let again = create_with_key(&fleet, &fleet.admin, "key-1", &body).await;

    assert_eq!(first.status, 202, "{first:?}");
    assert_eq!(again.status, 202, "{again:?}");
    for path in ["/server/id", "/job/id"] {
        assert_eq!(first.json().pointer(path), again.json().pointer(path));
    }
    assert_eq!(fleet.count("servers").await, 1);
    assert_eq!(fleet.count("jobs").await, 1);
    node.wait_for(uuid(&first.json()["server"]["id"]), "install", 1)
        .await;
    settle().await;
    assert_eq!(node.commands().len(), 2, "one apply and one install");

    // Another key is another server.
    let other = create_with_key(&fleet, &fleet.admin, "key-2", &body).await;
    assert_eq!(other.status, 202, "{other:?}");
    assert_eq!(fleet.count("servers").await, 2);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_idempotency_key_is_bound_to_its_body_and_its_user(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let body = fleet.server_body(node.id, "smp").await;
    let second_admin = user(&pool, "second", true).await;
    let first = create_with_key(&fleet, &fleet.admin, "key-1", &body).await;
    assert_eq!(first.status, 202, "{first:?}");

    let mut changed = body.clone();
    changed["name"] = json!("other");
    let reply = create_with_key(&fleet, &fleet.admin, "key-1", &changed).await;
    assert_problem(&reply, 409, "idempotency_mismatch");
    assert_eq!(fleet.count("servers").await, 1);

    let theirs = create_with_key(&fleet, &second_admin, "key-1", &changed).await;
    assert_eq!(theirs.status, 202, "{theirs:?}");
    assert_eq!(theirs.json()["server"]["name"], "other");
    assert_eq!(fleet.count("servers").await, 2);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn one_idempotency_key_used_twice_at_once_makes_one_server(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let body = fleet.server_body(node.id, "smp").await;

    for round in 0..5 {
        let key = format!("raced-{round}");
        let (a, b) = tokio::join!(
            create_with_key(&fleet, &fleet.admin, &key, &body),
            create_with_key(&fleet, &fleet.admin, &key, &body),
        );

        assert_eq!(
            (a.status.as_u16(), b.status.as_u16()),
            (202, 202),
            "{a:?} {b:?}"
        );
        assert_eq!(a.json()["server"]["id"], b.json()["server"]["id"]);
        assert_eq!(fleet.count("servers").await, round + 1);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_oversized_idempotency_key_creates_nothing(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let body = fleet.server_body(node.id, "smp").await;

    let reply = create_with_key(&fleet, &fleet.admin, &"k".repeat(1000), &body).await;

    assert!(reply.status.is_client_error(), "{reply:?}");
    assert_eq!(reply.media_type(), "application/problem+json", "{reply:?}");
    assert_eq!(fleet.count("servers").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn power_actions_the_state_allows_reach_the_node(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let act = async |action: &str| {
        let reply = fleet.power(&fleet.admin, server, action).await;
        assert_eq!(reply.status, 202, "{action}: {reply:?}");
        assert!(reply.body.is_empty(), "{action}: {reply:?}");
    };

    act("restart").await;
    node.wait_for(server, "restart", 1).await;
    act("stop").await;
    node.wait_for(server, "stop", 1).await;
    node.report(server, State::Stopping).await;
    fleet.server_state(server, "stopping").await;
    act("kill").await;
    node.wait_for(server, "kill", 1).await;
    node.report(server, State::Offline).await;
    fleet.server_state(server, "offline").await;
    act("start").await;
    node.wait_for(server, "start", 2).await;
    node.report(server, State::Starting).await;
    fleet.server_state(server, "starting").await;
    act("stop").await;
    node.wait_for(server, "stop", 2).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_power_action_the_state_does_not_allow_is_a_conflict(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let refuse = async |actions: &[&str]| {
        for action in actions {
            let reply = fleet.power(&fleet.admin, server, action).await;
            assert_eq!(reply.status, 409, "{action}: {reply:?}");
            assert_problem(&reply, 409, "conflict");
        }
    };

    refuse(&["start"]).await;
    node.report(server, State::Stopping).await;
    fleet.server_state(server, "stopping").await;
    refuse(&["start", "stop", "restart"]).await;
    node.report(server, State::Offline).await;
    fleet.server_state(server, "offline").await;
    refuse(&["stop", "restart", "kill"]).await;
    node.report(server, State::Installing).await;
    fleet.server_state(server, "installing").await;
    refuse(&["start", "stop", "restart"]).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_that_is_busy_makes_the_action_a_conflict(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    node.answer_with("restart", CommandOutcome::Conflict);

    let reply = fleet.power(&fleet.admin, server, "restart").await;

    assert_problem(&reply, 409, "conflict");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn stop_and_kill_cancel_a_pending_restart_and_leave_it_crashed(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    node.crash_and_wait_to_restart(server).await;
    fleet.server_state(server, "crashed").await;

    for action in ["stop", "kill"] {
        let reply = fleet.power(&fleet.admin, server, action).await;
        assert_eq!(reply.status, 202, "{action}: {reply:?}");
        node.wait_for(server, action, 1).await;
    }
    settle().await;
    assert_eq!(
        fleet.read(&format!("/servers/{server}")).await["status"]["state"],
        "crashed"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_unknown_power_action_is_a_bad_request(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;

    let reply = fleet.power(&fleet.admin, server, "explode").await;

    assert_problem(&reply, 400, "bad_request");
    assert_eq!(node.kinds(server), ["apply", "install", "start"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_that_does_not_answer_is_not_reported_as_success(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    node.stay_silent("stop");

    let reply = fleet.power(&fleet.admin, server, "stop").await;

    assert_eq!(reply.status.as_u16(), NO_ANSWER, "{reply:?}");
    assert_eq!(reply.media_type(), "application/problem+json", "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_stop_that_got_no_answer_is_sent_again_after_a_reconnect(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    node.stay_silent("stop");
    let reply = fleet.power(&fleet.admin, server, "stop").await;
    assert_eq!(reply.status.as_u16(), NO_ANSWER, "{reply:?}");
    fleet.state.hub.disconnect(node.id).await;

    let again = FakeNode::connect(
        fleet.state.hub.clone(),
        node.id,
        vec![(server, State::Running)],
    )
    .await;

    again.wait_for(server, "stop", 1).await;
    settle().await;
    assert!(!again.kinds(server).contains(&"start"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn kill_goes_through_while_a_stop_is_unanswered(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    node.stay_silent("stop");

    let stop = fleet.power(&fleet.admin, server, "stop");
    let kill = async {
        node.wait_for(server, "stop", 1).await;
        let asked = tokio::time::Instant::now();
        let reply = fleet.power(&fleet.admin, server, "kill").await;
        (reply, asked.elapsed())
    };
    let (stopped, (killed, waited)) = tokio::join!(stop, kill);

    assert_eq!(killed.status, 202, "{killed:?}");
    assert!(
        waited < Duration::from_secs(3),
        "kill waited behind the stop for {waited:?}"
    );
    node.wait_for(server, "kill", 1).await;
    assert_eq!(stopped.status.as_u16(), NO_ANSWER, "{stopped:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_action_overtaken_by_a_kill_is_a_conflict_and_never_sent(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    node.stay_silent("stop");

    let stop = fleet.power(&fleet.admin, server, "stop");
    let restart = async {
        node.wait_for(server, "stop", 1).await;
        fleet.power(&fleet.admin, server, "restart").await
    };
    let kill = async {
        node.wait_for(server, "stop", 1).await;
        // Time for the restart to be waiting behind the stop.
        settle().await;
        fleet.power(&fleet.admin, server, "kill").await
    };
    let (_, restarted, killed) = tokio::join!(stop, restart, kill);

    assert_eq!(killed.status, 202, "{killed:?}");
    assert_problem(&restarted, 409, "conflict");
    settle().await;
    assert!(
        !node.kinds(server).contains(&"restart"),
        "{:?}",
        node.kinds(server)
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nothing_can_be_done_to_a_server_while_its_node_is_away(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.offline(&node, "smp").await.server;
    fleet.state.hub.disconnect(node.id).await;
    fleet.server_state(server, "unknown").await;

    for action in ["start", "stop", "restart", "kill"] {
        let reply = fleet.power(&fleet.admin, server, action).await;
        assert_problem(&reply, 503, "node_offline");
    }
    let reply = fleet.reinstall(&fleet.admin, server, "smp").await;
    assert_problem(&reply, 503, "node_offline");
    let reply = fleet.delete_server(&fleet.admin, server, "smp").await;
    assert_problem(&reply, 503, "node_offline");
    assert_eq!(fleet.count("servers").await, 1);
    assert_eq!(fleet.count("jobs").await, 1, "only the first install");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn reinstalling_runs_the_install_again_as_a_job(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.offline(&node, "smp").await.server;

    let reply = fleet.reinstall(&fleet.admin, server, "smp").await;

    assert_eq!(reply.status, 202, "{reply:?}");
    let job = reply.json()["job"].clone();
    assert_eq!(job["kind"], "reinstall");
    assert_eq!(job["server_id"], server.to_string());
    node.wait_for(server, "install", 2).await;
    node.report(server, State::Installing).await;
    fleet.server_state(server, "installing").await;
    let again = fleet.reinstall(&fleet.admin, server, "smp").await;
    assert_problem(&again, 409, "conflict");
    node.report(server, State::Offline).await;
    fleet.job_status(uuid(&job["id"]), "succeeded").await;
    fleet.server_state(server, "offline").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn reinstall_is_for_servers_that_are_not_live(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;

    let reply = fleet.reinstall(&fleet.admin, server, "smp").await;
    assert_problem(&reply, 409, "conflict");

    node.report(server, State::Crashed).await;
    fleet.server_state(server, "crashed").await;
    let reply = fleet.reinstall(&fleet.admin, server, "smp").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    node.wait_for(server, "install", 2).await;
    node.report(server, State::Installing).await;
    node.report(server, State::InstallFailed).await;
    fleet
        .job_status(uuid(&reply.json()["job"]["id"]), "failed")
        .await;
    let reply = fleet.reinstall(&fleet.admin, server, "smp").await;
    assert_eq!(reply.status, 202, "after a failed install: {reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn reinstall_and_delete_need_the_exact_name(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.offline(&node, "Survival").await.server;
    let before = node.commands().len();

    for name in ["", "survival", "Survival ", "Other"] {
        let reply = fleet.reinstall(&fleet.admin, server, name).await;
        assert_eq!(reply.status, 422, "{name:?}: {reply:?}");
        assert_invalid_fields(&reply, &["name"]);
        let reply = fleet.delete_server(&fleet.admin, server, name).await;
        assert_eq!(reply.status, 422, "{name:?}: {reply:?}");
        assert_invalid_fields(&reply, &["name"]);
    }
    settle().await;
    assert_eq!(node.commands().len(), before);
    assert_eq!(fleet.count("jobs").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_delete_is_finished_only_when_the_node_holds_nothing(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    node.accept_deletes(usize::MAX);

    let reply = fleet.delete_server(&fleet.admin, server, "smp").await;

    assert_eq!(reply.status, 202, "{reply:?}");
    let job = reply.json()["job"].clone();
    assert_eq!(job["kind"], "delete");
    assert_eq!(job["server_id"], server.to_string());
    let job = uuid(&job["id"]);
    node.wait_for(server, "delete", 3).await;
    let open = fleet.read(&format!("/jobs/{job}")).await;
    assert!(
        ["pending", "running"].contains(&open["status"].as_str().expect("status")),
        "accepted is not done: {open}"
    );
    assert_eq!(fleet.ports_of(node.id, server).await.len(), 2, "ports kept");
    let ids: Vec<String> = node
        .commands()
        .iter()
        .filter(|command| kind(command) == "delete")
        .map(|command| command.id.clone())
        .collect();
    let distinct: HashSet<&String> = ids.iter().collect();
    assert_eq!(distinct.len(), ids.len(), "a new ID each time: {ids:?}");

    node.accept_deletes(0);

    fleet.job_status(job, "succeeded").await;
    assert_problem(
        &fleet.get(&fleet.admin, &format!("/servers/{server}")).await,
        404,
        "not_found",
    );
    assert_eq!(fleet.read("/servers").await["items"], json!([]));
    assert!(fleet.ports_of(node.id, server).await.is_empty());
    let next = fleet
        .create(&fleet.server_body(node.id, "next").await)
        .await;
    assert_eq!(next.body["server"]["address"], "203.0.113.10:25640");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_second_delete_of_a_server_is_a_conflict(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.offline(&node, "smp").await.server;
    node.accept_deletes(usize::MAX);
    let first = fleet.delete_server(&fleet.admin, server, "smp").await;
    assert_eq!(first.status, 202, "{first:?}");

    let second = fleet.delete_server(&fleet.admin, server, "smp").await;

    assert_problem(&second, DELETE_TWICE.0, DELETE_TWICE.1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_delete_interrupts_an_install(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let created = fleet.installing(&node, "smp").await;

    let reply = fleet
        .delete_server(&fleet.admin, created.server, "smp")
        .await;

    assert_eq!(reply.status, 202, "{reply:?}");
    fleet
        .job_status(uuid(&reply.json()["job"]["id"]), "succeeded")
        .await;
    let install = fleet.read(&format!("/jobs/{}", created.job)).await;
    assert_eq!(install["status"], "failed", "the install never finished");
    assert_eq!(fleet.count("servers").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_delete_resumes_when_the_node_comes_back(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.offline(&node, "smp").await.server;
    node.accept_deletes(usize::MAX);
    let reply = fleet.delete_server(&fleet.admin, server, "smp").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    let job = uuid(&reply.json()["job"]["id"]);
    node.wait_for(server, "delete", 1).await;
    fleet.state.hub.disconnect(node.id).await;

    let again = FakeNode::connect(
        fleet.state.hub.clone(),
        node.id,
        vec![(server, State::Offline)],
    )
    .await;
    again.accept_deletes(0);

    again.wait_for(server, "delete", 1).await;
    fleet.job_status(job, "succeeded").await;
    assert!(!again.kinds(server).contains(&"start"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_job_is_for_those_who_can_see_its_server(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let owner = fleet.user("owner").await;
    let stranger = fleet.user("stranger").await;
    let created = fleet.offline(&node, "smp").await;
    fleet.set_owner(created.server, &owner).await;
    let path = format!("/jobs/{}", created.job);

    assert_eq!(fleet.get(&owner, &path).await.status, 200);
    assert_problem(&fleet.get(&stranger, &path).await, 404, "not_found");
    assert_problem(
        &fleet
            .get(&fleet.admin, &format!("/jobs/{}", Uuid::now_v7()))
            .await,
        404,
        "not_found",
    );

    let reply = fleet
        .delete_server(&fleet.admin, created.server, "smp")
        .await;
    assert_eq!(reply.status, 202, "{reply:?}");
    let deletion = format!("/jobs/{}", uuid(&reply.json()["job"]["id"]));
    fleet
        .job_status(uuid(&reply.json()["job"]["id"]), "succeeded")
        .await;
    for path in [path, deletion] {
        assert_eq!(fleet.get(&fleet.admin, &path).await.status, 200, "{path}");
        assert_problem(&fleet.get(&owner, &path).await, 404, "not_found");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_reconnect_starts_only_what_should_run_and_stops_nothing(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    // Should run, and is offline after the node restarted.
    let lost = fleet.running(&node, "lost").await.server;
    // Stopped by its user.
    let stopped = fleet.offline(&node, "stopped").await.server;
    // Crashed for good.
    let crashed = fleet.running(&node, "crashed").await.server;
    node.report(crashed, State::Crashed).await;
    fleet.server_state(crashed, "crashed").await;
    // Still running.
    let kept = fleet.running(&node, "kept").await.server;
    fleet.state.hub.disconnect(node.id).await;

    let again = FakeNode::connect(
        fleet.state.hub.clone(),
        node.id,
        vec![
            (lost, State::Offline),
            (stopped, State::Offline),
            (crashed, State::Crashed),
            (kept, State::Running),
        ],
    )
    .await;

    again.wait_for(lost, "start", 1).await;
    settle().await;
    let others: Vec<&str> = [stopped, crashed, kept]
        .iter()
        .flat_map(|server| again.kinds(*server))
        .filter(|kind| *kind != "apply")
        .collect();
    assert!(others.is_empty(), "{others:?}");
    assert!(!again.kinds(lost).contains(&"stop"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restarted_panel_knows_its_servers_and_stops_nothing(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;

    let state = kurogane::AppState::new(fleet.pool.clone(), fleet_config(&fleet.data));
    start_services(&state).await;
    let panel = Panel::from_state(state.clone());
    let path = format!("/api/v1/servers/{server}");
    let before = panel
        .send(Call::get(&path).session(&fleet.admin.token))
        .await;
    assert_eq!(before.status, 200, "{before:?}");
    assert_eq!(before.json()["status"]["state"], "unknown");

    let again = FakeNode::connect(state.hub.clone(), node.id, vec![(server, State::Running)]).await;
    again.lines(server, [41, 42]).await;

    let shown = panel
        .send(Call::get(&path).session(&fleet.admin.token))
        .await;
    assert_eq!(shown.json()["status"]["state"], "running");
    let mut reader = state.hub.read_console(server, None).expect("registered");
    let seqs: Vec<u64> = state
        .hub
        .next_lines(&mut reader, 10)
        .lines
        .iter()
        .map(|line| line.seq)
        .collect();
    assert_eq!(seqs, [41, 42]);
    settle().await;
    assert!(
        again.kinds(server).iter().all(|kind| *kind == "apply"),
        "{:?}",
        again.kinds(server)
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn lists_are_paged_newest_first(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let mut servers = Vec::new();
    for name in ["one", "two", "three"] {
        servers.push(
            fleet
                .create(&fleet.server_body(node.id, name).await)
                .await
                .server
                .to_string(),
        );
    }
    servers.reverse();
    let nodes: Vec<String> = {
        let mut ids = vec![node.id.to_string()];
        for name in ["london-02", "london-03"] {
            ids.insert(
                0,
                uuid(&fleet.new_node(name).await["node"]["id"]).to_string(),
            );
        }
        ids
    };

    for (path, expected) in [("/servers", servers), ("/admin/nodes", nodes)] {
        let mut seen = Vec::new();
        let mut query = "?limit=2".to_owned();
        loop {
            let page = fleet.read(&format!("{path}{query}")).await;
            let items = page["items"].as_array().expect("items");
            assert!(items.len() <= 2, "{page}");
            seen.extend(
                items
                    .iter()
                    .map(|i| i["id"].as_str().expect("id").to_owned()),
            );
            match page["next_cursor"].as_str() {
                Some(cursor) => query = format!("?limit=2&cursor={cursor}"),
                None => {
                    assert!(page["next_cursor"].is_null(), "{page}");
                    break;
                }
            }
        }
        assert_eq!(seen, expected, "{path}");
        // Exactly full is still the last page.
        let all = fleet.read(&format!("{path}?limit=3")).await;
        assert!(all["next_cursor"].is_null(), "{all}");
    }
    let allocations = fleet
        .read(&format!("/admin/nodes/{}/allocations?limit=19", node.id))
        .await;
    assert_eq!(allocations["items"].as_array().map(Vec::len), Some(19));
    let cursor = allocations["next_cursor"].as_str().expect("one more");
    let rest = fleet
        .read(&format!(
            "/admin/nodes/{}/allocations?limit=19&cursor={cursor}",
            node.id
        ))
        .await;
    assert_eq!(rest["items"].as_array().map(Vec::len), Some(1));
    assert!(rest["next_cursor"].is_null());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_bad_limit_or_cursor_is_named(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = uuid(&fleet.new_node("london-01").await["node"]["id"]);
    let paths = [
        "/servers".to_owned(),
        "/admin/nodes".to_owned(),
        "/admin/templates".to_owned(),
        format!("/admin/nodes/{node}/allocations"),
    ];

    for path in paths {
        for limit in ["0", "101", "-1", "x", ""] {
            let reply = fleet
                .get(&fleet.admin, &format!("{path}?limit={limit}"))
                .await;
            assert_eq!(reply.status, 422, "{path} limit={limit}: {reply:?}");
            assert_invalid_fields(&reply, &["limit"]);
        }
        let reply = fleet
            .get(&fleet.admin, &format!("{path}?cursor=nonsense"))
            .await;
        assert_eq!(reply.status, 422, "{path}: {reply:?}");
        assert_invalid_fields(&reply, &["cursor"]);
        for limit in ["1", "100"] {
            let reply = fleet
                .get(&fleet.admin, &format!("{path}?limit={limit}"))
                .await;
            assert_eq!(reply.status, 200, "{path} limit={limit}: {reply:?}");
        }
    }
}
