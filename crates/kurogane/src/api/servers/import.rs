//! Replacing a server's files with those of a directory on another host, read over SFTP by its
//! node, from `docs/api/more-tools.md`. The password is only passed on.

use std::time::Instant;

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{
    ErrorCode, Permission,
    account::ActivityArea,
    api::{ConfirmName, ImportCheck, ImportFingerprint, ImportFromSftp, JobKind, JobStarted},
};
use kurogane_db::{audit::Note, migrations, servers};
use kurogane_proto::v1::{self, backup_request::Operation};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, actions::confirm, conflict, create::field, load_for, node_offline};
use crate::{
    AppState, Problem, auth::CurrentUser, backups, extract::ApiJson, migration::is_fingerprint,
    supervisor,
};

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(check_import))
        .routes(routes!(start_import))
        .routes(routes!(cancel_import))
}

fn invalid(name: &str, message: &str) -> Problem {
    Problem::validation(vec![field(name, message)])
}

fn plain(text: &str, most: usize) -> bool {
    !text.is_empty() && text.len() <= most && !text.chars().any(char::is_control)
}

fn check_address(host: &str, port: u16) -> Result<(), Problem> {
    if !plain(host, 253) || host.chars().any(char::is_whitespace) {
        return Err(invalid("host", "Give a name or an address."));
    }
    if port == 0 {
        return Err(invalid("port", "Use a port from 1 to 65535."));
    }
    Ok(())
}

/// Ask a server's node which host key an SFTP server has, to be confirmed before an import.
#[utoipa::path(
    post,
    path = "/servers/{id}/import/check",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = ImportCheck,
    responses(
        (status = 200, description = "Its host key", body = ImportFingerprint),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "No host key could be read", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Asked too often", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node did not answer", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn check_import(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<ImportCheck>,
) -> Result<Json<ImportFingerprint>, Problem> {
    let (row, _) = load_for(&state, &caller, id, Permission::BackupsRestore).await?;
    check_address(&request.host, request.port)?;
    state
        .host_keys_asked
        .take(caller.id(), Instant::now())
        .map_err(Problem::rate_limited)?;
    let answer = state
        .hub
        .host_key(row.node_id, request.host, request.port, caller.is_admin())
        .await
        .map_err(|_| Problem::new(ErrorCode::NodeOffline, "The node did not answer."))?;
    if !is_fingerprint(&answer.fingerprint) {
        let why = supervisor::clean(&answer.error);
        return Err(invalid(
            "host",
            &format!("The host key could not be read: {why}"),
        ));
    }
    Ok(Json(ImportFingerprint {
        fingerprint: answer.fingerprint,
    }))
}

fn not_now() -> Problem {
    conflict("The server has to be off, with nothing else being done to it.")
}

/// Replace all of a server's files with those of a directory on another host.
#[utoipa::path(
    post,
    path = "/servers/{id}/import",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = ImportFromSftp,
    responses(
        (status = 202, description = "The node is reading the files", body = JobStarted),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The server is not off, or other work on it is under way", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node is not connected", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn start_import(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<ImportFromSftp>,
) -> Result<(StatusCode, Json<JobStarted>), Problem> {
    let (row, _) = load_for(&state, &caller, id, Permission::BackupsRestore).await?;
    confirm(&row, &ConfirmName { name: request.name })?;
    check_address(&request.host, request.port)?;
    if !plain(&request.username, 255) {
        return Err(invalid("username", "Give the username."));
    }
    if request.password.len() > 1024 || request.password.contains('\0') {
        return Err(invalid("password", "Use at most 1024 characters."));
    }
    let directory = request.directory.unwrap_or_else(|| "/".to_owned());
    if !directory.starts_with('/') || !plain(&directory, 4096) {
        return Err(invalid(
            "directory",
            "Give a path that begins with a slash.",
        ));
    }
    if !is_fingerprint(&request.fingerprint) {
        return Err(invalid(
            "fingerprint",
            "Use the host key as SHA256: and base64.",
        ));
    }
    let area = Some(ActivityArea::Settings);
    let note = Note::server(&actor, "server.import", area, id, &row.name)
        .with("host", request.host.as_str());
    let import = Operation::Import(v1::ImportFiles {
        host: request.host,
        port: u32::from(request.port),
        username: request.username,
        password: request.password,
        fingerprint: request.fingerprint,
        directory,
        private_allowed: caller.is_admin(),
    });
    let (db, user_id) = (state.db.clone(), caller.id());
    let open =
        move |job_id| async move { servers::open_import(&db, job_id, id, user_id, &note).await };
    let job = backups::on_stopped_server(&state, &row, import, open, not_now).await?;
    Ok((StatusCode::ACCEPTED, Json(JobStarted { job })))
}

/// Stop an import. The server's files stay as they were.
#[utoipa::path(
    post,
    path = "/servers/{id}/import/cancel",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 202, description = "The node was told to stop"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "No import is under way", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node is not connected", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn cancel_import(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    let (row, _) = load_for(&state, &caller, id, Permission::BackupsRestore).await?;
    let none = || conflict("No import is under way.");
    let job = servers::open_archive_job(&state.db, id)
        .await?
        .filter(|job| job.kind == JobKind::Import)
        .ok_or_else(none)?;
    if migrations::is_copy_job(&state.db, job.id).await? {
        return Err(conflict(
            "This server is being copied from another panel, and is cancelled there.",
        ));
    }
    let cancel = Operation::Cancel(v1::CancelBackup {
        backup_id: job.id.to_string(),
    });
    // How it ended arrives as the job's status.
    state
        .hub
        .backup(row.node_id, None, Uuid::now_v7(), id, cancel)
        .await
        .map_err(|_| node_offline())?;
    Ok(StatusCode::ACCEPTED)
}
