//! The templates that are added with one click, as `docs/api/catalogue.md` describes it.

use axum::{Json, extract::Path, extract::State, http::StatusCode};
use kurogane_core::{ErrorCode, api};
use kurogane_db::{
    template_groups::Placement,
    templates::{self, Creation},
};
use kurogane_template::{CATALOGUE, Entry, Template};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::templates::{bounded, details, read_yaml, suggested_group, template_of};
use crate::{AppState, Problem, auth::AdminUser, extract::ApiJson};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_catalogue))
        .routes(routes!(add_from_catalogue))
}

#[derive(Serialize, ToSchema)]
struct CatalogueEntry {
    id: String,
    name: String,
    description: String,
    group: String,
    /// Its install script runs as root, so adding it needs `accept_root`.
    needs_root: bool,
    /// What to look at before using it.
    notes: Vec<String>,
    /// The latest version of the template made from it.
    #[schema(required)]
    template_id: Option<Uuid>,
}

#[derive(Deserialize, ToSchema)]
struct AddFromCatalogue {
    /// The admin has seen the warning about install scripts that run as root.
    #[serde(default)]
    accept_root: bool,
}

/// The built-in eggs are tested, so one that cannot be imported is a fault of the panel.
fn template_of_entry(entry: &Entry) -> Result<(Template, Vec<String>), Problem> {
    entry.template().map_err(|e| Problem::internal(&e))
}

/// List the templates that can be added with one click.
#[utoipa::path(
    get,
    path = "/admin/catalogue",
    tag = "templates",
    responses(
        (status = 200, description = "The catalogue", body = Vec<CatalogueEntry>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_catalogue(
    State(state): State<AppState>,
    _: AdminUser,
) -> Result<Json<Vec<CatalogueEntry>>, Problem> {
    let added = templates::from_catalogue(&state.db).await?;
    let entries = bounded(&state, move || {
        CATALOGUE
            .iter()
            .map(|entry| {
                let (template, notes) = template_of_entry(entry)?;
                Ok(CatalogueEntry {
                    id: entry.id.to_owned(),
                    name: template.name,
                    description: template.description,
                    group: entry.group.to_owned(),
                    needs_root: template.install.root,
                    notes,
                    template_id: added
                        .iter()
                        .find(|(from, _)| from == entry.id)
                        .map(|&(_, id)| id),
                })
            })
            .collect::<Result<Vec<_>, Problem>>()
    })
    .await?;
    Ok(Json(entries))
}

/// Add the template of a catalogue entry.
#[utoipa::path(
    post,
    path = "/admin/catalogue/{id}",
    tag = "templates",
    params(("id" = String, Path, description = "The catalogue entry")),
    request_body = AddFromCatalogue,
    responses(
        (status = 201, description = "The template", body = api::TemplateDetails),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such entry, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Added already", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Root was not accepted", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn add_from_catalogue(
    State(state): State<AppState>,
    AdminUser { user, actor, .. }: AdminUser,
    Path(entry): Path<String>,
    ApiJson(request): ApiJson<AddFromCatalogue>,
) -> Result<(StatusCode, Json<api::TemplateDetails>), Problem> {
    let entry = CATALOGUE
        .iter()
        .find(|known| known.id == entry)
        .ok_or_else(Problem::not_found)?;
    let yaml = template_of_entry(entry)?
        .0
        .to_yaml()
        .map_err(|e| Problem::internal(&e))?;
    // As every template is read, which is where root has to be accepted.
    let definition = read_yaml(&state, yaml, request.accept_root).await?;
    let group = suggested_group(&template_of(&definition)?, Some(entry.group));
    let id = Uuid::now_v7();
    let added = templates::create(
        &state.db,
        id,
        "egg",
        &definition,
        Some(entry.id),
        Placement::Builtin(group),
        user.id,
        &actor,
    )
    .await?;
    if added == Creation::AlreadyAdded {
        return Err(Problem::new(
            ErrorCode::Conflict,
            "This template has been added already.",
        ));
    }
    Ok((StatusCode::CREATED, Json(details(&state, id).await?)))
}
