//! Budgets for self-service servers, and what someone with one may choose from, as
//! `docs/api/self-service.md` describes them. Extensions ask through the same functions.

use std::collections::HashMap;

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{
    ErrorCode, FieldError,
    budgets::{
        Budget, BudgetEntry, BudgetInput, BudgetUser, MyBudget, OptionGroup, OptionTemplate,
        ServerOptions, SetBudget,
    },
};
use kurogane_db::{
    audit::Actor,
    budgets::{self, Saved},
    servers, template_groups, users,
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{
    servers::Id,
    templates::{bounded, image_views, template_of, variable_view},
};
use crate::{
    AppState, Problem,
    auth::{AdminSession, SessionUser},
    extract::ApiJson,
};

const MOST_SERVERS: i64 = 100;
/// The largest total that 100 servers can add up to.
const MOST_MEMORY: i64 = MOST_SERVERS << 40;
const MOST_CPU: i64 = MOST_SERVERS * 512 * 100;
const MOST_DISK: i64 = MOST_SERVERS * (100 << 40);
const MOST_NODES: usize = 1000;
/// How many people a search finds.
const FOUND: i64 = 20;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_budgets))
        .routes(routes!(set_budget, remove_budget))
        .routes(routes!(get_budget))
        .routes(routes!(get_server_options))
}

/// The budget that the body asks for, or everything that is wrong with it.
fn budget_of(input: BudgetInput) -> Result<Budget, Problem> {
    let mut errors = Vec::new();
    let mut wrong = |field: &str, message: &str| {
        errors.push(FieldError {
            field: field.into(),
            message: message.into(),
        });
    };
    let count = input.servers.flatten();
    if !count.is_some_and(|n| (0..=MOST_SERVERS).contains(&n)) {
        wrong("servers", "Use from 0 to 100 servers.");
    }
    // Null is no limit, but it has to be said.
    let mut total = |field: &str, given: Option<Option<i64>>, most: i64| match given {
        Some(None) => None,
        Some(Some(n)) if (0..=most).contains(&n) => Some(n),
        _ => {
            wrong(field, "Enter a total of 0 or more, or null for no limit.");
            None
        }
    };
    let memory_bytes = total("memory_bytes", input.memory_bytes, MOST_MEMORY);
    let cpu_percent = total("cpu_percent", input.cpu_percent, MOST_CPU);
    let disk_bytes = total("disk_bytes", input.disk_bytes, MOST_DISK);
    let mut node_ids = input.node_ids.unwrap_or_default();
    node_ids.sort_unstable();
    node_ids.dedup();
    if node_ids.is_empty() || node_ids.len() > MOST_NODES {
        wrong("node_ids", "Choose at least one node.");
    }
    let group_ids = match input.group_ids {
        Some(groups) => groups.map(|mut ids| {
            ids.sort_unstable();
            ids.dedup();
            ids
        }),
        None => {
            wrong("group_ids", "Name the template groups, or null for all.");
            None
        }
    };
    if group_ids
        .as_ref()
        .is_some_and(|ids| ids.len() > template_groups::MOST)
    {
        wrong("group_ids", "There are not that many groups.");
    }
    match count {
        Some(servers) if errors.is_empty() => Ok(Budget {
            servers,
            memory_bytes,
            cpu_percent,
            disk_bytes,
            node_ids,
            group_ids,
            root_installs: input.root_installs,
            may_delete: input.may_delete,
        }),
        _ => Err(Problem::validation(errors)),
    }
}

fn refused(field: &str, message: &str) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.into(),
        message: message.into(),
    }])
}

pub(crate) async fn mine(state: &AppState, user_id: Uuid) -> Result<MyBudget, Problem> {
    Ok(MyBudget {
        budget: budgets::get(&state.db, user_id).await?,
        used: budgets::used(&state.db, user_id).await?,
    })
}

pub(crate) async fn set(
    state: &AppState,
    actor: &Actor,
    user_id: Uuid,
    input: BudgetInput,
    extension: Option<&str>,
) -> Result<SetBudget, Problem> {
    let budget = budget_of(input)?;
    match budgets::set(&state.db, user_id, &budget, actor, extension).await? {
        Saved::Done(used) => Ok(SetBudget { budget, used }),
        Saved::NoUser => Err(Problem::not_found()),
        Saved::Admin => Err(refused("user_id", "An admin has no budget.")),
        Saved::NoNode => Err(refused("node_ids", "There is no such node.")),
        Saved::NoGroup => Err(refused("group_ids", "There is no such group.")),
    }
}

pub(crate) async fn remove(
    state: &AppState,
    actor: &Actor,
    user_id: Uuid,
    extension: Option<&str>,
) -> Result<(), Problem> {
    if budgets::remove(&state.db, user_id, actor, extension).await? {
        Ok(())
    } else {
        Err(Problem::not_found())
    }
}

