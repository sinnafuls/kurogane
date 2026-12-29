//! A server's name, owner, limits and tags, and suspending it, from `docs/api/network.md`.

use std::time::Duration;

use axum::http::Method;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{backups, filenode, fleet::*, people::*, servers::settle, socket, support::*};

const WITHIN: Duration = Duration::from_secs(5);

async fn admin_patch(fleet: &Fleet, server: Uuid, body: Value) -> Reply {
    let path = format!("/admin/servers/{server}");
    patch(fleet, &fleet.admin, &path, &body).await
}

async fn suspend(fleet: &Fleet, server: Uuid, what: &str) {
    let path = format!("/admin/servers/{server}/{what}");
    let reply = fleet
        .request(Method::POST, &path, Some(&fleet.admin), None)
        .await;
    assert_status(&reply, 204);
}

/// An SFTP password for `user`, signed in with through the node. Returns what renews it.
async fn sftp_session(world: &filenode::World, user: &User) -> (String, String) {
    let path = format!("/servers/{}/sftp", world.server);
    let reply = world
        .fleet
        .request(Method::POST, &format!("{path}/password"), Some(user), None)
        .await;
    let password = assert_status(&reply, 201).json()["password"]
        .as_str()
        .expect("a password")
        .to_owned();
    let name = world.fleet.get(user, &path).await.json()["username"]
        .as_str()
        .expect("a username")
        .to_owned();
    let access = world.node.login(&name, &password, "192.0.2.5").await;
    assert!(access.allowed, "{access:?}");
    (access.credential_id, access.server_id)
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_is_renamed_under_the_rules_for_names(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.offline(&node, "smp").await.server;
    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    let path = format!("/servers/{server}");

    for name in ["", "   ", &"a".repeat(65), "a\nb", "a\u{202e}b"] {
        let reply = patch(&fleet, &owner, &path, &json!({ "name": name })).await;
        assert_invalid_fields(&reply, &["name"]);
    }
    let reply = patch(&fleet, &owner, &path, &json!({ "name": "  Survival " })).await;
    assert_eq!(assert_status(&reply, 200).json()["name"], "Survival");
    let friend = fleet.user("friend").await;
    fleet.share(server, &friend, &["console.read"]).await;
    let reply = patch(&fleet, &friend, &path, &json!({ "name": "mine" })).await;
    assert_problem(&reply, 403, "forbidden");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_sets_limits_and_tags(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let other = fleet.offline(&node, "other").await.server;

    let body = json!({ "limits": { "memory_bytes": 1, "cpu_percent": 0 } });
    let reply = admin_patch(&fleet, server, body).await;
    assert_invalid_fields(&reply, &["limits.memory_bytes", "limits.cpu_percent"]);
    for tags in [json!(["eu", "EU"]), json!([""]), json!(["a".repeat(25)])] {
        let reply = admin_patch(&fleet, server, json!({ "tags": tags })).await;
        assert_invalid_fields(&reply, &["tags"]);
    }

    let body = json!({ "limits": { "disk_bytes": 20 * GIB }, "tags": [" Europe ", "beta"] });
    let changed = assert_status(&admin_patch(&fleet, server, body).await, 200).json();
    assert_eq!(changed["limits"]["disk_bytes"], 20 * GIB);
    assert_eq!(
        changed["limits"]["memory_bytes"],
        2 * GIB,
        "what was left out stays"
    );
    assert_eq!(changed["tags"], json!(["Europe", "beta"]));
    // A running server's node hears of it, and nothing restarts.
    node.wait_for_spec(server, "the new disk limit", |spec| {
        spec.limits
            .is_some_and(|limits| limits.disk_bytes == 20 * GIB as u64)
    })
    .await;
    assert!(!node.kinds(server).contains(&"restart"));

    let found = fleet.read("/servers?tag=EUROPE").await;
    let ids: Vec<Uuid> = found["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| uuid(&item["id"]))
        .collect();
    assert_eq!(ids, [server], "not {other}");
    assert_eq!(fleet.read("/servers?tag=euro").await["items"], json!([]));

    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    let path = format!("/admin/servers/{server}");
    let reply = patch(&fleet, &owner, &path, &json!({ "tags": [] })).await;
    assert_problem(&reply, 404, "not_found");
    let reply = admin_patch(&fleet, Uuid::now_v7(), json!({ "tags": [] })).await;
    assert_problem(&reply, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_owner_leaves_the_old_one_with_nothing(pool: PgPool) {
    let world = filenode::World::new(&pool).await;
    let (fleet, server, owner) = (&world.fleet, world.server, &world.owner);
    let web = socket::listen(fleet).await;
    let next = fleet.user("next").await;
    fleet.share(server, &next, &["console.read"]).await;
    let (credential, of_server) = sftp_session(&world, owner).await;
    let mut console = web.open(server, owner).await;
    console.of_type("state").await;
    let storage = backups::insert_storage(&fleet.pool, Some(owner.id), "mine").await;
    sqlx::query("UPDATE servers SET backup_storage_id = $2 WHERE id = $1")
        .bind(server)
        .bind(storage)
        .execute(&fleet.pool)
        .await
        .expect("use the storage");
    let backup = backups::insert(&fleet.pool, server, world.node.id, "kept", Some(storage)).await;
    let status = async |status: &str| {
        sqlx::query("UPDATE backups SET status = $2 WHERE id = $1")
            .bind(backup)
            .bind(status)
            .execute(&fleet.pool)
            .await
            .expect("set the backup's status");
    };

    let reply = admin_patch(fleet, server, json!({ "owner_id": Uuid::now_v7() })).await;
    assert_invalid_fields(&reply, &["owner_id"]);
    status("running").await;
    let body = json!({ "owner_id": next.id });
    let reply = admin_patch(fleet, server, body.clone()).await;
    assert_problem(&reply, 409, "conflict");
    status("complete").await;
    assert_status(&admin_patch(fleet, server, body).await, 200);
    let changed = Instant::now();

    assert_eq!(console.closed().await, Some(1008));
    assert!(changed.elapsed() < WITHIN, "{:?}", changed.elapsed());
    let renewed = world.node.renew(&credential, &of_server).await;
    assert!(!renewed.allowed, "{renewed:?}");
    assert_eq!(fleet.count("sftp_credentials").await, 0);
    assert_eq!(fleet.count("server_members").await, 0);
    let storage: Option<Uuid> =
        sqlx::query_scalar("SELECT backup_storage_id FROM servers WHERE id = $1")
            .bind(server)
            .fetch_one(&fleet.pool)
            .await
            .expect("the server");
    assert_eq!(storage, None);
    let reply = fleet.get(owner, &format!("/servers/{server}")).await;
    assert_problem(&reply, 404, "not_found");
    assert_status(&fleet.get(&next, &format!("/servers/{server}")).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn suspending_stops_the_server_and_closes_what_is_open(pool: PgPool) {
    let world = filenode::World::new(&pool).await;
    let (fleet, server, owner) = (&world.fleet, world.server, &world.owner);
    let web = socket::listen(fleet).await;
    let (credential, of_server) = sftp_session(&world, owner).await;
    let mut console = web.open(server, owner).await;
    console.of_type("state").await;

    suspend(fleet, server, "suspend").await;
    let suspended = Instant::now();

    assert_eq!(console.closed().await, Some(1008));
    assert!(suspended.elapsed() < WITHIN, "{:?}", suspended.elapsed());
    let renewed = world.node.renew(&credential, &of_server).await;
    assert!(!renewed.allowed, "{renewed:?}");
    world
        .node
        .until("a stop", |seen| {
            seen.commands
                .iter()
                .any(|c| kind(c) == "stop")
                .then_some(())
        })
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nothing_starts_a_suspended_server(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    // A crash after which the node plans a restart of its own, which a stop calls off.
    node.crash_and_wait_to_restart(server).await;
    fleet.server_state(server, "crashed").await;

    suspend(&fleet, server, "suspend").await;
    node.wait_for(server, "stop", 1).await;
    suspend(&fleet, server, "suspend").await;
    let reply = fleet.power(&owner, server, "start").await;
    assert_problem(&reply, 403, "forbidden");

    // The node restarted it by itself after all, so it is stopped again.
    node.report(server, State::Starting).await;
    node.wait_for(server, "stop", 2).await;
    node.report(server, State::Offline).await;
    fleet.server_state(server, "offline").await;
    settle().await;

    // Running again when the node connects anew: stopped. Off: left off.
    let id = node.id;
    drop(node);
    let running = vec![(server, State::Running)];
    let node = FakeNode::connect(fleet.state.hub.clone(), id, running).await;
    node.wait_for(server, "stop", 1).await;
    drop(node);
    let off = vec![(server, State::Offline)];
    let node = FakeNode::connect(fleet.state.hub.clone(), id, off).await;
    node.wait_for(server, "apply", 1).await;
    settle().await;
    assert!(
        !node.kinds(server).contains(&"start"),
        "{:?}",
        node.kinds(server)
    );

    suspend(&fleet, server, "unsuspend").await;
    settle().await;
    assert!(
        !node.kinds(server).contains(&"start"),
        "{:?}",
        node.kinds(server)
    );
    assert_eq!(
        fleet.read(&format!("/servers/{server}")).await["suspended"],
        false
    );
}
