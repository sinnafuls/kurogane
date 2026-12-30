//! Listing and changing a server's files, and archive jobs. Behaviour is specified in
//! `docs/api/files.md`.

use axum::{
    Json,
    extract::{DefaultBodyLimit, Query, State, rejection::QueryRejection},
    http::StatusCode,
};
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    account::ActivityArea,
    api::{JobKind, JobStarted},
    files::{
        CompressFiles, CreateDirectory, DeleteFiles, Directory, ExtractArchive, FileEntry,
        FileKind, RenameFile, relative_path,
    },
    lifecycle::State as Lifecycle,
};
use kurogane_db::{
    audit::{self, Actor, Note},
    servers::{self, Desired, ServerRow},
};
use kurogane_proto::v1::{self, FileOutcome, file_request::Operation};
use serde::Deserialize;
use utoipa_axum::{router::OpenApiRouter, router::UtoipaMethodRouterExt, routes};
use uuid::Uuid;

use super::{Id, conflict, load_for, node_offline};
use crate::{
    AppState, Problem,
    auth::CurrentUser,
    extract::ApiJson,
    hub::{CommandError, time_from_millis},
    supervisor,
};

const MAX_PATHS: usize = 1000;
const MAX_ENTRIES: usize = 10_000;
/// A name of 255 bytes, each of which may have been replaced by three.
const MAX_SHOWN_NAME_BYTES: usize = 3 * 255;
/// Room for a long list of paths, and little enough that the node takes it in one message.
const PATH_LIST_BYTES: usize = 1024 * 1024;

pub(super) fn router() -> OpenApiRouter<AppState> {
    let many_paths = DefaultBodyLimit::max(PATH_LIST_BYTES);
    OpenApiRouter::new()
        .routes(routes!(list_files))
        .routes(routes!(create_directory))
        .routes(routes!(rename_file))
        .routes(routes!(delete_files).layer(many_paths))
        .routes(routes!(compress_files).layer(many_paths))
        .routes(routes!(extract_archive))
}

#[derive(Deserialize)]
pub(super) struct PathQuery {
    pub(super) path: Option<String>,
}

pub(super) fn query_path(
    query: Result<Query<PathQuery>, QueryRejection>,
) -> Result<Option<String>, Problem> {
    let Query(query) = query.map_err(|_| {
        Problem::new(
            ErrorCode::BadRequest,
            "The query is not in the expected format.",
        )
    })?;
    Ok(query.path)
}

pub(super) fn invalid(field: &str, message: impl Into<String>) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.to_owned(),
        message: message.into(),
    }])
}

/// The path relative to the server's directory, which is the empty string.
pub(super) fn any_path(field: &str, path: &str) -> Result<String, Problem> {
    relative_path(path).map_err(|error| invalid(field, error.to_string()))
}

/// As [`any_path`], for something in the directory and not the directory itself.
pub(super) fn named_path(field: &str, path: &str) -> Result<String, Problem> {
    let path = any_path(field, path)?;
    if path.is_empty() {
        Err(invalid(field, "This is the server's own directory."))
    } else {
        Ok(path)
    }
}

fn path_list(paths: &[String]) -> Result<Vec<String>, Problem> {
    if paths.is_empty() || paths.len() > MAX_PATHS {
        return Err(invalid("paths", "Name between 1 and 1000 paths."));
    }
    paths.iter().map(|path| named_path("paths", path)).collect()
}

/// What a node's answer means to the person who asked. Its own words go to the log only.
pub(super) fn outcome(outcome: i32, detail: &str) -> Result<(), Problem> {
    let outcome = FileOutcome::try_from(outcome).unwrap_or(FileOutcome::Unspecified);
    let (code, say) = match outcome {
        FileOutcome::Ok => return Ok(()),
        FileOutcome::NotFound => (ErrorCode::NotFound, "There is no such file or directory."),
        FileOutcome::Exists => (ErrorCode::FileExists, "Something by that name exists."),
        FileOutcome::Changed => (ErrorCode::FileChanged, "The file has changed since."),
        FileOutcome::WrongKind => (
            ErrorCode::Conflict,
            "That cannot be done with this kind of file.",
        ),
        FileOutcome::DiskFull => (ErrorCode::DiskFull, "The server's disk is full."),
        FileOutcome::Busy => (
            ErrorCode::Conflict,
            "Other work on this server is under way.",
        ),
        FileOutcome::UnknownServer => (
            ErrorCode::Conflict,
            "The node does not hold this server yet.",
        ),
        // Everything is checked before it is sent, so this is a fault of the panel.
        FileOutcome::Invalid => {
            let cause = format!(
                "a node found a request invalid: {}",
                supervisor::clean(detail)
            );
            return Err(Problem::internal(&cause));
        }
        FileOutcome::Failed | FileOutcome::Unspecified => {
            tracing::warn!(detail = %supervisor::clean(detail), "a node could not do file work");
            (ErrorCode::Unavailable, "The node could not do that.")
        }
    };
    Err(Problem::new(code, say))
}

