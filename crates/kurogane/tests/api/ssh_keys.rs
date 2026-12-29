//! SSH keys, the sign-ins with them and the activity of an account, from `docs/api/email.md`.

use axum::http::Method;
use base64::{Engine, prelude::BASE64_STANDARD};
use kurogane_db::PgPool;
use kurogane_proto::v1::SftpAccess;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{filenode::World, fleet::*, people::*, support::*};

const CLIENT: &str = "192.0.2.7";

/// An Ed25519 public key as the SSH protocol carries it. Nothing here needs its private half:
/// proving that one holds it is between the client and the node.
pub fn public_key(seed: u8) -> Vec<u8> {
    let mut wire = vec![0, 0, 0, 11];
    wire.extend_from_slice(b"ssh-ed25519");
    wire.extend_from_slice(&[0, 0, 0, 32]);
    wire.extend_from_slice(&[seed; 32]);
    wire
}

/// The same as one line of an `authorized_keys` file.
pub fn line(seed: u8) -> String {
    let encoded = BASE64_STANDARD.encode(public_key(seed));
    format!("ssh-ed25519 {encoded} me@home")
}

pub fn key_request(name: &str, public_key: &str) -> Value {
    json!({ "name": name, "public_key": public_key, "password": PASSWORD })
}

/// Gives an account [`PASSWORD`], which adding a key asks for.
async fn with_password(world: &World, user: &User) {
    sqlx::query(
        "UPDATE users SET password_hash = \
         (SELECT password_hash FROM users WHERE username = 'donor') WHERE id = $1",
    )
    .bind(user.id)
    .execute(&world.fleet.pool)
    .await
    .expect("a password");
}

/// The world, with the owner and the admin able to give their password.
async fn key_world(pool: &PgPool) -> World {
    let world = World::new(pool).await;
    // The admin command makes an account with [`PASSWORD`], whose hash the others borrow.
    create_user(&world.fleet.pool, "donor");
    with_password(&world, &world.owner).await;
    with_password(&world, &world.fleet.admin).await;
    world
}

async fn add(world: &World, user: &User, seed: u8) -> Uuid {
    let body = key_request("laptop", &line(seed));
    let reply = world.fleet.post(user, "/account/ssh-keys", &body).await;
    uuid(&assert_status(&reply, 201).json()["id"])
}

fn username(user: &str, server: Uuid) -> String {
    let id = server.simple().to_string();
    format!("{user}.{}", &id[20..])
}

async fn sign(world: &World, name: &str, seed: u8, proved: bool) -> SftpAccess {
    let username = username(name, world.server);
    world
        .node
        .login_with_key(&username, public_key(seed), proved, CLIENT)
        .await
}

async fn last_used(world: &World, user: &User) -> Value {
    let reply = world.fleet.get(user, "/account/ssh-keys").await;
    assert_status(&reply, 200).json()[0]["last_used_at"].clone()
}

