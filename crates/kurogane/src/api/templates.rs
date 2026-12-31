//! Making, changing and importing templates, as `docs/api/templates.md` describes it.

use axum::{Json, extract::DefaultBodyLimit, extract::State, http::StatusCode};
use kurogane_core::{
    ErrorCode, FieldError,
    api::{self, Page},
};
use kurogane_db::{
    servers::{self, TemplateRow},
    template_groups::Placement,
    templates::{self, Addition, Creation, Removal},
};
use kurogane_template::{Rules, Template, Variable, egg};
use utoipa_axum::{
    router::{OpenApiRouter, UtoipaMethodRouterExt},
    routes,
};
use uuid::Uuid;

use super::{
    page::{PageParams, PageRequest},
    servers::Id,
};
use crate::{AppState, Problem, auth::AdminUser, extract::ApiJson, supervisor};

/// Of a template's YAML or an egg's text.
const MAX_TEXT: usize = 1 << 20;
/// Room for that text as a JSON string, however much of it is written as escapes.
const MAX_BODY: usize = 6 * MAX_TEXT + 64 * 1024;

pub fn router() -> OpenApiRouter<AppState> {
    let large = || DefaultBodyLimit::max(MAX_BODY);
    OpenApiRouter::new()
        .routes(routes!(list_templates, create_template).layer(large()))
        .routes(routes!(get_template, update_template, delete_template).layer(large()))
        .routes(routes!(import_egg).layer(large()))
}

pub(super) fn invalid(field: &str, message: impl Into<String>) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.to_owned(),
        message: message.into(),
    }])
}

fn too_large() -> Problem {
    Problem::new(ErrorCode::PayloadTooLarge, "Use at most 1 MiB of text.")
}

fn native() -> Problem {
    Problem::new(
        ErrorCode::Conflict,
        "This template comes with the panel. Add its YAML as a new template to change it.",
    )
}

fn superseded() -> Problem {
    Problem::new(
        ErrorCode::Conflict,
        "This template has a newer version. Read it and make your changes there.",
    )
}

pub(super) fn template_of(definition: &str) -> Result<Template, Problem> {
    serde_json::from_str(definition).map_err(|e| Problem::internal(&e))
}

/// Runs what takes a while on a template or an egg away from the threads that serve requests,
/// only so many at once.
pub(crate) async fn bounded<T: Send + 'static>(
    state: &AppState,
    work: impl FnOnce() -> Result<T, Problem> + Send + 'static,
) -> Result<T, Problem> {
    let permit = state
        .parsing
        .clone()
        .acquire_owned()
        .await
        .map_err(|e| Problem::internal(&e))?;
    tokio::task::spawn_blocking(move || {
        // Held until the work ends, also when the caller has gone away.
        let _permit = permit;
        work()
    })
    .await
    .map_err(|e| Problem::internal(&e))?
}

/// PostgreSQL cannot store the NUL character.
pub(crate) fn has_nul(value: &serde_json::Value) -> bool {
    use serde_json::Value;
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(has_nul),
        Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| key.contains('\0') || has_nul(value)),
        _ => false,
    }
}

/// The definition to store for a template that an admin sent.
pub(super) async fn read_yaml(
    state: &AppState,
    yaml: String,
    accept_root: bool,
) -> Result<String, Problem> {
    if yaml.len() > MAX_TEXT {
        return Err(too_large());
    }
    bounded(state, move || {
        let template = Template::from_document(&yaml)
            .map_err(|e| invalid("yaml", supervisor::clean(&e.to_string())))?;
        if template.install.root && !accept_root {
            return Err(invalid(
                "accept_root",
                "This install script runs as root. Read it, then confirm that you accept that.",
            ));
        }
        let value = serde_json::to_value(&template).map_err(|e| Problem::internal(&e))?;
        if has_nul(&value) {
            return Err(invalid("yaml", "A text holds the NUL character."));
        }
        // Now rather than when it is first read, when it would already be stored.
        template
            .to_yaml()
            .map_err(|e| invalid("yaml", supervisor::clean(&e.to_string())))?;
        // Not from `value`, whose objects do not keep their order.
        serde_json::to_string(&template).map_err(|e| Problem::internal(&e))
    })
    .await
}

