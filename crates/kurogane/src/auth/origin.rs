use axum::{
    extract::{Request, State},
    http::{HeaderValue, Method, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use kurogane_core::ErrorCode;

use super::caller::names_a_key;
use crate::{AppState, Problem};

/// Guards everything under `/api`, whether or not a route exists there: refuses requests
/// that could change something unless a page of the panel sent them, and forbids caching.
/// A request for an upgrade counts as one: what it opens can carry writes, and a browser lets
/// any site open a WebSocket here with the user's cookie.
pub async fn guard_api(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path != "/api" && !path.starts_with("/api/") {
        return next.run(request).await;
    }
    // Whatever the header says, so that no spelling of it gets past. HTTP/2 asks with a
    // CONNECT, which is not among the safe methods anyway.
    let safe = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    ) && !request.headers().contains_key(header::UPGRADE);
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    let ours = matches!(
        (origins.next(), origins.next()),
        (Some(origin), None) if origin.as_bytes() == state.config.origin().as_bytes()
    );
    // The panel's logo and icon and people's pictures say in their address which picture they
    // are, so their handlers decide how long they are kept. So does the public status page, which
    // is the same for everyone.
    let picture = safe
        && (matches!(
            path,
            "/api/v1/branding/logo" | "/api/v1/branding/icon" | "/api/v1/status"
        )
            || path
                .strip_prefix("/api/v1/users/")
                .and_then(|rest| rest.strip_suffix("/avatar"))
                .is_some_and(|id| !id.contains('/')));
    // Such a request is never judged by its cookies, so another site gains nothing by it.
    let keyed = names_a_key(request.headers());
    // A push comes from a Git server, is judged by its signature alone and never by cookies.
    let pushed = *request.method() == Method::POST
        && !request.headers().contains_key(header::UPGRADE)
        && path.starts_with("/api/v1/hooks/git/");
    let mut response = if safe || ours || keyed || pushed {
        next.run(request).await
    } else {
        Problem::new(
            ErrorCode::OriginMismatch,
            "This request did not come from the panel's own address.",
        )
        .into_response()
    };
    if !(picture && response.status().is_success()) {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use crate::{AppState, Config, router};

    #[tokio::test]
    async fn every_write_under_api_needs_the_exact_origin() {
        let config = Config {
            listen: ([127, 0, 0, 1], 0).into(),
            public_url: "http://localhost:8081".parse().expect("url"),
            trusted_proxies: Vec::new(),
            data_dir: "unused".into(),
            node_listen: ([127, 0, 0, 1], 0).into(),
            node_address: None,
            source_url: None,
        };
        // Never connects: the check must answer before anything needs the database.
        let db = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(50))
            .connect_lazy("postgres://localhost:1/none")
            .expect("address");
        let app = router(AppState::new(db, config));
        let send = async |method: &str, path: &str, origins: &[&str]| {
            let mut request = Request::builder().method(method).uri(path);
            for origin in origins {
                request = request.header("origin", *origin);
            }
            let request = request.body(Body::empty()).expect("request");
            let response = app.clone().oneshot(request).await.expect("response");
            for name in [
                "x-content-type-options",
                "referrer-policy",
                "content-security-policy",
            ] {
                assert!(response.headers().contains_key(name), "{path} {name}");
            }
            assert_eq!(response.headers()["cache-control"], "no-store", "{path}");
            response.status()
        };
        let ours = "http://localhost:8081";
        for path in [
            "/api",
            "/api/",
            "/api/nothing",
            "/api/v1/auth/login",
            "/api/v1/auth/logout",
            "/api/v1/auth/session",
        ] {
            for method in ["POST", "PUT", "PATCH", "DELETE"] {
                for bad in [
                    &[][..],
                    &["null"],
                    &["http://localhost:8080"],
                    &["http://localhost:8081/"],
                    &[ours, ours],
                ] {
                    assert_eq!(
                        send(method, path, bad).await,
                        StatusCode::FORBIDDEN,
                        "{method} {path} {bad:?}"
                    );
                }
                assert_ne!(send(method, path, &[ours]).await, StatusCode::FORBIDDEN);
            }
        }
        for path in ["/api", "/api/", "/api/nothing"] {
            assert_eq!(send("GET", path, &[]).await, StatusCode::NOT_FOUND);
        }

        // Asking for an upgrade counts as a write, however it is spelled. A CONNECT, which is
        // how HTTP/2 asks, is no safe method anyway.
        let socket = "/api/v1/servers/00000000-0000-0000-0000-000000000000/ws";
        let upgrade = async |method: &str, path: &str, asks: &[&str], origin: Option<&str>| {
            let mut request = Request::builder().method(method).uri(path);
            for value in asks {
                request = request.header("upgrade", *value);
            }
            if let Some(origin) = origin {
                request = request.header("origin", origin);
            }
            let request = request.body(Body::empty()).expect("request");
            let response = app.clone().oneshot(request).await.expect("response");
            response.status()
        };
        for asks in [
            &["websocket"][..],
            &["WebSocket"],
            &["h2c, websocket"],
            &["h2c", "websocket"],
            &[""],
        ] {
            for path in [socket, "/api/v1/auth/session", "/api/nothing"] {
                for method in ["GET", "HEAD", "OPTIONS"] {
                    for origin in [None, Some("http://localhost:8080")] {
                        assert_eq!(
                            upgrade(method, path, asks, origin).await,
                            StatusCode::FORBIDDEN,
                            "{method} {path} {asks:?}"
                        );
                    }
                }
            }
            let allowed = upgrade("GET", "/api/nothing", asks, Some(ours)).await;
            assert_eq!(allowed, StatusCode::NOT_FOUND);
        }
        let connect = upgrade("CONNECT", socket, &[], None).await;
        assert_eq!(connect, StatusCode::FORBIDDEN);
    }
}
