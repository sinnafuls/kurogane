//! What extensions add to one server, and calls to them from there.

use axum::{
    Json,
    extract::{Path, State},
};
use kurogane_core::{
    Permission,
    extensions::{
        CallExtension, CallResult, ExtensionAction, ExtensionSlot, ServerExtensions, SlotKind,
    },
};
use kurogane_db::extensions as db;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, load};
use crate::{
    AppState, Problem,
    api::extensions::check_method,
    auth::CurrentUser,
    extensions::{self, Run, Who},
    extract::ApiJson,
};

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(server_extensions))
        .routes(routes!(call_extension))
}

/// What extensions show on a server's pages, and what its schedules may run.
#[utoipa::path(
    get,
    path = "/servers/{id}/extensions",
    tag = "extensions",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "Of those that are on", body = ServerExtensions),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn server_extensions(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<ServerExtensions>, Problem> {
    let (server, access) = load(&state, &caller, id).await?;
    let rows = if extensions::safe_mode(&state) {
        Vec::new()
    } else {
        db::list(&state.db).await?
    };
    let mut items = Vec::new();
    let mut actions = Vec::new();
    for row in rows.into_iter().filter(|row| row.enabled) {
        let Some(manifest) = extensions::manifest_of(&row) else {
            continue;
        };
        for slot in manifest.slots {
            let shown = match slot.slot {
                SlotKind::ConsoleBelow => true,
                SlotKind::ServerTab => slot
                    .permission
                    .is_some_and(|needed| access.allows(needed, server.suspended)),
                SlotKind::AdminPage | SlotKind::PersonPage => false,
            };
            if shown {
                items.push(ExtensionSlot {
                    extension: row.id.clone(),
                    name: manifest.name.clone(),
                    slot: slot.slot,
                    title: slot.title,
                    page: format!("/extension-files/{}/{}", row.hash, slot.page),
                });
            }
        }
        actions.extend(manifest.actions.into_iter().map(|action| ExtensionAction {
            value: format!("{}/{}", row.id, action.id),
            extension_name: manifest.name.clone(),
            title: action.title,
        }));
    }
    Ok(Json(ServerExtensions { items, actions }))
}

/// Call an extension from one of its frames on a server.
#[utoipa::path(
    post,
    path = "/servers/{id}/extensions/{ext}/call",
    tag = "extensions",
    params(("id" = Uuid, Path, description = "The server"), ("ext" = String, Path, description = "The extension")),
    request_body = CallExtension,
    responses(
        (status = 200, description = "What it answered", body = CallResult),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "From another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see, or no such extension, or it is off", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The extension refused", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many run at once, or the caller has made too many calls", body = Problem, content_type = "application/problem+json"),
        (status = 502, description = "The extension failed", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn call_extension(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Path((id, extension)): Path<(String, String)>,
    ApiJson(request): ApiJson<CallExtension>,
) -> Result<Json<CallResult>, Problem> {
    let id = Uuid::parse_str(&id).map_err(|_| Problem::not_found())?;
    let (server, access) = load(&state, &caller, id).await?;
    check_method(&request)?;
    extensions::count_call(&state, caller.id())?;
    let row = extensions::enabled(&state, &extension)
        .await?
        .ok_or_else(Problem::not_found)?;
    let permissions = Permission::ALL
        .iter()
        .copied()
        .filter(|permission| access.allows(*permission, server.suspended))
        .collect();
    let run = Run::Call {
        method: request.method,
        input: request.input,
        // A key for some servers only is no admin of the panel.
        person: (
            caller.is_admin() && caller.server_limit().is_none(),
            permissions,
        ),
    };
    let who = Who::Person { caller, actor };
    let result = extensions::invoke(&state, row, run, Some(id), who).await?;
    Ok(Json(CallResult { result }))
}
