//! A server's backups, as `docs/api/backups.md` describes them.

use axum::{
    Json,
    extract::{FromRequestParts, Path, State},
    http::{HeaderMap, StatusCode, request::Parts},
    response::Response,
};
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    account::ActivityArea,
    api::{ConfirmName, JobStarted, Page},
    backups::{
        Backup, BackupCreated, BackupSettings, BackupStatus, CreateBackup, UpdateBackup,
        UpdateBackupSettings,
    },
};
use kurogane_db::{
    audit::{Actor, Note},
    backups::{self as db, BackupRow, Change, Deletion, Earlier, SettingsChange},
    servers::{self, ServerRow},
};
use sha2::{Digest, Sha256};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{
    Id, actions::confirm, conflict, content, create::idempotency_key, forbidden, load_for,
};
use crate::{
    AppState, Problem,
    api::page::{PageParams, PageRequest},
    auth::{CurrentUser, Reach},
    backups::{self, Begun, Origin},
    extract::ApiJson,
};

const MAX_LIMIT: i16 = 100;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_backups, create_backup))
        .routes(routes!(update_backup, delete_backup))
        .routes(routes!(cancel_backup))
        .routes(routes!(restore_backup))
        .routes(routes!(download_backup))
        .routes(routes!(get_backup_settings, update_backup_settings))
}

/// The server and the backup of an address. What is not an ID names nothing.
struct Ids {
    server: Uuid,
    backup: Uuid,
}

impl<S: Send + Sync> FromRequestParts<S> for Ids {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Problem> {
        let Path((server, backup)) = Path::<(String, String)>::from_request_parts(parts, state)
            .await
            .map_err(|_| Problem::not_found())?;
        let parse = |id: &str| Uuid::parse_str(id).map_err(|_| Problem::not_found());
        Ok(Self {
            server: parse(&server)?,
            backup: parse(&backup)?,
        })
    }
}

fn note(actor: &Actor, action: &'static str, row: &ServerRow) -> Note {
    Note::server(actor, action, Some(ActivityArea::Data), row.id, &row.name)
}

async fn find(state: &AppState, ids: &Ids) -> Result<BackupRow, Problem> {
    db::find(&state.db, ids.server, ids.backup)
        .await?
        .ok_or_else(Problem::not_found)
}

/// List a server's backups, newest first.
#[utoipa::path(
    get,
    path = "/servers/{id}/backups",
    tag = "backups",
    params(("id" = Uuid, Path, description = "The server"), PageParams),
    responses(
        (status = 200, description = "A page of backups", body = Page<Backup>),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad limit or cursor", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_backups(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
    page: PageRequest,
) -> Result<Json<Page<Backup>>, Problem> {
    load_for(&state, &caller, id, Permission::BackupsRead).await?;
    let found = db::list(&state.db, id, page.before, page.rows()).await?;
    Ok(Json(page.page(found, |backup| backup.id)))
}

