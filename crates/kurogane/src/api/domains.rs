//! Cloudflare tokens, the panel's own and each person's, and the domains shared with everyone.
//! As `docs/api/domains.md` describes it.
//!
//! `owner` is None for the panel's own. A token of another owner is not there, for anyone.

use std::time::Instant;

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{
    ErrorCode, FieldError,
    account::TargetKind,
    domains::{
        CreateDnsCredential, CreateSharedDomain, DnsCredential, DnsZone, SharedDomain,
        UpdateDnsCredential, UpdateSharedDomain,
    },
};
use kurogane_db::{
    audit::{Actor, Note},
    domains::{self as db, Change, Credential, Zone},
};
use time::OffsetDateTime;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::servers::Id;
use crate::{
    AppState, Problem,
    auth::{AdminUser, SessionUser},
    domains::{self, Fault},
    extract::ApiJson,
    supervisor,
};

/// How many tokens a person may set up.
const MOST: i64 = 10;
const MOST_PER_SERVER: i16 = 100;
const MOST_RESERVED: usize = 200;
/// Cloudflare's tokens are 40 characters or more.
const TOKEN_LENGTH: std::ops::RangeInclusive<usize> = 20..=512;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_credentials, create_credential))
        .routes(routes!(update_credential, delete_credential))
        .routes(routes!(test_credential))
        .routes(routes!(list_zones))
        .routes(routes!(list_own_credentials, create_own_credential))
        .routes(routes!(update_own_credential, delete_own_credential))
        .routes(routes!(test_own_credential))
        .routes(routes!(list_own_zones))
        .routes(routes!(list_shared, create_shared))
        .routes(routes!(update_shared, delete_shared))
}

fn view(row: Credential) -> DnsCredential {
    DnsCredential {
        id: row.id,
        name: row.name,
        last_four: row.last_four,
        tested_at: row.tested_at,
        problem: row.problem,
    }
}

fn shared(zone: Zone) -> SharedDomain {
    SharedDomain {
        id: zone.id,
        domain: zone.domain,
        credential_id: zone.credential_id,
        enabled: zone.enabled,
        per_server: zone.per_server,
        reserved: zone.reserved,
        used: zone.used,
    }
}

fn wrong(field: &str, message: impl Into<String>) -> FieldError {
    FieldError {
        field: field.to_owned(),
        message: message.into(),
    }
}

fn invalid(field: &str, message: impl Into<String>) -> Problem {
    Problem::validation(vec![wrong(field, message)])
}

/// What a request answers when Cloudflare did not say what it was asked.
pub(super) fn unavailable(fault: &Fault) -> Problem {
    match fault {
        Fault::Busy(wait) => Problem::rate_limited(wait.as_secs().max(1)),
        fault => Problem::new(ErrorCode::Unavailable, fault.say()),
    }
}

fn parse_name(name: &str) -> Result<String, FieldError> {
    let name = name.trim();
    let visible = |c: char| !c.is_control() && !supervisor::unseen(c);
    if (1..=64).contains(&name.chars().count()) && name.chars().all(visible) {
        Ok(name.to_owned())
    } else {
        Err(wrong("name", "Use 1 to 64 visible characters."))
    }
}

/// Only a token that can be limited: never the global key of an account.
fn parse_token(token: &str) -> Result<&str, FieldError> {
    let token = token.trim();
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    if token.starts_with("cfk_") || ((37..=45).contains(&token.len()) && token.bytes().all(hex)) {
        return Err(wrong(
            "token",
            "This is the global key of the account, which may do everything. Make an API token \
             that may only edit DNS.",
        ));
    }
    if !TOKEN_LENGTH.contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(wrong("token", "Enter the API token."));
    }
    Ok(token)
}

/// Why a token was not taken.
enum Refusal {
    /// It does not do, for this reason.
    Token(String),
    Cloudflare(Fault),
}

impl From<Fault> for Refusal {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Busy(_) | Fault::Unreachable => Self::Cloudflare(fault),
            _ => Self::Token("Cloudflare does not accept this token.".to_owned()),
        }
    }
}

