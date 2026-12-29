//! S3-compatible storage for backups: the panel's own, for admins, and each person's. As
//! `docs/api/backups.md` describes it.
//!
//! `owner` is None for the panel's own. Storage of another owner is not there, for anyone.

use std::time::Instant;

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{
    ErrorCode, FieldError,
    account::TargetKind,
    backups::{BackupStorage, CreateBackupStorage, StorageTest, UpdateBackupStorage},
};
use kurogane_db::{
    audit::{Actor, Note},
    backups::{self as db, StorageChange, StorageRow},
};
use time::OffsetDateTime;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::servers::Id;
use crate::{
    AppState, Problem,
    auth::{AdminUser, SessionUser},
    backups::storage::{Fault, Storage, parse_endpoint},
    extract::ApiJson,
    supervisor,
};

/// How much storage a person may set up.
const MOST: i64 = 10;
/// Leaves room for the names of the objects, of which S3 takes 1024 bytes.
const MAX_PREFIX_BYTES: usize = 512;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_storage, create_storage))
        .routes(routes!(update_storage, delete_storage))
        .routes(routes!(test_storage))
        .routes(routes!(list_own_storage, create_own_storage))
        .routes(routes!(update_own_storage, delete_own_storage))
        .routes(routes!(test_own_storage))
}

fn view(row: StorageRow) -> BackupStorage {
    BackupStorage {
        id: row.id,
        name: row.name,
        endpoint: row.endpoint,
        region: row.region,
        bucket: row.bucket,
        prefix: row.prefix,
        path_style: row.path_style,
        access_key_id: row.access_key_id,
        secret_set: row.secret_key.is_some(),
        backups: row.backups,
        created_at: row.created_at,
    }
}

fn wrong(field: &str, message: impl Into<String>) -> FieldError {
    FieldError {
        field: field.to_owned(),
        message: message.into(),
    }
}

fn plain(text: &str, also: &[u8]) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_alphanumeric() || also.contains(&b))
}

/// Without slashes around it, and with one at the end unless it is empty.
fn parse_prefix(text: &str) -> Option<String> {
    let prefix = text.trim_matches('/');
    if prefix.is_empty() {
        return Some(String::new());
    }
    let sound = prefix.len() < MAX_PREFIX_BYTES
        && plain(prefix, b"-_./")
        && prefix
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".."));
    sound.then(|| format!("{prefix}/"))
}

/// The settings as they are stored, or everything that is wrong with them.
fn checked(mut row: StorageRow, secret: Option<&str>) -> Result<StorageRow, Problem> {
    let mut errors = Vec::new();
    row.name = row.name.trim().to_owned();
    let visible = |c: char| !c.is_control() && !supervisor::unseen(c);
    if !(1..=64).contains(&row.name.chars().count()) || !row.name.chars().all(visible) {
        errors.push(wrong("name", "Use 1 to 64 visible characters."));
    }
    match parse_endpoint(&row.endpoint, row.owner_id.is_none()) {
        Ok(endpoint) => row.endpoint = endpoint,
        Err(message) => errors.push(wrong("endpoint", message)),
    }
    if !(1..=64).contains(&row.region.len()) || !plain(&row.region, b"-_") {
        errors.push(wrong("region", "Use a region such as eu-west-2, or auto."));
    }
    // It becomes a part of the address.
    if !(3..=63).contains(&row.bucket.len())
        || !plain(&row.bucket, b"-_.")
        || !row.bucket.starts_with(|c: char| c.is_ascii_alphanumeric())
        || row.bucket.contains("..")
    {
        errors.push(wrong(
            "bucket",
            "Use 3 to 63 letters, digits, dots, dashes and underscores.",
        ));
    }
    match parse_prefix(&row.prefix) {
        Some(prefix) => row.prefix = prefix,
        None => errors.push(wrong(
            "prefix",
            "Use letters, digits, dots, dashes, underscores and single slashes.",
        )),
    }
    let key = |text: &str, most| {
        (1..=most).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic())
    };
    if !key(&row.access_key_id, 256) {
        errors.push(wrong("access_key_id", "Enter the access key ID."));
    }
    if secret.is_some_and(|secret| !key(secret, 1024)) {
        errors.push(wrong("secret_access_key", "Enter the secret access key."));
    }
    if errors.is_empty() {
        Ok(row)
    } else {
        Err(Problem::validation(errors))
    }
}