async fn logins(pool: &PgPool) -> Vec<Value> {
    sqlx::query_scalar("SELECT details FROM audit_log WHERE action = 'sftp.login'")
        .fetch_all(pool)
        .await
        .expect("the log")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn keys_are_added_listed_and_deleted(pool: PgPool) {
    let world = key_world(&pool).await;
    let (fleet, owner) = (&world.fleet, &world.owner);
    let post = |user: &User, body: Value| {
        let user = user.clone();
        async move { fleet.post(&user, "/account/ssh-keys", &body).await }
    };

    let reply = post(owner, key_request(" laptop ", &line(1))).await;

    let key = assert_status(&reply, 201).json();
    assert_eq!(key["name"], "laptop");
    assert!(
        key["fingerprint"]
            .as_str()
            .is_some_and(|f| f.starts_with("SHA256:")),
        "{key}"
    );
    assert_eq!(key["last_used_at"], Value::Null);
    let listed = fleet.get(owner, "/account/ssh-keys").await.json();
    assert_eq!(listed, json!([key]));

    let reply = post(owner, key_request("again", &line(1))).await;
    assert_problem(&reply, 409, "conflict");
    // Nobody can keep others from adding a key by adding it first.
    let reply = post(&fleet.admin, key_request("mine", &line(1))).await;
    assert_status(&reply, 201);
    let reply = post(owner, key_request("rsa", "ssh-rsa AAAAB3NzaC1yc2E me")).await;
    assert_invalid_fields(&reply, &["public_key"]);
    assert!(reply.text().contains("RSA"));
    assert_invalid_fields(
        &post(owner, key_request("", "hello")).await,
        &["name", "public_key"],
    );
    let mut body = key_request("laptop", &line(2));
    body["password"] = json!(WRONG);
    assert_invalid_fields(&post(owner, body).await, &["password"]);

    for seed in 2..=20 {
        add(&world, owner, seed).await;
    }
    let reply = post(owner, key_request("one more", &line(21))).await;
    assert_problem(&reply, 409, "conflict");

    let path = format!("/account/ssh-keys/{}", key["id"].as_str().expect("an ID"));
    assert_problem(&delete(fleet, &fleet.admin, &path).await, 404, "not_found");
    assert_status(&delete(fleet, owner, &path).await, 204);
    assert_problem(&delete(fleet, owner, &path).await, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_a_proved_key_signs_in_and_deleting_it_ends_the_session(pool: PgPool) {
    let world = key_world(&pool).await;
    let id = add(&world, &world.owner, 1).await;

    let offered = sign(&world, "owner", 1, false).await;

    assert!(offered.allowed, "{offered:?}");
    let bare = SftpAccess {
        id: offered.id.clone(),
        allowed: true,
        ..Default::default()
    };
    assert_eq!(offered, bare);
    assert_eq!(last_used(&world, &world.owner).await, Value::Null);
    assert!(logins(&world.fleet.pool).await.is_empty());

    let access = sign(&world, "owner", 1, true).await;

    assert!(access.allowed, "{access:?}");
    assert_eq!(access.server_id, world.server.to_string());
    assert_eq!(access.credential_id, id.to_string());
    assert!(access.permissions.iter().any(|p| p == "files.write"));
    assert!(last_used(&world, &world.owner).await.is_string());
    assert_eq!(
        logins(&world.fleet.pool).await,
        [json!({ "key": "laptop" })]
    );
    let renewed = world
        .node
        .renew(&access.credential_id, &access.server_id)
        .await;
    assert!(renewed.allowed, "{renewed:?}");

    // Another's key, an unknown key, and a name that does not fit the key.
    for (name, seed) in [("root", 1), ("owner", 9), ("nobody", 1)] {
        assert!(
            !sign(&world, name, seed, true).await.allowed,
            "{name} {seed}"
        );
    }

    let path = format!("/account/ssh-keys/{id}");
    assert_status(&delete(&world.fleet, &world.owner, &path).await, 204);
    let renewed = world
        .node
        .renew(&access.credential_id, &access.server_id)
        .await;
    assert!(!renewed.allowed, "{renewed:?}");
    assert!(!sign(&world, "owner", 1, true).await.allowed);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_allows_what_its_owner_may_and_offers_are_not_endless(pool: PgPool) {
    let world = key_world(&pool).await;
    let friend = world.fleet.user("friend").await;
    with_password(&world, &friend).await;
    add(&world, &friend, 3).await;
    assert!(!sign(&world, "friend", 3, false).await.allowed);

    world
        .fleet
        .share(world.server, &friend, &["files.sftp", "files.read"])
        .await;
    let access = sign(&world, "friend", 3, true).await;
    assert!(access.allowed, "{access:?}");
    assert!(!access.permissions.iter().any(|p| p == "files.write"));

    // After 30 keys that would not do, the address is not answered about any.
    for seed in 100..130 {
        assert!(!sign(&world, "friend", seed, false).await.allowed);
    }
    assert!(!sign(&world, "friend", 3, false).await.allowed);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_stops_working_for_an_owner_who_loses_the_server(pool: PgPool) {
    let world = key_world(&pool).await;
    let next = world.fleet.user("next").await;
    add(&world, &world.owner, 1).await;
    let access = sign(&world, "owner", 1, true).await;
    assert!(access.allowed, "{access:?}");

    let path = format!("/admin/servers/{}", world.server);
    let body = json!({ "owner_id": next.id });
    assert_status(
        &patch(&world.fleet, &world.fleet.admin, &path, &body).await,
        200,
    );

    // The node renews every 3 seconds, so this is the next answer it gets.
    let renewed = world
        .node
        .renew(&access.credential_id, &access.server_id)
        .await;
    assert!(!renewed.allowed, "{renewed:?}");
    assert!(!sign(&world, "owner", 1, false).await.allowed);
    assert!(!sign(&world, "owner", 1, true).await.allowed);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn whatever_shuts_a_person_out_takes_their_keys(pool: PgPool) {
    let world = key_world(&pool).await;
    let (fleet, owner) = (&world.fleet, &world.owner);
    add(&world, owner, 1).await;
    let path = format!("/admin/users/{}/sessions", owner.id);
    assert_status(&delete(fleet, &fleet.admin, &path).await, 204);
    assert_eq!(fleet.count("ssh_keys").await, 0);
    assert!(!sign(&world, "owner", 1, false).await.allowed);

    let owner = User {
        token: session(&fleet.pool, owner.id).await,
        ..owner.clone()
    };
    add(&world, &owner, 1).await;
    let path = format!("/admin/users/{}/password-reset", owner.id);
    let reply = fleet
        .request(Method::POST, &path, Some(&fleet.admin), None)
        .await;
    let url = assert_status(&reply, 201).json()["url"].clone();
    let token = url.as_str().and_then(|url| url.split_once('#'));
    let body = json!({ "token": token.expect("a link").1, "password": "another-long-password-7" });
    let reply = fleet
        .request(
            Method::POST,
            "/auth/password-reset/accept",
            None,
            Some(&body),
        )
        .await;
    assert_status(&reply, 204);
    assert_eq!(fleet.count("ssh_keys").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_activity_of_an_account_is_its_own(pool: PgPool) {
    let world = key_world(&pool).await;
    let (fleet, owner) = (&world.fleet, &world.owner);
    add(&world, owner, 1).await;
    add(&world, &fleet.admin, 2).await;
    for login in ["owner", "root", "nobody"] {
        assert_status(&fleet.panel.login(login, WRONG).await, 401);
    }

    let reply = fleet.get(owner, "/account/activity").await;

    let body = assert_status(&reply, 200).json();
    let entries: Vec<(&str, &str)> = body["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|entry| {
            (
                entry["action"].as_str().expect("an action"),
                entry["target"]["name"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        entries,
        [("auth.login_failed", "owner"), ("ssh_key.create", "laptop")],
        "{body}"
    );
    assert_eq!(body["total"], 2);
    let reply = fleet.get(owner, "/account/activity?limit=1").await;
    let first = assert_status(&reply, 200).json();
    assert!(first["next_cursor"].is_string(), "{first}");
}