impl From<Refusal> for Problem {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Token(say) => invalid("token", say),
            Refusal::Cloudflare(fault) => unavailable(&fault),
        }
    }
}

/// Asks Cloudflare whether the token is in use, sees a domain, and can do no more than DNS as
/// far as that can be found out.
async fn check(state: &AppState, token: &str) -> Result<(), Refusal> {
    let api = state.domains.cloudflare.with(token);
    // A token of an account cannot be asked about this way.
    if !token.starts_with("cfat_") && !api.active().await? {
        return Err(Refusal::Token(
            "Cloudflare says the token is not active.".to_owned(),
        ));
    }
    let zones = match api.zones().await {
        Err(Fault::Refused) => Vec::new(),
        zones => zones?,
    };
    let Some(zone) = zones.first() else {
        return Err(Refusal::Token(
            "The token sees no domain. It needs Zone Read as well as DNS Edit, for at least one \
             domain."
                .to_owned(),
        ));
    };
    if api.may_read(&["zones", &zone.id, "settings"]).await?
        || api.may_read(&["user", "tokens"]).await?
    {
        return Err(Refusal::Token(
            "The token may do more than edit DNS: it can read the settings of a domain or your \
             other tokens. Make one with only DNS Edit and Zone Read."
                .to_owned(),
        ));
    }
    Ok(())
}

/// Trying a token out asks Cloudflare several things, so nobody may do it endlessly.
fn count_try(state: &AppState, user: Uuid) -> Result<(), Problem> {
    state
        .domains
        .tests
        .take(user, Instant::now())
        .map_err(Problem::rate_limited)
}

fn now() -> OffsetDateTime {
    // To the microsecond, which is all PostgreSQL keeps.
    OffsetDateTime::now_utc().truncate_to_microsecond()
}

/// Puts a token that was tried out into the row, sealed.
fn seal(state: &AppState, row: &mut Credential, token: &str) -> Result<(), Problem> {
    let sealed = state
        .secret_key()
        .and_then(|key| key.seal(row.id, token.as_bytes()))
        .map_err(|e| Problem::internal(&e))?;
    row.token = Some(sealed);
    token[token.len() - 4..].clone_into(&mut row.last_four);
    row.tested_at = now();
    row.problem = None;
    Ok(())
}

fn done(change: Change) -> Result<(), Problem> {
    let (code, say) = match change {
        Change::Done => return Ok(()),
        Change::NameTaken => (ErrorCode::NameTaken, "There is one of that name already."),
        Change::TooMany => (
            ErrorCode::Conflict,
            "You have 10 already. Delete one that you do not use.",
        ),
        Change::InUse => (
            ErrorCode::Conflict,
            "Domains are shared or addresses were made with it. Remove those first.",
        ),
        Change::Changed => (
            ErrorCode::Conflict,
            "It was changed in the meantime. Look at it again.",
        ),
    };
    Err(Problem::new(code, say))
}

async fn find(state: &AppState, owner: Option<Uuid>, id: Uuid) -> Result<Credential, Problem> {
    db::credential(&state.db, id)
        .await?
        .filter(|row| row.owner_id == owner)
        .ok_or_else(Problem::not_found)
}

fn note(actor: &Actor, action: &'static str, row: &Credential) -> Note {
    let kind = TargetKind::DnsCredential;
    Note::admin(actor, action, kind, row.id, row.name.clone())
}

async fn list(state: &AppState, owner: Option<Uuid>) -> Result<Json<Vec<DnsCredential>>, Problem> {
    let rows = db::credentials(&state.db, owner).await?;
    Ok(Json(rows.into_iter().map(view).collect()))
}

