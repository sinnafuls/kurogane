//! A server's startup settings: reading, changing and upgrading them.

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{FromRequest, Request, State},
};
use kurogane_core::{FieldError, Permission, account::ActivityArea, api};
use kurogane_db::{
    audit::{Actor, Note},
    servers::{self, ServerRow},
    startup,
    startup::{Change, Settings},
    templates,
};
use kurogane_template::{MAX_VARIABLES, Template, Variable, check_total};
use uuid::Uuid;

use super::{Id, conflict, forbidden, load, load_for};
use crate::{
    AppState, Problem,
    api::templates::{image_views, template_of, variable_view},
    auth::{CurrentUser, Reach},
    extract::ApiJson,
    supervisor,
};

fn field(field: impl Into<String>, message: impl Into<String>) -> FieldError {
    FieldError {
        field: field.into(),
        message: message.into(),
    }
}

/// Of the errors of one request.
pub(super) const MAX_ERRORS: usize = 32;
const TOO_MANY: &str = "There are more values than this template has variables.";
const CONFIG_TOO_LARGE: &str = "With these values the config files get too large.";

/// A key that is no variable's, being empty or too long, is not said back.
pub(super) fn variable_field(key: &str, message: impl Into<String>) -> FieldError {
    if key.is_empty() || key.len() > 128 {
        field("variables", message)
    } else {
        field(format!("variables.{key}"), message)
    }
}

/// Before anything is locked or looked through, as no template has that many variables.
fn check_count(variables: &BTreeMap<String, String>) -> Result<(), Problem> {
    if variables.len() > MAX_VARIABLES {
        return Err(Problem::validation(vec![field("variables", TOO_MANY)]));
    }
    Ok(())
}

/// The settings as `access` sees them.
async fn settings_of(
    state: &AppState,
    server_id: Uuid,
    access: &Reach,
) -> Result<api::Startup, Problem> {
    let startup::Snapshot {
        template_id,
        image,
        command,
        mut variables,
    } = startup::read(&state.db, server_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let version = servers::find_template(&state.db, template_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let latest = templates::latest(&state.db, &version.slug).await?;
    let template = template_of(&version.definition)?;
    let images = image_views(&template);
    let admin = access.is_admin();
    Ok(api::Startup {
        template_id,
        template_version: version.version,
        latest_template_id: latest.filter(|latest| *latest != template_id),
        command: command.unwrap_or_else(|| template.startup.clone()),
        default_command: template.startup,
        image,
        images,
        variables: template
            .variables
            .into_iter()
            .filter(|variable| admin || !variable.hidden)
            .map(|variable| api::StartupVariable {
                value: variables
                    .remove(&variable.key)
                    .unwrap_or_else(|| variable.default.clone()),
                variable: variable_view(variable),
            })
            .collect(),
    })
}

/// Read how a server is started.
#[utoipa::path(
    get,
    path = "/servers/{id}/startup",
    tag = "templates",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The settings. Hidden variables are for admins only", body = api::Startup),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn get_startup(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<api::Startup>, Problem> {
    let (_, access) = load_for(&state, &caller, id, Permission::StartupRead).await?;
    Ok(Json(settings_of(&state, id, &access).await?))
}

async fn begin(state: &AppState, server_id: Uuid) -> Result<Change, Problem> {
    let change = startup::begin(&state.db, server_id, None)
        .await?
        .ok_or_else(Problem::not_found)?;
    if change.busy {
        return Err(conflict(
            "The server is being installed or deleted. Try again when that is over.",
        ));
    }
    Ok(change)
}

/// Checking a value may compile a pattern, so it is kept off the threads that serve requests.
async fn checked<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Vec<FieldError>> + Send + 'static,
) -> Result<T, Problem> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| Problem::internal(&e))?
        .map_err(Problem::validation)
}

/// What a change comes to, given the settings as they are.
#[derive(Clone, PartialEq)]
struct Next {
    image: String,
    command: Option<String>,
    variables: BTreeMap<String, String>,
}

fn changed(
    template: &Template,
    request: api::UpdateStartup,
    admin: bool,
    mut next: Next,
) -> Result<Next, Vec<FieldError>> {
    // A member is held to what a member is shown, so as not to tell how much is hidden.
    let shown = template.variables.iter().filter(|v| admin || !v.hidden);
    if request.variables.len() > shown.count() {
        return Err(vec![field("variables", TOO_MANY)]);
    }
    let mut errors = Vec::new();
    let mut sent = Vec::new();
    let changes_values = !request.variables.is_empty();
    if let Some(image) = request.image {
        if !template.images.contains(&image) {
            errors.push(field("image", "Choose one of the template's images."));
        }
        next.image = image;
    }
    for (key, value) in request.variables {
        let may = |variable: &&Variable| {
            variable.key == key && (admin || (variable.editable && !variable.hidden))
        };
        match template.variables.iter().find(may) {
            Some(variable) => match variable.check(&value) {
                Ok(()) => {
                    sent.push((value.len(), key.clone()));
                    next.variables.insert(key, value);
                }
                Err(message) => errors.push(variable_field(&key, message)),
            },
            // The same words whether it is hidden, fixed or not there at all.
            None => errors.push(variable_field(
                &key,
                if admin {
                    "This template has no such variable."
                } else {
                    "You cannot change this."
                },
            )),
        }
    }
    if let Some(command) = request.command {
        if let Some(Err(message)) = command.as_deref().map(|c| template.check_startup(c)) {
            errors.push(field("command", message));
        }
        next.command = command;
    }
    if let Err(e) = check_total(&next.variables) {
        // The largest of all may be one that a member is not shown.
        let key = if admin {
            e.key
        } else {
            sent.iter()
                .max()
                .map_or_else(String::new, |(_, key)| key.clone())
        };
        errors.push(variable_field(&key, e.message));
    } else if changes_values && !template.config_fits(&next.variables) {
        errors.push(field("variables", CONFIG_TOO_LARGE));
    }
    errors.truncate(MAX_ERRORS);
    if errors.is_empty() {
        Ok(next)
    } else {
        Err(errors)
    }
}

