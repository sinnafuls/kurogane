//! Self-service servers and their budgets, from `docs/api/self-service.md`.

use axum::http::Method;
use kurogane_db::{
    PgPool,
    audit::{Actor, Note},
    servers,
};
use serde_json::{Value, json};
use uuid::Uuid;

use kurogane_core::{api::JobKind, lifecycle::State};

use crate::{
    changes,
    extensions::{approve, manifest, puppet, upload, zipped},
    fleet::*,
    migration::{Copying, Ptero},
    moves::Two,
    people::*,
    support::*,
    templates,
};

const EXTENSION: &str = "self-service";

/// A budget body that allows `servers` of 2 GiB, 2 cores and 10 GiB on `node`.
pub fn budget(node: Uuid, servers: i64) -> Value {
    json!({
        "servers": servers,
        "memory_bytes": gib(servers * 2),
        "cpu_percent": servers * 200,
        "disk_bytes": gib(servers * 10),
        "node_ids": [node],
        "group_ids": null,
        "root_installs": false,
        "may_delete": false,
    })
}

async fn give(fleet: &Fleet, user: &User, body: &Value) {
    let path = format!("/admin/users/{}/budget", user.id);
    assert_status(&put(fleet, &fleet.admin, &path, body).await, 200);
}

async fn make(fleet: &Fleet, user: &User, body: &Value) -> Reply {
    fleet.post(user, "/servers", body).await
}

fn made(reply: &Reply) -> Uuid {
    uuid(&assert_status(reply, 202).json()["server"]["id"])
}

async fn resize(fleet: &Fleet, user: &User, server: Uuid, body: Value) -> Reply {
    patch(fleet, user, &format!("/servers/{server}/limits"), &body).await
}

async fn change(fleet: &Fleet, server: Uuid, body: Value) -> Reply {
    patch(
        fleet,
        &fleet.admin,
        &format!("/admin/servers/{server}"),
        &body,
    )
    .await
}

fn gib(n: i64) -> i64 {
    n * GIB
}