/// Make a backup.
#[utoipa::path(
    post,
    path = "/servers/{id}/backups",
    tag = "backups",
    params(("id" = Uuid, Path, description = "The server"), ("Idempotency-Key" = Option<String>, Header, description = "The same key and body within a day create nothing new")),
    request_body = CreateBackup,
    responses(
        (status = 202, description = "Stored; the node has been asked for it", body = BackupCreated),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict` with other work, `backup_limit`, or `idempotency_mismatch`", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The name is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node is not connected", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create_backup(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    headers: HeaderMap,
    ApiJson(request): ApiJson<CreateBackup>,
) -> Result<(StatusCode, Json<BackupCreated>), Problem> {
    load_for(&state, &caller, id, Permission::BackupsCreate).await?;
    let key = idempotency_key(&headers)?;
    // Of the server too, as the same body may be sent for another.
    let body = serde_json::to_vec(&(id, &request)).map_err(|e| Problem::internal(&e))?;
    let hash = Sha256::digest(body).to_vec();
    // Before anything else, so that a repeat is answered even when a new one could not be made.
    if let Some(key) = key
        && let Some(earlier) = db::find_earlier(&state.db, caller.id(), key).await?
    {
        return repeat(&state, id, &earlier, &hash).await;
    }
    let by = Origin::Person {
        user_id: caller.id(),
        actor,
    };
    let key = key.map(|key| (key.to_owned(), hash.clone()));
    match backups::begin_once(&state, id, &request.name, by, key).await? {
        Begun::New(backup, job) => {
            let backup = *backup;
            Ok((StatusCode::ACCEPTED, Json(BackupCreated { backup, job })))
        }
        Begun::Repeated(earlier) => repeat(&state, id, &earlier, &hash).await,
    }
}

async fn repeat(
    state: &AppState,
    server_id: Uuid,
    earlier: &Earlier,
    hash: &[u8],
) -> Result<(StatusCode, Json<BackupCreated>), Problem> {
    if earlier.request_hash != hash {
        return Err(Problem::new(
            ErrorCode::IdempotencyMismatch,
            "This Idempotency-Key was used for another request.",
        ));
    }
    let backup = db::find(&state.db, server_id, earlier.backup_id).await?;
    let job = servers::job(&state.db, earlier.backup_id).await?;
    let (Some(backup), Some(job)) = (backup, job) else {
        return Err(conflict(
            "The backup that this Idempotency-Key made has been deleted. \
             To make another, use a new key.",
        ));
    };
    let backup = backup.shown;
    Ok((StatusCode::ACCEPTED, Json(BackupCreated { backup, job })))
}

/// Rename, lock or unlock a backup.
#[utoipa::path(
    patch,
    path = "/servers/{id}/backups/{backup}",
    tag = "backups",
    params(("id" = Uuid, Path, description = "The server"), ("backup" = Uuid, Path, description = "The backup")),
    request_body = UpdateBackup,
    responses(
        (status = 200, description = "The backup as it is now", body = Backup),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or backup, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "A failed backup cannot be locked", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The name is not accepted", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_backup(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    ids: Ids,
    ApiJson(request): ApiJson<UpdateBackup>,
) -> Result<Json<Backup>, Problem> {
    let (row, _) = load_for(&state, &caller, ids.server, Permission::BackupsDelete).await?;
    let name = request
        .name
        .as_deref()
        .map(backups::parse_name)
        .transpose()?;
    let note = note(&actor, "backup.update", &row);
    match db::update(&state.db, row.id, ids.backup, name, request.locked, note).await? {
        Change::Done(backup) => Ok(Json(*backup)),
        Change::NoBackup => Err(Problem::not_found()),
        Change::Failed => Err(conflict("A failed backup cannot be locked.")),
    }
}

/// Delete a backup.
#[utoipa::path(
    delete,
    path = "/servers/{id}/backups/{backup}",
    tag = "backups",
    params(("id" = Uuid, Path, description = "The server"), ("backup" = Uuid, Path, description = "The backup")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or backup, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "It is locked, still being made, or being restored", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_backup(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    ids: Ids,
) -> Result<StatusCode, Problem> {
    let (row, _) = load_for(&state, &caller, ids.server, Permission::BackupsDelete).await?;
    let note = note(&actor, "backup.delete", &row);
    let why = match db::delete(&state.db, row.id, ids.backup, note).await? {
        Deletion::Marked => {
            state.backups.wake();
            return Ok(StatusCode::NO_CONTENT);
        }
        Deletion::NoBackup => return Err(Problem::not_found()),
        Deletion::Locked => "Unlock the backup first.",
        Deletion::Running => "The backup is still being made. Cancel it first.",
        Deletion::Restoring => "The backup is being restored or moved.",
    };
    Err(conflict(why))
}

/// Cancel a backup that is being made.
#[utoipa::path(
    post,
    path = "/servers/{id}/backups/{backup}/cancel",
    tag = "backups",
    params(("id" = Uuid, Path, description = "The server"), ("backup" = Uuid, Path, description = "The backup")),
    responses(
        (status = 204, description = "Cancelled"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or backup, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "It is not running", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn cancel_backup(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    ids: Ids,
) -> Result<StatusCode, Problem> {
    let (row, _) = load_for(&state, &caller, ids.server, Permission::BackupsCreate).await?;
    let backup = find(&state, &ids).await?;
    let note = note(&actor, "backup.cancel", &row).with("name", backup.shown.name);
    if backups::cancel(&state, row.id, ids.backup, &note).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(conflict("The backup is not running."))
    }
}

/// Replace every file of the server with those of a backup.
#[utoipa::path(
    post,
    path = "/servers/{id}/backups/{backup}/restore",
    tag = "backups",
    params(("id" = Uuid, Path, description = "The server"), ("backup" = Uuid, Path, description = "The backup")),
    request_body = ConfirmName,
    responses(
        (status = 202, description = "The restore has begun", body = JobStarted),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or backup, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The server is not off, other work is under way, or the backup is not complete", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The name does not match", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node is not connected", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn restore_backup(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    ids: Ids,
    ApiJson(request): ApiJson<ConfirmName>,
) -> Result<(StatusCode, Json<JobStarted>), Problem> {
    let (row, _) = load_for(&state, &caller, ids.server, Permission::BackupsRestore).await?;
    confirm(&row, &request)?;
    let backup = find(&state, &ids).await?;
    let note = note(&actor, "backup.restore", &row).with("name", backup.shown.name.clone());
    let job = backups::restore(&state, &row, &backup, caller.id(), note, None).await?;
    Ok((StatusCode::ACCEPTED, Json(JobStarted { job })))
}

/// Download a backup.
#[utoipa::path(
    get,
    path = "/servers/{id}/backups/{backup}/content",
    tag = "backups",
    params(("id" = Uuid, Path, description = "The server"), ("backup" = Uuid, Path, description = "The backup")),
    responses(
        (status = 200, description = "The archive, a `.tar.gz`", body = Vec<u8>, content_type = "application/octet-stream",
            headers(("ETag" = String, description = "Its SHA-256"), ("Content-Disposition" = String, description = "The file's name"))),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or backup, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "It is not complete", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many transfers", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node or the storage could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn download_backup(
    State(state): State<AppState>,
    current: CurrentUser,
    ids: Ids,
) -> Result<Response, Problem> {
    let permission = Permission::BackupsDownload;
    let (row, _) = load_for(&state, &current.caller, ids.server, permission).await?;
    let backup = find(&state, &ids).await?;
    if backup.shown.status != BackupStatus::Complete {
        return Err(conflict("The backup is not complete."));
    }
    let name = backup.shown.name.clone();
    let note = note(&current.actor, "backup.download", &row).with("name", name);
    content::download_backup(state, &current, &row, &backup, &note).await
}

async fn settings_of(
    state: &AppState,
    row: &ServerRow,
    access: &Reach,
    settings: db::Settings,
    caller: Uuid,
) -> Result<Json<BackupSettings>, Problem> {
    let choices = if access.allows(Permission::BackupsSettings, row.suspended) {
        db::choices(&state.db, row.owner_id, caller).await?
    } else {
        Vec::new()
    };
    Ok(Json(BackupSettings {
        storage: settings.storage,
        limit: settings.limit,
        used: settings.used,
        choices,
    }))
}

/// Read where a server's backups go and how many are kept.
#[utoipa::path(
    get,
    path = "/servers/{id}/backup-settings",
    tag = "backups",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The settings", body = BackupSettings),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn get_backup_settings(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<BackupSettings>, Problem> {
    let (row, access) = load_for(&state, &caller, id, Permission::BackupsRead).await?;
    let settings = db::settings(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    settings_of(&state, &row, &access, settings, caller.id()).await
}

/// Choose where new backups go and, for admins, how many are kept.
#[utoipa::path(
    patch,
    path = "/servers/{id}/backup-settings",
    tag = "backups",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = UpdateBackupSettings,
    responses(
        (status = 200, description = "The settings as they are now", body = BackupSettings),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or not an admin and `limit` was sent, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "No storage that may be chosen, or a bad limit", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_backup_settings(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<UpdateBackupSettings>,
) -> Result<Json<BackupSettings>, Problem> {
    let (row, access) = load_for(&state, &caller, id, Permission::BackupsSettings).await?;
    let wrong = |field: &str, message: &str| {
        Problem::validation(vec![FieldError {
            field: field.into(),
            message: message.into(),
        }])
    };
    if let Some(limit) = request.limit {
        if !access.is_admin() {
            return Err(forbidden());
        }
        if !(0..=MAX_LIMIT).contains(&limit) {
            return Err(wrong("limit", "Use a whole number from 0 to 100."));
        }
    }
    let note = note(&actor, "backup.settings", &row);
    let (storage, limit) = (request.storage_id, request.limit);
    match db::update_settings(&state.db, id, caller.id(), storage, limit, note).await? {
        SettingsChange::Done(settings) => {
            settings_of(&state, &row, &access, settings, caller.id()).await
        }
        SettingsChange::NoSuchStorage => {
            Err(wrong("storage_id", "This server cannot use that storage."))
        }
        SettingsChange::NoServer => Err(Problem::not_found()),
    }
}