/// The people who may be given a budget whose name or address holds `search`: names only.
pub(crate) async fn people(state: &AppState, search: &str) -> Result<Vec<BudgetUser>, Problem> {
    // PostgreSQL text cannot hold NUL, so nobody has one.
    let search = search.trim().replace('\0', "\u{fffd}");
    let filter = users::Filter {
        id: None,
        is_admin: Some(false),
        text: (!search.is_empty()).then_some(&search),
        before: None,
    };
    Ok(users::entries(&state.db, &filter, FOUND)
        .await?
        .into_iter()
        .map(|entry| BudgetUser {
            id: entry.user.id,
            username: entry.user.username,
        })
        .collect())
}

/// Only what someone with this budget may choose.
pub(crate) async fn options(state: &AppState, budget: Budget) -> Result<ServerOptions, Problem> {
    let nodes = budgets::nodes(&state.db, Some(&budget.node_ids)).await?;
    let groups = template_groups::list(&state.db).await?;
    let rows = servers::latest_templates(&state.db, None, i64::MAX).await?;
    let groups = bounded(state, move || {
        let mut templates: HashMap<Option<Uuid>, Vec<OptionTemplate>> = HashMap::new();
        for row in rows {
            let allowed = budget
                .group_ids
                .as_ref()
                .is_none_or(|only| row.group_id.is_some_and(|id| only.contains(&id)));
            if !allowed {
                continue;
            }
            let template = template_of(&row.definition)?;
            if template.install.root && !budget.root_installs {
                continue;
            }
            templates
                .entry(row.group_id)
                .or_default()
                .push(OptionTemplate {
                    id: row.id,
                    images: image_views(&template),
                    name: template.name,
                    description: template.description,
                    variables: template
                        .variables
                        .into_iter()
                        .filter(|v| v.editable && !v.hidden)
                        .map(variable_view)
                        .collect(),
                });
        }
        // In the order of the groups, then those in none.
        Ok(groups
            .into_iter()
            .map(|group| (Some(group.id), group.name))
            .chain([(None, "Other".to_owned())])
            .filter_map(|(id, name)| {
                let mut templates = templates.remove(&id)?;
                templates.sort_by_key(|t| t.name.to_lowercase());
                Some(OptionGroup {
                    id,
                    name,
                    templates,
                })
            })
            .collect())
    })
    .await?;
    Ok(ServerOptions { nodes, groups })
}

/// Every budget, with what each person uses of theirs.
#[utoipa::path(get, path = "/admin/budgets", tag = "users",
    responses(
        (status = 200, body = Vec<BudgetEntry>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
    ))]
async fn list_budgets(
    State(state): State<AppState>,
    AdminSession(_): AdminSession,
) -> Result<Json<Vec<BudgetEntry>>, Problem> {
    Ok(Json(budgets::list(&state.db).await?))
}

/// Give someone a budget, or change it.
#[utoipa::path(put, path = "/admin/users/{id}/budget", tag = "users",
    params(("id" = Uuid, Path, description = "The person")),
    request_body = BudgetInput,
    responses(
        (status = 200, description = "The budget, and what is used of it", body = SetBudget),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such person, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is missing or not accepted, or the person is an admin", body = Problem, content_type = "application/problem+json"),
    ))]
async fn set_budget(
    State(state): State<AppState>,
    AdminSession(session): AdminSession,
    Id(id): Id,
    ApiJson(request): ApiJson<BudgetInput>,
) -> Result<Json<SetBudget>, Problem> {
    Ok(Json(set(&state, &session.actor, id, request, None).await?))
}

/// Take someone's budget away. Their servers stay.
#[utoipa::path(delete, path = "/admin/users/{id}/budget", tag = "users",
    params(("id" = Uuid, Path, description = "The person")),
    responses(
        (status = 204, description = "They have no budget"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such person, or not an admin", body = Problem, content_type = "application/problem+json"),
    ))]
async fn remove_budget(
    State(state): State<AppState>,
    AdminSession(session): AdminSession,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    remove(&state, &session.actor, id, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Your budget, and what you use of it.
#[utoipa::path(get, path = "/account/budget", tag = "account",
    responses(
        (status = 200, body = MyBudget),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key", body = Problem, content_type = "application/problem+json"),
    ))]
async fn get_budget(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
) -> Result<Json<MyBudget>, Problem> {
    Ok(Json(mine(&state, user.id).await?))
}

/// What you may make a server from.
#[utoipa::path(get, path = "/account/server-options", tag = "account",
    responses(
        (status = 200, body = ServerOptions),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or you have no budget", body = Problem, content_type = "application/problem+json"),
    ))]
async fn get_server_options(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
) -> Result<Json<ServerOptions>, Problem> {
    let budget = budgets::get(&state.db, user.id)
        .await?
        .ok_or_else(|| Problem::new(ErrorCode::Forbidden, "You have no budget."))?;
    Ok(Json(options(&state, budget).await?))
}
