//! The ports of a server, as `docs/api/network.md` describes them.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    network::{CreatePort, Port, PortList, PortSettings, UpdatePort},
};
use kurogane_db::ports::{self as store, Added, Removed, Updated};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, conflict, forbidden, load, load_for, respec, shows_as_written};
use crate::{AppState, Problem, auth::CurrentUser, extract::ApiJson};

const MAX_NOTE_CHARS: usize = 64;
const MAX_LIMIT: i16 = 100;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list, add))
        .routes(routes!(update, remove))
        .routes(routes!(set_settings))
}

fn invalid(field: &str, message: &str) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.into(),
        message: message.into(),
    }])
}

fn busy() -> Problem {
    conflict("The server's ports cannot change while other work on it is under way.")
}

/// A note as it is stored: without the spaces around it, and possibly empty.
fn checked(note: &str) -> Result<&str, Problem> {
    let note = note.trim();
    if note.chars().count() > MAX_NOTE_CHARS || !shows_as_written(note) {
        return Err(invalid(
            "note",
            "Use at most 64 characters, on one line without control or invisible ones.",
        ));
    }
    Ok(note)
}

/// An ID that is not a UUID names no port.
fn port_id(id: &str) -> Result<Uuid, Problem> {
    Uuid::parse_str(id).map_err(|_| Problem::not_found())
}

/// List a server's ports.
#[utoipa::path(
    get,
    path = "/servers/{id}/ports",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The ports, the primary one first", body = PortList),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<PortList>, Problem> {
    load_for(&state, &caller, id, Permission::NetworkRead).await?;
    let (limit, available) = store::room(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok(Json(PortList {
        items: store::list(&state.db, id).await?,
        limit,
        available,
    }))
}

/// Give a server another port.
#[utoipa::path(
    post,
    path = "/servers/{id}/ports",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = CreatePort,
    responses(
        (status = 201, description = "Added; the server has it from its next start", body = Port),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`port_limit`, `port_taken`, or `conflict`", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn add(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<CreatePort>,
) -> Result<(StatusCode, Json<Port>), Problem> {
    let (_, access) = load_for(&state, &caller, id, Permission::NetworkWrite).await?;
    let admin = access.is_admin();
    if request.port.is_some() && !admin {
        return Err(forbidden());
    }
    let note = checked(&request.note)?;
    if request.port.is_some_and(|port| port < 1024) {
        return Err(invalid("port", "Use a port from 1024 to 65535."));
    }
    let added = store::add(&state.db, id, note, request.port, admin, &actor);
    match respec(&state, id, added).await? {
        Added::Done(port) => Ok((StatusCode::CREATED, Json(port))),
        Added::NoServer => Err(Problem::not_found()),
        Added::Busy => Err(busy()),
        Added::Limit => Err(Problem::new(
            ErrorCode::PortLimit,
            "The server has as many extra ports as it may have.",
        )),
        Added::Taken => Err(Problem::new(ErrorCode::PortTaken, "That port is in use.")),
        Added::NoneFree => Err(conflict("The server's node has no free port.")),
        Added::NoSuchPort => Err(invalid("port", "The node has no such port.")),
    }
}

/// Change a port's note, or make it the primary one.
#[utoipa::path(
    patch,
    path = "/servers/{id}/ports/{port}",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server"), ("port" = Uuid, Path, description = "The port")),
    request_body = UpdatePort,
    responses(
        (status = 200, description = "Changed; the server sees it from its next start", body = Port),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or port, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Other work on the server is under way", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Path((server, port)): Path<(String, String)>,
    ApiJson(request): ApiJson<UpdatePort>,
) -> Result<Json<Port>, Problem> {
    let id = Uuid::parse_str(&server).map_err(|_| Problem::not_found())?;
    load_for(&state, &caller, id, Permission::NetworkWrite).await?;
    let port = port_id(&port)?;
    let note = request.note.as_deref().map(checked).transpose()?;
    if request.primary == Some(false) {
        return Err(invalid(
            "primary",
            "Make another port the primary one instead.",
        ));
    }
    let primary = request.primary.is_some();
    let updated = store::update(&state.db, id, port, note, primary, &actor);
    match respec(&state, id, updated).await? {
        Updated::Done(port) => Ok(Json(port)),
        Updated::NoServer | Updated::NoPort => Err(Problem::not_found()),
        Updated::Busy => Err(busy()),
    }
}

/// Take a port away from a server.
#[utoipa::path(
    delete,
    path = "/servers/{id}/ports/{port}",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server"), ("port" = Uuid, Path, description = "The port")),
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or port, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The primary port, or other work on the server is under way", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn remove(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Path((server, port)): Path<(String, String)>,
) -> Result<StatusCode, Problem> {
    let id = Uuid::parse_str(&server).map_err(|_| Problem::not_found())?;
    load_for(&state, &caller, id, Permission::NetworkWrite).await?;
    let removed = store::remove(&state.db, id, port_id(&port)?, &actor);
    match respec(&state, id, removed).await? {
        Removed::Done => Ok(StatusCode::NO_CONTENT),
        Removed::NoServer | Removed::NoPort => Err(Problem::not_found()),
        Removed::Busy => Err(busy()),
        Removed::Primary => Err(conflict("The primary port cannot be removed.")),
    }
}

/// Set how many extra ports people may add to a server.
#[utoipa::path(
    patch,
    path = "/servers/{id}/network-settings",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = PortSettings,
    responses(
        (status = 200, description = "The settings", body = PortSettings),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not an admin, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn set_settings(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<PortSettings>,
) -> Result<Json<PortSettings>, Problem> {
    let (server, access) = load(&state, &caller, id).await?;
    // It changes settings, so a key needs the permission for that too.
    if !(access.is_admin() && access.allows(Permission::NetworkWrite, server.suspended)) {
        return Err(forbidden());
    }
    if !(0..=MAX_LIMIT).contains(&request.limit) {
        return Err(invalid("limit", "Use a whole number from 0 to 100."));
    }
    if !store::set_limit(&state.db, id, request.limit, &actor).await? {
        return Err(Problem::not_found());
    }
    Ok(Json(request))
}
