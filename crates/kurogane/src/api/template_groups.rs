//! The groups templates are sorted into, as `docs/api/templates.md` describes them.

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{ErrorCode, api};
use kurogane_db::template_groups::{self, MOST, Move, Saved};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{servers::Id, templates::invalid};
use crate::{AppState, Problem, auth::AdminUser, extract::ApiJson};

const MAX_NAME: usize = 40;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_template_groups, create_template_group))
        .routes(routes!(order_template_groups))
        .routes(routes!(rename_template_group, delete_template_group))
        .routes(routes!(set_template_group))
}

/// A group's name as it is stored, without the spaces around it.
fn name_of(request: &api::TemplateGroupName) -> Result<&str, Problem> {
    let name = request.name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(invalid(
            "name",
            "Use 1 to 40 characters, without control characters.",
        ));
    }
    Ok(name)
}

fn saved(outcome: Saved) -> Result<api::TemplateGroup, Problem> {
    match outcome {
        Saved::Saved(group) => Ok(group),
        Saved::NameTaken => Err(invalid("name", "There is a group with this name already.")),
        Saved::Full => Err(Problem::new(
            ErrorCode::Conflict,
            format!("There can be at most {MOST} groups."),
        )),
        Saved::NotFound => Err(Problem::not_found()),
    }
}

/// List the template groups, in their order.
#[utoipa::path(
    get,
    path = "/admin/template-groups",
    tag = "templates",
    responses(
        (status = 200, description = "The groups", body = Vec<api::TemplateGroup>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_template_groups(
    State(state): State<AppState>,
    _: AdminUser,
) -> Result<Json<Vec<api::TemplateGroup>>, Problem> {
    Ok(Json(template_groups::list(&state.db).await?))
}

/// Add a template group, after the others.
#[utoipa::path(
    post,
    path = "/admin/template-groups",
    tag = "templates",
    request_body = api::TemplateGroupName,
    responses(
        (status = 201, description = "The group", body = api::TemplateGroup),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "There are as many groups as there can be", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A name that cannot be used", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create_template_group(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    ApiJson(request): ApiJson<api::TemplateGroupName>,
) -> Result<(StatusCode, Json<api::TemplateGroup>), Problem> {
    let name = name_of(&request)?;
    let outcome = template_groups::create(&state.db, Uuid::now_v7(), name, &actor).await?;
    Ok((StatusCode::CREATED, Json(saved(outcome)?)))
}

/// Rename a template group.
#[utoipa::path(
    patch,
    path = "/admin/template-groups/{id}",
    tag = "templates",
    params(("id" = Uuid, Path, description = "The group")),
    request_body = api::TemplateGroupName,
    responses(
        (status = 200, description = "The group", body = api::TemplateGroup),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such group, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A name that cannot be used", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn rename_template_group(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    Id(id): Id,
    ApiJson(request): ApiJson<api::TemplateGroupName>,
) -> Result<Json<api::TemplateGroup>, Problem> {
    let name = name_of(&request)?;
    let outcome = template_groups::rename(&state.db, id, name, &actor).await?;
    Ok(Json(saved(outcome)?))
}

/// Put the template groups in another order.
#[utoipa::path(
    put,
    path = "/admin/template-groups/order",
    tag = "templates",
    request_body = api::TemplateGroupOrder,
    responses(
        (status = 204, description = "Ordered"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not every group once", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A body of the wrong shape", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn order_template_groups(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    ApiJson(request): ApiJson<api::TemplateGroupOrder>,
) -> Result<StatusCode, Problem> {
    if !template_groups::order(&state.db, &request.ids, &actor).await? {
        return Err(Problem::new(
            ErrorCode::Conflict,
            "The groups have changed. Load them again.",
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Delete a template group. Its templates stay, in no group.
#[utoipa::path(
    delete,
    path = "/admin/template-groups/{id}",
    tag = "templates",
    params(("id" = Uuid, Path, description = "The group")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such group, or not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_template_group(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    if !template_groups::remove(&state.db, id, &actor).await? {
        return Err(Problem::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Move a template into a group, or out of every group. It makes no version.
#[utoipa::path(
    put,
    path = "/admin/templates/{id}/group",
    tag = "templates",
    params(("id" = Uuid, Path, description = "Any version of the template")),
    request_body = api::SetTemplateGroup,
    responses(
        (status = 204, description = "Moved"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such template, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "There is no such group", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn set_template_group(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    Id(id): Id,
    ApiJson(request): ApiJson<api::SetTemplateGroup>,
) -> Result<StatusCode, Problem> {
    match template_groups::move_template(&state.db, id, request.group_id, &actor).await? {
        Move::Moved => Ok(StatusCode::NO_CONTENT),
        Move::NoSuchTemplate => Err(Problem::not_found()),
        Move::NoSuchGroup => Err(invalid("group_id", "There is no such group.")),
    }
}
