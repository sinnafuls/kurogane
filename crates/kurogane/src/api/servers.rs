//! Servers, templates, jobs and the console socket, as `docs/api/servers.md` describes them.

mod actions;
mod content;
mod create;
mod files;
mod sftp;
mod socket;

#[cfg(test)]
mod files_tests;

#[cfg(test)]
mod socket_tests;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use axum::{
    Json,
    extract::{FromRequestParts, Path, State},
    http::request::Parts,
};
use kurogane_core::{
    Access, ErrorCode, Permission, User,
    api::{self, Page, ServerState},
};
use kurogane_db::{
    members,
    servers::{self, ServerRow, TemplateRow},
};
use kurogane_template::{Rules, Template};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    AppState, Problem,
    api::page::{PageParams, PageRequest},
    auth::{
        AdminUser, CurrentUser,
        session::{ABSOLUTE_LIMIT, IDLE_LIMIT},
    },
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_templates))
        .routes(routes!(list_servers, create::create_server))
        .routes(routes!(get_server, actions::delete_server))
        .routes(routes!(actions::power_server))
        .routes(routes!(actions::reinstall_server))
        .routes(routes!(get_job))
        .routes(routes!(socket::console_socket))
        .merge(files::router())
        .routes(routes!(content::download, content::upload))
        .merge(sftp::router())
}

/// The `{id}` of an address. One that is not an ID names nothing.
pub(crate) struct Id(Uuid);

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

/// The one place that decides who may see a server: 404 for anyone else.
async fn load(state: &AppState, user: &User, id: Uuid) -> Result<(ServerRow, Access), Problem> {
    let row = servers::find(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let access = if user.is_admin {
        Access::Admin
    } else if row.owner_id == user.id {
        Access::Owner
    } else if let Some(granted) = members::permissions(&state.db, row.id, user.id).await? {
        Access::Member(granted)
    } else {
        return Err(Problem::not_found());
    };
    Ok((row, access))
}

/// As [`load`], and 403 unless the caller may do `permission` now.
pub(crate) async fn load_for(
    state: &AppState,
    user: &User,
    id: Uuid,
    permission: Permission,
) -> Result<(ServerRow, Access), Problem> {
    let (row, access) = load(state, user, id).await?;
    if access.allows(permission, row.suspended) {
        Ok((row, access))
    } else {
        Err(forbidden())
    }
}

/// Whether the session still holds and still allows `permission`, for what outlasts the
/// request it began with. This does not count as using the session.
async fn still_may(
    state: &AppState,
    session_id: Uuid,
    server_id: Uuid,
    permission: Permission,
) -> Result<(), Problem> {
    let user = servers::session_user(&state.db, session_id, IDLE_LIMIT, ABSOLUTE_LIMIT)
        .await?
        .ok_or_else(|| Problem::new(ErrorCode::Unauthenticated, "Sign in to continue."))?;
    load_for(state, &user, server_id, permission).await?;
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

fn template_of(definition: &str) -> Result<Template, Problem> {
    serde_json::from_str(definition).map_err(|e| Problem::internal(&e))
}

/// What the panel shows of a server's state. Nothing is known while its node is offline.
pub(crate) fn status_of(row: &ServerRow, online: bool) -> api::ServerStatus {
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
        problem: row.problem.clone(),
    }
}

/// The server as `access` sees it.
fn view(state: &AppState, row: ServerRow, access: &Access) -> Result<api::Server, Problem> {
    let template = template_of(&row.definition)?;
    let online = state.hub.is_online(row.node_id);
    let host = if row.public_address.contains(':') {
        format!("[{}]", row.public_address)
    } else {
        row.public_address.clone()
    };
    Ok(api::Server {
        id: row.id,
        status: status_of(&row, online),
        stats: state.hub.stats(row.id),
        permissions: Permission::ALL
            .iter()
            .copied()
            .filter(|permission| access.allows(*permission, row.suspended))
            .collect(),
        address: format!("{host}:{}", row.port),
        name: row.name,
        owner_id: row.owner_id,
        node: api::ServerNode {
            id: row.node_id,
            name: row.node_name,
        },
        template: api::ServerTemplate {
            id: row.template_id,
            name: template.name,
            symbol: template.symbol,
            capabilities: template.capabilities,
        },
        image: row.image,
        limits: row.limits,
        suspended: row.suspended,
        created_at: row.created_at,
    })
}

fn template_view(row: TemplateRow) -> Result<api::Template, Problem> {
    let template = template_of(&row.definition)?;
    Ok(api::Template {
        id: row.id,
        slug: row.slug,
        version: row.version,
        source: match row.source.as_str() {
            "egg" => api::TemplateSource::Egg,
            "custom" => api::TemplateSource::Custom,
            _ => api::TemplateSource::Native,
        },
        servers: row.servers,
        outdated_servers: row.outdated_servers,
        install_root: template.install.root,
        description: template.description,
        name: template.name,
        symbol: template.symbol,
        capabilities: template.capabilities,
        images: template
            .images
            .0
            .into_iter()
            .map(|(label, image)| api::TemplateImage { label, image })
            .collect(),
        variables: template
            .variables
            .into_iter()
            .map(|variable| api::TemplateVariable {
                key: variable.key,
                label: variable.label,
                description: variable.description,
                default: variable.default,
                editable: variable.editable,
                hidden: variable.hidden,
                optional: variable.optional,
                rules: match variable.rules {
                    Rules::String { min, max, pattern } => {
                        api::VariableRules::String { min, max, pattern }
                    }
                    Rules::Integer { min, max } => api::VariableRules::Integer { min, max },
                    Rules::Number { min, max } => api::VariableRules::Number { min, max },
                    Rules::Boolean {
                        must_be_true,
                        digits,
                    } => api::VariableRules::Boolean {
                        must_be_true,
                        digits,
                    },
                    Rules::Choice { options } => api::VariableRules::Choice { options },
                },
            })
            .collect(),
    })
}

/// List the templates, newest version of each.
#[utoipa::path(
    get,
    path = "/admin/templates",
    tag = "servers",
    params(PageParams),
    responses(
        (status = 200, description = "A page of templates", body = Page<api::Template>),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad limit or cursor", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_templates(
    State(state): State<AppState>,
    _: AdminUser,
    page: PageRequest,
) -> Result<Json<Page<api::Template>>, Problem> {
    let rows = servers::latest_templates(&state.db, page.before, page.rows()).await?;
    let templates = rows
        .into_iter()
        .map(template_view)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(page.page(templates, |template| template.id)))
}

