//! Crash reports, logs and sharing them, as `docs/api/game-tools.md` describes them.

use std::time::Instant;

use axum::{
    Json,
    extract::{Query, State, rejection::QueryRejection},
};
use kurogane_core::{ErrorCode, FieldError, Permission, account::ActivityArea};
use kurogane_db::{
    audit::{self, Note},
    databases,
    servers::{self, ServerRow},
};
use kurogane_template::Template;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{
    Id, content,
    files::{self, PathQuery, query_path},
    load_for, node_offline, tools,
};
use crate::{
    AppState, Problem,
    auth::CurrentUser,
    extract::ApiJson,
    game::{self, crash, redact},
    hub::time_from_millis,
};

const MAX_LISTED: usize = 50;
const MAX_REPORT_BYTES: u64 = 2 * 1024 * 1024;
/// Enough of a report for the line that says what happened.
const DESCRIPTION_BYTES: u32 = 64 * 1024;
const MAX_JARS: usize = 100;
const JAR_TAIL_BYTES: u32 = 256 * 1024;
/// What mclo.gs takes.
const MAX_LOG_BYTES: usize = 10 * 1024 * 1024;
const MAX_LOG_LINES: usize = 25_000;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_crashes))
        .routes(routes!(get_crash))
        .routes(routes!(list_logs))
        .routes(routes!(share_log))
}