pub(super) fn unanswered(error: CommandError) -> Problem {
    match error {
        CommandError::NoAnswer => Problem::new(
            ErrorCode::NodeOffline,
            "The node did not answer in time. A change may still happen.",
        ),
        CommandError::TooMany => {
            let mut problem = Problem::rate_limited(1);
            problem.detail = "The node has too much file work waiting. Try again.".into();
            problem
        }
        CommandError::NotConnected | CommandError::Refused { .. } => node_offline(),
    }
}

/// The names kept of one request's paths.
const NOTED_PATHS: usize = 20;

pub(super) fn note(actor: &Actor, action: &'static str, row: &ServerRow) -> Note {
    let area = Some(ActivityArea::Files);
    Note::server(actor, action, area, row.id, &row.name)
}

/// The paths as the API writes them: the first few, and how many there were.
fn with_paths(note: Note, paths: &[String]) -> Note {
    let kept: Vec<_> = paths
        .iter()
        .take(NOTED_PATHS)
        .map(|path| format!("/{path}"))
        .collect();
    note.with("paths", kept).with("count", paths.len())
}

/// Records what the node is about to be asked to do. Nothing is recorded for a node that
/// cannot be asked.
pub(super) async fn record(state: &AppState, row: &ServerRow, note: &Note) -> Result<(), Problem> {
    if !state.hub.is_online(row.node_id) {
        return Err(node_offline());
    }
    audit::add(&state.db, note).await?;
    Ok(())
}

/// The server, if the caller may do `permission` with its files.
pub(super) async fn server(
    state: &AppState,
    current: &CurrentUser,
    id: Uuid,
    permission: Permission,
) -> Result<ServerRow, Problem> {
    Ok(load_for(state, &current.caller, id, permission).await?.0)
}

/// Files can be read but not changed while the server is installed or deleted.
pub(super) async fn writable(state: &AppState, row: &ServerRow) -> Result<(), Problem> {
    if row.desired == Desired::Deleted
        || row.state == Lifecycle::Installing
        || servers::open_job(&state.db, row.id).await?.is_some()
        || kurogane_db::changes::open(&state.db, row.id)
            .await?
            .is_some()
    {
        return Err(conflict(
            "Files cannot be changed while the server is being installed, changed or deleted.",
        ));
    }
    Ok(())
}

/// What to tell the person when the node finds a request invalid that the panel could not:
/// whether a link leads a directory into itself is for the node to see.
type Refusal = Option<(&'static str, &'static str)>;

fn judge(answer: &v1::FileResponse, refusal: Refusal) -> Result<(), Problem> {
    match refusal {
        Some((field, message)) if answer.outcome == i32::from(FileOutcome::Invalid) => {
            Err(invalid(field, message))
        }
        _ => outcome(answer.outcome, &answer.detail),
    }
}

pub(super) async fn ask(
    state: &AppState,
    server_id: Uuid,
    operation: Operation,
    refusal: Refusal,
) -> Result<(), Problem> {
    let answer = state
        .hub
        .file(server_id, operation)
        .await
        .map_err(unanswered)?;
    judge(&answer, refusal)
}

const INTO_ITSELF: (&str, &str) = ("to", "A directory cannot be moved into itself.");
const PACKED_ITSELF: (&str, &str) = (
    "destination",
    "Put the archive outside what is being packed.",
);

pub(super) fn kind_of(kind: i32) -> Option<FileKind> {
    Some(match v1::FileKind::try_from(kind).ok()? {
        v1::FileKind::Unspecified => return None,
        v1::FileKind::File => FileKind::File,
        v1::FileKind::Directory => FileKind::Directory,
        v1::FileKind::Symlink => FileKind::Symlink,
        v1::FileKind::Other => FileKind::Other,
    })
}

/// `None` for what no directory can hold.
fn entry(sent: v1::FileEntry) -> Option<FileEntry> {
    let name = sent.name;
    if name.is_empty()
        || name.len() > MAX_SHOWN_NAME_BYTES
        || matches!(name.as_str(), "." | "..")
        || name.contains(['/', '\0'])
    {
        return None;
    }
    let kind = kind_of(sent.kind).unwrap_or(FileKind::Other);
    Some(FileEntry {
        name,
        target_kind: kind_of(sent.target_kind)
            .filter(|target| kind == FileKind::Symlink && *target != FileKind::Symlink),
        size_bytes: if kind == FileKind::File {
            i64::try_from(sent.size_bytes).unwrap_or(i64::MAX)
        } else {
            0
        },
        kind,
        modified_at: time_from_millis(sent.modified_at_ms),
    })
}

