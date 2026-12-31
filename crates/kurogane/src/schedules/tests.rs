//! Event triggers and webhook steps on a real database, with a node and a receiver that the
//! tests play. Time is chosen by the test or moved in what is stored, never waited for.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, atomic::Ordering},
};

use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use kurogane_core::schedules::Trigger;
use kurogane_db::{PgPool, history::Minute};
use kurogane_proto::v1::{ServerState, node_message};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::postgres::PgPoolOptions;
use tempfile::TempDir;
use time::{Duration, OffsetDateTime};
use tokio::net::TcpListener;
use uuid::Uuid;

use super::{
    events::{Happened, backup_ended, happen},
    tick,
};
use crate::{
    AppState, Config,
    api::servers::testing::{Caller, FakeNode, ORIGIN, Panel, status, until},
    backups,
};

const TOKEN: &str = "s3cretTOKEN";

struct Got {
    headers: HeaderMap,
    body: String,
}

/// Answers `204`, or what it was told to, in turn.
#[derive(Clone)]
struct Receiver {
    port: u16,
    got: Arc<Mutex<Vec<Got>>>,
    answers: Arc<Mutex<VecDeque<(u16, String)>>>,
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
        let app = Router::new().fallback(async move |_: Uri, headers: HeaderMap, body: Bytes| {
            seen.got.lock().expect("got").push(Got {
                headers,
                body: String::from_utf8(body.to_vec()).expect("text"),
            });
            let answer = seen.answers.lock().expect("answers").pop_front();
            let (status, location) = answer.unwrap_or((204, String::new()));
            let mut headers = HeaderMap::new();
            if status == 302 {
                headers.insert("location", location.parse().expect("header"));
            }
            (StatusCode::from_u16(status).expect("status"), headers)
        });
        tokio::spawn(async move { axum::serve(listener, app).await });
        receiver
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn count(&self) -> usize {
        self.got.lock().expect("got").len()
    }
}

struct World {
    panel: Panel,
    data: TempDir,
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

fn command() -> Value {
    json!([{ "kind": "command", "value": "say hi", "delay_seconds": 0 }])
}

fn start_task() -> Value {
    json!([{ "kind": "power", "value": "start", "delay_seconds": 0 }])
}

fn webhook() -> Value {
    let address = format!("https://hooks.example.test/in/{TOKEN}");
    json!({ "kind": "webhook", "value": address, "delay_seconds": 0 })
}

/// A schedule on `trigger` with the widest limits.
fn on(trigger: &str, tasks: Value) -> Value {
    json!({
        "name": trigger, "trigger": trigger, "cooldown_seconds": 60, "runs_per_hour": 20,
        "enabled": true, "tasks": tasks,
    })
}

fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc().truncate_to_microsecond()
}

impl World {
    async fn new(db: &PgPool) -> Self {
        let data = tempfile::tempdir().expect("directory");
        let panel = panel_on(db, &data).await;
        let owner = panel.user("owner", false).await;
        let node = panel.node("alpha", 25600).await;
        let server = panel.server(&owner, node, "offline", "offline").await;
        Self {
            panel,
            data,
            owner,
            node,
            server,
            receiver: Receiver::start().await,
        }
    }

    fn state(&self) -> &AppState {
        &self.panel.state
    }

    async fn connect(&self) -> FakeNode {
        let mut node = FakeNode::connect(&self.panel, self.node, Vec::new()).await;
        node.expect(&["apply"]).await;
        node
    }

    fn path(&self, rest: &str) -> String {
        format!("/api/v1/servers/{}/schedules{rest}", self.server)
    }

    async fn make(&self, body: Value) -> Value {
        let reply = self.panel.post(&self.path(""), &self.owner, body).await;
        reply.ok(201).clone()
    }

    async fn list(&self) -> Value {
        let reply = self.panel.get(&self.path(""), &self.owner).await;
        reply.ok(200).clone()
    }

    async fn runs(&self, schedule: &Value) -> Vec<Value> {
        let id = schedule["id"].as_str().expect("id");
        let path = self.path(&format!("/{id}/runs"));
        let reply = self.panel.get(&path, &self.owner).await;
        reply.ok(200).as_array().expect("runs").clone()
    }

