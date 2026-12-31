//! Servers, jobs and the console socket, as `docs/api/servers.md` describes them.

mod actions;
mod backups;
mod bulk;
mod changes;
mod clone;
mod config_files;
mod content;
mod crashes;
mod create;
mod databases;
mod domains;
mod extensions;
mod files;
mod history;
mod icon;
mod import;
mod installed;
pub(crate) mod member_invites;
mod members_api;
pub(crate) mod mods;
mod moves;
mod players;
mod ports;
mod redacted;
mod schedules;
mod settings;
mod sftp;
mod socket;
mod sql;
mod startup;
pub(crate) mod tools;
mod trash;
mod worlds;

pub(crate) use actions::delete;
pub(crate) use actions::send_power;
pub(crate) use changes::software_change;
pub(crate) use crashes::secrets;
pub(crate) use create::{PROCESS_LIMIT, check_limits, create, shows_as_written};
pub(crate) use files::{outcome, unanswered};
pub(crate) use mods::takes;
pub(crate) use players::online_players;
pub(crate) use schedules::{check_name as check_schedule_name, check_tasks, next_time};
pub(crate) use settings::{disk_used, resize};
pub(crate) use socket::{check_command, run_command};
pub(crate) use startup::{images_of, set_image};
pub(crate) use worlds::{abandoned as world_abandoned, extracted as world_extracted};

#[cfg(test)]
mod files_tests;

#[cfg(test)]
mod socket_tests;
#[cfg(test)]
mod startup_tests;
#[cfg(test)]
mod template_tests;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use axum::{
    Json,
    extract::{DefaultBodyLimit, FromRequestParts, Path, Query, State},
    http::request::Parts,
};
use kurogane_core::{
    Access, ErrorCode, Permission,
    api::{self, Page, ServerState},
};
use kurogane_db::{
    budgets, members,
    servers::{self, ServerRow},
};
use serde::Deserialize;
use utoipa_axum::{
    router::{OpenApiRouter, UtoipaMethodRouterExt},
    routes,
};
use uuid::Uuid;

use crate::{
    AppState, Problem,
    api::page::{PageParams, PageRequest},
    auth::{Caller, Credential, CurrentUser, Reach},
    supervisor,
};

/// Room for all values of a server and its command, 384 and 32 KiB, as JSON strings, however much
/// of them is written as escapes.
pub(crate) const SETTINGS_BYTES: usize = 6 * (384 + 32) * 1024 + 64 * 1024;

pub fn router() -> OpenApiRouter<AppState> {
    let settings = || DefaultBodyLimit::max(SETTINGS_BYTES);
    OpenApiRouter::new()
        .routes(routes!(list_servers, create::create_server).layer(settings()))
        .routes(routes!(
            get_server,
            actions::delete_server,
            settings::rename_server
        ))
        .routes(routes!(actions::power_server))
        .routes(routes!(actions::reinstall_server))
        .routes(routes!(moves::move_server))
        .routes(routes!(moves::cancel_move))
        .routes(routes!(startup::get_startup, startup::update_startup).layer(settings()))
        .routes(routes!(startup::upgrade_server).layer(settings()))
        .routes(routes!(get_job))
        .routes(routes!(socket::console_socket))
        .merge(files::router())
        .merge(players::router())
        .merge(worlds::router())
        .merge(config_files::router())
        .merge(crashes::router())
        .merge(redacted::router())
        .merge(icon::router())
        .merge(trash::router())
        .merge(clone::router())
        .merge(import::router())
        .merge(sql::router())
        .merge(bulk::router())
        .routes(routes!(content::download, content::upload))
        .merge(backups::router())
        .merge(changes::router())
        .merge(sftp::router())
        .merge(members_api::router())
        .merge(member_invites::router())
        .merge(databases::router())
        .merge(domains::router())
        .merge(extensions::router())
        .merge(schedules::router())
        .merge(ports::router())
        .merge(history::router())
        .merge(settings::router())
        .merge(mods::router())
        .merge(installed::router())
}

