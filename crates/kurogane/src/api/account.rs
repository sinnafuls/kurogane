//! The signed-in person's own account. Behaviour is specified in `docs/api/accounts.md`. No API
//! key may do any of this, which the extractors see to.

use std::{net::IpAddr, time::Instant};

use axum::{
    Json,
    body::Bytes,
    extract::{DefaultBodyLimit, Query, State, rejection::BytesRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use kurogane_core::{
    ErrorCode, FieldError, Permission, User,
    account::{Account, ApiKey, ApiKeyCreated, RecoveryCodes, Session, TwoFactorSetup},
    avatar_path,
    budgets::KeyScope,
};
use kurogane_db::{DbError, api_keys, audit::Actor, links, rules, sessions, two_factor, users};
use lettre::Address;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use time::{Duration, OffsetDateTime};
use utoipa::ToSchema;
use utoipa_axum::{
    router::{OpenApiRouter, UtoipaMethodRouterExt},
    routes,
};
use uuid::Uuid;

use crate::{
    AppState, Problem, admin,
    api::servers::Id,
    auth::{
        CurrentUser, SessionUser, SetupSession,
        limiter::Account as Limited,
        record, reserve_password, secrets,
        totp::{self, Code},
    },
    email::{self, Letter},
    extract::ApiJson,
    picture, supervisor,
};

pub(crate) const MIN_PASSWORD_CHARS: usize = 12;
pub(crate) const MAX_PASSWORD_CHARS: usize = 1024;
const CONFIRMATION_LASTS: Duration = Duration::days(1);
const SETUP_LASTS: Duration = Duration::minutes(10);
const MAX_KEYS: i64 = 25;
const MAX_ADDRESSES: usize = 20;
const MAX_SERVERS: usize = 100;
const MAX_KEY_LIFE: Duration = Duration::days(366);
const MAX_NAME_CHARS: usize = 64;
/// How much of a key is kept to tell keys apart by.
const PREFIX_CHARS: usize = 11;
const MAX_AVATAR_BYTES: usize = 512 * 1024;
const MAX_AVATAR_SIDE: u32 = 512;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_account))
        .routes(routes!(put_avatar, delete_avatar).layer(DefaultBodyLimit::max(MAX_AVATAR_BYTES)))
        .routes(routes!(get_avatar))
        .routes(routes!(change_email))
        .routes(routes!(send_confirmation))
        .routes(routes!(withdraw_email))
        .routes(routes!(change_password))
        .routes(routes!(set_up_two_factor))
        .routes(routes!(enable_two_factor))
        .routes(routes!(new_recovery_codes))
        .routes(routes!(disable_two_factor))
        .routes(routes!(list_sessions, end_other_sessions))
        .routes(routes!(end_session))
        .routes(routes!(list_keys, create_key))
        .routes(routes!(revoke_key))
}

// None of the bodies has `Debug`, so that no password or code can end up in a log.
#[derive(Deserialize, ToSchema)]
pub struct ChangeEmail {
    #[schema(max_length = 254)]
    email: String,
    #[schema(format = Password)]
    password: String,
}

#[derive(Deserialize, ToSchema)]
pub struct PasswordAgain {
    #[schema(format = Password)]
    password: String,
}

#[derive(Deserialize, ToSchema)]
pub struct ChangePassword {
    #[schema(format = Password)]
    password: String,
    #[schema(format = Password, min_length = 12, max_length = 1024)]
    new_password: String,
}