    async fn patch(&self, schedule: &Value, body: Value) -> Value {
        let id = schedule["id"].as_str().expect("id");
        let path = self.path(&format!("/{id}"));
        let reply = self
            .panel
            .send(Method::PATCH, &path, &self.owner, body)
            .await;
        reply.ok(200).clone()
    }

    async fn sql(&self, sql: &'static str, id: Uuid) {
        sqlx::query(sql)
            .bind(id)
            .execute(&self.panel.db)
            .await
            .expect("query");
    }

    /// Leads a webhook step to the receiver, which the API would not take as it is not https.
    async fn point(&self, task: &Value, url: &str) {
        let id: Uuid = task["id"].as_str().expect("id").parse().expect("uuid");
        let key = self.state().secret_key().expect("key");
        sqlx::query("UPDATE schedule_tasks SET address = $2 WHERE id = $1")
            .bind(id)
            .bind(key.seal(id, url.as_bytes()).expect("sealed"))
            .execute(&self.panel.db)
            .await
            .expect("pointed");
    }

    /// A crash that the panel hears of at `at`.
    async fn crashes(&self, happened: OffsetDateTime, at: OffsetDateTime) {
        let crash = Happened {
            server_id: self.server,
            trigger: Trigger::ServerCrashed,
            at: happened,
            detail: None,
            exit_code: Some(137),
            out_of_memory: false,
        };
        happen(self.state(), &crash, at).await.expect("heard");
    }

    async fn tick(&self, at: OffsetDateTime) {
        for task in tick(self.state(), at).await {
            task.await.expect("advanced");
        }
    }

    /// Ends what is running, as if it were done.
    async fn done(&self) {
        sqlx::query(
            "UPDATE schedule_runs SET status = 'succeeded', finished_at = now() \
             WHERE status = 'running'",
        )
        .execute(&self.panel.db)
        .await
        .expect("done");
    }

    /// What a node reports, as happening now.
    async fn report(&self, node: &FakeNode, state: ServerState, name: &str) {
        let mut report = status(self.server, state);
        report.changed_at_ms = OffsetDateTime::now_utc().unix_timestamp() * 1000;
        report.exit_code = (state == ServerState::Crashed).then_some(137);
        node.send(node_message::Message::Status(report)).await;
        self.panel.observed_becomes(self.server, name).await;
    }

    async fn run_count(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM schedule_runs")
            .fetch_one(&self.panel.db)
            .await
            .expect("count")
    }

