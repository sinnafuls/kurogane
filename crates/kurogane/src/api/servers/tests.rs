use kurogane_template::BUNDLED;
use std::{pin::pin, time::Duration};

use axum::http::Method;
use kurogane_core::{Permission, api::CreateServer};
use kurogane_db::{
    PgPool,
    servers::{self, Creation, NewServer},
};
use kurogane_proto::v1::{
    CommandOutcome, CommandResult, PowerAction, ServerState, ServerStatus, command::Action,
    node_message,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::timeout;
use uuid::Uuid;

use super::testing::{FakeNode, ORIGIN, Panel, agreeable, status, until};

const JSON: (&str, &str) = ("content-type", "application/json");
const FROM_PANEL: (&str, &str) = ("origin", ORIGIN);
const GIB: i64 = 1 << 30;

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_is_created_installed_started_and_seen(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25567).await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;

    let templates = panel.get("/api/v1/admin/templates", &admin).await;
    let slugs: Vec<_> = templates.ok(200)["items"]
        .as_array()
        .expect("templates")
        .iter()
        .map(|template| template["slug"].clone())
        .collect();
    // Newest first, so in the reverse of the order they are bundled in.
    let bundled: Vec<_> = BUNDLED.iter().rev().map(|bundled| bundled.slug).collect();
    assert_eq!(slugs, bundled);

    let reply = panel
        .post("/api/v1/servers", &admin, panel.create_body(node).await)
        .await;
    let body = reply.ok(202);
    assert_eq!(body["job"]["kind"], "install");
    assert_eq!(body["job"]["status"], "pending");
    assert_eq!(body["server"]["address"], "play.test:25565");
    assert_eq!(body["server"]["status"]["state"], "created");
    let (server, job) = (reply.id("/server/id"), reply.id("/job/id"));

    let apply = fake.command().await;
    let Some(Action::Apply(spec)) = apply.action else {
        panic!("not apply");
    };
    assert_eq!(spec.environment["SERVER_MEMORY"], "1024");
    assert_eq!(spec.environment["SERVER_PORT"], "25565");
    assert!(!spec.startup.contains("{{"));
    let mut ports: Vec<_> = spec.ports.iter().map(|p| (p.port, p.udp)).collect();
    ports.sort_unstable();
    assert_eq!(ports, [(25565, false), (25565, true)]);
    let limits = spec.limits.expect("limits");
    assert!(limits.memory_bytes > 0 && limits.cpu_percent > 0);
    assert!(limits.disk_bytes > 0 && limits.processes > 0);
    assert_eq!(spec.config_files[1].set["server-port"], "25565");
    fake.expect(&["install"]).await;

    fake.report(server, ServerState::Installing).await;
    panel.job_becomes(job, "running").await;
    fake.report(server, ServerState::Offline).await;
    panel.job_becomes(job, "succeeded").await;
    fake.expect(&["start"]).await;
    fake.report(server, ServerState::Running).await;
    panel.observed_becomes(server, "running").await;

    let seen = panel
        .get(&format!("/api/v1/servers/{server}"), &admin)
        .await;
    let seen = seen.ok(200);
    assert_eq!(seen["status"]["state"], "running");
    assert!(seen["status"]["started_at"].is_string());
    assert_eq!(
        seen["permissions"].as_array().expect("list").len(),
        Permission::ALL.len()
    );
    assert_eq!(seen["template"]["symbol"].as_str().map(str::len), Some(2));
    let read = panel.get(&format!("/api/v1/jobs/{job}"), &admin).await;
    assert!(read.ok(200)["finished_at"].is_string());

    // What the node said last is unknown once it is gone.
    panel.state.hub.disconnect(node).await;
    let gone = panel
        .get(&format!("/api/v1/servers/{server}"), &admin)
        .await;
    assert_eq!(gone.ok(200)["status"]["state"], "unknown");
    assert_eq!(gone.body["status"]["started_at"], Value::Null);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn creating_checks_every_field(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25565).await;
    let _fake = FakeNode::connect(&panel, node, vec![]).await;
    let good = panel.create_body(node).await;

    let cases: [(&str, Value, &str); 16] = [
        ("/name", json!("  "), "name"),
        ("/name", json!("x".repeat(65)), "name"),
        ("/name", json!("a\nb"), "name"),
        ("/template_id", json!(Uuid::nil()), "template_id"),
        ("/node_id", json!(Uuid::nil()), "node_id"),
        ("/port", json!(80), "port"),
        ("/port", json!(30000), "port"),
        ("/image", json!("evil:latest"), "image"),
        ("/limits/memory_bytes", json!(0), "limits.memory_bytes"),
        (
            "/limits/memory_bytes",
            json!(i64::MAX),
            "limits.memory_bytes",
        ),
        ("/limits/cpu_percent", json!(0), "limits.cpu_percent"),
        ("/limits/cpu_percent", json!(i32::MAX), "limits.cpu_percent"),
        ("/limits/disk_bytes", json!(-1), "limits.disk_bytes"),
        ("/limits/disk_bytes", json!(i64::MAX), "limits.disk_bytes"),
        ("/variables", json!({}), "variables.EULA"),
        (
            "/variables",
            json!({ "EULA": "true", "NOPE": "1" }),
            "variables.NOPE",
        ),
    ];
    for (pointer, value, field) in cases {
        let mut body = good.clone();
        if pointer == "/port" {
            body["port"] = value;
        } else if pointer == "/image" {
            body["image"] = value;
        } else {
            *body.pointer_mut(pointer).expect(pointer) = value;
        }
        let reply = panel.post("/api/v1/servers", &admin, body).await;
        reply.fields(&[field]);
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM servers")
        .fetch_one(&db)
        .await
        .expect("count");
    assert_eq!(count, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn creating_reports_every_documented_error(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25566).await;
    let good = panel.create_body(node).await;
    let path = "/api/v1/servers";

    panel
        .post(path, &admin, good.clone())
        .await
        .problem(503, "node_offline");
    let _fake = FakeNode::connect(&panel, node, vec![]).await;

    let send = async |headers: &[(&str, &str)], body: String| {
        panel
            .request(Method::POST, path, Some(&admin), headers, Some(body))
            .await
    };
    send(&[JSON], good.to_string())
        .await
        .problem(403, "origin_mismatch");
    send(&[FROM_PANEL, JSON], "{".into())
        .await
        .problem(400, "bad_request");
    send(&[FROM_PANEL], good.to_string())
        .await
        .problem(415, "unsupported_media_type");
    send(&[FROM_PANEL, JSON], "x".repeat(super::SETTINGS_BYTES + 1))
        .await
        .problem(413, "payload_too_large");
    send(
        &[FROM_PANEL, JSON, ("idempotency-key", "")],
        good.to_string(),
    )
    .await
    .fields(&["Idempotency-Key"]);

    let keyed = [FROM_PANEL, JSON, ("idempotency-key", "abc")];
    let first = send(&keyed, good.to_string()).await;
    first.ok(202);
    let again = send(&keyed, good.to_string()).await;
    assert_eq!(again.ok(202)["server"]["id"], first.body["server"]["id"]);
    assert_eq!(again.body["job"]["id"], first.body["job"]["id"]);
    let mut other = good.clone();
    other["name"] = json!("another");
    send(&keyed, other.to_string())
        .await
        .problem(409, "idempotency_mismatch");
    // The same key after a day is a new request.
    sqlx::query("UPDATE idempotency_keys SET created_at = now() - interval '25 hours'")
        .execute(&db)
        .await
        .expect("aged");
    let later = send(&keyed, good.to_string()).await;
    assert_ne!(later.ok(202)["server"]["id"], first.body["server"]["id"]);

    // Both ports are taken now.
    panel
        .post(path, &admin, good.clone())
        .await
        .problem(409, "port_taken");
    let mut wanted = good.clone();
    wanted["port"] = json!(25565);
    panel
        .post(path, &admin, wanted)
        .await
        .problem(409, "port_taken");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn simultaneous_creates_never_share_a_port(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25569).await;
    let _fake = FakeNode::connect(&panel, node, vec![]).await;
    let body = panel.create_body(node).await;
    let create = || panel.post("/api/v1/servers", &admin, body.clone());
    let replies = futures_util::future::join_all((0..8).map(|_| create())).await;
    let mut ports = Vec::new();
    for reply in &replies {
        if reply.status == 202 {
            ports.push(reply.body["server"]["address"].to_string());
        } else {
            reply.problem(409, "port_taken");
        }
    }
    ports.sort();
    ports.dedup();
    assert_eq!(ports.len(), 5);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn simultaneous_duplicates_create_one_server(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25569).await;
    let _fake = FakeNode::connect(&panel, node, vec![]).await;
    let body = panel.create_body(node).await.to_string();
    let create = || {
        let headers = [FROM_PANEL, JSON, ("idempotency-key", "once")];
        let body = body.clone();
        let (panel, admin) = (&panel, &admin);
        async move {
            panel
                .request(
                    Method::POST,
                    "/api/v1/servers",
                    Some(admin),
                    &headers,
                    Some(body),
                )
                .await
        }
    };
    let replies = futures_util::future::join_all((0..6).map(|_| create())).await;
    let first = replies[0].id("/server/id");
    for reply in &replies {
        reply.ok(202);
        assert_eq!(reply.id("/server/id"), first);
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM servers")
        .fetch_one(&db)
        .await
        .expect("count");
    assert_eq!(count, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn every_endpoint_against_every_kind_of_caller(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let owner = panel.user("owner", false).await;
    let other = panel.user("other", false).await;
    let suspended = panel.user("suspended", false).await;
    let node = panel.node("one", 25700).await;
    let _fake = FakeNode::connect(&panel, node, vec![]).await;

    // Columns: admin, owner, another user, signed out, suspended owner.
    let matrix: [(&str, [u16; 5]); 8] = [
        ("templates", [200, 404, 404, 401, 404]),
        ("create", [202, 404, 404, 401, 404]),
        ("get", [200, 200, 404, 401, 200]),
        ("job", [200, 200, 404, 401, 200]),
        ("power", [202, 202, 404, 401, 403]),
        ("reinstall", [202, 202, 404, 401, 403]),
        ("delete", [202, 403, 404, 401, 403]),
        ("list", [200, 200, 200, 401, 200]),
    ];
    for (endpoint, expected) in matrix {
        let callers = [
            Some(&admin),
            Some(&owner),
            Some(&other),
            None,
            Some(&suspended),
        ];
        for (column, (caller, status)) in callers.into_iter().zip(expected).enumerate() {
            let belongs_to = if column == 4 { &suspended } else { &owner };
            let server = panel.server(belongs_to, node, "offline", "offline").await;
            sqlx::query("UPDATE servers SET suspended = $2 WHERE id = $1")
                .bind(server)
                .bind(column == 4)
                .execute(&db)
                .await
                .expect("suspended");
            let name = json!({ "name": "world" });
            let (method, path, body) = match endpoint {
                "templates" => (Method::GET, "/api/v1/admin/templates".into(), None),
                "list" => (Method::GET, "/api/v1/servers".into(), None),
                "create" => (
                    Method::POST,
                    "/api/v1/servers".into(),
                    Some(panel.create_body(node).await),
                ),
                "get" => (Method::GET, format!("/api/v1/servers/{server}"), None),
                "job" => {
                    let job = panel.job(server, "install", "running").await;
                    (Method::GET, format!("/api/v1/jobs/{job}"), None)
                }
                "power" => (
                    Method::POST,
                    format!("/api/v1/servers/{server}/power"),
                    Some(json!({ "action": "start" })),
                ),
                "reinstall" => (
                    Method::POST,
                    format!("/api/v1/servers/{server}/reinstall"),
                    Some(name),
                ),
                _ => (
                    Method::DELETE,
                    format!("/api/v1/servers/{server}"),
                    Some(name),
                ),
            };
            let reply = panel
                .request(
                    method,
                    &path,
                    caller,
                    &[FROM_PANEL, JSON],
                    body.map(|body| body.to_string()),
                )
                .await;
            assert_eq!(
                reply.status.as_u16(),
                status,
                "{endpoint}, caller {column}: {}",
                reply.body
            );
        }
    }

    // Each sees their own, and what they may do with it now.
    let list = panel.get("/api/v1/servers?limit=100", &other).await;
    assert_eq!(list.ok(200)["items"], json!([]));
    let list = panel.get("/api/v1/servers?limit=100", &suspended).await;
    let items = list.ok(200)["items"].as_array().expect("items");
    assert!(!items.is_empty());
    assert!(items.iter().all(|s| s["owner_id"] == json!(suspended.id)));
    let held: Vec<_> = items.iter().filter(|s| s["suspended"] == true).collect();
    assert!(held.iter().all(|s| s["permissions"] == json!([])));
    for bad in ["/api/v1/servers/nonsense", "/api/v1/jobs/nonsense"] {
        panel.get(bad, &admin).await.problem(404, "not_found");
    }
    // Writes from elsewhere are refused before anything else.
    let server = panel.server(&owner, node, "offline", "offline").await;
    for (method, path) in [
        (Method::DELETE, format!("/api/v1/servers/{server}")),
        (Method::POST, format!("/api/v1/servers/{server}/power")),
        (Method::POST, format!("/api/v1/servers/{server}/reinstall")),
    ] {
        panel
            .request(method, &path, Some(&admin), &[JSON], Some("{}".into()))
            .await
            .problem(403, "origin_mismatch");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn lists_are_paged_newest_first(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25567).await;
    let mut servers = Vec::new();
    for _ in 0..3 {
        servers.push(panel.server(&admin, node, "offline", "offline").await);
    }
    let first = panel.get("/api/v1/servers?limit=2", &admin).await;
    assert_eq!(first.ok(200)["items"][0]["id"], json!(servers[2]));
    let cursor = first.body["next_cursor"].as_str().expect("cursor");
    let rest = panel
        .get(&format!("/api/v1/servers?limit=2&cursor={cursor}"), &admin)
        .await;
    assert_eq!(rest.ok(200)["items"][0]["id"], json!(servers[0]));
    assert_eq!(rest.body["next_cursor"], Value::Null);
    for path in ["/api/v1/servers", "/api/v1/admin/templates"] {
        panel
            .get(&format!("{path}?limit=0"), &admin)
            .await
            .fields(&["limit"]);
        panel
            .get(&format!("{path}?cursor=x"), &admin)
            .await
            .fields(&["cursor"]);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn power_follows_the_state_and_records_the_wish(db: PgPool) {
    let panel = Panel::new(&db).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25590).await;
    let offline = panel.server(&owner, node, "offline", "offline").await;
    panel
        .power(offline, &owner, "start")
        .await
        .problem(503, "node_offline");
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    fake.expect(&["apply"]).await;

    let allowed = [
        ("offline", "start", "start", "running"),
        ("running", "stop", "stop", "offline"),
        ("starting", "restart", "restart", "running"),
        ("stopping", "kill", "kill", "offline"),
        ("crashed", "start", "start", "running"),
        // These cancel the automatic restart.
        ("crashed", "stop", "stop", "offline"),
        ("crashed", "kill", "kill", "offline"),
    ];
    for (state, action, command, wish) in allowed {
        let server = panel.server(&owner, node, state, "running").await;
        panel.power(server, &owner, action).await.ok(202);
        // The node has not had these servers' settings yet, and gets them before any start.
        if matches!(action, "start" | "restart") {
            fake.expect(&["apply"]).await;
        }
        fake.expect(&[command]).await;
        assert_eq!(panel.desired(server).await, wish, "{state} {action}");
        assert_eq!(panel.observed(server).await, state);
    }
    for (state, action) in [
        ("offline", "stop"),
        ("offline", "kill"),
        ("offline", "restart"),
        ("running", "start"),
        ("stopping", "stop"),
        ("installing", "start"),
        ("install_failed", "start"),
        ("crashed", "restart"),
    ] {
        let server = panel.server(&owner, node, state, "offline").await;
        panel
            .power(server, &owner, action)
            .await
            .problem(409, "conflict");
    }
    fake.quiet().await;

    // Work under way blocks everything but the kill of a live server.
    let busy = panel.server(&owner, node, "running", "running").await;
    panel.job(busy, "delete", "running").await;
    panel
        .power(busy, &owner, "stop")
        .await
        .problem(409, "conflict");
    panel.power(busy, &owner, "kill").await.ok(202);
    fake.expect(&["kill"]).await;

    fake.answers_in_turn([CommandOutcome::Conflict, CommandOutcome::Failed]);
    for _ in 0..2 {
        panel
            .power(offline, &owner, "start")
            .await
            .problem(409, "conflict");
    }
    assert_eq!(panel.desired(offline).await, "offline");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_unanswered_action_says_that_it_may_still_happen(db: PgPool) {
    let panel = Panel::new(&db).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25566).await;
    let server = panel.server(&owner, node, "offline", "offline").await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    fake.expect(&["apply"]).await;
    fake.answers(|_| None);
    let reply = panel.power(server, &owner, "start").await;
    reply.problem(503, "node_offline");
    assert!(
        reply.body["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("may still happen")),
        "{}",
        reply.body
    );
    assert_eq!(panel.desired(server).await, "running");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn reinstall_and_delete_need_the_name_a_connection_and_a_free_server(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25590).await;
    let server = panel.server(&admin, node, "offline", "offline").await;
    panel
        .reinstall(server, &admin, "world")
        .await
        .problem(503, "node_offline");
    panel
        .delete(server, &admin, "world")
        .await
        .problem(503, "node_offline");
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    fake.expect(&["apply"]).await;
    panel
        .reinstall(server, &admin, "World")
        .await
        .fields(&["name"]);
    panel.delete(server, &admin, "").await.fields(&["name"]);

    let running = panel.server(&admin, node, "running", "running").await;
    panel
        .reinstall(running, &admin, "world")
        .await
        .problem(409, "conflict");

    let replies =
        futures_util::future::join_all((0..5).map(|_| panel.reinstall(server, &admin, "world")))
            .await;
    assert_eq!(replies.iter().filter(|r| r.status == 202).count(), 1);
    for refused in replies.iter().filter(|r| r.status != 202) {
        refused.problem(409, "conflict");
    }
    fake.expect(&["apply", "install"]).await;
    fake.quiet().await;

    // A delete interrupts the reinstall. Only another delete is in its way.
    let reinstall = replies.iter().find(|r| r.status == 202).expect("one");
    let reinstall = reinstall.id("/job/id");
    fake.answers(|_| Some(CommandOutcome::Accepted));
    panel.delete(server, &admin, "world").await.ok(202);
    panel.job_becomes(reinstall, "failed").await;
    panel
        .delete(server, &admin, "world")
        .await
        .problem(409, "conflict");
    fake.expect(&["delete"]).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_is_gone_only_when_the_node_no_longer_knows_it(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&owner, node, "offline", "offline").await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    fake.expect(&["apply"]).await;
    fake.answers_in_turn([CommandOutcome::Accepted]);
    let reply = panel.delete(server, &admin, "world").await;
    reply.ok(202);
    let job = reply.id("/job/id");

    let first = fake.command().await;
    panel.job_becomes(job, "running").await;
    assert_eq!(panel.desired(server).await, "deleted");
    // Still there, with its port, until the node has finished.
    panel
        .get(&format!("/api/v1/servers/{server}"), &admin)
        .await
        .ok(200);
    let second = fake.command().await;
    assert_ne!(first.id, second.id);
    panel.job_becomes(job, "succeeded").await;
    until(async || panel.state.hub.subscribe(server).is_none()).await;

    panel
        .get(&format!("/api/v1/servers/{server}"), &admin)
        .await
        .problem(404, "not_found");
    let free: i64 = sqlx::query_scalar("SELECT count(*) FROM allocations WHERE server_id IS NULL")
        .fetch_one(&db)
        .await
        .expect("count");
    assert_eq!(free, 2);
    let path = format!("/api/v1/jobs/{job}");
    panel.get(&path, &admin).await.ok(200);
    panel.get(&path, &owner).await.problem(404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_removal_that_fails_keeps_the_server_and_its_ports(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&admin, node, "offline", "offline").await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    fake.expect(&["apply"]).await;
    fake.answers(|action| match action {
        Action::Delete(_) => Some(CommandOutcome::Failed),
        other => agreeable(other),
    });
    let reply = panel.delete(server, &admin, "world").await;
    reply.ok(202);
    let job = reply.id("/job/id");
    panel.job_becomes(job, "failed").await;
    let read = panel.get(&format!("/api/v1/jobs/{job}"), &admin).await;
    assert_eq!(
        read.ok(200)["error"],
        "The node could not delete it: as told"
    );
    panel
        .get(&format!("/api/v1/servers/{server}"), &admin)
        .await
        .ok(200);
    let taken: i64 =
        sqlx::query_scalar("SELECT count(*) FROM allocations WHERE server_id IS NOT NULL")
            .fetch_one(&db)
            .await
            .expect("count");
    assert_eq!(taken, 2);

    // It can be tried again.
    fake.answers(agreeable);
    let again = panel.delete(server, &admin, "world").await;
    again.ok(202);
    panel.job_becomes(again.id("/job/id"), "succeeded").await;
}

/// The node takes a power action and reconnects before answering it.
async fn lose_the_answer(db: PgPool, action: &str, before: &str, held: ServerState) -> Lost {
    let panel = Panel::new(&db).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25565).await;
    let server = panel
        .server(&owner, node, before, desired_for(before))
        .await;
    let mut old = FakeNode::connect(&panel, node, vec![status_at(server, before)]).await;
    old.expect(&["apply"]).await;
    old.answers(|_| None);
    let (reply, new) = tokio::join!(panel.power(server, &owner, action), async {
        old.expect(&[action]).await;
        FakeNode::connect(&panel, node, vec![status(server, held)]).await
    });
    reply.problem(503, "node_offline");
    Lost { panel, server, new }
}

struct Lost {
    panel: Panel,
    server: Uuid,
    new: FakeNode,
}

fn desired_for(state: &str) -> &'static str {
    if state == "running" {
        "running"
    } else {
        "offline"
    }
}

fn status_at(server: Uuid, state: &str) -> ServerStatus {
    let wire = if state == "running" {
        ServerState::Running
    } else {
        ServerState::Offline
    };
    status(server, wire)
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_lost_stop_is_sent_again_after_reconnecting(db: PgPool) {
    let mut lost = lose_the_answer(db, "stop", "running", ServerState::Running).await;
    lost.new.expect(&["apply", "stop"]).await;
    lost.new.quiet().await;
    assert_eq!(lost.panel.desired(lost.server).await, "offline");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_lost_start_is_not_turned_into_a_stop(db: PgPool) {
    let mut lost = lose_the_answer(db, "start", "offline", ServerState::Starting).await;
    lost.new.expect(&["apply"]).await;
    lost.new.quiet().await;
    assert_eq!(lost.panel.desired(lost.server).await, "running");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_refused_action_leaves_the_wish_as_it_was(db: PgPool) {
    let panel = Panel::new(&db).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25566).await;
    let off = panel.server(&owner, node, "offline", "offline").await;
    let on = panel.server(&owner, node, "running", "running").await;
    let held = vec![
        status(off, ServerState::Offline),
        status(on, ServerState::Running),
    ];
    let mut fake = FakeNode::connect(&panel, node, held).await;
    fake.expect(&["apply", "apply"]).await;
    for outcome in [
        CommandOutcome::Conflict,
        CommandOutcome::Invalid,
        CommandOutcome::Failed,
        CommandOutcome::UnknownServer,
    ] {
        fake.answers(move |_| Some(outcome));
        panel
            .power(off, &owner, "start")
            .await
            .problem(409, "conflict");
        panel
            .power(on, &owner, "stop")
            .await
            .problem(409, "conflict");
        assert_eq!(panel.desired(off).await, "offline", "{outcome:?}");
        assert_eq!(panel.desired(on).await, "running", "{outcome:?}");
    }
    // Online still, but with no connection to send on.
    panel.state.hub.closed(&fake.connection);
    panel
        .power(off, &owner, "start")
        .await
        .problem(503, "node_offline");
    panel
        .power(on, &owner, "stop")
        .await
        .problem(503, "node_offline");
    assert_eq!(panel.desired(off).await, "offline");
    assert_eq!(panel.desired(on).await, "running");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_power_requests_at_once_leave_the_accepted_wish(db: PgPool) {
    let panel = Panel::new(&db).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&owner, node, "offline", "offline").await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    fake.expect(&["apply"]).await;
    fake.answers_in_turn([CommandOutcome::Accepted, CommandOutcome::Conflict]);
    let replies = tokio::join!(
        panel.power(server, &owner, "start"),
        panel.power(server, &owner, "start"),
    );
    let mut statuses = [replies.0.status.as_u16(), replies.1.status.as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [202, 409]);
    assert_eq!(panel.desired(server).await, "running");
}

/// Answers everything but `stop`, which the test answers when it likes.
fn silent_on_stop(action: &Action) -> Option<CommandOutcome> {
    match action {
        Action::Power(power) if *power == PowerAction::Stop as i32 => None,
        other => agreeable(other),
    }
}

async fn answer(node: &FakeNode, command: &str, outcome: CommandOutcome) {
    let result = CommandResult {
        command_id: command.to_owned(),
        outcome: outcome.into(),
        detail: String::new(),
    };
    node.send(node_message::Message::Result(result)).await;
}

/// Far less than the time a command has to be answered in.
const AT_ONCE: Duration = Duration::from_secs(3);

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_kill_does_not_wait_for_an_unanswered_stop(db: PgPool) {
    let panel = Panel::new(&db).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&owner, node, "running", "running").await;
    let held = vec![status(server, ServerState::Running)];
    let mut fake = FakeNode::connect(&panel, node, held).await;
    fake.expect(&["apply"]).await;
    fake.answers(silent_on_stop);

    let (stopped, ()) = tokio::join!(panel.power(server, &owner, "stop"), async {
        let stop = fake.command().await;
        let kill = timeout(AT_ONCE, panel.power(server, &owner, "kill")).await;
        kill.expect("at once").ok(202);
        fake.expect(&["kill"]).await;
        answer(&fake, &stop.id, CommandOutcome::Conflict).await;
    });
    stopped.problem(409, "conflict");
    assert_eq!(panel.desired(server).await, "offline");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_kill_does_not_wait_for_a_reconnect_to_finish(db: PgPool) {
    let panel = Panel::new(&db).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&owner, node, "running", "offline").await;
    let held = vec![status(server, ServerState::Running)];
    let mut fake = FakeNode::connect(&panel, node, held).await;
    // Before anything is sent: nothing has run since the node connected.
    fake.answers(silent_on_stop);
    fake.expect(&["apply", "stop"]).await;
    let kill = timeout(AT_ONCE, panel.power(server, &owner, "kill")).await;
    kill.expect("at once").ok(202);
    fake.expect(&["kill"]).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_start_asked_for_before_a_kill_is_not_sent_after_it(db: PgPool) {
    let panel = Panel::new(&db).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&owner, node, "running", "running").await;
    let held = vec![status(server, ServerState::Running)];
    let mut fake = FakeNode::connect(&panel, node, held).await;
    fake.expect(&["apply"]).await;
    fake.answers(silent_on_stop);

    let (stopped, restarted, ()) = tokio::join!(
        panel.power(server, &owner, "stop"),
        async {
            // Asked for while the stop holds the turn.
            tokio::time::sleep(Duration::from_millis(300)).await;
            panel.power(server, &owner, "restart").await
        },
        async {
            let stop = fake.command().await;
            tokio::time::sleep(Duration::from_millis(900)).await;
            panel.power(server, &owner, "kill").await.ok(202);
            fake.expect(&["kill"]).await;
            answer(&fake, &stop.id, CommandOutcome::Accepted).await;
        }
    );
    stopped.ok(202);
    restarted.problem(409, "conflict");
    fake.quiet().await;
    assert_eq!(panel.desired(server).await, "offline");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn refused_kills_and_the_actions_they_pass_leave_no_false_wish(db: PgPool) {
    let panel = Panel::new(&db).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25566).await;
    let on = panel.server(&owner, node, "running", "running").await;
    let off = panel.server(&owner, node, "offline", "offline").await;
    let held = vec![
        status(on, ServerState::Running),
        status(off, ServerState::Offline),
    ];
    let mut fake = FakeNode::connect(&panel, node, held).await;
    fake.expect(&["apply", "apply"]).await;

    fake.answers(|_| Some(CommandOutcome::Conflict));
    panel
        .power(on, &owner, "kill")
        .await
        .problem(409, "conflict");
    fake.expect(&["kill"]).await;
    assert_eq!(panel.desired(on).await, "running");

    // A start still unanswered, then a kill, both refused, in either order.
    for start_first in [true, false] {
        fake.answers(|_| None);
        panel.state.hub.closed(&fake.connection);
        // Both are listed, so that reconnecting has nothing to start.
        let held = vec![
            status(on, ServerState::Running),
            status(off, ServerState::Offline),
        ];
        fake = FakeNode::connect(&panel, node, held).await;
        fake.expect(&["apply", "apply"]).await;
        fake.answers(|_| None);
        // The stored state is made live so that there is something to kill.
        let (started, killed, ()) = tokio::join!(
            panel.power(off, &owner, "start"),
            async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                panel.power(off, &owner, "kill").await
            },
            async {
                let start = fake.command().await;
                sqlx::query("UPDATE servers SET observed_state = 'starting' WHERE id = $1")
                    .bind(off)
                    .execute(&db)
                    .await
                    .expect("starting");
                let kill = fake.command().await;
                let mut order = [start.id, kill.id];
                if !start_first {
                    order.reverse();
                }
                for id in order {
                    answer(&fake, &id, CommandOutcome::Conflict).await;
                }
            }
        );
        started.problem(409, "conflict");
        killed.problem(409, "conflict");
        assert_eq!(panel.desired(off).await, "offline", "{start_first}");
        sqlx::query("UPDATE servers SET observed_state = 'offline' WHERE id = $1")
            .bind(off)
            .execute(&db)
            .await
            .expect("offline again");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_an_admin_is_told_of_and_given_delete(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&owner, node, "offline", "offline").await;
    let path = format!("/api/v1/servers/{server}");
    let may_delete = |body: &Value| {
        let held = body["permissions"].as_array().expect("list");
        held.contains(&json!("server.delete"))
    };
    assert!(may_delete(panel.get(&path, &admin).await.ok(200)));
    assert!(!may_delete(panel.get(&path, &owner).await.ok(200)));
    // Refused for who asks before what was typed is looked at.
    panel
        .delete(server, &owner, "wrong")
        .await
        .problem(403, "forbidden");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_reinstalls_and_deletes_a_suspended_server(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&owner, node, "offline", "offline").await;
    sqlx::query("UPDATE servers SET suspended = true")
        .execute(&db)
        .await
        .expect("suspended");
    let _fake = FakeNode::connect(&panel, node, vec![]).await;
    panel.reinstall(server, &admin, "world").await.ok(202);
    panel.delete(server, &admin, "world").await.ok(202);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_that_is_not_yours_reads_like_one_that_does_not_exist(db: PgPool) {
    let panel = Panel::new(&db).await;
    let owner = panel.user("owner", false).await;
    let other = panel.user("other", false).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&owner, node, "offline", "offline").await;
    let job = panel.job(server, "install", "running").await;
    let none = Uuid::now_v7();

    let power = [
        panel.power(server, &other, "start").await,
        panel.power(none, &other, "start").await,
    ];
    let reinstall = [
        panel.reinstall(server, &other, "world").await,
        panel.reinstall(none, &other, "world").await,
    ];
    let delete = [
        panel.delete(server, &other, "world").await,
        panel.delete(none, &other, "world").await,
    ];
    let jobs = [
        panel.get(&format!("/api/v1/jobs/{job}"), &other).await,
        panel.get(&format!("/api/v1/jobs/{none}"), &other).await,
    ];
    for [theirs, missing] in [power, reinstall, delete, jobs] {
        theirs.problem(404, "not_found");
        missing.problem(404, "not_found");
        assert_eq!(theirs.body, missing.body);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_caller_who_leaves_after_the_commit_still_gets_an_install(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25565).await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    let body = panel.create_body(node).await;

    // The request only moves when it is polled here, so it is dropped as soon as the server
    // can be seen to be stored.
    let server = {
        let mut request = pin!(panel.post("/api/v1/servers", &admin, body));
        loop {
            let answered = futures_util::poll!(request.as_mut()).is_ready();
            let stored = sqlx::query_scalar::<_, Uuid>("SELECT id FROM servers")
                .fetch_optional(&db)
                .await
                .expect("query");
            if let Some(server) = stored {
                break server;
            }
            assert!(!answered, "answered without storing anything");
        }
    };

    fake.expect(&["apply", "install"]).await;
    assert!(panel.state.hub.subscribe(server).is_some());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_repeat_carries_on_with_a_server_that_was_only_stored(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25565).await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    let body = panel.create_body(node).await;

    // As a panel that stopped right after the commit would leave it.
    let request: CreateServer = serde_json::from_value(body.clone()).expect("request");
    let hash = Sha256::digest(serde_json::to_vec(&request).expect("serialises"));
    let new = NewServer {
        id: Uuid::now_v7(),
        job_id: Uuid::now_v7(),
        name: &request.name,
        owner_id: admin.id,
        node_id: node,
        template_id: request.template_id,
        image: "ghcr.io/pterodactyl/yolks:java_25",
        limits: request.limits,
        process_limit: 512,
        port: None,
        variables: &[("EULA".into(), "true".into())],
        key: Some(("once", hash.as_slice())),
        by_owner: false,
    };
    let stored = servers::create(
        &db,
        &new,
        &kurogane_db::audit::Note::server(
            &kurogane_db::audit::Actor::system(),
            "server.create",
            None,
            new.id,
            new.name,
        ),
    )
    .await
    .expect("stored");
    assert!(matches!(stored, Creation::Created));
    assert!(panel.state.hub.subscribe(new.id).is_none());

    let headers = [FROM_PANEL, JSON, ("idempotency-key", "once")];
    let repeat = async || {
        let body = Some(body.to_string());
        let path = "/api/v1/servers";
        panel
            .request(Method::POST, path, Some(&admin), &headers, body)
            .await
    };
    assert_eq!(repeat().await.ok(202)["server"]["id"], json!(new.id));
    fake.expect(&["apply", "install"]).await;
    assert!(panel.state.hub.subscribe(new.id).is_some());
    repeat().await.ok(202);
    fake.quiet().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_repeat_does_not_send_an_unanswered_install_again(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25566).await;
    // Once this server hears from the panel, the connection has been dealt with. Later than the
    // create, it would count the new server's install as its own to send again.
    panel.server(&admin, node, "offline", "offline").await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    fake.expect(&["apply"]).await;
    fake.answers(|action| match action {
        Action::Install(_) => None,
        other => agreeable(other),
    });
    let body = panel.create_body(node).await.to_string();
    let headers = [FROM_PANEL, JSON, ("idempotency-key", "once")];
    let send = async || {
        let body = Some(body.clone());
        let path = "/api/v1/servers";
        panel
            .request(Method::POST, path, Some(&admin), &headers, body)
            .await
    };
    send().await.ok(202);
    fake.expect(&["apply", "install"]).await;
    send().await.ok(202);
    // Past the wait for an answer, after which a repeat that was waiting its turn would send.
    tokio::time::sleep(Duration::from_secs(11)).await;
    fake.quiet().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_whose_server_was_deleted_is_a_conflict_and_creates_nothing(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25565).await;
    let _fake = FakeNode::connect(&panel, node, vec![]).await;
    let body = panel.create_body(node).await.to_string();
    let headers = [FROM_PANEL, JSON, ("idempotency-key", "once")];
    let send = async || {
        let body = Some(body.clone());
        let path = "/api/v1/servers";
        panel
            .request(Method::POST, path, Some(&admin), &headers, body)
            .await
    };
    let first = send().await;
    first.ok(202);
    let server = first.id("/server/id");
    panel.delete(server, &admin, "world").await.ok(202);
    until(async || panel.state.hub.subscribe(server).is_none()).await;

    for _ in 0..2 {
        let again = send().await;
        again.problem(409, "conflict");
        let detail = again.body["detail"].as_str().expect("detail");
        assert!(detail.contains("deleted"), "{detail}");
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM servers")
        .fetch_one(&db)
        .await
        .expect("count");
    assert_eq!(count, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_number_too_large_to_hold_is_still_named(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25565).await;
    let _fake = FakeNode::connect(&panel, node, vec![]).await;
    let good = panel.create_body(node).await.to_string();
    let send = async |body: String| {
        let path = "/api/v1/servers";
        panel
            .request(
                Method::POST,
                path,
                Some(&admin),
                &[FROM_PANEL, JSON],
                Some(body),
            )
            .await
    };
    for number in [
        "65536",
        "131072",
        "-1",
        "4294967296",
        "18446744073709551616",
        "1e30",
    ] {
        let body = good.replacen('{', &format!("{{\"port\":{number},"), 1);
        send(body).await.fields(&["port"]);
    }
    for (name, given) in [
        ("memory_bytes", GIB.to_string()),
        ("cpu_percent", "100".to_owned()),
        ("disk_bytes", GIB.to_string()),
    ] {
        for number in ["-4294967196", "9223372036854775808", "1e40", "-1e40"] {
            let was = format!("\"{name}\":{given}");
            assert!(good.contains(&was), "{good}");
            let body = good.replace(&was, &format!("\"{name}\":{number}"));
            send(body).await.fields(&[&format!("limits.{name}")]);
        }
    }
    // More than 32 bits hold, which only the limit kept in 32 refuses for its size.
    let body = good.replace("\"cpu_percent\":100", "\"cpu_percent\":4294967396");
    send(body).await.fields(&["limits.cpu_percent"]);
    // A fraction is still not a whole number.
    let body = good.replacen('{', "{\"port\":25565.5,", 1);
    send(body).await.problem(400, "bad_request");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_name_cannot_hide_or_reorder_text(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25580).await;
    let _fake = FakeNode::connect(&panel, node, vec![]).await;
    let good = panel.create_body(node).await;
    let send = async |name: &str| {
        let mut body = good.clone();
        body["name"] = json!(name);
        panel.post("/api/v1/servers", &admin, body).await
    };
    for hidden in [
        '\u{ad}',
        '\u{61c}',
        '\u{180e}',
        '\u{200b}',
        '\u{200c}',
        '\u{200e}',
        '\u{200f}',
        '\u{2028}',
        '\u{2029}',
        '\u{202a}',
        '\u{202e}',
        '\u{2060}',
        '\u{2066}',
        '\u{2069}',
        '\u{206f}',
        '\u{3164}',
        '\u{fe00}',
        '\u{fe0f}',
        '\u{feff}',
        '\u{e0041}',
        '\u{e0100}',
    ] {
        send(&format!("a{hidden}b")).await.fields(&["name"]);
    }
    // A joiner that joins no two emoji is only an invisible character.
    for name in [
        "a \u{fe0f}b",
        "a\u{200d}b",
        "a\u{200d}😀",
        "😀\u{200d}b",
        "😀\u{200d}",
    ] {
        send(name).await.fields(&["name"]);
    }
    // A family, a flag with a variation selector, a skin tone, and ordinary other scripts.
    for name in [
        "👨\u{200d}👩\u{200d}👧 world",
        "🏳\u{fe0f}\u{200d}🌈",
        "👩🏽\u{200d}💻",
        "❤\u{fe0f}\u{200d}🔥",
        "Žemė мир 世界 مرحبا",
        "Level 1\u{fe0f}\u{20e3}",
        "🅰\u{fe0f} ℹ\u{fe0f} Ⓜ\u{fe0f}",
    ] {
        send(name).await.ok(202);
    }
}
