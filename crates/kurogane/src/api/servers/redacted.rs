//! The console and text files with secrets hidden, as `docs/api/assistants.md` describes them.
//! Where the secrets of a server cannot all be known, no text is given.

use axum::{
    Json,
    extract::{Query, State, rejection::QueryRejection},
};
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    api::{RedactedConsole, RedactedFile},
};
use kurogane_db::{databases, servers::ServerRow};
use serde::Deserialize;
use utoipa_axum::{router::OpenApiRouter, routes};

use super::{
    Id, conflict,
    files::{PathQuery, named_path, query_path},
    load_for, tools,
};
use crate::{AppState, Problem, auth::CurrentUser, game::redact};

const DEFAULT_LINES: usize = 200;
const MAX_LINES: usize = 500;
const MAX_FILE_BYTES: usize = 256 * 1024;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(console))
        .routes(routes!(file))
}

#[derive(Deserialize)]
struct ConsoleQuery {
    lines: Option<String>,
}

fn invalid(field: &str, message: &str) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.to_owned(),
        message: message.to_owned(),
    }])
}

/// The hidden settings and database passwords of a server, or `503` when one cannot be read.
async fn secrets(state: &AppState, row: &ServerRow) -> Result<Vec<String>, Problem> {
    let unreadable = |detail: &str| Problem::new(ErrorCode::Unavailable, detail);
    let databases = databases::list(&state.db, row.id).await?;
    if databases.iter().any(|database| database.password.is_none()) {
        return Err(unreadable(
            "A database password of this server was lost, so it cannot be hidden. Make a new one.",
        ));
    }
    super::crashes::secrets(state, row)
        .await
        .map_err(|problem| {
            tracing::warn!(detail = %problem.detail, "could not read a server's secrets");
            unreadable("The server's secrets cannot be read, so nothing is shown.")
        })
}

/// Without terminal sequences and other control characters, which could part a secret from
/// what gives it away. The line ending stays.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    let _ = chars.find(|c| matches!(c, '\x40'..='\x7e'));
                }
                Some(']') => {
                    let _ = chars.find(|c| matches!(c, '\x07' | '\x1b' | '\n'));
                }
                _ => {}
            },
            '\t' | '\n' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    if line.ends_with('\n') && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Hides what is secret in each of `texts`.
async fn hidden(texts: Vec<String>, secrets: Vec<String>) -> Result<Vec<String>, Problem> {
    tokio::task::spawn_blocking(move || {
        texts
            .iter()
            .map(|text| {
                let text: String = text.split_inclusive('\n').map(plain).collect();
                redact::redact(&text, &secrets).0
            })
            .collect()
    })
    .await
    .map_err(|e| Problem::internal(&e))
}