    async fn runs_become(&self, count: i64) {
        until(async || self.run_count().await == count).await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_crash_sends_a_webhook_waits_and_starts_the_server(db: PgPool) {
    let world = World::new(&db).await;
    let start = json!({ "kind": "power", "value": "start", "delay_seconds": 30 });
    let made = world
        .make(on("server.crashed", json!([webhook(), start])))
        .await;
    let secret = made["tasks"][0]["secret"].as_str().expect("secret");
    assert_eq!(made["next_at"], Value::Null);
    assert_eq!(made["cron"], Value::Null);
    world
        .point(&made["tasks"][0], &world.receiver.url("/hook"))
        .await;

    let mut node = world.connect().await;
    world.report(&node, ServerState::Running, "running").await;
    world.report(&node, ServerState::Crashed, "crashed").await;
    world.runs_become(1).await;

    let at = now();
    world.tick(at).await;
    assert_eq!(world.receiver.count(), 1);
    {
        let got = world.receiver.got.lock().expect("got");
        let body: Value = serde_json::from_str(&got[0].body).expect("JSON");
        assert_eq!(body["event"], "server.crashed");
        assert_eq!(body["subject"]["kind"], "server");
        assert_eq!(body["subject"]["name"], "world");
        assert_eq!(body["title"], "world: server.crashed");
        assert_eq!(
            body["text"],
            "The server world crashed. Its exit code was 137."
        );
        let header = |name: &str| got[0].headers[name].to_str().expect("text").to_owned();
        let key = BASE64_STANDARD
            .decode(secret.strip_prefix("whsec_").expect("whsec"))
            .expect("base64");
        let mut mac = Hmac::<Sha256>::new_from_slice(&key).expect("key");
        let signed = format!(
            "{}.{}.{}",
            header("webhook-id"),
            header("webhook-timestamp"),
            got[0].body
        );
        mac.update(signed.as_bytes());
        let expected = BASE64_STANDARD.encode(mac.finalize().into_bytes());
        assert_eq!(header("webhook-signature"), format!("v1,{expected}"));
    }
    world.tick(at + Duration::seconds(29)).await;
    assert_eq!(world.runs(&made).await[0]["status"], "running");
    world.tick(at + Duration::seconds(30)).await;
    node.expect(&["start"]).await;
    assert_eq!(world.runs(&made).await[0]["status"], "succeeded");

    // The same state said again, as after a reconnect, is no event.
    let cooled = "UPDATE schedules SET began = '{}' WHERE server_id = $1";
    world.sql(cooled, world.server).await;
    let crashed = "UPDATE servers SET observed_state = 'crashed' WHERE id = $1";
    world.sql(crashed, world.server).await;
    world.report(&node, ServerState::Crashed, "crashed").await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(world.run_count().await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn running_and_offline_fire_their_own_schedules(db: PgPool) {
    let world = World::new(&db).await;
    let running = world.make(on("server.running", command())).await;
    let offline = world.make(on("server.offline", command())).await;
    let node = world.connect().await;
    world.report(&node, ServerState::Running, "running").await;
    world.runs_become(1).await;
    assert_eq!(world.runs(&running).await.len(), 1);
    world.report(&node, ServerState::Offline, "offline").await;
    world.runs_become(2).await;
    assert_eq!(world.runs(&offline).await.len(), 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn limits_hold_across_a_restart_and_with_two_events_at_once(db: PgPool) {
    let mut world = World::new(&db).await;
    let mut body = on("server.crashed", command());
    body["cooldown_seconds"] = json!(600);
    body["runs_per_hour"] = json!(2);
    let made = world.make(body).await;
    let base = now();
    let next = base + Duration::seconds(1);

    tokio::join!(world.crashes(base, base), world.crashes(next, next));
    assert_eq!(world.run_count().await, 1);
    world.done().await;

    world.panel = panel_on(&db, &world.data).await;
    let early = base + Duration::seconds(599);
    world.crashes(early, early).await;
    assert_eq!(world.run_count().await, 1, "still cooling down");

    for minutes in [11, 22, 33] {
        let at = base + Duration::minutes(minutes);
        world.crashes(at, at).await;
        world.done().await;
    }
    let runs = world.runs(&made).await;
    // At 11 it ran, at 22 it was listed as missed, and at 33 it said nothing more.
    assert_eq!(runs.len(), 3, "{runs:?}");
    assert_eq!(runs[0]["status"], "missed");
    assert_eq!(
        runs[0]["error"],
        "It may run at most 2 times in 60 minutes."
    );

    let later = base + Duration::minutes(72);
    world.crashes(later, later).await;
    assert_eq!(world.runs(&made).await[0]["status"], "running");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_that_crashes_on_start_is_held(db: PgPool) {
    let world = World::new(&db).await;
    let made = world.make(on("server.crashed", start_task())).await;
    let mut node = world.connect().await;
    let crashed = "UPDATE servers SET observed_state = 'crashed', state_changed_at = now() \
                   WHERE id = $1";
    world.sql(crashed, world.server).await;
    let base = now();
    for n in 0..5 {
        let at = base + Duration::seconds(61 * n);
        world.crashes(at, at).await;
        world.tick(at).await;
    }
    node.expect(&["start", "start", "start"]).await;
    node.quiet().await;
    assert_eq!(world.run_count().await, 3);
    assert_eq!(world.list().await[0]["held"], true);

    // Ten minutes of running end it.
    let running = "UPDATE servers SET observed_state = 'running', \
                          state_changed_at = now() - interval '11 minutes' WHERE id = $1";
    world.sql(running, world.server).await;
    world.tick(now()).await;
    assert_eq!(world.list().await[0]["held"], false);

    // So does running it by hand.
    let held_again = "UPDATE schedules SET crashes_in_a_row = 3 WHERE server_id = $1";
    world.sql(crashed, world.server).await;
    world.sql(held_again, world.server).await;
    world.done().await;
    let id = made["id"].as_str().expect("id");
    let path = world.path(&format!("/{id}/run"));
    let reply = world.panel.post(&path, &world.owner, json!({})).await;
    reply.ok(202);
    assert_eq!(world.list().await[0]["held"], false);
    world.done().await;

    // And so does saving it, also unchanged.
    let held = "UPDATE schedules SET crashes_in_a_row = 3 WHERE server_id = $1";
    world.sql(crashed, world.server).await;
    world.sql(held, world.server).await;
    assert_eq!(world.list().await[0]["held"], true);
    let saved = world.patch(&made, json!({ "enabled": true })).await;
    assert_eq!(saved["held"], false);
    assert_eq!(world.list().await[0]["held"], false);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_start_for_a_server_that_is_on_is_skipped(db: PgPool) {
    let world = World::new(&db).await;
    let made = world.make(on("server.crashed", start_task())).await;
    let mut node = world.connect().await;
    let running = "UPDATE servers SET observed_state = 'running', desired_state = 'running' \
                   WHERE id = $1";
    world.sql(running, world.server).await;
    let at = now();
    world.crashes(at, at).await;
    world.tick(at).await;
    node.quiet().await;
    assert_eq!(world.runs(&made).await[0]["status"], "succeeded");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn conditions_and_age_decide_whether_anything_happens(db: PgPool) {
    let world = World::new(&db).await;
    let at = now();
    let clock = |later: i64| {
        let time = at + Duration::hours(later);
        format!("{:02}:{:02}", time.hour(), time.minute())
    };
    let hours = |from: i64, to: i64| json!({ "kind": "hours", "from": clock(from), "to": clock(to), "time_zone": "UTC" });
    let cases = [
        (json!([{ "kind": "exit_code", "is": "nonzero" }]), 1),
        (json!([{ "kind": "exit_code", "is": "zero" }]), 0),
        (json!([{ "kind": "out_of_memory", "is": false }]), 1),
        (json!([{ "kind": "out_of_memory", "is": true }]), 0),
        (json!([hours(-1, 1)]), 1),
        (json!([hours(1, -1)]), 0),
        // All have to hold.
        (
            json!([hours(-1, 1), { "kind": "out_of_memory", "is": true }]),
            0,
        ),
    ];
    let mut made = Vec::new();
    for (conditions, expected) in cases {
        let mut body = on("server.crashed", command());
        body["conditions"] = conditions;
        made.push((world.make(body).await, expected));
    }
    world.crashes(at - Duration::minutes(11), at).await;
    assert_eq!(world.run_count().await, 0);
    world.crashes(at, at).await;
    for (schedule, expected) in made {
        assert_eq!(world.runs(&schedule).await.len(), expected, "{schedule}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn backups_and_alerts_fire_their_schedules(db: PgPool) {
    let world = World::new(&db).await;
    let succeeded = world.make(on("backup.succeeded", command())).await;
    let failed = world.make(on("backup.failed", command())).await;
    let high = world.make(on("resource.high", command())).await;
    let backup = async || {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO backups (id, server_id, node_id, name, scheduled) \
             VALUES ($1, $2, $3, 'nightly', false)",
        )
        .bind(id)
        .bind(world.server)
        .bind(world.node)
        .execute(&world.panel.db)
        .await
        .expect("backup");
        id
    };

    // A cancelled one is no event.
    let cancelled = backup().await;
    let note = kurogane_db::audit::Note::server(
        &kurogane_db::audit::Actor::system(),
        "backup.cancel",
        Some(kurogane_core::account::ActivityArea::Data),
        world.server,
        "world",
    );
    let done = backups::cancel(world.state(), world.server, cancelled, &note).await;
    assert!(done.expect("cancelled"));
    let lost = backup().await;
    backups::cut_short(world.state(), world.server, lost, "The node lost it.").await;
    world.runs_become(1).await;
    assert_eq!(world.runs(&failed).await.len(), 1);
    backup_ended(world.state(), world.server, lost, true);
    world.runs_become(2).await;
    assert_eq!(world.runs(&succeeded).await.len(), 1);

    let path = format!("/api/v1/servers/{}/alerts", world.server);
    let body = json!({ "metric": "cpu", "percent": 50, "minutes": 1, "enabled": true });
    world.panel.post(&path, &world.owner, body).await.ok(201);
    let seconds = now().unix_timestamp();
    let at = OffsetDateTime::from_unix_timestamp(seconds - seconds % 60 - 60).expect("a time");
    let minute = Minute {
        server_id: world.server,
        at,
        readings: 6,
        cpu: 90.0,
        cpu_max: 90.0,
        memory: 1,
        memory_max: 1,
        network: 0.0,
        disk: 1,
    };
    crate::history::store(world.state(), &mut vec![minute])
        .await
        .expect("stored");
    world.runs_become(3).await;
    assert_eq!(world.runs(&high).await.len(), 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_webhook_reaches_no_private_address_and_follows_no_redirect(db: PgPool) {
    let world = World::new(&db).await;
    let made = world.make(on("server.crashed", json!([webhook()]))).await;
    let port = world.receiver.port;
    let base = now();
    let attempt = async |n: i64, url: String| {
        world.point(&made["tasks"][0], &url).await;
        let at = base + Duration::seconds(61 * n);
        world.crashes(at, at).await;
        world.tick(at).await;
        let run = world.runs(&made).await.swap_remove(0);
        assert_eq!(run["status"], "failed", "{run}");
        let error = run["error"].as_str().expect("why").to_owned();
        assert!(
            !error.contains(TOKEN) && !error.contains("127.0.0.1"),
            "{error}"
        );
        error
    };
    let answer = (302, world.receiver.url("/elsewhere"));
    world
        .receiver
        .answers
        .lock()
        .expect("answers")
        .push_back(answer);
    let error = attempt(0, world.receiver.url(&format!("/{TOKEN}"))).await;
    assert_eq!(
        error,
        "Task 1 (webhook): It answered with a redirect, which is not followed."
    );
    assert_eq!(world.receiver.count(), 1, "only the first address");

    // As outside the tests.
    let local = &world.state().notifications.local;
    local.store(false, Ordering::Relaxed);
    let urls = [
        format!("http://127.0.0.1:{port}/{TOKEN}"),
        format!("http://[::1]:{port}/{TOKEN}"),
        // A name that leads there.
        format!("http://localhost:{port}/{TOKEN}"),
        format!("https://10.0.0.1/{TOKEN}"),
    ];
    for (n, url) in (1..).zip(urls) {
        assert_eq!(
            attempt(n, url).await,
            "Task 1 (webhook): It leads to a private or special address."
        );
    }
    assert_eq!(world.receiver.count(), 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_webhooks_address_is_never_said_and_is_kept_by_its_id(db: PgPool) {
    let world = World::new(&db).await;
    let made = world.make(on("server.crashed", json!([webhook()]))).await;
    let task = &made["tasks"][0];
    assert_eq!(task["value"], "");
    assert_eq!(task["address_hint"], "hooks.example.test \u{2026}OKEN");
    let secret = task["secret"].as_str().expect("secret");

    let kept = json!({ "id": task["id"], "kind": "webhook", "value": "", "delay_seconds": 5 });
    let changed = world.patch(&made, json!({ "tasks": [kept] })).await;
    assert_eq!(changed["tasks"][0]["address_hint"], task["address_hint"]);
    assert_eq!(changed["tasks"][0].get("secret"), None);
    let stored: Vec<u8> = sqlx::query_scalar("SELECT address FROM schedule_tasks")
        .fetch_one(&world.panel.db)
        .await
        .expect("stored");
    let id: Uuid = task["id"].as_str().expect("id").parse().expect("uuid");
    let key = world.state().secret_key().expect("key");
    let address = key.open(id, &stored).expect("opens");
    assert!(String::from_utf8(address).expect("text").ends_with(TOKEN));

    let mut again = webhook();
    again["id"] = task["id"].clone();
    let new = world.patch(&made, json!({ "tasks": [again] })).await;
    let new_secret = new["tasks"][0]["secret"].as_str().expect("a new secret");
    assert_ne!(new_secret, secret);

    let dumped: String = sqlx::query_scalar(
        "SELECT coalesce((SELECT jsonb_agg(a)::text FROM audit_log a), '') \
             || coalesce((SELECT jsonb_agg(t.value)::text FROM schedule_tasks t), '') \
             || coalesce((SELECT jsonb_agg(r.tasks)::text FROM schedule_runs r), '')",
    )
    .fetch_one(&world.panel.db)
    .await
    .expect("dumped");
    let said = format!("{dumped}{}", world.list().await);
    for hidden in [TOKEN, secret, new_secret] {
        assert!(!said.contains(hidden), "{said}");
    }

    // Nor by a refusal.
    let bad = json!({ "kind": "webhook", "value": format!("http://{TOKEN}"), "delay_seconds": 0 });
    let body = on("server.crashed", json!([bad]));
    let reply = world.panel.post(&world.path(""), &world.owner, body).await;
    reply.fields(&["tasks.0.value"]);
    assert!(!reply.body.to_string().contains(TOKEN));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_does_not_go_with_the_trigger_is_refused(db: PgPool) {
    let world = World::new(&db).await;
    let refused = async |body: Value, fields: &[&str]| {
        let reply = world.panel.post(&world.path(""), &world.owner, body).await;
        reply.fields(fields);
    };
    let mut body = on("server.crashed", command());
    body["cron"] = json!("* * * * *");
    body["time_zone"] = json!("UTC");
    body["cooldown_seconds"] = json!(59);
    body["runs_per_hour"] = json!(21);
    let fields = ["cooldown_seconds", "cron", "runs_per_hour", "time_zone"];
    refused(body, &fields).await;

    let mut body = on("server.running", command());
    body["conditions"] = json!([
        { "kind": "exit_code", "is": "zero" },
        { "kind": "hours", "from": "25:00", "to": "06:00", "time_zone": "Mars" },
    ]);
    let fields = [
        "conditions.0.kind",
        "conditions.1.from",
        "conditions.1.time_zone",
    ];
    refused(body, &fields).await;

    let body = json!({
        "name": "timed", "cron": "* * * * *", "time_zone": "UTC", "cooldown_seconds": 60,
        "runs_per_hour": 1, "enabled": true, "tasks": command(),
        "conditions": [{ "kind": "out_of_memory", "is": true }],
    });
    let fields = ["conditions", "cooldown_seconds", "runs_per_hour"];
    refused(body, &fields).await;

    let hooks = json!([webhook(), webhook(), webhook(), webhook()]);
    refused(on("server.crashed", hooks), &["tasks"]).await;
    let none = json!([{ "kind": "webhook", "value": "", "delay_seconds": 0 }]);
    refused(on("server.crashed", none), &["tasks.0.value"]).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_event_schedule_needs_every_permission_it_uses(db: PgPool) {
    let world = World::new(&db).await;
    let writer = world.panel.user("writer", false).await;
    sqlx::query("INSERT INTO server_members (server_id, user_id, permissions) VALUES ($1, $2, $3)")
        .bind(world.server)
        .bind(writer.id)
        .bind(["schedules.read", "schedules.write"])
        .execute(&world.panel.db)
        .await
        .expect("member");
    let path = world.path("");
    let body = on("server.crashed", start_task());
    let reply = world.panel.post(&path, &writer, body).await;
    reply.problem(403, "forbidden");
    let body = on("server.crashed", json!([webhook()]));
    world.panel.post(&path, &writer, body).await.ok(201);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_webhook_whose_key_is_lost_says_so(db: PgPool) {
    let world = World::new(&db).await;
    let made = world.make(on("server.crashed", json!([webhook()]))).await;
    let mut connection = world.panel.db.acquire().await.expect("connection");
    let cleared = kurogane_db::schedules::forget_secrets(&mut connection).await;
    assert_eq!(cleared.expect("cleared"), 1);
    let at = now();
    world.crashes(at, at).await;
    world.tick(at).await;
    assert_eq!(
        world.runs(&made).await[0]["error"],
        "Task 1 (webhook): The address has to be entered again."
    );
}
