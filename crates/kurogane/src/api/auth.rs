//! Signing in and out. Behaviour is specified in `docs/api/auth.md`.

use std::{net::IpAddr, net::SocketAddr, time::Instant};

use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use kurogane_core::{ErrorCode, FieldError, User, account::ActorKind};
use kurogane_db::{
    DbError,
    audit::Actor,
    email, rules, two_factor,
    users::{self, Credentials},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    AppState, Problem,
    auth::{
        SetupSession,
        caller::names_a_key,
        client_ip::client_ip,
        limiter::Account,
        record, reserve_password, session,
        totp::{self, Code},
    },
    extract::ApiJson,
};

const MAX_LOGIN_CHARS: usize = 254;
const MAX_PASSWORD_CHARS: usize = 1024;
const MAX_CODE_CHARS: usize = 64;

// No `Debug`, so that the password cannot end up in a log.
#[derive(Deserialize, ToSchema)]
pub struct LoginRequest {
    /// Username or email address, in any letter case.
    #[schema(max_length = 254)]
    pub login: String,
    #[schema(max_length = 1024, format = Password)]
    pub password: String,
    /// From an authenticator app, or a recovery code. Needed only with two-factor on.
    pub code: Option<String>,
}

/// The signed-in user and when their session ends.
#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct SessionInfo {
    pub user: User,
    /// Moves forward while the session is in use, up to 30 days after signing in.
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    /// Nothing else can be done until two-factor is set up.
    pub two_factor_setup_required: bool,
    /// Whether the panel can send email.
    pub email: bool,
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
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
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
    let LoginRequest {
        login,
        password,
        code,
    } = request;
    let login = login.trim();
    validate(login, &password, code.as_deref())?;
    let ip = client_ip(peer.ip(), &headers, &state.config.trusted_proxies);

    // PostgreSQL text cannot hold NUL, so such a name belongs to nobody. Otherwise both
    // queries always run, so that the time taken does not tell whether the account exists.
    let (name, found) = if login.contains('\0') {
        (login.to_lowercase(), None)
    } else {
        (
            users::fold_case(&state.db, login).await?,
            users::find_by_login(&state.db, login).await?,
        )
    };
    // By user, so that a username and its email address share one count.
    let account = found
        .as_ref()
        .map_or_else(|| Account::unknown(&name), |c| Account::User(c.user.id));
    let attempt = reserve_password(&state, account, ip).await?;

    let target = found
        .as_ref()
        .map(|c| record::user(c.user.id, &c.user.username));
    let (user_id, hash) = match check_password(&state, found, password).await {
        Ok(Some(matched)) => matched,
        Ok(None) => {
            let reason = if target.is_some() {
                "password"
            } else {
                "unknown_name"
            };
            // Anyone can try names that nobody has, so only so many of those are kept.
            if target.is_some() || state.limiter.records_unknown(ip, Instant::now()) {
                let mut tx = state.db.begin().await.map_err(DbError::from)?;
                let details = json!({ "reason": reason });
                record::failed_sign_in(&mut tx, &stranger(ip), target, details).await?;
                tx.commit().await.map_err(DbError::from)?;
            }
            return Err(wrong_credentials());
        }
        Err(problem) => {
            state.limiter.abandoned(attempt);
            return Err(problem);
        }
    };

    // Holds the account, so that a password reset at the same moment leaves no session.
    let mut tx = state.db.begin().await.map_err(DbError::from)?;
    let Some(account) = users::lock(&mut tx, user_id).await? else {
        return Err(wrong_credentials());
    };
    let user = account.user;
    if account.password_hash != hash {
        let target = record::user(user.id, &user.username);
        let details = json!({ "reason": "password" });
        record::failed_sign_in(&mut tx, &stranger(ip), Some(target), details).await?;
        tx.commit().await.map_err(DbError::from)?;
        return Err(wrong_credentials());
    }
    let mut used_recovery_code = false;
    let mut code_attempt = None;
    if let Some(sealed) = &account.totp_secret {
        // Asking for the code neither counts nor clears a count.
        state.limiter.abandoned(attempt);
        let Some(code) = code.filter(|code| !code.trim().is_empty()) else {
            return Err(Problem::new(
                ErrorCode::TwoFactorRequired,
                "Enter the code from your authenticator app.",
            ));
        };
        let counted = state
            .limiter
            .reserve_code(user.id, ip, Instant::now())
            .map_err(Problem::rate_limited)?;
        let code = totp::parse(&code);
        used_recovery_code = matches!(code, Code::Recovery(_));
        let accepted = match accept_code(&state, &mut tx, user.id, sealed, code).await {
            Ok(accepted) => accepted,
            Err(problem) => {
                state.limiter.code_abandoned(counted);
                return Err(problem);
            }
        };
        if !accepted {
            let target = record::user(user.id, &user.username);
            let details = json!({ "reason": "code" });
            record::failed_sign_in(&mut tx, &stranger(ip), Some(target), details).await?;
            tx.commit().await.map_err(DbError::from)?;
            return Err(Problem::new(
                ErrorCode::InvalidCode,
                "That code is wrong or was used before.",
            ));
        }
        code_attempt = Some(counted);
    } else {
        state.limiter.succeeded(attempt);
    }

    let mut details = json!({ "two_factor": account.totp_secret.is_some() });
    if used_recovery_code {
        details["recovery_code"] = true.into();
    }
    let two_factor = account.totp_secret.is_some();
    let finished = finish_sign_in(tx, &user, two_factor, ip, &headers, details).await;
    let (started, setup_required) = match finished {
        Ok(finished) => finished,
        Err(problem) => {
            if let Some(counted) = code_attempt {
                state.limiter.code_abandoned(counted);
            }
            return Err(problem);
        }
    };
    if let Some(counted) = code_attempt {
        state.limiter.code_accepted(counted);
        state.limiter.signed_in(Account::User(user.id), ip);
    }
    let email = email::is_set_up(&state.db).await?;
    Ok((
        [(header::SET_COOKIE, started.cookie)],
        Json(SessionInfo {
            user,
            expires_at: started.expires_at,
            two_factor_setup_required: setup_required,
            email,
        }),
    ))
}

