//! Worlds of a Minecraft server, as `docs/api/game-tools.md` describes them.

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    account::ActivityArea,
    api::{JobKind, JobStarted},
};
use kurogane_db::{
    audit::{self, Note},
    servers::{self, ServerRow},
};
use kurogane_proto::v1::{self, file_request::Operation};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, conflict, files, node_offline, tools};
use crate::{
    AppState, Problem,
    auth::CurrentUser,
    extract::ApiJson,
    game::worlds::{self, BESIDE, OVERWORLD},
    hub::time_from_millis,
};

/// Directories at the top that are looked into, and dimensions of one world.
const MAX_DIRECTORIES: usize = 256;
const MAX_DIMENSIONS: usize = 64;
/// How deep in an archive its world may be.
const IMPORT_DEPTH: usize = 2;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_worlds))
        .routes(routes!(reset_world))
        .routes(routes!(import_world))
        .routes(routes!(use_world))
}

#[derive(Serialize, ToSchema)]
pub(super) struct Dimension {
    id: String,
    name: String,
    path: String,
    size_bytes: u64,
}

#[derive(Serialize, ToSchema)]
pub(super) struct World {
    path: String,
    name: String,
    /// The one that `level-name` names.
    current: bool,
    size_bytes: u64,
    #[serde(with = "time::serde::rfc3339")]
    saved_at: OffsetDateTime,
    version: Option<String>,
    dimensions: Vec<Dimension>,
}

/// A world as it lies on the disk.
struct Found {
    name: String,
    saved_at: i64,
    version: Option<String>,
    /// The world and the directories beside it that are its dimensions.
    roots: Vec<String>,
    /// By ID, with the directories that hold it. The first is the one that is shown.
    dimensions: Vec<(String, Vec<String>)>,
}

/// The names of the directories at the top that hold a `level.dat`, with that file.
async fn level_files(
    state: &AppState,
    server_id: Uuid,
) -> Result<Vec<(String, v1::FileContent)>, Problem> {
    let directories: Vec<_> = tools::list(state, server_id, "")
        .await?
        .into_iter()
        // What begins with a dot is nobody's world, an import under way among them.
        .filter(|entry| tools::is_directory(entry) && !entry.name.starts_with('.'))
        .take(MAX_DIRECTORIES)
        .map(|entry| entry.name)
        .collect();
    let level = |name: &str| format!("{name}/level.dat");
    let paths = directories.iter().map(|name| level(name)).collect();
    let mut files = tools::read(state, server_id, paths, tools::READ_BYTES, false).await?;
    Ok(directories
        .into_iter()
        .filter_map(|name| {
            let file = files.remove(&level(&name))?;
            Some((name, file))
        })
        .collect())
}

/// The dimensions that a world's own directory holds, in the layouts of 26.x and before.
async fn dimensions(
    state: &AppState,
    server_id: Uuid,
    world: &str,
) -> Result<Vec<(String, Vec<String>)>, Problem> {
    let entries = tools::list(state, server_id, world).await?;
    let has = |name: &str| {
        entries
            .iter()
            .any(|e| tools::is_directory(e) && e.name == name)
    };
    let mut found: Vec<(String, Vec<String>)> = Vec::new();
    let region: Vec<_> = ["region", "entities", "poi"]
        .into_iter()
        .filter(|name| has(name))
        .map(|name| format!("{world}/{name}"))
        .collect();
    if has("region") {
        found.push((OVERWORLD.into(), region));
    }
    for entry in &entries {
        let id = match entry.name.as_str() {
            "DIM-1" => BESIDE[0].1.to_owned(),
            "DIM1" => BESIDE[1].1.to_owned(),
            // Of older mods.
            name if name.starts_with("DIM") => name.to_owned(),
            _ => continue,
        };
        if tools::is_directory(entry) {
            found.push((id, vec![format!("{world}/{}", entry.name)]));
        }
    }
    if has("dimensions") {
        let base = format!("{world}/dimensions");
        let namespaces = tools::list(state, server_id, &base).await?;
        for namespace in namespaces
            .iter()
            .filter(|e| tools::is_directory(e))
            .take(16)
        {
            let base = format!("{base}/{}", namespace.name);
            for entry in tools::list(state, server_id, &base).await? {
                if tools::is_directory(&entry) && found.len() < MAX_DIMENSIONS {
                    let id = format!("{}:{}", namespace.name, entry.name);
                    found.retain(|(known, _)| *known != id);
                    found.push((id, vec![format!("{base}/{}", entry.name)]));
                }
            }
        }
    }
    Ok(found)
}

