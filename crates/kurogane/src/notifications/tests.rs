//! Notifications from what happens to what a receiver on this machine gets. Time is moved by
//! changing what is stored, never waited for.

use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Mutex, atomic::Ordering},
};

use axum::{Router, body::Bytes, http::HeaderMap, http::Method, http::StatusCode, http::Uri};
use base64::{Engine, prelude::BASE64_STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use kurogane_core::notifications::Event;
use kurogane_db::{PgPool, notifications as db, servers};
use kurogane_proto::v1::{Heartbeat, ServerState, ServerStats, node_message};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::postgres::PgPoolOptions;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use uuid::Uuid;

use super::{deliver, watch};
use crate::{
    AppState, Config,
    api::servers::testing::{Caller, FakeNode, ORIGIN, Panel, status},
    backups,
};

const OWN: &str = "/api/v1/account/notifications";
const PANELS: &str = "/api/v1/admin/notifications";

struct Got {
    path: String,
    headers: HeaderMap,
    body: String,
}

impl Got {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("JSON")
    }

    fn header(&self, name: &str) -> &str {
        self.headers[name].to_str().expect("text")
    }
}

/// Answers `204`, or what it was told to, in turn.
#[derive(Clone)]
struct Receiver {
    port: u16,
    got: Arc<Mutex<Vec<Got>>>,
    answers: Arc<Mutex<VecDeque<(u16, &'static str)>>>,
}

impl Receiver {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let receiver = Self {
            port: listener.local_addr().expect("address").port(),
            got: Arc::default(),
            answers: Arc::default(),
        };
        let seen = receiver.clone();
        let app = Router::new().fallback(async move |uri: Uri, headers: HeaderMap, body: Bytes| {
            seen.got.lock().expect("got").push(Got {
                path: uri.to_string(),
                headers,
                body: String::from_utf8(body.to_vec()).expect("text"),
            });
            let answer = seen.answers.lock().expect("answers").pop_front();
            let (status, value) = answer.unwrap_or((204, ""));
            let mut headers = HeaderMap::new();
            if status == 429 {
                headers.insert("retry-after", value.parse().expect("header"));
            } else if status == 302 {
                headers.insert("location", value.parse().expect("header"));
            }
            (StatusCode::from_u16(status).expect("status"), headers)
        });
        tokio::spawn(async move { axum::serve(listener, app).await });
        receiver
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn answer(&self, status: u16, value: &'static str) {
        self.answers
            .lock()
            .expect("answers")
            .push_back((status, value));
    }

    fn count(&self, path: &str) -> usize {
        let got = self.got.lock().expect("got");
        got.iter().filter(|g| g.path.starts_with(path)).count()
    }

    /// The events that arrived at a path, in order.
    fn events(&self, path: &str) -> Vec<String> {
        let got = self.got.lock().expect("got");
        got.iter()
            .filter(|g| g.path == path)
            .map(|g| g.json()["event"].as_str().expect("event").to_owned())
            .collect()
    }
}

struct World {
    panel: Panel,
    data: TempDir,
    admin: Caller,
    owner: Caller,
    node: Uuid,
    server: Uuid,
    receiver: Receiver,
}

/// A panel on this database whose key is in `data`, and which may connect to this machine.
async fn panel_on(db: &PgPool, data: &TempDir) -> Panel {
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with((*db.connect_options()).clone())
        .await
        .expect("pool");
    let config = Config {
        listen: ([127, 0, 0, 1], 0).into(),
        public_url: ORIGIN.parse().expect("url"),
        trusted_proxies: Vec::new(),
        data_dir: data.path().to_path_buf(),
        node_listen: ([127, 0, 0, 1], 0).into(),
        node_address: None,
        source_url: None,
    };
    let state = AppState::new(pool, config);
    crate::secret_key::start(&state).await.expect("key");
    state.notifications.local.store(true, Ordering::Relaxed);
    Panel::around(state).await
}

impl World {
    async fn new(db: &PgPool) -> Self {
        let data = tempfile::tempdir().expect("directory");
        let panel = panel_on(db, &data).await;
        let admin = panel.user("admin", true).await;
        let owner = panel.user("owner", false).await;
        let node = panel.node("alpha", 25600).await;
        let server = panel.server(&owner, node, "offline", "offline").await;
        Self {
            panel,
            data,
            admin,
            owner,
            node,
            server,
            receiver: Receiver::start().await,
        }
    }

