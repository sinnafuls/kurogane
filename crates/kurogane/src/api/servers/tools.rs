//! What the tools for a game's files share: asking the node, and writing back what was read.

use std::collections::HashMap;

use axum::{body::Body, http::HeaderValue};
use kurogane_core::{ErrorCode, Permission, files::relative_path, lifecycle::State as Lifecycle};
use kurogane_db::servers::{self, ServerRow};
use kurogane_proto::v1::{self, FileOutcome, file_request::Operation};
use uuid::Uuid;

use super::{
    conflict, content,
    files::{outcome, unanswered},
    load_for,
};
use crate::{AppState, Problem, auth::CurrentUser, game};

/// What one `ReadFiles` takes, and at most of each file.
const READ_PATHS: usize = 256;
pub(crate) const READ_BYTES: u32 = 1024 * 1024;
const MEASURE_PATHS: usize = 64;

/// The server, if the caller may do `permission` and it can do what the tool needs.
pub(crate) async fn minecraft(
    state: &AppState,
    current: &CurrentUser,
    id: Uuid,
    permission: Permission,
) -> Result<ServerRow, Problem> {
    let row = load_for(state, &current.caller, id, permission).await?.0;
    if row.capabilities.iter().any(|c| c == "minecraft-java") {
        Ok(row)
    } else {
        Err(conflict("This server is not a Minecraft Java server."))
    }
}

pub(crate) fn is_off(row: &ServerRow) -> bool {
    matches!(
        row.state,
        Lifecycle::Created | Lifecycle::InstallFailed | Lifecycle::Offline | Lifecycle::Crashed
    )
}

pub(crate) fn off(row: &ServerRow) -> Result<(), Problem> {
    if is_off(row) {
        Ok(())
    } else {
        Err(conflict("Stop the server first."))
    }
}

pub(crate) async fn ask(
    state: &AppState,
    server_id: Uuid,
    operation: Operation,
) -> Result<v1::FileResponse, Problem> {
    let answer = state
        .hub
        .file(server_id, operation)
        .await
        .map_err(unanswered)?;
    outcome(answer.outcome, &answer.detail)?;
    Ok(answer)
}

/// The entries of a directory; none when it is not there. A name that the node would not take
/// back in a path is left out, so that it cannot fail a request for the others.
pub(crate) async fn list(
    state: &AppState,
    server_id: Uuid,
    path: &str,
) -> Result<Vec<v1::FileEntry>, Problem> {
    let operation = Operation::List(v1::ListDirectory { path: path.into() });
    let answer = state
        .hub
        .file(server_id, operation)
        .await
        .map_err(unanswered)?;
    if matches!(
        FileOutcome::try_from(answer.outcome),
        Ok(FileOutcome::NotFound | FileOutcome::WrongKind)
    ) {
        return Ok(Vec::new());
    }
    outcome(answer.outcome, &answer.detail)?;
    Ok(answer
        .entries
        .into_iter()
        .filter(|e| !e.name.contains('/') && relative_path(&format!("/{}", e.name)).is_ok())
        .collect())
}

pub(crate) fn is_file(entry: &v1::FileEntry) -> bool {
    entry.kind == i32::from(v1::FileKind::File)
}

pub(crate) fn is_directory(entry: &v1::FileEntry) -> bool {
    entry.kind == i32::from(v1::FileKind::Directory)
}

pub(crate) fn join(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        name.to_owned()
    } else {
        format!("{directory}/{name}")
    }
}

/// Many small files at once, by path. Those that are missing are not in the answer.
pub(crate) async fn read(
    state: &AppState,
    server_id: Uuid,
    mut paths: Vec<String>,
    max_bytes: u32,
    tail: bool,
) -> Result<HashMap<String, v1::FileContent>, Problem> {
    let mut files = HashMap::new();
    while !paths.is_empty() {
        let rest = paths.split_off(paths.len().min(READ_PATHS));
        let operation = Operation::Read(v1::ReadFiles {
            paths: paths.clone(),
            max_bytes,
            tail,
        });
        let answer = ask(state, server_id, operation).await?;
        let got = answer.files.len();
        for file in answer.files {
            files.insert(file.path.clone(), file);
        }
        // What did not fit is asked for again.
        if answer.truncated && got > 0 {
            paths.retain(|path| !files.contains_key(path));
            paths.extend(rest);
        } else {
            paths = rest;
        }
    }
    Ok(files)
}

pub(crate) async fn read_one(
    state: &AppState,
    server_id: Uuid,
    path: &str,
    max_bytes: u32,
) -> Result<Option<v1::FileContent>, Problem> {
    let mut files = read(state, server_id, vec![path.to_owned()], max_bytes, false).await?;
    Ok(files.remove(path))
}

