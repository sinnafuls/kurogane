//! Writing a database out and reading a file into it, from `docs/api/more-tools.md`. Both sign
//! in as the database's own user, so that a file can do nothing its owner could not do by hand.

use std::{io, time::Duration};

use axum::{
    Json,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use kurogane_core::{
    ErrorCode, FieldError, Permission, account::ActivityArea, databases::SqlImported,
};
use kurogane_db::{
    audit::{self, Actor, Note},
    databases::{self as store, Database},
    servers::ServerRow,
};
use sqlx::{AssertSqlSafe, Connection, mysql::MySqlConnection};
use tokio::{sync::mpsc, time::timeout};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{conflict, load_for};
use crate::{
    AppState, Problem,
    auth::CurrentUser,
    databases::{Failure, Login, export, open_as_user, split},
};

/// How long one export or import may take.
const LIMIT: Duration = Duration::from_secs(3600);
const MAX_FILE: u64 = 256 * 1024 * 1024;
/// MySQL's answer to a statement that holds nothing it runs.
const EMPTY_QUERY: u16 = 1065;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(export_database))
        .routes(routes!(import_database))
}

async fn find(
    state: &AppState,
    current: &CurrentUser,
    path: (String, String),
) -> Result<(ServerRow, Database), Problem> {
    let (Ok(server), Ok(id)) = (Uuid::parse_str(&path.0), Uuid::parse_str(&path.1)) else {
        return Err(Problem::not_found());
    };
    let (server, _) = load_for(
        state,
        &current.caller,
        server,
        Permission::DatabasesPassword,
    )
    .await?;
    let database = store::get(&state.db, id)
        .await?
        .filter(|database| database.server_id == server.id && database.status.is_some())
        .ok_or_else(Problem::not_found)?;
    Ok((server, database))
}

fn busy() -> Problem {
    Problem::rate_limited(30)
}

fn unreachable() -> Problem {
    Problem::new(
        ErrorCode::NodeOffline,
        "The database host did not let the database's user in, or did not answer.",
    )
}

async fn sign_in(
    state: &AppState,
    database: &Database,
    exporting: bool,
) -> Result<MySqlConnection, Problem> {
    let Some(sealed) = &database.password else {
        return Err(conflict("The password was lost. Make a new one."));
    };
    let password = state
        .secret_key()
        .and_then(|key| key.open(database.id, sealed))
        .map_err(|error| Problem::internal(&error))?;
    let password = String::from_utf8(password).map_err(|error| Problem::internal(&error))?;
    let login = Login {
        address: &database.host.address,
        port: database.host.port,
        tls: database.host.tls,
        username: &database.username,
        password: &password,
    };
    open_as_user(&login, &database.name, exporting)
        .await
        .map_err(|failure| {
            tracing::warn!(database = %database.id, cause = %failure.describe(), "could not sign in");
            unreachable()
        })
}

async fn record(
    state: &AppState,
    actor: &Actor,
    action: &'static str,
    server: &ServerRow,
    database: &Database,
) -> Result<(), Problem> {
    let area = Some(ActivityArea::Data);
    let note = Note::server(actor, action, area, server.id, &server.name)
        .with("name", database.name.as_str());
    audit::add(&state.db, &note).await?;
    Ok(())
}

/// Download a database as SQL.
#[utoipa::path(
    get,
    path = "/servers/{id}/databases/{database}/export",
    tag = "databases",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("database" = Uuid, Path, description = "The database"),
    ),
    responses(
        (status = 200, description = "The file, whose last line is `-- Complete`", body = String, content_type = "application/octet-stream"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or database", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The password was lost", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many exports and imports are under way", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The host could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn export_database(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(path): Path<(String, String)>,
) -> Result<Response, Problem> {
    let (server, database) = find(&state, &current, path).await?;
    let turn = state.databases.transfer(database.id).ok_or_else(busy)?;
    let mut connection = sign_in(&state, &database, true).await?;
    export::begin(&mut connection)
        .await
        .map_err(|_| unreachable())?;
    record(
        &state,
        &current.actor,
        "database.export",
        &server,
        &database,
    )
    .await?;

    let (pieces, received) = mpsc::channel::<String>(2);
    let writing = tokio::spawn(async move {
        let _turn = turn;
        let out = export::Out::new(pieces);
        let done = timeout(LIMIT, export::write(&mut connection, out)).await;
        match done {
            Ok(Ok(())) => {
                let _ = connection.close().await;
                true
            }
            Ok(Err(export::Error::Gone)) => false,
            Ok(Err(export::Error::Host(failure))) => {
                tracing::warn!(cause = %failure.describe(), "an export broke off");
                false
            }
            Ok(Err(export::Error::Hidden(what))) => {
                tracing::warn!(%what, "an export broke off at what its user may not read");
                false
            }
            Err(_) => false,
        }
    });
    // The end of the pieces is the end of the file only if writing says so: else the body
    // breaks off, and the download fails.
    let body = stream::unfold(Some((received, writing)), |state| async {
        let (mut received, writing) = state?;
        match received.recv().await {
            Some(piece) => Some((Ok(Bytes::from(piece)), Some((received, writing)))),
            None => match writing.await {
                Ok(true) => None,
                _ => Some((Err(io::Error::other("the export broke off")), None)),
            },
        }
    });
    let safe: String = database
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{safe}.sql\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        Body::from_stream(body.fuse()),
    )
        .into_response())
}

