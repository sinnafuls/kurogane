use axum::{
    extract::{Request, State},
    http::{HeaderValue, Method, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use kurogane_core::ErrorCode;

use crate::{AppState, Problem};

/// Guards everything under `/api`, whether or not a route exists there: refuses requests
/// that could change something unless a page of the panel sent them, and forbids caching.
pub async fn guard_api(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path != "/api" && !path.starts_with("/api/") {
        return next.run(request).await;
    }
    let safe = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    let ours = matches!(
        (origins.next(), origins.next()),
        (Some(origin), None) if origin.as_bytes() == state.config.origin().as_bytes()
    );
    let mut response = if safe || ours {
        next.run(request).await
    } else {
        Problem::new(
            ErrorCode::OriginMismatch,
            "This request did not come from the panel's own address.",
        )
        .into_response()
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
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
    }
}