/// The latest console lines, with secrets hidden.
#[utoipa::path(
    get,
    path = "/servers/{id}/redacted/console",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server"), ("lines" = Option<u16>, Query, description = "1 to 500; 200 when left out")),
    responses(
        (status = 200, description = "The lines", body = RedactedConsole),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad number of lines", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The secrets to hide cannot be read", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn console(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    query: Result<Query<ConsoleQuery>, QueryRejection>,
) -> Result<Json<RedactedConsole>, Problem> {
    let (row, _) = load_for(&state, &current.caller, id, Permission::ConsoleRead).await?;
    let wanted = match query.map(|Query(query)| query.lines) {
        Ok(None) => Some(DEFAULT_LINES),
        Ok(Some(lines)) => lines.parse().ok(),
        Err(_) => None,
    }
    .filter(|lines| (1..=MAX_LINES).contains(lines))
    .ok_or_else(|| invalid("lines", "Use a whole number from 1 to 500."))?;
    let secrets = secrets(&state, &row).await?;
    let mut lines = state.hub.recent_lines(row.id, wanted);
    let texts = lines.iter().map(|line| line.text.clone()).collect();
    for (line, text) in lines.iter_mut().zip(hidden(texts, secrets).await?) {
        line.text = text;
    }
    Ok(Json(RedactedConsole { lines }))
}

/// The whole lines of `data`, which is one byte more than is shown of a file that is larger:
/// a line that was cut could show a part of a secret. None when it is not UTF-8 text.
fn whole_lines(data: &[u8], cut: bool, from_end: bool) -> Option<&str> {
    let kept = if !cut {
        data
    } else if from_end {
        let start = data.iter().position(|b| *b == b'\n');
        start.map_or(&[][..], |at| &data[at + 1..])
    } else {
        let end = data.iter().rposition(|b| *b == b'\n');
        end.map_or(&[][..], |at| &data[..(at + 1).min(MAX_FILE_BYTES)])
    };
    // The cut may go through a character, which says nothing about the file.
    let rest = if cut && from_end {
        let inside = data.iter().take(3).take_while(|b| (**b & 0xc0) == 0x80);
        &data[inside.count()..]
    } else {
        data
    };
    let text = match std::str::from_utf8(rest) {
        Ok(_) => true,
        Err(error) => cut && !from_end && error.error_len().is_none(),
    };
    if !text || data.contains(&0) {
        return None;
    }
    std::str::from_utf8(kept).ok()
}

/// A text file, with secrets hidden.
#[utoipa::path(
    get,
    path = "/servers/{id}/redacted/file",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server"), ("path" = String, Query, description = "The file")),
    responses(
        (status = 200, description = "Up to 256 KiB of it: the end of a `.log`, else the beginning", body = RedactedFile),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or file", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "It is not a file", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad path, or not UTF-8 text", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or the secrets to hide cannot be read", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn file(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    query: Result<Query<PathQuery>, QueryRejection>,
) -> Result<Json<RedactedFile>, Problem> {
    let (row, _) = load_for(&state, &current.caller, id, Permission::FilesRead).await?;
    let path = named_path("path", &query_path(query)?.unwrap_or_default())?;
    let secrets = secrets(&state, &row).await?;
    let from_end = path.ends_with(".log");
    // One byte more, to know whether there is more.
    let ask_for = MAX_FILE_BYTES as u32 + 1;
    let mut files = tools::read(&state, row.id, vec![path.clone()], ask_for, from_end).await?;
    let Some(file) = files.remove(&path) else {
        // The node leaves out what is missing and what is no file alike.
        let (directory, name) = path.rsplit_once('/').unwrap_or(("", &path));
        let entries = tools::list(&state, row.id, directory).await?;
        return Err(if entries.iter().any(|entry| entry.name == name) {
            conflict("That is not a file.")
        } else {
            Problem::not_found()
        });
    };
    let cut = file.size_bytes > MAX_FILE_BYTES as u64;
    let text = whole_lines(&file.data, cut, from_end)
        .ok_or_else(|| invalid("path", "This is not a text file in UTF-8."))?;
    let text = hidden(vec![text.to_owned()], secrets).await?.concat();
    Ok(Json(RedactedFile {
        path: format!("/{path}"),
        text,
        size_bytes: file.size_bytes,
        cut,
    }))
}

#[cfg(test)]
mod tests {
    use super::{MAX_FILE_BYTES, plain, whole_lines};

    #[test]
    fn no_part_of_a_cut_line_is_shown() {
        assert_eq!(whole_lines(b"a\nb", false, false), Some("a\nb"));
        assert_eq!(whole_lines(b"cret\nb\n", true, true), Some("b\n"));
        assert_eq!(whole_lines(b"a\npassw", true, false), Some("a\n"));
        assert_eq!(whole_lines(b"one long line", true, false), Some(""));
        // A character cut in two is no sign of a file that is not text.
        assert_eq!(whole_lines(b"\xa9\nb", true, true), Some("b"));
        assert_eq!(whole_lines(b"b\n\xc3", true, false), Some("b\n"));
        for binary in [&b"\xff\xfe"[..], b"a\0b"] {
            assert_eq!(whole_lines(binary, false, false), None);
        }
        let mut long = vec![b'a'; MAX_FILE_BYTES];
        long.push(b'\n');
        let shown = whole_lines(&long, true, false).map(str::len);
        assert_eq!(shown, Some(MAX_FILE_BYTES));
    }

    #[test]
    fn terminal_sequences_do_not_part_a_secret_from_its_sign() {
        assert_eq!(
            plain("\x1b[33mpassword\x1b[0m:\x1b]0;t\x07 x\r\n"),
            "password: x\n"
        );
        assert_eq!(plain("\x1b]never ended\n"), "\n");
    }
}
