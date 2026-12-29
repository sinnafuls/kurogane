//! Invites to a server by email, from `docs/api/email.md`.

use axum::http::Method;
use kurogane_db::PgPool;
use serde_json::{Value, json};

use crate::{
    email::{Smtp, set_up},
    filenode::World,
    fleet::*,
    people::*,
    support::*,
};

const NEW: &str = "new@example.test";

async fn mail_world(pool: &PgPool) -> (World, Smtp) {
    let world = World::new(pool).await;
    let smtp = set_up(&world.fleet).await;
    (world, smtp)
}

async fn invite(world: &World, by: &User, email: &str, permissions: &[&str]) -> Reply {
    let path = format!("/servers/{}/member-invites", world.server);
    let body = json!({ "email": email, "permissions": permissions });
    world.fleet.post(by, &path, &body).await
}

async fn open(world: &World, by: &User) -> Vec<Value> {
    let path = format!("/servers/{}/member-invites", world.server);
    let reply = world.fleet.get(by, &path).await;
    let body = assert_status(&reply, 200).json();
    body.as_array().expect("a list").clone()
}

async fn accept(world: &World, token: &str, username: &str) -> Reply {
    let body = json!({ "token": token, "username": username, "password": PASSWORD });
    world
        .fleet
        .request(Method::POST, "/auth/invite/accept", None, Some(&body))
        .await
}

async fn look(world: &World, token: &str) -> Reply {
    let body = json!({ "token": token });
    world
        .fleet
        .request(Method::POST, "/auth/invite", None, Some(&body))
        .await
}

/// Each member's name and permissions.
async fn members(pool: &PgPool) -> Vec<(String, Vec<String>)> {
    sqlx::query_as(
        "SELECT u.username, m.permissions FROM server_members m \
         JOIN users u ON u.id = m.user_id ORDER BY u.username",
    )
    .fetch_all(pool)
    .await
    .expect("members")
}

