//! Config files as forms, as `docs/api/game-tools.md` describes them.

use axum::{
    Json,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use kurogane_core::{ErrorCode, FieldError, Permission, account::ActivityArea};
use kurogane_db::{
    audit::{self, Note},
    servers::{self, ServerRow},
};
use kurogane_template::{Parser, Template};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{
    Id, conflict, content,
    files::{self, PathQuery, query_path},
    load_for, node_offline, tools,
};
use crate::{
    AppState, Problem,
    auth::CurrentUser,
    extract::ApiJson,
    game::config::{self, Entry, Format, MAX_FILE_BYTES, Refused},
    hub::time_from_millis,
};

/// The directories beside the top that are looked into, and how deep.
const DIRECTORIES: [&str; 4] = ["config", "plugins", "defaultconfigs", "Pal/Saved/Config"];
const DEPTH: usize = 3;
const MAX_LISTED: usize = 200;
/// Of the directories that are listed for one answer.
const MAX_WALKED: usize = 200;
const MAX_CHANGES: usize = 500;
/// The game's lists, which are not settings.
const NOT_SETTINGS: [&str; 5] = [
    "ops.json",
    "whitelist.json",
    "banned-players.json",
    "banned-ips.json",
    "usercache.json",
];
const DEFAULT_PALWORLD: &str = "DefaultPalWorldSettings.ini";

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_config))
        .routes(routes!(get_config, update_config))
}

#[derive(Serialize, ToSchema)]
pub(super) struct ConfigFile {
    path: String,
    format: Format,
    size_bytes: u64,
    #[serde(with = "time::serde::rfc3339")]
    modified_at: OffsetDateTime,
}

#[derive(Serialize, ToSchema)]
pub(super) struct ConfigForm {
    format: Format,
    entries: Vec<Entry>,
}

async fn serverconfig(state: &AppState, server_id: Uuid) -> Result<String, Problem> {
    let level = tools::level_name(&tools::properties(state, server_id).await?);
    Ok(format!("{level}/serverconfig"))
}

/// The config files the panel knows of.
#[utoipa::path(
    get,
    path = "/servers/{id}/config",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The files", body = Vec<ConfigFile>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_config(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
) -> Result<Json<Vec<ConfigFile>>, Problem> {
    let (row, _) = load_for(&state, &current.caller, id, Permission::FilesRead).await?;
    let mut found = Vec::new();
    let mut walk = vec![(String::new(), 0)];
    for directory in DIRECTORIES {
        walk.push((directory.to_owned(), 1));
    }
    walk.push((serverconfig(&state, row.id).await?, 1));
    // The top first, and what is near before what is deep.
    let mut at = 0;
    while at < walk.len().min(MAX_WALKED) && found.len() < MAX_LISTED {
        let (directory, depth) = walk[at].clone();
        at += 1;
        for entry in tools::list(&state, row.id, &directory).await? {
            let path = tools::join(&directory, &entry.name);
            if tools::is_directory(&entry) {
                if (1..DEPTH).contains(&depth) {
                    walk.push((path, depth + 1));
                }
                continue;
            }
            let listed = tools::is_file(&entry)
                && entry.size_bytes <= MAX_FILE_BYTES as u64
                && !NOT_SETTINGS.contains(&entry.name.as_str())
                && found.len() < MAX_LISTED;
            if let Some(format) = Format::of(&path).filter(|_| listed) {
                found.push(ConfigFile {
                    path: format!("/{path}"),
                    format,
                    size_bytes: entry.size_bytes,
                    modified_at: time_from_millis(entry.modified_at_ms),
                });
            }
        }
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Json(found))
}

fn invalid(field: &str, message: impl Into<String>) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.to_owned(),
        message: message.into(),
    }])
}

/// The path of a file that the list may have, and its format.
async fn config_path(
    state: &AppState,
    server_id: Uuid,
    path: Option<String>,
) -> Result<(String, Format), Problem> {
    let path = files::named_path("path", &path.unwrap_or_default())?;
    let below = |directory: &str| {
        path.strip_prefix(directory)
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(|rest| rest.split('/').count() <= DEPTH)
    };
    let allowed = !path.contains('/')
        || DIRECTORIES.iter().any(|d| below(d))
        || below(&serverconfig(state, server_id).await?);
    let name = path.rsplit('/').next().unwrap_or_default();
    Format::of(&path)
        .filter(|_| allowed && !NOT_SETTINGS.contains(&name))
        .map(|format| (path.clone(), format))
        .ok_or_else(|| invalid("path", "This is not a config file the panel edits."))
}

fn refused(refused: Refused) -> Problem {
    match refused {
        Refused::Unreadable => conflict("This file cannot be shown as a form. Edit it as text."),
        Refused::Change(what) => invalid("changes", format!("There is {what}.")),
        Refused::Unsafe => conflict(
            "This change cannot be made without changing more of the file. Edit it as text.",
        ),
    }
}

/// A file as it is, and the text its form is made of.
struct Opened {
    old: tools::Text,
    text: String,
}

async fn open(
    state: &AppState,
    server_id: Uuid,
    path: &str,
    format: Format,
) -> Result<Opened, Problem> {
    let old = tools::text(state, server_id, path, MAX_FILE_BYTES)
        .await?
        .ok_or_else(Problem::not_found)?;
    let mut text = old.text.clone();
    // The game leaves its settings empty until someone writes them.
    if format == Format::Palworld
        && text.trim().is_empty()
        && !path.ends_with(DEFAULT_PALWORLD)
        && let Some(default) =
            tools::text(state, server_id, DEFAULT_PALWORLD, MAX_FILE_BYTES).await?
    {
        text = default.text;
    }
    Ok(Opened { old, text })
}

