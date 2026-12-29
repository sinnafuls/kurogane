//! One's own password and sessions, from `docs/api/accounts.md`.

use axum::http::Method;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::{fleet::*, people::*, support::*};

const NEW_PASSWORD: &str = "another-long-password-7";

async fn change(fleet: &Fleet, user: &User, password: &str, new: &str) -> Reply {
    let body = json!({ "password": password, "new_password": new });
    put(fleet, user, "/account/password", &body).await
}

async fn listed(fleet: &Fleet, user: &User) -> Vec<Value> {
    let reply = fleet.get(user, "/account/sessions").await;
    assert_status(&reply, 200)
        .json()
        .as_array()
        .expect("a list")
        .clone()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_password_ends_the_other_sessions_and_keeps_keys_and_sftp(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let ada = fleet.user("ada").await;
    fleet.set_owner(server, &ada).await;
    let other = session(&fleet.pool, ada.id).await;
    let key = make_key(&fleet, &ada, &key_body(&["console.read"])).await;
    let path = format!("/servers/{server}/sftp/password");
    let reply = fleet.request(Method::POST, &path, Some(&ada), None).await;
    assert_status(&reply, 201);

    let reply = change(&fleet, &ada, PASSWORD, NEW_PASSWORD).await;

    assert_status(&reply, 204);
    assert_status(&fleet.get(&ada, "/account").await, 200);
    assert_problem(&fleet.panel.session(&other).await, 401, "unauthenticated");
    assert_problem(
        &fleet.panel.login("ada", PASSWORD).await,
        401,
        "invalid_credentials",
    );
    assert_status(&fleet.panel.login("ada", NEW_PASSWORD).await, 200);
    let call = keyed(Method::GET, "/servers", &key.key);
    assert_status(&fleet.panel.send(call).await, 200);
    assert_eq!(fleet.count("sftp_credentials").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_current_password_is_asked_and_the_new_one_has_rules(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;

    let wrong = change(&fleet, &ada, WRONG, NEW_PASSWORD).await;
    assert_invalid_fields(&wrong, &["password"]);
    for bad in ["eleven-char".to_owned(), "x".repeat(1025)] {
        let reply = change(&fleet, &ada, PASSWORD, &bad).await;
        assert_invalid_fields(&reply, &["new_password"]);
    }

    assert_status(&fleet.panel.login("ada", PASSWORD).await, 200);
    assert_status(&change(&fleet, &ada, PASSWORD, "twelve-chars").await, 204);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_password_voids_a_reset_link_not_yet_used(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let path = format!("/admin/users/{}/password-reset", ada.id);
    let reply = fleet
        .request(Method::POST, &path, Some(&fleet.admin), None)
        .await;
    let url = assert_status(&reply, 201).json()["url"]
        .as_str()
        .expect("a url")
        .to_owned();
    let token = url.split_once('#').expect("a token").1;

    assert_status(&change(&fleet, &ada, PASSWORD, NEW_PASSWORD).await, 204);

    for (path, body) in [
        ("/auth/password-reset", json!({ "token": token })),
        (
            "/auth/password-reset/accept",
            json!({ "token": token, "password": "a-third-password-9" }),
        ),
    ] {
        let reply = fleet.request(Method::POST, path, None, Some(&body)).await;
        assert_problem(&reply, 404, "not_found");
    }
    assert_status(&fleet.panel.login("ada", NEW_PASSWORD).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_sign_in_under_way_does_not_outlive_a_new_password(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    for (round, name) in ["ada", "grace", "joan", "mary"].into_iter().enumerate() {
        let user = fleet.user(name).await;
        let mut attempts = JoinSet::new();
        for n in 0..8 {
            let panel = fleet.panel.clone();
            let peer = format!("203.0.113.{}", round * 10 + n + 1);
            let call = sign_in(name, PASSWORD, None, &peer);
            attempts.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(5 * n as u64)).await;
                panel.send(call).await
            });
        }
        let changed = change(&fleet, &user, PASSWORD, NEW_PASSWORD).await;
        let replies = attempts.join_all().await;

        assert_status(&changed, 204);
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1")
            .bind(user.id)
            .fetch_one(&fleet.pool)
            .await
            .expect("count");
        assert_eq!(left, 1, "{name}: only the one that changed it: {replies:?}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_account_says_how_it_is_secured(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;

    let reply = fleet.get(&ada, "/account").await;

    let account = assert_status(&reply, 200).json();
    assert_eq!(account["user"]["id"], ada.id.to_string());
    assert_eq!(account["user"]["username"], "ada");
    assert_eq!(account["two_factor"], false);
    assert_eq!(account["two_factor_required"], false);
    assert_eq!(account["recovery_codes_left"], 0);
    let before = timestamp(&account["password_changed_at"]);

    assert_status(&change(&fleet, &ada, PASSWORD, NEW_PASSWORD).await, 204);

    let after = fleet.get(&ada, "/account").await.json();
    assert!(
        timestamp(&after["password_changed_at"]) != before,
        "{after}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_sessions_are_listed_latest_used_first_with_this_one_marked(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    age_sessions(&fleet.pool, 3600).await;
    let call = sign_in("ada", PASSWORD, None, "203.0.113.9").header("user-agent", "Laptop/1.0");
    let newer = fleet.panel.send(call).await.token();
    // Only a signed-in admin sees others; ada sees her own two.
    let user = User {
        id: ada.id,
        token: newer,
    };

    let sessions = listed(&fleet, &user).await;

    assert_eq!(sessions.len(), 2, "{sessions:?}");
    assert_eq!(sessions[0]["current"], true);
    assert_eq!(sessions[0]["ip"], "203.0.113.9");
    assert_eq!(sessions[0]["user_agent"], "Laptop/1.0");
    assert_eq!(sessions[1]["current"], false);
    assert!(
        timestamp(&sessions[0]["last_seen_at"]) > timestamp(&sessions[1]["last_seen_at"]),
        "{sessions:?}"
    );
    let text = serde_json::to_string(&sessions).expect("JSON");
    assert!(!text.contains(&user.token) && !text.contains(&ada.token));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn one_session_or_all_the_others_can_be_ended(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let second = session(&fleet.pool, ada.id).await;
    let third = session(&fleet.pool, ada.id).await;
    let grace = fleet.user("grace").await;
    let theirs = uuid(&listed(&fleet, &grace).await[0]["id"]);

    for id in [theirs, Uuid::now_v7()] {
        let path = format!("/account/sessions/{id}");
        assert_problem(&delete(&fleet, &ada, &path).await, 404, "not_found");
    }
    assert_status(&fleet.panel.session(&grace.token).await, 200);

    let on_second = User {
        id: ada.id,
        token: second.clone(),
    };
    let second_id = listed(&fleet, &on_second)
        .await
        .iter()
        .find(|session| session["current"] == true)
        .map(|session| uuid(&session["id"]))
        .expect("the current session");
    let path = format!("/account/sessions/{second_id}");
    assert_status(&delete(&fleet, &ada, &path).await, 204);
    assert_problem(&fleet.panel.session(&second).await, 401, "unauthenticated");
    assert_status(&fleet.panel.session(&third).await, 200);

    assert_status(&delete(&fleet, &ada, "/account/sessions").await, 204);
    assert_problem(&fleet.panel.session(&third).await, 401, "unauthenticated");
    assert_status(&fleet.panel.session(&ada.token).await, 200);
    assert_status(&fleet.panel.session(&grace.token).await, 200);
    assert_eq!(listed(&fleet, &ada).await.len(), 1);
}