/// Seals the new secret into the row, if there is one, and tries the storage out.
async fn sealed(
    state: &AppState,
    mut row: StorageRow,
    secret: Option<&str>,
) -> Result<StorageRow, Problem> {
    if let Some(secret) = secret {
        let sealed = state
            .secret_key()
            .and_then(|key| key.seal(row.id, secret.as_bytes()))
            .map_err(|e| Problem::internal(&e))?;
        row.secret_key = Some(sealed);
    }
    let refused = |fault: Fault| {
        let mut problem = Problem::validation(Vec::new());
        match fault.field {
            Some(field) => problem.errors.push(wrong(field, fault.say)),
            None => problem.detail = fault.say,
        }
        problem
    };
    let storage = Storage::of(state, &row).map_err(refused)?;
    storage.check(&row.prefix).await.map_err(refused)?;
    Ok(row)
}

fn done(change: StorageChange) -> Result<(), Problem> {
    Err(match change {
        StorageChange::Done => return Ok(()),
        StorageChange::NameTaken => Problem::new(
            ErrorCode::NameTaken,
            "There is storage of that name already.",
        ),
        StorageChange::TooMany => Problem::new(
            ErrorCode::Conflict,
            "You have 10 already. Delete one that you do not use.",
        ),
        StorageChange::InUse => in_use(),
        StorageChange::Changed => Problem::new(
            ErrorCode::Conflict,
            "It was changed in the meantime. Look at it again.",
        ),
    })
}

fn in_use() -> Problem {
    Problem::new(
        ErrorCode::StorageInUse,
        "Backups are stored there or still being removed, or a server is set to use it.",
    )
}

async fn find(state: &AppState, owner: Option<Uuid>, id: Uuid) -> Result<StorageRow, Problem> {
    db::storage(&state.db, id)
        .await?
        .filter(|row| row.owner_id == owner)
        .ok_or_else(Problem::not_found)
}

fn note(actor: &Actor, action: &'static str, row: &StorageRow) -> Note {
    let kind = TargetKind::BackupStorage;
    Note::admin(actor, action, kind, row.id, row.name.clone())
}

async fn list(state: &AppState, owner: Option<Uuid>) -> Result<Json<Vec<BackupStorage>>, Problem> {
    let rows = db::storages(&state.db, owner).await?;
    Ok(Json(rows.into_iter().map(view).collect()))
}

/// Trying storage out connects to an address of someone's choice, so nobody may do it endlessly.
fn count_try(state: &AppState, user: Uuid) -> Result<(), Problem> {
    state
        .backups
        .tests
        .take(user, Instant::now())
        .map_err(Problem::rate_limited)
}

async fn create(
    state: &AppState,
    owner: Option<Uuid>,
    user: Uuid,
    actor: &Actor,
    request: CreateBackupStorage,
) -> Result<(StatusCode, Json<BackupStorage>), Problem> {
    let row = StorageRow {
        id: Uuid::now_v7(),
        owner_id: owner,
        name: request.name,
        endpoint: request.endpoint,
        region: request.region,
        bucket: request.bucket,
        prefix: request.prefix,
        path_style: request.path_style,
        access_key_id: request.access_key_id,
        secret_key: None,
        // To the microsecond, which is all PostgreSQL keeps.
        created_at: OffsetDateTime::now_utc().truncate_to_microsecond(),
        backups: 0,
    };
    let secret = Some(request.secret_access_key.as_str());
    let row = checked(row, secret)?;
    // Before anything is written there. Storing it decides.
    let has = db::storages(&state.db, owner).await?;
    if owner.is_some() && has.len() as i64 >= MOST {
        done(StorageChange::TooMany)?;
    }
    count_try(state, user)?;
    let row = sealed(state, row, secret).await?;
    let note = note(actor, "backup_storage.create", &row);
    done(db::add_storage(&state.db, &row, MOST, &note).await?)?;
    Ok((StatusCode::CREATED, Json(view(row))))
}

