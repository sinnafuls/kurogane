//! SFTP passwords and the sign-ins a node asks the panel about, from `docs/api/files.md`,
//! `docs/nodes.md` and `node.proto`.

use axum::http::Method;
use kurogane_db::PgPool;
use kurogane_proto::v1::SftpAccess;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{filenode::*, fleet::*, support::*};

const CLIENT: &str = "192.0.2.7";
const NOT_IT: &str = "wrongwrongwrongwrongwrongwrong12";

fn username(user: &str, server: Uuid) -> String {
    let id = server.simple().to_string();
    format!("{user}.{}", &id[20..])
}

async fn password(world: &World, user: &User, server: Uuid) -> String {
    let path = format!("/servers/{server}/sftp/password");
    let reply = world
        .fleet
        .request(Method::POST, &path, Some(user), None)
        .await;
    assert_eq!(reply.status, 201, "{reply:?}");
    let body = reply.json();
    assert_eq!(body.as_object().map(|o| o.len()), Some(1), "{body}");
    body["password"].as_str().expect("a password").to_owned()
}

async fn forget_password(world: &World, user: &User) {
    let path = format!("/servers/{}/sftp/password", world.server);
    let reply = world
        .fleet
        .request(Method::DELETE, &path, Some(user), None)
        .await;
    assert_eq!(reply.status, 204, "{reply:?}");
}

async fn details(world: &World, user: &User) -> Value {
    let path = format!("/servers/{}/sftp", world.server);
    let reply = world.fleet.get(user, &path).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    reply.json()
}

/// Admins must use two-factor by default, and over SFTP one without it is a plain user.
async fn give_admins_two_factor(pool: &PgPool) {
    sqlx::query("UPDATE users SET totp_secret = 'x'::bytea WHERE is_admin")
        .execute(pool)
        .await
        .expect("admins");
}

/// The ID and hash of the only stored password.
async fn credential(pool: &PgPool) -> (Uuid, String) {
    let mut rows: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, password_hash FROM sftp_credentials")
            .fetch_all(pool)
            .await
            .expect("credentials");
    assert_eq!(rows.len(), 1, "{rows:?}");
    rows.remove(0)
}

fn assert_allowed(access: &SftpAccess, world: &World, permissions: &[&str]) {
    assert!(access.allowed, "{access:?}");
    assert_eq!(access.server_id, world.server.to_string());
    assert!(Uuid::parse_str(&access.credential_id).is_ok(), "{access:?}");
    for name in ["files.sftp", "files.read", "files.write"] {
        assert_eq!(
            access.permissions.iter().any(|p| p == name),
            permissions.contains(&name),
            "{name} in {access:?}"
        );
    }
}

fn assert_denied(access: &SftpAccess) {
    assert!(!access.allowed, "{access:?}");
    let empty = access.server_id.is_empty()
        && access.credential_id.is_empty()
        && access.permissions.is_empty();
    assert!(empty, "a refusal that says something: {access:?}");
}

const ALL: [&str; 3] = ["files.sftp", "files.read", "files.write"];

async fn share(world: &World, name: &str, permissions: &[&str]) -> User {
    let user = world.fleet.user(name).await;
    world.fleet.share(world.server, &user, permissions).await;
    user
}

