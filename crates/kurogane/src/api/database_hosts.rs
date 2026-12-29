//! The MySQL and MariaDB servers that databases are made on, as `docs/api/databases.md`
//! describes them.

use std::time::Duration;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use kurogane_core::{
    ErrorCode, FieldError,
    account::TargetKind,
    databases::{CreateDatabaseHost, DatabaseHost, DatabaseHostTest, UpdateDatabaseHost},
};
use kurogane_db::{
    audit::{Actor, Note},
    databases::{self as store, Host, HostError},
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::nodes::is_host;
use crate::{
    AppState, Problem,
    auth::AdminUser,
    databases::{self, Failure, Login, Session, within},
    extract::ApiJson,
};

const MAX_NAME_CHARS: usize = 64;
const MAX_USERNAME_CHARS: usize = 128;
const MAX_PASSWORD_CHARS: usize = 512;
/// Signing in and trying out what the account may do.
const TRY: Duration = Duration::from_secs(10);

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_database_hosts, create_database_host))
        .routes(routes!(update_database_host, delete_database_host))
        .routes(routes!(test_database_host))
}

/// List the database hosts.
#[utoipa::path(
    get,
    path = "/admin/database-hosts",
    tag = "databases",
    responses(
        (status = 200, description = "The hosts, by name", body = Vec<DatabaseHost>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn list_database_hosts(
    _: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<DatabaseHost>>, Problem> {
    Ok(Json(store::admin_hosts(&state.db, None).await?))
}

/// Add a database host. The panel signs in first.
#[utoipa::path(
    post,
    path = "/admin/database-hosts",
    tag = "databases",
    request_body = CreateDatabaseHost,
    responses(
        (status = 201, description = "Added", body = DatabaseHost),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The name is taken", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid, or signing in did not work", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn create_database_host(
    AdminUser { actor, .. }: AdminUser,
    State(state): State<AppState>,
    ApiJson(request): ApiJson<CreateDatabaseHost>,
) -> Result<(StatusCode, Json<DatabaseHost>), Problem> {
    let mut host = Host {
        id: Uuid::now_v7(),
        name: request.name,
        address: request.address,
        port: request.port,
        public_address: request.public_address,
        public_port: request.public_port,
        tls: request.tls,
        username: request.username,
        password: None,
        node_id: request.node_id,
    };
    validate(&host, Some(&request.password))?;
    try_out(&host, &request.password).await?;
    host.password = Some(seal(&state, host.id, &request.password)?);
    let note = note_of(&actor, "database_host.create", &host);
    store::insert_host(&state.db, &host, &note)
        .await
        .map_err(refused)?;
    Ok((StatusCode::CREATED, Json(one(&state, host.id).await?)))
}

/// Change a database host. The panel signs in first.
#[utoipa::path(
    patch,
    path = "/admin/database-hosts/{id}",
    tag = "databases",
    params(("id" = Uuid, Path, description = "The host")),
    request_body = UpdateDatabaseHost,
    responses(
        (status = 200, description = "The host", body = DatabaseHost),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such host, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The name is taken, or the host has databases", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid, or signing in did not work", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn update_database_host(
    AdminUser { actor, .. }: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<UpdateDatabaseHost>,
) -> Result<Json<DatabaseHost>, Problem> {
    let old = load(&state, &id).await?;
    let host = Host {
        id: old.id,
        name: request.name.unwrap_or_else(|| old.name.clone()),
        address: request.address.unwrap_or_else(|| old.address.clone()),
        port: request.port.unwrap_or(old.port),
        public_address: request.public_address.unwrap_or(old.public_address.clone()),
        public_port: request.public_port.unwrap_or(old.public_port),
        tls: request.tls.unwrap_or(old.tls),
        username: request.username.unwrap_or_else(|| old.username.clone()),
        password: old.password.clone(),
        node_id: request.node_id.unwrap_or(old.node_id),
    };
    validate(&host, request.password.as_deref())?;
    // Or the stored password would be sent to wherever the new values point.
    let elsewhere = host.address != old.address || host.port != old.port || host.tls != old.tls;
    if request.password.is_none() && (elsewhere || host.password.is_none()) {
        return Err(Problem::validation(vec![field(
            "password",
            "Enter the password again.",
        )]));
    }
    let password = match &request.password {
        Some(password) => password.clone(),
        None => databases::password_of(&state, &old)
            .map_err(|error| Problem::internal(&error))?
            .unwrap_or_default(),
    };
    try_out(&host, &password).await?;
    let host = Host {
        password: Some(seal(&state, host.id, &password)?),
        ..host
    };
    let note = note_of(&actor, "database_host.update", &host);
    store::update_host(&state.db, &host, &note)
        .await
        .map_err(refused)?;
    Ok(Json(one(&state, host.id).await?))
}

/// Remove a database host that has no databases.
#[utoipa::path(
    delete,
    path = "/admin/database-hosts/{id}",
    tag = "databases",
    params(("id" = Uuid, Path, description = "The host")),
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such host, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The host has databases", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn delete_database_host(
    AdminUser { actor, .. }: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, Problem> {
    let host = load(&state, &id).await?;
    let note = note_of(&actor, "database_host.delete", &host);
    store::delete_host(&state.db, host.id, &note)
        .await
        .map_err(refused)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sign in to a host and see that its account can do what the panel needs.
#[utoipa::path(
    post,
    path = "/admin/database-hosts/{id}/test",
    tag = "databases",
    params(("id" = Uuid, Path, description = "The host")),
    responses(
        (status = 200, description = "What came of it", body = DatabaseHostTest),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such host, or not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn test_database_host(
    _: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<DatabaseHostTest>, Problem> {
    let host = load(&state, &id).await?;
    let password =
        databases::password_of(&state, &host).map_err(|error| Problem::internal(&error))?;
    let (problem, version) = match password {
        Some(password) => {
            let (done, version) = check(&host, &password).await;
            (done.err().map(|failure| explain(&failure).1), version)
        }
        None => (Some("Enter the password again.".to_owned()), None),
    };
    Ok(Json(DatabaseHostTest {
        ok: problem.is_none(),
        problem,
        version,
    }))
}

/// Signs in and tries the account out. The version is there once it signed in.
async fn check(host: &Host, password: &str) -> (Result<(), Failure>, Option<String>) {
    let login = Login {
        address: &host.address,
        port: host.port,
        tls: host.tls,
        username: &host.username,
        password,
    };
    let mut version = None;
    let done = within(TRY, async {
        let mut session = Session::open(&login).await?;
        version = Some(session.version.clone());
        session.check().await?;
        session.close().await;
        Ok(())
    })
    .await;
    if let Err(failure) = &done {
        tracing::warn!(
            host = %host.name,
            cause = %failure.describe(),
            "a database host did not pass its test"
        );
    }
    (done, version)
}

/// The field that a failure is about, and a sentence about it.
fn explain(failure: &Failure) -> (&'static str, String) {
    let cause = failure.describe();
    // Without TLS, sqlx cannot send the password to a MySQL that wants `caching_sha2_password`.
    if cause.contains("RSA auth backend disabled") {
        return (
            "tls",
            "This account needs TLS. Set TLS to required or verified.".to_owned(),
        );
    }
    let field = match failure {
        Failure::Lacks(_) => "username",
        // A certificate that will not do comes as an I/O error, and only its text tells.
        Failure::Sql(sqlx::Error::Tls(_)) => "tls",
        _ if cause.contains("certificate") => "tls",
        _ => match failure.number() {
            Some(1045 | 1698) => "password",
            Some(_) => "username",
            None => "address",
        },
    };
    (field, format!("Signing in did not work: {cause}"))
}

async fn try_out(host: &Host, password: &str) -> Result<(), Problem> {
    check(host, password).await.0.map_err(|failure| {
        let (name, message) = explain(&failure);
        Problem::validation(vec![field(name, &message)])
    })
}

fn field(field: &str, message: &str) -> FieldError {
    FieldError {
        field: field.to_owned(),
        message: message.to_owned(),
    }
}

fn validate(host: &Host, password: Option<&str>) -> Result<(), Problem> {
    let mut errors = Vec::new();
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
    if !host.name.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !host.name.chars().all(allowed)
        || host.name.len() > MAX_NAME_CHARS
    {
        errors.push(field(
            "name",
            "Use 1 to 64 letters, digits, dots, dashes or underscores, starting with a letter or \
             digit.",
        ));
    }
    let addresses = [
        ("address", Some(&host.address)),
        ("public_address", host.public_address.as_ref()),
    ];
    for (name, address) in addresses {
        if address.is_some_and(|address| !is_host(address)) {
            errors.push(field(
                name,
                "Enter a host name or an IP address, without a port.",
            ));
        }
    }
    for (name, port) in [("port", Some(host.port)), ("public_port", host.public_port)] {
        if port == Some(0) {
            errors.push(field(name, "Use a port from 1 to 65535."));
        }
    }
    let text = |value: &str, most: usize| {
        !value.is_empty() && value.chars().count() <= most && !value.chars().any(char::is_control)
    };
    if !text(&host.username, MAX_USERNAME_CHARS) {
        errors.push(field("username", "Enter the account's name."));
    }
    if password.is_some_and(|password| !text(password, MAX_PASSWORD_CHARS)) {
        errors.push(field("password", "Enter the account's password."));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Problem::validation(errors))
    }
}

fn seal(state: &AppState, id: Uuid, password: &str) -> Result<Vec<u8>, Problem> {
    state
        .secret_key()
        .and_then(|key| key.seal(id, password.as_bytes()))
        .map_err(|error| Problem::internal(&error))
}

fn note_of(actor: &Actor, action: &'static str, host: &Host) -> Note {
    Note::admin(
        actor,
        action,
        TargetKind::DatabaseHost,
        host.id,
        host.name.clone(),
    )
}

async fn load(state: &AppState, id: &str) -> Result<Host, Problem> {
    let id = Uuid::parse_str(id).map_err(|_| Problem::not_found())?;
    store::host(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)
}

async fn one(state: &AppState, id: Uuid) -> Result<DatabaseHost, Problem> {
    store::admin_hosts(&state.db, Some(id))
        .await?
        .pop()
        .ok_or_else(Problem::not_found)
}

fn refused(error: HostError) -> Problem {
    match error {
        HostError::NameTaken => Problem::new(ErrorCode::NameTaken, "Another host has that name."),
        HostError::NoNode => Problem::validation(vec![field("node_id", "There is no such node.")]),
        HostError::InUse => Problem::new(
            ErrorCode::HostInUse,
            "The host has databases, or some that are still being deleted.",
        ),
        HostError::NotFound => Problem::not_found(),
        HostError::Db(error) => error.into(),
    }
}
