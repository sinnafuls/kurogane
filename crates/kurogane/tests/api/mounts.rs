//! Mounts, from `docs/api/network.md`.

use kurogane_db::PgPool;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    filenode::{self, *},
    fleet::*,
    people::*,
    support::*,
};

const MOUNTS: &str = "/admin/mounts";

/// As the node's hello would have.
async fn reported(fleet: &Fleet, node: Uuid, directories: &[&str]) {
    sqlx::query("UPDATE nodes SET mounts = $2 WHERE id = $1")
        .bind(node)
        .bind(directories)
        .execute(&fleet.pool)
        .await
        .expect("set the list");
}

struct World {
    fleet: Fleet,
    node: FakeNode,
    server: Uuid,
}

async fn world(pool: &PgPool) -> World {
    let fleet = Fleet::start(pool).await;
    let node = fleet.node("london-01").await;
    reported(&fleet, node.id, &["/srv/maps", "/srv/mods"]).await;
    let server = fleet.offline(&node, "smp").await.server;
    World {
        fleet,
        node,
        server,
    }
}

fn mount(name: &str, source: &str, target: &str, nodes: &[Uuid]) -> Value {
    json!({ "name": name, "source": source, "target": target, "node_ids": nodes })
}

impl World {
    async fn create(&self, body: &Value) -> Reply {
        self.fleet.post(&self.fleet.admin, MOUNTS, body).await
    }

    async fn made(&self, name: &str, source: &str, target: &str) -> Uuid {
        let body = mount(name, source, target, &[self.node.id]);
        uuid(&assert_status(&self.create(&body).await, 201).json()["id"])
    }

    async fn change(&self, id: Uuid, body: Value) -> Reply {
        let path = format!("{MOUNTS}/{id}");
        patch(&self.fleet, &self.fleet.admin, &path, &body).await
    }

    async fn assign(&self, ids: &[Uuid]) -> Reply {
        let path = format!("/admin/servers/{}/mounts", self.server);
        let body = json!({ "mount_ids": ids });
        put(&self.fleet, &self.fleet.admin, &path, &body).await
    }

    async fn remove(&self, id: Uuid) -> Reply {
        let path = format!("{MOUNTS}/{id}");
        delete(&self.fleet, &self.fleet.admin, &path).await
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_source_must_be_one_that_each_node_reported(pool: PgPool) {
    let world = world(&pool).await;
    let id = world.node.id;
    let never = uuid(&world.fleet.new_node("spare").await["node"]["id"]);
    for body in [
        mount("a", "/srv/other", "/data", &[id]),
        mount("a", "/srv/maps/inside", "/data", &[id]),
        mount("a", "/srv/maps", "/data", &[id, never]),
        mount("a", "/srv/maps", "/data", &[Uuid::now_v7()]),
    ] {
        assert_invalid_fields(&world.create(&body).await, &["node_ids"]);
    }
    for source in ["srv/maps", "/srv/maps/", "/srv/../etc", "/"] {
        let body = mount("a", source, "/data", &[id]);
        assert_invalid_fields(&world.create(&body).await, &["source"]);
    }
    for target in ["/etc", "/data/", "/a//b", "/a/../b", "/home", "data"] {
        let body = mount("a", "/srv/maps", target, &[id]);
        assert_invalid_fields(&world.create(&body).await, &["target"]);
    }

    let body = mount("Maps", "/srv/maps", "/etcetera", &[id, id]);
    let made = assert_status(&world.create(&body).await, 201).json();
    assert_eq!(made["read_only"], true);
    assert_eq!(made["node_ids"], json!([id]));
    let body = mount("maps", "/srv/mods", "/data", &[id]);
    assert_problem(&world.create(&body).await, 409, "name_taken");
    let one = uuid(&made["id"]);
    let reply = world.change(one, json!({ "source": "/srv/other" })).await;
    assert_invalid_fields(&reply, &["node_ids"]);

    // What the node no longer lists can still be renamed, but not put on a node anew.
    reported(&world.fleet, id, &[]).await;
    assert_status(&world.change(one, json!({ "name": "Old maps" })).await, 200);
    assert_status(&world.change(one, json!({ "node_ids": [] })).await, 200);
    let reply = world.change(one, json!({ "node_ids": [id] })).await;
    assert_invalid_fields(&reply, &["node_ids"]);
    assert_eq!(world.fleet.read(MOUNTS).await[0]["name"], "Old maps");

    let owner = world.fleet.user("owner").await;
    assert_problem(&world.fleet.get(&owner, MOUNTS).await, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_has_mounts_that_do_not_overlap_and_holds_them(pool: PgPool) {
    let world = world(&pool).await;
    let maps = world.made("maps", "/srv/maps", "/data/maps").await;
    let mods = world.made("mods", "/srv/mods", "/data/mods").await;
    let above = world.made("above", "/srv/mods", "/data").await;
    let same = world.made("same", "/srv/mods", "/data/maps").await;
    let elsewhere = {
        let body = mount("elsewhere", "/srv/maps", "/e", &[]);
        uuid(&assert_status(&world.create(&body).await, 201).json()["id"])
    };

    for ids in [
        vec![maps, above],
        vec![maps, same],
        vec![elsewhere],
        vec![Uuid::now_v7()],
        (0..11).map(|_| Uuid::now_v7()).collect(),
    ] {
        assert_invalid_fields(&world.assign(&ids).await, &["mount_ids"]);
    }
    let reply = world.assign(&[mods, maps, maps]).await;
    let had = assert_status(&reply, 200).json();
    assert_eq!(had.as_array().expect("a list").len(), 2, "{had}");
    let path = format!("/admin/servers/{}/mounts", world.server);
    assert_eq!(world.fleet.read(&path).await, had);
    let spec = world
        .node
        .wait_for_spec(world.server, "two mounts", |spec| spec.mounts.len() == 2)
        .await;
    assert_eq!(spec.mounts[0].source, "/srv/maps");
    assert_eq!(spec.mounts[0].target, "/data/maps");
    assert!(spec.mounts[0].read_only);

    assert_problem(&world.remove(maps).await, 409, "mount_in_use");
    let reply = world.change(maps, json!({ "node_ids": [] })).await;
    assert_problem(&reply, 409, "mount_in_use");
    let reply = world
        .change(maps, json!({ "target": "/data/mods/in" }))
        .await;
    assert_invalid_fields(&reply, &["target"]);
    let body = json!({ "target": "/shared", "read_only": false });
    assert_status(&world.change(maps, body).await, 200);
    world
        .node
        .wait_for_spec(world.server, "the new target", |spec| {
            spec.mounts
                .iter()
                .any(|m| m.target == "/shared" && !m.read_only)
        })
        .await;

    assert_status(&world.assign(&[]).await, 200);
    world
        .node
        .wait_for_spec(world.server, "no mounts", |spec| spec.mounts.is_empty())
        .await;
    assert_status(&world.remove(maps).await, 204);
    assert_problem(&world.remove(maps).await, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_list_a_node_reports_is_kept(pool: PgPool) {
    let world = filenode::World::new(&pool).await;
    let mut said = hello();
    said.mounts = vec!["/srv/maps".into(), "not/absolute".into()];
    let _node = world.node.reconnect(said).await;

    world
        .fleet
        .until("/admin/nodes", "the node's directories", |page| {
            page["items"][0]["mounts"] == json!(["/srv/maps"])
        })
        .await;
}