async fn find(state: &AppState, server_id: Uuid) -> Result<Vec<Found>, Problem> {
    let levels = level_files(state, server_id).await?;
    let names: Vec<_> = levels.iter().map(|(name, _)| name.clone()).collect();
    let mut found = Vec::new();
    for (name, level) in &levels {
        if worlds::beside(name, &names).is_some() {
            continue;
        }
        let mut world = Found {
            name: name.clone(),
            saved_at: level.modified_at_ms,
            version: worlds::version(&level.data),
            roots: vec![name.clone()],
            dimensions: dimensions(state, server_id, name).await?,
        };
        for (suffix, id, inner) in BESIDE {
            let other = format!("{name}{suffix}");
            if names.contains(&other) {
                world.dimensions.retain(|(known, _)| known != id);
                // Where Paper keeps one that has its own directory in the layout of before.
                world.roots.push(other.clone());
                let shown = if tools::list(state, server_id, &other)
                    .await?
                    .iter()
                    .any(|e| e.name == inner)
                {
                    format!("{other}/{inner}")
                } else {
                    other.clone()
                };
                world.dimensions.push((id.to_owned(), vec![shown]));
            }
        }
        found.push(world);
    }
    Ok(found)
}

/// Worlds and their dimensions.
#[utoipa::path(
    get,
    path = "/servers/{id}/worlds",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The worlds", body = Vec<World>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not a Minecraft Java server", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_worlds(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
) -> Result<Json<Vec<World>>, Problem> {
    let row = tools::minecraft(&state, &current, id, Permission::FilesRead).await?;
    let level = tools::level_name(&tools::properties(&state, row.id).await?);
    let found = find(&state, row.id).await?;
    let paths: Vec<_> = found
        .iter()
        .flat_map(|w| {
            let dimensions = w.dimensions.iter().flat_map(|d| d.1.iter());
            w.roots.iter().chain(dimensions)
        })
        .cloned()
        .collect();
    let sizes = tools::measure(&state, row.id, &paths).await?;
    let size = |paths: &[String]| -> u64 {
        paths
            .iter()
            .filter_map(|p| sizes.get(p))
            .fold(0, |sum, s| sum.saturating_add(s.size_bytes))
    };
    let worlds = found
        .into_iter()
        .map(|world| World {
            path: format!("/{}", world.name),
            current: world.name == level,
            size_bytes: size(&world.roots),
            saved_at: time_from_millis(world.saved_at),
            version: world.version,
            dimensions: world
                .dimensions
                .into_iter()
                .filter_map(|(id, paths)| {
                    Some(Dimension {
                        name: worlds::dimension_name(&id),
                        path: format!("/{}", paths.first()?),
                        size_bytes: size(&paths),
                        id,
                    })
                })
                .collect(),
            name: world.name,
        })
        .collect();
    Ok(Json(worlds))
}

fn invalid(field: &str, message: &str) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.to_owned(),
        message: message.to_owned(),
    }])
}

fn note(current: &CurrentUser, action: &'static str, row: &ServerRow, name: &str) -> Note {
    let area = Some(ActivityArea::Files);
    Note::server(&current.actor, action, area, row.id, &row.name).with("name", name)
}

async fn record(state: &AppState, row: &ServerRow, note: &Note) -> Result<(), Problem> {
    if !state.hub.is_online(row.node_id) {
        return Err(node_offline());
    }
    audit::add(&state.db, note).await?;
    Ok(())
}

#[derive(Deserialize, ToSchema)]
pub(super) struct ResetWorld {
    /// Of the world, as the list has it.
    path: String,
    /// The ID of one dimension of it. The whole world when left out.
    dimension: Option<String>,
    /// The world's name, to be sure.
    name: String,
}

