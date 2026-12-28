//! What holds for the API as a whole: unknown paths, wrong methods, health and the headers
//! on every response.

use std::collections::HashMap;

use axum::http::{Method, StatusCode, header};
use kurogane_db::PgPool;
use serde_json::json;

use crate::support::*;

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn unknown_api_paths_are_a_not_found_problem(pool: PgPool) {
    let panel = Panel::new(&pool);

    for path in [
        "/api",
        "/api/",
        "/api/v1",
        "/api/v1/nothing",
        "/api/v1/auth",
        "/api/v1/auth/session/extra",
        "/api/v2/auth/session",
        "/api/index.html",
    ] {
        let reply = panel.send(Call::get(path)).await;
        assert_eq!(reply.status.as_u16(), 404, "{path}: {reply:?}");
        assert_problem(&reply, 404, "not_found");
    }
    let write = Call::new(Method::POST, "/api/v1/nothing").origin(ORIGIN);
    assert_problem(&panel.send(write).await, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn wrong_methods_are_a_method_not_allowed_problem(pool: PgPool) {
    let panel = Panel::new(&pool);

    for (method, path) in [
        (Method::GET, "/api/v1/auth/login"),
        (Method::PUT, "/api/v1/auth/login"),
        (Method::GET, "/api/v1/auth/logout"),
        (Method::POST, "/api/v1/auth/session"),
        (Method::DELETE, "/api/v1/auth/session"),
        (Method::POST, "/api/v1/health"),
    ] {
        let label = format!("{method} {path}");
        let reply = panel.send(Call::new(method, path).origin(ORIGIN)).await;
        assert_eq!(reply.status.as_u16(), 405, "{label}: {reply:?}");
        assert_problem(&reply, 405, "method_not_allowed");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn health_reports_whether_the_database_answers(pool: PgPool) {
    let panel = Panel::new(&pool);

    let up = panel.send(Call::get("/api/v1/health")).await;
    assert_eq!(up.status, StatusCode::OK, "{up:?}");
    assert_eq!(up.media_type(), "application/json");
    assert_eq!(up.json(), json!({ "status": "ok" }));

    pool.close().await;
    let down = panel.send(Call::get("/api/v1/health")).await;
    assert_problem(&down, 503, "unavailable");
}

fn single_header<'a>(reply: &'a Reply, name: &str) -> &'a str {
    let values: Vec<_> = reply.headers.get_all(name).iter().collect();
    assert_eq!(values.len(), 1, "one {name} header: {reply:?}");
    values[0].to_str().expect("ASCII header")
}

pub fn assert_security_headers(label: &str, reply: &Reply) {
    assert_eq!(
        single_header(reply, "x-content-type-options"),
        "nosniff",
        "{label}"
    );
    assert_eq!(
        single_header(reply, "referrer-policy"),
        "same-origin",
        "{label}"
    );

    let policy: HashMap<&str, Vec<&str>> = single_header(reply, "content-security-policy")
        .split(';')
        .filter_map(|directive| {
            let mut words = directive.split_whitespace();
            Some((words.next()?, words.collect()))
        })
        .collect();
    for (directive, source) in [
        ("default-src", "'self'"),
        ("object-src", "'none'"),
        ("base-uri", "'self'"),
        ("form-action", "'self'"),
        ("frame-ancestors", "'none'"),
    ] {
        assert_eq!(
            policy.get(directive),
            Some(&vec![source]),
            "{label}: {directive} in {policy:?}"
        );
    }
    // Without its own directive, scripts fall back to default-src, checked above.
    for directive in ["script-src", "script-src-elem", "script-src-attr"] {
        for source in policy.get(directive).into_iter().flatten() {
            assert!(
                *source == "'self'"
                    || ["'sha256-", "'sha384-", "'sha512-"]
                        .iter()
                        .any(|hash| source.starts_with(hash)),
                "{label}: {directive} allows {source}"
            );
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn every_api_response_has_the_security_headers_and_is_not_stored(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let signed_in = panel.login("ada", PASSWORD).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{signed_in:?}");
    let token = signed_in.token();

    let mut replies = vec![
        ("sign-in", signed_in),
        ("session", panel.session(&token).await),
        ("sign-out", panel.logout(&token).await),
        ("401", panel.session(&token).await),
        ("wrong password", panel.login("ada", WRONG).await),
        ("422", panel.login("", "").await),
        (
            "400",
            panel
                .send(
                    Call::new(Method::POST, "/api/v1/auth/login")
                        .origin(ORIGIN)
                        .header("content-type", "application/json")
                        .body("{"),
                )
                .await,
        ),
        (
            "415",
            panel
                .send(Call::new(Method::POST, "/api/v1/auth/login").origin(ORIGIN))
                .await,
        ),
        (
            "403",
            panel
                .send(Call::new(Method::POST, "/api/v1/auth/logout"))
                .await,
        ),
        ("404", panel.send(Call::get("/api/v1/nothing")).await),
        ("405", panel.send(Call::get("/api/v1/auth/login")).await),
        ("health", panel.send(Call::get("/api/v1/health")).await),
    ];
    for _ in 0..9 {
        panel.login("ada", WRONG).await;
    }
    let limited = panel.login("ada", WRONG).await;
    assert_rate_limited(&limited);
    replies.push(("429", limited));

    for (label, reply) in &replies {
        assert_security_headers(label, reply);
        assert_eq!(
            single_header(reply, header::CACHE_CONTROL.as_str()),
            "no-store"
        );
    }
}

/// Built assets are checked in the browser tests, which have a built app to load.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn web_app_responses_have_the_security_headers(pool: PgPool) {
    let panel = Panel::new(&pool);

    for path in [
        "/",
        "/sign-in",
        "/servers/unknown",
        "/_app/immutable/missing.js",
    ] {
        let reply = panel.send(Call::get(path)).await;
        assert_security_headers(path, &reply);
    }
}