fn limits(n: i64) -> Value {
    json!({ "memory_bytes": gib(n), "cpu_percent": 100, "disk_bytes": gib(1) })
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_budget_is_whole_and_never_read_as_no_limit(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let kim = fleet.user("kim").await;
    let path = format!("/admin/users/{}/budget", kim.id);
    let good = budget(node.id, 2);

    for field in ["servers", "memory_bytes", "cpu_percent", "disk_bytes"] {
        let mut without = good.clone();
        without.as_object_mut().expect("an object").remove(field);
        assert_invalid_fields(&put(&fleet, &fleet.admin, &path, &without).await, &[field]);
        for bad in [json!(-1), json!(1e40), json!(u64::MAX)] {
            let mut wrong = good.clone();
            wrong[field] = bad;
            assert_invalid_fields(&put(&fleet, &fleet.admin, &path, &wrong).await, &[field]);
        }
    }
    let mut null = good.clone();
    null["servers"] = Value::Null;
    assert_invalid_fields(&put(&fleet, &fleet.admin, &path, &null).await, &["servers"]);
    let mut many = good.clone();
    many["servers"] = json!(101);
    assert_invalid_fields(&put(&fleet, &fleet.admin, &path, &many).await, &["servers"]);
    let mut without = good.clone();
    without
        .as_object_mut()
        .expect("an object")
        .remove("group_ids");
    assert_invalid_fields(
        &put(&fleet, &fleet.admin, &path, &without).await,
        &["group_ids"],
    );
    for (field, bad) in [
        ("node_ids", json!([])),
        ("node_ids", json!([Uuid::nil()])),
        ("group_ids", json!([Uuid::nil()])),
    ] {
        let mut wrong = good.clone();
        wrong[field] = bad;
        assert_invalid_fields(&put(&fleet, &fleet.admin, &path, &wrong).await, &[field]);
    }
    assert_eq!(fleet.count("budgets").await, 0);

    // Not for admins, not for nobody, and only by an admin in person.
    let admin_path = format!("/admin/users/{}/budget", fleet.admin.id);
    let reply = put(&fleet, &fleet.admin, &admin_path, &good).await;
    assert_invalid_fields(&reply, &["user_id"]);
    let nobody = format!("/admin/users/{}/budget", Uuid::nil());
    assert_problem(
        &put(&fleet, &fleet.admin, &nobody, &good).await,
        404,
        "not_found",
    );
    assert_problem(&put(&fleet, &kim, &path, &good).await, 404, "not_found");
    let mut body = key_body(&["server.delete"]);
    body["admin"] = json!(true);
    let key = make_key(&fleet, &fleet.admin, &body).await;
    for (method, path) in [
        (Method::GET, "/admin/budgets".to_owned()),
        (Method::DELETE, path.clone()),
        (Method::GET, "/account/budget".to_owned()),
        (Method::GET, "/account/server-options".to_owned()),
    ] {
        let reply = fleet.panel.send(keyed(method, &path, &key.key)).await;
        assert_problem(&reply, 403, "forbidden");
    }

    let reply = put(&fleet, &fleet.admin, &path, &good).await;
    assert_eq!(assert_status(&reply, 200).json()["used"]["servers"], 0);
    let list = fleet.read("/admin/budgets").await;
    assert_eq!(list[0]["user"], json!({ "id": kim.id, "username": "kim" }));
    let mine = fleet.get(&kim, "/account/budget").await.json();
    assert_eq!(mine["budget"]["servers"], 2);
    assert_status(&delete(&fleet, &fleet.admin, &path).await, 204);
    assert_status(&delete(&fleet, &fleet.admin, &path).await, 204);
    let mine = fleet.get(&kim, "/account/budget").await.json();
    assert_eq!(mine["budget"], Value::Null);
}

#[sqlx::test(migrations = "../../migrations")]
async fn without_a_budget_there_is_nothing_to_make(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let kim = fleet.user("kim").await;
    let body = fleet.server_body(node.id, "mine").await;
    assert_problem(&make(&fleet, &kim, &body).await, 404, "not_found");
    let reply = fleet.get(&kim, "/account/server-options").await;
    assert_problem(&reply, 403, "forbidden");
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_person_makes_only_what_their_budget_offers(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let other = fleet.node("paris-01").await;
    let kim = fleet.user("kim").await;
    give(&fleet, &kim, &budget(node.id, 2)).await;
    let tiny = templates::add(&fleet, &templates::tiny()).await["template"]["id"].clone();
    let mut rooted = templates::tiny();
    rooted["name"] = json!("Rooted");
    rooted["install"]["root"] = json!(true);
    let rooted = templates::add(&fleet, &rooted).await["template"]["id"].clone();

    let options = fleet.get(&kim, "/account/server-options").await;
    let text = assert_status(&options, 200).text();
    for secret in [
        "hidden-default",
        "echo installed",
        "run --name",
        "Rooted",
        "SLOTS",
    ] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
    let options = options.json();
    assert_eq!(
        options["nodes"],
        json!([{ "id": node.id, "name": "london-01" }])
    );

    let body = json!({
        "name": "mine", "template_id": tiny, "node_id": node.id, "limits": limits(1),
        "variables": {},
    });
    let with = |field: &str, value: Value| {
        let mut body = body.clone();
        body[field] = value;
        body
    };
    // Someone else's choices look as if there were no such thing.
    let reply = make(&fleet, &kim, &with("node_id", json!(other.id))).await;
    assert_invalid_fields(&reply, &["node_id"]);
    let reply = make(&fleet, &kim, &with("template_id", rooted.clone())).await;
    assert_invalid_fields(&reply, &["template_id"]);
    assert_problem(
        &make(&fleet, &kim, &with("port", json!(FIRST_PORT))).await,
        403,
        "forbidden",
    );
    for name in ["SLOTS", "TOKEN", "NOPE"] {
        let reply = make(&fleet, &kim, &with("variables", json!({ name: "1" }))).await;
        assert_invalid_fields(&reply, &[&format!("variables.{name}")]);
    }
    assert_eq!(fleet.count("servers").await, 0);

    // A group they are not offered.
    let mut only = budget(node.id, 2);
    only["group_ids"] = json!([]);
    let lee = fleet.user("lee").await;
    give(&fleet, &lee, &only).await;
    let options = fleet.get(&lee, "/account/server-options").await.json();
    assert_eq!(options["groups"], json!([]));
    assert_invalid_fields(&make(&fleet, &lee, &body).await, &["template_id"]);

    // Someone else, as `kim` has asked often enough for this minute.
    let max = fleet.user("max").await;
    let mut root = budget(node.id, 2);
    root["root_installs"] = json!(true);
    give(&fleet, &max, &root).await;
    let server = made(&make(&fleet, &max, &with("template_id", rooted)).await);
    let owner: Uuid = sqlx::query_scalar("SELECT owner_id FROM servers WHERE id = $1")
        .bind(server)
        .fetch_one(&pool)
        .await
        .expect("the owner");
    assert_eq!(owner, max.id);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_repeat_makes_nothing_new_and_a_person_is_slowed(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let kim = fleet.user("kim").await;
    give(&fleet, &kim, &budget(node.id, 1)).await;
    let body = fleet.server_body(node.id, "mine").await;
    let keyed_create = || {
        let call = page(Method::POST, "/servers", Some(&kim))
            .header("idempotency-key", "once")
            .json(&body);
        fleet.panel.send(call)
    };
    let first = made(&keyed_create().await);
    // Also past the budget, and however often.
    for _ in 0..6 {
        assert_eq!(made(&keyed_create().await), first);
    }
    assert_eq!(fleet.count("servers").await, 1);
    for _ in 0..4 {
        assert_problem(&make(&fleet, &kim, &body).await, 409, "budget_full");
    }
    assert_rate_limited(&make(&fleet, &kim, &body).await);
}

#[sqlx::test(migrations = "../../migrations")]
async fn two_at_once_cannot_both_take_the_last_of_a_budget(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let kim = fleet.user("kim").await;
    give(&fleet, &kim, &budget(node.id, 4)).await;
    let mut two = budget(node.id, 4);
    two["memory_bytes"] = json!(gib(2));
    give(&fleet, &kim, &two).await;
    let mut body = fleet.server_body(node.id, "mine").await;
    body["limits"] = limits(1);
    let server = made(&make(&fleet, &kim, &body).await);

    // Held, so that both are under way before either can count.
    let hold = async |pool: &PgPool| {
        let mut tx = pool.begin().await.expect("a transaction");
        sqlx::query("SELECT 1 FROM budgets FOR UPDATE")
            .execute(&mut *tx)
            .await
            .expect("locked");
        tx
    };
    let release = async |tx: sqlx::Transaction<'static, sqlx::Postgres>| {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        tx.commit().await.expect("released");
    };

    // Create against resize: 1 GiB is left.
    let held = hold(&pool).await;
    let (create, resized, ()) = tokio::join!(
        make(&fleet, &kim, &body),
        resize(&fleet, &kim, server, json!({ "memory_bytes": gib(2) })),
        release(held),
    );
    let mut statuses = [create.status.as_u16(), resized.status.as_u16()];
    statuses.sort_unstable();
    assert!(
        statuses == [200, 409] || statuses == [202, 409],
        "{create:?} {resized:?}"
    );

    // Create against create.
    let lee = fleet.user("lee").await;
    give(&fleet, &lee, &budget(node.id, 1)).await;
    let held = hold(&pool).await;
    let (first, second, ()) = tokio::join!(
        make(&fleet, &lee, &body),
        make(&fleet, &lee, &body),
        release(held),
    );
    let mut statuses = [first.status.as_u16(), second.status.as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [202, 409], "{first:?} {second:?}");
    let used = fleet.get(&lee, "/account/budget").await.json()["used"]["servers"].clone();
    assert_eq!(used, 1);
}

/// A budget or an account changed while a server is being stored under it: the one storing holds
/// the budget and waits for the node, the other comes second, and neither is a deadlock.
#[sqlx::test(migrations = "../../migrations")]
async fn a_budget_or_account_changed_while_a_server_is_stored(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let body = fleet.server_body(node.id, "mine").await;
    // The account that owns a server by then cannot be deleted.
    for (name, method, expected) in [
        ("set", Method::PUT, 200),
        ("admin", Method::PATCH, 200),
        ("gone", Method::DELETE, 409),
    ] {
        let user = fleet.user(name).await;
        give(&fleet, &user, &budget(node.id, 2)).await;
        let mut held = pool.begin().await.expect("a transaction");
        sqlx::query("SELECT 1 FROM nodes FOR UPDATE")
            .execute(&mut *held)
            .await
            .expect("locked");
        let pause = || tokio::time::sleep(std::time::Duration::from_millis(500));
        let other = async {
            pause().await;
            let path = format!("/admin/users/{}", user.id);
            if method == Method::PUT {
                let path = format!("{path}/budget");
                put(&fleet, &fleet.admin, &path, &budget(node.id, 3)).await
            } else if method == Method::PATCH {
                patch(&fleet, &fleet.admin, &path, &json!({ "is_admin": true })).await
            } else {
                delete(&fleet, &fleet.admin, &path).await
            }
        };
        let release = async {
            pause().await;
            pause().await;
            held.commit().await.expect("released");
        };
        let (created, changed, ()) = tokio::join!(make(&fleet, &user, &body), other, release);
        made(&created);
        assert_status(&changed, expected);
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_server_leaves_its_network_only_when_its_new_owner_has_room(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    sqlx::query("UPDATE nodes SET private_networks = true WHERE id = $1")
        .bind(node.id)
        .execute(&pool)
        .await
        .expect("a daemon that knows them");
    let kim = fleet.user("kim").await;
    let server = fleet.offline(&node, "smp").await.server;
    let body = json!({ "name": "proxy", "node_id": node.id, "owner_id": fleet.admin.id });
    let network = fleet.post(&fleet.admin, "/private-networks", &body).await;
    let network = uuid(&assert_status(&network, 201).json()["id"]);
    let path = format!("/private-networks/{network}/servers/{server}");
    let reply = put(&fleet, &fleet.admin, &path, &json!({ "alias": "smp" })).await;
    assert!(reply.status.is_success(), "{reply:?}");

    let mut none = budget(node.id, 1);
    none["servers"] = json!(0);
    give(&fleet, &kim, &none).await;
    let reply = change(&fleet, server, json!({ "owner_id": kim.id })).await;
    assert_problem(&reply, 409, "budget_full");
    assert_eq!(fleet.count("private_network_members").await, 1);

    give(&fleet, &kim, &budget(node.id, 8)).await;
    assert_status(
        &change(&fleet, server, json!({ "owner_id": kim.id })).await,
        200,
    );
    assert_eq!(fleet.count("private_network_members").await, 0);
}

/// A change of software and a modpack only lead to bundled templates, whatever the budget.
#[test]
fn no_bundled_template_installs_as_root() {
    for bundled in kurogane_template::BUNDLED {
        let template = bundled.template().expect("valid");
        assert!(!template.install.root, "{}", bundled.slug);
    }
}

/// A rollback puts an earlier template back, which may install as root.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_rollback_brings_no_root_template_past_the_budget(pool: PgPool) {
    let world = changes::world(&pool).await;
    let id = changes::begin(&world).await;
    changes::stopped(&world, id).await;
    changes::backed_up(&world, id).await;
    changes::installed(&world, id, State::Offline).await;
    changes::started(&world, id, 2, State::Running).await;
    changes::change(&world, id, "succeeded").await;
    sqlx::query(
        "UPDATE templates SET definition = jsonb_set(definition, '{install,root}', 'true') \
         WHERE id = (SELECT (before->>'template_id')::uuid FROM server_changes WHERE id = $1)",
    )
    .bind(id)
    .execute(&pool)
    .await
    .expect("installs as root");
    let node: Uuid = sqlx::query_scalar("SELECT node_id FROM servers WHERE id = $1")
        .bind(world.server)
        .fetch_one(&pool)
        .await
        .expect("its node");
    let path = format!("/servers/{}/changes/{id}/rollback", world.server);
    give(&world.fleet, &world.owner, &budget(node, 1)).await;
    let reply = world.fleet.post(&world.owner, &path, &json!({})).await;
    assert_problem(&reply, 403, "forbidden");

    let mut root = budget(node, 1);
    root["root_installs"] = json!(true);
    give(&world.fleet, &world.owner, &root).await;
    let reply = world.fleet.post(&world.owner, &path, &json!({})).await;
    assert_status(&reply, 202);
}

#[sqlx::test(migrations = "../../migrations")]
async fn admins_are_bound_by_it_and_a_lowered_budget_only_lets_go_down(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let kim = fleet.user("kim").await;
    give(&fleet, &kim, &budget(node.id, 1)).await;
    let body = fleet.server_body(node.id, "theirs").await;
    let server = made(&make(&fleet, &kim, &body).await);
    let mine = made(&make(&fleet, &fleet.admin, &body).await);

    // Another server for them, more for theirs, and one given to them.
    let mut lee = budget(node.id, 1);
    lee["servers"] = json!(0);
    let other = fleet.user("lee").await;
    give(&fleet, &other, &lee).await;
    let reply = change(&fleet, mine, json!({ "owner_id": kim.id })).await;
    assert_problem(&reply, 409, "budget_full");
    let reply = change(&fleet, server, json!({ "owner_id": other.id })).await;
    assert_problem(&reply, 409, "budget_full");
    let reply = change(
        &fleet,
        server,
        json!({ "limits": { "memory_bytes": gib(3) } }),
    )
    .await;
    assert_problem(&reply, 409, "budget_full");

    // Below what is used: nothing goes up, anything comes down.
    let mut lower = budget(node.id, 1);
    lower["memory_bytes"] = json!(gib(1));
    give(&fleet, &kim, &lower).await;
    let reply = resize(&fleet, &kim, server, json!({ "cpu_percent": 300 })).await;
    assert_problem(&reply, 409, "budget_full");
    for memory in [json!(0), json!(-1), Value::Null] {
        let reply = resize(&fleet, &kim, server, json!({ "memory_bytes": memory })).await;
        assert_invalid_fields(&reply, &["memory_bytes"]);
    }
    let reply = resize(&fleet, &kim, server, json!({ "memory_bytes": gib(1) / 2 })).await;
    assert_eq!(
        assert_status(&reply, 200).json()["limits"]["memory_bytes"],
        gib(1) / 2
    );

    // No budget, no change of one's own; their servers stay.
    let path = format!("/admin/users/{}/budget", kim.id);
    assert_status(&delete(&fleet, &fleet.admin, &path).await, 204);
    let reply = resize(&fleet, &kim, server, json!({ "cpu_percent": 100 })).await;
    assert_problem(&reply, 403, "forbidden");
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_its_owner_resizes_and_not_while_suspended(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let kim = fleet.user("kim").await;
    let lee = fleet.user("lee").await;
    give(&fleet, &kim, &budget(node.id, 2)).await;
    give(&fleet, &lee, &budget(node.id, 2)).await;
    let body = fleet.server_body(node.id, "mine").await;
    let server = made(&make(&fleet, &kim, &body).await);
    let down = json!({ "cpu_percent": 100 });

    assert_problem(
        &resize(&fleet, &lee, server, down.clone()).await,
        404,
        "not_found",
    );
    fleet.share(server, &lee, &["console.read"]).await;
    assert_problem(
        &resize(&fleet, &lee, server, down.clone()).await,
        403,
        "forbidden",
    );

    let plain = make_key(&fleet, &kim, &key_body(&["power.start"])).await;
    let mut scoped = key_body(&[]);
    scoped["scopes"] = json!(["servers.resize", "servers.create"]);
    let scoped = make_key(&fleet, &kim, &scoped).await;
    let path = format!("/servers/{server}/limits");
    let call = |key: &str| keyed(Method::PATCH, &path, key).json(&down);
    assert_problem(&fleet.panel.send(call(&plain.key)).await, 403, "forbidden");
    assert_status(&fleet.panel.send(call(&scoped.key)).await, 200);
    let create = |key: &str| keyed(Method::POST, "/servers", key).json(&body);
    assert_problem(
        &fleet.panel.send(create(&plain.key)).await,
        403,
        "forbidden",
    );
    made(&fleet.panel.send(create(&scoped.key)).await);

    // A key for some servers makes none.
    let mut limited = key_body(&[]);
    limited["scopes"] = json!(["servers.create"]);
    limited["server_ids"] = json!([server]);
    let limited = make_key(&fleet, &kim, &limited).await;
    assert_problem(
        &fleet.panel.send(create(&limited.key)).await,
        403,
        "forbidden",
    );

    fleet.suspend(server).await;
    assert_problem(&resize(&fleet, &kim, server, down).await, 403, "forbidden");
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_what_was_made_through_the_budget_is_deleted_and_by_its_maker(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let kim = fleet.user("kim").await;
    let lee = fleet.user("lee").await;
    give(&fleet, &kim, &budget(node.id, 3)).await;
    let body = fleet.server_body(node.id, "mine").await;
    let server = made(&make(&fleet, &kim, &body).await);
    let given = made(&make(&fleet, &fleet.admin, &body).await);
    assert_status(
        &change(&fleet, given, json!({ "owner_id": kim.id })).await,
        200,
    );

    let allowed = async |server: Uuid| {
        let reply = fleet.get(&kim, &format!("/servers/{server}")).await;
        let permissions = assert_status(&reply, 200).json()["permissions"].clone();
        permissions
            .as_array()
            .expect("permissions")
            .contains(&json!("server.delete"))
    };
    // Not without the budget saying so.
    assert!(!allowed(server).await);
    let reply = fleet.delete_server(&kim, server, "mine").await;
    assert_problem(&reply, 403, "forbidden");
    let mut may = budget(node.id, 3);
    may["may_delete"] = json!(true);
    give(&fleet, &kim, &may).await;
    assert!(allowed(server).await);
    assert!(!allowed(given).await);
    let reply = fleet.delete_server(&kim, given, "mine").await;
    assert_problem(&reply, 403, "forbidden");

    // It is no right to move the server, or to stop a move.
    let paris = fleet.node("paris-01").await;
    let path = format!("/servers/{server}/move");
    let to = json!({ "node_id": paris.id });
    let reply = fleet.post(&kim, &path, &to).await;
    assert_problem(&reply, 403, "forbidden");
    let cancel = format!("{path}/cancel");
    let reply = fleet.post(&kim, &cancel, &json!({})).await;
    assert_problem(&reply, 403, "forbidden");

    // One that is not theirs to delete once it is locked is left alone, whatever was seen before.
    let opened = servers::open(
        &pool,
        Uuid::now_v7(),
        JobKind::Delete,
        given,
        servers::Opener {
            user_id: kim.id,
            only_made: true,
        },
        &Note::server(&Actor::system(), "server.delete", None, given, "mine"),
        None,
    )
    .await
    .expect("asked");
    assert!(opened.is_none());

    // Given away and back, it is no longer theirs to delete.
    let back = made(&make(&fleet, &kim, &body).await);
    assert_status(
        &change(&fleet, back, json!({ "owner_id": lee.id })).await,
        200,
    );
    assert_status(
        &change(&fleet, back, json!({ "owner_id": kim.id })).await,
        200,
    );
    assert!(!allowed(back).await);

    fleet.suspend(server).await;
    assert!(!allowed(server).await);
    sqlx::query("UPDATE servers SET suspended = false WHERE id = $1")
        .bind(server)
        .execute(&pool)
        .await
        .expect("unsuspended");
    assert_status(&fleet.delete_server(&kim, server, "mine").await, 202);

    // An admin's budget ends, and does not come back.
    let path = format!("/admin/users/{}", kim.id);
    for admin in [true, false] {
        let reply = patch(&fleet, &fleet.admin, &path, &json!({ "is_admin": admin })).await;
        assert_status(&reply, 200);
    }
    let mine = fleet.get(&kim, "/account/budget").await;
    assert_eq!(assert_status(&mine, 200).json()["budget"], Value::Null);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_copy_counts_against_its_owners_budget(pool: PgPool) {
    let two = Two::new(&pool).await;
    let fleet = &two.world.fleet;
    give(fleet, &two.world.owner, &budget(two.paris.id, 1)).await;
    let path = format!("/servers/{}/clone", two.server());
    let body = json!({ "name": "copy", "node_id": two.paris.id });
    assert_problem(
        &fleet.post(&fleet.admin, &path, &body).await,
        409,
        "budget_full",
    );
    assert_eq!(fleet.count("servers").await, 1);

    // For someone else, against theirs.
    let lee = fleet.user("lee").await;
    let mut none = budget(two.paris.id, 1);
    none["servers"] = json!(0);
    give(fleet, &lee, &none).await;
    let body = json!({ "name": "copy", "node_id": two.paris.id, "owner_id": lee.id });
    assert_problem(
        &fleet.post(&fleet.admin, &path, &body).await,
        409,
        "budget_full",
    );
    assert_eq!(fleet.count("servers").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_import_counts_against_its_owners_budget(pool: PgPool) {
    let world = Copying::new(&pool).await;
    let source = Ptero::start(&[(1, &[25640])]).await;
    let ada = world.fleet.user("ada").await;
    sqlx::query("UPDATE users SET email = 'ada@old.test' WHERE id = $1")
        .bind(ada.id)
        .execute(&pool)
        .await
        .expect("the address of the source");
    let mut none = budget(world.node.id, 1);
    none["servers"] = json!(0);
    give(&world.fleet, &ada, &none).await;

    let id = world.connected(&source).await;
    assert_status(&world.ask(id, &[1]).await, 202);
    let item = world.item(id, "smp-1", "failed").await;
    let error = item["error"].as_str().expect("why");
    assert!(error.contains("budget"), "{error}");
    assert_eq!(world.fleet.count("servers").await, 0);
}

async fn add_extension(fleet: &Fleet, id: &str, grants: &[&str]) {
    let mut manifest = manifest(id, grants);
    manifest["slots"] = json!([{ "slot": "person.page", "page": "ui/p.html", "title": "Mine" }]);
    let manifest = manifest.to_string();
    let zip = zipped(&[
        ("extension.json", manifest.as_bytes()),
        ("server.wasm", &puppet()),
        ("ui/p.html", b"<!doctype html>"),
    ]);
    let reply = upload(fleet, &fleet.admin, zip).await;
    let inspection = assert_status(&reply, 200).json();
    approve(fleet, &inspection).await;
}

/// What the panel answered the module, asked from its page for people.
async fn ask(fleet: &Fleet, user: &User, id: &str, input: Value) -> Value {
    let path = format!("/extensions/{id}/call");
    let body = json!({ "method": "run", "input": input });
    let reply = fleet.post(user, &path, &body).await;
    assert_status(&reply, 200).json()["result"].clone()
}

fn code(answer: &Value) -> &str {
    answer["error"]["code"].as_str().unwrap_or("")
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_extension_asks_with_the_rights_of_its_user(pool: PgPool) {
    let mut fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let kim = fleet.user("kim").await;
    let lee = fleet.user("lee").await;
    let mut may = budget(node.id, 2);
    may["may_delete"] = json!(true);
    give(&fleet, &kim, &may).await;
    give(&fleet, &lee, &budget(node.id, 1)).await;
    add_extension(&fleet, EXTENSION, &["servers.own"]).await;
    add_extension(&fleet, "plain", &[]).await;

    let pages = fleet.get(&kim, "/extensions").await.json();
    assert_eq!(pages["items"].as_array().expect("items").len(), 2);

    let answer = ask(&fleet, &kim, "plain", json!({ "call": "own.budget" })).await;
    assert_eq!(code(&answer), "forbidden", "{answer}");

    let server = fleet.server_body(node.id, "mine").await;
    let create = json!({ "call": "own.create", "server": server, "key": "one" });
    let answer = ask(&fleet, &kim, EXTENSION, create.clone()).await;
    let id = uuid(&answer["ok"]);
    // The same key makes nothing new.
    let again = ask(&fleet, &kim, EXTENSION, create).await;
    assert_eq!(again["ok"], answer["ok"]);
    let extension: String = sqlx::query_scalar(
        "SELECT details->>'extension' FROM audit_log WHERE action = 'server.create'",
    )
    .fetch_one(&pool)
    .await
    .expect("recorded");
    assert_eq!(extension, EXTENSION);
    let list = ask(&fleet, &kim, EXTENSION, json!({ "call": "own.list" })).await;
    assert_eq!(list["ok"][0]["may_delete"], true, "{list}");

    // Another person's server is not theirs, and budgets are for admins.
    let down = json!({ "call": "own.resize", "id": id, "limits": { "cpu_percent": 100 } });
    let gone = json!({ "call": "own.delete", "id": id, "name": "mine" });
    let answer = ask(&fleet, &lee, EXTENSION, down.clone()).await;
    assert_eq!(code(&answer), "not_found", "{answer}");
    let answer = ask(&fleet, &lee, EXTENSION, gone.clone()).await;
    assert_eq!(code(&answer), "forbidden", "{answer}");
    for call in [
        json!({ "call": "budget.list" }),
        json!({ "call": "budget.people" }),
        json!({ "call": "budget.choices" }),
        json!({ "call": "budget.remove", "user_id": kim.id }),
        json!({ "call": "budget.set", "user_id": kim.id, "budget": may }),
    ] {
        let answer = ask(&fleet, &lee, EXTENSION, call).await;
        assert_eq!(code(&answer), "forbidden", "{answer}");
    }

    // An API key has no budget to read or manage.
    let mut body = key_body(&["server.delete"]);
    body["admin"] = json!(true);
    let admins = make_key(&fleet, &fleet.admin, &body).await;
    let path = format!("/extensions/{EXTENSION}/call");
    for call in ["budget.list", "own.budget", "own.options"] {
        let request = keyed(Method::POST, &path, &admins.key)
            .json(&json!({ "method": "run", "input": { "call": call } }));
        let reply = fleet.panel.send(request).await;
        let answer = assert_status(&reply, 200).json()["result"].clone();
        assert_eq!(code(&answer), "forbidden", "{call}: {answer}");
    }

    let answer = ask(
        &fleet,
        &fleet.admin,
        EXTENSION,
        json!({ "call": "budget.people", "search": "ki" }),
    )
    .await;
    assert_eq!(
        answer["ok"],
        json!([{ "id": kim.id, "username": "kim" }]),
        "{answer}"
    );

    assert_eq!(ask(&fleet, &kim, EXTENSION, down).await["ok"], Value::Null);
    let answer = ask(&fleet, &kim, EXTENSION, gone).await;
    assert!(answer.get("ok").is_some(), "{answer}");

    // Off, and in safe mode, there is nothing.
    let input = json!({ "method": "run", "input": { "call": "own.budget" } });
    let off = json!({ "enabled": false });
    assert_status(
        &patch(&fleet, &fleet.admin, "/admin/extensions/plain", &off).await,
        200,
    );
    let reply = fleet.post(&kim, "/extensions/plain/call", &input).await;
    assert_problem(&reply, 404, "not_found");
    fleet.restart().await;
    kurogane::extensions::start(&fleet.state, None, true);
    let pages = fleet.get(&kim, "/extensions").await.json();
    assert_eq!(pages, json!({ "items": [] }));
    assert_problem(&fleet.post(&kim, &path, &input).await, 404, "not_found");
}
