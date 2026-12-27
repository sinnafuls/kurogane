//! Writes under `/api` must come from the panel's own origin.

use axum::http::{Method, StatusCode};
use kurogane_db::PgPool;

use crate::support::*;

/// Each of these differs from [`ORIGIN`], and some only just.
const FOREIGN: &[&str] = &[
    "",
    "null",
    "https://evil.example",
    "http://panel.example.test",
    "https://panel.example.test:8443",
    "https://panel.example.test:443",
    "https://panel.example.tes",
    "https://panel.example.testing",
    "https://panel.example.test.evil.example",
    "https://evil.panel.example.test",
    "https://panel.example.test@evil.example",
    "https://panel.example.test/",
    "https://PANEL.EXAMPLE.TEST",
    "https://panel.example.test https://evil.example",
    "https://panel.example.test, https://evil.example",
];

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sign_in_from_another_origin_is_refused_and_creates_nothing(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    let missing = panel
        .send(Call::login("ada", PASSWORD).without("origin"))
        .await;
    assert_problem(&missing, 403, "origin_mismatch");
    assert!(missing.session_cookies().is_empty());

    for origin in FOREIGN {
        let call = Call::login("ada", PASSWORD)
            .without("origin")
            .origin(origin);
        let reply = panel.send(call).await;
        assert_eq!(reply.status.as_u16(), 403, "{origin:?}: {reply:?}");
        assert_problem(&reply, 403, "origin_mismatch");
        assert!(reply.session_cookies().is_empty(), "{origin:?}");
    }
    assert!(sessions(&pool).await.is_empty());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sign_out_from_another_origin_is_refused_and_changes_nothing(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let token = panel.sign_in("ada").await;

    for origin in [None, Some("null"), Some("https://evil.example")] {
        let mut call = Call::new(Method::POST, "/api/v1/auth/logout").session(&token);
        if let Some(origin) = origin {
            call = call.origin(origin);
        }
        let reply = panel.send(call).await;
        assert_problem(&reply, 403, "origin_mismatch");
        assert!(reply.session_cookies().is_empty(), "{reply:?}");
    }
    assert_eq!(panel.session(&token).await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn every_write_under_api_needs_the_origin(pool: PgPool) {
    let panel = Panel::new(&pool);

    for (method, path) in [
        (Method::POST, "/api/v1/auth/login"),
        (Method::PUT, "/api/v1/auth/login"),
        (Method::DELETE, "/api/v1/auth/session"),
        (Method::POST, "/api/v1/health"),
        (Method::POST, "/api/v1/servers"),
        (Method::PATCH, "/api/v1/nothing/here"),
        (Method::DELETE, "/api/v2/anything"),
        (Method::POST, "/api/nothing"),
    ] {
        let label = format!("{method} {path}");
        for origin in [None, Some("https://evil.example")] {
            let mut call = Call::new(method.clone(), path);
            if let Some(origin) = origin {
                call = call.origin(origin);
            }
            let reply = panel.send(call).await;
            assert_eq!(reply.status.as_u16(), 403, "{label}: {reply:?}");
            assert_problem(&reply, 403, "origin_mismatch");
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_origin_is_checked_before_the_body(pool: PgPool) {
    let panel = Panel::new(&pool);
    let call = || Call::new(Method::POST, "/api/v1/auth/login").origin("https://evil.example");

    for request in [
        call()
            .header("content-type", "application/json")
            .body("not json"),
        call().header("content-type", "text/plain").body("x"),
        call()
            .header("content-type", "application/json")
            .body(r#"{"login":"","password":""}"#),
    ] {
        assert_problem(&panel.send(request).await, 403, "origin_mismatch");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_foreign_origin_is_refused_without_reaching_the_database(pool: PgPool) {
    let panel = Panel::new(&pool);
    pool.close().await;

    let login = panel
        .send(
            Call::login("ada", PASSWORD)
                .without("origin")
                .origin("https://evil.example"),
        )
        .await;
    assert_problem(&login, 403, "origin_mismatch");
    let logout = panel
        .send(Call::new(Method::POST, "/api/v1/auth/logout").session(&"A".repeat(43)))
        .await;
    assert_problem(&logout, 403, "origin_mismatch");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn refused_origins_do_not_count_toward_the_rate_limit(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    for _ in 0..35 {
        let call = Call::login("ada", WRONG)
            .without("origin")
            .origin("https://evil.example");
        assert_problem(&panel.send(call).await, 403, "origin_mismatch");
    }

    let reply = panel.login("ada", PASSWORD).await;
    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn reads_do_not_need_the_origin(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let token = panel.sign_in("ada").await;

    assert_eq!(panel.session(&token).await.status, StatusCode::OK);
    let foreign = Call::get("/api/v1/auth/session")
        .session(&token)
        .origin("https://evil.example");
    assert_eq!(panel.send(foreign).await.status, StatusCode::OK);
    let head = panel
        .send(Call::new(Method::HEAD, "/api/v1/auth/session").session(&token))
        .await;
    assert_eq!(head.status, StatusCode::OK, "{head:?}");
    let options = panel
        .send(Call::new(Method::OPTIONS, "/api/v1/auth/login"))
        .await;
    assert_ne!(options.status, StatusCode::FORBIDDEN, "{options:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_accepted_origin_is_that_of_the_public_url(pool: PgPool) {
    create_user(&pool, "ada");

    for (public_url, accepted, refused) in [
        (
            "http://localhost:8080",
            "http://localhost:8080",
            "http://127.0.0.1:8080",
        ),
        (
            "https://panel.example.test:8443/",
            "https://panel.example.test:8443",
            "https://panel.example.test",
        ),
        (
            "https://Panel.Example.Test:443/",
            "https://panel.example.test",
            "https://panel.example.test:443",
        ),
    ] {
        let panel = Panel::with(&pool, config(public_url, &[]));
        let call = |origin| {
            Call::login("ada", PASSWORD)
                .without("origin")
                .origin(origin)
        };
        let reply = panel.send(call(accepted)).await;
        assert_eq!(reply.status, StatusCode::OK, "{public_url}: {reply:?}");
        assert_problem(&panel.send(call(refused)).await, 403, "origin_mismatch");
    }
}
