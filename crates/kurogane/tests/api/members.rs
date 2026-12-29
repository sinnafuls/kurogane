//! Who a server is shared with, from `docs/api/members.md`.

use std::time::Duration;

use axum::http::Method;
use http_body_util::BodyExt as _;
use kurogane_db::PgPool;
use kurogane_proto::v1::command::Action;
use serde_json::{Value, json};
use tokio::time::{Instant, timeout, timeout_at};
use uuid::Uuid;

use crate::{filenode::*, fleet::*, people::*, servers::settle, socket, support::*};

const WITHIN: Duration = Duration::from_secs(5);

async fn add(world: &World, by: &User, login: &str, permissions: &[&str]) -> Reply {
    let path = format!("/servers/{}/members", world.server);
    let body = json!({ "login": login, "permissions": permissions });
    world.fleet.post(by, &path, &body).await
}

fn member(world: &World, user: Uuid) -> String {
    format!("/servers/{}/members/{user}", world.server)
}

async fn change(world: &World, by: &User, whom: Uuid, permissions: &[&str]) -> Reply {
    let body = json!({ "permissions": permissions });
    patch(&world.fleet, by, &member(world, whom), &body).await
}

async fn remove(world: &World, by: &User, whom: Uuid) -> Reply {
    delete(&world.fleet, by, &member(world, whom)).await
}