    /// The same database and key, after the panel was stopped.
    async fn restart(&mut self, db: &PgPool) {
        self.panel = panel_on(db, &self.data).await;
    }

    /// A target that leads to `address`, which the API would not take as it is not https.
    async fn target_at(
        &self,
        owner: Option<&Caller>,
        channel: &str,
        address: &str,
        events: &[&str],
    ) -> (Uuid, Option<String>) {
        let id = Uuid::now_v7();
        let key = self.panel.state.secret_key().expect("key");
        let secret = (channel == "webhook").then(|| super::send::new_secret().expect("secret"));
        sqlx::query(
            "INSERT INTO notification_targets \
                 (id, owner_id, name, channel, address, address_hint, secret, events) \
             VALUES ($1, $2, 'hook', $3, $4, 'hint', $5, $6)",
        )
        .bind(id)
        .bind(owner.map(|o| o.id))
        .bind(channel)
        .bind(key.seal(id, address.as_bytes()).expect("sealed"))
        .bind(
            secret
                .as_ref()
                .map(|s| key.seal(id, s.as_bytes()).expect("sealed")),
        )
        .bind(events)
        .execute(&self.panel.db)
        .await
        .expect("target");
        (id, secret)
    }

    async fn hook(&self, owner: Option<&Caller>, path: &str, events: &[&str]) -> Uuid {
        let url = self.receiver.url(path);
        self.target_at(owner, "webhook", &url, events).await.0
    }

    async fn run(&self, sql: &'static str, id: Uuid) {
        sqlx::query(sql)
            .bind(id)
            .execute(&self.panel.db)
            .await
            .expect("query");
    }

    async fn number(&self, sql: &'static str, id: Uuid) -> i64 {
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_one(&self.panel.db)
            .await
            .expect("query")
    }

    async fn send_due(&self) {
        for task in deliver(&self.panel.state).await {
            task.await.expect("sent");
        }
    }

    /// Makes what waits due, as time would.
    async fn hurry(&self) {
        sqlx::query(
            "UPDATE notification_deliveries SET next_try_at = now() WHERE status = 'waiting'",
        )
        .execute(&self.panel.db)
        .await
        .expect("hurried");
        self.send_due().await;
    }

    async fn watch(&self) {
        watch(&self.panel.state, true).await.expect("watched");
        self.send_due().await;
    }

    /// What a node reports, as happening now.
    async fn report(&self, node: &FakeNode, server: Uuid, state: ServerState, name: &str) {
        let mut report = status(server, state);
        report.changed_at_ms = OffsetDateTime::now_utc().unix_timestamp() * 1000;
        report.exit_code = (state == ServerState::Crashed).then_some(137);
        node.send(node_message::Message::Status(report)).await;
        self.panel.observed_becomes(server, name).await;
    }

    async fn crash(&self, node: &FakeNode) {
        self.report(node, self.server, ServerState::Running, "running")
            .await;
        self.report(node, self.server, ServerState::Crashed, "crashed")
            .await;
        self.send_due().await;
    }

    async fn beat(&self, node: &FakeNode, node_used: u64, server_used: u64) {
        node.send(node_message::Message::Heartbeat(Heartbeat {
            disk_used_bytes: node_used,
            servers: vec![ServerStats {
                server_id: self.server.to_string(),
                disk_bytes: server_used,
                ..Default::default()
            }],
            ..Default::default()
        }))
        .await;
        self.watch().await;
    }

    async fn failed_backup(&self, name: &str) -> Uuid {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO backups (id, server_id, node_id, name, scheduled) \
             VALUES ($1, $2, $3, $4, false)",
        )
        .bind(id)
        .bind(self.server)
        .bind(self.node)
        .bind(name)
        .execute(&self.panel.db)
        .await
        .expect("backup");
        id
    }

    /// The node is enrolled and was last heard from `ago` seconds ago.
    async fn heard(&self, node: Uuid, ago: f64) {
        sqlx::query(
            "UPDATE nodes SET certificate_fingerprint = sha256('a'), disk_bytes = 1000, \
                    last_seen_at = now() - make_interval(secs => $2) WHERE id = $1",
        )
        .bind(node)
        .bind(ago)
        .execute(&self.panel.db)
        .await
        .expect("node");
    }
}