/// The `{id}` of an address. One that is not an ID names nothing.
pub(crate) struct Id(pub(crate) Uuid);

impl<S: Send + Sync> FromRequestParts<S> for Id {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Problem> {
        let Path(id) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(|_| Problem::not_found())?;
        Uuid::parse_str(&id)
            .map(Self)
            .map_err(|_| Problem::not_found())
    }
}

/// Runs a change to what the server's node is told about it, and then tells the node.
pub(crate) async fn respec<T>(state: &AppState, id: Uuid, change: impl Future<Output = T>) -> T {
    let mut current = state.specs.hold(id).await;
    // Before the change: a request that is dropped during it leaves this false.
    *current = false;
    state.specs.retry(id);
    let done = change.await;
    drop(current);
    supervisor::send_stale_spec(state, id);
    done
}

/// The one place that decides who may see a server: 404 for anyone else.
pub(crate) async fn load(
    state: &AppState,
    caller: &Caller,
    id: Uuid,
) -> Result<(ServerRow, Reach), Problem> {
    if !caller.covers(id) {
        return Err(Problem::not_found());
    }
    let row = servers::find(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let access = if caller.is_admin() {
        Access::Admin
    } else if row.owner_id == caller.id() {
        let granted = members::permissions(&state.db, row.id, caller.id()).await?;
        Access::Owner(granted.unwrap_or_default())
    } else if let Some(granted) = members::permissions(&state.db, row.id, caller.id()).await? {
        Access::Member(granted)
    } else {
        return Err(Problem::not_found());
    };
    let reach = caller.reach(access);
    let deletes = reach.is_owner()
        && budgets::deletable(&state.db, caller.id())
            .await?
            .contains(&row.id);
    Ok((row, reach.with_deletion(deletes)))
}

/// As [`load`], and 403 unless the caller may do `permission` now.
pub(crate) async fn load_for(
    state: &AppState,
    caller: &Caller,
    id: Uuid,
    permission: Permission,
) -> Result<(ServerRow, Reach), Problem> {
    let (row, access) = load(state, caller, id).await?;
    if access.allows(permission, row.suspended) {
        Ok((row, access))
    } else {
        Err(forbidden())
    }
}

/// Whether the session or key still holds and still allows `permission`, for what outlasts
/// the request it began with. This does not count as using it.
async fn still_may(
    state: &AppState,
    credential: Credential,
    server_id: Uuid,
    permission: Permission,
) -> Result<(), Problem> {
    let caller = credential
        .current(&state.db)
        .await?
        .ok_or_else(|| Problem::new(ErrorCode::Unauthenticated, "Sign in to continue."))?;
    load_for(state, &caller, server_id, permission).await?;
    Ok(())
}

fn forbidden() -> Problem {
    Problem::new(
        ErrorCode::Forbidden,
        "You may not do that with this server.",
    )
}

fn conflict(detail: impl Into<String>) -> Problem {
    Problem::new(ErrorCode::Conflict, detail)
}

fn node_offline() -> Problem {
    Problem::new(
        ErrorCode::NodeOffline,
        "The server's node is not connected.",
    )
}

/// What the panel shows of a server's state. Nothing is known while its node is offline.
pub(crate) fn status_of(state: &AppState, row: &ServerRow) -> api::ServerStatus {
    let online = state.hub.is_online(row.node_id);
    api::ServerStatus {
        state: if online {
            row.state.into()
        } else {
            ServerState::Unknown
        },
        changed_at: row.changed_at,
        started_at: row.started_at.filter(|_| online),
        exit_code: row.exit_code,
        out_of_memory: row.out_of_memory,
        asleep: online && row.asleep,
        // What the node reports comes before what the panel has to say.
        problem: row.problem.clone().or_else(|| state.specs.problem(row.id)),
    }
}

/// Where players connect to.
pub(crate) fn address_of(row: &ServerRow) -> String {
    let shown = row.public_ip.as_ref().unwrap_or(&row.public_address);
    let host = if shown.contains(':') {
        format!("[{shown}]")
    } else {
        shown.clone()
    };
    format!("{host}:{}", row.port)
}

/// The server as `access` sees it.
fn view(state: &AppState, row: ServerRow, access: &Reach) -> api::Server {
    let address = address_of(&row);
    let status = status_of(state, &row);
    api::Server {
        id: row.id,
        asleep: status.asleep,
        status,
        stats: state.hub.stats(row.id),
        permissions: Permission::ALL
            .iter()
            .copied()
            .filter(|permission| access.allows(*permission, row.suspended))
            .collect(),
        address,
        domain: row
            .domain
            .map(|(hostname, kind)| domains::typed(hostname, kind, Some(row.port))),
        name: row.name,
        owner_id: row.owner_id,
        node: api::ServerNode {
            id: row.node_id,
            name: row.node_name,
        },
        template: api::ServerTemplate {
            id: row.template_id,
            name: row.template_name,
            symbol: row.template_symbol,
            capabilities: row.capabilities,
        },
        image: row.image,
        limits: row.limits,
        suspended: row.suspended,
        tags: row.tags,
        created_at: row.created_at,
    }
}

#[derive(Deserialize)]
struct TagFilter {
    tag: Option<String>,
}

/// List the servers the caller may see.
#[utoipa::path(
    get,
    path = "/servers",
    tag = "servers",
    params(PageParams, ("tag" = Option<String>, Query, description = "Only servers with this tag, in any case")),
    responses(
        (status = 200, description = "A page of servers", body = Page<api::Server>),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad limit or cursor", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_servers(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    page: PageRequest,
    Query(filter): Query<TagFilter>,
) -> Result<Json<Page<api::Server>>, Problem> {
    let only = (!caller.is_admin()).then_some(caller.id());
    let within = caller.server_limit();
    // PostgreSQL text cannot hold NUL, so no tag has one.
    let tag = filter.tag.map(|tag| tag.replace('\0', "\u{fffd}"));
    let (tag, before) = (tag.as_deref(), page.before);
    let rows = servers::list(&state.db, only, within, tag, before, page.rows()).await?;
    let mut granted = if caller.is_admin() {
        HashMap::new()
    } else {
        members::granted_to(&state.db, caller.id()).await?
    };
    let deletable = budgets::deletable(&state.db, caller.id()).await?;
    let servers = rows
        .into_iter()
        .map(|row| {
            let access = if caller.is_admin() {
                Access::Admin
            } else if row.owner_id == caller.id() {
                Access::Owner(granted.remove(&row.id).unwrap_or_default())
            } else {
                // Nothing, if they were removed between the two queries.
                Access::Member(granted.remove(&row.id).unwrap_or_default())
            };
            let reach = caller
                .reach(access)
                .with_deletion(deletable.contains(&row.id));
            view(&state, row, &reach)
        })
        .collect::<Vec<_>>();
    Ok(Json(page.page(servers, |server| server.id)))
}

/// Get one server.
#[utoipa::path(
    get,
    path = "/servers/{id}",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The server", body = api::Server),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_server(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<api::Server>, Problem> {
    let (row, access) = load(&state, &caller, id).await?;
    Ok(Json(view(&state, row, &access)))
}

/// Get one job. Those of a deleted server are for admins only.
#[utoipa::path(
    get,
    path = "/jobs/{id}",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The job")),
    responses(
        (status = 200, description = "The job", body = api::Job),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such job, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_job(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<api::Job>, Problem> {
    let job = servers::job(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    // An admin also sees the jobs of servers that are gone.
    if !(caller.is_admin() && caller.covers(job.server_id)) {
        load(&state, &caller, job.server_id).await?;
    }
    Ok(Json(job))
}