/// The keys of a file that the template sets at each start, each as the parts of a form's key.
async fn managed(
    state: &AppState,
    row: &ServerRow,
    path: &str,
) -> Result<Vec<Vec<String>>, Problem> {
    let definition = servers::definition(&state.db, row.template_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let template: Template =
        serde_json::from_str(&definition).map_err(|e| Problem::internal(&e))?;
    Ok(template
        .config_files
        .iter()
        .filter(|file| file.path.trim_start_matches('/') == path)
        .flat_map(|file| {
            file.set.keys().map(|key| match file.parser {
                Parser::Yaml | Parser::Json => key
                    .split('.')
                    .map(|part| part.split('[').next().unwrap_or_default().to_owned())
                    .collect(),
                Parser::Ini => key.splitn(2, '.').map(str::to_owned).collect(),
                _ => vec![key.clone()],
            })
        })
        .collect())
}

fn is_managed(managed: &[Vec<String>], key: &[String]) -> bool {
    managed
        .iter()
        .any(|set| set.len() == key.len() && set.iter().zip(key).all(|(a, b)| a == "*" || a == b))
}

async fn form_of(
    state: &AppState,
    row: &ServerRow,
    path: &str,
    format: Format,
    text: &str,
) -> Result<ConfigForm, Problem> {
    let mut entries = config::form(format, text).map_err(refused)?;
    let managed = managed(state, row, path).await?;
    for entry in &mut entries {
        entry.managed = is_managed(&managed, &entry.key);
    }
    Ok(ConfigForm { format, entries })
}

/// One config file as a form.
#[utoipa::path(
    get,
    path = "/servers/{id}/config/file",
    tag = "game",
    params(("id" = Uuid, Path, description = "The server"), ("path" = String, Query, description = "The file")),
    responses(
        (status = 200, description = "The form", body = ConfigForm, headers(("ETag" = String, description = "The file's version"))),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or file", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "It cannot be shown as a form", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Not a config file", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_config(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    query: Result<Query<PathQuery>, QueryRejection>,
) -> Result<Response, Problem> {
    let (row, _) = load_for(&state, &current.caller, id, Permission::FilesRead).await?;
    let (path, format) = config_path(&state, row.id, query_path(query)?).await?;
    let opened = open(&state, row.id, &path, format).await?;
    let form = form_of(&state, &row, &path, format, &opened.text).await?;
    let tag = content::etag(&opened.old.version)?;
    Ok(([(header::ETAG, tag)], Json(form)).into_response())
}

#[derive(Deserialize, ToSchema)]
pub(super) struct ConfigChange {
    key: Vec<String>,
    #[schema(value_type = Value)]
    value: Value,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct ConfigChanges {
    changes: Vec<ConfigChange>,
}

/// Change values of a config file.
#[utoipa::path(
    patch,
    path = "/servers/{id}/config/file",
    tag = "game",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("path" = String, Query, description = "The file"),
        ("If-Match" = String, Header, description = "The version that was read"),
    ),
    request_body = ConfigChanges,
    responses(
        (status = 200, description = "The form as it is now", body = ConfigForm, headers(("ETag" = String, description = "The file's version"))),
        (status = 400, description = "No If-Match, or a malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or file", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict` or `file_changed`", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A change that cannot be made", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_config(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    query: Result<Query<PathQuery>, QueryRejection>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<ConfigChanges>,
) -> Result<Response, Problem> {
    let (row, _) = load_for(&state, &current.caller, id, Permission::FilesWrite).await?;
    let (path, format) = config_path(&state, row.id, query_path(query)?).await?;
    let version = headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok()?.strip_prefix('"')?.strip_suffix('"'))
        .ok_or_else(|| {
            Problem::new(ErrorCode::BadRequest, "Send If-Match with the file's ETag.")
        })?;
    if request.changes.is_empty() || request.changes.len() > MAX_CHANGES {
        return Err(invalid("changes", "Name between 1 and 500 changes."));
    }
    if format == Format::Palworld || path.starts_with("Pal/Saved/") {
        tools::off(&row)?;
    }
    tools::writable(&state, &row).await?;
    let opened = open(&state, row.id, &path, format).await?;
    if opened.old.version != version {
        return Err(Problem::new(
            ErrorCode::FileChanged,
            "The file has changed since.",
        ));
    }
    let managed = managed(&state, &row, &path).await?;
    if request.changes.iter().any(|c| is_managed(&managed, &c.key)) {
        return Err(invalid(
            "changes",
            "The panel sets this value at each start. Change it under Startup.",
        ));
    }
    let changes: Vec<_> = request
        .changes
        .into_iter()
        .map(|c| (c.key, c.value))
        .collect();
    let new = config::edit(format, &opened.text, &changes).map_err(refused)?;
    if !state.hub.is_online(row.node_id) {
        return Err(node_offline());
    }
    let mut keys: Vec<_> = changes.iter().map(|c| c.0.join(".")).collect();
    keys.truncate(100);
    let area = Some(ActivityArea::Files);
    let note = Note::server(&current.actor, "config.update", area, row.id, &row.name)
        .with("path", format!("/{path}"))
        .with("keys", keys);
    audit::add(&state.db, &note).await?;
    let version = Some(opened.old.version.as_str());
    let data = new.clone().into_bytes();
    let tag = tools::write(&state, &current, &row, &path, version, data).await?;
    let form = form_of(&state, &row, &path, format, &new).await?;
    Ok(([(header::ETAG, tag)], Json(form)).into_response())
}