#[derive(Serialize, ToSchema)]
pub(super) struct Crash {
    path: String,
    #[serde(with = "time::serde::rfc3339")]
    at: OffsetDateTime,
    size_bytes: u64,
    description: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct CrashReport {
    description: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    at: OffsetDateTime,
    exception: Option<String>,
    stack: Vec<String>,
    suspects: Vec<crash::Suspect>,
    text: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct LogFile {
    path: String,
    #[serde(with = "time::serde::rfc3339")]
    at: OffsetDateTime,
    size_bytes: u64,
}

fn is_crash(path: &str) -> bool {
    match path.split_once('/') {
        Some(("crash-reports", name)) => !name.contains('/') && name.ends_with(".txt"),
        Some(_) => false,
        None => path.starts_with("hs_err_pid") && path.ends_with(".log"),
    }
}

/// The files of the top and of `directory` that `keep` takes, the latest first.
async fn latest(
    state: &AppState,
    server_id: Uuid,
    directory: &str,
    keep: impl Fn(&str) -> bool,
) -> Result<Vec<(String, i64, u64)>, Problem> {
    let mut found = Vec::new();
    for directory in ["", directory] {
        for entry in tools::list(state, server_id, directory).await? {
            let path = tools::join(directory, &entry.name);
            if tools::is_file(&entry) && keep(&path) {
                found.push((path, entry.modified_at_ms, entry.size_bytes));
            }
        }
    }
    found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    found.truncate(MAX_LISTED);
    Ok(found)
}

/// The latest crash reports.
#[utoipa::path(
    get,
    path = "/servers/{id}/crashes",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The reports", body = Vec<Crash>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not a Minecraft Java server", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_crashes(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
) -> Result<Json<Vec<Crash>>, Problem> {
    let row = tools::minecraft(&state, &current, id, Permission::FilesRead).await?;
    let found = latest(&state, row.id, "crash-reports", is_crash).await?;
    let paths = found.iter().map(|f| f.0.clone()).collect();
    let heads = tools::read(&state, row.id, paths, DESCRIPTION_BYTES, false).await?;
    let crashes = found
        .into_iter()
        .map(|(path, at, size_bytes)| Crash {
            description: heads
                .get(&path)
                .and_then(|file| crash::description(&String::from_utf8_lossy(&file.data))),
            path: format!("/{path}"),
            at: time_from_millis(at),
            size_bytes,
        })
        .collect();
    Ok(Json(crashes))
}

fn invalid(message: &str) -> Problem {
    Problem::validation(vec![FieldError {
        field: "path".to_owned(),
        message: message.to_owned(),
    }])
}

/// When a file was changed and how large it is.
async fn stat(state: &AppState, server_id: Uuid, path: &str) -> Result<(i64, u64), Problem> {
    let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
    tools::list(state, server_id, directory)
        .await?
        .iter()
        .find(|entry| tools::is_file(entry) && entry.name == name)
        .map(|entry| (entry.modified_at_ms, entry.size_bytes))
        .ok_or_else(Problem::not_found)
}

/// The jars of `mods` and `plugins`.
async fn jars(state: &AppState, server_id: Uuid) -> Result<Vec<String>, Problem> {
    let mut jars = Vec::new();
    for directory in ["mods", "plugins"] {
        for entry in tools::list(state, server_id, directory).await? {
            if tools::is_file(&entry) && entry.name.ends_with(".jar") {
                jars.push(tools::join(directory, &entry.name));
            }
        }
    }
    Ok(jars)
}

/// One crash report, with what it points at.
#[utoipa::path(
    get,
    path = "/servers/{id}/crashes/report",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server"), ("path" = String, Query, description = "The report")),
    responses(
        (status = 200, description = "The report", body = CrashReport),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or report", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Not a Minecraft Java server", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Not a crash report, or too large", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_crash(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    query: Result<Query<PathQuery>, QueryRejection>,
) -> Result<Json<CrashReport>, Problem> {
    let row = tools::minecraft(&state, &current, id, Permission::FilesRead).await?;
    let path = files::named_path("path", &query_path(query)?.unwrap_or_default())?;
    if !is_crash(&path) {
        return Err(invalid("This is not a crash report."));
    }
    let (at, size) = stat(&state, row.id, &path).await?;
    let too_large = || invalid("The report is too large to read here.");
    if size > MAX_REPORT_BYTES {
        return Err(too_large());
    }
    let data = content::fetch(&state, current.caller.id(), &row, &path, MAX_REPORT_BYTES)
        .await?
        .ok_or_else(too_large)?;
    let text = String::from_utf8_lossy(&data).into_owned();
    let jars = jars(&state, row.id).await?;
    let mut report = crash::read(&text, &jars);
    if !report.unowned.is_empty() {
        let paths = jars.into_iter().take(MAX_JARS).collect();
        let tails = tools::read(&state, row.id, paths, JAR_TAIL_BYTES, true).await?;
        let mut classes: Vec<_> = tails
            .into_values()
            .map(|file| (file.path, crash::classes(&file.data)))
            .collect();
        classes.sort_by(|a, b| a.0.cmp(&b.0));
        crash::blame(&mut report, &classes);
    }
    Ok(Json(CrashReport {
        description: report.description,
        at: time_from_millis(at),
        exception: report.exception,
        stack: report.stack,
        suspects: report.suspects,
        text,
    }))
}

fn is_log(path: &str) -> bool {
    path.ends_with(".log") || path.ends_with(".log.gz")
}

/// The latest logs.
#[utoipa::path(
    get,
    path = "/servers/{id}/logs",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The logs", body = Vec<LogFile>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_logs(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
) -> Result<Json<Vec<LogFile>>, Problem> {
    let (row, _) = load_for(&state, &current.caller, id, Permission::FilesRead).await?;
    let logs = latest(&state, row.id, "logs", is_log)
        .await?
        .into_iter()
        .map(|(path, at, size_bytes)| LogFile {
            path: format!("/{path}"),
            at: time_from_millis(at),
            size_bytes,
        })
        .collect();
    Ok(Json(logs))
}

/// The values that the server keeps to itself: hidden variables and database passwords.
pub(crate) async fn secrets(state: &AppState, row: &ServerRow) -> Result<Vec<String>, Problem> {
    let definition = servers::definition(&state.db, row.template_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let template: Template =
        serde_json::from_str(&definition).map_err(|e| Problem::internal(&e))?;
    let variables: std::collections::HashMap<_, _> = servers::variables(&state.db, row.id)
        .await?
        .into_iter()
        .collect();
    let mut secrets: Vec<String> = template
        .variables
        .iter()
        .filter(|variable| variable.hidden)
        .map(|variable| {
            let value = variables.get(&variable.key);
            value.unwrap_or(&variable.default).clone()
        })
        .collect();
    for database in databases::list(&state.db, row.id).await? {
        let Some(sealed) = &database.password else {
            continue;
        };
        // Without it the log could show it, so nothing is shared.
        let password = state
            .secret_key()
            .and_then(|key| key.open(database.id, sealed))
            .map_err(|error| Problem::internal(&error))?;
        secrets.extend(String::from_utf8(password).ok());
    }
    Ok(secrets)
}

#[derive(Deserialize, ToSchema)]
pub(super) struct ShareLog {
    path: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct SharedLog {
    url: String,
    /// How many things were taken out.
    hidden: usize,
}

/// Share a log on mclo.gs, with what is private taken out.
#[utoipa::path(
    post,
    path = "/servers/{id}/logs/share",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = ShareLog,
    responses(
        (status = 200, description = "Where it can be read", body = SharedLog),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or log", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Not a log, or too large", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many shared", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node or mclo.gs could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn share_log(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<ShareLog>,
) -> Result<Json<SharedLog>, Problem> {
    let (row, _) = load_for(&state, &current.caller, id, Permission::FilesRead).await?;
    let path = files::named_path("path", &request.path)?;
    if !is_log(&path) && !is_crash(&path) {
        return Err(invalid("Choose a .log or .log.gz file, or a crash report."));
    }
    state
        .sharing
        .take(current.caller.id(), Instant::now())
        .map_err(Problem::rate_limited)?;
    let (_, size) = stat(&state, row.id, &path).await?;
    let too_large = || invalid("The log is larger than 10 MiB.");
    if size > MAX_LOG_BYTES as u64 {
        return Err(too_large());
    }
    let data = content::fetch(
        &state,
        current.caller.id(),
        &row,
        &path,
        MAX_LOG_BYTES as u64,
    )
    .await?
    .ok_or_else(too_large)?;
    let data = if path.ends_with(".gz") {
        game::unpacked(&data, MAX_LOG_BYTES)
            .ok_or_else(|| invalid("The log cannot be unpacked, or is larger than 10 MiB."))?
    } else {
        data
    };
    let text = String::from_utf8_lossy(&data);
    // The end says what happened.
    let skip = text.lines().count().saturating_sub(MAX_LOG_LINES);
    let text: String = text.split_inclusive('\n').skip(skip).collect();
    let secrets = secrets(&state, &row).await?;
    let (text, hidden) = tokio::task::spawn_blocking(move || redact::redact(&text, &secrets))
        .await
        .map_err(|error| Problem::internal(&error))?;
    if !state.hub.is_online(row.node_id) {
        return Err(node_offline());
    }
    let area = Some(ActivityArea::Files);
    let note = Note::server(&current.actor, "log.share", area, row.id, &row.name)
        .with("path", format!("/{path}"));
    audit::add(&state.db, &note).await?;
    let url = state.sharing.send(&text).await.map_err(|error| {
        tracing::warn!(%error, "a log could not be shared");
        Problem::new(ErrorCode::Unavailable, "mclo.gs could not take the log.")
    })?;
    Ok(Json(SharedLog { url, hidden }))
}
