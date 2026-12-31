//! A server's software and the changes made to it, as `docs/api/changes.md` describes them.

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    account::ActivityArea,
    changes::{Change, ChangeKind, ChangeSoftware, Software, SoftwareKind, SoftwareVersions},
};
use kurogane_db::{
    audit::Note,
    budgets,
    changes::{self as db, Settings},
    servers::{self, ServerRow},
    startup,
};
use kurogane_template::Template;
use serde::Deserialize;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, conflict, load_for, node_offline, startup::upgraded};
use crate::{
    AppState, Problem,
    api::templates::template_of,
    auth::CurrentUser,
    changes::{self, New, Plan, Request, rollback},
    extract::ApiJson,
    installed::pack,
    software::{Unavailable, numbers},
};

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_software, change_software))
        .routes(routes!(software_versions))
        .routes(routes!(list_changes))
        .routes(routes!(roll_back_change))
        .routes(routes!(cancel_change))
}

/// How many changes are listed.
const LISTED: i64 = 10;
const NOT_MINECRAFT: &str = "This server is not a Minecraft Java server.";

fn unavailable(_: Unavailable) -> Problem {
    Problem::new(
        ErrorCode::Unavailable,
        "The list of versions could not be had. Try again later.",
    )
}

fn invalid(field: &str, message: &str) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.into(),
        message: message.into(),
    }])
}

