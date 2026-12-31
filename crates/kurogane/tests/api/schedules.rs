//! Schedules, from `docs/api/schedules.md`. The runner is not started: each test says what the
//! time is and calls it, so nothing here depends on the machine's clock.

use axum::http::Method;
use kurogane::schedules::tick;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::command::Action;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::{fleet::*, people::*, support::*};

fn at(text: &str) -> OffsetDateTime {
    OffsetDateTime::parse(text, &Rfc3339).expect(text)
}

/// A time well after the test's schedules were made.
fn noon() -> OffsetDateTime {
    at("2027-06-01T12:00:00Z")
}

fn after(seconds: i64) -> OffsetDateTime {
    noon() + Duration::seconds(seconds)
}

fn command(text: &str, delay: i32) -> Value {
    json!({ "kind": "command", "value": text, "delay_seconds": delay })
}

fn power(action: &str) -> Value {
    json!({ "kind": "power", "value": action, "delay_seconds": 0 })
}

fn backup(name: &str) -> Value {
    json!({ "kind": "backup", "value": name, "delay_seconds": 0 })
}

fn body(cron: &str, zone: &str, tasks: &[Value]) -> Value {
    json!({ "name": "nightly", "cron": cron, "time_zone": zone, "enabled": true, "tasks": tasks })
}

fn path(server: Uuid, rest: &str) -> String {
    format!("/servers/{server}/schedules{rest}")
}

async fn make(fleet: &Fleet, server: Uuid, body: &Value) -> Uuid {
    let reply = fleet.post(&fleet.admin, &path(server, ""), body).await;
    uuid(&assert_status(&reply, 201).json()["id"])
}

/// A schedule whose time is `next`, whatever its line would make of today.
async fn make_due(fleet: &Fleet, server: Uuid, body: &Value, next: OffsetDateTime) -> Uuid {
    let id = make(fleet, server, body).await;
    sqlx::query("UPDATE schedules SET next_at = $2 WHERE id = $1")
        .bind(id)
        .bind(next)
        .execute(&fleet.pool)
        .await
        .expect("set the time");
    id
}

/// Every minute from noon, with these tasks.
async fn every_minute(fleet: &Fleet, server: Uuid, tasks: &[Value]) -> Uuid {
    make_due(fleet, server, &body("* * * * *", "UTC", tasks), noon()).await
}

async fn finished(handles: Vec<JoinHandle<()>>) {
    for handle in handles {
        tokio::time::timeout(SOON, handle)
            .await
            .expect("the task is done in time")
            .expect("the task does not panic");
    }
}

async fn run_at(fleet: &Fleet, now: OffsetDateTime) {
    finished(tick(&fleet.state, now).await).await;
}

/// Newest first.
async fn runs(fleet: &Fleet, server: Uuid, id: Uuid) -> Vec<Value> {
    let reply = fleet.read(&path(server, &format!("/{id}/runs"))).await;
    reply.as_array().expect("runs").clone()
}

async fn statuses(fleet: &Fleet, server: Uuid, id: Uuid) -> Vec<String> {
    runs(fleet, server, id)
        .await
        .iter()
        .map(|run| run["status"].as_str().expect("status").to_owned())
        .collect()
}

async fn next_at(fleet: &Fleet, server: Uuid) -> OffsetDateTime {
    timestamp(&fleet.read(&path(server, "")).await[0]["next_at"])
}

/// The console commands a node has been sent for a server.
fn typed(node: &FakeNode, server: Uuid) -> Vec<String> {
    node.commands()
        .into_iter()
        .filter(|command| command.server_id == server.to_string())
        .filter_map(|command| match command.action {
            Some(Action::Input(text)) => Some(text),
            _ => None,
        })
        .collect()
}

/// The tasks of a schedule as they were sent, once each is seen to have an ID.
fn without_ids(schedule: &Value) -> Value {
    let mut tasks = schedule["tasks"].clone();
    for task in tasks.as_array_mut().expect("tasks") {
        let id = task.as_object_mut().expect("a task").remove("id");
        uuid(&id.expect("an ID"));
    }
    tasks
}

