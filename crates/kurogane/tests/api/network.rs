//! The ports of a server, from `docs/api/network.md`.

use futures_util::future::join_all;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{fleet::*, people::*, support::*};

struct World {
    fleet: Fleet,
    node: FakeNode,
    server: Uuid,
    owner: User,
}

async fn world(pool: &PgPool) -> World {
    let fleet = Fleet::start(pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.offline(&node, "smp").await.server;
    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    World {
        fleet,
        node,
        server,
        owner,
    }
}

impl World {
    fn ports(&self) -> String {
        format!("/servers/{}/ports", self.server)
    }

    fn port(&self, id: &Value) -> String {
        format!("{}/{}", self.ports(), uuid(id))
    }

    async fn add(&self, user: &User, body: Value) -> Reply {
        self.fleet.post(user, &self.ports(), &body).await
    }

    async fn limit(&self, limit: i64) {
        let path = format!("/servers/{}/network-settings", self.server);
        let body = json!({ "limit": limit });
        let reply = patch(&self.fleet, &self.fleet.admin, &path, &body).await;
        assert_eq!(assert_status(&reply, 200).json(), body);
    }

    async fn numbers(&self) -> Vec<i64> {
        self.fleet.read(&self.ports()).await["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|port| port["port"].as_i64().expect("a number"))
            .collect()
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn people_add_up_to_the_limit_and_admins_past_it(pool: PgPool) {
    let world = world(&pool).await;
    let (fleet, owner, admin) = (&world.fleet, &world.owner, &world.fleet.admin);
    let listed = fleet.read(&world.ports()).await;
    assert_eq!(
        (&listed["limit"], &listed["available"]),
        (&json!(0), &json!(true))
    );
    assert_eq!(listed["items"][0]["primary"], true);
    assert_eq!(listed["items"][0]["port"], FIRST_PORT);

    assert_problem(&world.add(owner, json!({})).await, 409, "port_limit");
    let reply = world.add(owner, json!({ "port": FIRST_PORT + 3 })).await;
    assert_problem(&reply, 403, "forbidden");

    let wanted = json!({ "port": FIRST_PORT + 3, "note": "  voice " });
    let reply = world.add(admin, wanted.clone()).await;
    let added = assert_status(&reply, 201).json();
    assert_eq!(added["note"], "voice");
    assert_eq!(added["primary"], false);
    assert_problem(&world.add(admin, wanted).await, 409, "port_taken");
    for port in [80, 40_000] {
        let reply = world.add(admin, json!({ "port": port })).await;
        assert_invalid_fields(&reply, &["port"]);
    }
    for note in ["a".repeat(65), "a\nb".to_owned()] {
        let reply = world.add(admin, json!({ "note": note })).await;
        assert_invalid_fields(&reply, &["note"]);
    }

    let path = format!("/servers/{}/network-settings", world.server);
    for limit in [-1, 101] {
        let reply = patch(fleet, admin, &path, &json!({ "limit": limit })).await;
        assert_invalid_fields(&reply, &["limit"]);
    }
    let reply = patch(fleet, owner, &path, &json!({ "limit": 5 })).await;
    assert_problem(&reply, 403, "forbidden");

    // The one the admin added counts, so there is room for one more.
    world.limit(2).await;
    assert_status(&world.add(owner, json!({})).await, 201);
    assert_problem(&world.add(owner, json!({})).await, 409, "port_limit");
    assert_eq!(
        world.numbers().await,
        [25640, 25641, 25643],
        "the lowest free one"
    );
    let held: Vec<(i64, String)> = [25640, 25641, 25643]
        .into_iter()
        .flat_map(|port| [(port, "tcp".to_owned()), (port, "udp".to_owned())])
        .collect();
    assert_eq!(fleet.ports_of(world.node.id, world.server).await, held);
    // The node hears of both protocols of every port, the primary one first.
    let spec = world
        .node
        .wait_for_spec(world.server, "three ports", |spec| spec.ports.len() == 6)
        .await;
    assert_eq!(spec.ports[0].port, u32::from(FIRST_PORT));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_at_once_neither_pass_the_limit_nor_get_the_same_port(pool: PgPool) {
    let world = world(&pool).await;
    let other = world.fleet.offline(&world.node, "other").await.server;
    world.limit(3).await;
    let others = format!("/servers/{other}/ports");

    let mine = join_all((0..6).map(|_| world.add(&world.owner, json!({}))));
    let theirs = join_all((0..3).map(|_| async {
        world
            .fleet
            .post(&world.fleet.admin, &others, &json!({}))
            .await
    }));
    let (mine, theirs) = tokio::join!(mine, theirs);

    let made = mine.iter().filter(|reply| reply.status == 201).count();
    assert_eq!(made, 3, "{mine:?}");
    let mut numbers: Vec<i64> = mine
        .iter()
        .chain(&theirs)
        .filter(|reply| reply.status == 201)
        .map(|reply| reply.json()["port"].as_i64().expect("a number"))
        .collect();
    assert_eq!(numbers.len(), 6, "{theirs:?}");
    numbers.sort_unstable();
    numbers.dedup();
    assert_eq!(numbers.len(), 6, "a port was given twice");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_port_is_changed_made_primary_and_removed(pool: PgPool) {
    let world = world(&pool).await;
    let (fleet, admin) = (&world.fleet, &world.fleet.admin);
    let first = fleet.read(&world.ports()).await["items"][0]["id"].clone();
    let reply = world.add(admin, json!({})).await;
    let second = assert_status(&reply, 201).json()["id"].clone();

    let reply = patch(
        fleet,
        admin,
        &world.port(&second),
        &json!({ "primary": false }),
    )
    .await;
    assert_invalid_fields(&reply, &["primary"]);
    let reply = delete(fleet, admin, &world.port(&first)).await;
    assert_problem(&reply, 409, "conflict");

    let body = json!({ "primary": true, "note": "game" });
    let reply = patch(fleet, admin, &world.port(&second), &body).await;
    assert_eq!(assert_status(&reply, 200).json()["primary"], true);
    assert_eq!(world.numbers().await, [25641, 25640]);
    let server = fleet.read(&format!("/servers/{}", world.server)).await;
    assert_eq!(server["address"], "203.0.113.10:25641");
    world
        .node
        .wait_for_spec(world.server, "the new primary port", |spec| {
            spec.ports.first().is_some_and(|port| port.port == 25641)
        })
        .await;

    assert_status(&delete(fleet, admin, &world.port(&first)).await, 204);
    assert_eq!(world.numbers().await, [25641]);
    assert_eq!(fleet.ports_of(world.node.id, world.server).await.len(), 2);
    let reply = delete(fleet, admin, &world.port(&first)).await;
    assert_problem(&reply, 404, "not_found");
    // Freed without its note.
    let note: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM allocations WHERE server_id IS NULL AND note <> ''",
    )
    .fetch_one(&fleet.pool)
    .await
    .expect("count");
    assert_eq!(note, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_held_port_is_not_free(pool: PgPool) {
    let world = world(&pool).await;
    // As a move would hold every port of the node but the server's own.
    sqlx::query(
        "UPDATE allocations SET move_id = (SELECT id FROM jobs LIMIT 1) WHERE server_id IS NULL",
    )
    .execute(&world.fleet.pool)
    .await
    .expect("hold the ports");

    let admin = &world.fleet.admin;
    assert_eq!(world.fleet.read(&world.ports()).await["available"], false);
    assert_problem(&world.add(admin, json!({})).await, 409, "conflict");
    let reply = world.add(admin, json!({ "port": FIRST_PORT + 1 })).await;
    assert_problem(&reply, 409, "port_taken");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nothing_changes_during_an_install_and_only_admins_touch_a_suspended_server(pool: PgPool) {
    let world = world(&pool).await;
    let (fleet, admin) = (&world.fleet, &world.fleet.admin);
    world.limit(5).await;
    fleet.suspend(world.server).await;
    let reply = world.add(&world.owner, json!({})).await;
    assert_problem(&reply, 403, "forbidden");
    assert_status(&world.add(admin, json!({})).await, 201);

    let new = fleet.installing(&world.node, "new").await.server;
    let path = format!("/servers/{new}/ports");
    let id = fleet.read(&path).await["items"][0]["id"].clone();
    let one = format!("{path}/{}", uuid(&id));
    assert_problem(&fleet.post(admin, &path, &json!({})).await, 409, "conflict");
    let reply = patch(fleet, admin, &one, &json!({ "note": "x" })).await;
    assert_problem(&reply, 409, "conflict");
    assert_problem(&delete(fleet, admin, &one).await, 409, "conflict");
}
