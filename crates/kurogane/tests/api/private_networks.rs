//! Private networks, from `docs/api/private-networks.md`.

use axum::http::Method;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{PrivateNetworkState, ServerStatus};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{fleet::*, people::*, support::*};

const NETWORKS: &str = "/private-networks";

/// As the node's hello would have.
async fn knows(fleet: &Fleet, node: Uuid, private_networks: bool) {
    sqlx::query("UPDATE nodes SET private_networks = $2 WHERE id = $1")
        .bind(node)
        .bind(private_networks)
        .execute(&fleet.pool)
        .await
        .expect("set what the node knows");
}

struct World {
    fleet: Fleet,
    node: FakeNode,
    owner: User,
    server: Uuid,
}

impl World {
    async fn new(pool: &PgPool) -> Self {
        let fleet = Fleet::start(pool).await;
        require(&fleet, "nobody").await;
        let node = fleet.node("london-01").await;
        knows(&fleet, node.id, true).await;
        let server = fleet.offline(&node, "lobby").await.server;
        let owner = fleet.user("owner").await;
        fleet.set_owner(server, &owner).await;
        Self {
            fleet,
            node,
            owner,
            server,
        }
    }

    /// Another offline server of this user on the node.
    async fn another(&self, name: &str, owner: &User) -> Uuid {
        let server = self.fleet.offline(&self.node, name).await.server;
        self.fleet.set_owner(server, owner).await;
        server
    }

    async fn create(&self, user: &User, name: &str) -> Reply {
        let body = json!({ "name": name, "node_id": self.node.id });
        self.fleet.post(user, NETWORKS, &body).await
    }

    async fn network(&self, user: &User, name: &str) -> Uuid {
        let reply = self.create(user, name).await;
        uuid(&assert_status(&reply, 201).json()["id"])
    }

    async fn join(&self, user: &User, network: Uuid, server: Uuid, alias: &str) -> Reply {
        let path = format!("{NETWORKS}/{network}/servers/{server}");
        put(&self.fleet, user, &path, &json!({ "alias": alias })).await
    }

    async fn leave(&self, user: &User, network: Uuid, server: Uuid) -> Reply {
        delete(
            &self.fleet,
            user,
            &format!("{NETWORKS}/{network}/servers/{server}"),
        )
        .await
    }

    async fn list(&self, user: &User) -> Vec<Value> {
        let reply = self.fleet.get(user, NETWORKS).await;
        let list = assert_status(&reply, 200).json();
        list.as_array().expect("a list").clone()
    }

    async fn applied(&self) -> Value {
        self.list(&self.owner).await[0]["servers"][0]["applied"].clone()
    }

    async fn says(&self, network: Uuid, alias: &str, applied: bool) {
        let status = ServerStatus {
            private_network: Some(PrivateNetworkState {
                network_id: network.to_string(),
                alias: alias.to_owned(),
                applied,
            }),
            ..FakeNode::status(self.server, State::Offline)
        };
        self.node
            .report_status(self.server, State::Offline, status)
            .await;
    }
}