fn member(name: &str, permissions: &[&str]) -> (String, Vec<String>) {
    (
        name.to_owned(),
        permissions.iter().map(|&p| p.to_owned()).collect(),
    )
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn someone_new_accepts_and_becomes_a_member(pool: PgPool) {
    let (world, smtp) = mail_world(&pool).await;
    let owner = &world.owner;

    let reply = invite(&world, owner, NEW, &["console.read"]).await;

    assert_status(&reply, 202);
    assert!(reply.body.is_empty());
    let listed = open(&world, owner).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["email"], NEW);
    assert_eq!(listed[0]["permissions"], json!(["console.read"]));
    let letter = smtp.wait(1).await.remove(0);
    assert_eq!(letter.to, NEW);
    let token = letter.token("invite");
    let looked = look(&world, &token).await;
    assert_eq!(assert_status(&looked, 200).json()["email"], NEW);
    // A refused try leaves the invite.
    assert_problem(&accept(&world, &token, "owner").await, 409, "name_taken");

    let reply = accept(&world, &token, "nina").await;

    let session = assert_status(&reply, 200).json();
    assert_eq!(session["user"]["is_admin"], false);
    assert_eq!(session["user"]["email"], NEW);
    assert!(!reply.token().is_empty());
    assert_eq!(
        members(&world.fleet.pool).await,
        [member("nina", &["console.read"])]
    );
    assert!(open(&world, owner).await.is_empty());
    assert_problem(&accept(&world, &token, "nora").await, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_account_is_added_at_once_and_the_answer_does_not_say_so(pool: PgPool) {
    let (world, smtp) = mail_world(&pool).await;
    world.fleet.user("friend").await;

    let known = invite(&world, &world.owner, "Friend@example.test", &["files.read"]).await;
    let unknown = invite(&world, &world.owner, NEW, &["files.read"]).await;

    assert_eq!((known.status, &known.body), (unknown.status, &unknown.body));
    assert_eq!(
        members(&world.fleet.pool).await,
        [member("friend", &["files.read"])]
    );
    let letters = smtp.wait(2).await;
    let told = letters
        .iter()
        .find(|letter| letter.to.eq_ignore_ascii_case("friend@example.test"))
        .expect("a letter to the friend");
    assert!(told.text().contains(&format!("/servers/{}", world.server)));
    assert_eq!(open(&world, &world.owner).await.len(), 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_account_made_meanwhile_is_added_and_told_to_sign_in(pool: PgPool) {
    let (world, smtp) = mail_world(&pool).await;
    assert_status(
        &invite(&world, &world.owner, NEW, &["console.read"]).await,
        202,
    );
    let token = smtp.wait(1).await[0].token("invite");
    let made = world.fleet.user("new").await;

    let reply = accept(&world, &token, "whatever").await;

    assert_problem(&reply, 409, "conflict");
    assert!(
        reply.json()["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("added"))
    );
    assert!(reply.session_cookies().is_empty(), "{reply:?}");
    // Both are stored by the time of the answer.
    assert_eq!(
        members(&world.fleet.pool).await,
        [member("new", &["console.read"])]
    );
    assert_eq!(world.fleet.count("member_invites").await, 0);
    assert_problem(&accept(&world, &token, "whatever").await, 404, "not_found");
    let server = format!("/servers/{}", world.server);
    assert_status(&world.fleet.get(&made, &server).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_open_invite_does_not_let_a_removed_member_back(pool: PgPool) {
    let (world, smtp) = mail_world(&pool).await;
    assert_status(
        &invite(&world, &world.owner, NEW, &["console.read"]).await,
        202,
    );
    let token = smtp.wait(1).await[0].token("invite");
    let made = world.fleet.user("new").await;
    let members = format!("/servers/{}/members", world.server);
    let body = json!({ "login": "new", "permissions": ["files.read"] });
    assert_status(&world.fleet.post(&world.owner, &members, &body).await, 201);

    let path = format!("{members}/{}", made.id);
    assert_status(&delete(&world.fleet, &world.owner, &path).await, 204);

    assert_problem(&accept(&world, &token, "whatever").await, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_what_the_inviter_may_still_grant_is_given(pool: PgPool) {
    let (world, smtp) = mail_world(&pool).await;
    let pool = &world.fleet.pool;
    let manager = world.fleet.user("manager").await;
    let held = ["members.manage", "console.read", "files.read"];
    world.fleet.share(world.server, &manager, &held).await;
    let given = ["console.read", "files.read"];
    for email in [NEW, "late@example.test", "other@example.test"] {
        assert_status(&invite(&world, &manager, email, &given).await, 202);
    }
    let letters = smtp.wait(3).await;
    let token = |email: &str| {
        let letter = letters.iter().find(|letter| letter.to == email);
        letter.expect("a letter").token("invite")
    };
    let holds = |permissions: &'static [&'static str]| {
        let pool = pool.clone();
        async move {
            sqlx::query("UPDATE server_members SET permissions = $2 WHERE user_id = $1")
                .bind(manager.id)
                .bind(permissions)
                .execute(&pool)
                .await
                .expect("permissions");
        }
    };

    // Lost one of the two.
    holds(&["members.manage", "console.read"]).await;
    assert_status(&accept(&world, &token(NEW), "nina").await, 200);
    assert!(
        members(pool)
            .await
            .contains(&member("nina", &["console.read"]))
    );

    // Can no longer share at all, which also holds for an account made meanwhile.
    holds(&["console.read", "files.read"]).await;
    let late = world.fleet.user("late").await;
    assert_problem(
        &look(&world, &token("late@example.test")).await,
        404,
        "not_found",
    );
    for email in ["late@example.test", "other@example.test"] {
        let reply = accept(&world, &token(email), "somebody").await;
        assert_problem(&reply, 404, "not_found");
    }
    let server = format!("/servers/{}", world.server);
    assert_status(&world.fleet.get(&late, &server).await, 404);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_may_not_be_shared_is_refused(pool: PgPool) {
    let world = World::new(&pool).await;
    let owner = &world.owner;
    let reply = invite(&world, owner, NEW, &["console.read"]).await;
    assert_problem(&reply, 409, "conflict");
    let smtp = set_up(&world.fleet).await;

    for permissions in [&["server.delete"][..], &["startup.command"][..], &[][..]] {
        let reply = invite(&world, owner, NEW, permissions).await;
        assert_invalid_fields(&reply, &["permissions"]);
    }
    for email in ["nobody", "a@example.test>,<b@example.test"] {
        let reply = invite(&world, owner, email, &["console.read"]).await;
        assert_invalid_fields(&reply, &["email"]);
    }
    assert_eq!(world.fleet.count("member_invites").await, 0);
    assert!(smtp.letters().is_empty());

    assert_status(&invite(&world, owner, NEW, &["console.read"]).await, 202);
    let token = smtp.wait(1).await[0].token("invite");
    let path = format!(
        "/servers/{}/member-invites/{}",
        world.server,
        open(&world, owner).await[0]["id"].as_str().expect("an ID")
    );
    assert_status(&delete(&world.fleet, owner, &path).await, 204);
    assert_problem(&delete(&world.fleet, owner, &path).await, 404, "not_found");
    assert_problem(&accept(&world, &token, "nina").await, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_has_twenty_open_invites_and_a_person_twenty_an_hour(pool: PgPool) {
    let (world, _smtp) = mail_world(&pool).await;
    let email = |n: usize| format!("guest{n}@example.test");
    for n in 0..20 {
        let reply = invite(&world, &world.owner, &email(n), &["console.read"]).await;
        assert_status(&reply, 202);
    }

    let reply = invite(&world, &world.owner, &email(20), &["console.read"]).await;
    assert_problem(&reply, 429, "rate_limited");

    let admin = &world.fleet.admin;
    let reply = invite(&world, admin, &email(20), &["console.read"]).await;
    assert_problem(&reply, 409, "conflict");
    // One that is open already is replaced.
    assert_status(
        &invite(&world, admin, &email(3), &["files.read"]).await,
        202,
    );
    assert_eq!(world.fleet.count("member_invites").await, 20);
}
