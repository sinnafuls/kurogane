//! The mod sources, for admins. As `docs/api/content.md` describes them.

use std::time::Instant;

use axum::{
    Json,
    extract::{Path, State},
};
use kurogane_core::{
    ErrorCode, FieldError,
    account::TargetKind,
    content::{IntegrationSource, Integrations, Source, UpdateIntegration, UpdateIntegrations},
};
use kurogane_db::{
    audit::{Actor, Note},
    integrations::{self as db, Integration},
};
use time::OffsetDateTime;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    AppState, Problem,
    auth::AdminUser,
    content::{self, Fault, Key},
    extract::ApiJson,
};

/// Of the templates that can be chosen.
const MOST_TEMPLATES: usize = 500;
/// CurseForge's keys are 60 characters.
const KEY_LENGTH: std::ops::RangeInclusive<usize> = 8..=512;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_integrations, update_integrations))
        .routes(routes!(update_integration))
        .routes(routes!(test_integration))
}

fn invalid(field: &str, message: impl Into<String>) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.to_owned(),
        message: message.into(),
    }])
}

fn view(source: Source, row: Integration) -> IntegrationSource {
    IntegrationSource {
        source,
        enabled: row.enabled,
        provides: source.provides().to_vec(),
        needs_key: source.needs_key(),
        last_four: row.last_four,
        tested_at: row.tested_at,
        problem: row.problem,
    }
}

async fn all(state: &AppState) -> Result<Integrations, Problem> {
    let rows = db::all(&state.db).await?;
    let settings = db::settings(&state.db).await?;
    let templates = match &settings.template_slugs {
        Some(slugs) => Some(db::template_ids(&state.db, slugs).await?),
        None => None,
    };
    let sources = Source::ALL
        .into_iter()
        .filter_map(|source| {
            let row = rows.iter().find(|row| row.source == source.as_str())?;
            Some(view(source, row.clone()))
        })
        .collect();
    Ok(Integrations {
        sources,
        templates,
        members_may_install: settings.members_may_install,
        backup_first: settings.backup_first,
    })
}

/// The source of an address, with its row.
async fn find(state: &AppState, name: &str) -> Result<(Source, Integration), Problem> {
    let source = Source::parse(name).ok_or_else(Problem::not_found)?;
    let row = db::get(&state.db, source.as_str())
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok((source, row))
}

/// Trying a source out sends it a request, so nobody may do it endlessly.
fn count_try(state: &AppState, user: Uuid) -> Result<(), Problem> {
    state
        .sources
        .tests
        .take(user, Instant::now())
        .map_err(Problem::rate_limited)
}

fn now() -> OffsetDateTime {
    // To the microsecond, which is all PostgreSQL keeps.
    OffsetDateTime::now_utc().truncate_to_microsecond()
}

async fn problem_of(state: &AppState, source: Source, key: Option<Key>) -> Option<String> {
    match content::try_out(state, source, key).await {
        Ok(()) => None,
        Err(Fault::NoKey) => Some("Enter a key.".to_owned()),
        Err(fault) => Some(fault.say(source)),
    }
}

fn parse_key(source: Source, key: &str) -> Result<(&str, Key), Problem> {
    let key = key.trim();
    let header = content::header_of(source, key)
        .filter(|_| KEY_LENGTH.contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic()));
    match header {
        Some(header) => Ok((key, header)),
        None if source.takes_key() => Err(invalid("key", "Enter the API key.")),
        None => Err(invalid("key", format!("{} has no keys.", source.title()))),
    }
}

/// Puts a key into the row, sealed, or takes it out.
async fn set_key(
    state: &AppState,
    source: Source,
    row: &mut Integration,
    key: Option<&str>,
) -> Result<(), Problem> {
    let Some(key) = key else {
        row.key = None;
        row.last_four = None;
        row.tested_at = None;
        row.problem = None;
        // It does nothing without one.
        row.enabled &= !source.needs_key();
        return Ok(());
    };
    let (key, header) = parse_key(source, key)?;
    let sealed = state
        .secret_key()
        .and_then(|secret| secret.seal(row.id, key.as_bytes()))
        .map_err(|e| Problem::internal(&e))?;
    row.problem = problem_of(state, source, Some(header)).await;
    row.tested_at = Some(now());
    row.key = Some(sealed);
    row.last_four = Some(key[key.len() - 4..].to_owned());
    Ok(())
}

