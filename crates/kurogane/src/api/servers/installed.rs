//! Installing mods, plugins and modpacks, as `docs/api/content.md` describes it.

use std::{path::PathBuf, time::Duration};

use axum::{
    Json,
    body::Body,
    extract::{DefaultBodyLimit, Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    account::ActivityArea,
    changes::{Change, ChangeKind, ChangeStatus},
    content::{
        CurrentPack, InstallContent, InstallPack, InstallPlan, InstalledContent, InstalledItem,
        PackVersion, PatchContent, ReleaseChannel, Source, UpdateContent, UploadPack,
        WantedContent,
    },
    files::relative_path,
};
use kurogane_db::{
    audit::{self, Actor, Note},
    changes::{self as change_db, Wanted},
    installed::{self as db, ContentRow, PackRow},
    servers::ServerRow,
    startup,
};
use kurogane_proto::v1::{self, file_request::Operation};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use tokio::io::AsyncWriteExt;
use utoipa_axum::{router::OpenApiRouter, router::UtoipaMethodRouterExt, routes};
use uuid::Uuid;

use super::{
    Id, conflict, files,
    mods::{self, Software, gate, known, query, takes},
    node_offline, tools,
};
use crate::{
    AppState, Problem,
    auth::CurrentUser,
    changes::{self, New, Request, files::FileStep},
    content::{self, Fit, Kind},
    extract::ApiJson,
    installed::{
        self, Hint, Takes, name_of, on_disk,
        pack::{Asked, Origin, received},
        palworld,
    },
};

const TOOLS: [&str; 4] = ["mods", "plugins", "palworld", "rust"];
const PACKS: [&str; 1] = ["minecraft-java"];
/// The most one request names.
const MOST_ITEMS: usize = 20;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_content))
        .routes(routes!(plan_content))
        .routes(routes!(install_content))
        .routes(routes!(update_content))
        .routes(routes!(patch_content, delete_content))
        .routes(routes!(install_pack))
        .routes(routes!(upload_pack))
        .routes(routes!(current_pack))
        // As large as the file that is waited for, which is checked as it comes.
        .routes(routes!(bring_file).layer(DefaultBodyLimit::disable()))
}

fn invalid(field: &str, message: impl Into<String>) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.to_owned(),
        message: message.into(),
    }])
}

fn note(actor: &Actor, action: &'static str, row: &ServerRow) -> Note {
    Note::server(
        actor,
        action,
        Some(ActivityArea::Settings),
        row.id,
        &row.name,
    )
}

/// Refuses while a change, a job or a move holds the server, or without its node.
async fn ready(state: &AppState, row: &ServerRow) -> Result<(), Problem> {
    files::writable(state, row).await?;
    if state.hub.is_online(row.node_id) {
        Ok(())
    } else {
        Err(node_offline())
    }
}

fn file_name(row: &ContentRow) -> String {
    name_of(&row.path).to_owned()
}

/// The server, what it takes and what is in it.
async fn there(
    state: &AppState,
    current: &CurrentUser,
    id: Uuid,
    permission: Permission,
    given: &Software,
) -> Result<(ServerRow, Takes, Vec<ContentRow>), Problem> {
    let (row, ..) = gate(state, &current.caller, id, permission, &TOOLS).await?;
    let takes = takes(
        state,
        &row,
        given.loader.as_deref(),
        given.version.as_deref(),
    )
    .await?;
    let installed = installed::scan(state, &row, takes.kind, &[]).await?;
    Ok((row, takes, installed))
}

/// List the mods or plugins in the server's files.
#[utoipa::path(
    get,
    path = "/servers/{id}/content",
    tag = "content",
    params(("id" = Uuid, Path, description = "The server"), Software),
    responses(
        (status = 200, description = "What is there", body = InstalledContent),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or item, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The template takes none, or the server is being worked on", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node or a source could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_content(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    given: Result<Query<Software>, QueryRejection>,
) -> Result<Json<InstalledContent>, Problem> {
    let given = query(given)?;
    let (row, takes, installed) =
        there(&state, &current, id, Permission::FilesRead, &given).await?;
    Ok(Json(
        installed::shown(&state, &row, &takes, &installed).await?,
    ))
}