/// The server's template and its slug. 409 unless it is a Minecraft Java server's.
async fn java_server(state: &AppState, row: &ServerRow) -> Result<(Template, String), Problem> {
    let snapshot = startup::read(&state.db, row.id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let version = servers::find_template(&state.db, snapshot.template_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let template = template_of(&version.definition)?;
    if !template.capabilities.iter().any(|c| c == "minecraft-java") {
        return Err(conflict(NOT_MINECRAFT));
    }
    Ok((template, version.slug))
}

/// What the settings name as the Minecraft version, when it is one.
pub(super) fn version_in(variables: &BTreeMap<String, String>) -> Option<String> {
    ["MINECRAFT_VERSION", "MC_VERSION"]
        .iter()
        .find_map(|key| variables.get(*key))
        .filter(|value| {
            value.contains('.') && value.chars().all(|c| c.is_ascii_digit() || c == '.')
        })
        .cloned()
}

/// Read what a server runs.
#[utoipa::path(
    get,
    path = "/servers/{id}/software",
    tag = "changes",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The software", body = Software),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not a Minecraft Java server", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_software(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<Software>, Problem> {
    let (row, _) = load_for(&state, &caller, id, Permission::StartupRead).await?;
    let (_, slug) = java_server(&state, &row).await?;
    let variables = startup::read(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?
        .variables;
    Ok(Json(Software {
        kind: slug
            .strip_prefix("minecraft-")
            .and_then(SoftwareKind::parse),
        version: version_in(&variables),
        loader: variables
            .get("LOADER_VERSION")
            .filter(|loader| !loader.is_empty())
            .cloned(),
        kinds: SoftwareKind::ALL.to_vec(),
    }))
}

#[derive(Deserialize)]
struct ForVersion {
    version: Option<String>,
}

/// List the versions of a software.
#[utoipa::path(
    get,
    path = "/servers/{id}/software/{kind}/versions",
    tag = "changes",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("kind" = SoftwareKind, Path, description = "The software"),
        ("version" = Option<String>, Query, description = "The Minecraft version whose loaders to list; left out, the newest"),
    ),
    responses(
        (status = 200, description = "The versions", body = SoftwareVersions),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or software", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not a Minecraft Java server", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The source of the list does not answer", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn software_versions(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    axum::extract::Path((id, kind)): axum::extract::Path<(String, String)>,
    Query(query): Query<ForVersion>,
) -> Result<Json<SoftwareVersions>, Problem> {
    let id = Uuid::parse_str(&id).map_err(|_| Problem::not_found())?;
    let (row, _) = load_for(&state, &caller, id, Permission::StartupRead).await?;
    java_server(&state, &row).await?;
    let kind = SoftwareKind::parse(&kind).ok_or_else(Problem::not_found)?;
    let versions = state.software.versions(kind).await.map_err(unavailable)?;
    // Only a listed version is asked about, so that nobody can make up addresses.
    let wanted = match &query.version {
        Some(wanted) => versions.iter().find(|v| v.version == *wanted),
        None => versions.first(),
    };
    let loaders = match wanted {
        Some(wanted) if kind.has_loader() => state
            .software
            .loaders(kind, &wanted.version)
            .await
            .map_err(unavailable)?,
        _ => Vec::new(),
    };
    Ok(Json(SoftwareVersions { versions, loaders }))
}

/// The lowest of the template's images whose Java is at least `java`.
fn image_for(template: &Template, java: u32) -> Option<String> {
    template
        .images
        .0
        .iter()
        .filter_map(|(_, image)| {
            let (_, version) = image.rsplit_once("java_")?;
            Some((version.parse::<u32>().ok()?, image))
        })
        .filter(|(version, _)| *version >= java)
        .min()
        .map(|(_, image)| image.clone())
}

/// The settings that running `version` of `kind` takes, and what to warn of.
pub(crate) async fn software_change(
    state: &AppState,
    row: &ServerRow,
    kind: SoftwareKind,
    version: &str,
    loader: Option<&str>,
    accept_eula: bool,
) -> Result<(Settings, Vec<String>), Problem> {
    let (old_template, _) = java_server(state, row).await?;
    let java = state
        .software
        .java_of(kind, version)
        .await
        .map_err(unavailable)?
        .ok_or_else(|| invalid("version", "There is no such version of this software."))?;
    let loader = loader.unwrap_or_default();
    if !loader.is_empty() {
        let known = kind.has_loader()
            && state
                .software
                .loaders(kind, version)
                .await
                .map_err(unavailable)?
                .iter()
                .any(|l| l.version == loader);
        if !known {
            return Err(invalid("loader", "There is no such version of the loader."));
        }
    }

    let snapshot = startup::read(&state.db, row.id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let accepted = old_template.variables.iter().any(|v| v.key == "EULA")
        && snapshot.variables.get("EULA").is_some_and(|v| v == "true");
    if !accept_eula && !accepted {
        return Err(invalid(
            "accept_eula",
            "Accept the Minecraft EULA to go on.",
        ));
    }
    let latest = db::latest_template(&state.db, &kind.slug())
        .await?
        .ok_or_else(|| Problem::internal(&"a bundled template is missing"))?;
    let template = template_of(&latest.definition)?;
    let image = image_for(&template, java).ok_or_else(|| {
        invalid(
            "version",
            "No Java image of this software can run this version.",
        )
    })?;

    let mut given = BTreeMap::from([
        ("MINECRAFT_VERSION".to_owned(), version.to_owned()),
        ("EULA".to_owned(), "true".to_owned()),
    ]);
    if kind.has_loader() {
        given.insert("LOADER_VERSION".to_owned(), loader.to_owned());
    }
    let mut notes = Vec::new();
    if snapshot.command.is_some() {
        notes.push(
            "The server's own startup command belonged to the old software and was dropped."
                .to_owned(),
        );
    }
    if version_in(&snapshot.variables).is_some_and(|old| numbers(&old) > numbers(version)) {
        notes.push("This is an older Minecraft version. Worlds may not load.".to_owned());
    }
    let settings = upgraded(&template, given, latest.id, snapshot.variables, image)
        .map_err(Problem::validation)?;
    Ok((settings, notes))
}

/// Change a server's software or its version.
#[utoipa::path(
    post,
    path = "/servers/{id}/software",
    tag = "changes",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = ChangeSoftware,
    responses(
        (status = 202, description = "The change has begun", body = Change),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not a Minecraft Java server, or other work is under way", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node is not connected, or a list of versions could not be had", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn change_software(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<ChangeSoftware>,
) -> Result<(StatusCode, Json<Change>), Problem> {
    let (row, _) = load_for(&state, &caller, id, Permission::ServerReinstall).await?;
    let kind = request.kind;
    let loader = request.loader.as_deref();
    let (settings, notes) = software_change(
        &state,
        &row,
        kind,
        &request.version,
        loader,
        request.accept_eula,
    )
    .await?;

    if !state.hub.is_online(row.node_id) {
        return Err(node_offline());
    }
    let title = format!("{} {}", kind.name(), request.version);
    let area = Some(ActivityArea::Settings);
    let note = Note::server(&actor, "software.change", area, row.id, &row.name)
        .with("kind", kind.as_str())
        .with("version", request.version.clone());
    let new = New {
        server_id: id,
        kind: ChangeKind::Software,
        title: &title,
        notes: &notes,
        request: Request::Planned {
            plan: Plan {
                settings: Some(settings),
                install: true,
                files: Vec::new(),
                record: None,
                keep_running: false,
            },
            start: request.start,
        },
        created_by: Some(caller.id()),
    };
    let change = changes::begin(&state, new, note).await?;
    Ok((StatusCode::ACCEPTED, Json(change)))
}

/// List a server's latest changes.
#[utoipa::path(
    get,
    path = "/servers/{id}/changes",
    tag = "changes",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "Newest first", body = Vec<Change>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_changes(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<Vec<Change>>, Problem> {
    load_for(&state, &caller, id, Permission::StartupRead).await?;
    let mut changes = db::list(&state.db, id, LISTED).await?;
    for change in &mut changes {
        pack::name_blocked(&state, change).await;
    }
    Ok(Json(changes))
}

#[derive(Deserialize)]
struct ChangeIds {
    id: Uuid,
    change: Uuid,
}

/// The server and its change, for someone who may undo or cancel it.
async fn owned(
    state: &AppState,
    current: &CurrentUser,
    ids: &ChangeIds,
) -> Result<(ServerRow, db::ChangeRow), Problem> {
    let (row, _) = load_for(state, &current.caller, ids.id, Permission::ServerReinstall).await?;
    let change = db::find(&state.db, ids.change)
        .await?
        .filter(|change| change.server_id == row.id)
        .ok_or_else(Problem::not_found)?;
    Ok((row, change))
}

/// Refuses a template that installs as root where the budget of the server's owner does not allow
/// that. A change of software only leads to bundled templates, none of which do; what was there
/// before it may.
async fn within_budget(
    state: &AppState,
    row: &ServerRow,
    template_id: Uuid,
) -> Result<(), Problem> {
    let Some(budget) = budgets::get(&state.db, row.owner_id).await? else {
        return Ok(());
    };
    let version = servers::find_template(&state.db, template_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    if !budget.root_installs && template_of(&version.definition)?.install.root {
        return Err(Problem::new(
            ErrorCode::Forbidden,
            "The earlier template installs as root, which the owner's budget does not allow.",
        ));
    }
    Ok(())
}

/// Undo a change: restore its backup and put the settings back.
#[utoipa::path(
    post,
    path = "/servers/{id}/changes/{change}/rollback",
    tag = "changes",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("change" = Uuid, Path, description = "The change"),
    ),
    responses(
        (status = 202, description = "The rollback has begun", body = Change),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or change", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "This change cannot be rolled back, or other work is under way", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node is not connected", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn roll_back_change(
    State(state): State<AppState>,
    current: CurrentUser,
    axum::extract::Path(ids): axum::extract::Path<ChangeIds>,
) -> Result<(StatusCode, Json<Change>), Problem> {
    let (row, change) = owned(&state, &current, &ids).await?;
    if !current.caller.is_admin() {
        within_budget(&state, &row, change.before.template_id).await?;
    }
    if !state.hub.is_online(row.node_id) {
        return Err(node_offline());
    }
    let area = Some(ActivityArea::Settings);
    let note = Note::server(&current.actor, "change.rollback", area, row.id, &row.name)
        .with("title", change.shown.title);
    // In its own task, so that a browser that gives up cannot leave the change half opened.
    let begun =
        tokio::spawn(async move { rollback::begin(&state, row.id, ids.change, note).await })
            .await
            .map_err(|e| Problem::internal(&e))??;
    Ok((StatusCode::ACCEPTED, Json(begun)))
}

/// Cancel a change before it changes any file.
#[utoipa::path(
    post,
    path = "/servers/{id}/changes/{change}/cancel",
    tag = "changes",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("change" = Uuid, Path, description = "The change"),
    ),
    responses(
        (status = 204, description = "Cancelled"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or change", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Files are being changed already, or it is over", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn cancel_change(
    State(state): State<AppState>,
    current: CurrentUser,
    axum::extract::Path(ids): axum::extract::Path<ChangeIds>,
) -> Result<StatusCode, Problem> {
    let (row, _) = owned(&state, &current, &ids).await?;
    let area = Some(ActivityArea::Settings);
    let note = Note::server(&current.actor, "change.cancel", area, row.id, &row.name);
    let cancelled =
        tokio::spawn(async move { changes::cancel(&state, row.id, ids.change, &note).await })
            .await
            .map_err(|e| Problem::internal(&e))??;
    if cancelled {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(conflict(
            "This change is over, or files are being changed already.",
        ))
    }
}
