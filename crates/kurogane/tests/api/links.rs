//! Invite and password reset links, from `docs/api/accounts.md`.

use axum::http::Method;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use time::OffsetDateTime;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::{filenode::World, fleet::*, people::*, support::*};

const NEW_PASSWORD: &str = "another-long-password-7";

/// A different documentation address for each `n` below 200.
fn elsewhere(n: usize) -> String {
    format!("203.0.113.{}", n + 1)
}

/// The token of a link, which has to be an address of the panel's `page`.
fn token_of(link: &Value, page: &str) -> String {
    let url = link["url"].as_str().expect("a url");
    let token = url
        .strip_prefix(&format!("{ORIGIN}/{page}#"))
        .unwrap_or_else(|| panic!("not a link to /{page}: {url}"));
    assert!(token.len() >= 43, "less than 32 bytes: {url}");
    assert!(
        token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "{url}"
    );
    token.to_owned()
}

fn days_ahead(days: i64) -> OffsetDateTime {
    OffsetDateTime::now_utc() + time::Duration::days(days)
}

struct Invited {
    id: Uuid,
    token: String,
    body: Value,
}

async fn invite(fleet: &Fleet, email: &str, is_admin: bool) -> Invited {
    let body = json!({ "email": email, "is_admin": is_admin });
    let reply = fleet.post(&fleet.admin, "/admin/invites", &body).await;
    let body = assert_status(&reply, 201).json();
    Invited {
        id: uuid(&body["invite"]["id"]),
        token: token_of(&body["link"], "invite"),
        body,
    }
}

async fn reset_link(fleet: &Fleet, user: &User) -> String {
    let path = format!("/admin/users/{}/password-reset", user.id);
    let reply = fleet
        .request(Method::POST, &path, Some(&fleet.admin), None)
        .await;
    token_of(&assert_status(&reply, 201).json(), "reset-password")
}

/// What someone with a link sends; no session.
async fn public(fleet: &Fleet, path: &str, body: &Value) -> Reply {
    fleet.request(Method::POST, path, None, Some(body)).await
}

async fn look_invite(fleet: &Fleet, token: &str) -> Reply {
    public(fleet, "/auth/invite", &json!({ "token": token })).await
}

async fn accept_invite(fleet: &Fleet, token: &str, username: &str, password: &str) -> Reply {
    let body = json!({ "token": token, "username": username, "password": password });
    public(fleet, "/auth/invite/accept", &body).await
}

async fn look_reset(fleet: &Fleet, token: &str) -> Reply {
    public(fleet, "/auth/password-reset", &json!({ "token": token })).await
}