fn wanted(request: &InstallContent) -> Result<(), Problem> {
    if (1..=MOST_ITEMS).contains(&request.items.len()) {
        Ok(())
    } else {
        Err(invalid("items", "Name 1 to 20 things."))
    }
}

/// Say what installing would bring, without doing it.
#[utoipa::path(
    post,
    path = "/servers/{id}/content/plan",
    tag = "content",
    params(("id" = Uuid, Path, description = "The server"), Software),
    request_body = InstallContent,
    responses(
        (status = 200, description = "What installing would bring", body = InstallPlan),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or item, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The template takes none, or the server is being worked on", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node or a source could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn plan_content(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    given: Result<Query<Software>, QueryRejection>,
    ApiJson(request): ApiJson<InstallContent>,
) -> Result<Json<InstallPlan>, Problem> {
    wanted(&request)?;
    let given = query(given)?;
    let (row, takes, installed) =
        there(&state, &current, id, Permission::FilesRead, &given).await?;
    known(&takes)?;
    let resolved = installed::resolve(&state, &row, &takes, &installed, &request.items).await?;
    Ok(Json(InstallPlan {
        items: resolved.items.iter().map(|c| c.plan_item()).collect(),
        conflicts: resolved.conflicts,
        client_only: resolved.client_only.iter().map(|c| c.plan_item()).collect(),
    }))
}

fn counted(count: usize, kind: Kind) -> String {
    let what = match kind {
        Kind::Plugins | Kind::Rust => "plugin",
        _ => "mod",
    };
    let s = if count == 1 { "" } else { "s" };
    format!("Update {count} {what}{s}")
}

/// Opens the change that replaces what is there, in its own task so that a browser that gives
/// up cannot leave it half opened.
async fn replace(
    state: &AppState,
    row: &ServerRow,
    title: String,
    request: Request,
    by: Uuid,
    note: Note,
) -> Result<Change, Problem> {
    let (state, server_id) = (state.clone(), row.id);
    let kind = match request {
        Request::Pack(_) => ChangeKind::Modpack,
        _ => ChangeKind::Update,
    };
    tokio::spawn(async move {
        let new = New {
            server_id,
            kind,
            title: &title,
            notes: &[],
            request,
            created_by: Some(by),
        };
        changes::begin(&state, new, note).await
    })
    .await
    .map_err(|e| Problem::internal(&e))?
}

