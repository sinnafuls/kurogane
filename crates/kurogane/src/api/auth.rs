use kurogane_core::User;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{OpenApi, ToSchema};

use crate::Problem;

#[derive(Deserialize, ToSchema)]
pub struct LoginRequest {
    /// Username or email address, in any letter case.
    #[schema(max_length = 254)]
    pub login: String,
    #[schema(max_length = 1024, format = Password)]
    pub password: String,
}

/// The signed-in user and when their session ends.
#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct SessionInfo {
    pub user: User,
    /// Moves forward while the session is in use, up to 30 days after signing in.
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

/// The agreed shape of the auth endpoints, documented before they are served.
/// Behaviour is specified in `docs/api/auth.md`.
#[derive(OpenApi)]
#[openapi(paths(login, logout, session))]
pub struct AuthContract;

/// Sign in and receive a session cookie.
#[utoipa::path(
    post,
    path = "/auth/login",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Signed in", body = SessionInfo,
            headers(("Set-Cookie" = String, description = "The session cookie"))),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Wrong username, email or password", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is empty or too long", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
#[allow(dead_code)]
fn login() {}

/// Sign out. Succeeds even when there is no session.
#[utoipa::path(
    post,
    path = "/auth/logout",
    tag = "auth",
    responses(
        (status = 204, description = "Signed out; the cookie is cleared"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
    )
)]
#[allow(dead_code)]
fn logout() {}

/// Get the signed-in user.
#[utoipa::path(
    get,
    path = "/auth/session",
    tag = "auth",
    responses(
        (status = 200, description = "Signed in", body = SessionInfo),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
    )
)]
#[allow(dead_code)]
fn session() {}