async fn update(
    state: &AppState,
    owner: Option<Uuid>,
    user: Uuid,
    actor: &Actor,
    id: Uuid,
    request: UpdateBackupStorage,
) -> Result<Json<BackupStorage>, Problem> {
    let old = find(state, owner, id).await?;
    let secret = request.secret_access_key.as_deref();
    let kept = old.clone();
    let row = StorageRow {
        name: request.name.unwrap_or(kept.name),
        endpoint: request.endpoint.unwrap_or(kept.endpoint),
        region: request.region.unwrap_or(kept.region),
        bucket: request.bucket.unwrap_or(kept.bucket),
        prefix: request.prefix.unwrap_or(kept.prefix),
        path_style: request.path_style.unwrap_or(kept.path_style),
        access_key_id: request.access_key_id.unwrap_or(kept.access_key_id),
        id: kept.id,
        owner_id: kept.owner_id,
        secret_key: kept.secret_key,
        created_at: kept.created_at,
        backups: kept.backups,
    };
    let row = checked(row, secret)?;
    let moved = row.endpoint != old.endpoint;
    if old.backups > 0 && (moved || row.bucket != old.bucket || row.prefix != old.prefix) {
        return Err(in_use());
    }
    // Or whoever took over a session could have requests signed for an address of their own.
    if moved && secret.is_none() {
        return Err(Problem::validation(vec![wrong(
            "secret_access_key",
            "Enter the secret again for the new address.",
        )]));
    }
    count_try(state, user)?;
    let row = sealed(state, row, secret).await?;
    let note = note(actor, "backup_storage.update", &row);
    done(db::update_storage(&state.db, &old, &row, &note).await?)?;
    // What could not be removed for want of the right key can be now.
    state.backups.retry();
    Ok(Json(view(row)))
}

async fn delete(
    state: &AppState,
    owner: Option<Uuid>,
    actor: &Actor,
    id: Uuid,
) -> Result<StatusCode, Problem> {
    let row = find(state, owner, id).await?;
    let note = note(actor, "backup_storage.delete", &row);
    match db::delete_storage(&state.db, id, &note).await? {
        // It went in the meantime.
        StorageChange::Changed => Err(Problem::not_found()),
        change => done(change).map(|()| StatusCode::NO_CONTENT),
    }
}

async fn test(
    state: &AppState,
    owner: Option<Uuid>,
    user: Uuid,
    id: Uuid,
) -> Result<Json<StorageTest>, Problem> {
    let row = find(state, owner, id).await?;
    count_try(state, user)?;
    let tried = match Storage::of(state, &row) {
        Ok(storage) => storage.check(&row.prefix).await,
        Err(fault) => Err(fault),
    };
    let problem = tried.err().map(|fault| fault.say);
    Ok(Json(StorageTest {
        ok: problem.is_none(),
        problem,
    }))
}

