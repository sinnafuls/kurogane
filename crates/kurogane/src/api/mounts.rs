//! Mounts, and which servers have them, as `docs/api/network.md` describes them.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use kurogane_core::{
    ErrorCode, FieldError,
    network::{CreateMount, Mount, ServerMounts, UpdateMount, valid_source, valid_target},
};
use kurogane_db::{
    mounts::{self, Assigned, Change, MAX_PER_SERVER, MountError},
    servers,
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::servers::{Id, respec, shows_as_written};
use crate::{AppState, Problem, auth::AdminUser, extract::ApiJson};

const MAX_NAME_CHARS: usize = 64;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(update, delete))
        .routes(routes!(of_server, assign))
}

fn field(field: &str, message: impl Into<String>) -> FieldError {
    FieldError {
        field: field.into(),
        message: message.into(),
    }
}

fn invalid(name: &str, message: impl Into<String>) -> Problem {
    Problem::validation(vec![field(name, message)])
}

fn refused(error: MountError) -> Problem {
    match error {
        MountError::NoMount => Problem::not_found(),
        MountError::NameTaken => Problem::new(ErrorCode::NameTaken, "Another mount has that name."),
        MountError::NoNode => invalid("node_ids", "There is no such node."),
        MountError::NotAllowed(node) => invalid(
            "node_ids",
            format!("The node {node} does not allow this directory to be mounted."),
        ),
        MountError::InUse => Problem::new(ErrorCode::MountInUse, "A server uses this mount."),
        MountError::Overlap => invalid(
            "target",
            "A server with this mount has another one at, above or below this path.",
        ),
        MountError::Db(error) => error.into(),
    }
}

/// Checks what was sent and puts it in the form it is stored in.
fn checked(mut change: Change) -> Result<Change, Problem> {
    let mut errors = Vec::new();
    if let Some(name) = &mut change.name {
        name.truncate(name.trim_end().len());
        name.drain(..name.len() - name.trim_start().len());
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || !shows_as_written(name) {
            errors.push(field(
                "name",
                "Use 1 to 64 characters on one line, without control or invisible ones.",
            ));
        }
    }
    if change
        .source
        .as_deref()
        .is_some_and(|path| !valid_source(path))
    {
        errors.push(field(
            "source",
            "Enter an absolute path without “.”, “..” or empty parts.",
        ));
    }
    if change
        .target
        .as_deref()
        .is_some_and(|path| !valid_target(path))
    {
        errors.push(field(
            "target",
            "Enter an absolute path without “.”, “..” or empty parts, \
             outside the directories that the container needs for itself.",
        ));
    }
    if let Some(nodes) = &mut change.node_ids {
        nodes.sort_unstable();
        nodes.dedup();
    }
    if errors.is_empty() {
        Ok(change)
    } else {
        Err(Problem::validation(errors))
    }
}

/// An ID that is not a UUID names no mount.
fn mount_id(id: &str) -> Result<Uuid, Problem> {
    Uuid::parse_str(id).map_err(|_| Problem::not_found())
}

