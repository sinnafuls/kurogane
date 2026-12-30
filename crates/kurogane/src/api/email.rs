//! Email settings, and links that people ask for by email. Behaviour is specified in
//! `docs/api/email.md`.

use std::{net::SocketAddr, time::Instant};

use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
};
use kurogane_core::{
    FieldError,
    account::{ActorKind, TargetKind},
};
use kurogane_db::{
    DbError,
    audit::Actor,
    email::{self, Settings},
    links, users,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::account::wrong;
use crate::{
    AppState, Problem, admin,
    auth::{AdminSession, client_ip::client_ip, record, secrets},
    email::{self as mail, Letter, Place},
    extract::ApiJson,
};

const RESET_LASTS: Duration = Duration::hours(1);

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_email, set_email, delete_email))
        .routes(routes!(test_email))
        .routes(routes!(request_reset))
}

/// How email is sent. With `enabled` false and nothing else, it was never set up.
#[derive(Default, Serialize, ToSchema)]
pub struct EmailSettings {
    /// Whether the panel can send email.
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<i32>,
    /// `tls`, `starttls` or `off`.
    #[serde(skip_serializing_if = "Option::is_none")]
    security: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    password_set: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    from_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    from_name: Option<String>,
}

// No `Debug`: it holds a password.
#[derive(Deserialize, ToSchema)]
pub struct UpdateEmail {
    #[schema(max_length = 253)]
    host: String,
    port: i64,
    /// `tls`, `starttls` or `off`.
    security: String,
    username: Option<String>,
    /// Left out to keep the stored one.
    #[schema(format = Password)]
    password: Option<String>,
    from_address: String,
    #[schema(max_length = 64)]
    from_name: String,
}

#[derive(Serialize, ToSchema)]
pub struct EmailTest {
    ok: bool,
    /// Why not.
    #[schema(required)]
    problem: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct PasswordResetRequest {
    #[schema(max_length = 254)]
    email: String,
}

fn shown(settings: Option<Settings>) -> EmailSettings {
    let Some(settings) = settings else {
        return EmailSettings::default();
    };
    EmailSettings {
        enabled: settings.usable(),
        host: Some(settings.host),
        port: Some(settings.port),
        security: Some(settings.security),
        username: settings.username,
        password_set: Some(settings.password.is_some()),
        from_address: Some(settings.from_address),
        from_name: Some(settings.from_name),
    }
}

/// Get how email is sent.
#[utoipa::path(get, path = "/admin/email", tag = "users",
    responses((status = 200, body = EmailSettings),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_email(
    State(state): State<AppState>,
    _: AdminSession,
) -> Result<Json<EmailSettings>, Problem> {
    Ok(Json(shown(email::get(&state.db).await?)))
}

fn host_is_good(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_:".contains(&b))
}

/// What the request asks for, without its password, or everything that is wrong with it.
fn asked(request: &UpdateEmail) -> Result<Settings, Vec<FieldError>> {
    let mut errors = Vec::new();
    let host = request.host.trim();
    if !host_is_good(host) {
        errors.push(wrong("host", "Enter a host name or IP address."));
    }
    let port = u16::try_from(request.port).ok().filter(|port| *port > 0);
    if port.is_none() {
        errors.push(wrong("port", "Use a port from 1 to 65535."));
    }
    let username = request.username.as_deref().filter(|name| !name.is_empty());
    let password = request.password.as_deref().filter(|text| !text.is_empty());
    match request.security.as_str() {
        "tls" | "starttls" => {}
        "off" if username.is_none() && password.is_none() => {}
        "off" => errors.push(wrong(
            "security",
            "A username and password are not sent without encryption.",
        )),
        _ => errors.push(wrong("security", "Use tls, starttls or off.")),
    }
    if username.is_some_and(|name| name.len() > 255 || name.chars().any(char::is_control)) {
        errors.push(wrong("username", "Use at most 255 visible characters."));
    }
    if password.is_some_and(|text| text.len() > 1024 || text.contains('\0')) {
        errors.push(wrong("password", "Use at most 1024 characters."));
    }
    if username.is_none() && password.is_some() {
        errors.push(wrong("username", "A password needs a username."));
    }
    let from_address = request.from_address.trim();
    if admin::check_email(from_address).is_err() || mail::address(from_address).is_none() {
        errors.push(wrong("from_address", "Enter an email address."));
    }
    let from_name = request.from_name.trim();
    if from_name.chars().count() > 64 || from_name.chars().any(char::is_control) {
        errors.push(wrong("from_name", "Use at most 64 visible characters."));
    }
    let Some(port) = port.filter(|_| errors.is_empty()) else {
        return Err(errors);
    };
    Ok(Settings {
        id: Uuid::now_v7(),
        host: host.to_owned(),
        port: port.into(),
        security: request.security.clone(),
        username: username.map(str::to_owned),
        password: None,
        from_address: from_address.to_owned(),
        from_name: from_name.to_owned(),
    })
}

/// Set how email is sent.
#[utoipa::path(put, path = "/admin/email", tag = "users", request_body = UpdateEmail,
    responses((status = 200, body = EmailSettings),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json")
    ))]