const ALL: [&str; 4] = [
    "server.crashed",
    "backup.failed",
    "disk.low",
    "node.offline",
];

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_crash_is_told_once_until_the_server_has_run_for_10_minutes(db: PgPool) {
    let mut world = World::new(&db).await;
    world.hook(None, "/panel", &ALL).await;
    world
        .hook(Some(&world.owner), "/own", &["server.crashed"])
        .await;
    world
        .hook(Some(&world.admin), "/other", &["server.crashed"])
        .await;
    let node = FakeNode::connect(&world.panel, world.node, Vec::new()).await;
    // A crash loop.
    for _ in 0..3 {
        world.crash(&node).await;
    }
    assert_eq!(world.receiver.count("/panel"), 1);
    assert_eq!(world.receiver.count("/own"), 1);
    assert_eq!(world.receiver.count("/other"), 0, "not their server");
    let text = world.receiver.got.lock().expect("got")[0].json()["text"].clone();
    assert_eq!(
        text,
        "The server world crashed. It ended with exit code 137."
    );

    world.restart(&db).await;
    let node = FakeNode::connect(&world.panel, world.node, Vec::new()).await;
    world.watch().await;
    world.crash(&node).await;
    assert_eq!(world.receiver.count("/own"), 1, "not again after a restart");

    // Looked at after 10 minutes of running.
    world
        .report(&node, world.server, ServerState::Running, "running")
        .await;
    world.heard(world.node, 0.0).await;
    let old = "UPDATE servers SET state_changed_at = now() - interval '11 minutes' WHERE id = $1";
    world.run(old, world.server).await;
    world.watch().await;
    let states = "SELECT count(*) FROM notification_states WHERE subject_id = $1";
    assert_eq!(world.number(states, world.server).await, 0);
    world.crash(&node).await;
    assert_eq!(world.receiver.count("/own"), 2);

    // Crashing after 10 minutes that nothing looked at.
    world
        .report(&node, world.server, ServerState::Running, "running")
        .await;
    world.run(old, world.server).await;
    world
        .report(&node, world.server, ServerState::Crashed, "crashed")
        .await;
    world.send_due().await;
    assert_eq!(world.receiver.count("/own"), 3);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_reports_at_once_are_one_message(db: PgPool) {
    let world = World::new(&db).await;
    world.hook(None, "/panel", &ALL).await;
    let seen = servers::Observed {
        state: kurogane_core::lifecycle::State::Crashed,
        changed_at: OffsetDateTime::now_utc(),
        started_at: None,
        exit_code: None,
        out_of_memory: true,
        problem: None,
        asleep: false,
    };
    let pool = &world.panel.db;
    let (one, two) = tokio::join!(
        servers::record_status(pool, world.server, &seen, None),
        servers::record_status(pool, world.server, &seen, None),
    );
    one.expect("stored");
    two.expect("stored");
    let (a, b) = tokio::join!(
        db::server_disk_low(pool, world.server),
        db::server_disk_low(pool, world.server),
    );
    a.expect("stored");
    b.expect("stored");
    tokio::join!(world.send_due(), world.send_due());
    let mut events = world.receiver.events("/panel");
    events.sort();
    assert_eq!(events, ["disk.low", "server.crashed"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_full_disk_is_told_once_until_it_was_below_85_percent(db: PgPool) {
    let mut world = World::new(&db).await;
    world.hook(None, "/panel", &ALL).await;
    world.hook(Some(&world.owner), "/own", &["disk.low"]).await;
    world.heard(world.node, 0.0).await;
    let node = FakeNode::connect(&world.panel, world.node, Vec::new()).await;
    let gib = 1_u64 << 30;
    let (full, between, room) = (gib * 9 / 10 + 1, gib * 87 / 100, gib / 2);
    world.beat(&node, 100, room).await;
    assert_eq!(world.receiver.count("/"), 0);
    for used in [full, gib, between, full] {
        world.beat(&node, 100, used).await;
    }
    assert_eq!(world.receiver.count("/own"), 1);
    // A node's disk is the panel's business only.
    for used in [900, 950, 870, 900] {
        world.beat(&node, used, between).await;
    }
    assert_eq!(world.receiver.events("/panel"), ["disk.low", "disk.low"]);
    assert_eq!(world.receiver.count("/own"), 1);

    // A restart, and a server that is stopped keeps what it last said.
    world.restart(&db).await;
    world.watch().await;
    let node = FakeNode::connect(&world.panel, world.node, Vec::new()).await;
    world.beat(&node, 900, full).await;
    assert_eq!(world.receiver.count("/panel"), 2);

    world.beat(&node, 800, room).await;
    world.beat(&node, 900, full).await;
    assert_eq!(world.receiver.count("/panel"), 4);
    assert_eq!(world.receiver.count("/own"), 2);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn each_failed_backup_is_told_unless_cancelled_or_the_node_is_away(db: PgPool) {
    let mut world = World::new(&db).await;
    world.hook(None, "/panel", &ALL).await;
    world
        .hook(Some(&world.owner), "/own", &["backup.failed"])
        .await;
    let away = world.failed_backup("while-away").await;
    backups::cut_short(&world.panel.state, world.server, away, "It stopped.").await;

    let _node = FakeNode::connect(&world.panel, world.node, Vec::new()).await;
    let first = world.failed_backup("nightly").await;
    let words = "The node could not do that: /data/secret-file is in the way";
    for _ in 0..2 {
        backups::cut_short(&world.panel.state, world.server, first, words).await;
    }
    let cancelled = world.failed_backup("cancelled").await;
    let note = kurogane_db::audit::Note::server(
        &kurogane_db::audit::Actor::system(),
        "backup.cancel",
        Some(kurogane_core::account::ActivityArea::Data),
        world.server,
        "world",
    );
    backups::cancel(&world.panel.state, world.server, cancelled, &note)
        .await
        .expect("cancelled");
    world.send_due().await;
    world.restart(&db).await;
    world.send_due().await;
    assert_eq!(world.receiver.events("/own"), ["backup.failed"]);
    assert_eq!(world.receiver.events("/panel"), ["backup.failed"]);
    let message = world.receiver.got.lock().expect("got")[0].json();
    assert_eq!(
        message["text"],
        "The backup nightly of the server world failed. The node could not do that."
    );
    assert_eq!(
        message["subject"],
        json!({ "kind": "backup", "id": first, "name": "nightly" })
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_is_told_offline_once_until_it_was_online_again(db: PgPool) {
    let mut world = World::new(&db).await;
    world.hook(None, "/panel", &ALL).await;
    // Never enrolled, and revoked.
    let never = world.panel.node("never", 25565).await;
    let old = "UPDATE nodes SET last_seen_at = now() - interval '1 hour' WHERE id = $1";
    world.run(old, never).await;
    world.heard(world.node, 60.0).await;
    world.watch().await;
    world.heard(world.node, 180.0).await;
    watch(&world.panel.state, false).await.expect("watched");
    world.send_due().await;
    assert_eq!(world.receiver.count("/"), 0, "too soon");

    tokio::join!(world.watch(), world.watch());
    world.restart(&db).await;
    world.watch().await;
    assert_eq!(world.receiver.events("/panel"), ["node.offline"]);

    // Online again, and gone again.
    world.heard(world.node, 0.0).await;
    world.watch().await;
    world.heard(world.node, 180.0).await;
    let since = "UPDATE notification_states SET since = now() - interval '1 hour' \
                 WHERE subject_id = $1";
    assert_eq!(
        world
            .number(
                "SELECT count(*) FROM notification_states WHERE subject_id = $1",
                world.node
            )
            .await,
        0
    );
    world.run(since, world.node).await;
    world.watch().await;
    assert_eq!(world.receiver.count("/panel"), 2);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_owner_takes_over_what_is_heard(db: PgPool) {
    let world = World::new(&db).await;
    world.hook(Some(&world.owner), "/old", &ALL).await;
    world.hook(Some(&world.admin), "/new", &ALL).await;
    let node = FakeNode::connect(&world.panel, world.node, Vec::new()).await;
    world
        .report(&node, world.server, ServerState::Running, "running")
        .await;
    // Stored for the old owner, and not sent before the server changes hands.
    world
        .report(&node, world.server, ServerState::Crashed, "crashed")
        .await;
    sqlx::query("UPDATE servers SET owner_id = $2 WHERE id = $1")
        .bind(world.server)
        .bind(world.admin.id)
        .execute(&world.panel.db)
        .await
        .expect("given away");
    world.send_due().await;
    assert_eq!(world.receiver.count("/old"), 0);
    db::server_disk_low(&world.panel.db, world.server)
        .await
        .expect("stored");
    world.send_due().await;
    assert_eq!(world.receiver.events("/new"), ["disk.low"]);
    assert_eq!(world.receiver.count("/old"), 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_failed_is_tried_after_1_5_and_30_minutes_and_then_given_up(db: PgPool) {
    let world = World::new(&db).await;
    let target = world.hook(None, "/panel", &ALL).await;
    db::node_happening(&world.panel.db, Event::NodeOffline, world.node, "alpha")
        .await
        .expect("stored");
    let wait = "SELECT round(extract(epoch FROM next_try_at - now()) / 10)::int8 * 10 \
                FROM notification_deliveries WHERE target_id = $1";
    let failed = "SELECT count(*) FROM notification_deliveries \
                  WHERE target_id = $1 AND status = 'failed'";
    for _ in 0..4 {
        world.receiver.answer(500, "");
    }
    world.send_due().await;
    for seconds in [60, 300, 1800] {
        assert_eq!(world.number(wait, target).await, seconds);
        world.send_due().await;
        world.hurry().await;
    }
    assert_eq!(world.number(failed, target).await, 1);
    world.hurry().await;
    assert_eq!(world.receiver.count("/panel"), 4);
    {
        let got = world.receiver.got.lock().expect("got");
        let id = got[0].header("webhook-id");
        assert!(got.iter().all(|g| g.header("webhook-id") == id), "one ID");
    }
    let row = db::target(&world.panel.db, target)
        .await
        .expect("read")
        .expect("there");
    assert_eq!(row.problem.as_deref(), Some("It answered 500."));
    assert!(row.enabled && row.last_sent_at.is_none());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_429_waits_as_asked_and_a_410_turns_the_target_off(db: PgPool) {
    let world = World::new(&db).await;
    let target = world.hook(None, "/panel", &ALL).await;
    let pool = &world.panel.db;
    for name in ["one", "two"] {
        db::node_happening(pool, Event::NodeOffline, Uuid::now_v7(), name)
            .await
            .expect("stored");
    }
    let wait = "SELECT round(extract(epoch FROM min(next_try_at) - now()) / 10)::int8 * 10 \
                FROM notification_deliveries WHERE target_id = $1 AND status = 'waiting'";
    world.receiver.answer(429, "120");
    world.send_due().await;
    // Both wait: the receiver said so of everything.
    assert_eq!(world.number(wait, target).await, 120);
    world.send_due().await;
    assert_eq!(world.receiver.count("/panel"), 1);
    world.receiver.answer(429, "999999");
    world.hurry().await;
    assert_eq!(world.number(wait, target).await, 3600);

    world.receiver.answer(410, "");
    world.hurry().await;
    let row = db::target(pool, target)
        .await
        .expect("read")
        .expect("there");
    assert!(!row.enabled);
    assert!(row.problem.expect("says why").contains("turned off"));
    let waiting = "SELECT count(*) FROM notification_deliveries \
                   WHERE target_id = $1 AND status = 'waiting'";
    assert_eq!(world.number(waiting, target).await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_is_past_20_a_minute_comes_as_one_message(db: PgPool) {
    let world = World::new(&db).await;
    world.hook(None, "/panel", &ALL).await;
    let tell = async |number: usize| {
        let name = format!("n{number:02}");
        db::node_happening(&world.panel.db, Event::NodeOffline, Uuid::now_v7(), &name)
            .await
            .expect("stored");
    };
    for number in 0..25 {
        tell(number).await;
    }
    world.send_due().await;
    assert_eq!(world.receiver.count("/panel"), 20);
    for number in 25..32 {
        tell(number).await;
    }
    world.send_due().await;
    assert_eq!(world.receiver.count("/panel"), 20, "the summary waits");
    world.hurry().await;
    let got = world.receiver.got.lock().expect("got");
    assert_eq!(got.len(), 21);
    let summary = got[20].json();
    assert_eq!(summary["title"], "12 more notifications");
    let text = summary["text"].as_str().expect("text");
    assert!(text.starts_with("Node n20 is offline\n"), "{text}");
    assert!(text.ends_with("Node n29 is offline\nand 2 more"), "{text}");
    assert_eq!(summary.get("of"), None);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn private_addresses_and_redirects_are_refused(db: PgPool) {
    let world = World::new(&db).await;
    let port = world.receiver.port;
    let literal = world.hook(None, "/literal", &ALL).await;
    // A name that resolves to this machine.
    let named = format!("http://localhost:{port}/named");
    let (named, _) = world.target_at(None, "webhook", &named, &ALL).await;
    let local = &world.panel.state.notifications.local;
    local.store(false, Ordering::Relaxed);
    for id in [literal, named] {
        let url = format!("{PANELS}/{id}/test");
        let reply = world.panel.post(&url, &world.admin, Value::Null).await;
        assert_eq!(
            reply.ok(200),
            &json!({ "ok": false, "problem": "It leads to a private or special address." })
        );
    }
    assert_eq!(world.receiver.count("/"), 0);

    local.store(true, Ordering::Relaxed);
    world.receiver.answer(302, "/elsewhere");
    let url = format!("{PANELS}/{literal}/test");
    let reply = world.panel.post(&url, &world.admin, Value::Null).await;
    assert_eq!(reply.ok(200)["ok"], false);
    assert_eq!(world.receiver.count("/literal"), 1);
    assert_eq!(world.receiver.count("/elsewhere"), 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_arrives_is_signed_and_a_name_pings_nobody(db: PgPool) {
    let world = World::new(&db).await;
    world
        .run(
            "UPDATE servers SET name = '@everyone' WHERE id = $1",
            world.server,
        )
        .await;
    let url = world.receiver.url("/hook");
    let (_, secret) = world.target_at(None, "webhook", &url, &ALL).await;
    let chat = world.receiver.url("/chat");
    world.target_at(None, "discord", &chat, &ALL).await;
    db::server_disk_low(&world.panel.db, world.server)
        .await
        .expect("stored");
    world.send_due().await;
    let got = world.receiver.got.lock().expect("got");
    let hook = got.iter().find(|g| g.path == "/hook").expect("webhook");
    let key = BASE64_STANDARD
        .decode(
            secret
                .expect("secret")
                .strip_prefix("whsec_")
                .expect("prefix"),
        )
        .expect("base64");
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).expect("key");
    let (id, at) = (hook.header("webhook-id"), hook.header("webhook-timestamp"));
    mac.update(format!("{id}.{at}.{}", hook.body).as_bytes());
    let signed = BASE64_STANDARD.encode(mac.finalize().into_bytes());
    assert_eq!(hook.header("webhook-signature"), format!("v1,{signed}"));
    let body = hook.json();
    assert_eq!(body["id"], id);
    assert_eq!(body["event"], "disk.low");
    assert_eq!(body["subject"]["kind"], "server");
    // The panel of this test has no public address.
    assert_eq!(body["url"], Value::Null);

    let chat = got
        .iter()
        .find(|g| g.path == "/chat?wait=true")
        .expect("discord");
    let body = chat.json();
    assert_eq!(body["allowed_mentions"], json!({ "parse": [] }));
    assert_eq!(
        body["embeds"][0]["title"],
        "@everyone is almost out of disk space"
    );
}

/// A mail server that takes one letter after the other and keeps them.
async fn mailbox() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let port = listener.local_addr().expect("address").port();
    let letters: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = letters.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut stream = BufReader::new(stream);
            stream.write_all(b"220 hi\r\n").await.expect("sent");
            let (mut line, mut letter, mut data) = (String::new(), String::new(), false);
            while stream.read_line(&mut line).await.is_ok_and(|read| read > 0) {
                let answer: &[u8] = if data && line != ".\r\n" {
                    letter.push_str(&line);
                    b""
                } else if data {
                    data = false;
                    kept.lock()
                        .expect("letters")
                        .push(std::mem::take(&mut letter));
                    b"250 ok\r\n"
                } else {
                    letter.push_str(&line);
                    data = line.starts_with("DATA");
                    if data { b"354 go\r\n" } else { b"250 ok\r\n" }
                };
                stream.write_all(answer).await.expect("sent");
                line.clear();
            }
        }
    });
    (port, letters)
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn mail_goes_to_a_persons_confirmed_address(db: PgPool) {
    let world = World::new(&db).await;
    let body = json!({ "name": "me", "channel": "email", "events": ["disk.low"] });
    let without = world.panel.post(OWN, &world.owner, body.clone()).await;
    without.fields(&["address", "channel"]);
    let (port, letters) = mailbox().await;
    sqlx::query(
        "INSERT INTO email_settings (id, host, port, security, from_address, from_name) \
         VALUES ($1, '127.0.0.1', $2, 'off', 'panel@example.test', 'Panel')",
    )
    .bind(Uuid::now_v7())
    .bind(i32::from(port))
    .execute(&world.panel.db)
    .await
    .expect("settings");
    let unconfirmed = world.panel.post(OWN, &world.owner, body.clone()).await;
    unconfirmed.fields(&["address"]);
    let confirm = "UPDATE users SET email_confirmed_at = now() WHERE id = $1";
    world.run(confirm, world.owner.id).await;
    let made = world.panel.post(OWN, &world.owner, body).await;
    assert_eq!(made.ok(201)["address_hint"], "owner@example.test");
    assert_eq!(made.body.get("secret"), None);

    db::server_disk_low(&world.panel.db, world.server)
        .await
        .expect("stored");
    world.send_due().await;
    let letters = letters.lock().expect("letters");
    assert_eq!(letters.len(), 1);
    assert!(
        letters[0].contains("RCPT TO:<owner@example.test>"),
        "{}",
        letters[0]
    );
}

/// Everything that is logged on this thread.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn addresses_and_secrets_stay_out_of_logs_answers_and_the_audit_log(db: PgPool) {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    // Or a test without a subscriber could be first at a place that logs, and have it remembered
    // that nobody listens there.
    let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let _logging = tracing::subscriber::set_default(subscriber);
    let world = World::new(&db).await;
    let body = json!({
        "name": "hooks",
        "channel": "webhook",
        "address": "https://unreachable.invalid/in/T0PSECRETPATH",
        "events": ["disk.low"],
    });
    let made = world.panel.post(PANELS, &world.admin, body).await;
    let secret = made.ok(201)["secret"]
        .as_str()
        .expect("shown once")
        .to_owned();
    assert!(secret.starts_with("whsec_"));
    assert_eq!(
        made.body["address_hint"],
        "unreachable.invalid \u{2026}PATH"
    );
    let id = made.id("/id");
    let one = format!("{PANELS}/{id}");
    let mut answers = vec![
        world.panel.get(PANELS, &world.admin).await.body,
        world
            .panel
            .post(&format!("{one}/test"), &world.admin, Value::Null)
            .await
            .body,
    ];
    let patch = json!({ "address": "https://unreachable.invalid/in/0THERSECRET" });
    let changed = world
        .panel
        .send(Method::PATCH, &one, &world.admin, patch)
        .await;
    answers.push(changed.ok(200).clone());
    db::server_disk_low(&world.panel.db, world.server)
        .await
        .expect("stored");
    world.send_due().await;
    let gone = world
        .panel
        .send(Method::DELETE, &one, &world.admin, Value::Null)
        .await;
    gone.ok(204);
    answers.extend(world.panel.audit().await);
    let logged = String::from_utf8(log.0.lock().expect("log").clone()).expect("text");
    assert!(logged.contains("could not send a notification"), "{logged}");
    for hidden in ["T0PSECRETPATH", "0THERSECRET", secret.as_str()] {
        assert!(!logged.contains(hidden), "logged: {logged}");
        for answer in &answers {
            assert!(!answer.to_string().contains(hidden), "{answer}");
        }
    }
    let actions = world.panel.actions().await;
    let expected = [
        "notification.create",
        "notification.update",
        "notification.delete",
    ];
    assert_eq!(actions, expected);
    for entry in world.panel.audit().await {
        assert_eq!(entry["target_kind"], "notification_target");
        assert_eq!(entry["details"], json!({ "channel": "webhook" }));
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn targets_are_stored_sealed_within_limits_and_only_their_owners(db: PgPool) {
    let world = World::new(&db).await;
    let body = |address: &str| json!({ "name": "d", "channel": "discord", "address": address, "events": ["disk.low"] });
    let hook = "https://discord.com/api/webhooks/1/token";
    let made = world.panel.post(OWN, &world.owner, body(hook)).await;
    let id = made.id("/id");
    assert_eq!(made.ok(201).get("secret"), None);
    let row = db::target(&world.panel.db, id)
        .await
        .expect("read")
        .expect("there");
    let key = world.panel.state.secret_key().expect("key");
    let sealed = row.address.expect("stored");
    assert_eq!(key.open(id, &sealed).expect("opened"), hook.as_bytes());

    let bad = json!({
        "name": "", "channel": "discord", "address": "https://example.com/x",
        "events": ["node.offline"],
    });
    let reply = world.panel.post(OWN, &world.owner, bad).await;
    reply.fields(&["address", "events", "name"]);
    let patch = json!({ "channel": "webhook" });
    let own = format!("{OWN}/{id}");
    let reply = world
        .panel
        .send(Method::PATCH, &own, &world.owner, patch)
        .await;
    reply.fields(&["channel"]);
    for url in [own.clone(), format!("{PANELS}/{id}")] {
        let caller = &world.admin;
        let reply = world
            .panel
            .send(Method::DELETE, &url, caller, Value::Null)
            .await;
        reply.problem(404, "not_found");
    }
    let key = world.panel.api_key(&world.admin, &[], true).await;
    let reply = world
        .panel
        .with_key(Method::GET, OWN, &key, Value::Null)
        .await;
    assert_eq!(reply.status.as_u16(), 403);

    for _ in 1..10 {
        world
            .panel
            .post(OWN, &world.owner, body(hook))
            .await
            .ok(201);
    }
    let reply = world.panel.post(OWN, &world.owner, body(hook)).await;
    reply.problem(409, "conflict");
    for _ in 0..20 {
        world
            .panel
            .post(PANELS, &world.admin, body(hook))
            .await
            .ok(201);
    }
    let reply = world.panel.post(PANELS, &world.admin, body(hook)).await;
    reply.problem(409, "conflict");

    // Ten tests in a quarter of an hour, none of which leaves this machine.
    world
        .panel
        .state
        .notifications
        .local
        .store(false, Ordering::Relaxed);
    let url = format!("{own}/test");
    let taken = &world.panel.state.notifications.tests;
    for _ in 0..10 {
        taken
            .take(world.owner.id, std::time::Instant::now())
            .expect("counted");
    }
    let reply = world.panel.post(&url, &world.owner, Value::Null).await;
    reply.problem(429, "rate_limited");

    // A lost key: the panel may start again, and what was sealed is gone.
    let mut connection = world.panel.db.acquire().await.expect("connection");
    let cleared = db::forget_secrets(&mut connection).await.expect("cleared");
    assert_eq!(cleared, 30);
    assert!(
        kurogane_db::two_factor::any_secret(&world.panel.db)
            .await
            .expect("read")
            .is_empty()
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn maintenance_is_told_once_to_those_with_a_server_there(db: PgPool) {
    let world = World::new(&db).await;
    let other = world.panel.user("other", false).await;
    let elsewhere = world.panel.node("beta", 25600).await;
    let events = ["maintenance"];
    let owners = world.hook(Some(&world.owner), "/owner", &events).await;
    let others = world.hook(Some(&other), "/other", &events).await;
    world.hook(None, "/panel", &events).await;
    world.hook(None, "/unasked", &["node.offline"]).await;
    sqlx::query(
        "INSERT INTO extensions (id, version, manifest, package, hash, grants) \
         VALUES ('news', '1', '{}', '', repeat('0', 64), '{banners}')",
    )
    .execute(&world.panel.db)
    .await
    .expect("extension");
    // Each began before the panel looked, as when it was off at that moment.
    let banner = async |node: Option<Uuid>, title: &str, from: &str, notify: bool| {
        sqlx::query(
            "INSERT INTO extension_banners \
                 (id, extension_id, node_id, kind, title, body, starts_at, ends_at, notify) \
             VALUES ($1, 'news', $2, 'maintenance', $3, '**Back** [soon](/account)', \
                 now() + $4::text::interval, now() + $4::text::interval + interval '1 hour', $5)",
        )
        .bind(Uuid::now_v7())
        .bind(node)
        .bind(title)
        .bind(from)
        .bind(notify)
        .execute(&world.panel.db)
        .await
        .expect("banner");
    };
    banner(Some(world.node), "alpha", "-10 minutes", true).await;
    banner(Some(elsewhere), "beta", "-10 minutes", true).await;
    banner(None, "over", "-2 hours", true).await;
    banner(None, "planned", "1 hour", true).await;
    banner(None, "quiet", "-10 minutes", false).await;

    world.watch().await;
    world.watch().await;
    assert_eq!(world.receiver.events("/owner"), ["maintenance"]);
    assert_eq!(world.receiver.count("/other"), 0);
    assert_eq!(world.receiver.events("/panel"), ["maintenance"; 2]);
    assert_eq!(world.receiver.count("/unasked"), 0);
    let sent = {
        let got = world.receiver.got.lock().expect("got");
        got.iter()
            .find(|g| g.path == "/owner")
            .expect("sent")
            .json()
    };
    assert_eq!(sent["title"], "alpha");
    assert_eq!(sent["text"], "Back soon");

    // Changed, it is not sent again. One for everyone reaches everyone's targets.
    world
        .run(
            "UPDATE extension_banners SET title = 'changed' WHERE node_id = $1",
            world.node,
        )
        .await;
    banner(None, "everyone", "-1 minute", true).await;
    world.watch().await;
    for target in [owners, others] {
        let waiting = "SELECT count(*) FROM notification_deliveries WHERE target_id = $1";
        let expected = if target == owners { 2 } else { 1 };
        assert_eq!(world.number(waiting, target).await, expected);
    }
}