pub(super) fn variable_view(variable: Variable) -> api::TemplateVariable {
    api::TemplateVariable {
        key: variable.key,
        label: variable.label,
        description: variable.description,
        default: variable.default,
        editable: variable.editable,
        hidden: variable.hidden,
        optional: variable.optional,
        rules: match variable.rules {
            Rules::String { min, max, pattern } => api::VariableRules::String { min, max, pattern },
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
    }
}

pub(super) fn image_views(template: &Template) -> Vec<api::TemplateImage> {
    template
        .images
        .0
        .iter()
        .map(|(label, image)| api::TemplateImage {
            label: label.clone(),
            image: image.clone(),
        })
        .collect()
}

/// The group the panel began with that a new template belongs in, if any. `catalogue` is the
/// group of the catalogue entry it comes from. The migration that brought the groups sorted the
/// templates there were by the same rules.
pub(crate) fn suggested_group(
    template: &Template,
    catalogue: Option<&str>,
) -> Option<&'static str> {
    let minecraft = catalogue == Some("Minecraft")
        || template
            .capabilities
            .iter()
            .any(|capability| capability == "minecraft-java");
    // A program named `srcds...`, with or without a path: not a variable such as SRCDS_APPID.
    let source = template
        .startup
        .split(|c: char| c.is_whitespace() || matches!(c, '/' | '"' | '\''))
        .any(|word| word.starts_with("srcds"));
    if minecraft {
        Some("minecraft")
    } else if source {
        Some("source")
    } else if catalogue.is_some() {
        Some("games")
    } else {
        None
    }
}

fn template_view(row: &TemplateRow, template: Template) -> api::Template {
    api::Template {
        id: row.id,
        slug: row.slug.clone(),
        version: row.version,
        source: match row.source.as_str() {
            "egg" => api::TemplateSource::Egg,
            "custom" => api::TemplateSource::Custom,
            _ => api::TemplateSource::Native,
        },
        servers: row.servers,
        outdated_servers: row.outdated_servers,
        install_root: template.install.root,
        images: image_views(&template),
        description: template.description,
        name: template.name,
        symbol: template.symbol,
        capabilities: template.capabilities,
        group_id: row.group_id,
        variables: template.variables.into_iter().map(variable_view).collect(),
    }
}

pub(super) async fn details(state: &AppState, id: Uuid) -> Result<api::TemplateDetails, Problem> {
    let row = servers::find_template(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    bounded(state, move || {
        let template = template_of(&row.definition)?;
        let yaml = template.to_yaml().map_err(|e| Problem::internal(&e))?;
        Ok(api::TemplateDetails {
            template: template_view(&row, template),
            yaml,
        })
    })
    .await
}

/// List the templates, newest version of each.
#[utoipa::path(
    get,
    path = "/admin/templates",
    tag = "templates",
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
    let templates = bounded(&state, move || {
        rows.iter()
            .map(|row| Ok(template_view(row, template_of(&row.definition)?)))
            .collect::<Result<Vec<_>, Problem>>()
    })
    .await?;
    Ok(Json(page.page(templates, |template| template.id)))
}