async fn create(
    state: &AppState,
    owner: Option<Uuid>,
    user: Uuid,
    actor: &Actor,
    request: CreateDnsCredential,
) -> Result<(StatusCode, Json<DnsCredential>), Problem> {
    let (name, token) = match (parse_name(&request.name), parse_token(&request.token)) {
        (Ok(name), Ok(token)) => (name, token),
        (name, token) => {
            let errors = name.err().into_iter().chain(token.err()).collect();
            return Err(Problem::validation(errors));
        }
    };
    // Before Cloudflare is asked. Storing it decides.
    let has = db::credentials(&state.db, owner).await?;
    if owner.is_some() && has.len() as i64 >= MOST {
        done(Change::TooMany)?;
    }
    count_try(state, user)?;
    check(state, token).await?;
    let mut row = Credential {
        id: Uuid::now_v7(),
        owner_id: owner,
        name,
        token: None,
        last_four: String::new(),
        tested_at: now(),
        problem: None,
    };
    seal(state, &mut row, token)?;
    let note = note(actor, "dns_credential.create", &row);
    done(db::add_credential(&state.db, &row, MOST, &note).await?)?;
    Ok((StatusCode::CREATED, Json(view(row))))
}

async fn update(
    state: &AppState,
    owner: Option<Uuid>,
    user: Uuid,
    actor: &Actor,
    id: Uuid,
    request: UpdateDnsCredential,
) -> Result<Json<DnsCredential>, Problem> {
    let old = find(state, owner, id).await?;
    let mut row = old.clone();
    if let Some(name) = &request.name {
        row.name = parse_name(name).map_err(|e| Problem::validation(vec![e]))?;
    }
    if let Some(token) = &request.token {
        let token = parse_token(token).map_err(|e| Problem::validation(vec![e]))?;
        count_try(state, user)?;
        check(state, token).await?;
        seal(state, &mut row, token)?;
    }
    let note = note(actor, "dns_credential.update", &row);
    done(db::update_credential(&state.db, &old, &row, &note).await?)?;
    // What could not be done for want of a token that works can be now.
    if request.token.is_some() {
        db::retry(&state.db, id).await?;
        state.domains.wake();
    }
    Ok(Json(view(row)))
}

async fn delete(
    state: &AppState,
    owner: Option<Uuid>,
    actor: &Actor,
    id: Uuid,
) -> Result<StatusCode, Problem> {
    let row = find(state, owner, id).await?;
    let note = note(actor, "dns_credential.delete", &row);
    match db::delete_credential(&state.db, id, &note).await? {
        // It went in the meantime.
        Change::Changed => Err(Problem::not_found()),
        change => done(change).map(|()| StatusCode::NO_CONTENT),
    }
}

async fn test(
    state: &AppState,
    owner: Option<Uuid>,
    user: Uuid,
    id: Uuid,
) -> Result<Json<DnsCredential>, Problem> {
    let mut row = find(state, owner, id).await?;
    count_try(state, user)?;
    let token = domains::token_of(state, &row).map_err(|e| Problem::internal(&e))?;
    row.problem = match token {
        Some(token) => match check(state, &token).await {
            Ok(()) => None,
            Err(Refusal::Token(say)) => Some(say),
            Err(Refusal::Cloudflare(fault)) => Some(fault.say()),
        },
        None => Some("The token has to be entered again.".to_owned()),
    };
    row.tested_at = now();
    db::tested(&state.db, id, row.tested_at, row.problem.as_deref()).await?;
    if row.problem.is_none() {
        db::retry(&state.db, id).await?;
        state.domains.wake();
    }
    Ok(Json(view(row)))
}

/// The domains that the token of a credential sees.
pub(super) async fn zones_of(
    state: &AppState,
    credential: &Credential,
) -> Result<(String, Vec<domains::Zone>), Problem> {
    let token = domains::token_of(state, credential)
        .map_err(|e| Problem::internal(&e))?
        .ok_or_else(|| {
            Problem::new(
                ErrorCode::Unavailable,
                "The Cloudflare token has to be entered again.",
            )
        })?;
    let zones = state.domains.cloudflare.with(&token).zones().await;
    let zones = zones.map_err(|fault| unavailable(&fault))?;
    Ok((token, zones))
}

