//! The session cookie, the stored row, sign-out and both lifetime limits.

use axum::http::{Method, StatusCode, header};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use kurogane_db::PgPool;
use time::{Duration, OffsetDateTime};

use crate::support::*;

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sign_in_sets_exactly_the_specified_cookie(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    let reply = panel.login("ada", PASSWORD).await;

    let cookie = reply.session_cookie();
    let attributes: Vec<(&str, &str)> = cookie
        .attributes
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    assert_eq!(
        attributes,
        [
            ("httponly", ""),
            ("max-age", "2592000"),
            ("path", "/"),
            ("samesite", "Lax"),
            ("secure", ""),
        ]
    );
    assert_eq!(reply.headers.get_all(header::SET_COOKIE).iter().count(), 1);
    assert_eq!(cookie.value.len(), 43, "32 bytes without padding");
    let bytes = URL_SAFE_NO_PAD
        .decode(&cookie.value)
        .expect("base64url without padding");
    assert_eq!(bytes.len(), 32);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn database_holds_only_the_sha256_of_the_cookie_value(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    let token = panel.sign_in("ada").await;

    assert_eq!(only_session(&pool).await.token_hash, token_hash(&token));
    let decoded: String = URL_SAFE_NO_PAD
        .decode(&token)
        .expect("base64url")
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let stored: Vec<String> =
        sqlx::query_scalar("SELECT s::text FROM sessions s UNION ALL SELECT u::text FROM users u")
            .fetch_all(&pool)
            .await
            .expect("rows as text");
    for row in stored {
        assert!(!row.contains(&token), "{row}");
        assert!(!row.contains(&decoded), "{row}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn new_session_records_the_client_and_a_seven_day_expiry(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    let reply = panel
        .send(
            Call::login("ada", PASSWORD)
                .from("192.0.2.44")
                .header("user-agent", "kurogane-test/1.0"),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");

    let row = only_session(&pool).await;
    assert_eq!(row.last_ip, "192.0.2.44");
    assert_eq!(row.user_agent, "kurogane-test/1.0");
    assert!(
        close(row.created_at, OffsetDateTime::now_utc(), 60),
        "{row:?}"
    );
    assert!(
        close(row.last_seen_at, OffsetDateTime::now_utc(), 60),
        "{row:?}"
    );
    assert!(
        close(
            row.expires_at,
            OffsetDateTime::now_utc() + Duration::days(7),
            60
        ),
        "{row:?}"
    );
    assert!(close(
        timestamp(&reply.json()["expires_at"]),
        row.expires_at,
        1
    ));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn every_sign_in_creates_its_own_session(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    let first = panel.sign_in("ada").await;
    let second = panel.sign_in("ada").await;

    assert_ne!(first, second);
    assert_eq!(sessions(&pool).await.len(), 2);
    assert_eq!(panel.session(&first).await.status, StatusCode::OK);
    assert_eq!(panel.session(&second).await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn signing_in_while_signed_in_ends_the_old_session(pool: PgPool) {
    create_user(&pool, "ada");
    create_user(&pool, "grace");
    let panel = Panel::new(&pool);

    let mut old = panel.sign_in("ada").await;
    for name in ["ada", "grace"] {
        let reply = panel.send(Call::login(name, PASSWORD).session(&old)).await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        let new = reply.token();

        assert_ne!(new, old);
        assert_problem(&panel.session(&old).await, 401, "unauthenticated");
        assert_eq!(panel.session(&new).await.json()["user"]["username"], name);
        assert_eq!(only_session(&pool).await.token_hash, token_hash(&new));
        old = new;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_failed_sign_in_leaves_the_held_session_alone(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let token = panel.sign_in("ada").await;

    let reply = panel.send(Call::login("ada", WRONG).session(&token)).await;

    assert_problem(&reply, 401, "invalid_credentials");
    assert!(reply.session_cookies().is_empty(), "{reply:?}");
    assert_eq!(panel.session(&token).await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_cookie_chosen_by_the_client_is_never_adopted(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let planted = URL_SAFE_NO_PAD.encode([7u8; 32]);

    let reply = panel
        .send(Call::login("ada", PASSWORD).session(&planted))
        .await;

    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    assert_ne!(reply.token(), planted);
    assert_problem(&panel.session(&planted).await, 401, "unauthenticated");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn session_endpoint_returns_the_signed_in_user_without_setting_a_cookie(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let signed_in = panel.login("ada", PASSWORD).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{signed_in:?}");
    let token = signed_in.token();

    let reply = panel.session(&token).await;
    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    assert_eq!(reply.media_type(), "application/json");
    assert_eq!(reply.json()["user"], signed_in.json()["user"]);
    assert!(close(
        timestamp(&reply.json()["expires_at"]),
        only_session(&pool).await.expires_at,
        1
    ));
    assert!(reply.headers.get(header::SET_COOKIE).is_none(), "{reply:?}");

    // Not even when this use moves the expiry forward.
    age_sessions(&pool, 6 * DAY).await;
    let reply = panel.session(&token).await;
    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    assert!(reply.headers.get(header::SET_COOKIE).is_none(), "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn session_endpoint_refuses_requests_without_a_valid_cookie(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let token = panel.sign_in("ada").await;
    let unknown = URL_SAFE_NO_PAD.encode([9u8; 32]);

    let calls = [
        ("no cookie".to_owned(), None),
        (
            "unknown token".to_owned(),
            Some(format!("{COOKIE}={unknown}")),
        ),
        ("empty value".to_owned(), Some(format!("{COOKIE}="))),
        (
            "malformed value".to_owned(),
            Some(format!("{COOKIE}=not!a!token")),
        ),
        (
            "padded value".to_owned(),
            Some(format!("{COOKIE}={token}=")),
        ),
        (
            "truncated value".to_owned(),
            Some(format!("{COOKIE}={}", &token[..42])),
        ),
        (
            "name without prefix".to_owned(),
            Some(format!("kurogane_session={token}")),
        ),
    ];
    for (case, cookie) in calls {
        let mut call = Call::get("/api/v1/auth/session");
        if let Some(cookie) = cookie {
            call = call.header("cookie", &cookie);
        }
        let reply = panel.send(call).await;
        assert_eq!(reply.status.as_u16(), 401, "{case}: {reply:?}");
        assert_problem(&reply, 401, "unauthenticated");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn first_well_formed_session_cookie_is_used(pool: PgPool) {
    create_user(&pool, "ada");
    create_user(&pool, "grace");
    let panel = Panel::new(&pool);
    let ada = panel.sign_in("ada").await;
    let grace = panel.sign_in("grace").await;
    let unknown = URL_SAFE_NO_PAD.encode([9u8; 32]);
    let send = async |cookie: String| {
        panel
            .send(Call::get("/api/v1/auth/session").header("cookie", &cookie))
            .await
    };

    for (cookie, user) in [
        (format!("theme=dark; {COOKIE}={ada}; other=1"), "ada"),
        (format!("{COOKIE}={ada}; {COOKIE}={grace}"), "ada"),
        (format!("{COOKIE}={grace}; {COOKIE}={ada}"), "grace"),
        (format!("{COOKIE}=junk; {COOKIE}={ada}"), "ada"),
        (format!("{COOKIE}=; {COOKIE}={grace}"), "grace"),
    ] {
        let reply = send(cookie.clone()).await;
        assert_eq!(reply.status, StatusCode::OK, "{cookie}: {reply:?}");
        assert_eq!(reply.json()["user"]["username"], user, "{cookie}");
    }

    // A well-formed but unknown token is the one that counts when it comes first.
    let reply = send(format!("{COOKIE}={unknown}; {COOKIE}={ada}")).await;
    assert_problem(&reply, 401, "unauthenticated");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sign_out_deletes_the_session_and_clears_the_cookie(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let token = panel.sign_in("ada").await;
    let elsewhere = panel.sign_in("ada").await;

    let reply = panel.logout(&token).await;

    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{reply:?}");
    assert!(reply.body.is_empty());
    let cookie = reply.session_cookie();
    assert_eq!(cookie.value, "");
    // A browser ignores a __Host- cookie, even a clearing one, without these.
    assert!(cookie.attribute("secure").is_some(), "{cookie:?}");
    assert_eq!(cookie.attribute("path"), Some("/"), "{cookie:?}");
    assert_eq!(cookie.attribute("domain"), None, "{cookie:?}");
    assert!(
        cookie.attribute("max-age") == Some("0")
            || cookie
                .attribute("expires")
                .is_some_and(|date| date.contains("1970")),
        "the cookie is not expired: {cookie:?}"
    );
    assert_problem(&panel.session(&token).await, 401, "unauthenticated");
    assert_eq!(only_session(&pool).await.token_hash, token_hash(&elsewhere));
    assert_eq!(panel.session(&elsewhere).await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sign_out_succeeds_when_there_is_nothing_to_sign_out_of(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let token = panel.sign_in("ada").await;
    let other = panel.sign_in("ada").await;

    assert_eq!(panel.logout(&token).await.status, StatusCode::NO_CONTENT);
    assert_eq!(panel.logout(&token).await.status, StatusCode::NO_CONTENT);
    assert_eq!(panel.logout("junk").await.status, StatusCode::NO_CONTENT);
    let reply = panel.send(Call::logout()).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{reply:?}");
    age_sessions(&pool, 8 * DAY).await;
    assert_eq!(panel.logout(&other).await.status, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn session_ends_seven_days_after_its_last_use(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let kept = panel.sign_in("ada").await;

    age_sessions(&pool, 7 * DAY - 60).await;
    assert_eq!(panel.session(&kept).await.status, StatusCode::OK);

    age_sessions(&pool, 7 * DAY + 60).await;
    assert_problem(&panel.session(&kept).await, 401, "unauthenticated");
    // Asking again does not revive it.
    assert_problem(&panel.session(&kept).await, 401, "unauthenticated");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_idle_limit_holds_even_when_the_stored_expiry_is_later(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let token = panel.sign_in("ada").await;
    sqlx::query(
        "UPDATE sessions SET created_at = created_at - interval '8 days', \
         last_seen_at = last_seen_at - interval '8 days'",
    )
    .execute(&pool)
    .await
    .expect("age the last use");
    assert_problem(&panel.session(&token).await, 401, "unauthenticated");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_expired_session_does_not_prevent_signing_in_again(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let old = panel.sign_in("ada").await;
    age_sessions(&pool, 31 * DAY).await;

    let reply = panel.send(Call::login("ada", PASSWORD).session(&old)).await;

    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    assert_eq!(panel.session(&reply.token()).await.status, StatusCode::OK);
    assert_problem(&panel.session(&old).await, 401, "unauthenticated");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn use_extends_a_session_but_never_past_thirty_days(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let token = panel.sign_in("ada").await;
    let check = async |day: i64| {
        let reply = panel.session(&token).await;
        assert_eq!(reply.status, StatusCode::OK, "day {day}: {reply:?}");
        let row = only_session(&pool).await;
        let limit = row.created_at + Duration::days(30);
        let expected = (OffsetDateTime::now_utc() + Duration::days(7)).min(limit);
        assert!(close(row.expires_at, expected, 120), "day {day}: {row:?}");
        assert!(row.expires_at <= limit + Duration::seconds(1), "{row:?}");
        assert!(close(
            timestamp(&reply.json()["expires_at"]),
            row.expires_at,
            1
        ));
    };

    for day in [6, 12, 18, 24] {
        age_sessions(&pool, 6 * DAY).await;
        check(day).await;
    }
    age_sessions(&pool, 6 * DAY - 60).await;
    check(30).await;

    // Used a moment ago, but signed in more than 30 days ago.
    age_sessions(&pool, 120).await;
    assert_problem(&panel.session(&token).await, 401, "unauthenticated");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn session_details_are_refreshed_at_most_once_a_minute(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let reply = panel
        .send(Call::login("ada", PASSWORD).header("user-agent", "first"))
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    let token = reply.token();
    let elsewhere = || {
        Call::new(Method::GET, "/api/v1/auth/session")
            .session(&token)
            .from("192.0.2.99")
            .header("user-agent", "second")
    };

    age_sessions(&pool, 30).await;
    let before = only_session(&pool).await;
    assert_eq!(panel.send(elsewhere()).await.status, StatusCode::OK);
    assert_eq!(only_session(&pool).await, before);

    age_sessions(&pool, 35).await;
    assert_eq!(panel.send(elsewhere()).await.status, StatusCode::OK);
    let after = only_session(&pool).await;
    assert!(
        close(after.last_seen_at, OffsetDateTime::now_utc(), 30),
        "{after:?}"
    );
    assert!(
        close(
            after.expires_at,
            OffsetDateTime::now_utc() + Duration::days(7),
            30
        ),
        "{after:?}"
    );
    assert_eq!(after.last_ip, "192.0.2.99");
    assert_eq!(after.user_agent, "second");
}