/// Get one version of a template, with its YAML.
#[utoipa::path(
    get,
    path = "/admin/templates/{id}",
    tag = "templates",
    params(("id" = Uuid, Path, description = "The template version")),
    responses(
        (status = 200, description = "The template", body = api::TemplateDetails),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such template, or not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_template(
    State(state): State<AppState>,
    _: AdminUser,
    Id(id): Id,
) -> Result<Json<api::TemplateDetails>, Problem> {
    Ok(Json(details(&state, id).await?))
}

/// Add a template.
#[utoipa::path(
    post,
    path = "/admin/templates",
    tag = "templates",
    request_body = api::CreateTemplate,
    responses(
        (status = 201, description = "The template", body = api::TemplateDetails),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The YAML is larger than 1 MiB", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The YAML is not a template, root was not accepted, or there is no such group", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create_template(
    State(state): State<AppState>,
    AdminUser { user, actor, .. }: AdminUser,
    ApiJson(request): ApiJson<api::CreateTemplate>,
) -> Result<(StatusCode, Json<api::TemplateDetails>), Problem> {
    let definition = read_yaml(&state, request.yaml, request.accept_root).await?;
    let source = match request.source {
        api::NewTemplateSource::Egg => "egg",
        api::NewTemplateSource::Custom => "custom",
    };
    let suggested = suggested_group(&template_of(&definition)?, None);
    let group = request
        .group_id
        .map_or(Placement::Builtin(suggested), Placement::Chosen);
    let id = Uuid::now_v7();
    let created = templates::create(
        &state.db,
        id,
        source,
        &definition,
        None,
        group,
        user.id,
        &actor,
    )
    .await?;
    if created == Creation::NoSuchGroup {
        return Err(invalid("group_id", "There is no such group."));
    }
    Ok((StatusCode::CREATED, Json(details(&state, id).await?)))
}

/// Add the next version of a template. Servers stay on the version they have.
#[utoipa::path(
    put,
    path = "/admin/templates/{id}",
    tag = "templates",
    params(("id" = Uuid, Path, description = "The latest version of the template")),
    request_body = api::UpdateTemplate,
    responses(
        (status = 200, description = "The new version, or the one there is when nothing changed", body = api::TemplateDetails),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such template, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not the latest version, or a template that came with the panel", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The YAML is larger than 1 MiB", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The YAML is not a template, or root was not accepted", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_template(
    State(state): State<AppState>,
    AdminUser { user, actor, .. }: AdminUser,
    Id(base): Id,
    ApiJson(request): ApiJson<api::UpdateTemplate>,
) -> Result<Json<api::TemplateDetails>, Problem> {
    // Said before the YAML is looked at. Adding the version asks again, under a lock.
    let row = servers::find_template(&state.db, base)
        .await?
        .ok_or_else(Problem::not_found)?;
    if row.source == "native" {
        return Err(native());
    }
    if templates::latest(&state.db, &row.slug).await? != Some(base) {
        return Err(superseded());
    }
    let definition = read_yaml(&state, request.yaml, request.accept_root).await?;
    let id = Uuid::now_v7();
    let id = match templates::add_version(&state.db, base, id, &definition, user.id, &actor).await?
    {
        Addition::Added => id,
        Addition::Unchanged => base,
        Addition::NotFound => return Err(Problem::not_found()),
        Addition::Native => return Err(native()),
        Addition::NotLatest => return Err(superseded()),
    };
    Ok(Json(details(&state, id).await?))
}

/// Delete a template, every version of it.
#[utoipa::path(
    delete,
    path = "/admin/templates/{id}",
    tag = "templates",
    params(("id" = Uuid, Path, description = "Any version of the template")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such template, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`template_in_use`, or `conflict` for a template that came with the panel", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_template(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    match templates::remove(&state.db, id, &actor).await? {
        Removal::Removed => Ok(StatusCode::NO_CONTENT),
        Removal::NotFound => Err(Problem::not_found()),
        Removal::Native => Err(native()),
        Removal::InUse => Err(Problem::new(
            ErrorCode::TemplateInUse,
            "Servers use this template. Delete them first.",
        )),
    }
}

/// Turn a Pterodactyl egg into a template, with a report. Nothing is stored.
#[utoipa::path(
    post,
    path = "/admin/templates/import-egg",
    tag = "templates",
    request_body = api::ImportEgg,
    responses(
        (status = 200, description = "The template to add, and the report", body = api::EggImport),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The egg is larger than 1 MiB", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The egg cannot be imported", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn import_egg(
    State(state): State<AppState>,
    _: AdminUser,
    ApiJson(request): ApiJson<api::ImportEgg>,
) -> Result<Json<api::EggImport>, Problem> {
    if request.egg.len() > MAX_TEXT {
        return Err(too_large());
    }
    let imported = bounded(&state, move || {
        let import = egg::import(&request.egg)
            .map_err(|e| invalid("egg", supervisor::clean(&e.to_string())))?;
        let yaml = import
            .template
            .to_yaml()
            .map_err(|e| Problem::internal(&e))?;
        Ok(api::EggImport {
            name: import.template.name,
            symbol: import.template.symbol,
            format: import.format,
            yaml,
            report: import
                .report
                .into_iter()
                .map(|item| api::ImportItem {
                    outcome: match item.outcome {
                        egg::Outcome::Converted => api::ImportOutcome::Converted,
                        egg::Outcome::Review => api::ImportOutcome::Review,
                        egg::Outcome::Dropped => api::ImportOutcome::Dropped,
                    },
                    title: item.title,
                    detail: item.detail,
                    field: item.field,
                })
                .collect(),
        })
    })
    .await?;
    Ok(Json(imported))
}
