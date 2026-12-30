//! The address of an account, from `docs/api/email.md`: confirming and changing it, and what
//! a password reset does with one that nobody confirmed.

use std::time::Duration;

use axum::http::Method;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use tokio::time::sleep;

use crate::{
    email::{Smtp, confirmed, set_up},
    filenode::World,
    fleet::*,
    people::*,
    support::*,
};

const NEW: &str = "ada-new@example.test";
const NEXT: &str = "another-long-password-7";

async fn start(pool: &PgPool) -> (Fleet, User, Smtp) {
    let fleet = Fleet::start(pool).await;
    let ada = fleet.user("ada").await;
    let smtp = set_up(&fleet).await;
    (fleet, ada, smtp)
}

async fn change(fleet: &Fleet, user: &User, email: &str) -> Reply {
    let body = json!({ "email": email, "password": PASSWORD });
    put(fleet, user, "/account/email", &body).await
}

async fn send_link(fleet: &Fleet, user: &User) -> Reply {
    let path = "/account/email/confirm";
    fleet.request(Method::POST, path, Some(user), None).await
}

async fn public(fleet: &Fleet, path: &str, body: &Value) -> Reply {
    fleet.request(Method::POST, path, None, Some(body)).await
}

async fn look(fleet: &Fleet, token: &str) -> Reply {
    public(fleet, "/auth/email", &json!({ "token": token })).await
}

async fn confirm(fleet: &Fleet, token: &str) -> Reply {
    public(fleet, "/auth/email/confirm", &json!({ "token": token })).await
}

async fn account(fleet: &Fleet, user: &User) -> Value {
    let reply = fleet.get(user, "/account").await;
    assert_status(&reply, 200).json()
}

/// Asks for a reset and waits until the panel has looked at the account.
async fn ask_reset(fleet: &Fleet, email: &str) {
    let looked = async || {
        audited(&fleet.pool, "auth.password_reset_request")
            .await
            .len()
    };
    let before = looked().await;
    let body = json!({ "email": email });
    let reply = public(fleet, "/auth/password-reset/request", &body).await;
    assert_status(&reply, 202);
    while looked().await == before {
        sleep(Duration::from_millis(20)).await;
    }
}

async fn admin_reset_token(fleet: &Fleet, user: &User) -> String {
    let path = format!("/admin/users/{}/password-reset", user.id);
    let reply = fleet.post(&fleet.admin, &path, &json!({})).await;
    let made = assert_status(&reply, 201).json();
    let url = made["url"].as_str().expect("a link");
    url.split_once('#').expect("a token").1.to_owned()
}

