//! Resource history and alerts of a server, as `docs/api/history.md` describes them.

use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
};
use kurogane_core::{
    FieldError, Permission,
    history::{Alert, AlertMetric, CreateAlert, History, UpdateAlert},
};
use kurogane_db::{
    audit::{Actor, Note},
    history as store,
};
use serde::Deserialize;
use time::{Duration, OffsetDateTime};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, conflict, load_for};
use crate::{AppState, Problem, auth::CurrentUser, extract::ApiJson};

/// Alerts that one server may have.
const MOST: i64 = 10;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(history))
        .routes(routes!(list, add))
        .routes(routes!(update, remove))
}

#[derive(Deserialize)]
struct HistoryQuery {
    range: String,
}

fn invalid(field: &str, message: &str) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.into(),
        message: message.into(),
    }])
}

/// What a server used over days, and when it started, stopped and crashed.
#[utoipa::path(
    get,
    path = "/servers/{id}/history",
    tag = "servers",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("range" = String, Query, description = "`day`, `week` or `quarter`"),
    ),
    responses(
        (status = 200, description = "A sample for each step with readings, and the marks", body = History),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "No such range", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn history(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
    query: Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<Json<History>, Problem> {
    load_for(&state, &caller, id, Permission::ConsoleRead).await?;
    let range = query.map(|Query(query)| query.range);
    let (step, kept) = match range.as_deref() {
        Ok("day") => (60_i16, Duration::hours(24)),
        Ok("week") => (300, Duration::days(7)),
        Ok("quarter") => (3600, Duration::days(90)),
        _ => return Err(invalid("range", "Use day, week or quarter.")),
    };
    let since = OffsetDateTime::now_utc() - kept;
    Ok(Json(History {
        step_seconds: step.into(),
        samples: store::samples(&state.db, id, step, since).await?,
        marks: store::marks(&state.db, id, since).await?,
    }))
}

/// List a server's resource alerts.
#[utoipa::path(
    get,
    path = "/servers/{id}/alerts",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "Oldest first", body = Vec<Alert>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<Vec<Alert>>, Problem> {
    load_for(&state, &caller, id, Permission::ConsoleRead).await?;
    Ok(Json(store::alerts(&state.db, id).await?))
}

/// The numbers, if they are in range.
fn checked(percent: i64, minutes: i64) -> Result<(i16, i16), Problem> {
    let within = |number: i64, most: i64| {
        i16::try_from(number)
            .ok()
            .filter(|_| (1..=most).contains(&number))
    };
    let percent = within(percent, 100).ok_or_else(|| invalid("percent", "Use 1 to 100."))?;
    let minutes = within(minutes, 60).ok_or_else(|| invalid("minutes", "Use 1 to 60."))?;
    Ok((percent, minutes))
}

fn note(
    actor: &Actor,
    action: &'static str,
    server: Uuid,
    server_name: &str,
    alert: &Alert,
) -> Note {
    let area = Some(kurogane_core::account::ActivityArea::Settings);
    Note::server(actor, action, area, server, server_name)
        .with("metric", alert.metric.as_str())
        .with("percent", alert.percent)
        .with("minutes", alert.minutes)
}

/// Add a resource alert.
#[utoipa::path(
    post,
    path = "/servers/{id}/alerts",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = CreateAlert,
    responses(
        (status = 201, description = "Added", body = Alert),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The server has 10 already", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn add(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<CreateAlert>,
) -> Result<(StatusCode, Json<Alert>), Problem> {
    let (server, _) = load_for(&state, &caller, id, Permission::AlertsWrite).await?;
    let (percent, minutes) = checked(request.percent, request.minutes)?;
    let alert = Alert {
        id: Uuid::now_v7(),
        metric: request.metric,
        percent,
        minutes,
        enabled: request.enabled,
        active_since: None,
    };
    let note = note(&actor, "alert.create", id, &server.name, &alert);
    if !store::add_alert(&state.db, id, &alert, MOST, &note).await? {
        return Err(conflict("A server may have 10 alerts."));
    }
    Ok((StatusCode::CREATED, Json(alert)))
}

/// An alert of this server. An ID that is not a UUID names none.
async fn found(state: &AppState, server: Uuid, alert: &str) -> Result<Alert, Problem> {
    let alert = Uuid::parse_str(alert).map_err(|_| Problem::not_found())?;
    store::alert(&state.db, server, alert)
        .await?
        .ok_or_else(Problem::not_found)
}

/// Change or switch a resource alert. A change clears it.
#[utoipa::path(
    patch,
    path = "/servers/{id}/alerts/{alert}",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server"), ("alert" = Uuid, Path, description = "The alert")),
    request_body = UpdateAlert,
    responses(
        (status = 200, description = "The alert as it is now", body = Alert),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or alert", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Path((server, alert)): Path<(String, String)>,
    ApiJson(request): ApiJson<UpdateAlert>,
) -> Result<Json<Alert>, Problem> {
    let id = Uuid::parse_str(&server).map_err(|_| Problem::not_found())?;
    let (server, _) = load_for(&state, &caller, id, Permission::AlertsWrite).await?;
    let old = found(&state, id, &alert).await?;
    let (percent, minutes) = checked(
        request.percent.unwrap_or(old.percent.into()),
        request.minutes.unwrap_or(old.minutes.into()),
    )?;
    let metric: AlertMetric = request.metric.unwrap_or(old.metric);
    let enabled = request.enabled.unwrap_or(old.enabled);
    if (metric, percent, minutes, enabled) == (old.metric, old.percent, old.minutes, old.enabled) {
        return Ok(Json(old));
    }
    let new = Alert {
        metric,
        percent,
        minutes,
        enabled,
        active_since: None,
        ..old
    };
    let note = note(&actor, "alert.update", id, &server.name, &new);
    if !store::update_alert(&state.db, id, &new, &note).await? {
        return Err(Problem::not_found());
    }
    Ok(Json(new))
}

/// Delete a resource alert.
#[utoipa::path(
    delete,
    path = "/servers/{id}/alerts/{alert}",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server"), ("alert" = Uuid, Path, description = "The alert")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or alert", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn remove(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Path((server, alert)): Path<(String, String)>,
) -> Result<StatusCode, Problem> {
    let id = Uuid::parse_str(&server).map_err(|_| Problem::not_found())?;
    let (server, _) = load_for(&state, &caller, id, Permission::AlertsWrite).await?;
    let old = found(&state, id, &alert).await?;
    let note = note(&actor, "alert.delete", id, &server.name, &old);
    if !store::delete_alert(&state.db, id, old.id, &note).await? {
        return Err(Problem::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}