/// Whether the code is right, spending it if so.
async fn accept_code(
    state: &AppState,
    tx: &mut PgConnection,
    user_id: Uuid,
    sealed: &[u8],
    code: Code,
) -> Result<bool, Problem> {
    Ok(match code {
        Code::App(code) => {
            let step = state
                .secret_key()
                .and_then(|key| key.open(user_id, sealed))
                .and_then(|secret| totp::step_of(&secret, &code, OffsetDateTime::now_utc()))
                .map_err(|e| Problem::internal(&e))?;
            match step {
                Some(step) => two_factor::accept_step(tx, user_id, sealed, step).await?,
                None => false,
            }
        }
        Code::Recovery(hash) => two_factor::use_recovery_code(tx, user_id, &hash).await?,
    })
}

/// Opens the session and records the sign-in. Also says whether two-factor is still to be set up.
async fn finish_sign_in(
    mut tx: Transaction<'static, Postgres>,
    user: &User,
    two_factor: bool,
    ip: IpAddr,
    headers: &HeaderMap,
    details: Value,
) -> Result<(session::Started, bool), Problem> {
    let setup_required = !two_factor
        && rules::get(&mut *tx)
            .await?
            .require_two_factor
            .applies_to(user.is_admin);
    let started = session::open(&mut tx, user.id, &ip.to_string(), headers, setup_required).await?;
    let actor = Actor {
        kind: ActorKind::User,
        id: Some(user.id),
        name: Some(user.username.clone()),
        api_key: None,
        ip: Some(ip.to_string()),
    };
    record::sign_in(&mut tx, &actor, "auth.login", details).await?;
    tx.commit().await.map_err(DbError::from)?;
    Ok((started, setup_required))
}

/// Whoever fails to sign in.
fn stranger(ip: IpAddr) -> Actor {
    Actor {
        kind: ActorKind::Unknown,
        id: None,
        name: None,
        api_key: None,
        ip: Some(ip.to_string()),
    }
}

fn wrong_credentials() -> Problem {
    Problem::new(
        ErrorCode::InvalidCredentials,
        "The username, email or password is wrong.",
    )
}

fn validate(login: &str, password: &str, code: Option<&str>) -> Result<(), Problem> {
    let mut errors: Vec<FieldError> = [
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
    if code.is_some_and(|code| code.chars().count() > MAX_CODE_CHARS) {
        errors.push(FieldError {
            field: "code".to_owned(),
            message: format!("Use at most {MAX_CODE_CHARS} characters."),
        });
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Problem::validation(errors))
    }
}

/// The account's ID and password hash, if there is one and `password` is its password.
async fn check_password(
    state: &AppState,
    found: Option<Credentials>,
    password: String,
) -> Result<Option<(Uuid, String)>, Problem> {
    let (user, hash) = found.map(|c| (c.user, c.password_hash)).unzip();
    let matched = state
        .passwords
        .verify(password, hash.clone())
        .await
        .map_err(|e| Problem::internal(&e))?;
    Ok(user
        .zip(hash)
        .filter(|_| matched)
        .map(|(user, hash)| (user.id, hash)))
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
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Response, Problem> {
    // Cookies count for nothing beside a key, so none is ended or cleared.
    if names_a_key(&headers) {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let ip = client_ip(peer.ip(), &headers, &state.config.trusted_proxies);
    session::end(&state.db, &headers, &ip.to_string()).await?;
    Ok((
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, session::cleared_cookie())],
    )
        .into_response())
}

/// Get the signed-in user.
#[utoipa::path(
    get,
    path = "/auth/session",
    tag = "auth",
    responses(
        (status = 200, description = "Signed in", body = SessionInfo),
        (status = 401, description = "Not signed in, or the session has ended. Says in `email` whether the panel can send email", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn session(
    State(state): State<AppState>,
    current: Result<SetupSession, Problem>,
) -> Result<Json<SessionInfo>, Problem> {
    let email = email::is_set_up(&state.db).await?;
    let current = current.map_err(|mut problem| {
        // The sign-in page asks here whether to offer a link for a forgotten password.
        if problem.code == ErrorCode::Unauthenticated {
            problem.email = Some(email);
        }
        problem
    })?;
    Ok(Json(SessionInfo {
        two_factor_setup_required: current.two_factor_setup_required,
        user: current.session.user,
        expires_at: current.session.expires_at,
        email,
    }))
}