async fn use_reset(fleet: &Fleet, token: &str) -> Reply {
    let body = json!({ "token": token, "password": NEXT });
    public(fleet, "/auth/password-reset/accept", &body).await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_reset_goes_only_to_a_confirmed_address(pool: PgPool) {
    let (fleet, ada, smtp) = start(&pool).await;
    let shown = account(&fleet, &ada).await;
    assert_eq!(shown["email_confirmed"], false);
    assert_eq!(shown["email_pending"], Value::Null);

    // Whoever reads mail at a mistyped address gets nothing.
    ask_reset(&fleet, "ada@example.test").await;
    sleep(Duration::from_millis(500)).await;
    assert!(smtp.letters().is_empty());
    assert_eq!(fleet.count("password_resets").await, 0);

    assert_status(&send_link(&fleet, &ada).await, 202);
    let letter = smtp.wait(1).await.remove(0);
    assert_eq!(letter.to, "ada@example.test");
    let token = letter.token("confirm-email");
    // A link for the address the account has is not a change that waits.
    assert_eq!(account(&fleet, &ada).await["email_pending"], Value::Null);
    let looked = look(&fleet, &token).await;
    let looked = assert_status(&looked, 200).json();
    assert_eq!(looked["username"], "ada");
    assert_eq!(looked["email"], "ada@example.test");

    assert_status(&confirm(&fleet, &token).await, 204);
    assert_problem(&confirm(&fleet, &token).await, 404, "not_found");
    assert_problem(&look(&fleet, &token).await, 404, "not_found");
    assert_eq!(account(&fleet, &ada).await["email_confirmed"], true);
    assert_problem(&send_link(&fleet, &ada).await, 409, "conflict");
    let users = fleet.get(&fleet.admin, "/admin/users?q=ada").await.json();
    assert_eq!(users["items"][0]["email_confirmed"], true);
    assert_eq!(audited(&fleet.pool, "auth.email_confirm").await.len(), 1);

    ask_reset(&fleet, "ada@example.test").await;
    smtp.wait(2).await.remove(1).token("reset-password");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_address_changes_when_the_link_to_the_new_one_is_used(pool: PgPool) {
    let (fleet, ada, smtp) = start(&pool).await;
    confirmed(&fleet.pool, ada.id).await;
    let reset = admin_reset_token(&fleet, &ada).await;

    let reply = change(&fleet, &ada, &format!(" {NEW} ")).await;

    assert_status(&reply, 202);
    let letter = smtp.wait(1).await.remove(0);
    assert_eq!(letter.to, NEW);
    let shown = account(&fleet, &ada).await;
    assert_eq!(shown["user"]["email"], "ada@example.test");
    assert_eq!(shown["email_pending"], NEW);
    let asked = audited(&fleet.pool, "account.email").await;
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["details"], json!({}));

    assert_status(&confirm(&fleet, &letter.token("confirm-email")).await, 204);

    let shown = account(&fleet, &ada).await;
    assert_eq!(shown["user"]["email"], NEW);
    assert_eq!(shown["email_confirmed"], true);
    assert_eq!(shown["email_pending"], Value::Null);
    assert_problem(&use_reset(&fleet, &reset).await, 404, "not_found");
    let told = smtp.wait(2).await.remove(1);
    assert_eq!(told.to, "ada@example.test");
    let text = told.text();
    assert!(!text.contains(NEW) && !text.contains("http"), "{text}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_link_expires_and_is_voided(pool: PgPool) {
    let (fleet, ada, smtp) = start(&pool).await;
    // The token of the letter after `count` others.
    let asked = async |user: &User, email: &str, count: usize| {
        assert_status(&change(&fleet, user, email).await, 202);
        smtp.wait(count + 1)
            .await
            .remove(count)
            .token("confirm-email")
    };
    let dead = async |token: &str| {
        assert_problem(&look(&fleet, token).await, 404, "not_found");
        assert_problem(&confirm(&fleet, token).await, 404, "not_found");
    };

    let expired = asked(&ada, NEW, 0).await;
    execute(
        &fleet.pool,
        "UPDATE email_confirmations SET expires_at = now() WHERE user_id = $1",
        ada.id,
    )
    .await;
    dead(&expired).await;
    assert_eq!(account(&fleet, &ada).await["email_pending"], Value::Null);

    let older = asked(&ada, NEW, 1).await;
    let newer = asked(&ada, NEW, 2).await;
    dead(&older).await;
    assert_status(&delete(&fleet, &ada, "/account/email/pending").await, 204);
    dead(&newer).await;

    let by_reset = asked(&ada, NEW, 3).await;
    let reset = admin_reset_token(&fleet, &ada).await;
    assert_status(&use_reset(&fleet, &reset).await, 204);
    dead(&by_reset).await;

    let bob = fleet.user("bob").await;
    let by_password = asked(&bob, "bob-new@example.test", 4).await;
    let body = json!({ "password": PASSWORD, "new_password": NEXT });
    assert_status(&put(&fleet, &bob, "/account/password", &body).await, 204);
    dead(&by_password).await;

    let cleo = fleet.user("cleo").await;
    let by_admin = asked(&cleo, "cleo-new@example.test", 5).await;
    let path = format!("/admin/users/{}", cleo.id);
    let body = json!({ "email": "cleo-right@example.test" });
    assert_status(&patch(&fleet, &fleet.admin, &path, &body).await, 200);
    dead(&by_admin).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_address_in_use_is_not_given_away(pool: PgPool) {
    let (fleet, ada, smtp) = start(&pool).await;
    let bob = fleet.user("bob").await;

    // The same answer and the same state as for a free address; the owner of it is told.
    let reply = change(&fleet, &ada, "BOB@example.test").await;
    assert_status(&reply, 202);
    assert!(reply.body.is_empty());
    let shown = account(&fleet, &ada).await;
    assert_eq!(shown["email_pending"], "BOB@example.test");
    let letter = smtp.wait(1).await.remove(0);
    assert_eq!(letter.to, "BOB@example.test");
    let text = letter.text();
    for word in ["http", "ada", "bob"] {
        assert!(!text.contains(word), "{text}");
    }

    // Two accounts hold a link for one free address and use them at once.
    assert_status(&change(&fleet, &ada, NEW).await, 202);
    let first = smtp.wait(2).await.remove(1).token("confirm-email");
    assert_status(&change(&fleet, &bob, NEW).await, 202);
    let second = smtp.wait(3).await.remove(2).token("confirm-email");
    let (a, b) = tokio::join!(confirm(&fleet, &first), confirm(&fleet, &second));
    let (lost, token) = if a.status == 204 {
        (b, second)
    } else {
        assert_status(&b, 204);
        (a, first)
    };
    assert_problem(&lost, 409, "conflict");
    assert_status(&look(&fleet, &token).await, 200);
    let holders: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE email = $1")
        .bind(NEW)
        .fetch_one(&fleet.pool)
        .await
        .expect("count");
    assert_eq!(holders, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn changing_it_takes_the_password_a_session_and_is_limited(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    assert_problem(&change(&fleet, &ada, NEW).await, 409, "conflict");
    assert_problem(&send_link(&fleet, &ada).await, 409, "conflict");
    let smtp = set_up(&fleet).await;
    assert_invalid_fields(&change(&fleet, &ada, "not an address").await, &["email"]);

    let key = make_key(&fleet, &ada, &key_body(&["console.read"])).await;
    for (method, path) in [
        (Method::PUT, "/account/email"),
        (Method::POST, "/account/email/confirm"),
        (Method::DELETE, "/account/email/pending"),
    ] {
        let call =
            keyed(method, path, &key.key).json(&json!({ "email": NEW, "password": PASSWORD }));
        assert_problem(&fleet.panel.send(call).await, 403, "forbidden");
    }

    // Five letters an hour, whether or not the address has an account.
    fleet.user("bob").await;
    for email in [NEW, "bob@example.test", NEW, NEW] {
        assert_status(&change(&fleet, &ada, email).await, 202);
    }
    assert_status(&send_link(&fleet, &ada).await, 202);
    let sixth = change(&fleet, &ada, "bob@example.test").await;
    assert_problem(&sixth, 429, "rate_limited");
    assert_problem(&send_link(&fleet, &ada).await, 429, "rate_limited");
    smtp.wait(5).await;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(smtp.letters().len(), 5);

    // Wrong passwords count as elsewhere.
    let wrong = json!({ "email": NEW, "password": WRONG });
    let mut refused = put(&fleet, &ada, "/account/email", &wrong).await;
    assert_invalid_fields(&refused, &["password"]);
    for _ in 0..20 {
        refused = put(&fleet, &ada, "/account/email", &wrong).await;
    }
    assert_rate_limited(&refused);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_corrects_an_address(pool: PgPool) {
    let (fleet, ada, smtp) = start(&pool).await;
    fleet.user("bob").await;
    let admin = &fleet.admin;
    let path = format!("/admin/users/{}", ada.id);
    let invite = json!({ "email": NEW, "is_admin": false });
    assert_status(&fleet.post(admin, "/admin/invites", &invite).await, 201);

    assert_invalid_fields(&patch(&fleet, admin, &path, &json!({})).await, &["email"]);
    let bad = json!({ "email": "nowhere" });
    assert_invalid_fields(&patch(&fleet, admin, &path, &bad).await, &["email"]);
    let taken = json!({ "email": "Bob@example.test" });
    assert_problem(&patch(&fleet, admin, &path, &taken).await, 409, "conflict");

    confirmed(&fleet.pool, ada.id).await;
    let reset = admin_reset_token(&fleet, &ada).await;
    let reply = patch(&fleet, admin, &path, &json!({ "email": NEW })).await;

    let entry = assert_status(&reply, 200).json();
    assert_eq!(entry["user"]["email"], NEW);
    assert_eq!(entry["email_confirmed"], false);
    assert_problem(&use_reset(&fleet, &reset).await, 404, "not_found");
    assert_eq!(smtp.wait(1).await.remove(0).to, "ada@example.test");
    assert_eq!(audited(&fleet.pool, "user.email").await.len(), 1);
    assert_eq!(fleet.count("invites").await, 1, "the invite stays");

    // Unconfirmed now, so the next correction tells nobody, and needs no email set up.
    assert_status(&delete(&fleet, admin, "/admin/email").await, 204);
    let body = json!({ "email": "ada-third@example.test" });
    assert_status(&patch(&fleet, admin, &path, &body).await, 200);
    assert_eq!(smtp.letters().len(), 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_invite_that_went_by_letter_only_confirms_the_address(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let smtp = set_up(fleet).await;
    let invite = async |email: &str, send: bool| {
        let body = json!({ "email": email, "is_admin": false, "send": send });
        let reply = fleet.post(&fleet.admin, "/admin/invites", &body).await;
        assert_status(&reply, 201).json()
    };
    let accept = async |token: &str, name: &str| {
        let body = json!({ "token": token, "username": name, "password": PASSWORD });
        assert_status(&public(fleet, "/auth/invite/accept", &body).await, 200);
    };

    invite("sent@example.test", true).await;
    let token = smtp.wait(1).await.remove(0).token("invite");
    accept(&token, "sent").await;

    // A second invite without `send` shows the link to the admin.
    invite("copied@example.test", true).await;
    smtp.wait(2).await;
    let made = invite("copied@example.test", false).await;
    let url = made["link"]["url"].as_str().expect("a link");
    accept(url.split_once('#').expect("a token").1, "copied").await;

    let path = format!("/servers/{}/member-invites", world.server);
    let body = json!({ "email": "guest@example.test", "permissions": ["console.read"] });
    assert_status(&fleet.post(&world.owner, &path, &body).await, 202);
    let token = smtp.wait(3).await.remove(2).token("invite");
    accept(&token, "guest").await;

    let confirmed: Vec<(String, bool)> = sqlx::query_as(
        "SELECT username, email_confirmed_at IS NOT NULL FROM users \
         WHERE username IN ('sent', 'copied', 'guest') ORDER BY username",
    )
    .fetch_all(&fleet.pool)
    .await
    .expect("users");
    let expected = [("copied", false), ("guest", true), ("sent", true)];
    assert_eq!(confirmed, expected.map(|(n, c)| (n.to_owned(), c)));
}
