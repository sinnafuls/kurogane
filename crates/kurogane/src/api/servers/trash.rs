//! What was deleted from a server and can be put back. See `docs/api/more-tools.md`. The node
//! keeps it, beside the server's directory.

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{
    Permission,
    account::ActivityArea,
    files::{EmptyTrash, RestoreTrash, TrashItem, TrashList},
};
use kurogane_db::{
    audit::{Actor, Note},
    servers::ServerRow,
};
use kurogane_proto::v1::{self, file_request::Operation};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{
    Id,
    files::{ask, invalid, kind_of, outcome, record, server, unanswered, writable},
};
use crate::{AppState, Problem, auth::CurrentUser, extract::ApiJson, hub::time_from_millis};

const MAX_ITEMS: usize = 1000;
/// How long the node keeps what was deleted.
const KEEP_DAYS: u32 = 7;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_trash))
        .routes(routes!(restore_trash))
        .routes(routes!(empty_trash))
}

fn note(actor: &Actor, action: &'static str, row: &ServerRow) -> Note {
    let area = Some(ActivityArea::Files);
    Note::server(actor, action, area, row.id, &row.name)
}

fn item_ids(ids: Vec<Uuid>) -> Result<Vec<String>, Problem> {
    if ids.is_empty() || ids.len() > MAX_ITEMS {
        return Err(invalid("ids", "Name between 1 and 1000 items."));
    }
    Ok(ids.iter().map(Uuid::to_string).collect())
}

fn item(sent: v1::TrashItem) -> Option<TrashItem> {
    Some(TrashItem {
        id: Uuid::parse_str(&sent.id).ok()?,
        path: format!("/{}", sent.path.trim_start_matches('/')),
        kind: kind_of(sent.kind)?,
        size_bytes: i64::try_from(sent.size_bytes).unwrap_or(i64::MAX),
        deleted_at: time_from_millis(sent.deleted_at_ms),
        expires_at: time_from_millis(sent.expires_at_ms),
    })
}

/// List what was deleted, the newest first.
#[utoipa::path(
    get,
    path = "/servers/{id}/trash",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "What can be put back", body = TrashList),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The state does not allow this", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "The node has too much file work waiting", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_trash(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
) -> Result<Json<TrashList>, Problem> {
    let row = server(&state, &current, id, Permission::FilesRead).await?;
    let answer = state
        .hub
        .file(row.id, Operation::ListTrash(v1::ListTrash {}))
        .await
        .map_err(unanswered)?;
    outcome(answer.outcome, &answer.detail)?;
    let mut items: Vec<_> = answer
        .trash
        .into_iter()
        .take(MAX_ITEMS)
        .filter_map(item)
        .collect();
    items.sort_by_key(|item| std::cmp::Reverse(item.deleted_at));
    Ok(Json(TrashList {
        items,
        keep_days: KEEP_DAYS,
    }))
}

/// Put deleted things back where they were.
#[utoipa::path(
    post,
    path = "/servers/{id}/trash/restore",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = RestoreTrash,
    responses(
        (status = 204, description = "Put back"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or item", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "A place is taken, or the state does not allow this", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The list is too large", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Not 1 to 1000 items", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "The node has too much file work waiting", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn restore_trash(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<RestoreTrash>,
) -> Result<StatusCode, Problem> {
    let row = server(&state, &current, id, Permission::FilesWrite).await?;
    let ids = item_ids(request.ids)?;
    writable(&state, &row).await?;
    let noted: Note = note(&current.actor, "trash.restore", &row).with("count", ids.len());
    record(&state, &row, &noted).await?;
    ask(
        &state,
        row.id,
        Operation::RestoreTrash(v1::RestoreTrash { ids }),
        None,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Remove deleted things for good: the named ones, or all of them.
#[utoipa::path(
    post,
    path = "/servers/{id}/trash/empty",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = EmptyTrash,
    responses(
        (status = 204, description = "Removed"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The state does not allow this", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The list is too large", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Not 1 to 1000 items", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "The node has too much file work waiting", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn empty_trash(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<EmptyTrash>,
) -> Result<StatusCode, Problem> {
    let row = server(&state, &current, id, Permission::FilesWrite).await?;
    let (ids, all) = match request.ids {
        Some(ids) => (item_ids(ids)?, false),
        None => (Vec::new(), true),
    };
    writable(&state, &row).await?;
    let noted = note(&current.actor, "trash.empty", &row);
    // No count when everything goes: only the node knows how much that is.
    let noted = if all {
        noted
    } else {
        noted.with("count", ids.len())
    };
    record(&state, &row, &noted).await?;
    ask(
        &state,
        row.id,
        Operation::EmptyTrash(v1::EmptyTrash { ids, all }),
        None,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
