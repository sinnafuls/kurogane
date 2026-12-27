//! Signing in and out. Behaviour is specified in `docs/api/auth.md`.

use std::{net::SocketAddr, time::Instant};

use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
};
use kurogane_core::{ErrorCode, FieldError, User};
use kurogane_db::users;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::{
    AppState, Problem,
    auth::{CurrentUser, client_ip::client_ip, session},
    extract::ApiJson,
};

const MAX_LOGIN_CHARS: usize = 254;
const MAX_PASSWORD_CHARS: usize = 1024;

// No `Debug`, so that the password cannot end up in a log.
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

type SetCookie = [(HeaderName, HeaderValue); 1];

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
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is empty or too long", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
pub async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<LoginRequest>,
) -> Result<(SetCookie, Json<SessionInfo>), Problem> {
    let LoginRequest { login, password } = request;
    let login = login.trim();
    validate(login, &password)?;
    let ip = client_ip(peer.ip(), &headers, &state.config.trusted_proxies);

    // PostgreSQL text cannot hold NUL, so such a name belongs to nobody.
    let possible = !login.contains('\0');
    // The limit is counted under the same folding that finds the account. If the database
    // fails here, the request fails before any password is checked.
    let name = if possible {
        users::fold_case(&state.db, login).await?
    } else {
        login.to_lowercase()
    };
    let attempt = state
        .limiter
        .reserve(&name, ip, Instant::now())
        .map_err(Problem::rate_limited)?;

    let user = match check_password(&state, possible.then_some(login), password).await {
        Ok(Some(user)) => {
            state.limiter.succeeded(attempt);
            user
        }
        Ok(None) => {
            return Err(Problem::new(
                ErrorCode::InvalidCredentials,
                "The username, email or password is wrong.",
            ));
        }
        Err(problem) => {
            state.limiter.abandoned(attempt);
            return Err(problem);
        }
    };

    let started = session::start(&state.db, user.id, &ip.to_string(), &headers).await?;
    Ok((
        [(header::SET_COOKIE, started.cookie)],
        Json(SessionInfo {
            user,
            expires_at: started.expires_at,
        }),
    ))
}

fn validate(login: &str, password: &str) -> Result<(), Problem> {
    let errors: Vec<FieldError> = [
        ("login", login, "username or email", MAX_LOGIN_CHARS),
        ("password", password, "password", MAX_PASSWORD_CHARS),
    ]
    .into_iter()
    .filter_map(|(field, value, label, max)| {
        let message = if value.is_empty() {
            format!("Enter your {label}.")
        } else if value.chars().count() > max {
            format!("Use at most {max} characters.")
        } else {
            return None;
        };
        Some(FieldError {
            field: field.to_owned(),
            message,
        })
    })
    .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Problem::validation(errors))
    }
}

/// The user, if `login` names one and `password` is theirs.
async fn check_password(
    state: &AppState,
    login: Option<&str>,
    password: String,
) -> Result<Option<User>, Problem> {
    let found = match login {
        Some(login) => users::find_by_login(&state.db, login).await?,
        None => None,
    };
    let (user, hash) = found.map(|c| (c.user, c.password_hash)).unzip();
    let matched = state
        .passwords
        .verify(password, hash)
        .await
        .map_err(|e| Problem::internal(&e))?;
    Ok(user.filter(|_| matched))
}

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
pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<(StatusCode, SetCookie), Problem> {
    session::end(&state.db, &headers).await?;
    Ok((
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, session::cleared_cookie())],
    ))
}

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
pub async fn session(current: CurrentUser) -> Json<SessionInfo> {
    Json(SessionInfo {
        user: current.user,
        expires_at: current.expires_at,
    })
}