async fn set_permissions(world: &World, user: &User, permissions: &[&str]) {
    sqlx::query("UPDATE server_members SET permissions = $2 WHERE user_id = $1")
        .bind(user.id)
        .bind(permissions)
        .execute(&world.fleet.pool)
        .await
        .expect("change permissions");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_details_say_where_to_connect_and_as_whom(pool: PgPool) {
    let world = World::new(&pool).await;

    let body = details(&world, &world.owner).await;

    assert_eq!(
        body,
        json!({
            "host": "203.0.113.10",
            "port": SFTP_PORT,
            "username": username("owner", world.server),
            "host_key_fingerprint": HOST_KEY,
            "password_created_at": null,
        })
    );

    password(&world, &world.owner, world.server).await;
    let body = details(&world, &world.owner).await;
    let made = timestamp(&body["password_created_at"]);
    assert!(close(made, time::OffsetDateTime::now_utc(), 60), "{body}");
    // A password belongs to one person.
    let admin = details(&world, &world.fleet.admin).await;
    assert_eq!(admin["username"], username("root", world.server));
    assert_eq!(admin["password_created_at"], Value::Null);

    forget_password(&world, &world.owner).await;
    let body = details(&world, &world.owner).await;
    assert_eq!(body["password_created_at"], Value::Null);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_without_sftp_has_no_port_or_host_key(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut without = hello();
    without.sftp = None;

    let _again = world.node.reconnect(without).await;

    let path = format!("/servers/{}/sftp", world.server);
    let body = world
        .fleet
        .until(&path, "no port", |body| body["port"].is_null())
        .await;
    assert_eq!(body["host_key_fingerprint"], Value::Null);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_password_is_shown_once_and_stored_only_as_a_hash(pool: PgPool) {
    let world = World::new(&pool).await;

    let secret = password(&world, &world.owner, world.server).await;

    assert_eq!(secret.len(), 32);
    assert!(secret.bytes().all(|b| b.is_ascii_alphanumeric()));
    let (_, hash) = credential(&pool).await;
    assert!(hash.starts_with("$argon2id$"), "{hash}");
    assert!(!hash.contains(&secret));
    assert!(
        !details(&world, &world.owner)
            .await
            .to_string()
            .contains(&secret)
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_owner_signs_in_and_may_renew(pool: PgPool) {
    let world = World::new(&pool).await;
    let secret = password(&world, &world.owner, world.server).await;
    let name = username("owner", world.server);

    let access = world.node.login(&name, &secret, CLIENT).await;

    assert_allowed(&access, &world, &ALL);
    assert_eq!(access.credential_id, credential(&pool).await.0.to_string());
    let renewed = world
        .node
        .renew(&access.credential_id, &access.server_id)
        .await;
    assert_allowed(&renewed, &world, &ALL);
    assert_eq!(renewed.credential_id, access.credential_id);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_password_replaces_the_old_one_and_a_deleted_one_opens_nothing(pool: PgPool) {
    let world = World::new(&pool).await;
    let name = username("owner", world.server);
    let first = password(&world, &world.owner, world.server).await;
    let old = world.node.login(&name, &first, CLIENT).await;
    assert!(old.allowed, "{old:?}");

    let second = password(&world, &world.owner, world.server).await;

    assert_ne!(first, second);
    assert_ne!(credential(&pool).await.0.to_string(), old.credential_id);
    assert_denied(&world.node.renew(&old.credential_id, &old.server_id).await);
    assert_denied(&world.node.login(&name, &first, CLIENT).await);
    let new = world.node.login(&name, &second, CLIENT).await;
    assert!(new.allowed, "{new:?}");

    forget_password(&world, &world.owner).await;
    assert_denied(&world.node.renew(&new.credential_id, &new.server_id).await);
    assert_denied(&world.node.login(&name, &second, CLIENT).await);
    assert_eq!(world.fleet.count("sftp_credentials").await, 0);
    // And again, with none left.
    forget_password(&world, &world.owner).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_account_password_never_works(pool: PgPool) {
    let world = World::new(&pool).await;
    create_user(&pool, "ada");
    sqlx::query(
        "UPDATE users SET password_hash = (SELECT password_hash FROM users WHERE username = 'ada') \
         WHERE id = $1",
    )
    .bind(world.owner.id)
    .execute(&pool)
    .await
    .expect("set a password");
    let web = world.fleet.panel.login("owner", PASSWORD).await;
    assert_eq!(web.status, 200, "it is the account's password: {web:?}");
    let name = username("owner", world.server);

    assert_denied(&world.node.login(&name, PASSWORD, CLIENT).await);
    password(&world, &world.owner, world.server).await;
    assert_denied(&world.node.login(&name, PASSWORD, CLIENT).await);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_learns_nothing_about_another_nodes_server(pool: PgPool) {
    let world = World::new(&pool).await;
    let secret = password(&world, &world.owner, world.server).await;
    let name = username("owner", world.server);
    let access = world.node.login(&name, &secret, CLIENT).await;
    assert!(access.allowed, "{access:?}");
    let other = FileNode::join(&world.fleet, world.port, "paris-01").await;

    assert_denied(&other.login(&name, &secret, CLIENT).await);
    assert_denied(&other.renew(&access.credential_id, &access.server_id).await);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_password_opens_one_server_only(pool: PgPool) {
    let world = World::new(&pool).await;
    let second = world.node.server(&world.fleet, "second").await;
    world.fleet.set_owner(second, &world.owner).await;
    let secret = password(&world, &world.owner, world.server).await;

    assert_denied(
        &world
            .node
            .login(&username("owner", second), &secret, CLIENT)
            .await,
    );
    let access = world
        .node
        .login(&username("owner", world.server), &secret, CLIENT)
        .await;
    assert_allowed(&access, &world, &ALL);
    assert_denied(
        &world
            .node
            .renew(&access.credential_id, &second.to_string())
            .await,
    );
    assert_denied(
        &world
            .node
            .renew(&Uuid::now_v7().to_string(), &access.server_id)
            .await,
    );
    assert_denied(&world.node.renew("not an id", "nor this").await);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_malformed_or_unknown_username_is_refused(pool: PgPool) {
    let world = World::new(&pool).await;
    let secret = password(&world, &world.owner, world.server).await;
    let name = username("owner", world.server);
    let suffix = name.rsplit('.').next().expect("a suffix");

    for (n, bad) in [
        String::new(),
        "owner".to_owned(),
        "owner.".to_owned(),
        format!(".{suffix}"),
        "owner.000000000000".to_owned(),
        "owner.zzzzzzzzzzzz".to_owned(),
        format!("{name}.x"),
        format!("{name}\0"),
        format!("nobody.{suffix}"),
        format!("owner.{}", world.server.simple()),
        "鉄".repeat(5000),
    ]
    .into_iter()
    .enumerate()
    {
        let client = format!("192.0.2.{}", n + 20);
        assert_denied(&world.node.login(&bad, &secret, &client).await);
    }
    // The stream survived all of that.
    assert!(world.node.login(&name, &secret, CLIENT).await.allowed);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_member_gets_the_permissions_they_have_at_that_moment(pool: PgPool) {
    let world = World::new(&pool).await;
    let member = share(&world, "member", &["files.sftp"]).await;
    let secret = password(&world, &member, world.server).await;
    let name = username("member", world.server);

    let access = world.node.login(&name, &secret, CLIENT).await;
    assert_allowed(&access, &world, &["files.sftp"]);
    let renew = async || {
        world
            .node
            .renew(&access.credential_id, &access.server_id)
            .await
    };

    set_permissions(&world, &member, &["files.sftp", "files.read"]).await;
    assert_allowed(&renew().await, &world, &["files.sftp", "files.read"]);
    set_permissions(&world, &member, &["files.sftp", "files.write"]).await;
    assert_allowed(&renew().await, &world, &["files.sftp", "files.write"]);

    // Without files.sftp there is no signing in, whatever else they have.
    set_permissions(&world, &member, &["files.read", "files.write"]).await;
    assert_denied(&renew().await);
    assert_denied(&world.node.login(&name, &secret, CLIENT).await);

    set_permissions(&world, &member, &ALL).await;
    assert_allowed(&renew().await, &world, &ALL);
    sqlx::query("DELETE FROM server_members WHERE user_id = $1")
        .bind(member.id)
        .execute(&pool)
        .await
        .expect("stop sharing");
    assert_denied(&renew().await);
    assert_denied(&world.node.login(&name, &secret, CLIENT).await);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_suspended_server_lets_in_admins_only(pool: PgPool) {
    let world = World::new(&pool).await;
    give_admins_two_factor(&pool).await;
    let member = share(&world, "member", &ALL).await;
    let mut sessions = Vec::new();
    for (name, user) in [
        ("owner", &world.owner),
        ("member", &member),
        ("root", &world.fleet.admin),
    ] {
        let secret = password(&world, user, world.server).await;
        let name = username(name, world.server);
        let access = world.node.login(&name, &secret, CLIENT).await;
        assert_allowed(&access, &world, &ALL);
        sessions.push((name, secret, access.credential_id));
    }

    world.fleet.suspend(world.server).await;

    for (name, secret, credential) in &sessions {
        let login = world.node.login(name, secret, CLIENT).await;
        let renew = world
            .node
            .renew(credential, &world.server.to_string())
            .await;
        if name.starts_with("root.") {
            assert_allowed(&login, &world, &ALL);
            assert_allowed(&renew, &world, &ALL);
        } else {
            assert_denied(&login);
            assert_denied(&renew);
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ten_failures_lock_a_username(pool: PgPool) {
    let world = World::new(&pool).await;
    give_admins_two_factor(&pool).await;
    let secret = password(&world, &world.owner, world.server).await;
    let name = username("owner", world.server);
    let admin = password(&world, &world.fleet.admin, world.server).await;

    for n in 0..10 {
        let client = format!("192.0.2.{}", n + 20);
        assert_denied(&world.node.login(&name, NOT_IT, &client).await);
    }

    assert_denied(&world.node.login(&name, &secret, CLIENT).await);
    let other = username("root", world.server);
    assert!(world.node.login(&other, &admin, CLIENT).await.allowed);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nine_failures_lock_nothing(pool: PgPool) {
    let world = World::new(&pool).await;
    let secret = password(&world, &world.owner, world.server).await;
    let name = username("owner", world.server);

    for _ in 0..9 {
        assert_denied(&world.node.login(&name, NOT_IT, CLIENT).await);
    }

    assert!(world.node.login(&name, &secret, CLIENT).await.allowed);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn thirty_failures_lock_an_address_on_that_node(pool: PgPool) {
    let world = World::new(&pool).await;
    let secret = password(&world, &world.owner, world.server).await;
    let name = username("owner", world.server);
    let other = FileNode::join(&world.fleet, world.port, "paris-01").await;
    world.fleet.allocate(other.id, "25640-25649").await;
    let there = other.server(&world.fleet, "there").await;
    world.fleet.set_owner(there, &world.owner).await;
    let there_secret = password(&world, &world.owner, there).await;

    for n in 0..30 {
        let guess = format!("guess{n}.000000000000");
        assert_denied(&world.node.login(&guess, NOT_IT, CLIENT).await);
    }

    assert_denied(&world.node.login(&name, &secret, CLIENT).await);
    let elsewhere = world.node.login(&name, &secret, "192.0.2.200").await;
    assert!(elsewhere.allowed, "{elsewhere:?}");
    let access = other
        .login(&username("owner", there), &there_secret, CLIENT)
        .await;
    assert!(access.allowed, "{access:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sftp_and_web_sign_in_are_limited_apart(pool: PgPool) {
    let world = World::new(&pool).await;
    // Ada is an admin, and signs in on the web too, so no code is to be asked for.
    sqlx::query("UPDATE sign_in_rules SET require_two_factor = 'nobody'")
        .execute(&pool)
        .await
        .expect("rules");
    create_user(&pool, "ada");
    let id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE username = 'ada'")
        .fetch_one(&pool)
        .await
        .expect("ada");
    let ada = User {
        id,
        token: session(&pool, id).await,
    };
    let secret = password(&world, &ada, world.server).await;
    let name = username("ada", world.server);

    for _ in 0..10 {
        let wrong = world.fleet.panel.login(&name, NOT_IT).await;
        assert_eq!(wrong.status, 401, "{wrong:?}");
        let wrong = world.fleet.panel.login("ada", NOT_IT).await;
        assert_eq!(wrong.status, 401, "{wrong:?}");
    }
    assert!(world.node.login(&name, &secret, PEER).await.allowed);

    for _ in 0..10 {
        assert_denied(&world.node.login(&name, NOT_IT, CLIENT).await);
    }
    assert_denied(&world.node.login(&name, &secret, CLIENT).await);
    // The web limit for this name is used up, so ask with the email address.
    let web = world
        .fleet
        .panel
        .send(Call::login("ada@example.test", PASSWORD).from("203.0.113.99"))
        .await;
    assert_ne!(web.status, 401, "{web:?}");
}

async fn ask_for_password(world: &World, user: &User, server: Uuid) -> Reply {
    let path = format!("/servers/{server}/sftp/password");
    world
        .fleet
        .request(Method::POST, &path, Some(user), None)
        .await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_person_makes_ten_passwords_in_fifteen_minutes(pool: PgPool) {
    let world = World::new(&pool).await;
    let second = world.node.server(&world.fleet, "second").await;
    world.fleet.set_owner(second, &world.owner).await;

    // On both servers together.
    let mut last = String::new();
    for n in 0..10 {
        let server = if n % 2 == 0 { world.server } else { second };
        last = password(&world, &world.owner, server).await;
    }
    let before: Vec<String> =
        sqlx::query_scalar("SELECT password_hash FROM sftp_credentials ORDER BY id")
            .fetch_all(&pool)
            .await
            .expect("credentials");

    for server in [world.server, second] {
        let reply = ask_for_password(&world, &world.owner, server).await;
        assert_rate_limited(&reply);
    }

    let after: Vec<String> =
        sqlx::query_scalar("SELECT password_hash FROM sftp_credentials ORDER BY id")
            .fetch_all(&pool)
            .await
            .expect("credentials");
    assert_eq!(after, before, "a refused request replaced a password");
    let access = world
        .node
        .login(&username("owner", second), &last, CLIENT)
        .await;
    assert!(access.allowed, "{access:?}");
    // Someone else has their own ten, and a password can still be deleted.
    password(&world, &world.fleet.admin, world.server).await;
    forget_password(&world, &world.owner).await;
    assert_rate_limited(&ask_for_password(&world, &world.owner, world.server).await);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn web_sign_in_still_answers_during_a_flood_of_new_passwords(pool: PgPool) {
    let world = World::new(&pool).await;
    create_user(&pool, "ada");
    let flood: Vec<_> = (0..200)
        .map(|_| {
            let path = world.at("/sftp/password");
            let call = Call::new(Method::POST, &path)
                .origin(ORIGIN)
                .session(&world.owner.token);
            let panel = world.fleet.panel.clone();
            tokio::spawn(async move { panel.send(call).await.status.as_u16() })
        })
        .collect();
    tokio::task::yield_now().await;

    let web = tokio::time::timeout(SOON, world.fleet.panel.login("ada", PASSWORD))
        .await
        .expect("sign-in answers during the flood");

    assert_eq!(web.status, 200, "{web:?}");
    let mut statuses = Vec::new();
    for request in flood {
        statuses.push(request.await.expect("answered"));
    }
    let count = |wanted| statuses.iter().filter(|status| **status == wanted).count();
    assert_eq!((count(201), count(429)), (10, 190), "{statuses:?}");
}

async fn choose(world: &World, user: &User, server: Uuid, password: &str) -> Reply {
    let path = format!("/servers/{server}/sftp/password");
    let body = json!({ "password": password });
    world
        .fleet
        .request(Method::PUT, &path, Some(user), Some(&body))
        .await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_chosen_password_works_for_its_person_and_server_only(pool: PgPool) {
    let world = World::new(&pool).await;
    let first = world.server;
    let second = world.node.server(&world.fleet, "second").await;
    world.fleet.set_owner(second, &world.owner).await;
    let name = username("owner", first);
    let made = password(&world, &world.owner, first).await;

    for (server, chosen) in [
        (first, " one for the first "),
        (second, "one for the second"),
    ] {
        let reply = choose(&world, &world.owner, server, chosen).await;
        assert_eq!(reply.status, 204, "{reply:?}");
    }

    let login = async |name: &str, secret: &str| world.node.login(name, secret, CLIENT).await;
    assert_allowed(&login(&name, " one for the first ").await, &world, &ALL);
    for wrong in ["one for the first", "one for the second", &made] {
        assert_denied(&login(&name, wrong).await);
    }
    assert_denied(&login(&username("root", first), " one for the first ").await);
    let other = login(&username("owner", second), "one for the second").await;
    assert!(other.allowed, "{other:?}");
    assert_eq!(other.server_id, second.to_string());
    let hashes: Vec<String> = sqlx::query_scalar("SELECT password_hash FROM sftp_credentials")
        .fetch_all(&pool)
        .await
        .expect("credentials");
    assert_eq!(hashes.len(), 2);
    assert!(hashes.iter().all(|hash| hash.starts_with("$argon2id$")));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_bad_or_reused_password_is_refused_and_the_old_one_stays(pool: PgPool) {
    let world = World::new(&pool).await;
    let kept = password(&world, &world.owner, world.server).await;
    let before = credential(&pool).await;

    let long = "a".repeat(129);
    // The last one is the account's own.
    for bad in ["", "elevenchars", &long, "twelve chars\n", PASSWORD] {
        let reply = choose(&world, &world.owner, world.server, bad).await;
        assert_problem(&reply, 422, "validation_failed");
        assert_eq!(reply.json()["errors"][0]["field"], "password", "{bad:?}");
    }

    assert_eq!(credential(&pool).await, before);
    let name = username("owner", world.server);
    let access = world.node.login(&name, &kept, CLIENT).await;
    assert_allowed(&access, &world, &ALL);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn chosen_and_made_passwords_share_one_limit(pool: PgPool) {
    let world = World::new(&pool).await;
    for n in 0..5 {
        password(&world, &world.owner, world.server).await;
        let chosen = format!("chosen number {n}");
        let reply = choose(&world, &world.owner, world.server, &chosen).await;
        assert_eq!(reply.status, 204, "{reply:?}");
    }
    let before = credential(&pool).await;

    // At the limit even the account's own password gets no other answer.
    for next in ["one more of them", PASSWORD] {
        assert_rate_limited(&choose(&world, &world.owner, world.server, next).await);
    }
    assert_rate_limited(&ask_for_password(&world, &world.owner, world.server).await);

    assert_eq!(credential(&pool).await, before);
}
