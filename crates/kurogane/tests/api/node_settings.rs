//! A node's settings, the address its servers show and the limits of a node, from
//! `docs/api/nodes.md`.

use axum::http::Method;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{filenode::*, fleet::*, migration::*, moves::Two, people::*, support::*};

async fn change(fleet: &Fleet, node: Uuid, body: Value) -> Reply {
    patch(fleet, &fleet.admin, &format!("/admin/nodes/{node}"), &body).await
}

async fn changed(fleet: &Fleet, node: Uuid, body: Value) -> Value {
    assert_status(&change(fleet, node, body).await, 200).json()
}

async fn raise(fleet: &Fleet, server: Uuid, body: Value) -> Reply {
    let path = format!("/admin/servers/{server}");
    patch(fleet, &fleet.admin, &path, &body).await
}

/// The answer says that this much of memory or disk is left.
fn assert_full(reply: &Reply, what: &str, left: &str) {
    assert_problem(reply, 409, "node_full");
    let detail = reply.json()["detail"].as_str().expect("detail").to_owned();
    assert!(detail.contains(&format!("enough {what} ")), "{detail}");
    assert!(detail.contains(&format!(": {left} can")), "{detail}");
}

/// How many rows there are of all that giving a node more would store.
async fn stored(fleet: &Fleet) -> [i64; 4] {
    [
        fleet.count("servers").await,
        fleet.count("jobs").await,
        fleet.count("server_moves").await,
        fleet.count("audit_log").await,
    ]
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_nodes_settings_are_changed_one_by_one(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let admin = &fleet.admin;
    let node = uuid(&fleet.new_node("london-01").await["node"]["id"]);
    fleet.new_node("paris-01").await;
    let path = format!("/admin/nodes/{node}");
    let mut wanted = fleet.read(&path).await;
    assert_eq!(wanted["public_ip"], Value::Null);
    assert_eq!(wanted["memory_limit_bytes"], Value::Null);
    assert_eq!(wanted["disk_limit_bytes"], Value::Null);
    assert_eq!(wanted["disk_allocated_bytes"], 0);

    for (field, value) in [
        ("name", json!("london-02")),
        ("public_address", json!("play.example.test")),
        ("public_ip", json!("2001:db8::7")),
        ("memory_limit_bytes", json!(8 * GIB + 1)),
        ("disk_limit_bytes", json!(100 * GIB)),
        ("public_ip", Value::Null),
        ("memory_limit_bytes", Value::Null),
        ("disk_limit_bytes", Value::Null),
    ] {
        wanted[field] = value.clone();
        // What is left out stays.
        let got = changed(&fleet, node, json!({ field: value })).await;
        assert_eq!(got, wanted, "{field}");
        assert_eq!(fleet.read(&path).await, wanted, "{field}");
    }
    assert_eq!(changed(&fleet, node, json!({})).await, wanted);

    for (body, fields) in [
        (json!({ "name": "no spaces" }), vec!["name"]),
        (json!({ "name": "" }), vec!["name"]),
        (
            json!({ "public_address": "http://x" }),
            vec!["public_address"],
        ),
        (
            json!({ "public_ip": "play.example.test" }),
            vec!["public_ip"],
        ),
        (json!({ "public_ip": "" }), vec!["public_ip"]),
        (
            json!({ "memory_limit_bytes": 0, "disk_limit_bytes": -1 }),
            vec!["memory_limit_bytes", "disk_limit_bytes"],
        ),
    ] {
        assert_invalid_fields(&change(&fleet, node, body).await, &fields);
    }
    let taken = change(&fleet, node, json!({ "name": "Paris-01" })).await;
    assert_problem(&taken, 409, "name_taken");
    assert_eq!(fleet.read(&path).await, wanted);

    let body = json!({ "name": "theirs" });
    let other = fleet.user("other").await;
    let reply = patch(&fleet, &other, &path, &body).await;
    assert_problem(&reply, 404, "not_found");
    let mut key = key_body(&[]);
    key["admin"] = json!(true);
    let key = make_key(&fleet, admin, &key).await;
    let call = keyed(Method::PATCH, &path, &key.key).json(&body);
    assert_status(&fleet.panel.send(call).await, 403);
    let gone = change(&fleet, Uuid::now_v7(), body).await;
    assert_problem(&gone, 404, "not_found");
    assert_eq!(fleet.read(&path).await, wanted);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_shows_the_nodes_ip_address_where_there_is_one(pool: PgPool) {
    let world = World::new(&pool).await;
    let (fleet, server) = (&world.fleet, world.server);
    let shown = |address: &'static str| async move {
        let one = fleet.read(&format!("/servers/{server}")).await;
        assert_eq!(one["address"], address);
        assert_eq!(one["domain"], Value::Null);
        assert_eq!(fleet.read("/servers").await["items"][0]["address"], address);
    };
    shown("203.0.113.10:25640").await;
    changed(fleet, world.node.id, json!({ "public_ip": "198.51.100.4" })).await;
    shown("198.51.100.4:25640").await;
    // SFTP goes on using the address of the node.
    let sftp = fleet.read(&format!("/servers/{server}/sftp")).await;
    assert_eq!(sftp["host"], "203.0.113.10");
    changed(fleet, world.node.id, json!({ "public_ip": "2001:db8::7" })).await;
    shown("[2001:db8::7]:25640").await;
    let body = json!({ "public_ip": null, "public_address": "2001:db8::8" });
    changed(fleet, world.node.id, body).await;
    shown("[2001:db8::8]:25640").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_full_node_takes_no_new_server(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    // Each server of `server_body` has 2 GiB of memory and 10 GiB of disk.
    changed(&fleet, node.id, json!({ "memory_limit_bytes": 3 * GIB })).await;
    let first = fleet.offline(&node, "first").await;
    let before = stored(&fleet).await;
    let body = fleet.server_body(node.id, "second").await;
    let reply = fleet.post(&fleet.admin, "/servers", &body).await;
    assert_full(&reply, "memory", "1 GB");
    let body_of_disk = json!({ "memory_limit_bytes": null, "disk_limit_bytes": 15 * GIB });
    changed(&fleet, node.id, body_of_disk).await;
    let reply = fleet.post(&fleet.admin, "/servers", &body).await;
    assert_full(&reply, "disk space", "5 GB");
    let after = stored(&fleet).await;
    // The second change of the node is recorded, and nothing else.
    assert_eq!(after, [before[0], before[1], before[2], before[3] + 1]);
    let row = fleet.read(&format!("/admin/nodes/{}", node.id)).await;
    assert_eq!(row["disk_allocated_bytes"], 10 * GIB);

    // A deleted server gives its room back.
    assert_status(
        &fleet
            .delete_server(&fleet.admin, first.server, "first")
            .await,
        202,
    );
    fleet
        .until("/servers", "the server to go", |page| {
            page["items"].as_array().is_some_and(Vec::is_empty)
        })
        .await;
    fleet.create(&body).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_new_servers_cannot_both_take_the_last_room(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    changed(&fleet, node.id, json!({ "memory_limit_bytes": 2 * GIB })).await;
    let one = fleet.server_body(node.id, "one").await;
    let two = fleet.server_body(node.id, "two").await;
    let (one, two) = tokio::join!(
        fleet.post(&fleet.admin, "/servers", &one),
        fleet.post(&fleet.admin, "/servers", &two),
    );
    let mut statuses = [one.status.as_u16(), two.status.as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [202, 409], "{one:?} {two:?}");
    assert_eq!(fleet.count("servers").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_what_is_raised_has_to_fit(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.offline(&node, "smp").await.server;
    // A limit below what is given out already is accepted.
    let body = json!({ "memory_limit_bytes": GIB, "disk_limit_bytes": 20 * GIB });
    changed(&fleet, node.id, body).await;
    let before = stored(&fleet).await;
    let reply = raise(
        &fleet,
        server,
        json!({ "limits": { "memory_bytes": 3 * GIB } }),
    )
    .await;
    assert_full(&reply, "memory", "0 MB");
    let reply = raise(
        &fleet,
        server,
        json!({ "limits": { "disk_bytes": 30 * GIB } }),
    )
    .await;
    assert_full(&reply, "disk space", "10 GB");
    assert_eq!(stored(&fleet).await, before);
    let row = fleet.read(&format!("/servers/{server}")).await;
    assert_eq!(row["limits"]["memory_bytes"], 2 * GIB);

    for body in [
        json!({ "tags": ["survival"] }),
        json!({ "limits": { "cpu_percent": 300 } }),
        json!({ "limits": { "memory_bytes": GIB + GIB / 2 } }),
        json!({ "limits": { "disk_bytes": 20 * GIB } }),
    ] {
        assert_status(&raise(&fleet, server, body).await, 200);
    }
    // Without a limit there is nothing to check.
    changed(&fleet, node.id, json!({ "memory_limit_bytes": null })).await;
    let body = json!({ "limits": { "memory_bytes": 512 * GIB } });
    assert_status(&raise(&fleet, server, body).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_full_node_takes_no_clone_and_no_move(pool: PgPool) {
    let two = Two::new(&pool).await;
    let (fleet, source) = (&two.world.fleet, two.server());
    let body = json!({ "memory_limit_bytes": 3 * GIB });
    changed(fleet, two.london().id, body).await;
    changed(fleet, two.paris.id, json!({ "disk_limit_bytes": 5 * GIB })).await;
    let before = stored(fleet).await;
    let ports = two.ports().await;

    let clone = format!("/servers/{source}/clone");
    let moved = format!("/servers/{source}/move");
    let reply = fleet
        .post(&fleet.admin, &clone, &json!({ "name": "copy" }))
        .await;
    assert_full(&reply, "memory", "1 GB");
    let body = json!({ "name": "copy", "node_id": two.paris.id });
    let reply = fleet.post(&fleet.admin, &clone, &body).await;
    assert_full(&reply, "disk space", "5 GB");
    let body = json!({ "node_id": two.paris.id });
    let reply = fleet.post(&fleet.admin, &moved, &body).await;
    assert_full(&reply, "disk space", "5 GB");
    assert_eq!(stored(fleet).await, before);
    two.untouched(&ports).await;

    // While it is being moved it counts on both nodes.
    let body = json!({ "memory_limit_bytes": 2 * GIB, "disk_limit_bytes": null });
    changed(fleet, two.paris.id, body).await;
    two.begin(two.london(), &two.paris).await;
    for node in [two.london().id, two.paris.id] {
        let row = fleet.read(&format!("/admin/nodes/{node}")).await;
        assert_eq!(row["memory_allocated_bytes"], 2 * GIB, "{row}");
        assert_eq!(row["disk_allocated_bytes"], 10 * GIB, "{row}");
    }
    let body = fleet.server_body(two.paris.id, "other").await;
    let reply = fleet.post(&fleet.admin, "/servers", &body).await;
    assert_full(&reply, "memory", "0 MB");
    // The room on London is enough, the room on Paris is not.
    let body = json!({ "limits": { "memory_bytes": 3 * GIB } });
    assert_full(&raise(fleet, source, body).await, "memory", "0 MB");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_copy_that_does_not_fit_fails_alone(pool: PgPool) {
    let world = Copying::new(&pool).await;
    let source = Ptero::start(&[(1, &[25640]), (2, &[25641])]).await;
    let id = world.connected(&source).await;
    // Each has 1 GiB of memory.
    let body = json!({ "memory_limit_bytes": GIB });
    changed(&world.fleet, world.node.id, body).await;
    assert_status(&world.ask(id, &[1, 2]).await, 202);
    let (job, server, _) = world.import(1).await;
    let all = world
        .fleet
        .until(&format!("/admin/migrations/{id}"), "one to fail", |body| {
            body["servers"]
                .as_array()
                .is_some_and(|all| all.iter().any(|s| s["status"] == "failed"))
        })
        .await;
    let failed = all["servers"]
        .as_array()
        .expect("servers")
        .iter()
        .find(|s| s["status"] == "failed")
        .expect("one failed");
    let why = failed["error"].as_str().expect("why");
    assert!(why.contains("enough memory"), "{why}");
    assert_eq!(failed["server_id"], Value::Null);
    assert_eq!(world.fleet.count("servers").await, 1);
    // The other one goes on.
    world.node.job(job, server, 100, true, "").await;
    let name = world.fleet.read(&format!("/servers/{server}")).await["name"].clone();
    world.item(id, name.as_str().expect("a name"), "done").await;
}