/// Move a world or one of its dimensions to the trash.
#[utoipa::path(
    post,
    path = "/servers/{id}/worlds/reset",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = ResetWorld,
    responses(
        (status = 204, description = "It is in the trash"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The server is not off", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "No such world, or another name", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn reset_world(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<ResetWorld>,
) -> Result<StatusCode, Problem> {
    let row = tools::minecraft(&state, &current, id, Permission::FilesWrite).await?;
    let path = files::named_path("path", &request.path)?;
    tools::off(&row)?;
    tools::writable(&state, &row).await?;
    // Only what the list shows is ever removed.
    let world = find(&state, row.id)
        .await?
        .into_iter()
        .find(|world| world.name == path)
        .ok_or_else(|| invalid("path", "There is no such world."))?;
    if request.name != world.name {
        return Err(invalid("name", "This is not the world's name."));
    }
    let noted = note(&current, "world.reset", &row, &world.name);
    let (paths, noted) = match &request.dimension {
        Some(dimension) => {
            let (_, paths) = world
                .dimensions
                .into_iter()
                .find(|(id, _)| id == dimension)
                .ok_or_else(|| invalid("dimension", "The world has no such dimension."))?;
            // A dimension beside the world is a directory of its own.
            let paths = world
                .roots
                .iter()
                .skip(1)
                .find(|root| {
                    paths
                        .iter()
                        .all(|p| p == *root || p.starts_with(&format!("{root}/")))
                })
                .map_or(paths, |root| vec![root.clone()]);
            (paths, noted.with("dimension", dimension.as_str()))
        }
        None => (world.roots, noted),
    };
    record(&state, &row, &noted).await?;
    tools::remove(&state, row.id, paths, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub(super) struct UseWorld {
    name: String,
}

/// Play another world, by setting `level-name`.
#[utoipa::path(
    post,
    path = "/servers/{id}/worlds/use",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = UseWorld,
    responses(
        (status = 204, description = "Set"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The server is not off", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "No such world", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn use_world(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<UseWorld>,
) -> Result<StatusCode, Problem> {
    let row = tools::minecraft(&state, &current, id, Permission::FilesWrite).await?;
    tools::off(&row)?;
    tools::writable(&state, &row).await?;
    let levels = level_files(&state, row.id).await?;
    if !levels.iter().any(|(name, _)| *name == request.name) {
        return Err(invalid("name", "There is no such world."));
    }
    record(
        &state,
        &row,
        &note(&current, "world.use", &row, &request.name),
    )
    .await?;
    tools::set_property(&state, &current, &row, "level-name", &request.name).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub(super) struct ImportWorld {
    /// Of the uploaded archive.
    path: String,
    /// Of the new world.
    name: String,
}

/// Where an archive is unpacked until its world is found. The name of the job says after a
/// restart of the panel that it was an import, and the rest what the world is to be called.
fn staging(job_id: Uuid) -> String {
    format!(".import-{}-", job_id.simple())
}

/// Unpack an uploaded archive as a new world.
#[utoipa::path(
    post,
    path = "/servers/{id}/worlds/import",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = ImportWorld,
    responses(
        (status = 202, description = "The job has begun", body = JobStarted),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or archive", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict` or `file_exists`", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad path or name", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn import_world(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<ImportWorld>,
) -> Result<(StatusCode, Json<JobStarted>), Problem> {
    let row = tools::minecraft(&state, &current, id, Permission::FilesWrite).await?;
    let path = files::named_path("path", &request.path)?;
    let format = files::archive_format(&path)?;
    if !worlds::name_is_valid(&request.name) {
        return Err(invalid(
            "name",
            "Use 1 to 64 characters, without slashes and not beginning with a dot.",
        ));
    }
    let taken = |name: &str| {
        name == request.name
            || BESIDE
                .iter()
                .any(|b| name == format!("{}{}", request.name, b.0))
    };
    if tools::list(&state, row.id, "")
        .await?
        .iter()
        .any(|entry| taken(&entry.name))
    {
        return Err(Problem::new(
            ErrorCode::FileExists,
            "Something by that name exists.",
        ));
    }
    let noted = note(&current, "world.import", &row, &request.name);
    let job_id = Uuid::now_v7();
    let operation = Operation::Extract(v1::ExtractArchive {
        path,
        destination: format!("{}{}", staging(job_id), request.name),
        format: format.into(),
        folder: String::new(),
    });
    let user_id = current.caller.id();
    let kind = JobKind::Extract;
    files::archive(state, &row, user_id, (job_id, kind), operation, None, noted).await
}

/// The directory in what was unpacked that is a world, with those of its dimensions.
async fn world_in(
    state: &AppState,
    server_id: Uuid,
    staging: &str,
) -> Result<Vec<(String, &'static str)>, Problem> {
    let mut level = vec![staging.to_owned()];
    let mut worlds_found = Vec::new();
    for depth in 0..=IMPORT_DEPTH {
        let mut below = Vec::new();
        for directory in level.iter().take(MAX_DIRECTORIES) {
            let entries = tools::list(state, server_id, directory).await?;
            if entries
                .iter()
                .any(|e| tools::is_file(e) && e.name == "level.dat")
            {
                worlds_found.push(directory.clone());
            } else if depth < IMPORT_DEPTH {
                below.extend(
                    entries
                        .iter()
                        .filter(|e| tools::is_directory(e))
                        .map(|e| tools::join(directory, &e.name)),
                );
            }
        }
        level = below;
    }
    // Paper's directories beside a world are its dimensions, not worlds of their own.
    let mut out = Vec::new();
    for found in &worlds_found {
        if worlds::beside(found, &worlds_found).is_none() {
            out.push((found.clone(), ""));
        }
    }
    if let [(world, _)] = out.as_slice() {
        let world = world.clone();
        for (suffix, ..) in BESIDE {
            let other = format!("{world}{suffix}");
            if worlds_found.contains(&other) {
                out.push((other, suffix));
            }
        }
        Ok(out)
    } else if out.is_empty() {
        Err(conflict(
            "There is no world in the archive: no level.dat was found.",
        ))
    } else {
        Err(conflict(
            "There are several worlds in the archive. Pack one.",
        ))
    }
}

async fn place(
    state: &AppState,
    server_id: Uuid,
    staging: &str,
    name: &str,
) -> Result<(), Problem> {
    for (from, suffix) in world_in(state, server_id, staging).await? {
        let operation = Operation::Rename(v1::RenameFile {
            from,
            to: format!("{name}{suffix}"),
        });
        tools::ask(state, server_id, operation).await?;
    }
    Ok(())
}

/// The directory that an import unpacks into, and the name of its world. None for other jobs.
async fn staged(
    state: &AppState,
    server_id: Uuid,
    job_id: Uuid,
) -> Result<Option<(String, String)>, Problem> {
    let prefix = staging(job_id);
    Ok(tools::list(state, server_id, "")
        .await?
        .into_iter()
        .find_map(|entry| {
            let name = entry.name.strip_prefix(&prefix)?.to_owned();
            Some((entry.name, name))
        }))
}

/// Removes what an import unpacked. The archive is still there, so nothing is lost with it.
async fn discard(state: &AppState, server_id: Uuid, entry: String) {
    // A world that was at the top of the archive has taken the directory with it.
    if let Err(problem) = tools::remove(state, server_id, vec![entry], false).await {
        tracing::warn!(reason = %problem.detail, "could not remove what an import left");
    }
}

/// Removes what a job that was cut short unpacked, if it was an import.
pub(crate) async fn abandoned(state: &AppState, server_id: Uuid, job_id: Uuid) {
    match staged(state, server_id, job_id).await {
        Ok(Some((entry, _))) => discard(state, server_id, entry).await,
        Ok(None) => {}
        Err(problem) => tracing::warn!(reason = %problem.detail, "could not look for an import"),
    }
}

/// Finishes an extract job that has ended. What was unpacked for an import becomes its world,
/// or is removed. Other jobs are only stored.
pub(crate) async fn extracted(
    state: &AppState,
    server_id: Uuid,
    job_id: Uuid,
    error: Option<String>,
) -> anyhow::Result<()> {
    // A node may say more than once that a job ended.
    let Some(_held) = state.backups.hold(job_id) else {
        return Ok(());
    };
    if !servers::job(&state.db, job_id)
        .await?
        .is_some_and(|job| crate::backups::is_open(&job, server_id))
    {
        return Ok(());
    }
    let mut error = error;
    match staged(state, server_id, job_id).await {
        Ok(Some((entry, name))) => {
            if error.is_none()
                && worlds::name_is_valid(&name)
                && let Err(problem) = place(state, server_id, &entry, &name).await
            {
                error = Some(problem.detail);
            }
            discard(state, server_id, entry).await;
        }
        Ok(None) => {}
        // The job stays open, and the node names it again when it is back.
        Err(problem) if problem.code == ErrorCode::NodeOffline => return Ok(()),
        // Whether it was an import cannot be told, so it is not called done.
        Err(problem) => {
            error.get_or_insert(problem.detail);
        }
    }
    servers::finish_archive(&state.db, job_id, server_id, error.as_deref()).await?;
    state.hub.job_over(server_id, job_id);
    Ok(())
}