/// List the servers the caller may see.
#[utoipa::path(
    get,
    path = "/servers",
    tag = "servers",
    params(PageParams),
    responses(
        (status = 200, description = "A page of servers", body = Page<api::Server>),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad limit or cursor", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_servers(
    State(state): State<AppState>,
    CurrentUser { user, .. }: CurrentUser,
    page: PageRequest,
) -> Result<Json<Page<api::Server>>, Problem> {
    let only = (!user.is_admin).then_some(user.id);
    let rows = servers::list(&state.db, only, page.before, page.rows()).await?;
    let mut granted = if user.is_admin {
        HashMap::new()
    } else {
        members::granted_to(&state.db, user.id).await?
    };
    let servers = rows
        .into_iter()
        .map(|row| {
            let access = if user.is_admin {
                Access::Admin
            } else if row.owner_id == user.id {
                Access::Owner
            } else {
                // Nothing, if they were removed between the two queries.
                Access::Member(granted.remove(&row.id).unwrap_or_default())
            };
            view(&state, row, &access)
        })
        .collect::<Result<Vec<_>, _>>()?;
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
    CurrentUser { user, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<api::Server>, Problem> {
    let (row, access) = load(&state, &user, id).await?;
    Ok(Json(view(&state, row, &access)?))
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
    CurrentUser { user, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<api::Job>, Problem> {
    let job = servers::job(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    if !user.is_admin {
        load(&state, &user, job.server_id).await?;
    }
    Ok(Json(job))
}
