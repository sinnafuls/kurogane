//! The databases of a server, as `docs/api/databases.md` describes them.

use std::{collections::HashMap, net::Ipv4Addr, time::Duration};

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use futures_util::future::join_all;
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    account::ActivityArea,
    api::ConfirmName,
    databases::{
        CreateDatabase, Database, DatabaseList, DatabasePassword, DatabaseSettings, DatabaseStatus,
    },
};
use kurogane_db::{
    audit::{self, Actor, Note},
    databases::{self as store, CreateError, NewDatabase},
    servers::ServerRow,
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, conflict, forbidden, load, load_for};
use crate::{
    AppState, Problem,
    auth::CurrentUser,
    databases::{self, Failure, PASSWORD_CHARS, within},
    extract::ApiJson,
    supervisor,
};

const MAX_NAME_CHARS: usize = 32;
const MAX_NOTE_CHARS: usize = 100;
const MAX_LIMIT: i16 = 100;
/// What the list waits for the sizes of databases.
const SIZES: Duration = Duration::from_secs(3);
/// What a request waits for a host to make a database or change a password.
const CHANGE: Duration = Duration::from_secs(20);
const USER_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_databases, create_database))
        .routes(routes!(delete_database))
        .routes(routes!(view_password, renew_password))
        .routes(routes!(set_settings))
}

fn view(database: store::Database, size_bytes: Option<i64>) -> Database {
    Database {
        id: database.id,
        host: database.host.reference(),
        name: database.name,
        note: database.note,
        username: database.username,
        connect_from: database.connect_from,
        // One being deleted is never shown.
        status: database.status.unwrap_or(DatabaseStatus::Creating),
        size_bytes,
        created_at: database.created_at,
    }
}

/// The bytes of each ready database, without those whose host does not answer in time.
async fn sizes(state: &AppState, all: &[store::Database]) -> HashMap<Uuid, i64> {
    let mut hosts: HashMap<Uuid, Vec<&store::Database>> = HashMap::new();
    for database in all {
        if database.status == Some(DatabaseStatus::Ready) {
            hosts.entry(database.host.id).or_default().push(database);
        }
    }
    let asked = hosts.into_values().map(|there| async move {
        let host = &there[0].host;
        let names: Vec<&str> = there.iter().map(|d| d.name.as_str()).collect();
        let found = within(SIZES, async {
            let (mut session, _slot) = databases::connect(state, host).await?;
            let found = session.sizes(&names).await?;
            session.close().await;
            Ok(found)
        })
        .await;
        let found: HashMap<String, i64> = match found {
            Ok(found) => found.into_iter().collect(),
            Err(failure) => {
                tracing::warn!(
                    host = %host.name,
                    cause = %failure.describe(),
                    "could not read the sizes of databases"
                );
                return Vec::new();
            }
        };
        there
            .iter()
            .map(|d| (d.id, found.get(&d.name).copied().unwrap_or(0)))
            .collect()
    });
    join_all(asked).await.into_iter().flatten().collect()
}

/// A server's databases, newest first, how many it may have and on which hosts.
#[utoipa::path(
    get,
    path = "/servers/{id}/databases",
    tag = "databases",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The databases", body = DatabaseList),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn list_databases(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<DatabaseList>, Problem> {
    load_for(&state, &caller, id, Permission::DatabasesRead).await?;
    let (limit, hosts) = store::limit_and_hosts(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let all = store::list(&state.db, id).await?;
    let sizes = sizes(&state, &all).await;
    Ok(Json(DatabaseList {
        items: all
            .into_iter()
            .map(|database| {
                let size = sizes.get(&database.id).copied();
                view(database, size)
            })
            .collect(),
        limit,
        hosts: hosts.iter().map(store::Host::reference).collect(),
    }))
}

fn field(field: &str, message: &str) -> FieldError {
    FieldError {
        field: field.to_owned(),
        message: message.to_owned(),
    }
}

/// `%`, an IPv4 address, or one whose last parts are `%`.
fn valid_from(from: &str) -> bool {
    if from == "%" || from.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    let parts: Vec<&str> = from.split('.').collect();
    let fixed = parts.iter().take_while(|part| **part != "%").count();
    parts.len() == 4
        && fixed > 0
        && parts[fixed..].iter().all(|part| *part == "%")
        && parts[..fixed]
            .iter()
            .all(|part| part.parse::<u8>().is_ok_and(|n| n.to_string() == **part))
}