/// List the mounts.
#[utoipa::path(
    get,
    path = "/admin/mounts",
    tag = "nodes",
    responses(
        (status = 200, description = "The mounts, by name", body = Vec<Mount>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list(_: AdminUser, State(state): State<AppState>) -> Result<Json<Vec<Mount>>, Problem> {
    Ok(Json(mounts::list(&state.db).await?))
}

/// Make a mount.
#[utoipa::path(
    post,
    path = "/admin/mounts",
    tag = "nodes",
    request_body = CreateMount,
    responses(
        (status = 201, description = "The mount", body = Mount),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create(
    AdminUser { actor, .. }: AdminUser,
    State(state): State<AppState>,
    ApiJson(request): ApiJson<CreateMount>,
) -> Result<(StatusCode, Json<Mount>), Problem> {
    let change = checked(Change {
        name: Some(request.name),
        source: Some(request.source),
        target: Some(request.target),
        read_only: request.read_only,
        node_ids: Some(request.node_ids),
    })?;
    let mount = Mount {
        id: Uuid::now_v7(),
        name: change.name.unwrap_or_default(),
        source: change.source.unwrap_or_default(),
        target: change.target.unwrap_or_default(),
        read_only: change.read_only.unwrap_or(true),
        node_ids: change.node_ids.unwrap_or_default(),
    };
    mounts::create(&state.db, &mount, &actor)
        .await
        .map_err(refused)?;
    Ok((StatusCode::CREATED, Json(mount)))
}

/// Change a mount.
#[utoipa::path(
    patch,
    path = "/admin/mounts/{id}",
    tag = "nodes",
    params(("id" = Uuid, Path, description = "The mount")),
    request_body = UpdateMount,
    responses(
        (status = 200, description = "The mount; servers have the change from their next start", body = Mount),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such mount, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken` or `mount_in_use`", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update(
    AdminUser { actor, .. }: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<UpdateMount>,
) -> Result<Json<Mount>, Problem> {
    let id = mount_id(&id)?;
    let change = checked(Change {
        name: request.name,
        source: request.source,
        target: request.target,
        read_only: request.read_only,
        node_ids: request.node_ids,
    })?;
    // In its own task, so that a change that was stored always reaches the servers' nodes.
    let changed = tokio::spawn(async move {
        let (mount, servers) = mounts::update(&state.db, id, change, &actor).await?;
        for server in servers {
            respec(&state, server, async {}).await;
        }
        Ok(mount)
    });
    let mount = changed.await.map_err(|e| Problem::internal(&e))?;
    Ok(Json(mount.map_err(refused)?))
}

/// Remove a mount that no server has.
#[utoipa::path(
    delete,
    path = "/admin/mounts/{id}",
    tag = "nodes",
    params(("id" = Uuid, Path, description = "The mount")),
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such mount, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`mount_in_use`", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete(
    AdminUser { actor, .. }: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, Problem> {
    mounts::delete(&state.db, mount_id(&id)?, &actor)
        .await
        .map_err(refused)?;
    Ok(StatusCode::NO_CONTENT)
}

/// List a server's mounts.
#[utoipa::path(
    get,
    path = "/admin/servers/{id}/mounts",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "Its mounts, by name", body = Vec<Mount>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn of_server(
    _: AdminUser,
    State(state): State<AppState>,
    Id(id): Id,
) -> Result<Json<Vec<Mount>>, Problem> {
    servers::find(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok(Json(mounts::of_server(&state.db, id).await?))
}

/// Set a server's mounts.
#[utoipa::path(
    put,
    path = "/admin/servers/{id}/mounts",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = ServerMounts,
    responses(
        (status = 200, description = "Its mounts; it has them from its next start", body = Vec<Mount>),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A mount that the server cannot have", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn assign(
    AdminUser { actor, .. }: AdminUser,
    State(state): State<AppState>,
    Id(id): Id,
    ApiJson(request): ApiJson<ServerMounts>,
) -> Result<Json<Vec<Mount>>, Problem> {
    let mut ids = request.mount_ids;
    ids.sort_unstable();
    ids.dedup();
    if ids.len() > MAX_PER_SERVER {
        return Err(invalid("mount_ids", "A server has at most 10 mounts."));
    }
    let assigned = mounts::assign(&state.db, id, &ids, &actor);
    let why = match respec(&state, id, assigned).await? {
        Assigned::Done(mounts) => return Ok(Json(mounts)),
        Assigned::NoServer => return Err(Problem::not_found()),
        Assigned::NoMount => "There is no such mount.",
        Assigned::NotOnNode => "A mount is not one of the server's node.",
        Assigned::Overlap => "Two of these are at the same path, or one inside the other.",
    };
    Err(invalid("mount_ids", why))
}