pub(crate) async fn measure(
    state: &AppState,
    server_id: Uuid,
    paths: &[String],
) -> Result<HashMap<String, v1::PathSize>, Problem> {
    let mut sizes = HashMap::new();
    for paths in paths.chunks(MEASURE_PATHS) {
        let operation = Operation::Measure(v1::MeasurePaths {
            paths: paths.to_vec(),
        });
        for size in ask(state, server_id, operation).await?.sizes {
            sizes.insert(size.path.clone(), size);
        }
    }
    Ok(sizes)
}

pub(crate) async fn remove(
    state: &AppState,
    server_id: Uuid,
    paths: Vec<String>,
    trash: bool,
) -> Result<(), Problem> {
    let operation = Operation::Remove(v1::RemoveFiles { paths, trash });
    ask(state, server_id, operation).await.map(drop)
}

/// The text of a file that is to be written back, and the version it was read at.
pub(crate) struct Text {
    pub(crate) text: String,
    pub(crate) version: String,
}

/// None when there is no such file. One that is cut or is not text cannot be written back.
pub(crate) async fn text(
    state: &AppState,
    server_id: Uuid,
    path: &str,
    max_bytes: usize,
) -> Result<Option<Text>, Problem> {
    let ask_for = u32::try_from(max_bytes)
        .unwrap_or(READ_BYTES)
        .min(READ_BYTES);
    let Some(file) = read_one(state, server_id, path, ask_for).await? else {
        return Ok(None);
    };
    if file.size_bytes > max_bytes as u64 || file.size_bytes > file.data.len() as u64 {
        return Err(conflict("The file is too large for this."));
    }
    let text = String::from_utf8(file.data.to_vec())
        .map_err(|_| conflict("The file is not text in UTF-8."))?;
    Ok(Some(Text {
        text,
        version: file.version,
    }))
}

/// Writes a file that was read at `old`, or makes one that was not there.
pub(crate) async fn write(
    state: &AppState,
    current: &CurrentUser,
    row: &ServerRow,
    path: &str,
    old: Option<&str>,
    data: Vec<u8>,
) -> Result<HeaderValue, Problem> {
    let condition = (old.is_none(), old.map(str::to_owned));
    content::put(state, current, row, path, condition, Body::from(data)).await
}

/// `server.properties`; empty when there is none.
pub(crate) async fn properties(
    state: &AppState,
    server_id: Uuid,
) -> Result<HashMap<String, String>, Problem> {
    let file = read_one(state, server_id, "server.properties", READ_BYTES).await?;
    Ok(file.map_or_else(HashMap::new, |file| {
        game::config::properties(&String::from_utf8_lossy(&file.data))
    }))
}

/// The world that is played, as a directory at the top.
pub(crate) fn level_name(properties: &HashMap<String, String>) -> String {
    properties
        .get("level-name")
        .filter(|name| {
            !matches!(name.as_str(), "" | "." | "..") && !name.contains(['/', '\\', '\0'])
        })
        .map_or_else(|| "world".to_owned(), Clone::clone)
}

/// Writes one setting of `server.properties`, adding it where the file has none.
pub(crate) async fn set_property(
    state: &AppState,
    current: &CurrentUser,
    row: &ServerRow,
    key: &str,
    value: &str,
) -> Result<(), Problem> {
    let file = text(
        state,
        row.id,
        "server.properties",
        game::config::MAX_FILE_BYTES,
    )
    .await?;
    let (old, version) = file.map_or((String::new(), None), |f| (f.text, Some(f.version)));
    let new = if game::config::properties(&old).contains_key(key) {
        let change = [(vec![key.to_owned()], value.into())];
        game::config::edit(game::config::Format::Properties, &old, &change)
            .map_err(|_| conflict("server.properties could not be changed safely."))?
    } else {
        let newline = if old.contains("\r\n") { "\r\n" } else { "\n" };
        let mut new = old.clone();
        if !new.is_empty() && !new.ends_with('\n') {
            new.push_str(newline);
        }
        new + key + "=" + &game::config::property(value) + newline
    };
    write(
        state,
        current,
        row,
        "server.properties",
        version.as_deref(),
        new.into_bytes(),
    )
    .await
    .map(drop)
}

/// Whether the server may be changed now: not while it is installed, moved or deleted.
pub(crate) async fn writable(state: &AppState, row: &ServerRow) -> Result<(), Problem> {
    super::files::writable(state, row).await?;
    // Read again: a start may have come since.
    let now = servers::find(&state.db, row.id)
        .await?
        .ok_or_else(Problem::not_found)?;
    if is_off(row) && !is_off(&now) {
        return Err(Problem::new(ErrorCode::Conflict, "The server is starting."));
    }
    Ok(())
}