fn validate(request: &CreateDatabase) -> Result<(), Problem> {
    let mut errors = Vec::new();
    let name = &request.name;
    if name.is_empty()
        || name.len() > MAX_NAME_CHARS
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        errors.push(field("name", "Use 1 to 32 letters, digits or underscores."));
    }
    let note = &request.note;
    if note.chars().count() > MAX_NOTE_CHARS
        || note
            .chars()
            .any(|c| c.is_control() || supervisor::unseen(c))
    {
        errors.push(field("note", "Use at most 100 characters on one line."));
    }
    if !valid_from(&request.connect_from) {
        errors.push(field(
            "connect_from",
            "Use %, an IPv4 address, or one that ends in % such as 172.18.0.%.",
        ));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Problem::validation(errors))
    }
}

/// What to answer when a host did not do something. Only admins are told why.
fn unavailable(admin: bool, failure: &Failure) -> Problem {
    let mut detail = "The database host did not do this. Try again later.".to_owned();
    if admin {
        detail = format!("The database host did not do this: {}", failure.describe());
    }
    Problem::new(ErrorCode::Unavailable, detail)
}

fn note_of(actor: &Actor, action: &'static str, server: &ServerRow) -> Note {
    Note::server(
        actor,
        action,
        Some(ActivityArea::Data),
        server.id,
        &server.name,
    )
}

