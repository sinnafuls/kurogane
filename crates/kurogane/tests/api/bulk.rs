//! One action on many servers, and the admin overview, from `docs/api/more-tools.md`.

use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{fleet::*, people::assert_status, servers::settle, support::*};

async fn bulk(fleet: &Fleet, user: &User, body: Value) -> Reply {
    fleet.post(user, "/servers/bulk", &body).await
}

async fn entries(pool: &PgPool, action: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = $1")
        .bind(action)
        .fetch_one(pool)
        .await
        .expect("entries")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn each_server_is_treated_as_if_it_were_asked_for_alone(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("alpha").await;
    let mine = fleet.offline(&node, "mine").await.server;
    let shared = fleet.offline(&node, "shared").await.server;
    let hidden = fleet.offline(&node, "secret-name").await.server;
    let user = fleet.user("someone").await;
    fleet.set_owner(mine, &user).await;
    fleet
        .share(shared, &user, &["console.read", "console.write"])
        .await;
    let nothing = Uuid::now_v7();

    let starts = |server| {
        let kinds = node.kinds(server);
        kinds.iter().filter(|kind| **kind == "start").count()
    };
    let before = (starts(hidden), starts(shared), starts(mine));
    let noted = entries(&pool, "power.start").await;

    let ids = [hidden, mine, nothing, shared];
    let reply = bulk(
        &fleet,
        &user,
        json!({ "server_ids": ids, "action": "start" }),
    )
    .await;
    let results = assert_status(&reply, 200).json();
    let results = results.as_array().expect("a list");
    for (result, id) in results.iter().zip(ids) {
        assert_eq!(result["server_id"], json!(id), "in the order asked");
    }
    // One that is not theirs to see says no more than one that is not there.
    assert_eq!(results[0]["problem"], results[2]["problem"]);
    assert_eq!(results[0]["problem"]["code"], "not_found");
    assert_eq!(
        results[1],
        json!({ "server_id": mine, "ok": true, "problem": null })
    );
    assert_eq!(results[3]["problem"]["code"], "forbidden");
    assert!(!String::from_utf8_lossy(&reply.body).contains("secret-name"));
    node.wait_for(mine, "start", before.2 + 1).await;
    settle().await;
    assert_eq!((starts(hidden), starts(shared)), (before.0, before.1));
    assert_eq!(entries(&pool, "power.start").await, noted + 1);

    // A command needs its own permission, and a suspended server takes it from admins only.
    node.report(mine, State::Running).await;
    node.report(shared, State::Running).await;
    fleet.server_state(shared, "running").await;
    let path = format!("/admin/servers/{shared}/suspend");
    assert_status(&fleet.post(&fleet.admin, &path, &json!({})).await, 204);
    let body = json!({ "server_ids": [mine, shared, hidden], "action": "command",
                       "command": "say hi" });
    let results = bulk(&fleet, &user, body).await.json();
    let ok: Vec<_> = (0..3).map(|i| results[i]["ok"] == true).collect();
    assert_eq!(ok, [true, false, false], "{results}");
    assert_eq!(entries(&pool, "console.command").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_bulk_request_is_checked_as_a_whole(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let one = Uuid::now_v7();
    let many: Vec<Uuid> = (0..101).map(|_| Uuid::now_v7()).collect();
    for body in [
        json!({ "server_ids": [], "action": "start" }),
        json!({ "server_ids": many, "action": "start" }),
        json!({ "server_ids": [one, one], "action": "start" }),
        json!({ "server_ids": [one], "action": "command" }),
        json!({ "server_ids": [one], "action": "command", "command": "a\nb" }),
        json!({ "server_ids": [one], "action": "stop", "command": "a" }),
    ] {
        let reply = bulk(&fleet, &fleet.admin, body.clone()).await;
        assert_eq!(reply.status, 422, "{body}: {reply:?}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_overview_counts_what_there_is(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("alpha").await;
    fleet.running(&node, "one").await;
    let two = fleet.offline(&node, "two").await.server;
    let user = fleet.user("someone").await;
    assert_problem(&fleet.get(&user, "/admin/overview").await, 404, "not_found");

    node.fall_asleep(two).await;
    fleet
        .until("/admin/overview", "a sleeper", |body| {
            body["servers"]["asleep"] == 1
        })
        .await;
    let body = fleet.read("/admin/overview").await;
    assert_eq!(
        body["servers"],
        json!({ "total": 2, "running": 1, "offline": 0, "crashed": 0, "asleep": 1,
                "suspended": 0, "unknown": 0 })
    );
    assert_eq!(body["users"], 2);
    assert_eq!(body["nodes"], json!({ "total": 1, "online": 1 }));
    assert_eq!(body["databases"], 0);
    assert_eq!(body["backups"], json!({ "count": 0, "size_bytes": 0 }));
    let each = &body["per_node"][0];
    assert_eq!(each["name"], "alpha");
    assert_eq!(each["servers"], 2);
    assert_eq!(each["ports"], body["ports"]);
    assert_eq!(body["ports"]["used"], 2);
    let promised: i64 = sqlx::query_scalar("SELECT sum(memory_bytes)::bigint FROM servers")
        .fetch_one(&pool)
        .await
        .expect("memory");
    assert_eq!(each["memory"]["allocated"], promised);
}