/// List the panel's backup storage.
#[utoipa::path(
    get,
    path = "/admin/backup-storage",
    tag = "backups",
    responses(
        (status = 200, description = "The storage, by name", body = Vec<BackupStorage>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_storage(
    State(state): State<AppState>,
    _: AdminUser,
) -> Result<Json<Vec<BackupStorage>>, Problem> {
    list(&state, None).await
}

/// Add to the panel's backup storage. It is tried out first.
#[utoipa::path(
    post,
    path = "/admin/backup-storage",
    tag = "backups",
    request_body = CreateBackupStorage,
    responses(
        (status = 201, description = "Added", body = BackupStorage),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted, or the storage does not work", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn create_storage(
    State(state): State<AppState>,
    AdminUser { user, actor, .. }: AdminUser,
    ApiJson(request): ApiJson<CreateBackupStorage>,
) -> Result<(StatusCode, Json<BackupStorage>), Problem> {
    create(&state, None, user.id, &actor, request).await
}

/// Change the panel's backup storage. It is tried out first.
#[utoipa::path(
    patch,
    path = "/admin/backup-storage/{id}",
    tag = "backups",
    params(("id" = Uuid, Path, description = "The storage")),
    request_body = UpdateBackupStorage,
    responses(
        (status = 200, description = "The storage as it is now", body = BackupStorage),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such storage, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`, or `storage_in_use` for a new place while backups are stored there", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted, or the storage does not work", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn update_storage(
    State(state): State<AppState>,
    AdminUser { user, actor, .. }: AdminUser,
    Id(id): Id,
    ApiJson(request): ApiJson<UpdateBackupStorage>,
) -> Result<Json<BackupStorage>, Problem> {
    update(&state, None, user.id, &actor, id, request).await
}

/// Delete the panel's backup storage.
#[utoipa::path(
    delete,
    path = "/admin/backup-storage/{id}",
    tag = "backups",
    params(("id" = Uuid, Path, description = "The storage")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such storage, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Backups are stored there, or a server is set to use it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_storage(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    delete(&state, None, &actor, id).await
}

/// Try the panel's backup storage out.
#[utoipa::path(
    post,
    path = "/admin/backup-storage/{id}/test",
    tag = "backups",
    params(("id" = Uuid, Path, description = "The storage")),
    responses(
        (status = 200, description = "Whether it works", body = StorageTest),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such storage, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn test_storage(
    State(state): State<AppState>,
    AdminUser { user, .. }: AdminUser,
    Id(id): Id,
) -> Result<Json<StorageTest>, Problem> {
    test(&state, None, user.id, id).await
}

/// List your own backup storage.
#[utoipa::path(
    get,
    path = "/account/backup-storage",
    tag = "account",
    responses(
        (status = 200, description = "The storage, by name", body = Vec<BackupStorage>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_own_storage(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
) -> Result<Json<Vec<BackupStorage>>, Problem> {
    list(&state, Some(user.id)).await
}

/// Add to your own backup storage. It is tried out first.
#[utoipa::path(
    post,
    path = "/account/backup-storage",
    tag = "account",
    request_body = CreateBackupStorage,
    responses(
        (status = 201, description = "Added", body = BackupStorage),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`, or `conflict` when there are 10 already", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted, or the storage does not work", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn create_own_storage(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    ApiJson(request): ApiJson<CreateBackupStorage>,
) -> Result<(StatusCode, Json<BackupStorage>), Problem> {
    create(&state, Some(user.id), user.id, &actor, request).await
}

/// Change your own backup storage. It is tried out first.
#[utoipa::path(
    patch,
    path = "/account/backup-storage/{id}",
    tag = "account",
    params(("id" = Uuid, Path, description = "The storage")),
    request_body = UpdateBackupStorage,
    responses(
        (status = 200, description = "The storage as it is now", body = BackupStorage),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such storage of yours", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`, or `storage_in_use` for a new place while backups are stored there", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted, or the storage does not work", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn update_own_storage(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    Id(id): Id,
    ApiJson(request): ApiJson<UpdateBackupStorage>,
) -> Result<Json<BackupStorage>, Problem> {
    update(&state, Some(user.id), user.id, &actor, id, request).await
}

/// Delete your own backup storage.
#[utoipa::path(
    delete,
    path = "/account/backup-storage/{id}",
    tag = "account",
    params(("id" = Uuid, Path, description = "The storage")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such storage of yours", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Backups are stored there, or a server is set to use it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_own_storage(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    delete(&state, Some(user.id), &actor, id).await
}

/// Try your own backup storage out.
#[utoipa::path(
    post,
    path = "/account/backup-storage/{id}/test",
    tag = "account",
    params(("id" = Uuid, Path, description = "The storage")),
    responses(
        (status = 200, description = "Whether it works", body = StorageTest),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such storage of yours", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn test_own_storage(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
    Id(id): Id,
) -> Result<Json<StorageTest>, Problem> {
    test(&state, Some(user.id), user.id, id).await
}

#[cfg(test)]
mod tests {
    use super::parse_prefix;

    #[test]
    fn a_prefix_is_empty_or_ends_in_a_slash() {
        for (text, stored) in [
            ("", Some("")),
            ("/", Some("")),
            ("panel", Some("panel/")),
            ("/a/b/", Some("a/b/")),
            ("a//b", None),
            ("a/../b", None),
            ("a b", None),
            ("a?b", None),
        ] {
            assert_eq!(parse_prefix(text).as_deref(), stored, "{text}");
        }
    }
}