fn of(network: &Uuid, alias: &str) -> impl Fn(&kurogane_proto::v1::ServerSpec) -> bool {
    let wanted = (network.to_string(), alias.to_owned());
    move |spec| {
        spec.private_network
            .as_ref()
            .is_some_and(|p| (p.network_id.clone(), p.alias.clone()) == wanted)
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_server_joins_is_reported_and_leaves(pool: PgPool) {
    let w = World::new(&pool).await;
    let network = w.network(&w.owner, " proxy ").await;

    let reply = w.join(&w.owner, network, w.server, "lobby").await;
    let body = assert_status(&reply, 200).json();
    assert_eq!(body["name"], "proxy");
    assert_eq!(body["owner"]["username"], "owner");
    assert_eq!(body["node"]["name"], "london-01");
    assert_eq!(body["servers"][0]["alias"], "lobby");
    assert_eq!(body["servers"][0]["name"], "lobby");
    assert!(body["servers"][0]["port"].as_u64().is_some_and(|p| p > 0));
    assert_eq!(body["servers"][0]["applied"], Value::Null);
    w.node
        .wait_for_spec(w.server, "the network", of(&network, "lobby"))
        .await;

    // Only what the node says of the network and alias that are stored counts.
    w.says(Uuid::now_v7(), "lobby", true).await;
    w.says(network, "lobby", true).await;
    w.fleet
        .until(NETWORKS, "applied", |list| {
            list[0]["servers"][0]["applied"] == true
        })
        .await;
    assert_status(&w.join(&w.owner, network, w.server, "hub").await, 200);
    assert_eq!(w.applied().await, Value::Null);
    w.node
        .wait_for_spec(w.server, "the new alias", of(&network, "hub"))
        .await;
    w.says(network, "lobby", true).await;
    w.says(network, "hub", false).await;
    w.fleet
        .until(NETWORKS, "not applied", |list| {
            list[0]["servers"][0]["applied"] == false
        })
        .await;

    // Nothing is applied while the node is away, or once its daemon is an old one.
    w.says(network, "hub", true).await;
    w.fleet
        .until(NETWORKS, "applied", |list| {
            list[0]["servers"][0]["applied"] == true
        })
        .await;
    knows(&w.fleet, w.node.id, false).await;
    assert_eq!(w.applied().await, false);
    knows(&w.fleet, w.node.id, true).await;
    w.fleet.state.hub.disconnect(w.node.id).await;
    assert_eq!(w.applied().await, false);

    // Leaving is stored also then, and is what the node is told when it is back.
    assert_status(&w.leave(&w.owner, network, w.server).await, 204);
    assert_problem(
        &w.leave(&w.owner, network, w.server).await,
        404,
        "not_found",
    );
    assert_eq!(w.list(&w.owner).await[0]["servers"], json!([]));

    assert_eq!(audited(&pool_of(&w), "private_network.join").await.len(), 2);
    assert_eq!(
        audited(&pool_of(&w), "private_network.leave").await.len(),
        1
    );
}

fn pool_of(w: &World) -> PgPool {
    w.fleet.pool.clone()
}

#[sqlx::test(migrations = "../../migrations")]
async fn leaving_reaches_the_node(pool: PgPool) {
    let w = World::new(&pool).await;
    let network = w.network(&w.owner, "proxy").await;
    assert_status(&w.join(&w.owner, network, w.server, "lobby").await, 200);
    w.node
        .wait_for_spec(w.server, "the network", of(&network, "lobby"))
        .await;
    assert_status(&w.leave(&w.owner, network, w.server).await, 204);
    w.node
        .wait_for_spec(w.server, "no network", |s| s.private_network.is_none())
        .await;

    // So does removing the network.
    assert_status(&w.join(&w.owner, network, w.server, "lobby").await, 200);
    w.node
        .wait_for_spec(w.server, "the network", of(&network, "lobby"))
        .await;
    let path = format!("{NETWORKS}/{network}");
    assert_status(&delete(&w.fleet, &w.owner, &path).await, 204);
    w.node
        .wait_for_spec(w.server, "no network", |s| s.private_network.is_none())
        .await;
    assert!(w.list(&w.owner).await.is_empty());
    assert_eq!(
        audited(&pool_of(&w), "private_network.delete").await.len(),
        1
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_the_owner_and_admins_reach_a_network(pool: PgPool) {
    let w = World::new(&pool).await;
    let network = w.network(&w.owner, "proxy").await;
    assert_status(&w.join(&w.owner, network, w.server, "lobby").await, 200);
    let member = w.fleet.user("member").await;
    w.fleet
        .share(w.server, &member, &["network.read", "network.write"])
        .await;
    let stranger = w.fleet.user("stranger").await;
    let path = format!("{NETWORKS}/{network}");
    let name = json!({ "name": "mine" });

    for other in [&member, &stranger] {
        assert!(w.list(other).await.is_empty());
        assert_problem(
            &patch(&w.fleet, other, &path, &name).await,
            404,
            "not_found",
        );
        assert_problem(&delete(&w.fleet, other, &path).await, 404, "not_found");
        let join = w.join(other, network, w.server, "mine").await;
        assert_problem(&join, 404, "not_found");
        let leave = w.leave(other, network, w.server).await;
        assert_problem(&leave, 404, "not_found");
        // Nor a network on a node where they have no server.
        assert_invalid_fields(&w.create(other, "mine").await, &["node_id"]);
    }

    let admin = &w.fleet.admin;
    assert_eq!(w.list(admin).await.len(), 1);
    assert_status(&patch(&w.fleet, admin, &path, &name).await, 200);
    let body = json!({ "name": "x", "node_id": w.node.id, "owner_id": admin.id });
    assert_problem(
        &w.fleet.post(&w.owner, NETWORKS, &body).await,
        403,
        "forbidden",
    );
    let body = json!({ "name": "x", "node_id": w.node.id, "owner_id": stranger.id });
    let reply = w.fleet.post(admin, NETWORKS, &body).await;
    assert_eq!(
        assert_status(&reply, 201).json()["owner"]["username"],
        "stranger"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_key_needs_the_permission_and_to_reach_every_server(pool: PgPool) {
    let w = World::new(&pool).await;
    let second = w.another("survival", &w.owner).await;
    let network = w.network(&w.owner, "proxy").await;
    assert_status(&w.join(&w.owner, network, w.server, "lobby").await, 200);
    let send = async |method: Method, path: &str, key: &Key, body: Option<Value>| {
        let mut call = keyed(method, path, &key.key);
        if let Some(body) = body {
            call = call.json(&body);
        }
        w.fleet.panel.send(call).await
    };

    let without = make_key(&w.fleet, &w.owner, &key_body(&["network.read"])).await;
    let reply = send(Method::GET, NETWORKS, &without, None).await;
    assert_problem(&reply, 403, "forbidden");

    let full = make_key(&w.fleet, &w.owner, &key_body(&["network.write"])).await;
    let reply = send(Method::GET, NETWORKS, &full, None).await;
    assert_eq!(
        assert_status(&reply, 200).json().as_array().map(Vec::len),
        Some(1)
    );

    let mut body = key_body(&["network.write"]);
    body["server_ids"] = json!([w.server]);
    let limited = make_key(&w.fleet, &w.owner, &body).await;
    // Every server in it is one of the key's.
    let reply = send(Method::GET, NETWORKS, &limited, None).await;
    assert_eq!(
        assert_status(&reply, 200).json().as_array().map(Vec::len),
        Some(1)
    );
    let new = json!({ "name": "other", "node_id": w.node.id });
    let reply = send(Method::POST, NETWORKS, &limited, Some(new)).await;
    assert_problem(&reply, 403, "forbidden");
    let beyond = format!("{NETWORKS}/{network}/servers/{second}");
    let alias = Some(json!({ "alias": "smp" }));
    let reply = send(Method::PUT, &beyond, &limited, alias).await;
    assert_invalid_fields(&reply, &["server"]);

    assert_status(&w.join(&w.owner, network, second, "smp").await, 200);
    let reply = send(Method::GET, NETWORKS, &limited, None).await;
    assert_eq!(assert_status(&reply, 200).json(), json!([]));
    let one = format!("{NETWORKS}/{network}");
    let reply = send(Method::DELETE, &one, &limited, None).await;
    assert_problem(&reply, 404, "not_found");
    assert_eq!(w.fleet.count("private_network_members").await, 2);

    // An empty one is out of reach of an admin's limited key, and not of its owner's.
    let empty = w.network(&w.owner, "empty").await;
    let one = format!("{NETWORKS}/{empty}");
    body["admin"] = json!(true);
    let admins = make_key(&w.fleet, &w.fleet.admin, &body).await;
    let reply = send(Method::GET, NETWORKS, &admins, None).await;
    assert_eq!(assert_status(&reply, 200).json(), json!([]));
    let reply = send(Method::DELETE, &one, &admins, None).await;
    assert_problem(&reply, 404, "not_found");
    let reply = send(Method::DELETE, &one, &limited, None).await;
    assert_status(&reply, 204);
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_the_owners_servers_on_its_node_join_and_names_are_checked(pool: PgPool) {
    let w = World::new(&pool).await;
    let network = w.network(&w.owner, "proxy").await;
    let admin = &w.fleet.admin;

    // Another owner's server, one on another node, and one that is not there.
    let theirs = w.fleet.offline(&w.node, "theirs").await.server;
    let paris = w.fleet.node("paris-01").await;
    knows(&w.fleet, paris.id, true).await;
    let far = w.fleet.offline(&paris, "far").await.server;
    w.fleet.set_owner(far, &w.owner).await;
    for server in [theirs, far, Uuid::now_v7()] {
        for user in [&w.owner, admin] {
            let reply = w.join(user, network, server, "a").await;
            assert_invalid_fields(&reply, &["server"]);
        }
    }

    for alias in ["", "-a", "a-", "Lobby", "a.b", "localhost", &"a".repeat(33)] {
        let reply = w.join(&w.owner, network, w.server, alias).await;
        assert_invalid_fields(&reply, &["alias"]);
    }
    for name in ["", "   ", "a\nb", "a\u{200b}b", &"n".repeat(65)] {
        assert_invalid_fields(&w.create(&w.owner, name).await, &["name"]);
    }
    assert_problem(&w.create(&w.owner, "PROXY").await, 409, "name_taken");

    let second = w.another("survival", &w.owner).await;
    assert_status(&w.join(&w.owner, network, w.server, "lobby").await, 200);
    let reply = w.join(&w.owner, network, second, "lobby").await;
    assert_problem(&reply, 409, "name_taken");
    let other = w.network(&w.owner, "second").await;
    let reply = w.join(&w.owner, other, w.server, "lobby").await;
    assert_problem(&reply, 409, "conflict");
    let path = format!("{NETWORKS}/{other}");
    let renamed = patch(&w.fleet, &w.owner, &path, &json!({ "name": "Proxy" })).await;
    assert_problem(&renamed, 409, "name_taken");
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_owner_has_ten_networks_and_a_network_twenty_servers(pool: PgPool) {
    let w = World::new(&pool).await;
    let network = w.network(&w.owner, "n0").await;
    for at in 1..10 {
        w.network(&w.owner, &format!("n{at}")).await;
    }
    assert_problem(&w.create(&w.owner, "n10").await, 409, "conflict");

    // Members of rows alone: what matters is how many the network has.
    for at in 0..19 {
        sqlx::query(
            "WITH new AS (\
                 INSERT INTO servers \
                 SELECT (jsonb_populate_record(s, jsonb_build_object(\
                            'id', gen_random_uuid(), 'name', $2::text))).* \
                 FROM servers s WHERE id = $1 RETURNING id) \
             INSERT INTO private_network_members (server_id, network_id, alias) \
             SELECT id, $3, $2 FROM new",
        )
        .bind(w.server)
        .bind(format!("s{at}"))
        .bind(network)
        .execute(&w.fleet.pool)
        .await
        .expect("a member");
    }
    assert_status(&w.join(&w.owner, network, w.server, "lobby").await, 200);
    let second = w.another("survival", &w.owner).await;
    let reply = w.join(&w.owner, network, second, "smp").await;
    assert_problem(&reply, 409, "conflict");
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_new_owner_takes_the_server_out_and_a_move_is_refused(pool: PgPool) {
    let w = World::new(&pool).await;
    let network = w.network(&w.owner, "proxy").await;
    assert_status(&w.join(&w.owner, network, w.server, "lobby").await, 200);
    w.node
        .wait_for_spec(w.server, "the network", of(&network, "lobby"))
        .await;
    let admin = &w.fleet.admin;

    let paris = w.fleet.node("paris-01").await;
    let path = format!("/servers/{}/move", w.server);
    let reply = w
        .fleet
        .post(admin, &path, &json!({ "node_id": paris.id }))
        .await;
    assert_problem(&reply, 409, "conflict");
    assert!(
        reply.json()["detail"]
            .as_str()
            .is_some_and(|d| d.contains("private network")),
        "{reply:?}"
    );

    let new = w.fleet.user("new-owner").await;
    let path = format!("/admin/servers/{}", w.server);
    let reply = patch(&w.fleet, admin, &path, &json!({ "owner_id": new.id })).await;
    assert_status(&reply, 200);
    assert_eq!(w.fleet.count("private_network_members").await, 0);
    w.node
        .wait_for_spec(w.server, "no network", |s| s.private_network.is_none())
        .await;
    assert_eq!(
        audited(&pool_of(&w), "private_network.leave").await.len(),
        1
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_new_owner_takes_the_server_out_when_its_node_is_back(pool: PgPool) {
    let w = World::new(&pool).await;
    let network = w.network(&w.owner, "proxy").await;
    assert_status(&w.join(&w.owner, network, w.server, "lobby").await, 200);
    w.node
        .wait_for_spec(w.server, "the network", of(&network, "lobby"))
        .await;
    let hub = w.fleet.state.hub.clone();
    hub.disconnect(w.node.id).await;

    let new = w.fleet.user("new-owner").await;
    let path = format!("/admin/servers/{}", w.server);
    let body = json!({ "owner_id": new.id });
    let reply = patch(&w.fleet, &w.fleet.admin, &path, &body).await;
    assert_status(&reply, 200);
    assert_eq!(w.fleet.count("private_network_members").await, 0);

    // It still holds the settings with the network, and is sent those without it.
    let back = FakeNode::connect(hub, w.node.id, vec![(w.server, State::Offline)]).await;
    back.wait_for_spec(w.server, "no network", |s| s.private_network.is_none())
        .await;
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_server_that_is_deleted_leaves(pool: PgPool) {
    let w = World::new(&pool).await;
    let network = w.network(&w.owner, "proxy").await;
    assert_status(&w.join(&w.owner, network, w.server, "lobby").await, 200);
    // Only an admin deletes a server.
    let admin = &w.fleet.admin;
    let reply = w.fleet.delete_server(admin, w.server, "lobby").await;
    assert_status(&reply, 202);
    w.fleet
        .until(NETWORKS, "no servers", |list| {
            list[0]["servers"] == json!([])
        })
        .await;
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_old_daemon_is_not_taken_to_know_them(pool: PgPool) {
    let w = World::new(&pool).await;
    let network = w.network(&w.owner, "proxy").await;
    knows(&w.fleet, w.node.id, false).await;
    assert_eq!(w.list(&w.owner).await[0]["node"]["needs_update"], true);
    for reply in [
        w.create(&w.owner, "second").await,
        w.join(&w.owner, network, w.server, "lobby").await,
    ] {
        assert_problem(&reply, 409, "conflict");
        assert!(
            reply.json()["detail"]
                .as_str()
                .is_some_and(|d| d.contains("Update Akagane")),
            "{reply:?}"
        );
    }
    assert_eq!(w.fleet.count("private_network_members").await, 0);
}
