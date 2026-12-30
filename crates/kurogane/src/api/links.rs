//! What someone with an invite or password reset link can do, without being signed in.
//! Behaviour is specified in `docs/api/accounts.md`.

use std::{net::IpAddr, net::SocketAddr, time::Instant};

use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
};
use kurogane_core::{ErrorCode, User, account::ActorKind};
use kurogane_db::{
    DbError, api_keys,
    audit::Actor,
    email, links, rules, sessions, sftp, ssh_keys,
    users::{self, CreateUserError, NewUser},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use time::OffsetDateTime;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{
    account::{password_error, wrong},
    auth::SessionInfo,
    servers::member_invites,
};
use crate::{
    AppState, Problem, admin,
    auth::{client_ip::client_ip, record, session},
    email::{self as mail, Letter},
    extract::ApiJson,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(show_invite))
        .routes(routes!(accept_invite))
        .routes(routes!(show_reset))
        .routes(routes!(accept_reset))
        .routes(routes!(show_confirmation))
        .routes(routes!(accept_confirmation))
}

// No `Debug` on any body: each holds a token.
#[derive(Deserialize, ToSchema)]
pub struct LinkToken {
    token: String,
}

#[derive(Deserialize, ToSchema)]
pub struct AcceptInvite {
    token: String,
    #[schema(max_length = 32)]
    username: String,
    #[schema(format = Password, min_length = 12, max_length = 1024)]
    password: String,
}

#[derive(Deserialize, ToSchema)]
pub struct AcceptReset {
    token: String,
    #[schema(format = Password, min_length = 12, max_length = 1024)]
    password: String,
}

#[derive(Serialize, ToSchema)]
pub struct EmailConfirmationInfo {
    username: String,
    /// The address that the link confirms.
    email: String,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
}

#[derive(Serialize, ToSchema)]
pub struct InviteInfo {
    email: String,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
}

#[derive(Serialize, ToSchema)]
pub struct PasswordResetInfo {
    username: String,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
}

/// Where the request comes from, refused when that address has too many failures.
fn address(state: &AppState, peer: SocketAddr, headers: &HeaderMap) -> Result<IpAddr, Problem> {
    let ip = client_ip(peer.ip(), headers, &state.config.trusted_proxies);
    state
        .limiter
        .address_allowed(ip, Instant::now())
        .map_err(Problem::rate_limited)?;
    Ok(ip)
}

/// Tells the address an account had that it has another one now. The change stands whether or
/// not a letter can be sent.
pub(super) async fn tell_old_address(state: &AppState, old: &str, username: &str) {
    let Some(to) = mail::address(old) else {
        return;
    };
    if let Ok(place) = mail::reserve(state).await {
        mail::post(state, place, Letter::address_changed(to, username));
    }
}

/// The same answer for a link that never was, was used, expired or was withdrawn.
fn no_link(state: &AppState, ip: IpAddr) -> Problem {
    state.limiter.address_failed(ip, Instant::now());
    Problem::new(ErrorCode::NotFound, "This link does not work any more.")
}

async fn hashed(state: &AppState, password: String) -> Result<String, Problem> {
    state
        .passwords
        .hash(password)
        .await
        .map_err(|e| Problem::internal(&e))
}

/// The account that accepting an invite has just made, and who to record it as done by.
/// Records `user.join`.
pub(crate) async fn joined(
    connection: &mut PgConnection,
    id: Uuid,
    ip: IpAddr,
) -> Result<(User, Actor), Problem> {
    let user: User = users::lock(connection, id)
        .await?
        .ok_or_else(Problem::not_found)?
        .user;
    let actor = Actor {
        kind: ActorKind::User,
        id: Some(user.id),
        name: Some(user.username.clone()),
        api_key: None,
        ip: Some(ip.to_string()),
    };
    let about = record::user(user.id, &user.username);
    let details = json!({ "is_admin": user.is_admin });
    record::admin(connection, &actor, "user.join", Some(about), details).await?;
    Ok((user, actor))
}