/// A `PATCH` of the command that changes nothing: `403` without the permission, `422` with it.
async fn try_command(world: &World, user: &User) -> Reply {
    let path = format!("/servers/{}/startup", world.server);
    let body = json!({ "command": "run {{NO_SUCH}}" });
    patch(&world.fleet, user, &path, &body).await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn removing_a_member_closes_their_console_and_sftp_within_five_seconds(pool: PgPool) {
    let world = World::new(&pool).await;
    let web = socket::listen(&world.fleet).await;
    let friend = world.fleet.user("friend").await;
    let granted = ["console.read", "console.write", "files.read", "files.sftp"];
    assert_status(&add(&world, &world.owner, "friend", &granted).await, 201);
    let path = format!("/servers/{}/sftp/password", world.server);
    let made = world
        .fleet
        .request(Method::POST, &path, Some(&friend), None)
        .await;
    let password = assert_status(&made, 201).json()["password"]
        .as_str()
        .expect("a password")
        .to_owned();
    let info = world
        .fleet
        .get(&friend, &format!("/servers/{}/sftp", world.server))
        .await;
    let name = info.json()["username"]
        .as_str()
        .expect("a username")
        .to_owned();
    let access = world.node.login(&name, &password, "192.0.2.5").await;
    assert!(access.allowed, "{access:?}");
    let mut socket = web.open(world.server, &friend).await;
    socket.of_type("state").await;

    assert_status(&remove(&world, &world.owner, friend.id).await, 204);
    let removed = Instant::now();
    socket.command("too late").await;

    assert_eq!(socket.closed().await, Some(1008));
    assert!(removed.elapsed() < WITHIN, "{:?}", removed.elapsed());
    settle().await;
    let typed =
        world.node.seen.lock().expect("seen").commands.iter().any(
            |command| matches!(&command.action, Some(Action::Input(text)) if text == "too late"),
        );
    assert!(!typed, "a command of a removed member reached the server");
    let renewed = world
        .node
        .renew(&access.credential_id, &access.server_id)
        .await;
    assert!(!renewed.allowed, "{renewed:?}");
    let again = world.node.login(&name, &password, "192.0.2.6").await;
    assert!(!again.allowed, "{again:?}");
    assert_eq!(world.fleet.count("sftp_credentials").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn removing_a_member_closes_an_idle_console_within_five_seconds(pool: PgPool) {
    let world = World::new(&pool).await;
    let web = socket::listen(&world.fleet).await;
    let friend = world.fleet.user("friend").await;
    world
        .fleet
        .share(world.server, &friend, &["console.read"])
        .await;
    let mut socket = web.open(world.server, &friend).await;
    socket.of_type("state").await;

    assert_status(&remove(&world, &world.owner, friend.id).await, 204);
    let removed = Instant::now();

    assert_eq!(socket.closed().await, Some(1008));
    assert!(removed.elapsed() < WITHIN, "{:?}", removed.elapsed());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn removing_a_member_breaks_off_their_download(pool: PgPool) {
    let world = World::new(&pool).await;
    let friend = world.fleet.user("friend").await;
    world
        .fleet
        .share(world.server, &friend, &["files.read"])
        .await;
    world.node.put("a", vec![7; 1_000_000]);
    world
        .node
        .script(|script| script.down = Down::StallAfter(400_000));
    let call = Call::get(&world.content("/a")).session(&friend.token);
    let response = timeout(SOON, world.fleet.panel.open(call))
        .await
        .expect("an answer");
    assert_eq!(response.status(), 200);
    let mut body = response.into_body();
    let first = timeout(SOON, body.frame()).await.expect("some of the file");
    assert!(first.is_some_and(|frame| frame.is_ok()));

    assert_status(&remove(&world, &world.owner, friend.id).await, 204);
    let removed = Instant::now();

    loop {
        let next = timeout_at(removed + WITHIN, body.frame())
            .await
            .expect("the download was left open");
        match next {
            Some(Ok(_)) => {}
            Some(Err(_)) => break,
            None => panic!("a cut download looked complete"),
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_owner_without_startup_command_can_neither_use_nor_grant_it(pool: PgPool) {
    let world = World::new(&pool).await;
    let owner = world.owner.clone();
    let admin = world.fleet.admin.clone();
    world.fleet.user("friend").await;

    assert_problem(&try_command(&world, &owner).await, 403, "forbidden");
    let reply = add(&world, &owner, "friend", &["startup.command"]).await;
    assert_invalid_fields(&reply, &["permissions"]);

    let reply = change(&world, &admin, owner.id, &["startup.command"]).await;
    assert_status(&reply, 200);
    assert_status(&try_command(&world, &owner).await, 422);
    // Holding it is not enough: only admins grant it.
    let reply = add(&world, &owner, "friend", &["startup.command"]).await;
    assert_invalid_fields(&reply, &["permissions"]);

    assert_status(&change(&world, &admin, owner.id, &[]).await, 200);
    assert_problem(&try_command(&world, &owner).await, 403, "forbidden");
    let reply = change(&world, &owner, owner.id, &["startup.command"]).await;
    assert_problem(&reply, 403, "forbidden");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_member_who_manages_others_gives_and_takes_only_what_they_hold(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let manager = fleet.user("manager").await;
    let junior = fleet.user("junior").await;
    let senior = fleet.user("senior").await;
    fleet.user("newcomer").await;
    fleet
        .share(world.server, &manager, &["members.manage", "console.read"])
        .await;
    fleet.share(world.server, &junior, &["console.read"]).await;
    fleet
        .share(world.server, &senior, &["console.read", "files.read"])
        .await;

    let reply = add(&world, &manager, "newcomer", &["console.write"]).await;
    assert_invalid_fields(&reply, &["permissions"]);
    assert_status(
        &add(&world, &manager, "newcomer", &["console.read"]).await,
        201,
    );
    let more = ["console.read", "files.read"];
    let reply = change(&world, &manager, junior.id, &more).await;
    assert_invalid_fields(&reply, &["permissions"]);
    let reply = change(&world, &manager, senior.id, &["console.read"]).await;
    assert_problem(&reply, 403, "forbidden");
    assert_problem(&remove(&world, &manager, senior.id).await, 403, "forbidden");
    let reply = change(&world, &manager, manager.id, &["console.read"]).await;
    assert_problem(&reply, 403, "forbidden");
    // Keeping what they already have is not granting it.
    assert_status(
        &change(&world, &manager, senior.id, &["files.read"]).await,
        200,
    );
    assert_status(&remove(&world, &manager, junior.id).await, 204);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_nobody_can_grant_or_remove(pool: PgPool) {
    let world = World::new(&pool).await;
    let admin = world.fleet.admin.clone();
    world.fleet.user("friend").await;

    for refused in [&["server.delete"][..], &[]] {
        let reply = add(&world, &admin, "friend", refused).await;
        assert_invalid_fields(&reply, &["permissions"]);
    }
    let reply = remove(&world, &admin, world.owner.id).await;
    assert_problem(&reply, 409, "conflict");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_person_is_added_by_exact_name_and_misses_are_limited(pool: PgPool) {
    let world = World::new(&pool).await;
    let owner = world.owner.clone();
    world.fleet.user("friend").await;

    let reply = add(&world, &owner, "FRIEND@example.test", &["console.read"]).await;
    assert_status(&reply, 201);
    for taken in ["friend", "owner"] {
        let reply = add(&world, &owner, taken, &["console.read"]).await;
        assert_problem(&reply, 409, "conflict");
    }
    for n in 0..10 {
        let name = format!("frien{n}");
        let reply = add(&world, &owner, &name, &["console.read"]).await;
        assert_invalid_fields(&reply, &["login"]);
    }
    let reply = add(&world, &owner, "frien", &["console.read"]).await;
    assert_problem(&reply, 429, "rate_limited");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_owner_is_listed_first_and_only_admins_see_addresses(pool: PgPool) {
    let world = World::new(&pool).await;
    let friend = world.fleet.user("friend").await;
    world
        .fleet
        .share(world.server, &friend, &["console.read"])
        .await;
    let path = format!("/servers/{}/members", world.server);

    let listed = world.fleet.get(&world.owner, &path).await.json();
    assert_eq!(listed[0]["user_id"], json!(world.owner.id));
    assert_eq!(listed[0]["is_owner"], true);
    assert_eq!(listed[0]["added_at"], Value::Null);
    assert_eq!(listed[1]["user_id"], json!(friend.id));
    assert_eq!(listed[1]["email"], Value::Null);

    let listed = world.fleet.get(&world.fleet.admin, &path).await.json();
    assert_eq!(listed[1]["email"], "friend@example.test");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn leaving_takes_no_permission_but_a_key_needs_members_manage(pool: PgPool) {
    let world = World::new(&pool).await;
    let friend = world.fleet.user("friend").await;
    world
        .fleet
        .share(world.server, &friend, &["console.read"])
        .await;
    let key = make_key(&world.fleet, &friend, &key_body(&["console.read"])).await;

    let call = keyed(Method::DELETE, &member(&world, friend.id), &key.key);
    assert_problem(&world.fleet.panel.send(call).await, 403, "forbidden");
    assert_status(&remove(&world, &friend, friend.id).await, 204);
}