/// A panel with a node and a running server on it.
async fn world(pool: &PgPool) -> (Fleet, FakeNode, Uuid) {
    let fleet = Fleet::start(pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    (fleet, node, server)
}

async fn restarted(fleet: &mut Fleet, node: &FakeNode, server: Uuid) -> FakeNode {
    fleet.restart().await;
    let hub = fleet.state.hub.clone();
    let node = FakeNode::connect(hub, node.id, vec![(server, State::Running)]).await;
    fleet.server_state(server, "running").await;
    node
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_schedule_is_made_changed_and_deleted(pool: PgPool) {
    let (fleet, _node, server) = world(&pool).await;
    let request = body("0 4 * * *", "Europe/London", &[command("say hi", 0)]);
    let reply = fleet.post(&fleet.admin, &path(server, ""), &request).await;
    let made = assert_status(&reply, 201).json();
    assert_eq!(without_ids(&made), request["tasks"]);
    assert_eq!(made["last_run"], Value::Null);
    let next = timestamp(&made["next_at"]);
    assert!(
        next > OffsetDateTime::now_utc() - Duration::minutes(1),
        "{next}"
    );
    let id = uuid(&made["id"]);
    assert_eq!(fleet.read(&path(server, "")).await, json!([made]));

    let one = path(server, &format!("/{id}"));
    let reply = patch(&fleet, &fleet.admin, &one, &json!({ "enabled": false })).await;
    let paused = assert_status(&reply, 200).json();
    assert_eq!(paused["next_at"], Value::Null);
    let change = json!({ "name": " morning ", "tasks": [power("restart")] });
    let reply = patch(&fleet, &fleet.admin, &one, &change).await;
    let changed = assert_status(&reply, 200).json();
    assert_eq!(changed["name"], "morning");
    assert_eq!(changed["cron"], "0 4 * * *");
    assert_eq!(without_ids(&changed), change["tasks"]);
    let reply = delete(&fleet, &fleet.admin, &one).await;
    assert_status(&reply, 204);
    assert_eq!(fleet.read(&path(server, "")).await, json!([]));

    let updates = audited(&fleet.pool, "schedule.update").await;
    assert_eq!(updates[0]["details"]["enabled"], false);
    assert_eq!(updates[1]["details"]["name"], "morning");
    assert_eq!(updates[1]["details"]["enabled"], Value::Null);
    for action in ["schedule.create", "schedule.delete"] {
        let entries = audited(&fleet.pool, action).await;
        assert_eq!(entries[0]["target_id"], json!(server), "{action}");
        assert_eq!(entries.len(), 1, "{action}");
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn what_is_wrong_with_a_schedule_is_said(pool: PgPool) {
    let (fleet, _node, server) = world(&pool).await;
    let good = body("0 4 * * *", "UTC", &[command("say hi", 0)]);
    for (field, value, wrong) in [
        ("name", json!("  "), "name"),
        ("cron", json!("0 0 30 2 *"), "cron"),
        ("cron", json!("@daily"), "cron"),
        ("time_zone", json!("Mars/Olympus"), "time_zone"),
        ("tasks", json!([]), "tasks"),
        ("tasks", json!([command("a\nb", 0)]), "tasks.0.value"),
        ("tasks", json!([power("explode")]), "tasks.0.value"),
        (
            "tasks",
            json!([command("a", 3601)]),
            "tasks.0.delay_seconds",
        ),
    ] {
        let mut request = good.clone();
        request[field] = value;
        let reply = fleet.post(&fleet.admin, &path(server, ""), &request).await;
        assert_invalid_fields(&reply, &[wrong]);
    }
    for _ in 0..50 {
        make(&fleet, server, &good).await;
    }
    let reply = fleet.post(&fleet.admin, &path(server, ""), &good).await;
    assert_problem(&reply, 409, "conflict");
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_time_fires_once_across_clock_changes_and_a_restart(pool: PgPool) {
    let (mut fleet, mut node, server) = world(&pool).await;
    // London skips 01:30 on 28 March 2027 and goes through it twice on 31 October.
    let request = body("30 1 * * *", "Europe/London", &[command("save", 0)]);
    let gap = at("2027-03-28T01:00:00Z");
    let id = make_due(&fleet, server, &request, gap).await;
    run_at(&fleet, gap).await;
    assert_eq!(typed(&node, server), ["save"]);
    node = restarted(&mut fleet, &node, server).await;
    for minutes in [0, 1, 30, 90] {
        run_at(&fleet, gap + Duration::minutes(minutes)).await;
    }
    assert_eq!(statuses(&fleet, server, id).await, ["succeeded"]);
    assert_eq!(next_at(&fleet, server).await, at("2027-03-29T00:30:00Z"));

    let first = at("2027-10-31T00:30:00Z");
    sqlx::query("UPDATE schedules SET next_at = $1")
        .bind(first)
        .execute(&fleet.pool)
        .await
        .expect("set the time");
    run_at(&fleet, first).await;
    node = restarted(&mut fleet, &node, server).await;
    // The second 01:30.
    run_at(&fleet, at("2027-10-31T01:30:00Z")).await;
    assert_eq!(typed(&node, server), Vec::<String>::new());
    assert_eq!(statuses(&fleet, server, id).await.len(), 2);
    assert_eq!(next_at(&fleet, server).await, at("2027-11-01T01:30:00Z"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn two_runners_at_once_fire_once(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let id = every_minute(&fleet, server, &[command("save", 30)]).await;
    let other = kurogane::AppState::new(fleet.pool.clone(), fleet_config(&fleet.data));
    let (a, b) = tokio::join!(tick(&fleet.state, noon()), tick(&other, noon()));
    assert!(a.is_empty() && b.is_empty(), "the task is not due yet");
    assert_eq!(statuses(&fleet, server, id).await, ["running"]);
    let (a, b) = tokio::join!(tick(&fleet.state, after(30)), tick(&fleet.state, after(30)));
    finished(a).await;
    finished(b).await;
    assert_eq!(typed(&node, server), ["save"]);
    assert_eq!(statuses(&fleet, server, id).await, ["succeeded"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_restart_between_tasks_sends_nothing_twice(pool: PgPool) {
    let (mut fleet, node, server) = world(&pool).await;
    let tasks = [command("one", 0), command("two", 30), command("three", 30)];
    let request = body("0 12 * * *", "UTC", &tasks);
    let id = make_due(&fleet, server, &request, noon()).await;
    run_at(&fleet, noon()).await;
    assert_eq!(typed(&node, server), ["one"]);
    let node = restarted(&mut fleet, &node, server).await;
    run_at(&fleet, after(10)).await;
    assert_eq!(typed(&node, server), Vec::<String>::new());

    // The panel stops while the second is on its way, and the node never answers.
    node.stay_silent("input");
    let sending = tick(&fleet.state, after(30)).await;
    node.wait_for(server, "input", 1).await;
    for handle in sending {
        handle.abort();
    }
    let node = restarted(&mut fleet, &node, server).await;
    run_at(&fleet, after(60)).await;
    assert_eq!(typed(&node, server), Vec::<String>::new());
    // The third goes a minute after the second was begun, when the panel gives up on it.
    run_at(&fleet, after(90)).await;
    assert_eq!(typed(&node, server), ["three"]);
    let run = &runs(&fleet, server, id).await[0];
    assert_eq!(run["status"], "succeeded");
    assert_eq!(run["tasks_begun"], 3);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_last_task_that_was_cut_short_fails_the_run(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let id = every_minute(&fleet, server, &[command("one", 0)]).await;
    node.stay_silent("input");
    let sending = tick(&fleet.state, noon()).await;
    node.wait_for(server, "input", 1).await;
    for handle in sending {
        handle.abort();
    }
    run_at(&fleet, after(60)).await;
    assert_eq!(typed(&node, server), ["one"]);
    let run = runs(&fleet, server, id).await.pop().expect("the first run");
    assert_eq!(run["status"], "failed");
    let error = run["error"].as_str().expect("error");
    assert!(error.starts_with("Task 1 (command): "), "{error}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_late_time_fires_within_ten_minutes_and_is_missed_after(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let request = body("0 * * * *", "UTC", &[command("save", 0)]);
    let id = make_due(&fleet, server, &request, noon()).await;
    run_at(&fleet, after(10 * 60)).await;
    assert_eq!(statuses(&fleet, server, id).await, ["succeeded"]);
    // Five times pass while nothing runs: one entry, for the latest.
    run_at(&fleet, after(5 * 3600 + 601)).await;
    let listed = runs(&fleet, server, id).await;
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert_eq!(listed[0]["status"], "missed");
    assert_eq!(timestamp(&listed[0]["scheduled_for"]), after(5 * 3600));
    assert_eq!(listed[0]["tasks_begun"], 0);
    assert_eq!(typed(&node, server), ["save"]);
    assert_eq!(next_at(&fleet, server).await, after(6 * 3600));
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_time_during_a_run_is_missed_and_only_twenty_runs_stay(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let id = every_minute(&fleet, server, &[command("save", 3600)]).await;
    run_at(&fleet, noon()).await;
    run_at(&fleet, after(60)).await;
    assert_eq!(statuses(&fleet, server, id).await, ["missed", "running"]);
    let run = path(server, &format!("/{id}/run"));
    let reply = fleet
        .request(Method::POST, &run, Some(&fleet.admin), None)
        .await;
    assert_problem(&reply, 409, "conflict");
    for minute in 2..30 {
        run_at(&fleet, after(minute * 60)).await;
    }
    let listed = statuses(&fleet, server, id).await;
    assert_eq!(listed.len(), 20);
    // The one that is running is not dropped to make room.
    assert_eq!(fleet.count("schedule_runs").await, 21);
    run_at(&fleet, after(3600)).await;
    assert_eq!(typed(&node, server), ["save"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_slow_or_offline_node_holds_up_no_other_schedule(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let second = fleet.node("paris-01").await;
    let far = fleet.running(&second, "far").await.server;
    node.stay_silent("input");
    let slow = every_minute(&fleet, server, &[command("slow", 0)]).await;
    let fast = every_minute(&fleet, far, &[command("fast", 0)]).await;
    let sending = tick(&fleet.state, noon()).await;
    second.wait_for(far, "input", 1).await;
    fleet
        .until(&path(far, &format!("/{fast}/runs")), "done", |runs| {
            runs[0]["status"] == "succeeded"
        })
        .await;
    assert_eq!(statuses(&fleet, server, slow).await, ["running"]);
    for handle in sending {
        handle.abort();
    }

    fleet.state.hub.disconnect(second.id).await;
    run_at(&fleet, after(60)).await;
    let run = &runs(&fleet, far, fast).await[0];
    assert_eq!(run["status"], "failed", "{run}");
    let error = run["error"].as_str().expect("error");
    assert!(error.starts_with("Task 1 (command): "), "{error}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn what_a_schedule_does_is_the_panels_own_doing(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let request = body("0 12 * * *", "UTC", &[command("say bye", 0), power("stop")]);
    make_due(&fleet, server, &request, noon()).await;
    run_at(&fleet, noon()).await;
    run_at(&fleet, noon()).await;
    node.wait_for(server, "stop", 1).await;
    for action in ["console.command", "power.stop"] {
        let entry = audited(&fleet.pool, action).await.pop().expect(action);
        assert_eq!(entry["actor_kind"], "system", "{entry}");
        assert_eq!(entry["details"]["schedule"], "nightly", "{entry}");
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn suspension_and_an_install_stop_tasks(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let tasks = [command("one", 0), command("two", 30)];
    let id = every_minute(&fleet, server, &tasks).await;
    run_at(&fleet, noon()).await;
    fleet.suspend(server).await;
    run_at(&fleet, after(30)).await;
    let run = &runs(&fleet, server, id).await[0];
    assert_eq!(run["error"], "Task 2 (command): The server is suspended.");
    assert_eq!(typed(&node, server), ["one"]);
    // Its times pass without a trace.
    run_at(&fleet, after(3600)).await;
    assert_eq!(runs(&fleet, server, id).await.len(), 1);
    assert_eq!(next_at(&fleet, server).await, after(3660));

    let new = fleet.installing(&node, "new").await.server;
    let id = every_minute(&fleet, new, &[command("one", 0)]).await;
    run_at(&fleet, noon()).await;
    let run = &runs(&fleet, new, id).await[0];
    assert_eq!(
        run["error"],
        "Task 1 (command): The server is being installed."
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_run_by_hand_goes_like_any_other(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let request = body("0 4 * * *", "UTC", &[command("save", 0)]);
    let id = make(&fleet, server, &request).await;
    let run = path(server, &format!("/{id}/run"));
    let reply = fleet
        .request(Method::POST, &run, Some(&fleet.admin), None)
        .await;
    let started = assert_status(&reply, 202).json();
    assert_eq!(started["status"], "running");
    assert_eq!(started["scheduled_for"], Value::Null);
    run_at(&fleet, timestamp(&started["created_at"])).await;
    assert_eq!(typed(&node, server), ["save"]);
    assert_eq!(statuses(&fleet, server, id).await, ["succeeded"]);
    assert_eq!(audited(&fleet.pool, "schedule.run").await.len(), 1);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_schedule_asks_for_the_permissions_of_its_tasks(pool: PgPool) {
    let (fleet, _node, server) = world(&pool).await;
    let writer = fleet.user("writer").await;
    fleet
        .share(server, &writer, &["schedules.write", "console.write"])
        .await;
    let all = path(server, "");
    let typing = body("0 4 * * *", "UTC", &[command("save", 0)]);
    let killing = body("0 4 * * *", "UTC", &[command("save", 0), power("kill")]);
    assert_status(&fleet.post(&writer, &all, &typing).await, 201);
    assert_problem(&fleet.post(&writer, &all, &killing).await, 403, "forbidden");

    let id = make(&fleet, server, &killing).await;
    let one = path(server, &format!("/{id}"));
    for change in [
        json!({ "name": "mine" }),
        // Taking the task out is changing it too.
        json!({ "tasks": [command("save", 0)] }),
        json!({ "enabled": true }),
        json!({ "enabled": false, "name": "mine" }),
    ] {
        let reply = patch(&fleet, &writer, &one, &change).await;
        assert_problem(&reply, 403, "forbidden");
    }
    let run = path(server, &format!("/{id}/run"));
    let reply = fleet.request(Method::POST, &run, Some(&writer), None).await;
    assert_problem(&reply, 403, "forbidden");
    let reply = patch(&fleet, &writer, &one, &json!({ "enabled": false })).await;
    assert_status(&reply, 200);
    assert_status(&delete(&fleet, &writer, &one).await, 204);

    // A key holds only what it was given, whatever its owner may do.
    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    let key = make_key(&fleet, &owner, &key_body(&["schedules.write"])).await;
    let call = keyed(Method::POST, &all, &key.key).json(&typing);
    assert_problem(&fleet.panel.send(call).await, 403, "forbidden");
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_backup_task_is_done_once_the_backup_has_begun(pool: PgPool) {
    let (fleet, _node, server) = world(&pool).await;
    let id = every_minute(&fleet, server, &[backup("nightly backup")]).await;
    run_at(&fleet, noon()).await;
    assert_eq!(statuses(&fleet, server, id).await, ["succeeded"]);
    let made: (String, Option<Uuid>, bool) =
        sqlx::query_as("SELECT name, schedule_id, scheduled FROM backups WHERE server_id = $1")
            .bind(server)
            .fetch_one(&fleet.pool)
            .await
            .expect("one backup");
    assert_eq!(made, ("nightly backup".to_owned(), Some(id), true));
    let entry = audited(&fleet.pool, "backup.create")
        .await
        .pop()
        .expect("recorded");
    assert_eq!(entry["actor_kind"], "system", "{entry}");
    assert_eq!(entry["details"]["schedule"], "nightly", "{entry}");

    // That one is still being made.
    run_at(&fleet, after(60)).await;
    let run = &runs(&fleet, server, id).await[0];
    assert_eq!(run["status"], "failed", "{run}");
    let error = run["error"].as_str().expect("error");
    assert!(error.starts_with("Task 1 (backup): "), "{error}");
    assert_eq!(fleet.count("backups").await, 1);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_backup_of_a_server_on_an_offline_node_fails_the_run(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let id = every_minute(&fleet, server, &[backup("nightly backup")]).await;
    fleet.state.hub.disconnect(node.id).await;
    run_at(&fleet, noon()).await;
    let run = &runs(&fleet, server, id).await[0];
    assert_eq!(run["status"], "failed", "{run}");
    assert_eq!(fleet.count("backups").await, 0);
}
