//! Copying servers from a Pterodactyl panel, as `docs/api/migration.md` describes it.
//! [`AdminSession`] keeps API keys out.

use axum::{
    Json,
    extract::{Path, State, rejection::PathRejection},
    http::StatusCode,
};
use kurogane_core::migration::{
    AskHostKey, CopyServers, Copying, CreateMigration, Migration, SourceHostKey,
};
use kurogane_db::migrations as db;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::servers::Id;
use crate::{
    AppState, Problem,
    auth::{AdminSession, SessionUser},
    extract::ApiJson,
    migration::{self, Asker},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_migrations, create_migration))
        .routes(routes!(get_migration, delete_migration))
        .routes(routes!(ask_host_key))
        .routes(routes!(copy_servers))
        .routes(routes!(cancel_copy))
}

fn asker(session: &SessionUser) -> Asker {
    Asker {
        user_id: session.user.id,
        actor: session.actor.clone(),
    }
}

/// Connect to a Pterodactyl panel and read what is on it.
#[utoipa::path(post, path = "/admin/migrations", tag = "migrations", request_body = CreateMigration,
    responses((status = 201, body = Migration),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted, or the other panel cannot be read", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn create_migration(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    ApiJson(request): ApiJson<CreateMigration>,
) -> Result<(StatusCode, Json<Migration>), Problem> {
    let CreateMigration {
        url,
        api_key,
        password,
    } = request;
    let id = migration::connect(&state, &asker(&admin), &url, api_key, password).await?;
    Ok((StatusCode::CREATED, Json(migration::one(&state, id).await?)))
}

/// List the connections, newest first.
#[utoipa::path(get, path = "/admin/migrations", tag = "migrations",
    responses((status = 200, body = Vec<Migration>),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or two-factor is still to be set up", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json")
    ))]
async fn list_migrations(
    State(state): State<AppState>,
    _: AdminSession,
) -> Result<Json<Vec<Migration>>, Problem> {
    let mut all = Vec::new();
    for row in db::list(&state.db).await? {
        all.push(migration::view(&state, row).await?);
    }
    Ok(Json(all))
}

/// See what is on a panel, and how the copies go.
#[utoipa::path(get, path = "/admin/migrations/{id}", tag = "migrations", params(("id" = Uuid, Path)),
    responses((status = 200, body = Migration),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or two-factor is still to be set up", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such connection, or not an admin", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_migration(
    State(state): State<AppState>,
    _: AdminSession,
    Id(id): Id,
) -> Result<Json<Migration>, Problem> {
    Ok(Json(migration::one(&state, id).await?))
}

/// Forget a connection: the key, the password and the list.
#[utoipa::path(delete, path = "/admin/migrations/{id}", tag = "migrations", params(("id" = Uuid, Path)),
    responses((status = 204),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such connection, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "A server is being copied", body = Problem, content_type = "application/problem+json")
    ))]
async fn delete_migration(
    State(state): State<AppState>,
    _: AdminSession,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    migration::remove(&state, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Ask a node here which host key a node there has, to compare before copying.
#[utoipa::path(post, path = "/admin/migrations/{id}/host-key", tag = "migrations", params(("id" = Uuid, Path)), request_body = AskHostKey,
    responses((status = 200, body = SourceHostKey),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such connection, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not connected any more, or the key could not be read", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node is not connected or did not answer", body = Problem, content_type = "application/problem+json")
    ))]
async fn ask_host_key(
    State(state): State<AppState>,
    _: AdminSession,
    Id(id): Id,
    ApiJson(request): ApiJson<AskHostKey>,
) -> Result<Json<SourceHostKey>, Problem> {
    let fingerprint =
        migration::host_key(&state, id, request.source_node_id, request.node_id).await?;
    Ok(Json(SourceHostKey { fingerprint }))
}

/// Copy servers to a node.
#[utoipa::path(post, path = "/admin/migrations/{id}/servers", tag = "migrations", params(("id" = Uuid, Path)), request_body = CopyServers,
    responses((status = 202, body = Copying),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such connection, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`, or `port_taken`", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node is not connected", body = Problem, content_type = "application/problem+json")
    ))]
async fn copy_servers(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    Id(id): Id,
    ApiJson(request): ApiJson<CopyServers>,
) -> Result<(StatusCode, Json<Copying>), Problem> {
    let copying = migration::begin(&state, asker(&admin), id, request).await?;
    Ok((StatusCode::ACCEPTED, Json(copying)))
}

/// Cancel a copy. Its server is deleted again.
#[utoipa::path(post, path = "/admin/migrations/{id}/servers/{item}/cancel", tag = "migrations",
    params(("id" = Uuid, Path), ("item" = Uuid, Path)),
    responses((status = 202),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such copy, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "It is not under way", body = Problem, content_type = "application/problem+json")
    ))]
async fn cancel_copy(
    State(state): State<AppState>,
    _: AdminSession,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
) -> Result<StatusCode, Problem> {
    let Ok(Path((id, item))) = path else {
        return Err(Problem::not_found());
    };
    migration::cancel(&state, id, item).await?;
    Ok(StatusCode::ACCEPTED)
}