/// List a directory.
#[utoipa::path(
    get,
    path = "/servers/{id}/files",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server"), ("path" = Option<String>, Query, description = "The directory; `/` when left out")),
    responses(
        (status = 200, description = "What is in the directory", body = Directory),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or directory", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "It is not a directory", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad path", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "The node has too much file work waiting", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_files(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    query: Result<Query<PathQuery>, QueryRejection>,
) -> Result<Json<Directory>, Problem> {
    let row = server(&state, &current, id, Permission::FilesRead).await?;
    let path = query_path(query)?;
    let path = any_path("path", path.as_deref().unwrap_or("/"))?;
    let operation = Operation::List(v1::ListDirectory { path: path.clone() });
    let answer = state
        .hub
        .file(row.id, operation)
        .await
        .map_err(unanswered)?;
    outcome(answer.outcome, &answer.detail)?;
    let truncated = answer.truncated || answer.entries.len() > MAX_ENTRIES;
    Ok(Json(Directory {
        path: format!("/{path}"),
        entries: answer
            .entries
            .into_iter()
            .take(MAX_ENTRIES)
            .filter_map(entry)
            .collect(),
        truncated,
    }))
}

/// Make a directory. Its parent must exist.
#[utoipa::path(
    post,
    path = "/servers/{id}/files/directories",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = CreateDirectory,
    responses(
        (status = 204, description = "Made"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or parent directory", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict` or `file_exists`", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad path", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "The node has too much file work waiting", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
        (status = 507, description = "The disk is full", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create_directory(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<CreateDirectory>,
) -> Result<StatusCode, Problem> {
    let row = server(&state, &current, id, Permission::FilesWrite).await?;
    let path = named_path("path", &request.path)?;
    writable(&state, &row).await?;
    let noted = note(&current.actor, "files.create_directory", &row);
    record(
        &state,
        &row,
        &with_paths(noted, std::slice::from_ref(&path)),
    )
    .await?;
    let operation = Operation::CreateDirectory(v1::CreateDirectory { path });
    ask(&state, row.id, operation, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Rename or move. Never replaces anything.
#[utoipa::path(
    post,
    path = "/servers/{id}/files/rename",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = RenameFile,
    responses(
        (status = 204, description = "Renamed"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, file or new parent directory", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict` or `file_exists`", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad path", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "The node has too much file work waiting", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn rename_file(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<RenameFile>,
) -> Result<StatusCode, Problem> {
    let row = server(&state, &current, id, Permission::FilesWrite).await?;
    let from = named_path("from", &request.from)?;
    let to = named_path("to", &request.to)?;
    if inside(&to, &from) {
        return Err(invalid(INTO_ITSELF.0, INTO_ITSELF.1));
    }
    writable(&state, &row).await?;
    let noted = note(&current.actor, "files.rename", &row)
        .with("from", format!("/{from}"))
        .with("to", format!("/{to}"));
    record(&state, &row, &noted).await?;
    let operation = Operation::Rename(v1::RenameFile { from, to });
    ask(&state, row.id, operation, Some(INTO_ITSELF)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Delete files, and directories with all they hold.
#[utoipa::path(
    post,
    path = "/servers/{id}/files/delete",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = DeleteFiles,
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The state does not allow this", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The list is too large", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad path or count", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "The node has too much file work waiting", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_files(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<DeleteFiles>,
) -> Result<StatusCode, Problem> {
    let row = server(&state, &current, id, Permission::FilesWrite).await?;
    let paths = path_list(&request.paths)?;
    writable(&state, &row).await?;
    let mut noted = with_paths(note(&current.actor, "files.delete", &row), &paths);
    if request.permanent {
        noted = noted.with("permanent", true);
    }
    record(&state, &row, &noted).await?;
    let operation = Operation::Remove(v1::RemoveFiles {
        paths,
        trash: !request.permanent,
    });
    ask(&state, row.id, operation, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The directory and the name in it.
fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn inside(path: &str, directory: &str) -> bool {
    path.strip_prefix(directory)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn ends_in(path: &str, ending: &str) -> bool {
    path.to_ascii_lowercase().ends_with(ending)
}

/// Pack files of one directory into a `.zip` or `.tar.gz`.
#[utoipa::path(
    post,
    path = "/servers/{id}/files/compress",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = CompressFiles,
    responses(
        (status = 202, description = "The job has begun", body = JobStarted),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or file", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict` or `file_exists`", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The list is too large", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad path, count or destination", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "The node has too much file work waiting", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
        (status = 507, description = "The disk is full", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn compress_files(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<CompressFiles>,
) -> Result<(StatusCode, Json<JobStarted>), Problem> {
    let row = server(&state, &current, id, Permission::FilesWrite).await?;
    let paths = path_list(&request.paths)?;
    let directory = split(paths.first().map_or("", String::as_str)).0.to_owned();
    if paths.iter().any(|path| split(path).0 != directory) {
        return Err(invalid("paths", "Choose files from one directory."));
    }
    let mut names: Vec<_> = paths.iter().map(|path| split(path).1.to_owned()).collect();
    names.sort_unstable();
    names.dedup();
    let destination = named_path("destination", &request.destination)?;
    if paths
        .iter()
        .any(|path| destination == *path || inside(&destination, path))
    {
        return Err(invalid(PACKED_ITSELF.0, PACKED_ITSELF.1));
    }
    let format = if ends_in(&destination, ".zip") {
        v1::ArchiveFormat::Zip
    } else if ends_in(&destination, ".tar.gz") {
        v1::ArchiveFormat::TarGz
    } else {
        return Err(invalid("destination", "End the name in .zip or .tar.gz."));
    };
    let noted = with_paths(note(&current.actor, "files.compress", &row), &paths);
    let operation = Operation::Compress(v1::CompressFiles {
        directory,
        names,
        destination,
        format: format.into(),
    });
    let user_id = current.caller.id();
    let refusal = Some(PACKED_ITSELF);
    let kind = JobKind::Compress;
    let job_id = Uuid::now_v7();
    archive(
        state,
        &row,
        user_id,
        (job_id, kind),
        operation,
        refusal,
        noted,
    )
    .await
}

/// Unpack an archive into a directory.
#[utoipa::path(
    post,
    path = "/servers/{id}/files/extract",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = ExtractArchive,
    responses(
        (status = 202, description = "The job has begun", body = JobStarted),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or archive", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The state, or other work, does not allow this", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad path", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "The node has too much file work waiting", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
        (status = 507, description = "The disk is full", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn extract_archive(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<ExtractArchive>,
) -> Result<(StatusCode, Json<JobStarted>), Problem> {
    let row = server(&state, &current, id, Permission::FilesWrite).await?;
    let path = named_path("path", &request.path)?;
    let format = archive_format(&path)?;
    let destination = any_path("destination", &request.destination)?;
    let noted = note(&current.actor, "files.extract", &row);
    let noted = with_paths(noted, std::slice::from_ref(&path));
    let operation = Operation::Extract(v1::ExtractArchive {
        path,
        destination,
        format: format.into(),
        folder: String::new(),
    });
    let user_id = current.caller.id();
    let (job_id, kind) = (Uuid::now_v7(), JobKind::Extract);
    archive(state, &row, user_id, (job_id, kind), operation, None, noted).await
}

/// The format of an archive that can be unpacked, by its name.
pub(super) fn archive_format(path: &str) -> Result<v1::ArchiveFormat, Problem> {
    if ends_in(path, ".zip") {
        Ok(v1::ArchiveFormat::Zip)
    } else if ends_in(path, ".tar.gz") || ends_in(path, ".tgz") {
        Ok(v1::ArchiveFormat::TarGz)
    } else if ends_in(path, ".tar") {
        Ok(v1::ArchiveFormat::Tar)
    } else {
        Err(invalid(
            "path",
            "Choose a .zip, .tar, .tar.gz or .tgz file.",
        ))
    }
}

/// Stores the job, asks the node to begin it, and ends it at once if it does not.
pub(super) async fn archive(
    state: AppState,
    row: &ServerRow,
    user_id: Uuid,
    (job_id, kind): (Uuid, JobKind),
    operation: Operation,
    refusal: Refusal,
    note: Note,
) -> Result<(StatusCode, Json<JobStarted>), Problem> {
    writable(&state, row).await?;
    let server_id = row.id;
    // In its own task, so that a browser that gives up cannot leave the job open.
    let begun = tokio::spawn(async move {
        let connection = state
            .hub
            .begin_job(server_id, job_id)
            .ok_or_else(node_offline)?;
        let opened =
            servers::open_archive(&state.db, job_id, kind, server_id, user_id, &note, None).await;
        let job = match opened {
            Ok(Some(job)) => job,
            not_opened => {
                state.hub.job_over(server_id, job_id);
                not_opened?;
                return Err(conflict("Other work on this server is under way."));
            }
        };
        let answer = state
            .hub
            .file_on(server_id, Some(connection), job_id, operation)
            .await;
        let started = match answer {
            Ok(answer) => judge(&answer, refusal),
            Err(error) => Err(unanswered(error)),
        };
        if let Err(problem) = started {
            servers::finish_archive(&state.db, job_id, server_id, Some(&problem.detail)).await?;
            state.hub.job_over(server_id, job_id);
            return Err(problem);
        }
        Ok(job)
    });
    let job = begun.await.map_err(|e| Problem::internal(&e))??;
    Ok((StatusCode::ACCEPTED, Json(JobStarted { job })))
}
