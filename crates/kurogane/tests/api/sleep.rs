//! Sleep when empty, from `docs/api/more-tools.md`.

use axum::http::Method;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{fleet::*, servers::settle, support::*};

async fn set(fleet: &Fleet, user: &User, server: Uuid, after: Value) -> Reply {
    let path = format!("/servers/{server}/sleep");
    let body = json!({ "after_minutes": after });
    fleet
        .request(Method::PUT, &path, Some(user), Some(&body))
        .await
}

fn starts(node: &FakeNode, server: Uuid) -> usize {
    let kinds = node.kinds(server);
    kinds.iter().filter(|kind| **kind == "start").count()
}

async fn asleep(fleet: &Fleet, server: Uuid, wanted: bool) -> Value {
    let path = format!("/servers/{server}");
    fleet
        .until(&path, "asleep", |body| {
            body["asleep"] == wanted && body["status"]["asleep"] == wanted
        })
        .await
}

async fn wish(fleet: &Fleet, server: Uuid) -> String {
    sqlx::query_scalar("SELECT desired_state FROM servers WHERE id = $1")
        .bind(server)
        .fetch_one(&fleet.pool)
        .await
        .expect("the wish")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_setting_is_checked_stored_and_sent_to_the_node(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("alpha").await;
    let server = fleet.offline(&node, "one").await.server;
    let path = format!("/servers/{server}/sleep");
    assert_eq!(
        fleet.read(&path).await,
        json!({ "after_minutes": null, "available": true })
    );

    let reader = fleet.user("reader").await;
    fleet.share(server, &reader, &["network.read"]).await;
    assert_eq!(fleet.get(&reader, &path).await.status, 200);
    assert_eq!(set(&fleet, &reader, server, json!(5)).await.status, 403);
    let stranger = fleet.user("stranger").await;
    assert_eq!(set(&fleet, &stranger, server, json!(5)).await.status, 404);
    for bad in [json!(4), json!(1441)] {
        assert_eq!(set(&fleet, &fleet.admin, server, bad).await.status, 422);
    }

    let reply = set(&fleet, &fleet.admin, server, json!(15)).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(
        reply.json(),
        json!({ "after_minutes": 15, "available": true })
    );
    let spec = node
        .wait_for_spec(server, "sleep", |spec| spec.sleep.is_some())
        .await;
    let sleep = spec.sleep.clone().expect("sleep");
    assert_eq!(sleep.after_seconds, 900);
    let primary = &spec.ports[0];
    assert_eq!(
        (sleep.ip.as_str(), sleep.port),
        (primary.ip.as_str(), primary.port)
    );
    let noted: String = sqlx::query_scalar(
        "SELECT details->>'after_minutes' FROM audit_log WHERE action = 'server.sleep'",
    )
    .fetch_one(&fleet.pool)
    .await
    .expect("one entry");
    assert_eq!(noted, "15");

    assert_eq!(
        set(&fleet, &fleet.admin, server, Value::Null).await.status,
        200
    );
    node.wait_for_spec(server, "no sleep", |spec| spec.sleep.is_none())
        .await;

    sqlx::query("UPDATE templates SET definition = jsonb_set(definition, '{capabilities}', '[]')")
        .execute(&fleet.pool)
        .await
        .expect("another kind of server");
    assert_eq!(fleet.read(&path).await["available"], false);
    assert_eq!(
        set(&fleet, &fleet.admin, server, json!(5)).await.status,
        409
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_sleeping_server_is_left_asleep_by_reconnects_and_restarts(pool: PgPool) {
    let mut fleet = Fleet::start(&pool).await;
    let node = fleet.node("alpha").await;
    let server = fleet.running(&node, "one").await.server;
    set(&fleet, &fleet.admin, server, json!(5)).await;
    node.fall_asleep(server).await;
    let body = asleep(&fleet, server, true).await;
    assert_eq!(body["status"]["state"], "offline");
    assert_eq!(wish(&fleet, server).await, "running");

    // A node that connects anew, then a panel that was restarted and hears from it.
    let report = || vec![FakeNode::asleep(server)];
    for restart in [false, true] {
        if restart {
            fleet.restart().await;
        }
        let hub = fleet.state.hub.clone();
        let again = FakeNode::connect_reporting(hub, node.id, report()).await;
        again.wait_for(server, "apply", 1).await;
        settle().await;
        assert_eq!(starts(&again, server), 0, "restart: {restart}");
        assert!(!again.kinds(server).contains(&"stop"));
        asleep(&fleet, server, true).await;
    }

    // The node wakes it: that is not stopped.
    let hub = fleet.state.hub.clone();
    let again = FakeNode::connect_reporting(hub, node.id, report()).await;
    again.wait_for(server, "apply", 1).await;
    again.report(server, State::Starting).await;
    again.report(server, State::Running).await;
    fleet.server_state(server, "running").await;
    settle().await;
    assert!(!again.kinds(server).contains(&"stop"));
    assert_eq!(wish(&fleet, server).await, "running");
    asleep(&fleet, server, false).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn stop_kill_suspension_and_turning_sleep_off_end_a_sleep(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("alpha").await;
    let server = fleet.running(&node, "one").await.server;
    set(&fleet, &fleet.admin, server, json!(5)).await;
    let start = async || {
        let reply = fleet.power(&fleet.admin, server, "start").await;
        assert_eq!(reply.status, 202, "start: {reply:?}");
        node.report(server, State::Running).await;
        fleet.server_state(server, "running").await;
    };
    let sleep = async || {
        node.fall_asleep(server).await;
        asleep(&fleet, server, true).await;
    };

    for action in ["stop", "kill"] {
        sleep().await;
        let reply = fleet.power(&fleet.admin, server, action).await;
        assert_eq!(reply.status, 202, "{action}: {reply:?}");
        node.wait_for(server, action, 1).await;
        node.report(server, State::Offline).await;
        asleep(&fleet, server, false).await;
        assert_eq!(wish(&fleet, server).await, "offline");
        start().await;
    }

    sleep().await;
    let path = format!("/admin/servers/{server}/suspend");
    assert_eq!(
        fleet.post(&fleet.admin, &path, &json!({})).await.status,
        204
    );
    node.wait_for(server, "stop", 2).await;
    node.report(server, State::Offline).await;
    asleep(&fleet, server, false).await;
    let path = format!("/admin/servers/{server}/unsuspend");
    fleet.post(&fleet.admin, &path, &json!({})).await;
    start().await;

    sleep().await;
    let started = starts(&node, server);
    set(&fleet, &fleet.admin, server, Value::Null).await;
    asleep(&fleet, server, false).await;
    assert_eq!(wish(&fleet, server).await, "offline");
    // A node that has not heard yet still says so, and is told to stop.
    node.fall_asleep(server).await;
    node.wait_for(server, "stop", 3).await;
    settle().await;
    assert_eq!(starts(&node, server), started);
}

/// A sleep that ends on the node without a start, as after a move or a restore there, is not
/// taken for a server that should be started.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_sleep_the_node_ended_is_not_started_again(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("alpha").await;
    let server = fleet.running(&node, "one").await.server;
    set(&fleet, &fleet.admin, server, json!(5)).await;
    node.fall_asleep(server).await;
    asleep(&fleet, server, true).await;
    node.report(server, State::Offline).await;
    asleep(&fleet, server, false).await;
    assert_eq!(wish(&fleet, server).await, "offline");

    let hub = fleet.state.hub.clone();
    let again = FakeNode::connect(hub, node.id, vec![(server, State::Offline)]).await;
    again.wait_for(server, "apply", 1).await;
    settle().await;
    assert_eq!(starts(&again, server), 0);
}