async fn change(
    state: &AppState,
    user: Uuid,
    actor: &Actor,
    name: &str,
    request: UpdateIntegration,
) -> Result<IntegrationSource, Problem> {
    let (source, old) = find(state, name).await?;
    let mut new = old.clone();
    // Whether there will be a key, before the source is asked anything.
    let has_key = match &request.key {
        Some(key) => key.is_some(),
        None => old.key.is_some(),
    };
    if request.enabled == Some(true) && source.needs_key() && !has_key {
        return Err(invalid("enabled", "Enter a key first."));
    }
    new.enabled = request.enabled.unwrap_or(old.enabled);
    if let Some(key) = &request.key {
        if let Some(key) = key {
            parse_key(source, key)?;
            count_try(state, user)?;
        }
        set_key(state, source, &mut new, key.as_deref()).await?;
    }
    let key = match &request.key {
        Some(Some(_)) => Some("set"),
        Some(None) if old.key.is_some() => Some("removed"),
        _ => None,
    };
    if key.is_none() && new.enabled == old.enabled {
        return Ok(view(source, old));
    }
    let mut note = Note::admin(
        actor,
        "integration.update",
        TargetKind::Integration,
        old.id,
        source.title().to_owned(),
    );
    if new.enabled != old.enabled {
        note = note.with("enabled", new.enabled);
    }
    if let Some(key) = key {
        note = note.with("key", key);
    }
    if !db::update(&state.db, &old, &new, &note).await? {
        return Err(Problem::new(
            ErrorCode::Conflict,
            "It was changed in the meantime. Look at it again.",
        ));
    }
    Ok(view(source, new))
}

async fn change_settings(
    state: &AppState,
    actor: &Actor,
    request: UpdateIntegrations,
) -> Result<Integrations, Problem> {
    let old = db::settings(&state.db).await?;
    let mut new = old.clone();
    if let Some(templates) = request.templates {
        new.template_slugs = match templates {
            None => None,
            Some(ids) if ids.len() > MOST_TEMPLATES => {
                return Err(invalid("templates", "Choose up to 500 templates."));
            }
            Some(ids) => Some(
                db::template_slugs(&state.db, &ids)
                    .await?
                    .ok_or_else(|| invalid("templates", "There is no such template."))?,
            ),
        };
    }
    new.members_may_install = request
        .members_may_install
        .unwrap_or(old.members_may_install);
    new.backup_first = request.backup_first.unwrap_or(old.backup_first);
    if new != old {
        let mut note = Note::admin(
            actor,
            "integration.update",
            TargetKind::Integration,
            Uuid::nil(),
            "settings".to_owned(),
        );
        if new.template_slugs != old.template_slugs {
            note = note.with("templates", serde_json::json!(new.template_slugs));
        }
        if new.members_may_install != old.members_may_install {
            note = note.with("members_may_install", new.members_may_install);
        }
        if new.backup_first != old.backup_first {
            note = note.with("backup_first", new.backup_first);
        }
        db::set_settings(&state.db, &new, &note).await?;
    }
    all(state).await
}

/// The mod sources and the settings for them.
#[utoipa::path(
    get,
    path = "/admin/integrations",
    tag = "content",
    responses(
        (status = 200, description = "The settings", body = Integrations),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_integrations(
    State(state): State<AppState>,
    _: AdminUser,
) -> Result<Json<Integrations>, Problem> {
    Ok(Json(all(&state).await?))
}

/// Change which templates use the sources, who may install, and whether to back up first.
#[utoipa::path(
    patch,
    path = "/admin/integrations",
    tag = "content",
    request_body = UpdateIntegrations,
    responses(
        (status = 200, description = "The settings as they are now", body = Integrations),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_integrations(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    ApiJson(request): ApiJson<UpdateIntegrations>,
) -> Result<Json<Integrations>, Problem> {
    Ok(Json(change_settings(&state, &actor, request).await?))
}

/// Turn a source on or off, or set its key. A new key is tried out.
#[utoipa::path(
    patch,
    path = "/admin/integrations/{source}",
    tag = "content",
    params(("source" = String, Path, description = "`modrinth`, `curseforge`, `ftb` or `hangar`")),
    request_body = UpdateIntegration,
    responses(
        (status = 200, description = "The source as it is now. A key that was refused has its `problem`", body = IntegrationSource),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such source, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`: it was changed in the meantime", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn update_integration(
    State(state): State<AppState>,
    AdminUser { user, actor, .. }: AdminUser,
    Path(source): Path<String>,
    ApiJson(request): ApiJson<UpdateIntegration>,
) -> Result<Json<IntegrationSource>, Problem> {
    Ok(Json(
        change(&state, user.id, &actor, &source, request).await?,
    ))
}

/// Ask a source whether it answers and accepts its key.
#[utoipa::path(
    post,
    path = "/admin/integrations/{source}/test",
    tag = "content",
    params(("source" = String, Path, description = "The source")),
    responses(
        (status = 200, description = "The source with the new result", body = IntegrationSource),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such source, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn test_integration(
    State(state): State<AppState>,
    AdminUser { user, .. }: AdminUser,
    Path(source): Path<String>,
) -> Result<Json<IntegrationSource>, Problem> {
    let (source, mut row) = find(&state, &source).await?;
    count_try(&state, user.id)?;
    let key = match &row.key {
        Some(sealed) => {
            let opened = state
                .secret_key()
                .and_then(|secret| secret.open(row.id, sealed))
                .and_then(|bytes| Ok(String::from_utf8(bytes)?))
                .map_err(|e| Problem::internal(&e))?;
            content::header_of(source, &opened)
        }
        None => None,
    };
    row.problem = problem_of(&state, source, key).await;
    row.tested_at = Some(now());
    let problem = row.problem.as_deref();
    db::tested(
        &state.db,
        source.as_str(),
        row.key.as_deref(),
        now(),
        problem,
    )
    .await?;
    Ok(Json(view(source, row)))
}
