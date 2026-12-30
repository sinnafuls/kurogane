//! `POST /api/v1/auth/login`: credentials, validation, body errors and what never leaves
//! the server.

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use kurogane_db::PgPool;
use serde_json::{Value, json};
use time::OffsetDateTime;

use crate::support::*;

fn members(value: &Value) -> Vec<&str> {
    let mut names: Vec<&str> = value
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    names.sort_unstable();
    names
}

fn post_login(content_type: Option<&str>, body: &str) -> Call {
    let call = Call::new(Method::POST, "/api/v1/auth/login")
        .origin(ORIGIN)
        .body(body);
    match content_type {
        Some(content_type) => call.header("content-type", content_type),
        None => call,
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn login_by_username_returns_the_session_info(pool: PgPool) {
    let email = create_user(&pool, "Ada");
    let panel = Panel::new(&pool);

    let reply = panel.login("Ada", PASSWORD).await;

    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    assert_eq!(reply.media_type(), "application/json");
    let body = reply.json();
    assert_eq!(
        members(&body),
        ["email", "expires_at", "two_factor_setup_required", "user"]
    );
    // The admin command makes an admin, and admins must use two-factor unless the rule says not.
    assert_eq!(body["two_factor_setup_required"], true);
    let user = &body["user"];
    assert_eq!(
        members(user),
        [
            "avatar",
            "created_at",
            "email",
            "id",
            "is_admin",
            "username"
        ]
    );
    assert!(user["avatar"].is_null());
    assert_eq!(user["username"], "Ada");
    assert_eq!(user["email"], email);
    assert_eq!(user["is_admin"], true);
    let id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users")
        .fetch_one(&pool)
        .await
        .expect("the user");
    assert_eq!(user["id"], id.to_string());
    assert!(close(
        timestamp(&user["created_at"]),
        OffsetDateTime::now_utc(),
        120
    ));
    let in_a_week = OffsetDateTime::now_utc() + time::Duration::days(7);
    assert!(
        close(timestamp(&body["expires_at"]), in_a_week, 120),
        "{body}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn login_accepts_the_email_address(pool: PgPool) {
    let email = create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    let reply = panel.login(&email, PASSWORD).await;

    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    assert_eq!(reply.json()["user"]["username"], "ada");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn login_ignores_letter_case_of_the_username_and_email(pool: PgPool) {
    let done = admin_create(&pool, "AdaLovelace", "Ada.Lovelace@Example.Test", PASSWORD);
    assert!(done.status.success(), "{done:?}");
    let panel = Panel::new(&pool);

    for name in [
        "adalovelace",
        "ADALOVELACE",
        "ada.lovelace@example.test",
        "ADA.LOVELACE@EXAMPLE.TEST",
    ] {
        let reply = panel.login(name, PASSWORD).await;
        assert_eq!(reply.status, StatusCode::OK, "{name}: {reply:?}");
        assert_eq!(reply.json()["user"]["username"], "AdaLovelace", "{name}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn login_ignores_spaces_around_the_username_and_email(pool: PgPool) {
    let email = create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    for name in ["  ada", "ada  ", "  ada  ", &format!("  {email}  ")] {
        let reply = panel.login(name, PASSWORD).await;
        assert_eq!(reply.status, StatusCode::OK, "{name:?}: {reply:?}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn password_is_matched_exactly_without_trimming_or_case_folding(pool: PgPool) {
    let done = admin_create(&pool, "ada", "ada@example.test", "  Spaced Passphrase  ");
    assert!(done.status.success(), "{done:?}");
    let panel = Panel::new(&pool);

    for wrong in [
        "Spaced Passphrase",
        "  Spaced Passphrase",
        "Spaced Passphrase  ",
        "  spaced passphrase  ",
    ] {
        let reply = panel.login("ada", wrong).await;
        assert_problem(&reply, 401, "invalid_credentials");
    }
    let reply = panel.login("ada", "  Spaced Passphrase  ").await;
    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn unknown_name_and_wrong_password_give_identical_responses(pool: PgPool) {
    let email = create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    let wrong = panel.login("ada", WRONG).await;
    assert_problem(&wrong, 401, "invalid_credentials");
    assert!(wrong.session_cookies().is_empty(), "{wrong:?}");

    for name in [
        "nobody",
        "nobody@example.test",
        email.as_str(),
        "ada' OR '1'='1",
    ] {
        let reply = panel.login(name, WRONG).await;
        assert_eq!(reply.status, wrong.status, "{name}");
        assert_eq!(reply.headers, wrong.headers, "{name}");
        assert_eq!(reply.body, wrong.body, "{name}");
    }
    assert!(sessions(&pool).await.is_empty());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn unknown_name_takes_about_as_long_as_a_wrong_password(pool: PgPool) {
    create_user(&pool, "ada");
    let mut panel = Panel::new(&pool);
    let mut known = Vec::new();
    let mut unknown = Vec::new();

    for round in 0..15 {
        // A new panel has counted no failures, which keeps the rate limit out of the way.
        if round % 9 == 0 {
            panel = Panel::new(&pool);
        }
        let mut attempts = [("ada", &mut known), ("nobody", &mut unknown)];
        // Neither name always goes second.
        if round % 2 == 1 {
            attempts.reverse();
        }
        for (name, times) in attempts {
            let started = Instant::now();
            let reply = panel.login(name, WRONG).await;
            times.push(started.elapsed());
            assert_problem(&reply, 401, "invalid_credentials");
        }
    }

    // Load from other tests falls on both names alike, and a median ignores the spikes. A
    // refusal that skips the password hash is many times faster than one that does not,
    // which is far outside this margin.
    let median = |times: &mut Vec<Duration>| {
        times.sort_unstable();
        times[times.len() / 2]
    };
    let (known, unknown) = (median(&mut known), median(&mut unknown));
    assert!(
        unknown * 3 > known && known * 3 > unknown,
        "median for an unknown name {unknown:?}, for a wrong password {known:?}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn password_hashing_does_not_block_the_async_thread(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let mut fastest_login = Duration::MAX;
    let mut shortest_stall = Duration::MAX;

    // This runtime has one thread, so hashing on it would stop the ticker for as long as
    // the hash takes, in every round.
    for _ in 0..5 {
        let started = Instant::now();
        let login = tokio::spawn({
            let panel = panel.clone();
            async move { panel.login("ada", PASSWORD).await }
        });
        let mut stall = Duration::ZERO;
        let mut last = Instant::now();
        while !login.is_finished() {
            tokio::time::sleep(Duration::from_millis(1)).await;
            stall = stall.max(last.elapsed());
            last = Instant::now();
        }
        fastest_login = fastest_login.min(started.elapsed());
        shortest_stall = shortest_stall.min(stall);
        let reply = login.await.expect("login task");
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    }

    assert!(
        shortest_stall * 2 < fastest_login,
        "the thread stalled for {shortest_stall:?} of a {fastest_login:?} login"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn empty_and_overlong_fields_are_each_reported(pool: PgPool) {
    let panel = Panel::new(&pool);
    let long_login = "a".repeat(255);
    let long_password = "a".repeat(1025);
    let cases: [(&str, &str, &[&str]); 7] = [
        ("", PASSWORD, &["login"]),
        ("   ", PASSWORD, &["login"]),
        (&long_login, PASSWORD, &["login"]),
        ("ada", "", &["password"]),
        ("ada", &long_password, &["password"]),
        ("", "", &["login", "password"]),
        (&long_login, &long_password, &["login", "password"]),
    ];

    for (login, password, fields) in cases {
        let reply = panel.login(login, password).await;
        assert_invalid_fields(&reply, fields);
        assert!(reply.session_cookies().is_empty());
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn fields_at_their_length_limits_are_accepted(pool: PgPool) {
    let panel = Panel::new(&pool);
    let cases = [
        ("a".to_owned(), "p".to_owned()),
        ("a".repeat(254), "p".repeat(1024)),
        // Characters, not bytes.
        ("é".repeat(254), "é".repeat(1024)),
        // The login is measured after trimming.
        (format!("  {}  ", "b".repeat(254)), "p".to_owned()),
        // The password is never trimmed, so spaces are a password.
        ("c".to_owned(), "   ".to_owned()),
    ];

    for (login, password) in cases {
        let reply = panel.login(&login, &password).await;
        assert_problem(&reply, 401, "invalid_credentials");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_body_that_is_not_a_login_request_is_a_bad_request(pool: PgPool) {
    let panel = Panel::new(&pool);

    for body in [
        "",
        "not json",
        r#"{"login":"ada","password":"#,
        "{}",
        r#"{"login":"ada"}"#,
        r#"{"password":"something-long-enough"}"#,
        r#"{"login":42,"password":"something-long-enough"}"#,
        r#"{"login":"ada","password":null}"#,
        r#"{"login":["ada"],"password":"something-long-enough"}"#,
        r#""ada""#,
    ] {
        let reply = panel.send(post_login(Some("application/json"), body)).await;
        assert_eq!(reply.status.as_u16(), 400, "{body:?}: {reply:?}");
        assert_problem(&reply, 400, "bad_request");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_body_that_is_not_declared_as_json_is_refused(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let body = json!({ "login": "ada", "password": PASSWORD }).to_string();

    for content_type in [
        None,
        Some("text/plain"),
        Some("application/x-www-form-urlencoded"),
        Some("multipart/form-data; boundary=x"),
    ] {
        let reply = panel.send(post_login(content_type, &body)).await;
        assert_eq!(reply.status.as_u16(), 415, "{content_type:?}: {reply:?}");
        assert_problem(&reply, 415, "unsupported_media_type");
    }
    assert!(sessions(&pool).await.is_empty());

    let reply = panel
        .send(post_login(Some("application/json; charset=utf-8"), &body))
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn no_response_carries_a_password_token_or_hash(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let secret = "a-secret-that-must-not-come-back";

    let signed_in = panel.login("ada", PASSWORD).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{signed_in:?}");
    let token = signed_in.token();
    let replies = [
        panel.session(&token).await,
        panel.login("ada", secret).await,
        panel.login("", secret).await,
        panel.login("ada", &secret.repeat(40)).await,
        panel
            .send(post_login(
                Some("application/json"),
                &format!(r#"{{"login":7,"password":"{secret}"}}"#),
            ))
            .await,
        panel.send(post_login(Some("text/plain"), secret)).await,
        panel
            .send(Call::login("ada", secret).origin("https://evil.example"))
            .await,
        panel.logout(&token).await,
    ];

    let hash: String = sqlx::query_scalar("SELECT password_hash FROM users")
        .fetch_one(&pool)
        .await
        .expect("password hash");
    let forbidden = [PASSWORD, secret, token.as_str(), hash.as_str(), "argon2"];
    let body = signed_in.text();
    for value in forbidden {
        assert!(
            !body.contains(value),
            "sign-in body carries {value}: {body}"
        );
    }
    for reply in &replies {
        let whole = format!("{:?}\n{}", reply.headers, reply.text());
        for value in forbidden {
            assert!(!whole.contains(value), "response carries {value}: {whole}");
        }
    }
}