async fn zones(
    state: &AppState,
    owner: Option<Uuid>,
    id: Uuid,
) -> Result<Json<Vec<DnsZone>>, Problem> {
    let row = find(state, owner, id).await?;
    let (_, zones) = zones_of(state, &row).await?;
    Ok(Json(
        zones
            .into_iter()
            .map(|zone| DnsZone {
                zone_id: zone.id,
                domain: zone.name,
            })
            .collect(),
    ))
}

/// One or more labels of letters, digits and hyphens, in lower case.
pub(super) fn parse_labels(name: &str) -> Option<String> {
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    (name.len() <= 253 && name.split('.').all(label)).then(|| name.to_ascii_lowercase())
}

fn parse_per_server(number: i16) -> Result<i16, Problem> {
    if (0..=MOST_PER_SERVER).contains(&number) {
        Ok(number)
    } else {
        Err(invalid("per_server", "Use a number from 0 to 100."))
    }
}

fn parse_reserved(names: &[String]) -> Result<Vec<String>, Problem> {
    let parsed: Option<Vec<String>> = names.iter().map(|name| parse_labels(name)).collect();
    match parsed {
        Some(mut names) if names.len() <= MOST_RESERVED => {
            names.sort_unstable();
            names.dedup();
            Ok(names)
        }
        _ => Err(invalid(
            "reserved",
            "Give up to 200 names of letters, digits, hyphens and dots.",
        )),
    }
}

async fn share(
    state: &AppState,
    actor: &Actor,
    request: CreateSharedDomain,
) -> Result<(StatusCode, Json<SharedDomain>), Problem> {
    let per_server = parse_per_server(request.per_server)?;
    let reserved = parse_reserved(&request.reserved)?;
    let credential = find(state, None, request.credential_id)
        .await
        .map_err(|_| invalid("credential_id", "The panel has no such token."))?;
    let (_, zones) = zones_of(state, &credential).await?;
    let zone = zones
        .into_iter()
        .find(|zone| zone.id == request.zone_id)
        .ok_or_else(|| invalid("zone_id", "The token does not see such a domain."))?;
    let row = Zone {
        id: Uuid::now_v7(),
        credential_id: credential.id,
        domain: zone.name.to_ascii_lowercase(),
        zone_id: zone.id,
        enabled: true,
        per_server,
        reserved,
        used: 0,
    };
    let kind = TargetKind::SharedDomain;
    let note = Note::admin(
        actor,
        "shared_domain.create",
        kind,
        row.id,
        row.domain.clone(),
    );
    done(db::add_zone(&state.db, &row, &note).await?)?;
    Ok((StatusCode::CREATED, Json(shared(row))))
}