#[derive(Deserialize, ToSchema)]
pub struct ConfirmCode {
    code: String,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateApiKey {
    #[schema(format = Password)]
    password: String,
    #[schema(max_length = 64)]
    name: String,
    #[schema(value_type = Vec<Permission>)]
    permissions: Vec<String>,
    /// What it may do that is not on one server.
    #[serde(default)]
    #[schema(value_type = Vec<KeyScope>)]
    scopes: Vec<String>,
    /// Null for every server its owner may use.
    server_ids: Option<Vec<Uuid>>,
    admin: bool,
    #[serde(default)]
    allowed_ips: Vec<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    expires_at: Option<OffsetDateTime>,
}

/// Why a new password is not accepted.
pub(crate) fn password_error(field: &str, password: &str) -> Option<FieldError> {
    let length = password.chars().count();
    (!(MIN_PASSWORD_CHARS..=MAX_PASSWORD_CHARS).contains(&length)).then(|| {
        wrong(
            field,
            format!("Use {MIN_PASSWORD_CHARS} to {MAX_PASSWORD_CHARS} characters."),
        )
    })
}

pub(crate) fn wrong(field: &str, message: impl Into<String>) -> FieldError {
    FieldError {
        field: field.to_owned(),
        message: message.into(),
    }
}

fn invalid(field: &str, message: &str) -> Problem {
    Problem::validation(vec![wrong(field, message)])
}

fn conflict(message: &str) -> Problem {
    Problem::new(ErrorCode::Conflict, message)
}

fn address(actor: &Actor) -> Result<IpAddr, Problem> {
    actor
        .ip
        .as_deref()
        .unwrap_or_default()
        .parse()
        .map_err(|e: std::net::AddrParseError| Problem::internal(&e))
}

fn password_is_wrong() -> Problem {
    invalid("password", "That is not your password.")
}

/// Checks the password of someone already signed in, counting a wrong one like a failed
/// sign-in. Returns the hash it matched.
async fn check_password(
    state: &AppState,
    user: &User,
    actor: &Actor,
    password: String,
) -> Result<String, Problem> {
    let attempt = reserve_password(state, Limited::User(user.id), address(actor)?).await?;
    match matching_hash(state, user.id, password).await {
        Ok(Some(hash)) => {
            state.limiter.abandoned(attempt);
            Ok(hash)
        }
        Ok(None) => Err(password_is_wrong()),
        // The panel could not decide, so this is not a wrong password.
        Err(problem) => {
            state.limiter.abandoned(attempt);
            Err(problem)
        }
    }
}

/// The hash of the person's password, if `password` is it.
async fn matching_hash(
    state: &AppState,
    user_id: Uuid,
    password: String,
) -> Result<Option<String>, Problem> {
    let hash = users::password_hash(&state.db, user_id).await?;
    let matched = state
        .passwords
        .verify(password, hash.clone())
        .await
        .map_err(|e| Problem::internal(&e))?;
    Ok(hash.filter(|_| matched))
}

/// A transaction that holds the person's account, so that changes to it happen one by one.
pub(super) async fn hold(
    state: &AppState,
    user_id: Uuid,
) -> Result<(Transaction<'static, Postgres>, users::Locked), Problem> {
    let mut tx = state.db.begin().await.map_err(DbError::from)?;
    let account = users::lock(&mut tx, user_id)
        .await?
        .ok_or_else(|| Problem::new(ErrorCode::Unauthenticated, "Sign in to continue."))?;
    Ok((tx, account))
}

async fn commit(tx: Transaction<'static, Postgres>) -> Result<(), Problem> {
    Ok(tx.commit().await.map_err(DbError::from)?)
}

/// As [`hold`], after checking the password, and only if it has not changed since.
pub(super) async fn hold_with_password(
    state: &AppState,
    user: &User,
    actor: &Actor,
    password: String,
) -> Result<(Transaction<'static, Postgres>, users::Locked), Problem> {
    let hash = check_password(state, user, actor, password).await?;
    hold_unchanged(state, user.id, &hash).await
}

/// As [`hold`], and only if the password is still the one with this hash.
async fn hold_unchanged(
    state: &AppState,
    user_id: Uuid,
    hash: &str,
) -> Result<(Transaction<'static, Postgres>, users::Locked), Problem> {
    let (tx, account) = hold(state, user_id).await?;
    if account.password_hash != hash {
        return Err(password_is_wrong());
    }
    Ok((tx, account))
}

/// Get your account.
#[utoipa::path(get, path = "/account", tag = "account",
    responses((status = 200, body = Account),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_account(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
) -> Result<Json<Account>, Problem> {
    let (password_changed_at, two_factor, email_confirmed) = users::security(&state.db, user.id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let email_pending = links::pending_email(&state.db, user.id, OffsetDateTime::now_utc()).await?;
    let required = rules::get(&state.db)
        .await?
        .require_two_factor
        .applies_to(user.is_admin);
    let recovery_codes_left = two_factor::recovery_codes_left(&state.db, user.id).await?;
    Ok(Json(Account {
        user,
        password_changed_at,
        two_factor,
        two_factor_required: required,
        recovery_codes_left,
        email_confirmed,
        email_pending,
    }))
}

/// Ask for your address to be another one. It changes once the link sent to the new one is used.
#[utoipa::path(put, path = "/account/email", tag = "account", request_body = ChangeEmail,
    responses((status = 202, description = "A letter is sent to the address"),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Email is not set up", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts or letters", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn change_email(
    State(state): State<AppState>,
    SessionUser {
        user,
        actor,
        session_id,
        ..
    }: SessionUser,
    ApiJson(request): ApiJson<ChangeEmail>,
) -> Result<StatusCode, Problem> {
    let email = request.email.trim();
    let to = email::address(email)
        .filter(|_| admin::check_email(email).is_ok())
        .ok_or_else(|| invalid("email", "Enter an email address."))?;
    email::set_up(&state).await?;
    let hash = check_password(&state, &user, &actor, request.password).await?;
    let place = email::reserve(&state).await?;
    // Counted before the account is looked for, so that the limit is the same with one and
    // without.
    state
        .mail
        .confirmations
        .take(user.id, Instant::now())
        .map_err(Problem::rate_limited)?;
    let token = secrets::token().map_err(|e| Problem::internal(&e))?;
    let (mut tx, account) = hold_unchanged(&state, user.id, &hash).await?;
    still_signed_in(&mut tx, session_id).await?;
    if account.email_confirmed && account.user.email == email {
        return Err(invalid("email", "This is your address already."));
    }
    // A link is stored also for an address that is taken, or the account would show that it is.
    let taken = users::by_email(&mut tx, email)
        .await?
        .is_some_and(|(id, _)| id != user.id);
    let expires_at = OffsetDateTime::now_utc() + CONFIRMATION_LASTS;
    links::put_confirmation(&mut tx, user.id, email, &Sha256::digest(&token), expires_at).await?;
    let about = record::user(user.id, &account.user.username);
    record::admin(&mut tx, &actor, "account.email", Some(about), json!({})).await?;
    commit(tx).await?;
    let letter = if taken {
        Letter::address_in_use(to)
    } else {
        confirmation_letter(&state, to, &account.user.username, &token)
    };
    email::post(&state, place, letter);
    Ok(StatusCode::ACCEPTED)
}

/// Send a link that confirms the address you have.
#[utoipa::path(post, path = "/account/email/confirm", tag = "account",
    responses((status = 202, description = "A letter is sent to your address"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The address is confirmed or cannot be used, or email is not set up", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many letters", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn send_confirmation(
    State(state): State<AppState>,
    SessionUser {
        user, session_id, ..
    }: SessionUser,
) -> Result<StatusCode, Problem> {
    let place = email::reserve(&state).await?;
    let token = secrets::token().map_err(|e| Problem::internal(&e))?;
    let (mut tx, account) = hold(&state, user.id).await?;
    still_signed_in(&mut tx, session_id).await?;
    if account.email_confirmed {
        return Err(conflict("Your address is confirmed already."));
    }
    let email = &account.user.email;
    let to = email::address(email)
        .ok_or_else(|| conflict("Your address cannot be used in an email. Change it."))?;
    state
        .mail
        .confirmations
        .take(user.id, Instant::now())
        .map_err(Problem::rate_limited)?;
    let expires_at = OffsetDateTime::now_utc() + CONFIRMATION_LASTS;
    links::put_confirmation(&mut tx, user.id, email, &Sha256::digest(&token), expires_at).await?;
    commit(tx).await?;
    let letter = confirmation_letter(&state, to, &account.user.username, &token);
    email::post(&state, place, letter);
    Ok(StatusCode::ACCEPTED)
}

/// Withdraw the link that is out to confirm an address.
#[utoipa::path(delete, path = "/account/email/pending", tag = "account",
    responses((status = 204),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json")
    ))]
async fn withdraw_email(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
) -> Result<StatusCode, Problem> {
    let (mut tx, _) = hold(&state, user.id).await?;
    links::delete_confirmation(&mut tx, user.id).await?;
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// An admin may have ended the session while the request was on its way.
async fn still_signed_in(
    tx: &mut Transaction<'static, Postgres>,
    session_id: Uuid,
) -> Result<(), Problem> {
    if sessions::usable(tx, session_id).await? {
        Ok(())
    } else {
        Err(Problem::new(
            ErrorCode::Unauthenticated,
            "Sign in to continue.",
        ))
    }
}

fn confirmation_letter(state: &AppState, to: Address, username: &str, token: &str) -> Letter {
    let link = format!("{}/confirm-email#{token}", state.config.origin());
    Letter::confirm_address(to, username, link)
}

/// Set your picture.
#[utoipa::path(put, path = "/account/avatar", tag = "account",
    request_body(content = Vec<u8>, content_type = "image/png"),
    responses((status = 200, body = User),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Not a square PNG within the limits", body = Problem, content_type = "application/problem+json")
    ))]
async fn put_avatar(
    State(state): State<AppState>,
    session: SessionUser,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<User>, Problem> {
    let fits = |width: u32, height: u32| width == height && width <= MAX_AVATAR_SIDE;
    let picture = body
        .ok()
        .and_then(|body| picture::anew(&body, fits))
        .ok_or_else(|| {
            invalid(
                "avatar",
                "Choose a square PNG of at most 512 KiB and 512 by 512 pixels.",
            )
        })?;
    let SessionUser {
        mut user, actor, ..
    } = session;
    let hash = crate::branding::version(&picture);
    let mut tx = state.db.begin().await.map_err(DbError::from)?;
    users::set_avatar(&mut tx, user.id, &picture, &hash).await?;
    let about = record::user(user.id, &user.username);
    record::admin(&mut tx, &actor, "account.avatar", Some(about), json!({})).await?;
    commit(tx).await?;
    user.avatar = avatar_path(user.id, Some(hash));
    Ok(Json(user))
}

/// Remove your picture.
#[utoipa::path(delete, path = "/account/avatar", tag = "account",
    responses((status = 200, body = User),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json")
    ))]
async fn delete_avatar(
    State(state): State<AppState>,
    session: SessionUser,
) -> Result<Json<User>, Problem> {
    let SessionUser {
        mut user, actor, ..
    } = session;
    let mut tx = state.db.begin().await.map_err(DbError::from)?;
    if users::delete_avatar(&mut tx, user.id).await? {
        let about = record::user(user.id, &user.username);
        record::admin(
            &mut tx,
            &actor,
            "account.avatar_remove",
            Some(about),
            json!({}),
        )
        .await?;
    }
    commit(tx).await?;
    user.avatar = None;
    Ok(Json(user))
}

#[derive(Deserialize)]
struct Version {
    v: Option<String>,
}

/// A person's picture, for anyone signed in.
#[utoipa::path(get, path = "/users/{id}/avatar", tag = "account",
    params(("id" = Uuid, Path), ("v" = Option<String>, Query, description = "The hash of the picture")),
    responses((status = 200, description = "The PNG", body = Vec<u8>, content_type = "image/png"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Two-factor is still to be set up", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "They have none, or there is no such person", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_avatar(
    State(state): State<AppState>,
    _: CurrentUser,
    Id(id): Id,
    Query(asked): Query<Version>,
) -> Result<Response, Problem> {
    let (picture, hash) = users::avatar(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    // An address with the hash of this very picture is kept for good, by this browser only.
    let cache = if asked.v.as_ref() == Some(&hash) {
        "private, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let headers = [
        (header::CONTENT_TYPE, "image/png"),
        (header::CACHE_CONTROL, cache),
    ];
    Ok((headers, picture).into_response())
}

/// Change your password, which ends your other sessions and voids a reset link.
#[utoipa::path(put, path = "/account/password", tag = "account", request_body = ChangePassword,
    responses((status = 204),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn change_password(
    State(state): State<AppState>,
    session: SessionUser,
    ApiJson(request): ApiJson<ChangePassword>,
) -> Result<StatusCode, Problem> {
    if let Some(error) = password_error("new_password", &request.new_password) {
        return Err(Problem::validation(vec![error]));
    }
    let SessionUser {
        user,
        actor,
        session_id,
        ..
    } = session;
    // Nothing is hashed for someone who does not know the current password, and no lock is
    // held while hashing.
    let hash = check_password(&state, &user, &actor, request.password).await?;
    let new_hash = state
        .passwords
        .hash(request.new_password)
        .await
        .map_err(|e| Problem::internal(&e))?;
    let (mut tx, _) = hold_unchanged(&state, user.id, &hash).await?;
    users::set_password(&mut tx, user.id, &new_hash, OffsetDateTime::now_utc()).await?;
    sessions::delete_of(&mut tx, user.id, Some(session_id)).await?;
    links::delete_resets(&mut tx, user.id).await?;
    links::delete_confirmation(&mut tx, user.id).await?;
    let about = record::user(user.id, &user.username);
    record::admin(&mut tx, &actor, "account.password", Some(about), json!({})).await?;
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Begin setting up two-factor sign-in.
#[utoipa::path(post, path = "/account/two-factor/setup", tag = "account", request_body = PasswordAgain,
    responses((status = 200, body = TwoFactorSetup),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Two-factor is on already", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn set_up_two_factor(
    State(state): State<AppState>,
    SetupSession { session, .. }: SetupSession,
    ApiJson(request): ApiJson<PasswordAgain>,
) -> Result<Json<TwoFactorSetup>, Problem> {
    let SessionUser { user, actor, .. } = session;
    let (mut tx, account) = hold_with_password(&state, &user, &actor, request.password).await?;
    if account.totp_secret.is_some() {
        return Err(conflict("Two-factor sign-in is already on."));
    }
    let panel = state.branding.shown();
    let (secret, shown) =
        totp::setup(&user.username, panel.name()).map_err(|e| Problem::internal(&e))?;
    let sealed = state
        .secret_key()
        .and_then(|key| key.seal(user.id, &secret))
        .map_err(|e| Problem::internal(&e))?;
    two_factor::set_pending(&mut tx, user.id, &sealed, OffsetDateTime::now_utc()).await?;
    commit(tx).await?;
    Ok(Json(shown))
}

/// Turn two-factor sign-in on with a code from the app.
#[utoipa::path(post, path = "/account/two-factor/enable", tag = "account", request_body = ConfirmCode,
    responses((status = 200, body = RecoveryCodes),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Two-factor is on already, or the setup is void", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn enable_two_factor(
    State(state): State<AppState>,
    SetupSession { session, .. }: SetupSession,
    ApiJson(request): ApiJson<ConfirmCode>,
) -> Result<Json<RecoveryCodes>, Problem> {
    let ip = address(&session.actor)?;
    let user = &session.user;
    let (tx, account) = hold(&state, user.id).await?;
    if account.totp_secret.is_some() {
        return Err(conflict("Two-factor sign-in is already on."));
    }
    let now = OffsetDateTime::now_utc();
    let Some((pending, _)) = account
        .pending
        .filter(|(_, since)| now - *since < SETUP_LASTS)
    else {
        return Err(conflict("Start the setup again."));
    };
    let attempt = state
        .limiter
        .reserve_code(user.id, ip, Instant::now())
        .map_err(Problem::rate_limited)?;
    let turned_on = turn_on(&state, tx, &session, &pending, &request.code, now).await;
    match turned_on {
        Ok(Some(codes)) => {
            state.limiter.code_accepted(attempt);
            Ok(Json(RecoveryCodes { codes }))
        }
        Ok(None) => Err(invalid("code", "That code is not right.")),
        Err(problem) => {
            state.limiter.code_abandoned(attempt);
            Err(problem)
        }
    }
}

/// Turns two-factor on and returns the recovery codes, or `None` when the code is wrong.
async fn turn_on(
    state: &AppState,
    mut tx: Transaction<'static, Postgres>,
    session: &SessionUser,
    pending: &[u8],
    code: &str,
    now: OffsetDateTime,
) -> Result<Option<Vec<String>>, Problem> {
    let user = &session.user;
    let step = match totp::parse(code) {
        Code::App(code) => state
            .secret_key()
            .and_then(|key| key.open(user.id, pending))
            .and_then(|secret| totp::step_of(&secret, &code, now))
            .map_err(|e| Problem::internal(&e))?,
        Code::Recovery(_) => None,
    };
    let accepted = match step {
        Some(step) => two_factor::enable(&mut tx, user.id, pending, step).await?,
        None => false,
    };
    if !accepted {
        return Ok(None);
    }
    let (codes, hashes) = totp::recovery_codes().map_err(|e| Problem::internal(&e))?;
    two_factor::replace_recovery_codes(&mut tx, user.id, &hashes).await?;
    sessions::finish_two_factor_setup(&mut tx, user.id, session.session_id).await?;
    let about = record::user(user.id, &user.username);
    record::admin(
        &mut tx,
        &session.actor,
        "account.two_factor_on",
        Some(about),
        json!({}),
    )
    .await?;
    commit(tx).await?;
    Ok(Some(codes))
}

/// Replace your recovery codes.
#[utoipa::path(post, path = "/account/two-factor/recovery-codes", tag = "account", request_body = PasswordAgain,
    responses((status = 200, body = RecoveryCodes),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Two-factor is off", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn new_recovery_codes(
    State(state): State<AppState>,
    SetupSession { session, .. }: SetupSession,
    ApiJson(request): ApiJson<PasswordAgain>,
) -> Result<Json<RecoveryCodes>, Problem> {
    let SessionUser { user, actor, .. } = session;
    let (mut tx, account) = hold_with_password(&state, &user, &actor, request.password).await?;
    if account.totp_secret.is_none() {
        return Err(conflict("Two-factor sign-in is off."));
    }
    let (codes, hashes) = totp::recovery_codes().map_err(|e| Problem::internal(&e))?;
    two_factor::replace_recovery_codes(&mut tx, user.id, &hashes).await?;
    let about = record::user(user.id, &user.username);
    record::admin(
        &mut tx,
        &actor,
        "account.recovery_codes",
        Some(about),
        json!({}),
    )
    .await?;
    commit(tx).await?;
    Ok(Json(RecoveryCodes { codes }))
}

/// Turn two-factor sign-in off.
#[utoipa::path(post, path = "/account/two-factor/disable", tag = "account", request_body = PasswordAgain,
    responses((status = 204),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Two-factor is off, or must stay on", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn disable_two_factor(
    State(state): State<AppState>,
    SetupSession { session, .. }: SetupSession,
    ApiJson(request): ApiJson<PasswordAgain>,
) -> Result<StatusCode, Problem> {
    let SessionUser { user, actor, .. } = session;
    let (mut tx, account) = hold_with_password(&state, &user, &actor, request.password).await?;
    if account.totp_secret.is_none() {
        return Err(conflict("Two-factor sign-in is off."));
    }
    let required = rules::get(&mut *tx).await?.require_two_factor;
    if required.applies_to(account.user.is_admin) {
        return Err(conflict("Your account must use two-factor sign-in."));
    }
    two_factor::remove(&mut tx, user.id).await?;
    let about = record::user(user.id, &user.username);
    record::admin(
        &mut tx,
        &actor,
        "account.two_factor_off",
        Some(about),
        json!({}),
    )
    .await?;
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// List your sessions.
#[utoipa::path(get, path = "/account/sessions", tag = "account",
    responses((status = 200, body = Vec<Session>),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json")
    ))]
async fn list_sessions(
    State(state): State<AppState>,
    SessionUser {
        user, session_id, ..
    }: SessionUser,
) -> Result<Json<Vec<Session>>, Problem> {
    let now = OffsetDateTime::now_utc();
    Ok(Json(
        sessions::list(&state.db, user.id, session_id, now).await?,
    ))
}

/// End every session but this one.
#[utoipa::path(delete, path = "/account/sessions", tag = "account",
    responses((status = 204),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json")
    ))]
async fn end_other_sessions(
    State(state): State<AppState>,
    SessionUser {
        user,
        actor,
        session_id,
        ..
    }: SessionUser,
) -> Result<StatusCode, Problem> {
    let (mut tx, _) = hold(&state, user.id).await?;
    if sessions::delete_of(&mut tx, user.id, Some(session_id)).await? {
        let about = record::user(user.id, &user.username);
        record::admin(
            &mut tx,
            &actor,
            "account.sessions_end",
            Some(about),
            json!({}),
        )
        .await?;
    }
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// End one of your sessions.
#[utoipa::path(delete, path = "/account/sessions/{id}", tag = "account", params(("id" = Uuid, Path)),
    responses((status = 204),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json")
    ))]
async fn end_session(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    let (mut tx, _) = hold(&state, user.id).await?;
    if !sessions::delete_one(&mut tx, user.id, id).await? {
        return Err(Problem::not_found());
    }
    let about = record::user(user.id, &user.username);
    record::admin(
        &mut tx,
        &actor,
        "account.sessions_end",
        Some(about),
        json!({}),
    )
    .await?;
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// List your API keys.
#[utoipa::path(get, path = "/account/api-keys", tag = "account",
    responses((status = 200, body = Vec<ApiKey>),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json")
    ))]
async fn list_keys(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
) -> Result<Json<Vec<ApiKey>>, Problem> {
    Ok(Json(api_keys::list(&state.db, user.id).await?))
}

/// The key that the request asks for, or everything that is wrong with it.
fn new_key(request: &CreateApiKey, user: &User, now: OffsetDateTime) -> Result<ApiKey, Problem> {
    let mut errors = Vec::new();
    let name = request.name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name
            .chars()
            .any(|c| c.is_control() || supervisor::unseen(c))
    {
        errors.push(wrong("name", "Use 1 to 64 visible characters."));
    }
    let mut permissions = Vec::new();
    for text in &request.permissions {
        match Permission::parse(text) {
            Some(permission) => permissions.push(permission),
            None => {
                errors.push(wrong("permissions", "One of these is not a permission."));
                break;
            }
        }
    }
    if request
        .scopes
        .iter()
        .any(|text| KeyScope::parse(text).is_none())
    {
        errors.push(wrong("scopes", "One of these is not a scope."));
    }
    let scopes = KeyScope::ALL
        .iter()
        .copied()
        .filter(|scope| request.scopes.iter().any(|text| text == scope.as_str()))
        .collect();
    // Each once, in the order the panel lists them.
    let permissions = Permission::ALL
        .iter()
        .copied()
        .filter(|p| permissions.contains(p))
        .collect();
    // Each once.
    let server_ids = request.server_ids.clone().map(|mut ids| {
        ids.sort_unstable();
        ids.dedup();
        ids
    });
    if server_ids
        .as_ref()
        .is_some_and(|ids| !(1..=MAX_SERVERS).contains(&ids.len()))
    {
        errors.push(wrong(
            "server_ids",
            "Name 1 to 100 servers, or none at all.",
        ));
    }
    if request.admin && !user.is_admin {
        errors.push(wrong("admin", "Only an admin can make such a key."));
    }
    let allowed_ips: Vec<String> = request
        .allowed_ips
        .iter()
        .map(|ip| ip.trim().to_owned())
        .collect();
    if allowed_ips.len() > MAX_ADDRESSES {
        errors.push(wrong("allowed_ips", "Use at most 20 addresses or ranges."));
    } else if allowed_ips
        .iter()
        .any(|ip| crate::config::parse_network(ip).is_err())
    {
        errors.push(wrong("allowed_ips", "Use IP addresses or CIDR ranges."));
    }
    if request
        .expires_at
        .is_some_and(|at| at <= now || at - now > MAX_KEY_LIFE)
    {
        errors.push(wrong("expires_at", "Pick a time within the next year."));
    }
    if !errors.is_empty() {
        return Err(Problem::validation(errors));
    }
    Ok(ApiKey {
        id: Uuid::now_v7(),
        name: name.to_owned(),
        prefix: String::new(),
        permissions,
        scopes,
        server_ids,
        admin: request.admin,
        allowed_ips,
        created_at: now,
        expires_at: request.expires_at,
        last_used_at: None,
    })
}

/// Make an API key. It is shown only in this answer.
#[utoipa::path(post, path = "/account/api-keys", tag = "account", request_body = CreateApiKey,
    responses((status = 201, body = ApiKeyCreated),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "There are 25 keys already", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn create_key(
    State(state): State<AppState>,
    SessionUser {
        user,
        actor,
        session_id,
        ..
    }: SessionUser,
    ApiJson(request): ApiJson<CreateApiKey>,
) -> Result<(StatusCode, Json<ApiKeyCreated>), Problem> {
    // To the microsecond, which is all PostgreSQL keeps.
    let now = OffsetDateTime::now_utc().truncate_to_microsecond();
    let mut api_key = new_key(&request, &user, now)?;
    let token = secrets::token().map_err(|e| Problem::internal(&e))?;
    let key = format!("{}{token}", crate::auth::caller::KEY_PREFIX);
    api_key.prefix = key.chars().take(PREFIX_CHARS).collect();

    let (mut tx, account) = hold_with_password(&state, &user, &actor, request.password).await?;
    still_signed_in(&mut tx, session_id).await?;
    if api_key.admin && !account.user.is_admin {
        return Err(invalid("admin", "Only an admin can make such a key."));
    }
    if let Some(ids) = &api_key.server_ids {
        // An admin key reaches every server, any other only what its owner has a part in.
        let only = (!api_key.admin).then_some(user.id);
        let found = api_keys::reachable(&mut tx, ids, only).await?;
        if usize::try_from(found).ok() != Some(ids.len()) {
            // The same for a server that does not exist, so that neither is given away.
            return Err(invalid("server_ids", "Name only servers that you can use."));
        }
    }
    if api_keys::count(&mut tx, user.id).await? >= MAX_KEYS {
        return Err(conflict("You have 25 keys already. Revoke one first."));
    }
    api_keys::insert(&mut tx, user.id, &api_key, &Sha256::digest(&key)).await?;
    let mut details = json!({
        "permissions": api_key.permissions,
        "servers": api_key.server_ids.as_ref().map(Vec::len),
        "admin": api_key.admin,
    });
    if !api_key.scopes.is_empty() {
        details["scopes"] = json!(api_key.scopes);
    }
    record::key(
        &mut tx,
        &actor,
        "api_key.create",
        api_key.id,
        &api_key.name,
        details,
    )
    .await?;
    commit(tx).await?;
    Ok((StatusCode::CREATED, Json(ApiKeyCreated { api_key, key })))
}

/// Revoke an API key.
#[utoipa::path(delete, path = "/account/api-keys/{id}", tag = "account", params(("id" = Uuid, Path)),
    responses((status = 204),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json")
    ))]
async fn revoke_key(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    let (mut tx, _) = hold(&state, user.id).await?;
    let name = api_keys::delete(&mut tx, user.id, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    record::key(&mut tx, &actor, "api_key.revoke", id, &name, json!({})).await?;
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