/// Make a database and its user.
#[utoipa::path(
    post,
    path = "/servers/{id}/databases",
    tag = "databases",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = CreateDatabase,
    responses(
        (status = 201, description = "Created", body = Database),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The name is taken, the limit is reached, or there is no host", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The host did not make it", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn create_database(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<CreateDatabase>,
) -> Result<(StatusCode, Json<Database>), Problem> {
    let (server, access) = load_for(&state, &caller, id, Permission::DatabasesWrite).await?;
    validate(&request)?;
    let admin = access.is_admin();
    // A task of its own, so that a caller who goes away cannot leave it half made.
    tokio::spawn(make(state, actor, server, request, admin))
        .await
        .map_err(|error| Problem::internal(&error))?
        .map(|made| (StatusCode::CREATED, Json(made)))
}

async fn make(
    state: AppState,
    actor: Actor,
    server: ServerRow,
    request: CreateDatabase,
    admin: bool,
) -> Result<Database, Problem> {
    let id = Uuid::now_v7();
    let random = |alphabet, length| {
        databases::random_text(alphabet, length)
            .map_err(|failure| Problem::internal(&failure.describe()))
    };
    let username = format!("u{}", random(USER_CHARS, 15)?);
    let password = random(PASSWORD_CHARS, 32)?;
    let sealed = state
        .secret_key()
        .and_then(|key| key.seal(id, password.as_bytes()))
        .map_err(|error| Problem::internal(&error))?;
    let simple = server.id.simple().to_string();
    let name = format!("s{}_{}", &simple[simple.len() - 12..], request.name);
    // Held before the row is there, or it would be taken for one that was cut short.
    let turn = state.databases.take(id).await;
    let host = store::insert(
        &state.db,
        &NewDatabase {
            id,
            server_id: server.id,
            host_id: request.host_id,
            name: &name,
            note: &request.note,
            username: &username,
            password: &sealed,
            connect_from: &request.connect_from,
        },
    )
    .await
    .map_err(|error| match error {
        CreateError::NoServer => Problem::not_found(),
        CreateError::NameTaken => Problem::new(
            ErrorCode::NameTaken,
            "This server has a database with that name, or one that is still being deleted.",
        ),
        CreateError::Limit => Problem::new(
            ErrorCode::DatabaseLimit,
            "This server may have no more databases.",
        ),
        CreateError::Deleting => conflict(
            "Too many databases of this server are still being deleted. Try again when they are gone.",
        ),
        CreateError::NoHost => conflict("There is no database host for this server."),
        CreateError::BadHost => {
            Problem::validation(vec![field("host_id", "This server cannot use that host.")])
        }
        CreateError::Db(error) => error.into(),
    })?;
    let made = within(CHANGE, async {
        let (mut session, _slot) = databases::connect(&state, &host).await?;
        session
            .create(id, &name, &username, &request.connect_from, &password)
            .await?;
        session.close().await;
        Ok(())
    })
    .await;
    let note = note_of(&actor, "database.create", &server).with("name", name.as_str());
    let outcome = match made {
        Ok(()) => match store::ready(&state.db, id, &note).await {
            Ok(true) => Ok(()),
            // Deleted while it was being made.
            Ok(false) => Err(Problem::not_found()),
            Err(error) => Err(error.into()),
        },
        Err(failure) => {
            tracing::warn!(
                database = %name,
                host = %host.name,
                cause = %failure.describe(),
                "could not make a database"
            );
            Err(unavailable(admin, &failure))
        }
    };
    drop(turn);
    if let Err(problem) = outcome {
        // shortcut: if this write fails too, the row stays `creating` until a restart or until
        // someone deletes it; upgrade when that is seen.
        if let Err(error) = store::mark_deleting(&state.db, id, None).await {
            tracing::warn!(database = %name, %error, "could not undo a database");
        }
        tokio::spawn(databases::remove_now(state, id));
        return Err(problem);
    }
    let database = store::get(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok(view(database, Some(0)))
}

/// The two IDs of an address. One that is not an ID names nothing.
fn ids((server, database): (String, String)) -> Result<(Uuid, Uuid), Problem> {
    match (Uuid::parse_str(&server), Uuid::parse_str(&database)) {
        (Ok(server), Ok(database)) => Ok((server, database)),
        _ => Err(Problem::not_found()),
    }
}

/// A database of this server that is not being deleted.
async fn find(state: &AppState, server: Uuid, id: Uuid) -> Result<store::Database, Problem> {
    store::get(&state.db, id)
        .await?
        .filter(|database| database.server_id == server && database.status.is_some())
        .ok_or_else(Problem::not_found)
}

/// Delete a database and its user. The name confirms it.
#[utoipa::path(
    delete,
    path = "/servers/{id}/databases/{database}",
    tag = "databases",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("database" = Uuid, Path, description = "The database"),
    ),
    request_body = ConfirmName,
    responses(
        (status = 204, description = "Deleted; the host is told now, or once it answers"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or database", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The name does not match", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn delete_database(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Path(path): Path<(String, String)>,
    ApiJson(request): ApiJson<ConfirmName>,
) -> Result<StatusCode, Problem> {
    let (server_id, id) = ids(path)?;
    let (server, _) = load_for(&state, &caller, server_id, Permission::DatabasesWrite).await?;
    let database = find(&state, server_id, id).await?;
    if request.name != database.name {
        return Err(Problem::validation(vec![field(
            "name",
            "Type the database's name.",
        )]));
    }
    let note = note_of(&actor, "database.delete", &server).with("name", database.name);
    if !store::mark_deleting(&state.db, id, Some(&note)).await? {
        return Err(Problem::not_found());
    }
    tokio::spawn(databases::remove_now(state, id));
    Ok(StatusCode::NO_CONTENT)
}

/// The password of a database's user.
#[utoipa::path(
    get,
    path = "/servers/{id}/databases/{database}/password",
    tag = "databases",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("database" = Uuid, Path, description = "The database"),
    ),
    responses(
        (status = 200, description = "The password", body = DatabasePassword),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or database", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The password was lost", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn view_password(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Path(path): Path<(String, String)>,
) -> Result<Json<DatabasePassword>, Problem> {
    let (server_id, id) = ids(path)?;
    let (server, _) = load_for(&state, &caller, server_id, Permission::DatabasesPassword).await?;
    let database = find(&state, server_id, id).await?;
    let Some(sealed) = database.password else {
        return Err(conflict("The password was lost. Make a new one."));
    };
    let password = state
        .secret_key()
        .and_then(|key| key.open(id, &sealed))
        .map_err(|error| Problem::internal(&error))?;
    let password = String::from_utf8(password).map_err(|error| Problem::internal(&error))?;
    let note = note_of(&actor, "database.password_view", &server).with("name", database.name);
    audit::add(&state.db, &note).await?;
    Ok(Json(DatabasePassword { password }))
}

/// Give a database's user a new password.
#[utoipa::path(
    post,
    path = "/servers/{id}/databases/{database}/password",
    tag = "databases",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("database" = Uuid, Path, description = "The database"),
    ),
    responses(
        (status = 200, description = "The new password", body = DatabasePassword),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or database", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The database is still being made", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The host did not take it", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn renew_password(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Path(path): Path<(String, String)>,
) -> Result<Json<DatabasePassword>, Problem> {
    let (server_id, id) = ids(path)?;
    let (server, access) =
        load_for(&state, &caller, server_id, Permission::DatabasesPassword).await?;
    find(&state, server_id, id).await?;
    let admin = access.is_admin();
    // A task of its own, or the host could have a password that is not stored.
    tokio::spawn(renew(state, actor, server, id, admin))
        .await
        .map_err(|error| Problem::internal(&error))?
        .map(Json)
}

async fn renew(
    state: AppState,
    actor: Actor,
    server: ServerRow,
    id: Uuid,
    admin: bool,
) -> Result<DatabasePassword, Problem> {
    let still_made = || conflict("The database is still being made.");
    if find(&state, server.id, id).await?.status != Some(DatabaseStatus::Ready) {
        return Err(still_made());
    }
    let _turn = state.databases.take(id).await;
    let database = find(&state, server.id, id).await?;
    let password = databases::random_text(PASSWORD_CHARS, 32)
        .map_err(|failure| Problem::internal(&failure.describe()))?;
    let sealed = state
        .secret_key()
        .and_then(|key| key.seal(id, password.as_bytes()))
        .map_err(|error| Problem::internal(&error))?;
    let changed = within(CHANGE, async {
        let (mut session, _slot) = databases::connect(&state, &database.host).await?;
        session
            .set_password(&database.username, &database.connect_from, &password)
            .await?;
        session.close().await;
        Ok(())
    })
    .await;
    if let Err(failure) = changed {
        tracing::warn!(
            database = %database.name,
            host = %database.host.name,
            cause = %failure.describe(),
            "could not change the password of a database"
        );
        return Err(unavailable(admin, &failure));
    }
    let note = note_of(&actor, "database.password", &server).with("name", database.name);
    if !store::set_password(&state.db, id, &sealed, &note).await? {
        return Err(Problem::not_found());
    }
    Ok(DatabasePassword { password })
}

/// Set how many databases a server may have.
#[utoipa::path(
    patch,
    path = "/servers/{id}/database-settings",
    tag = "databases",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = DatabaseSettings,
    responses(
        (status = 200, description = "The settings", body = DatabaseSettings),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not an admin, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn set_settings(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<DatabaseSettings>,
) -> Result<Json<DatabaseSettings>, Problem> {
    let (server, access) = load(&state, &caller, id).await?;
    // It changes settings, so a key needs the permission for that too.
    if !(access.is_admin() && access.allows(Permission::DatabasesWrite, server.suspended)) {
        return Err(forbidden());
    }
    if !(0..=MAX_LIMIT).contains(&request.limit) {
        return Err(Problem::validation(vec![field(
            "limit",
            "Use a whole number from 0 to 100.",
        )]));
    }
    let note = note_of(&actor, "database.settings", &server).with("limit", request.limit);
    if !store::set_limit(&state.db, id, request.limit, &note).await? {
        return Err(Problem::not_found());
    }
    Ok(Json(request))
}

#[cfg(test)]
mod tests {
    use super::valid_from;

    #[test]
    fn where_a_user_may_connect_from() {
        for good in ["%", "10.0.0.1", "172.18.0.%", "172.18.%.%", "10.%.%.%"] {
            assert!(valid_from(good), "{good}");
        }
        for bad in [
            "",
            "%%",
            "%.%.%.%",
            "10.%.0.1",
            "172.18.%",
            "172.18.0.1%",
            "010.0.0.%",
            "256.0.0.%",
            "localhost",
            "::1",
            "10.0.0.0/8",
            "10.0.0.0/255.0.0.0",
            "10.0.0._",
            "' OR ''='",
        ] {
            assert!(!valid_from(bad), "{bad}");
        }
    }
}
