//! A server's name, owner, limits and tags, and suspending it, as `docs/api/network.md`
//! describes them.

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    account::ActivityArea,
    api,
    api::{Limits, SetSleep, SleepSettings, SocketMessage},
    budgets::{KeyScope, ResizeServer},
    network::{RenameServer, UpdateServer},
};
use kurogane_db::{
    audit::{Actor, Note},
    budgets, history,
    servers::{self, AdminChange, AdminChanged, ServerRow},
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{
    Id, conflict, create::check_limits, load, load_for, respec, shows_as_written, status_of, view,
};
use crate::{
    AppState, Problem,
    auth::{AdminUser, Caller, CurrentUser},
    extract::ApiJson,
    supervisor,
};

const MAX_NAME_CHARS: usize = 64;
const MAX_TAGS: usize = 10;
const MAX_TAG_CHARS: usize = 24;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(update_server))
        .routes(routes!(resize_server))
        .routes(routes!(get_sleep, set_sleep))
        .routes(routes!(suspend))
        .routes(routes!(unsuspend))
}

fn field(field: &str, message: &str) -> FieldError {
    FieldError {
        field: field.into(),
        message: message.into(),
    }
}

fn sleep_of(row: &ServerRow) -> SleepSettings {
    SleepSettings {
        after_minutes: row
            .sleep_after_minutes
            .and_then(|minutes| u32::try_from(minutes).ok()),
        available: row.capabilities.iter().any(|c| c == supervisor::CAN_SLEEP),
    }
}

/// When a server sleeps.
#[utoipa::path(
    get,
    path = "/servers/{id}/sleep",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The setting", body = SleepSettings),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_sleep(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<SleepSettings>, Problem> {
    let (row, _) = load_for(&state, &caller, id, Permission::NetworkRead).await?;
    Ok(Json(sleep_of(&row)))
}

/// Have a server sleep when nobody plays, or never.
#[utoipa::path(
    put,
    path = "/servers/{id}/sleep",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = SetSleep,
    responses(
        (status = 200, description = "The setting, which applies at once", body = SleepSettings),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "This kind of server cannot sleep", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Not 5 to 1440", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn set_sleep(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<SetSleep>,
) -> Result<Json<SleepSettings>, Problem> {
    let (row, _) = load_for(&state, &caller, id, Permission::NetworkWrite).await?;
    let after = request.after_minutes;
    if after.is_some_and(|minutes| !(5..=1440).contains(&minutes)) {
        return Err(Problem::validation(vec![field(
            "after_minutes",
            "Use 5 to 1440 minutes, or null for never.",
        )]));
    }
    if !sleep_of(&row).available {
        return Err(conflict("This kind of server cannot sleep."));
    }
    let stored = after.and_then(|minutes| i16::try_from(minutes).ok());
    let area = Some(ActivityArea::Settings);
    let note =
        Note::server(&actor, "server.sleep", area, id, &row.name).with("after_minutes", after);
    // In its own task, so that what was stored is also sent to the node.
    let changing = state.clone();
    tokio::spawn(async move {
        respec(
            &changing,
            id,
            servers::set_sleep(&changing.db, id, stored, &note),
        )
        .await
    })
    .await
    .map_err(|e| Problem::internal(&e))??;
    let row = servers::find(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    state
        .hub
        .publish(id, SocketMessage::State(status_of(&state, &row)));
    Ok(Json(sleep_of(&row)))
}

/// The tags as they are stored: without the spaces around them.
fn tags(given: &[String]) -> Result<Vec<String>, &'static str> {
    if given.len() > MAX_TAGS {
        return Err("Use at most 10 tags.");
    }
    let tags: Vec<String> = given.iter().map(|tag| tag.trim().to_owned()).collect();
    let fits =
        |tag: &String| (1..=MAX_TAG_CHARS).contains(&tag.chars().count()) && shows_as_written(tag);
    if !tags.iter().all(fits) {
        return Err("A tag is 1 to 24 characters, without control or invisible ones.");
    }
    let mut seen: Vec<String> = tags.iter().map(|tag| tag.to_lowercase()).collect();
    seen.sort_unstable();
    if seen.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("Two tags differ only in case, or not at all.");
    }
    Ok(tags)
}