/// Look at an invite.
#[utoipa::path(post, path = "/auth/invite", tag = "auth", request_body = LinkToken,
    responses((status = 200, body = InviteInfo),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn show_invite(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<LinkToken>,
) -> Result<Json<InviteInfo>, Problem> {
    let ip = address(&state, peer, &headers)?;
    let hash = Sha256::digest(&request.token);
    if let Some(invite) = links::find_invite(&state.db, &hash, OffsetDateTime::now_utc()).await? {
        return Ok(Json(InviteInfo {
            email: invite.email,
            expires_at: invite.expires_at,
        }));
    }
    // An invite to a server uses the same page.
    let invite = member_invites::open(&state, &hash)
        .await?
        .ok_or_else(|| no_link(&state, ip))?;
    Ok(Json(InviteInfo {
        email: invite.email,
        expires_at: invite.expires_at,
    }))
}

/// Make the account that was invited, and sign in.
#[utoipa::path(post, path = "/auth/invite/accept", tag = "auth", request_body = AcceptInvite,
    responses((status = 200, body = SessionInfo,
            headers(("Set-Cookie" = String, description = "The session cookie"))),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The username is taken, or the address has an account by now", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn accept_invite(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<AcceptInvite>,
) -> Result<([(HeaderName, HeaderValue); 1], Json<SessionInfo>), Problem> {
    let ip = address(&state, peer, &headers)?;
    let token_hash = Sha256::digest(&request.token);
    // Looked at first, so that no password is hashed for someone without a link.
    let to_server = if links::find_invite(&state.db, &token_hash, OffsetDateTime::now_utc())
        .await?
        .is_some()
    {
        None
    } else {
        let invite = member_invites::open(&state, &token_hash).await?;
        Some(invite.ok_or_else(|| no_link(&state, ip))?.server_id)
    };
    let mut errors = Vec::new();
    if admin::check_username(&request.username).is_err() {
        errors.push(wrong(
            "username",
            "Use 1 to 32 letters, digits, dots, hyphens or underscores, starting with a letter or digit.",
        ));
    }
    errors.extend(password_error("password", &request.password));
    if !errors.is_empty() {
        return Err(Problem::validation(errors));
    }
    let password_hash = hashed(&state, request.password).await?;

    if let Some(server_id) = to_server {
        let accepted = member_invites::accept(
            &state,
            server_id,
            &token_hash,
            &request.username,
            &password_hash,
            ip,
            &headers,
        )
        .await?
        .ok_or_else(|| no_link(&state, ip))?;
        return signed_in(
            &state,
            accepted.user,
            accepted.started,
            accepted.setup_required,
        )
        .await;
    }

    let mut tx = state.db.begin().await.map_err(DbError::from)?;
    let (invite, by_email) = links::take_invite(&mut tx, &token_hash, OffsetDateTime::now_utc())
        .await?
        .ok_or_else(|| no_link(&state, ip))?;
    let new = NewUser {
        id: Uuid::now_v7(),
        username: &request.username,
        email: &invite.email,
        password_hash: &password_hash,
        is_admin: invite.is_admin,
    };
    // A failure drops the transaction, so the invite still works.
    users::insert(&mut *tx, &new)
        .await
        .map_err(|error| match error {
            CreateUserError::UsernameTaken => {
                Problem::new(ErrorCode::NameTaken, "That username is taken.")
            }
            CreateUserError::EmailTaken => Problem::new(
                ErrorCode::Conflict,
                "This email address already has an account.",
            ),
            CreateUserError::Db(error) => error.into(),
        })?;
    if by_email {
        users::confirm_email(&mut tx, new.id).await?;
    }
    let setup_required = rules::get(&mut *tx)
        .await?
        .require_two_factor
        .applies_to(invite.is_admin);
    let started = session::open(&mut tx, new.id, &ip.to_string(), &headers, setup_required).await?;
    let (user, _) = joined(&mut tx, new.id, ip).await?;
    tx.commit().await.map_err(DbError::from)?;
    signed_in(&state, user, started, setup_required).await
}

/// The answer to whoever has just been signed in by accepting.
async fn signed_in(
    state: &AppState,
    user: User,
    started: session::Started,
    setup_required: bool,
) -> Result<([(HeaderName, HeaderValue); 1], Json<SessionInfo>), Problem> {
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

/// Look at a password reset.
#[utoipa::path(post, path = "/auth/password-reset", tag = "auth", request_body = LinkToken,
    responses((status = 200, body = PasswordResetInfo),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn show_reset(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<LinkToken>,
) -> Result<Json<PasswordResetInfo>, Problem> {
    let ip = address(&state, peer, &headers)?;
    let hash = Sha256::digest(&request.token);
    let (_, username, expires_at) = links::find_reset(&state.db, &hash, OffsetDateTime::now_utc())
        .await?
        .ok_or_else(|| no_link(&state, ip))?;
    Ok(Json(PasswordResetInfo {
        username,
        expires_at,
    }))
}

/// Set a new password with a reset link. Ends every session, deletes API keys, SFTP passwords
/// and SSH keys, and signs nobody in.
#[utoipa::path(post, path = "/auth/password-reset/accept", tag = "auth", request_body = AcceptReset,
    responses((status = 204),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn accept_reset(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<AcceptReset>,
) -> Result<StatusCode, Problem> {
    let ip = address(&state, peer, &headers)?;
    let token_hash = Sha256::digest(&request.token);
    let (user_id, ..) = links::find_reset(&state.db, &token_hash, OffsetDateTime::now_utc())
        .await?
        .ok_or_else(|| no_link(&state, ip))?;
    if let Some(error) = password_error("password", &request.password) {
        return Err(Problem::validation(vec![error]));
    }
    let password_hash = hashed(&state, request.password).await?;

    let mut tx = state.db.begin().await.map_err(DbError::from)?;
    let now = OffsetDateTime::now_utc();
    // The account before the link, so that this cannot deadlock with a change of password.
    let account = users::lock(&mut tx, user_id)
        .await?
        .ok_or_else(|| no_link(&state, ip))?;
    // The link may have been spent or voided while waiting.
    links::take_reset(&mut tx, &token_hash, now)
        .await?
        .ok_or_else(|| no_link(&state, ip))?;
    // There may be one more, as an admin's and one asked for by email exist side by side.
    links::delete_resets(&mut tx, user_id).await?;
    links::delete_confirmation(&mut tx, user_id).await?;
    users::set_password(&mut tx, user_id, &password_hash, now).await?;
    sessions::delete_of(&mut tx, user_id, None).await?;
    // Whoever had the old password may have made these.
    api_keys::delete_of(&mut tx, user_id).await?;
    sftp::delete_passwords_of(&mut tx, user_id).await?;
    ssh_keys::delete_of(&mut tx, user_id).await?;
    let actor = Actor {
        kind: ActorKind::User,
        id: Some(user_id),
        name: Some(account.user.username),
        api_key: None,
        ip: Some(ip.to_string()),
    };
    record::sign_in(&mut tx, &actor, "auth.password_reset", json!({})).await?;
    tx.commit().await.map_err(DbError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Look at a link that confirms an address.
#[utoipa::path(post, path = "/auth/email", tag = "auth", request_body = LinkToken,
    responses((status = 200, body = EmailConfirmationInfo),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn show_confirmation(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<LinkToken>,
) -> Result<Json<EmailConfirmationInfo>, Problem> {
    let ip = address(&state, peer, &headers)?;
    let hash = Sha256::digest(&request.token);
    let (_, username, email, expires_at) =
        links::find_confirmation(&state.db, &hash, OffsetDateTime::now_utc())
            .await?
            .ok_or_else(|| no_link(&state, ip))?;
    Ok(Json(EmailConfirmationInfo {
        username,
        email,
        expires_at,
    }))
}

/// Confirm an address with its link, which makes it the account's address. Voids reset links,
/// keeps sessions and keys, and signs nobody in.
#[utoipa::path(post, path = "/auth/email/confirm", tag = "auth", request_body = LinkToken,
    responses((status = 204),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Another account has the address by now", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn accept_confirmation(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<LinkToken>,
) -> Result<StatusCode, Problem> {
    let ip = address(&state, peer, &headers)?;
    let token_hash = Sha256::digest(&request.token);
    let now = OffsetDateTime::now_utc();
    let (user_id, ..) = links::find_confirmation(&state.db, &token_hash, now)
        .await?
        .ok_or_else(|| no_link(&state, ip))?;

    let mut tx = state.db.begin().await.map_err(DbError::from)?;
    let account = users::lock(&mut tx, user_id)
        .await?
        .ok_or_else(|| no_link(&state, ip))?;
    // The link may have been spent or voided while waiting.
    let new = links::take_confirmation(&mut tx, &token_hash, now)
        .await?
        .ok_or_else(|| no_link(&state, ip))?;
    // A failure drops the transaction, so the link stays.
    users::set_email(&mut tx, user_id, &new, true)
        .await
        .map_err(|error| match error {
            CreateUserError::EmailTaken => Problem::new(
                ErrorCode::Conflict,
                "Another account has this address by now.",
            ),
            CreateUserError::UsernameTaken => Problem::internal(&error),
            CreateUserError::Db(error) => error.into(),
        })?;
    links::delete_resets(&mut tx, user_id).await?;
    let old = account.user.email;
    let username = account.user.username;
    let actor = Actor {
        kind: ActorKind::User,
        id: Some(user_id),
        name: Some(username.clone()),
        api_key: None,
        ip: Some(ip.to_string()),
    };
    record::sign_in(&mut tx, &actor, "auth.email_confirm", json!({})).await?;
    tx.commit().await.map_err(DbError::from)?;
    if old.to_lowercase() != new.to_lowercase() {
        tell_old_address(&state, &old, &username).await;
    }
    Ok(StatusCode::NO_CONTENT)
}