/// What of a change is kept in its entry: the names of variables, never their values, and of
/// hidden ones only how many.
fn noted<'a>(
    actor: &Actor,
    action: &'static str,
    row: &ServerRow,
    template: &Template,
    sent: impl Iterator<Item = &'a String>,
) -> Note {
    let area = Some(ActivityArea::Settings);
    let mut note = Note::server(actor, action, area, row.id, &row.name);
    let (hidden, shown): (Vec<_>, Vec<_>) = sent.partition(|key| {
        template
            .variables
            .iter()
            .any(|variable| variable.hidden && variable.key == **key)
    });
    if !shown.is_empty() {
        note = note.with("variables", serde_json::json!(shown));
    }
    if !hidden.is_empty() {
        note = note.with("hidden", hidden.len());
    }
    note
}

/// Change a server's image, variables or command. It applies when the server next starts.
#[utoipa::path(
    patch,
    path = "/servers/{id}/startup",
    tag = "templates",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = api::UpdateStartup,
    responses(
        (status = 200, description = "Stored", body = api::Startup),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, a command from someone without `startup.command`, or another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "An install, reinstall or delete is under way", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn update_startup(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    body: Request,
) -> Result<Json<api::Startup>, Problem> {
    let (row, access) = load_for(&state, &caller, id, Permission::StartupWrite).await?;
    // The body may be large, so it is read only for those who may send it.
    let ApiJson(request) = ApiJson::<api::UpdateStartup>::from_request(body, &state).await?;
    let admin = access.is_admin();
    if request.command.is_some() && !access.allows(Permission::StartupCommand, row.suspended) {
        return Err(forbidden());
    }
    check_count(&request.variables)?;
    apply(&state, row, actor, request, admin, Vec::new()).await?;
    Ok(Json(settings_of(&state, id, &access).await?))
}

/// What the server's images are, and which one it has.
pub(crate) async fn images_of(
    state: &AppState,
    server_id: Uuid,
) -> Result<(Vec<api::TemplateImage>, String), Problem> {
    let snapshot = startup::read(&state.db, server_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let version = servers::find_template(&state.db, snapshot.template_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok((
        image_views(&template_of(&version.definition)?),
        snapshot.image,
    ))
}

/// The image alone, changed for an extension. The caller has checked who may. `by` names in
/// the entry what did it.
pub(crate) async fn set_image(
    state: &AppState,
    row: ServerRow,
    actor: Actor,
    image: String,
    by: [(&'static str, Option<&str>); 2],
) -> Result<(), Problem> {
    let request = api::UpdateStartup {
        image: Some(image),
        variables: BTreeMap::new(),
        command: None,
    };
    let by = by
        .into_iter()
        .filter_map(|(key, value)| Some((key, value?.to_owned())))
        .collect();
    apply(state, row, actor, request, false, by).await
}

/// Stores what a request changes, with its entry, and tells the node.
async fn apply(
    state: &AppState,
    row: ServerRow,
    actor: Actor,
    request: api::UpdateStartup,
    admin: bool,
    by: Vec<(&'static str, String)>,
) -> Result<(), Problem> {
    let id = row.id;
    {
        let mut current = state.specs.hold(id).await;
        let change = begin(state, id).await?;
        let template_id = change.template_id;
        let definition = change.definition.clone();
        let now = Next {
            image: change.image.clone(),
            command: change.command.clone(),
            variables: change.variables.clone(),
        };
        let old = now.clone();
        let server = row;
        let stored = checked(move || match template_of(&definition) {
            Ok(template) => {
                let sent: Vec<String> = request.variables.keys().cloned().collect();
                let next = changed(&template, request, admin, now)?;
                if next == old {
                    return Ok(Ok(None));
                }
                let keys = sent
                    .iter()
                    .filter(|key| next.variables.get(*key) != old.variables.get(*key));
                let mut note = noted(&actor, "startup.update", &server, &template, keys);
                if next.command != old.command {
                    note = note.with("command", true);
                }
                if next.image != old.image {
                    note = note.with("image", next.image.clone());
                }
                for (key, value) in by {
                    note = note.with(key, value);
                }
                Ok(Ok(Some((next, note))))
            }
            Err(problem) => Ok(Err(problem)),
        })
        .await??;
        if let Some((next, note)) = stored {
            // Before storing: a request that is dropped during the commit leaves it false.
            *current = false;
            state.specs.retry(id);
            change
                .store(
                    &Settings {
                        template_id,
                        image: &next.image,
                        command: next.command.as_deref(),
                        variables: &next.variables,
                    },
                    Some(&note),
                )
                .await?;
        }
    }
    supervisor::send_stale_spec(state, id);
    Ok(())
}

/// The settings on another version of the template.
fn upgrade(
    template: &Template,
    mut given: BTreeMap<String, String>,
    old: Next,
) -> Result<Next, Vec<FieldError>> {
    if given.len() > template.variables.len() {
        return Err(vec![field("variables", TOO_MANY)]);
    }
    let mut errors = Vec::new();
    let mut variables = BTreeMap::new();
    for variable in &template.variables {
        let value = match given.remove(&variable.key) {
            Some(value) => value,
            None => old
                .variables
                .get(&variable.key)
                .filter(|kept| variable.check(kept).is_ok())
                .unwrap_or(&variable.default)
                .clone(),
        };
        if let Err(message) = variable.check(&value) {
            errors.push(variable_field(&variable.key, message));
        }
        variables.insert(variable.key.clone(), value);
    }
    errors.extend(
        given
            .keys()
            .map(|key| variable_field(key, "This template has no such variable.")),
    );
    if let Some(Err(message)) = old.command.as_deref().map(|c| template.check_startup(c)) {
        errors.push(field("command", message));
    }
    if let Err(e) = check_total(&variables) {
        errors.push(variable_field(&e.key, e.message));
    } else if !template.config_fits(&variables) {
        errors.push(field("variables", CONFIG_TOO_LARGE));
    }
    errors.truncate(MAX_ERRORS);
    let image = if template.images.contains(&old.image) {
        old.image
    } else {
        template.images.default_image().to_owned()
    };
    if errors.is_empty() {
        Ok(Next {
            image,
            command: old.command,
            variables,
        })
    } else {
        Err(errors)
    }
}

/// The settings on another template: what was given, the old values that it takes too, and
/// its own defaults.
pub(super) fn upgraded(
    template: &Template,
    given: BTreeMap<String, String>,
    template_id: Uuid,
    variables: BTreeMap<String, String>,
    image: String,
) -> Result<crate::changes::Settings, Vec<FieldError>> {
    let old = Next {
        image: image.clone(),
        command: None,
        variables,
    };
    let next = upgrade(template, given, old)?;
    Ok(crate::changes::Settings {
        template_id,
        image,
        command: next.command,
        variables: next.variables,
    })
}

/// Move a server to the latest version of its template. Its files are not touched.
#[utoipa::path(
    post,
    path = "/servers/{id}/upgrade",
    tag = "templates",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = api::UpgradeServer,
    responses(
        (status = 200, description = "Upgraded", body = api::Startup),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not an admin, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "An install, reinstall or delete is under way", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Not the latest version, or a value or the command does not fit it", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn upgrade_server(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    body: Request,
) -> Result<Json<api::Startup>, Problem> {
    let (row, access) = load(&state, &caller, id).await?;
    // It changes settings, so a key needs the permission for that too.
    if !(access.is_admin() && access.allows(Permission::StartupWrite, row.suspended)) {
        return Err(forbidden());
    }
    let ApiJson(request) = ApiJson::<api::UpgradeServer>::from_request(body, &state).await?;
    check_count(&request.variables)?;
    {
        let mut current = state.specs.hold(id).await;
        let mut change = begin(&state, id).await?;
        let (latest, definition, version) = change.latest().await?;
        if request.template_id != latest {
            return Err(Problem::validation(vec![field(
                "template_id",
                "Use the latest version of this server's template.",
            )]));
        }
        let old = Next {
            image: change.image.clone(),
            command: change.command.clone(),
            variables: change.variables.clone(),
        };
        let server = row.clone();
        let same_version = latest == change.template_id;
        let stored = checked(move || match template_of(&definition) {
            Ok(template) => {
                let keys = request.variables.keys();
                let mut note = noted(&actor, "server.upgrade", &server, &template, keys)
                    .with("version", version);
                let before = old.clone();
                let next = upgrade(&template, request.variables, old)?;
                if same_version && next == before {
                    return Ok(Ok(None));
                }
                if next.image != before.image {
                    note = note.with("image", next.image.clone());
                }
                Ok(Ok(Some((next, note))))
            }
            Err(problem) => Ok(Err(problem)),
        })
        .await??;
        if let Some((next, note)) = stored {
            *current = false;
            state.specs.retry(id);
            change
                .store(
                    &Settings {
                        template_id: latest,
                        image: &next.image,
                        command: next.command.as_deref(),
                        variables: &next.variables,
                    },
                    Some(&note),
                )
                .await?;
        }
    }
    supervisor::send_stale_spec(&state, id);
    Ok(Json(settings_of(&state, id, &access).await?))
}