/// Install what was asked for and what it needs.
#[utoipa::path(
    post,
    path = "/servers/{id}/content/install",
    tag = "content",
    params(("id" = Uuid, Path, description = "The server"), Software),
    request_body = InstallContent,
    responses(
        (status = 202, description = "A change has begun", body = Change),
        (status = 200, description = "What was added, when nothing had to be replaced", body = Vec<InstalledItem>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or item, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The template takes none, or the server is being worked on", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node or a source could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn install_content(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    given: Result<Query<Software>, QueryRejection>,
    ApiJson(request): ApiJson<InstallContent>,
) -> Result<Response, Problem> {
    wanted(&request)?;
    let given = query(given)?;
    let (row, takes, installed) =
        there(&state, &current, id, Permission::ModsInstall, &given).await?;
    known(&takes)?;
    ready(&state, &row).await?;
    let resolved = installed::resolve(&state, &row, &takes, &installed, &request.items).await?;
    if resolved.items.is_empty() {
        return Ok(Json(Vec::<InstalledItem>::new()).into_response());
    }
    let names: Vec<String> = resolved
        .items
        .iter()
        .filter_map(|c| c.version.info.file_name.clone())
        .collect();
    let note = note(&current.actor, "content.install", &row).with("names", names);
    if resolved.items.iter().any(|c| c.replaces.is_some()) {
        let items = resolved
            .items
            .iter()
            .map(|c| WantedContent {
                source: c.version.info.source,
                project_id: c.version.info.project_id.clone(),
                version_id: Some(c.version.info.id.clone()),
            })
            .collect();
        let replaced = resolved
            .items
            .iter()
            .filter(|c| c.replaces.is_some())
            .count();
        let request = Request::Content {
            items,
            loader: given.loader,
            version: given.version,
        };
        let title = counted(replaced, takes.kind);
        let by = current.caller.id();
        let change = replace(&state, &row, title, request, by, note).await?;
        return Ok((StatusCode::ACCEPTED, Json(change)).into_response());
    }
    // In its own task, so that it is finished or undone whatever the browser does.
    let added = tokio::spawn(async move {
        let spool = changes::Scratch::new(&state);
        add(&state, &row, &takes, &resolved.items, spool.path(), note).await
    })
    .await
    .map_err(|e| Problem::internal(&e))??;
    Ok(Json(added).into_response())
}

/// Puts new files in place, which needs no change: nothing that is there is touched.
async fn add(
    state: &AppState,
    row: &ServerRow,
    takes: &Takes,
    items: &[installed::Chosen],
    spool: &std::path::Path,
    note: Note,
) -> Result<Vec<InstalledItem>, Problem> {
    let (plan, hints) = installed::steps(state, row, takes, items, spool).await?;
    audit::add(&state.db, &note).await?;
    if let Err(problem) = put(state, row, &plan.files, spool).await {
        // What came before the one that failed goes again.
        let paths: Vec<String> = plan
            .files
            .iter()
            .filter_map(|step| match step {
                FileStep::Download(wanted) => Some(wanted.path.clone()),
                // `mods.txt` was there before.
                FileStep::Upload { path, .. } if path != palworld::MODS_TXT => Some(path.clone()),
                _ => None,
            })
            .collect();
        if !paths.is_empty()
            && let Err(error) = tools::remove(state, row.id, paths, false).await
        {
            tracing::warn!(server_id = %row.id, error = %error.detail, "could not remove files");
        }
        return Err(problem);
    }
    let rows = installed::scan(state, row, takes.kind, &hints).await?;
    let shown = installed::shown(state, row, takes, &rows).await?;
    Ok(shown
        .items
        .into_iter()
        .filter(|item| hints.iter().any(|h: &Hint| h.path == item.path))
        .collect())
}

async fn put(
    state: &AppState,
    row: &ServerRow,
    steps: &[FileStep],
    spool: &std::path::Path,
) -> Result<(), Problem> {
    for step in steps {
        match step {
            FileStep::Download(wanted) => {
                changes::download(state, row.id, None, wanted).await?;
            }
            FileStep::Upload { name, path } => {
                changes::send_file(state, row.id, None, path, &spool.join(name)).await?;
            }
            // Only replacing removes, and that is a change.
            _ => return Err(Problem::internal(&"a new install with other steps")),
        }
    }
    Ok(())
}

/// Update what has a newer version.
#[utoipa::path(
    post,
    path = "/servers/{id}/content/update",
    tag = "content",
    params(("id" = Uuid, Path, description = "The server"), Software),
    request_body = UpdateContent,
    responses(
        (status = 202, description = "A change has begun", body = Change),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or item, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The template takes none, or the server is being worked on", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node or a source could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_content(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    given: Result<Query<Software>, QueryRejection>,
    ApiJson(request): ApiJson<UpdateContent>,
) -> Result<(StatusCode, Json<Change>), Problem> {
    let given = query(given)?;
    let (row, takes, installed) =
        there(&state, &current, id, Permission::ModsInstall, &given).await?;
    known(&takes)?;
    ready(&state, &row).await?;
    let chosen: Vec<ContentRow> = installed
        .into_iter()
        .filter(|item| !item.pinned)
        .filter(|item| {
            request
                .ids
                .as_ref()
                .is_none_or(|ids| ids.contains(&item.id))
        })
        .collect();
    let details = installed::details(&state, &takes, &chosen).await;
    let mut items = Vec::new();
    let mut names = Vec::new();
    for item in &chosen {
        // What may have been changed by hand is replaced only when it is named.
        if request.ids.is_none() && details.edited.contains(&item.id) {
            continue;
        }
        if let Some(update) = details.updates.get(&item.id) {
            items.push(WantedContent {
                source: update.source,
                project_id: update.project_id.clone(),
                version_id: Some(update.id.clone()),
            });
            names.push(file_name(item));
        }
    }
    if items.is_empty() {
        // Not knowing is not the same as being up to date.
        if let Some(found) = details.problems.first() {
            return Err(Problem::new(ErrorCode::Unavailable, found.problem.clone()));
        }
        return Err(conflict("There is nothing to update."));
    }
    let title = counted(items.len(), takes.kind);
    let note = note(&current.actor, "content.update", &row).with("names", names);
    let request = Request::Content {
        items,
        loader: given.loader,
        version: given.version,
    };
    let change = replace(&state, &row, title, request, current.caller.id(), note).await?;
    Ok((StatusCode::ACCEPTED, Json(change)))
}

async fn item_of(
    state: &AppState,
    current: &CurrentUser,
    (id, item): (Uuid, Uuid),
    given: &Software,
) -> Result<(ServerRow, Takes, ContentRow), Problem> {
    let (row, takes, installed) = there(state, current, id, Permission::ModsInstall, given).await?;
    let found = installed
        .into_iter()
        .find(|row| row.id == item)
        .ok_or_else(Problem::not_found)?;
    Ok((row, takes, found))
}

/// Turn one on or off, or pin it.
#[utoipa::path(
    patch,
    path = "/servers/{id}/content/{item}",
    tag = "content",
    params(("id" = Uuid, Path, description = "The server"), ("item" = Uuid, Path, description = "The item")),
    request_body = PatchContent,
    responses(
        (status = 200, description = "The item", body = InstalledItem),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or item, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The template takes none, or the server is being worked on", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node or a source could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn patch_content(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(ids): Path<(Uuid, Uuid)>,
    ApiJson(request): ApiJson<PatchContent>,
) -> Result<Json<InstalledItem>, Problem> {
    let given = Software::default();
    let (row, takes, item) = item_of(&state, &current, ids, &given).await?;
    let enabled = request.enabled.unwrap_or(item.enabled);
    let pinned = request.pinned.unwrap_or(item.pinned);
    let turned = enabled != item.enabled;
    let mut notes = Vec::new();
    if turned {
        ready(&state, &row).await?;
        if takes.kind == Kind::Palworld {
            palworld::set_enabled(&state, &row, &item, enabled).await?;
        } else {
            let operation = Operation::Rename(v1::RenameFile {
                from: on_disk(&item.path, item.enabled),
                to: on_disk(&item.path, enabled),
            });
            tools::ask(&state, row.id, operation).await?;
        }
        let action = if enabled {
            "content.enable"
        } else {
            "content.disable"
        };
        notes.push(note(&current.actor, action, &row).with("names", vec![file_name(&item)]));
    }
    db::set(&state.db, item.id, enabled, pinned, &notes).await?;
    let rows = db::list(&state.db, row.id).await?;
    installed::shown(&state, &row, &takes, &rows)
        .await?
        .items
        .into_iter()
        .find(|shown| shown.id == item.id)
        .map(Json)
        .ok_or_else(Problem::not_found)
}

/// Remove one.
#[utoipa::path(
    delete,
    path = "/servers/{id}/content/{item}",
    tag = "content",
    params(("id" = Uuid, Path, description = "The server"), ("item" = Uuid, Path, description = "The item")),
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or item, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The template takes none, or the server is being worked on", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node or a source could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_content(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(ids): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, Problem> {
    let given = Software::default();
    let (row, takes, item) = item_of(&state, &current, ids, &given).await?;
    ready(&state, &row).await?;
    if takes.kind == Kind::Palworld {
        palworld::remove(&state, &row, &item).await?;
    } else {
        let path = on_disk(&item.path, item.enabled);
        tools::remove(&state, row.id, vec![path], false).await?;
    }
    let note = note(&current.actor, "content.remove", &row).with("names", vec![file_name(&item)]);
    db::remove(&state.db, &[item.id], Some(&note)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 422 unless the EULA is accepted, now or before.
async fn eula(state: &AppState, row: &ServerRow, accepted: bool) -> Result<(), Problem> {
    let before = startup::read(&state.db, row.id)
        .await?
        .ok_or_else(Problem::not_found)?
        .variables
        .get("EULA")
        .is_some_and(|value| value == "true");
    if accepted || before {
        Ok(())
    } else {
        Err(invalid(
            "accept_eula",
            "Accept the Minecraft EULA to go on.",
        ))
    }
}

async fn begin_pack(
    state: &AppState,
    current: &CurrentUser,
    row: &ServerRow,
    asked: Asked,
    (name, version): (String, String),
) -> Result<(StatusCode, Json<Change>), Problem> {
    let note = note(&current.actor, "modpack.install", row)
        .with("name", name)
        .with("version", version);
    let request = Request::Pack(Box::new(asked));
    // Named properly once the pack has been read.
    let title = "Modpack".to_owned();
    let change = replace(state, row, title, request, current.caller.id(), note).await?;
    Ok((StatusCode::ACCEPTED, Json(change)))
}

async fn previous(state: &AppState, row: &ServerRow) -> Result<Option<PackRow>, Problem> {
    Ok(db::pack(&state.db, row.id).await?.map(|(pack, _)| pack))
}

/// Install a modpack from a source, as a change.
#[utoipa::path(
    post,
    path = "/servers/{id}/modpacks",
    tag = "content",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = InstallPack,
    responses(
        (status = 202, description = "A change has begun", body = Change),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or item, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The template takes none, or the server is being worked on", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node or a source could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn install_pack(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<InstallPack>,
) -> Result<(StatusCode, Json<Change>), Problem> {
    let (row, ..) = gate(&state, &current.caller, id, Permission::ModsInstall, &PACKS).await?;
    ready(&state, &row).await?;
    eula(&state, &row, request.accept_eula).await?;
    let source = request.source;
    if !Kind::Modpacks.sources().contains(&source) {
        return Err(invalid("source", "This source has no modpacks."));
    }
    let session = content::open(&state, source).await?;
    let failed = |fault: content::Fault| fault.problem(source);
    let version = session
        .version(&request.project_id, &request.version_id)
        .await
        .map_err(failed)?;
    // CurseForge's names are not stored.
    let named = if source == Source::Curseforge {
        (
            format!("CurseForge project {}", request.project_id),
            request.version_id.clone(),
        )
    } else {
        let project = session
            .project(Kind::Modpacks, &request.project_id)
            .await
            .map_err(failed)?;
        (project.title, version.info.name)
    };
    let asked = Asked {
        origin: Origin::Source {
            source,
            project_id: request.project_id,
            version_id: request.version_id,
        },
        new_world: request.new_world,
        accept_eula: request.accept_eula,
        previous: previous(&state, &row).await?,
    };
    begin_pack(&state, &current, &row, asked, named).await
}

/// Install a modpack that is in the server's files, as a change.
#[utoipa::path(
    post,
    path = "/servers/{id}/modpacks/upload",
    tag = "content",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = UploadPack,
    responses(
        (status = 202, description = "A change has begun", body = Change),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or item, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The template takes none, or the server is being worked on", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node or a source could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn upload_pack(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<UploadPack>,
) -> Result<(StatusCode, Json<Change>), Problem> {
    let (row, ..) = gate(&state, &current.caller, id, Permission::ModsInstall, &PACKS).await?;
    ready(&state, &row).await?;
    eula(&state, &row, request.accept_eula).await?;
    let path = relative_path(&request.path)
        .map_err(|_| invalid("path", "That is not a path in the server's files."))?;
    let lower = path.to_ascii_lowercase();
    if !(lower.ends_with(".mrpack") || lower.ends_with(".zip")) {
        return Err(invalid("path", "Give a .mrpack or a CurseForge .zip."));
    }
    if tools::measure(&state, row.id, std::slice::from_ref(&path))
        .await?
        .is_empty()
    {
        return Err(invalid("path", "There is no such file."));
    }
    let named = (name_of(&path).to_owned(), String::new());
    let asked = Asked {
        origin: Origin::Upload { path },
        new_world: request.new_world,
        accept_eula: request.accept_eula,
        previous: previous(&state, &row).await?,
    };
    begin_pack(&state, &current, &row, asked, named).await
}

/// The newest release of the pack's project that came out after what is installed.
async fn pack_update(state: &AppState, pack: &PackRow) -> Option<PackVersion> {
    let source = Source::parse(pack.source.as_deref()?)?;
    let (project, version) = (pack.project_id.as_deref()?, pack.version_id.as_deref()?);
    let session = content::open(state, source).await.ok()?;
    let fit = Fit {
        kind: Kind::Modpacks,
        loader: None,
        game_version: None,
    };
    let versions = session.versions(project, &fit).await.ok()?;
    let current = match versions.iter().find(|v| v.info.id == version) {
        Some(found) => found.info.published_at,
        None => {
            session
                .version(project, version)
                .await
                .ok()?
                .info
                .published_at
        }
    }?;
    versions
        .iter()
        .filter(|v| v.info.channel == ReleaseChannel::Release && v.info.id != version)
        .filter(|v| v.info.published_at.is_some_and(|at| at > current))
        .max_by_key(|v| v.info.published_at)
        .map(mods::pack_version)
}

/// Read what pack the server has.
#[utoipa::path(
    get,
    path = "/servers/{id}/modpacks/current",
    tag = "content",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The pack, or null", body = Option<CurrentPack>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or item, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The template takes none, or the server is being worked on", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node or a source could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn current_pack(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
) -> Result<Json<Option<CurrentPack>>, Problem> {
    let (row, ..) = gate(&state, &current.caller, id, Permission::FilesRead, &PACKS).await?;
    let Some((pack, installed_at)) = db::pack(&state.db, row.id).await? else {
        return Ok(Json(None));
    };
    Ok(Json(Some(CurrentPack {
        source: pack.source.as_deref().and_then(Source::parse),
        update: pack_update(&state, &pack).await,
        changed_files: installed::pack::changed_files(&state, row.id, &pack).await?,
        project_id: pack.project_id,
        version_id: pack.version_id,
        name: pack.name,
        version_name: pack.version_name,
        installed_at,
    })))
}

#[derive(Deserialize)]
struct NameQuery {
    name: String,
}

/// The files a change waits for. 409 unless it does.
async fn waiting(state: &AppState, server_id: Uuid, id: Uuid) -> Result<Vec<Wanted>, Problem> {
    let change = change_db::find(&state.db, id)
        .await?
        .filter(|change| change.server_id == server_id)
        .ok_or_else(Problem::not_found)?;
    if change.shown.status != ChangeStatus::WaitingForFiles {
        return Err(conflict("This change is not waiting for files."));
    }
    changes::wanted(state, id).await
}

/// What the file that is brought under `name` has to be, asked of CurseForge.
struct Expected {
    file: u64,
    sha1: String,
    size_bytes: u64,
}

async fn expected(state: &AppState, files: &[Wanted], name: &str) -> Result<Expected, Problem> {
    let ids: Vec<u64> = files.iter().map(|w| w.file).collect();
    let versions = content::curseforge_named(state, &ids).await?;
    // A name that two of them share goes to the one still missing.
    let missing = files.iter().filter(|w| !w.received);
    missing
        .chain(files.iter().filter(|w| w.received))
        .find_map(|wanted| {
            let id = wanted.file.to_string();
            let file = versions.iter().find(|v| v.info.id == id)?.file.as_ref()?;
            // Also under the name that was shown while CurseForge could not be asked.
            if file.name != name && wanted.unnamed().name != name {
                return None;
            }
            let sha1 = file.hashes.iter().find_map(|hash| match hash {
                content::Hash::Sha1(hex) => Some(hex.to_ascii_lowercase()),
                _ => None,
            })?;
            Some(Expected {
                file: wanted.file,
                sha1,
                size_bytes: file.size_bytes,
            })
        })
        .ok_or_else(|| invalid("name", "No such file is waited for."))
}

fn wrong() -> Problem {
    invalid(
        "name",
        "This is not the file that was asked for: its hash differs.",
    )
}

/// An upload that sends nothing for this long is given up.
const SILENT: Duration = Duration::from_secs(60);

/// The one upload of a file that a change waits for. However it ends, also when the connection
/// drops, its partial file goes with it.
struct Upload {
    state: AppState,
    key: (Uuid, u64),
    part: PathBuf,
}

impl Upload {
    fn begin(
        state: &AppState,
        change: Uuid,
        file: u64,
        at: &std::path::Path,
    ) -> Result<Self, Problem> {
        if !changes::held(&state.changes.uploading).insert((change, file)) {
            return Err(conflict("This file is being uploaded already."));
        }
        Ok(Self {
            state: state.clone(),
            key: (change, file),
            // Beside its place, so that only a whole and right one is ever there.
            part: at.with_extension("part"),
        })
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        // Gone already when it was renamed into its place.
        let _ = std::fs::remove_file(&self.part);
        changes::held(&self.state.changes.uploading).remove(&self.key);
    }
}

/// Writes the body to `part`, and says whether it is the file.
async fn save(body: Body, part: &std::path::Path, wanted: &Expected) -> Result<(), Problem> {
    let disk = |e: std::io::Error| Problem::internal(&anyhow::Error::new(e));
    let mut file = tokio::fs::File::create(part).await.map_err(disk)?;
    let mut pieces = body.into_data_stream();
    let mut hash = Sha1::new();
    let mut size = 0u64;
    let broken = || Problem::new(ErrorCode::BadRequest, "The file did not arrive whole.");
    while let Some(piece) = tokio::time::timeout(SILENT, pieces.next())
        .await
        .map_err(|_| broken())?
    {
        let piece = piece.map_err(|_| broken())?;
        size += piece.len() as u64;
        if size > wanted.size_bytes {
            return Err(wrong());
        }
        hash.update(&piece);
        file.write_all(&piece).await.map_err(disk)?;
    }
    file.flush().await.map_err(disk)?;
    if installed::hex(&hash.finalize()) == wanted.sha1 {
        Ok(())
    } else {
        Err(wrong())
    }
}

/// Upload a file that a pack's author does not let others download. The change goes on once
/// all are there.
#[utoipa::path(
    put,
    path = "/servers/{id}/changes/{change}/files",
    tag = "content",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("change" = Uuid, Path, description = "The change"),
        ("name" = String, Query, description = "The file's name, as `blocked` has it"),
    ),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses(
        (status = 200, description = "The change", body = Change),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or item, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The template takes none, or the server is being worked on", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node or a source could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn bring_file(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((id, change)): Path<(Uuid, Uuid)>,
    given: Result<Query<NameQuery>, QueryRejection>,
    body: Body,
) -> Result<Json<Change>, Problem> {
    let (row, ..) = gate(&state, &current.caller, id, Permission::ModsInstall, &PACKS).await?;
    let name = query(given)?.name;
    let files = waiting(&state, row.id, change).await?;
    let wanted = expected(&state, &files, &name).await?;
    let at = received(&changes::spool(&state, change), wanted.file);
    let upload = Upload::begin(&state, change, wanted.file, &at)?;
    save(body, &upload.part, &wanted).await?;

    let _turn = state.changes.receiving.lock().await;
    let mut all = waiting(&state, row.id, change).await?;
    std::fs::rename(&upload.part, &at).map_err(|e| Problem::internal(&anyhow::Error::new(e)))?;
    for file in &mut all {
        file.received |= file.file == wanted.file;
    }
    let stored = serde_json::to_value(&all).map_err(|e| Problem::internal(&e))?;
    let mut updated = change_db::wait_for_files(&state.db, change, &stored)
        .await?
        .ok_or_else(|| conflict("This change is over."))?;
    installed::pack::name_blocked(&state, &mut updated).await;
    state.hub.publish(
        row.id,
        kurogane_core::api::SocketMessage::Change {
            change: updated.clone(),
        },
    );
    if all.iter().all(|file| file.received) && changes::go_on(&state, change).await? {
        updated.status = ChangeStatus::Preparing;
        updated.blocked = None;
    }
    Ok(Json(updated))
}

#[cfg(test)]
mod tests {
    use std::{convert::Infallible, time::Duration};

    use axum::body::{Body, Bytes};

    use super::{Expected, save};

    #[tokio::test(start_paused = true)]
    async fn an_upload_that_sends_nothing_is_given_up() {
        let dir = tempfile::tempdir().expect("a directory");
        let silent = futures_util::stream::pending::<Result<Bytes, Infallible>>();
        let wanted = Expected {
            file: 1,
            sha1: String::new(),
            size_bytes: 1,
        };
        let at = dir.path().join("1.part");
        let saving = save(Body::from_stream(silent), &at, &wanted);
        let ended = tokio::time::timeout(Duration::from_secs(600), saving).await;
        assert!(ended.expect("given up").is_err());
    }
}