async fn set_email(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    ApiJson(request): ApiJson<UpdateEmail>,
) -> Result<Json<EmailSettings>, Problem> {
    let mut new = asked(&request).map_err(Problem::validation)?;
    let password = request.password.filter(|text| !text.is_empty());
    let mut tx = state.db.begin().await.map_err(DbError::from)?;
    let old = email::lock(&mut tx).await?;
    let given = password.is_some();
    if new.username.is_some() {
        if let Some(password) = password {
            new.password = Some(
                state
                    .secret_key()
                    .and_then(|key| key.seal(new.id, password.as_bytes()))
                    .map_err(|e| Problem::internal(&e))?,
            );
        } else {
            // The stored password goes only to the server it was given for.
            let kept = old.as_ref().filter(|old| {
                (&old.host, old.port, &old.security, &old.username)
                    == (&new.host, new.port, &new.security, &new.username)
                    && old.password.is_some()
            });
            let Some(kept) = kept else {
                return Err(Problem::validation(vec![wrong(
                    "password",
                    "Enter the password again.",
                )]));
            };
            new.id = kept.id;
            new.password.clone_from(&kept.password);
        }
    } else {
        new.id = old.as_ref().map_or(new.id, |old| old.id);
    }
    if given || old.as_ref() != Some(&new) {
        email::put(&mut tx, &new).await?;
        let about = record::target(TargetKind::Settings, None, None);
        record::admin(
            &mut tx,
            &admin.actor,
            "settings.email",
            Some(about),
            json!({}),
        )
        .await?;
    }
    tx.commit().await.map_err(DbError::from)?;
    Ok(Json(shown(Some(new))))
}

/// Stop sending email.
#[utoipa::path(delete, path = "/admin/email", tag = "users",
    responses((status = 204),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json")
    ))]
async fn delete_email(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
) -> Result<StatusCode, Problem> {
    let mut tx = state.db.begin().await.map_err(DbError::from)?;
    if email::delete(&mut tx).await? {
        let about = record::target(TargetKind::Settings, None, None);
        record::admin(
            &mut tx,
            &admin.actor,
            "settings.email_off",
            Some(about),
            json!({}),
        )
        .await?;
    }
    tx.commit().await.map_err(DbError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Send a test letter to your own address.
#[utoipa::path(post, path = "/admin/email/test", tag = "users",
    responses((status = 200, body = EmailTest),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Email is not set up", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many test letters", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn test_email(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
) -> Result<Json<EmailTest>, Problem> {
    mail::set_up(&state).await?;
    state
        .mail
        .tests
        .take(admin.user.id, Instant::now())
        .map_err(Problem::rate_limited)?;
    let sent = match mail::address(&admin.user.email) {
        Some(to) => {
            let letter = Letter::test(to, state.config.origin().to_string());
            mail::send(&state, &letter).await
        }
        None => Err(anyhow::anyhow!("your own address cannot be used")),
    };
    // Only the admin who set the server up reads this, and nothing logs it.
    let problem = sent.err().map(|error| format!("{error:#}"));
    Ok(Json(EmailTest {
        ok: problem.is_none(),
        problem,
    }))
}

/// Ask for a link that sets a new password, sent to the account's address.
#[utoipa::path(post, path = "/auth/password-reset/request", tag = "auth", request_body = PasswordResetRequest,
    responses((status = 202, description = "A letter is sent if there is such an account"),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Email is not set up", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn request_reset(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<PasswordResetRequest>,
) -> Result<StatusCode, Problem> {
    let ip = client_ip(peer.ip(), &headers, &state.config.trusted_proxies);
    state
        .limiter
        .address_allowed(ip, Instant::now())
        .map_err(Problem::rate_limited)?;
    mail::set_up(&state).await?;
    let email = request.email.trim().to_owned();
    if admin::check_email(&email).is_err() {
        return Err(Problem::validation(vec![wrong(
            "email",
            "Enter an email address.",
        )]));
    }
    state.limiter.address_failed(ip, Instant::now());
    // The account is looked for after the answer, which so takes the same time either way.
    if let Some(place) = state.mail.place() {
        let actor = Actor {
            kind: ActorKind::Unknown,
            id: None,
            name: None,
            api_key: None,
            ip: Some(ip.to_string()),
        };
        tokio::spawn(async move {
            if let Err(problem) = send_reset(&state, place, &email, &actor).await {
                tracing::warn!(detail = %problem.detail, "could not make a reset link");
            }
        });
    }
    Ok(StatusCode::ACCEPTED)
}

async fn send_reset(
    state: &AppState,
    place: Place,
    email: &str,
    actor: &Actor,
) -> Result<(), Problem> {
    let mut tx = state.db.begin().await.map_err(DbError::from)?;
    // Held from here, so that the address cannot change before the link is made for it.
    let Some(id) = users::lock_by_email(&mut tx, email).await? else {
        return Ok(());
    };
    let Some(account) = users::lock(&mut tx, id).await? else {
        return Ok(());
    };
    let user = account.user;
    if state.mail.resets.take(id, Instant::now()).is_err() {
        return Ok(());
    }
    let about = record::user(id, &user.username);
    record::reset_request(&mut tx, actor, about).await?;
    // Only to an address that was confirmed: whoever reads mail at a mistyped one must not get
    // the account.
    let letter = match mail::address(&user.email).filter(|_| account.email_confirmed) {
        Some(to) => {
            let token = secrets::token().map_err(|e| Problem::internal(&e))?;
            let expires_at = OffsetDateTime::now_utc() + RESET_LASTS;
            links::put_reset(&mut tx, id, &Sha256::digest(&token), expires_at, false).await?;
            let link = format!("{}/reset-password#{token}", state.config.origin());
            Some(Letter::password_reset(to, &user.username, link, "one hour"))
        }
        None => None,
    };
    tx.commit().await.map_err(DbError::from)?;
    if let Some(letter) = letter {
        mail::post(state, place, letter);
    }
    Ok(())
}