/// Rename a server.
#[utoipa::path(
    patch,
    path = "/servers/{id}",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = RenameServer,
    responses(
        (status = 200, description = "The server", body = api::Server),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad name", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn rename_server(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<RenameServer>,
) -> Result<Json<api::Server>, Problem> {
    load_for(&state, &caller, id, Permission::ServerRename).await?;
    let name = request.name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || !shows_as_written(name) {
        return Err(Problem::validation(vec![field(
            "name",
            "Use 1 to 64 characters on one line, without control or invisible ones.",
        )]));
    }
    if !servers::rename(&state.db, id, name, &actor).await? {
        return Err(Problem::not_found());
    }
    let (row, access) = load(&state, &caller, id).await?;
    Ok(Json(view(&state, row, &access)))
}

/// Change a server's owner, limits or tags.
#[utoipa::path(
    patch,
    path = "/admin/servers/{id}",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = UpdateServer,
    responses(
        (status = 200, description = "The server; new limits apply from its next start", body = api::Server),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "A backup to the old owner's storage is running", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_server(
    State(state): State<AppState>,
    AdminUser { caller, actor, .. }: AdminUser,
    Id(id): Id,
    ApiJson(request): ApiJson<UpdateServer>,
) -> Result<Json<api::Server>, Problem> {
    let (row, _) = load(&state, &caller, id).await?;
    let limits = request.limits.unwrap_or_default();
    let mut errors = Vec::new();
    check_limits(
        Limits {
            memory_bytes: limits.memory_bytes.unwrap_or(row.limits.memory_bytes),
            cpu_percent: limits.cpu_percent.unwrap_or(row.limits.cpu_percent),
            disk_bytes: limits.disk_bytes.unwrap_or(row.limits.disk_bytes),
        },
        &mut errors,
    );
    let tags = match request.tags.as_deref().map(tags).transpose() {
        Ok(tags) => tags,
        Err(message) => {
            errors.push(field("tags", message));
            None
        }
    };
    if !errors.is_empty() {
        return Err(Problem::validation(errors));
    }
    let change = AdminChange {
        owner_id: request.owner_id,
        memory_bytes: limits.memory_bytes,
        cpu_percent: limits.cpu_percent,
        disk_bytes: limits.disk_bytes,
        tags,
        by_owner: None,
        extension: None,
    };
    let changing = servers::change(&state.db, id, change, &actor);
    // The node also watches a new disk limit at once, and takes a server with a new owner out
    // of its private network.
    let changed = if request.limits.is_some() || request.owner_id.is_some() {
        respec(&state, id, changing).await?
    } else {
        changing.await?
    };
    match changed {
        AdminChanged::Done => {}
        AdminChanged::NoServer => return Err(Problem::not_found()),
        // Only asked of an owner.
        AdminChanged::NotAllowed => return Err(not_theirs()),
        AdminChanged::BudgetFull(full) => {
            return Err(Problem::new(ErrorCode::BudgetFull, full.to_string()));
        }
        AdminChanged::NodeFull(full) => {
            return Err(Problem::new(ErrorCode::NodeFull, full.to_string()));
        }
        AdminChanged::NoUser => {
            return Err(Problem::validation(vec![field(
                "owner_id",
                "There is no such person.",
            )]));
        }
        AdminChanged::BackupRunning => {
            return Err(conflict(
                "A backup to the owner's storage is running. Try again once it is done.",
            ));
        }
    }
    let (row, access) = load(&state, &caller, id).await?;
    Ok(Json(view(&state, row, &access)))
}

fn not_theirs() -> Problem {
    Problem::new(
        ErrorCode::Forbidden,
        "Only the owner changes these limits, with a budget, and not while the server is suspended.",
    )
}

/// What the server uses on its node's disk: as reported now, or else as last measured.
pub(crate) async fn disk_used(state: &AppState, id: Uuid) -> Result<Option<i64>, Problem> {
    Ok(match state.hub.stats(id) {
        Some(stats) => Some(stats.disk_bytes),
        None => history::last_disk(&state.db, id).await?,
    })
}

/// Change the limits of your own server, within your budget.
#[utoipa::path(
    patch,
    path = "/servers/{id}/limits",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = ResizeServer,
    responses(
        (status = 200, description = "The server; new limits apply as after a change by an admin", body = api::Server),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not the owner, no budget, suspended, an API key without `servers.resize`, or another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`budget_full`, `node_full`, or `conflict` for less disk space than is used", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn resize_server(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<ResizeServer>,
) -> Result<Json<api::Server>, Problem> {
    resize(&state, &caller, &actor, id, request, None).await?;
    let (row, access) = load(&state, &caller, id).await?;
    Ok(Json(view(&state, row, &access)))
}

/// What `PATCH /servers/{id}/limits` does, for the request and for extensions that ask for
/// their user.
pub(crate) async fn resize(
    state: &AppState,
    caller: &Caller,
    actor: &Actor,
    id: Uuid,
    request: ResizeServer,
    extension: Option<&str>,
) -> Result<(), Problem> {
    let (row, access) = load(state, caller, id).await?;
    if !access.is_owner() || row.suspended || !caller.may(KeyScope::ServersResize) {
        return Err(not_theirs());
    }
    if budgets::get(&state.db, caller.id()).await?.is_none() {
        return Err(not_theirs());
    }
    let limits = request.applied(row.limits);
    let mut errors = Vec::new();
    check_limits(limits, &mut errors);
    if !errors.is_empty() {
        // The body has the limits at its top.
        for error in &mut errors {
            if let Some(name) = error.field.strip_prefix("limits.") {
                error.field = name.to_owned();
            }
        }
        return Err(Problem::validation(errors));
    }
    if request.disk_bytes.is_some()
        && let Some(used) = disk_used(state, id).await?
        && limits.disk_bytes < used
    {
        return Err(conflict("The server uses more disk space than that."));
    }
    let change = AdminChange {
        owner_id: None,
        memory_bytes: request.memory_bytes,
        cpu_percent: request.cpu_percent.map(|_| limits.cpu_percent),
        disk_bytes: request.disk_bytes,
        tags: None,
        by_owner: Some(caller.id()),
        extension: extension.map(str::to_owned),
    };
    match respec(state, id, servers::change(&state.db, id, change, actor)).await? {
        AdminChanged::Done => Ok(()),
        AdminChanged::NoServer => Err(Problem::not_found()),
        AdminChanged::BudgetFull(full) => {
            Err(Problem::new(ErrorCode::BudgetFull, full.to_string()))
        }
        AdminChanged::NodeFull(full) => Err(Problem::new(ErrorCode::NodeFull, full.to_string())),
        AdminChanged::NotAllowed | AdminChanged::NoUser | AdminChanged::BackupRunning => {
            Err(not_theirs())
        }
    }
}

/// Suspend a server: it is stopped, and only admins may use it.
#[utoipa::path(
    post,
    path = "/admin/servers/{id}/suspend",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 204, description = "Suspended"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn suspend(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    // In its own task, so that a suspension that was stored is always followed by the stop.
    tokio::spawn(set_suspended(state, id, true, actor))
        .await
        .map_err(|e| Problem::internal(&e))?
}

/// Lift a suspension. Nothing is started.
#[utoipa::path(
    post,
    path = "/admin/servers/{id}/unsuspend",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 204, description = "Not suspended"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn unsuspend(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    set_suspended(state, id, false, actor).await
}

/// Consoles and SFTP sessions look again every few seconds, so they end by themselves.
async fn set_suspended(
    state: AppState,
    id: Uuid,
    suspended: bool,
    actor: Actor,
) -> Result<StatusCode, Problem> {
    let changed = servers::set_suspended(&state.db, id, suspended, &actor)
        .await?
        .ok_or_else(Problem::not_found)?;
    if changed && suspended {
        supervisor::overtake(id).await;
        supervisor::stop_unwanted(&state, id);
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::tags;

    #[test]
    fn what_tags_may_be() {
        let given = |tags: &[&str]| tags.iter().map(|tag| (*tag).to_owned()).collect::<Vec<_>>();
        let longest = "é".repeat(24);
        assert_eq!(
            tags(&given(&[" eu ", "Survival 2", &longest])),
            Ok(given(&["eu", "Survival 2", &longest]))
        );
        let long = "a".repeat(25);
        for bad in [
            &[""][..],
            &["  "],
            &[&long],
            &["a\nb"],
            &["a\u{200b}"],
            &["eu", "EU"],
            &["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"],
        ] {
            assert!(tags(&given(bad)).is_err(), "{bad:?}");
        }
    }
}