async fn change_shared(
    state: &AppState,
    actor: &Actor,
    id: Uuid,
    request: UpdateSharedDomain,
) -> Result<Json<SharedDomain>, Problem> {
    let old = db::zone(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let per_server = request.per_server.map(parse_per_server).transpose()?;
    let reserved = request
        .reserved
        .as_deref()
        .map(parse_reserved)
        .transpose()?;
    let kind = TargetKind::SharedDomain;
    let note = Note::admin(actor, "shared_domain.update", kind, id, old.domain);
    if !db::update_zone(
        &state.db,
        id,
        request.enabled,
        per_server,
        reserved.as_deref(),
        &note,
    )
    .await?
    {
        return Err(Problem::not_found());
    }
    let new = db::zone(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok(Json(shared(new)))
}

async fn unshare(state: &AppState, actor: &Actor, id: Uuid) -> Result<StatusCode, Problem> {
    let zone = db::zone(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let kind = TargetKind::SharedDomain;
    let note = Note::admin(actor, "shared_domain.delete", kind, id, zone.domain);
    match db::delete_zone(&state.db, id, &note).await? {
        Change::Changed => Err(Problem::not_found()),
        change => done(change).map(|()| StatusCode::NO_CONTENT),
    }
}

/// List the panel's Cloudflare tokens.
#[utoipa::path(
    get,
    path = "/admin/dns-credentials",
    tag = "domains",
    responses(
        (status = 200, description = "The tokens, by name", body = Vec<DnsCredential>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_credentials(
    State(state): State<AppState>,
    _: AdminUser,
) -> Result<Json<Vec<DnsCredential>>, Problem> {
    list(&state, None).await
}

/// Add one of the panel's Cloudflare tokens. It is tried out first.
#[utoipa::path(
    post,
    path = "/admin/dns-credentials",
    tag = "domains",
    request_body = CreateDnsCredential,
    responses(
        (status = 201, description = "Added", body = DnsCredential),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted, or the token does not do", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
        (status = 503, description = "Cloudflare could not be reached", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create_credential(
    State(state): State<AppState>,
    AdminUser { user, actor, .. }: AdminUser,
    ApiJson(request): ApiJson<CreateDnsCredential>,
) -> Result<(StatusCode, Json<DnsCredential>), Problem> {
    create(&state, None, user.id, &actor, request).await
}

/// Change one of the panel's Cloudflare tokens.
#[utoipa::path(
    patch,
    path = "/admin/dns-credentials/{id}",
    tag = "domains",
    params(("id" = Uuid, Path, description = "The token")),
    request_body = UpdateDnsCredential,
    responses(
        (status = 200, description = "The token as it is now", body = DnsCredential),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such token, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`, or `conflict` when it changed in the meantime", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted, or the token does not do", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
        (status = 503, description = "Cloudflare could not be reached", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_credential(
    State(state): State<AppState>,
    AdminUser { user, actor, .. }: AdminUser,
    Id(id): Id,
    ApiJson(request): ApiJson<UpdateDnsCredential>,
) -> Result<Json<DnsCredential>, Problem> {
    update(&state, None, user.id, &actor, id, request).await
}

/// Delete one of the panel's Cloudflare tokens.
#[utoipa::path(
    delete,
    path = "/admin/dns-credentials/{id}",
    tag = "domains",
    params(("id" = Uuid, Path, description = "The token")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such token, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`: domains are shared or records were made with it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_credential(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    delete(&state, None, &actor, id).await
}

/// Try one of the panel's Cloudflare tokens again.
#[utoipa::path(
    post,
    path = "/admin/dns-credentials/{id}/test",
    tag = "domains",
    params(("id" = Uuid, Path, description = "The token")),
    responses(
        (status = 200, description = "The token with the new result", body = DnsCredential),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such token, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn test_credential(
    State(state): State<AppState>,
    AdminUser { user, .. }: AdminUser,
    Id(id): Id,
) -> Result<Json<DnsCredential>, Problem> {
    test(&state, None, user.id, id).await
}

/// The domains one of the panel's Cloudflare tokens sees.
#[utoipa::path(
    get,
    path = "/admin/dns-credentials/{id}/zones",
    tag = "domains",
    params(("id" = Uuid, Path, description = "The token")),
    responses(
        (status = 200, description = "The domains the token sees", body = Vec<DnsZone>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such token, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many requests for Cloudflare", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
        (status = 503, description = "Cloudflare could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_zones(
    State(state): State<AppState>,
    _: AdminUser,
    Id(id): Id,
) -> Result<Json<Vec<DnsZone>>, Problem> {
    zones(&state, None, id).await
}

/// List your own Cloudflare tokens.
#[utoipa::path(
    get,
    path = "/account/dns-credentials",
    tag = "domains",
    responses(
        (status = 200, description = "The tokens, by name", body = Vec<DnsCredential>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key, or from another origin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_own_credentials(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
) -> Result<Json<Vec<DnsCredential>>, Problem> {
    list(&state, Some(user.id)).await
}

/// Add one of your own Cloudflare tokens. It is tried out first.
#[utoipa::path(
    post,
    path = "/account/dns-credentials",
    tag = "domains",
    request_body = CreateDnsCredential,
    responses(
        (status = 201, description = "Added", body = DnsCredential),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`, or `conflict` past 10", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted, or the token does not do", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
        (status = 503, description = "Cloudflare could not be reached", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create_own_credential(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    ApiJson(request): ApiJson<CreateDnsCredential>,
) -> Result<(StatusCode, Json<DnsCredential>), Problem> {
    create(&state, Some(user.id), user.id, &actor, request).await
}

/// Change one of your own Cloudflare tokens.
#[utoipa::path(
    patch,
    path = "/account/dns-credentials/{id}",
    tag = "domains",
    params(("id" = Uuid, Path, description = "The token")),
    request_body = UpdateDnsCredential,
    responses(
        (status = 200, description = "The token as it is now", body = DnsCredential),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such token", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`, or `conflict` when it changed in the meantime", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted, or the token does not do", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
        (status = 503, description = "Cloudflare could not be reached", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_own_credential(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    Id(id): Id,
    ApiJson(request): ApiJson<UpdateDnsCredential>,
) -> Result<Json<DnsCredential>, Problem> {
    update(&state, Some(user.id), user.id, &actor, id, request).await
}

/// Delete one of your own Cloudflare tokens.
#[utoipa::path(
    delete,
    path = "/account/dns-credentials/{id}",
    tag = "domains",
    params(("id" = Uuid, Path, description = "The token")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such token", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`: domains are shared or records were made with it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_own_credential(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    delete(&state, Some(user.id), &actor, id).await
}

/// Try one of your own Cloudflare tokens again.
#[utoipa::path(
    post,
    path = "/account/dns-credentials/{id}/test",
    tag = "domains",
    params(("id" = Uuid, Path, description = "The token")),
    responses(
        (status = 200, description = "The token with the new result", body = DnsCredential),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such token", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn test_own_credential(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
    Id(id): Id,
) -> Result<Json<DnsCredential>, Problem> {
    test(&state, Some(user.id), user.id, id).await
}

/// The domains one of your own Cloudflare tokens sees.
#[utoipa::path(
    get,
    path = "/account/dns-credentials/{id}/zones",
    tag = "domains",
    params(("id" = Uuid, Path, description = "The token")),
    responses(
        (status = 200, description = "The domains the token sees", body = Vec<DnsZone>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such token", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many requests for Cloudflare", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
        (status = 503, description = "Cloudflare could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_own_zones(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
    Id(id): Id,
) -> Result<Json<Vec<DnsZone>>, Problem> {
    zones(&state, Some(user.id), id).await
}

/// List the shared domains.
#[utoipa::path(
    get,
    path = "/admin/domains",
    tag = "domains",
    responses(
        (status = 200, description = "The shared domains, by name", body = Vec<SharedDomain>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_shared(
    State(state): State<AppState>,
    _: AdminUser,
) -> Result<Json<Vec<SharedDomain>>, Problem> {
    let zones = db::zones(&state.db).await?;
    Ok(Json(zones.into_iter().map(shared).collect()))
}

/// Share one of the domains of a token of the panel.
#[utoipa::path(
    post,
    path = "/admin/domains",
    tag = "domains",
    request_body = CreateSharedDomain,
    responses(
        (status = 201, description = "Shared", body = SharedDomain),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`: it is shared already", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many requests for Cloudflare", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
        (status = 503, description = "Cloudflare could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create_shared(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    ApiJson(request): ApiJson<CreateSharedDomain>,
) -> Result<(StatusCode, Json<SharedDomain>), Problem> {
    share(&state, &actor, request).await
}

/// Change who may have what on a shared domain.
#[utoipa::path(
    patch,
    path = "/admin/domains/{id}",
    tag = "domains",
    params(("id" = Uuid, Path, description = "The shared domain")),
    request_body = UpdateSharedDomain,
    responses(
        (status = 200, description = "The domain as it is now", body = SharedDomain),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such domain, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_shared(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    Id(id): Id,
    ApiJson(request): ApiJson<UpdateSharedDomain>,
) -> Result<Json<SharedDomain>, Problem> {
    change_shared(&state, &actor, id, request).await
}

/// Stop sharing a domain.
#[utoipa::path(
    delete,
    path = "/admin/domains/{id}",
    tag = "domains",
    params(("id" = Uuid, Path, description = "The shared domain")),
    responses(
        (status = 204, description = "No longer shared"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such domain, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict` while servers use it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_shared(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    unshare(&state, &actor, id).await
}