async fn accept_reset(fleet: &Fleet, token: &str, password: &str) -> Reply {
    let body = json!({ "token": token, "password": password });
    public(fleet, "/auth/password-reset/accept", &body).await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_invite_shows_its_address_and_makes_a_signed_in_account(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let invited = invite(&fleet, "ada@example.test", false).await;
    assert_eq!(invited.body["invite"]["email"], "ada@example.test");
    assert_eq!(invited.body["invite"]["is_admin"], false);
    let expires = timestamp(&invited.body["link"]["expires_at"]);
    assert!(close(expires, days_ahead(3), 120), "{}", invited.body);

    let shown = look_invite(&fleet, &invited.token).await;
    let shown = assert_status(&shown, 200).json();
    assert_eq!(shown["email"], "ada@example.test");
    assert_eq!(timestamp(&shown["expires_at"]), expires);
    assert_eq!(shown.as_object().map(|o| o.len()), Some(2), "{shown}");

    let reply = accept_invite(&fleet, &invited.token, "ada", PASSWORD).await;

    let session = assert_status(&reply, 200).json();
    assert_eq!(session["user"]["username"], "ada");
    assert_eq!(session["user"]["email"], "ada@example.test");
    assert_eq!(session["user"]["is_admin"], false);
    assert_eq!(session["two_factor_setup_required"], false);
    let current = fleet.panel.session(&reply.token()).await;
    assert_eq!(assert_status(&current, 200).json()["user"], session["user"]);
    fleet.panel.sign_in("ada").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_invited_admin_is_an_admin_and_has_to_set_up_two_factor(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let invited = invite(&fleet, "boss@example.test", true).await;

    let reply = accept_invite(&fleet, &invited.token, "boss", PASSWORD).await;

    let session = assert_status(&reply, 200).json();
    assert_eq!(session["user"]["is_admin"], true);
    assert_eq!(session["two_factor_setup_required"], true);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_link_is_stored_only_as_a_hash(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let invited = invite(&fleet, "grace@example.test", false).await;
    let reset = reset_link(&fleet, &ada).await;

    let database = dump_all(&fleet.pool).await;

    for token in [&invited.token, &reset] {
        assert!(!database.contains(token.as_str()), "stored in the clear");
    }
    let listed = fleet.get(&fleet.admin, "/admin/invites").await.text();
    assert!(!listed.contains(&invited.token), "shown again: {listed}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_link_that_cannot_be_used_is_not_said_why(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let used = invite(&fleet, "used@example.test", false).await;
    assert_status(
        &accept_invite(&fleet, &used.token, "used", PASSWORD).await,
        200,
    );
    let expired = invite(&fleet, "expired@example.test", false).await;
    execute(
        &fleet.pool,
        "UPDATE invites SET expires_at = now() - interval '1 hour' WHERE id = $1",
        expired.id,
    )
    .await;
    let withdrawn = invite(&fleet, "withdrawn@example.test", false).await;
    let path = format!("/admin/invites/{}", withdrawn.id);
    assert_status(&delete(&fleet, &fleet.admin, &path).await, 204);
    let replaced = invite(&fleet, "replaced@example.test", false).await;
    let replacement = invite(&fleet, "Replaced@Example.test", false).await;
    let ada = fleet.user("ada").await;
    let reset = reset_link(&fleet, &ada).await;

    let nothing = look_invite(&fleet, &"A".repeat(43)).await;
    assert_problem(&nothing, 404, "not_found");
    for (what, token) in [
        ("used", &used.token),
        ("expired", &expired.token),
        ("withdrawn", &withdrawn.token),
        ("replaced", &replaced.token),
        ("a reset link", &reset),
        ("empty", &String::new()),
    ] {
        let looked = look_invite(&fleet, token).await;
        assert_eq!(looked.status, 404, "{what}: {looked:?}");
        assert_eq!(looked.body, nothing.body, "{what}");
        let accepted = accept_invite(&fleet, token, "somebody", PASSWORD).await;
        assert_eq!(accepted.status, 404, "{what}: {accepted:?}");
        assert_eq!(accepted.body, nothing.body, "{what}");
        assert!(accepted.session_cookies().is_empty());
    }
    let listed = fleet.get(&fleet.admin, "/admin/invites").await.json();
    let listed: Vec<Uuid> = listed
        .as_array()
        .expect("a list")
        .iter()
        .map(|invite| uuid(&invite["id"]))
        .collect();
    assert_eq!(listed, [replacement.id], "only invites that still work");
    assert_status(&look_invite(&fleet, &replacement.token).await, 200);
    assert_problem(&delete(&fleet, &fleet.admin, &path).await, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_invite_is_not_used_up_by_a_refused_try(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    fleet.user("ada").await;
    let invited = invite(&fleet, "grace@example.test", false).await;

    let taken = accept_invite(&fleet, &invited.token, "Ada", PASSWORD).await;
    assert_problem(&taken, 409, "name_taken");
    let name = accept_invite(&fleet, &invited.token, "a@b", PASSWORD).await;
    assert_invalid_fields(&name, &["username"]);
    let short = accept_invite(&fleet, &invited.token, "grace", "eleven-char").await;
    assert_invalid_fields(&short, &["password"]);

    let reply = accept_invite(&fleet, &invited.token, "grace", "twelve-chars").await;
    assert_status(&reply, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_address_with_an_account_cannot_be_invited(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    fleet.user("ada").await;

    let body = json!({ "email": "ADA@example.test", "is_admin": false });
    let reply = fleet.post(&fleet.admin, "/admin/invites", &body).await;

    assert_problem(&reply, 409, "conflict");
    for email in ["", "no-at-sign", "@example.test"] {
        let body = json!({ "email": email, "is_admin": false });
        let reply = fleet.post(&fleet.admin, "/admin/invites", &body).await;
        assert_invalid_fields(&reply, &["email"]);
    }
    assert_eq!(fleet.count("invites").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_invite_for_an_address_that_has_an_account_by_now_is_a_conflict(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let invited = invite(&fleet, "grace@example.test", false).await;
    // The account is made some other way, with the invited address.
    fleet.user("grace").await;
    let users = fleet.count("users").await;

    let reply = accept_invite(&fleet, &invited.token, "another", PASSWORD).await;

    assert_problem(&reply, 409, "conflict");
    assert_eq!(fleet.count("users").await, users);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn invite_days_holds_for_links_made_from_then_on(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let before = invite(&fleet, "before@example.test", false).await;

    for days in [0, 2, 8, 30] {
        let body = json!({ "require_two_factor": "admins", "invite_days": days });
        let reply = put(&fleet, &fleet.admin, "/admin/sign-in-rules", &body).await;
        assert_invalid_fields(&reply, &["invite_days"]);
    }
    for days in [7, 1] {
        let body = json!({ "require_two_factor": "admins", "invite_days": days });
        let reply = put(&fleet, &fleet.admin, "/admin/sign-in-rules", &body).await;
        assert_eq!(assert_status(&reply, 200).json(), body);
        let email = format!("after{days}@example.test");
        let after = invite(&fleet, &email, false).await;
        let expires = timestamp(&after.body["link"]["expires_at"]);
        assert!(close(expires, days_ahead(days), 120), "{}", after.body);
    }
    let shown = look_invite(&fleet, &before.token).await.json();
    assert!(close(timestamp(&shown["expires_at"]), days_ahead(3), 120));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn one_invite_accepted_many_times_at_once_makes_one_account(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let invited = invite(&fleet, "ada@example.test", false).await;
    let users = fleet.count("users").await;

    let mut attempts = JoinSet::new();
    for n in 0..8 {
        let panel = fleet.panel.clone();
        let body = json!({
            "token": invited.token, "username": format!("ada{n}"), "password": PASSWORD
        });
        let call = page(Method::POST, "/auth/invite/accept", None)
            .json(&body)
            .from(&elsewhere(n));
        attempts.spawn(async move { panel.send(call).await });
    }
    let replies = attempts.join_all().await;

    let accepted = replies.iter().filter(|reply| reply.status == 200).count();
    assert_eq!(accepted, 1, "{replies:?}");
    for reply in replies.iter().filter(|reply| reply.status != 200) {
        assert_problem(reply, 404, "not_found");
    }
    assert_eq!(fleet.count("users").await, users + 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_reset_sets_the_password_ends_every_session_and_signs_nobody_in(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let second = session(&fleet.pool, ada.id).await;
    let token = reset_link(&fleet, &ada).await;
    let shown = assert_status(&look_reset(&fleet, &token).await, 200).json();
    assert_eq!(shown["username"], "ada");
    assert_eq!(shown.as_object().map(|o| o.len()), Some(2), "{shown}");
    assert!(close(timestamp(&shown["expires_at"]), days_ahead(1), 120));

    let reply = accept_reset(&fleet, &token, NEW_PASSWORD).await;

    assert_status(&reply, 204);
    assert!(
        reply.session_cookies().iter().all(|c| c.value.is_empty()),
        "signed in: {reply:?}"
    );
    for session in [&ada.token, &second] {
        assert_problem(&fleet.panel.session(session).await, 401, "unauthenticated");
    }
    assert_problem(
        &fleet.panel.login("ada", PASSWORD).await,
        401,
        "invalid_credentials",
    );
    assert_status(&fleet.panel.login("ada", NEW_PASSWORD).await, 200);
    assert_problem(&look_reset(&fleet, &token).await, 404, "not_found");
    let again = accept_reset(&fleet, &token, PASSWORD).await;
    assert_problem(&again, 404, "not_found");
    assert_status(&fleet.panel.session(&fleet.admin.token).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_reset_deletes_the_persons_api_keys_and_sftp_passwords(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let friend = fleet.user("friend").await;
    fleet
        .share(world.server, &friend, &["files.sftp", "files.read"])
        .await;
    let sftp = format!("/servers/{}/sftp", world.server);
    // A key and an SFTP password for each of two people.
    let mut held = Vec::new();
    for user in [&world.owner, &friend] {
        let key = make_key(fleet, user, &key_body(&["files.read"])).await;
        let path = format!("{sftp}/password");
        let made = fleet.request(Method::POST, &path, Some(user), None).await;
        let made = assert_status(&made, 201).json();
        let info = fleet.get(user, &sftp).await.json();
        held.push((
            key.key,
            info["username"].as_str().expect("a username").to_owned(),
            made["password"].as_str().expect("a password").to_owned(),
        ));
    }
    // Each password has let a client in, which the node goes on asking about.
    let mut open = Vec::new();
    for (_, name, password) in &held {
        let access = world.node.login(name, password, "192.0.2.5").await;
        assert!(access.allowed, "{name}: {access:?}");
        open.push(access);
    }
    let token = reset_link(fleet, &world.owner).await;
    // The link alone takes nothing away.
    assert_eq!(fleet.count("api_keys").await, 2);
    assert_eq!(fleet.count("sftp_credentials").await, 2);

    assert_status(&accept_reset(fleet, &token, NEW_PASSWORD).await, 204);

    for (access, kept) in open.iter().zip([false, true]) {
        let renewed = world
            .node
            .renew(&access.credential_id, &access.server_id)
            .await;
        assert_eq!(renewed.allowed, kept, "{renewed:?}");
    }
    for ((key, name, password), kept) in held.iter().zip([false, true]) {
        let call = keyed(Method::GET, "/servers", key);
        let status = if kept { 200 } else { 401 };
        assert_status(&fleet.panel.send(call).await, status);
        let access = world.node.login(name, password, "192.0.2.5").await;
        assert_eq!(access.allowed, kept, "{name}: {access:?}");
    }
    assert_eq!(fleet.count("api_keys").await, 1);
    assert_eq!(fleet.count("sftp_credentials").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_reset_leaves_two_factor_on(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    enable_two_factor(&fleet, &ada).await;
    let token = reset_link(&fleet, &ada).await;

    assert_status(&accept_reset(&fleet, &token, NEW_PASSWORD).await, 204);

    let reply = fleet.panel.login("ada", NEW_PASSWORD).await;
    assert_problem(&reply, 401, "two_factor_required");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_reset_link_is_replaced_and_expires(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let first = reset_link(&fleet, &ada).await;
    let second = reset_link(&fleet, &ada).await;
    assert_ne!(first, second);

    assert_problem(&look_reset(&fleet, &first).await, 404, "not_found");
    let reply = accept_reset(&fleet, &first, NEW_PASSWORD).await;
    assert_problem(&reply, 404, "not_found");
    let short = accept_reset(&fleet, &second, "eleven-char").await;
    assert_invalid_fields(&short, &["password"]);
    assert_status(&look_reset(&fleet, &second).await, 200);

    execute(
        &fleet.pool,
        "UPDATE password_resets SET expires_at = now() - interval '1 hour' WHERE user_id = $1",
        ada.id,
    )
    .await;
    assert_problem(&look_reset(&fleet, &second).await, 404, "not_found");
    let reply = accept_reset(&fleet, &second, NEW_PASSWORD).await;
    assert_problem(&reply, 404, "not_found");
    assert_status(&fleet.panel.login("ada", PASSWORD).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn one_reset_accepted_many_times_at_once_sets_one_password(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let token = reset_link(&fleet, &ada).await;

    let mut attempts = JoinSet::new();
    for n in 0..8 {
        let panel = fleet.panel.clone();
        let password = format!("{NEW_PASSWORD}-{n}");
        let call = page(Method::POST, "/auth/password-reset/accept", None)
            .json(&json!({ "token": token, "password": password }))
            .from(&elsewhere(n));
        attempts.spawn(async move { (password, panel.send(call).await) });
    }
    let replies = attempts.join_all().await;

    let winners: Vec<&str> = replies
        .iter()
        .filter(|(_, reply)| reply.status == 204)
        .map(|(password, _)| password.as_str())
        .collect();
    assert_eq!(winners.len(), 1, "{replies:?}");
    for (password, reply) in &replies {
        if reply.status != 204 {
            assert_problem(reply, 404, "not_found");
            let tried = fleet.panel.login("ada", password).await;
            assert_problem(&tried, 401, "invalid_credentials");
        }
    }
    assert_status(&fleet.panel.login("ada", winners[0]).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_sign_in_under_way_does_not_outlive_a_reset(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let mut accounts = Vec::new();
    for name in ["ada", "grace", "joan", "mary"] {
        let user = fleet.user(name).await;
        let token = reset_link(&fleet, &user).await;
        accounts.push((name, user, token));
    }

    for (round, (name, user, token)) in accounts.into_iter().enumerate() {
        let mut attempts = JoinSet::new();
        for n in 0..8 {
            let panel = fleet.panel.clone();
            let call = sign_in(name, PASSWORD, None, &elsewhere(round * 10 + n));
            attempts.spawn(async move {
                // Some before the reset, some while it runs.
                tokio::time::sleep(std::time::Duration::from_millis(5 * n as u64)).await;
                panel.send(call).await
            });
        }
        let reset = accept_reset(&fleet, &token, NEW_PASSWORD).await;
        let replies = attempts.join_all().await;

        assert_status(&reset, 204);
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1")
            .bind(user.id)
            .fetch_one(&fleet.pool)
            .await
            .expect("count");
        assert_eq!(left, 0, "{name}: a session survived: {replies:?}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn tries_at_links_count_by_address_with_sign_ins(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    fleet.user("ada").await;
    let invited = invite(&fleet, "grace@example.test", false).await;
    let from = async |path: &str, body: Value, peer: &str| {
        let call = page(Method::POST, path, None).json(&body).from(peer);
        fleet.panel.send(call).await
    };
    let wrong = "A".repeat(43);
    let paths = [
        ("/auth/invite", json!({ "token": wrong })),
        (
            "/auth/invite/accept",
            json!({ "token": wrong, "username": "x", "password": PASSWORD }),
        ),
        ("/auth/password-reset", json!({ "token": wrong })),
        (
            "/auth/password-reset/accept",
            json!({ "token": wrong, "password": PASSWORD }),
        ),
    ];

    for n in 0..30 {
        let (path, body) = &paths[n % paths.len()];
        let reply = from(path, body.clone(), "203.0.113.200").await;
        assert_problem(&reply, 404, "not_found");
    }

    for (path, body) in &paths {
        assert_rate_limited(&from(path, body.clone(), "203.0.113.200").await);
    }
    let right = json!({ "token": invited.token });
    assert_rate_limited(&from("/auth/invite", right.clone(), "203.0.113.200").await);
    let signing_in = sign_in("ada", PASSWORD, None, "203.0.113.200");
    assert_rate_limited(&fleet.panel.send(signing_in).await);
    assert_status(&from("/auth/invite", right, "203.0.113.201").await, 200);
}