fn too_large() -> Problem {
    Problem::new(ErrorCode::PayloadTooLarge, "The file is over 256 MiB.")
}

/// Why a statement was not done, with how many before it were.
fn stopped(number: u64, why: &str) -> Problem {
    let why: String = why.chars().take(500).collect();
    Problem::validation(vec![FieldError {
        field: "body".into(),
        message: format!("Statement {number}: {why}"),
    }])
}

async fn run_file(connection: &mut MySqlConnection, body: Body) -> Result<u64, Problem> {
    let mut body = body.into_data_stream();
    let mut splitter = split::Splitter::default();
    let (mut size, mut done, mut end) = (0u64, 0u64, false);
    while !end {
        match body.next().await {
            Some(Ok(chunk)) => {
                size += chunk.len() as u64;
                if size > MAX_FILE {
                    return Err(too_large());
                }
                splitter.push(&chunk);
            }
            Some(Err(_)) => {
                return Err(Problem::new(
                    ErrorCode::BadRequest,
                    "The file did not arrive whole.",
                ));
            }
            None => end = true,
        }
        loop {
            let statement = splitter.next(end).map_err(|refused| {
                let why = match refused {
                    split::Refused::TooLong => "it is over 64 MiB.".to_owned(),
                    split::Refused::NotText => {
                        "it is not UTF-8 text. Export binary values in hex.".to_owned()
                    }
                    split::Refused::Statement(what) => format!("an import does not take {what}."),
                };
                stopped(done + 1, &why)
            })?;
            let Some(statement) = statement else {
                break;
            };
            // What the user wrote, run as the user's own account.
            let ran = sqlx::raw_sql(AssertSqlSafe(statement))
                .execute(&mut *connection)
                .await;
            match ran {
                Ok(_) => done += 1,
                Err(error) => {
                    let message = error.as_database_error().map(|e| e.message().to_owned());
                    let failure = Failure::from(error);
                    match (failure.number(), message) {
                        (Some(EMPTY_QUERY), _) => {}
                        (Some(_), Some(message)) => return Err(stopped(done + 1, &message)),
                        _ => return Err(unreachable()),
                    }
                }
            }
        }
    }
    Ok(done)
}

/// Run an SQL file in a database. It stops at the first statement that fails.
#[utoipa::path(
    post,
    path = "/servers/{id}/databases/{database}/import",
    tag = "databases",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("database" = Uuid, Path, description = "The database"),
    ),
    request_body(content = String, content_type = "application/sql", description = "At most 256 MiB"),
    responses(
        (status = 200, description = "All of it was done", body = SqlImported),
        (status = 400, description = "The file did not arrive whole", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or database", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "It took over an hour", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The password was lost", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The file is too large", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A statement failed; those before it stay done", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many exports and imports are under way", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The host could not be asked", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn import_database(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(path): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<SqlImported>), Problem> {
    let (server, database) = find(&state, &current, path).await?;
    let length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    if length.is_some_and(|length| length > MAX_FILE) {
        return Err(too_large());
    }
    let _turn = state.databases.transfer(database.id).ok_or_else(busy)?;
    let mut connection = sign_in(&state, &database, false).await?;
    record(
        &state,
        &current.actor,
        "database.import",
        &server,
        &database,
    )
    .await?;
    let statements = timeout(LIMIT, run_file(&mut connection, body))
        .await
        .map_err(|_| Problem::new(ErrorCode::RequestTimeout, "The import took over an hour."))??;
    let _ = connection.close().await;
    Ok((StatusCode::OK, Json(SqlImported { statements })))
}
