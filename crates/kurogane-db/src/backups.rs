//! Backups and the storage they go to.
//!
//! A row stands for whatever may be stored of a backup, so it is written before anything is and
//! goes only once nothing is left. Locks are taken in one order: the server, then its backups.

use kurogane_core::{
    api::{Job, JobKind},
    backups::{Backup, BackupStatus, StorageRef},
};
use sqlx::{PgConnection, Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::Note,
    servers::{insert_job, unreadable},
};

/// Of failed backups, how many of a server are kept and listed.
const FAILED_KEPT: i64 = 10;

/// S3-compatible storage. The secret is encrypted, and null once the key to it was lost.
#[derive(Clone)]
pub struct StorageRow {
    pub id: Uuid,
    /// None for the panel's own.
    pub owner_id: Option<Uuid>,
    pub name: String,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub path_style: bool,
    pub access_key_id: String,
    pub secret_key: Option<Vec<u8>>,
    pub created_at: OffsetDateTime,
    /// How many backups have, or may have, something there.
    pub backups: i64,
}

/// The columns of a [`StorageRow`], from `backup_storages t`.
const STORAGE_COLUMNS: &str = "t.id, t.owner_id, t.name, t.endpoint, t.region, t.bucket, t.prefix, \
     t.path_style, t.access_key_id, t.secret_key, t.created_at, \
     (SELECT count(*) FROM backups WHERE storage_id = t.id AND stored) AS backups";

fn storage_from_row(row: &PgRow) -> Result<StorageRow, sqlx::Error> {
    Ok(StorageRow {
        id: row.try_get("id")?,
        owner_id: row.try_get("owner_id")?,
        name: row.try_get("name")?,
        endpoint: row.try_get("endpoint")?,
        region: row.try_get("region")?,
        bucket: row.try_get("bucket")?,
        prefix: row.try_get("prefix")?,
        path_style: row.try_get("path_style")?,
        access_key_id: row.try_get("access_key_id")?,
        secret_key: row.try_get("secret_key")?,
        created_at: row.try_get("created_at")?,
        backups: row.try_get("backups")?,
    })
}

/// The panel's own storage, or that of one person. By name.
pub async fn storages(pool: &PgPool, owner: Option<Uuid>) -> Result<Vec<StorageRow>, DbError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {STORAGE_COLUMNS} FROM backup_storages t \
         WHERE t.owner_id IS NOT DISTINCT FROM $1 ORDER BY lower(t.name)"
    )))
    .bind(owner)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(storage_from_row)
        .collect::<Result<_, _>>()?)
}

async fn storage_in(
    db: &mut PgConnection,
    id: Uuid,
    lock: &str,
) -> Result<Option<StorageRow>, sqlx::Error> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {STORAGE_COLUMNS} FROM backup_storages t WHERE t.id = $1 {lock}"
    )))
    .bind(id)
    .fetch_optional(db)
    .await?;
    row.as_ref().map(storage_from_row).transpose()
}

/// Whoever it belongs to: check `owner_id` before showing it to anyone.
pub async fn storage(pool: &PgPool, id: Uuid) -> Result<Option<StorageRow>, DbError> {
    let mut db = pool.acquire().await?;
    Ok(storage_in(&mut db, id, "").await?)
}

#[derive(Debug, Eq, PartialEq)]
pub enum StorageChange {
    Done,
    NameTaken,
    /// The person has as many as they may.
    TooMany,
    /// Backups are stored there, or a server is set to use it.
    InUse,
    /// It was changed or deleted in the meantime.
    Changed,
}

fn name_taken(error: sqlx::Error) -> Result<StorageChange, DbError> {
    if error.as_database_error().and_then(|e| e.constraint()) == Some("backup_storages_name_key") {
        Ok(StorageChange::NameTaken)
    } else {
        Err(error.into())
    }
}

/// Adds storage. A person may have `most`.
pub async fn add_storage(
    pool: &PgPool,
    new: &StorageRow,
    most: i64,
    note: &Note,
) -> Result<StorageChange, DbError> {
    let mut tx = pool.begin().await?;
    if let Some(owner) = new.owner_id {
        // One at a time for each person, so that two cannot both be the last.
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
            .bind(owner)
            .execute(&mut *tx)
            .await?;
        let has: i64 =
            sqlx::query_scalar("SELECT count(*) FROM backup_storages WHERE owner_id = $1")
                .bind(owner)
                .fetch_one(&mut *tx)
                .await?;
        if has >= most {
            return Ok(StorageChange::TooMany);
        }
    }
    let added = sqlx::query(
        "INSERT INTO backup_storages (id, owner_id, name, endpoint, region, bucket, prefix, \
                                      path_style, access_key_id, secret_key, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(new.id)
    .bind(new.owner_id)
    .bind(&new.name)
    .bind(&new.endpoint)
    .bind(&new.region)
    .bind(&new.bucket)
    .bind(&new.prefix)
    .bind(new.path_style)
    .bind(&new.access_key_id)
    .bind(&new.secret_key)
    .bind(new.created_at)
    .execute(&mut *tx)
    .await;
    if let Err(error) = added {
        return name_taken(error);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(StorageChange::Done)
}

/// Replaces `old`, which must still be what is stored, with `new`.
pub async fn update_storage(
    pool: &PgPool,
    old: &StorageRow,
    new: &StorageRow,
    note: &Note,
) -> Result<StorageChange, DbError> {
    let mut tx = pool.begin().await?;
    // Beginning a backup shares this lock, so none can begin at the place it moves away from.
    let Some(now) = storage_in(&mut tx, old.id, "FOR NO KEY UPDATE").await? else {
        return Ok(StorageChange::Changed);
    };
    let place = |row: &StorageRow| (row.endpoint.clone(), row.bucket.clone(), row.prefix.clone());
    let access = |row: &StorageRow| {
        (
            row.region.clone(),
            row.path_style,
            row.access_key_id.clone(),
            row.secret_key.clone(),
        )
    };
    if place(&now) != place(old) || access(&now) != access(old) {
        return Ok(StorageChange::Changed);
    }
    // Counted after the lock was waited for.
    let used: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM backups WHERE storage_id = $1 AND stored)",
    )
    .bind(old.id)
    .fetch_one(&mut *tx)
    .await?;
    if used && place(new) != place(old) {
        return Ok(StorageChange::InUse);
    }
    let updated = sqlx::query(
        "UPDATE backup_storages SET name = $2, endpoint = $3, region = $4, bucket = $5, \
                prefix = $6, path_style = $7, access_key_id = $8, secret_key = $9 WHERE id = $1",
    )
    .bind(old.id)
    .bind(&new.name)
    .bind(&new.endpoint)
    .bind(&new.region)
    .bind(&new.bucket)
    .bind(&new.prefix)
    .bind(new.path_style)
    .bind(&new.access_key_id)
    .bind(&new.secret_key)
    .execute(&mut *tx)
    .await;
    if let Err(error) = updated {
        return name_taken(error);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(StorageChange::Done)
}

pub async fn delete_storage(
    pool: &PgPool,
    id: Uuid,
    note: &Note,
) -> Result<StorageChange, DbError> {
    let mut tx = pool.begin().await?;
    // Servers that have got another owner since do not use it any more.
    sqlx::query(
        "UPDATE servers s SET backup_storage_id = NULL FROM backup_storages t \
         WHERE t.id = $1 AND s.backup_storage_id = t.id AND s.owner_id <> t.owner_id",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    // Failed backups of which nothing is left there do not hold it back.
    sqlx::query(
        "UPDATE backups SET storage_id = NULL, object_key = NULL \
         WHERE storage_id = $1 AND NOT stored",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    match sqlx::query("DELETE FROM backup_storages WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
    {
        Ok(done) if done.rows_affected() == 0 => return Ok(StorageChange::Changed),
        Ok(_) => {}
        // A backup or a server refers to it.
        Err(error)
            if error
                .as_database_error()
                .is_some_and(|e| e.is_foreign_key_violation()) =>
        {
            return Ok(StorageChange::InUse);
        }
        Err(error) => return Err(error.into()),
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(StorageChange::Done)
}

/// What a server is set to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settings {
    pub storage: Option<StorageRef>,
    pub limit: i16,
    pub used: i64,
}

/// A person's storage no longer fits a server that has got another owner. It then counts as if
/// it were not set.
macro_rules! fits {
    () => {
        "(t.owner_id IS NULL OR t.owner_id = s.owner_id)"
    };
}

async fn settings_in(
    db: &mut PgConnection,
    server_id: Uuid,
) -> Result<Option<Settings>, sqlx::Error> {
    let row = sqlx::query(concat!(
        "SELECT s.backup_limit, t.id, t.name, \
                (SELECT count(*) FROM backups b \
                 WHERE b.server_id = s.id AND b.status = 'complete') AS used \
         FROM servers s LEFT JOIN backup_storages t \
           ON t.id = s.backup_storage_id AND ",
        fits!(),
        " WHERE s.id = $1"
    ))
    .bind(server_id)
    .fetch_optional(db)
    .await?;
    row.map(|row| {
        let id: Option<Uuid> = row.try_get("id")?;
        let name: Option<String> = row.try_get("name")?;
        Ok(Settings {
            storage: id.zip(name).map(|(id, name)| StorageRef { id, name }),
            limit: row.try_get("backup_limit")?,
            used: row.try_get("used")?,
        })
    })
    .transpose()
}

pub async fn settings(pool: &PgPool, server_id: Uuid) -> Result<Option<Settings>, DbError> {
    let mut db = pool.acquire().await?;
    Ok(settings_in(&mut db, server_id).await?)
}

/// What `chooser` may have a server of `owner` use: the panel's storage, and their own if the
/// server is theirs.
pub async fn choices(
    pool: &PgPool,
    owner: Uuid,
    chooser: Uuid,
) -> Result<Vec<StorageRef>, DbError> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, name FROM backup_storages \
         WHERE owner_id IS NULL OR (owner_id = $1 AND $1 = $2) \
         ORDER BY owner_id IS NOT NULL, lower(name)",
    )
    .bind(owner)
    .bind(chooser)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name)| StorageRef { id, name })
        .collect())
}

pub enum SettingsChange {
    Done(Settings),
    NoSuchStorage,
    NoServer,
}

/// Changes what is given. The entry names only what became different.
pub async fn update_settings(
    pool: &PgPool,
    server_id: Uuid,
    chooser: Uuid,
    storage: Option<Option<Uuid>>,
    limit: Option<i16>,
    note: Note,
) -> Result<SettingsChange, DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT 1 FROM servers WHERE id = $1 FOR NO KEY UPDATE")
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    let Some(old) = settings_in(&mut tx, server_id).await? else {
        return Ok(SettingsChange::NoServer);
    };
    let had = old.storage.as_ref().map(|storage| storage.id);
    // What is set already may stay, also when the caller could not choose it.
    if let Some(wanted) = storage.filter(|wanted| *wanted != had) {
        if let Some(id) = wanted {
            // Held until the server refers to it.
            let found: Option<Uuid> = sqlx::query_scalar(
                "SELECT t.id FROM backup_storages t, servers s \
                 WHERE t.id = $1 AND s.id = $2 \
                   AND (t.owner_id IS NULL OR (t.owner_id = s.owner_id AND t.owner_id = $3)) \
                 FOR KEY SHARE OF t",
            )
            .bind(id)
            .bind(server_id)
            .bind(chooser)
            .fetch_optional(&mut *tx)
            .await?;
            if found.is_none() {
                return Ok(SettingsChange::NoSuchStorage);
            }
        }
        sqlx::query("UPDATE servers SET backup_storage_id = $2 WHERE id = $1")
            .bind(server_id)
            .bind(wanted)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(limit) = limit {
        sqlx::query("UPDATE servers SET backup_limit = $2 WHERE id = $1")
            .bind(server_id)
            .bind(limit)
            .execute(&mut *tx)
            .await?;
    }
    let Some(new) = settings_in(&mut tx, server_id).await? else {
        return Ok(SettingsChange::NoServer);
    };
    let mut note = note;
    if new.storage != old.storage {
        let name = new.storage.as_ref().map(|storage| storage.name.clone());
        note = note.with("storage", name);
    }
    if new.limit != old.limit {
        note = note.with("limit", new.limit);
    }
    if new != old {
        note.store(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(SettingsChange::Done(new))
}

/// A backup and what it takes to get at what is stored.
#[derive(Clone, Debug)]
pub struct BackupRow {
    pub shown: Backup,
    pub server_id: Uuid,
    pub node_id: Uuid,
    pub object_key: Option<String>,
    pub sha256: Option<Vec<u8>>,
}

/// Rows that are being deleted are left out.
macro_rules! select_backups {
    ($rest:literal) => {
        concat!(
            "SELECT b.id, b.server_id, b.node_id, b.name, b.status, b.locked, b.scheduled, \
                    b.size_bytes, b.sha256, b.log, b.created_at, b.finished_at, b.object_key, \
                    t.id AS storage_id, t.name AS storage_name, u.username, j.progress \
             FROM backups b \
             LEFT JOIN backup_storages t ON t.id = b.storage_id \
             LEFT JOIN users u ON u.id = b.created_by \
             LEFT JOIN jobs j ON j.id = b.id AND b.status = 'running' \
             WHERE b.status <> 'deleting' AND ",
            $rest
        )
    };
}

fn backup_from_row(row: &PgRow) -> Result<BackupRow, sqlx::Error> {
    let status = match row.try_get::<&str, _>("status")? {
        "running" => BackupStatus::Running,
        "complete" => BackupStatus::Complete,
        "failed" => BackupStatus::Failed,
        _ => return Err(unreadable("backup status")),
    };
    let storage: Option<Uuid> = row.try_get("storage_id")?;
    let storage_name: Option<String> = row.try_get("storage_name")?;
    let sha256: Option<Vec<u8>> = row.try_get("sha256")?;
    Ok(BackupRow {
        shown: Backup {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            status,
            progress: row.try_get("progress")?,
            locked: row.try_get("locked")?,
            size_bytes: row.try_get("size_bytes")?,
            sha256: sha256
                .as_ref()
                .map(|bytes| bytes.iter().map(|byte| format!("{byte:02x}")).collect()),
            storage: storage
                .zip(storage_name)
                .map(|(id, name)| StorageRef { id, name }),
            scheduled: row.try_get("scheduled")?,
            created_by: row.try_get("username")?,
            log: row.try_get("log")?,
            created_at: row.try_get("created_at")?,
            finished_at: row.try_get("finished_at")?,
        },
        server_id: row.try_get("server_id")?,
        node_id: row.try_get("node_id")?,
        object_key: row.try_get("object_key")?,
        sha256,
    })
}

/// Newest first. Of failed ones only the latest are listed.
pub async fn list(
    pool: &PgPool,
    server_id: Uuid,
    before: Option<Uuid>,
    rows: i64,
) -> Result<Vec<Backup>, DbError> {
    let found = sqlx::query(select_backups!(
        "b.server_id = $1 AND ($2::uuid IS NULL OR b.id < $2) \
         AND (b.status <> 'failed' OR b.id IN \
              (SELECT id FROM backups WHERE server_id = $1 AND status = 'failed' \
               ORDER BY id DESC LIMIT $4)) \
         ORDER BY b.id DESC LIMIT $3"
    ))
    .bind(server_id)
    .bind(before)
    .bind(rows)
    .bind(FAILED_KEPT)
    .fetch_all(pool)
    .await?;
    Ok(found
        .iter()
        .map(|row| backup_from_row(row).map(|row| row.shown))
        .collect::<Result<_, _>>()?)
}

async fn find_in(
    db: &mut PgConnection,
    server_id: Uuid,
    id: Uuid,
) -> Result<Option<BackupRow>, sqlx::Error> {
    let row = sqlx::query(select_backups!("b.server_id = $1 AND b.id = $2"))
        .bind(server_id)
        .bind(id)
        .fetch_optional(db)
        .await?;
    row.as_ref().map(backup_from_row).transpose()
}

/// A backup of this server.
pub async fn find(pool: &PgPool, server_id: Uuid, id: Uuid) -> Result<Option<BackupRow>, DbError> {
    let mut db = pool.acquire().await?;
    Ok(find_in(&mut db, server_id, id).await?)
}

/// What an earlier request with the same `Idempotency-Key` made.
pub struct Earlier {
    pub request_hash: Vec<u8>,
    pub backup_id: Uuid,
}

async fn earlier_in(
    db: &mut PgConnection,
    user_id: Uuid,
    key: &str,
) -> Result<Option<Earlier>, sqlx::Error> {
    let found: Option<(Vec<u8>, Uuid)> = sqlx::query_as(
        "SELECT request_hash, backup_id FROM backup_idempotency_keys \
         WHERE user_id = $1 AND key = $2 AND created_at > now() - interval '1 day'",
    )
    .bind(user_id)
    .bind(key)
    .fetch_optional(db)
    .await?;
    Ok(found.map(|(request_hash, backup_id)| Earlier {
        request_hash,
        backup_id,
    }))
}

pub async fn find_earlier(
    pool: &PgPool,
    user_id: Uuid,
    key: &str,
) -> Result<Option<Earlier>, DbError> {
    let mut db = pool.acquire().await?;
    Ok(earlier_in(&mut db, user_id, key).await?)
}

pub struct NewBackup<'a> {
    /// Also of its job.
    pub id: Uuid,
    pub server_id: Uuid,
    pub name: &'a str,
    pub created_by: Option<Uuid>,
    pub schedule_id: Option<Uuid>,
    pub scheduled: bool,
    /// Who sent the `Idempotency-Key`, the key, and the hash of the request.
    pub key: Option<(Uuid, &'a str, &'a [u8])>,
    /// The change it is made before. Such a one stays on the node, and does not count towards
    /// the limit.
    pub change_id: Option<Uuid>,
}

pub enum Creation {
    Created(Box<Backup>, Job),
    /// The key was used by a request that got there first. Nothing was created.
    Repeated(Earlier),
    /// Other work on the server is under way, or it is being installed or deleted.
    Busy,
    /// None that count can make room.
    LimitReached,
    NoServer,
}

/// Stores a backup that is about to be made, and its job.
pub async fn create(pool: &PgPool, new: &NewBackup<'_>, note: &Note) -> Result<Creation, DbError> {
    let mut tx = pool.begin().await?;
    if let Some((user_id, key, hash)) = new.key {
        sqlx::query(
            "DELETE FROM backup_idempotency_keys WHERE created_at <= now() - interval '1 day'",
        )
        .execute(&mut *tx)
        .await?;
        // Waits here while another request with this key is still under way.
        let inserted = sqlx::query(
            "INSERT INTO backup_idempotency_keys (user_id, key, request_hash, backup_id) \
             VALUES ($1, $2, $3, $4) ON CONFLICT (user_id, key) DO NOTHING",
        )
        .bind(user_id)
        .bind(key)
        .bind(hash)
        .bind(new.id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if inserted == 0 {
            return Ok(earlier_in(&mut tx, user_id, key)
                .await?
                .map(Creation::Repeated)
                .ok_or_else(|| unreadable("idempotency key"))?);
        }
    }
    // The lock that opening any other job takes.
    let server = sqlx::query(
        "SELECT node_id, backup_limit, backup_storage_id, \
                desired_state <> 'deleted' AND observed_state <> 'installing' AS free \
         FROM servers WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(new.server_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(server) = server else {
        return Ok(Creation::NoServer);
    };
    let working: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE server_id = $1 AND status IN ('pending', 'running'))",
    )
    .bind(new.server_id)
    .fetch_one(&mut *tx)
    .await?;
    if working || !server.try_get::<bool, _>("free")? {
        return Ok(Creation::Busy);
    }
    let locked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM backups \
         WHERE server_id = $1 AND status = 'complete' AND locked AND change_id IS NULL",
    )
    .bind(new.server_id)
    .fetch_one(&mut *tx)
    .await?;
    if new.change_id.is_none() && locked >= i64::from(server.try_get::<i16, _>("backup_limit")?) {
        return Ok(Creation::LimitReached);
    }
    // Shared until the backup is stored, so that the storage does not move away meanwhile.
    let wanted: Option<Uuid> = server
        .try_get::<Option<Uuid>, _>("backup_storage_id")?
        .filter(|_| new.change_id.is_none());
    let storage: Option<(Uuid, String)> = sqlx::query_as(concat!(
        "SELECT t.id, t.prefix FROM backup_storages t, servers s WHERE t.id = $1 AND s.id = $2 AND ",
        fits!(),
        " FOR SHARE OF t"
    ))
    .bind(wanted)
    .bind(new.server_id)
    .fetch_optional(&mut *tx)
    .await?;
    if wanted.is_some() && storage.is_none() {
        sqlx::query("UPDATE servers SET backup_storage_id = NULL WHERE id = $1")
            .bind(new.server_id)
            .execute(&mut *tx)
            .await?;
    }
    let (storage_id, object_key) = storage
        .map(|(id, prefix)| (id, format!("{prefix}{}/{}.tar.gz", new.server_id, new.id)))
        .unzip();
    // A schedule may have been deleted while it was at work.
    sqlx::query(
        "INSERT INTO backups (id, server_id, node_id, name, storage_id, object_key, created_by, \
                              schedule_id, scheduled, change_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, \
                 (SELECT id FROM schedules WHERE id = $8), $9, $10)",
    )
    .bind(new.id)
    .bind(new.server_id)
    .bind(server.try_get::<Uuid, _>("node_id")?)
    .bind(new.name)
    .bind(storage_id)
    .bind(object_key)
    .bind(new.created_by)
    .bind(new.schedule_id)
    .bind(new.scheduled)
    .bind(new.change_id)
    .execute(&mut *tx)
    .await?;
    let job = insert_job(
        &mut tx,
        new.id,
        JobKind::Backup,
        new.server_id,
        new.created_by,
        None,
        new.change_id,
    )
    .await?;
    let Some(job) = job else {
        return Ok(Creation::Busy);
    };
    note.store(&mut tx).await?;
    let backup = find_in(&mut tx, new.server_id, new.id)
        .await?
        .ok_or_else(|| unreadable("backup"))?;
    tx.commit().await?;
    Ok(Creation::Created(Box::new(backup.shown), job))
}

/// Notes the upload that was begun for a backup. False when the backup has ended meanwhile; the
/// upload is noted even then, so that it is discarded with it.
pub async fn upload_begun(pool: &PgPool, id: Uuid, upload_id: &str) -> Result<bool, DbError> {
    let status: Option<String> =
        sqlx::query_scalar("UPDATE backups SET upload_id = $2 WHERE id = $1 RETURNING status")
            .bind(id)
            .bind(upload_id)
            .fetch_optional(pool)
            .await?;
    Ok(status.as_deref() == Some("running"))
}

/// What is known of a backup's upload while it runs: the storage, the object and the upload.
pub struct Upload {
    pub storage: StorageRow,
    pub object_key: String,
    pub upload_id: Option<String>,
}

fn upload_from_row(row: &PgRow) -> Result<Upload, sqlx::Error> {
    Ok(Upload {
        storage: storage_from_row(row)?,
        object_key: row.try_get("object_key")?,
        upload_id: row.try_get("upload_id")?,
    })
}

/// None when the backup is on the node's own disk, or has ended.
pub async fn upload_of(pool: &PgPool, id: Uuid) -> Result<Option<Upload>, DbError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT b.object_key, b.upload_id, {STORAGE_COLUMNS} \
         FROM backups b JOIN backup_storages t ON t.id = b.storage_id \
         WHERE b.id = $1 AND b.status = 'running'"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(upload_from_row).transpose()?)
}

/// What a node may have an address for: the object that an open job of one of its servers
/// writes, or else, with `download`, the one it reads.
pub async fn transfer_of(
    pool: &PgPool,
    node_id: Uuid,
    job_id: Uuid,
    download: bool,
) -> Result<Option<Upload>, DbError> {
    let which = if download {
        "j.kind = 'restore' AND b.id = j.backup_id AND b.status = 'complete'"
    } else {
        "j.kind = 'backup' AND b.id = j.id AND b.status = 'running'"
    };
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT b.object_key, b.upload_id, {STORAGE_COLUMNS} \
         FROM jobs j \
         JOIN servers s ON s.id = j.server_id AND s.node_id = $2 \
         JOIN backups b ON b.server_id = s.id AND {which} \
         JOIN backup_storages t ON t.id = b.storage_id \
         WHERE j.id = $1 AND j.status IN ('pending', 'running')"
    )))
    .bind(job_id)
    .bind(node_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(upload_from_row).transpose()?)
}

/// What a node says of a backup it has made.
pub struct Made {
    pub size_bytes: i64,
    pub sha256: Vec<u8>,
    pub log: Option<String>,
}

/// Ends a running backup as complete, with its job, and marks the oldest unlocked ones over the
/// limit for deletion. False when it was not running any more.
/// Whether the backup is made before a change.
pub async fn of_change(pool: &PgPool, id: Uuid) -> Result<bool, DbError> {
    Ok(
        sqlx::query_scalar("SELECT change_id IS NOT NULL FROM backups WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?
            .unwrap_or(false),
    )
}

pub async fn complete(
    pool: &PgPool,
    server_id: Uuid,
    id: Uuid,
    made: &Made,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let limit: Option<i16> =
        sqlx::query_scalar("SELECT backup_limit FROM servers WHERE id = $1 FOR NO KEY UPDATE")
            .bind(server_id)
            .fetch_optional(&mut *tx)
            .await?;
    let done = sqlx::query(
        "UPDATE backups SET status = 'complete', size_bytes = $3, sha256 = $4, log = $5, \
                            upload_id = NULL, finished_at = now() \
         WHERE id = $1 AND server_id = $2 AND status = 'running'",
    )
    .bind(id)
    .bind(server_id)
    .bind(made.size_bytes)
    .bind(&made.sha256)
    .bind(&made.log)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let Some(limit) = limit.filter(|_| done == 1) else {
        return Ok(false);
    };
    sqlx::query(
        "UPDATE jobs SET status = 'succeeded', progress = 100, finished_at = now() \
         WHERE id = $1 AND status IN ('pending', 'running')",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    // A backup from before a change replaces the one before it, and only now that it is
    // complete.
    let of_change: bool =
        sqlx::query_scalar("SELECT change_id IS NOT NULL FROM backups WHERE id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if of_change {
        sqlx::query(
            "UPDATE backups SET status = 'deleting' \
             WHERE server_id = $1 AND status = 'complete' AND NOT locked AND id <> $2 \
               AND change_id IS NOT NULL",
        )
        .bind(server_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    } else {
        // Never the new one, even if every other has been locked while it was made.
        sqlx::query(
            "UPDATE backups SET status = 'deleting' WHERE id IN \
                 (SELECT id FROM backups \
                  WHERE server_id = $1 AND status = 'complete' AND NOT locked AND id <> $2 \
                    AND change_id IS NULL \
                  ORDER BY id \
                  LIMIT greatest(0, (SELECT count(*) FROM backups \
                                     WHERE server_id = $1 AND status = 'complete' \
                                       AND change_id IS NULL) - $3) \
                  FOR UPDATE)",
        )
        .bind(server_id)
        .bind(id)
        .bind(i64::from(limit))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// Ends a running backup as failed, with its job. False when it was not running any more. What
/// it left is still to be removed. `told` is the reason that notifications give, if the failure
/// is one to tell of.
pub async fn fail(
    pool: &PgPool,
    server_id: Uuid,
    id: Uuid,
    why: &str,
    told: Option<&str>,
    note: Option<&Note>,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT 1 FROM servers WHERE id = $1 FOR NO KEY UPDATE")
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    let failed = sqlx::query(
        "UPDATE backups SET status = 'failed', log = $3, finished_at = now() \
         WHERE id = $1 AND server_id = $2 AND status = 'running'",
    )
    .bind(id)
    .bind(server_id)
    .bind(why)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if failed == 0 {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE jobs SET status = 'failed', error = $2, finished_at = now() \
         WHERE id = $1 AND status IN ('pending', 'running')",
    )
    .bind(id)
    .bind(why)
    .execute(&mut *tx)
    .await?;
    if let Some(reason) = told {
        crate::notifications::backup_failed(&mut tx, server_id, id, reason).await?;
    }
    if let Some(note) = note {
        note.store(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(true)
}

pub enum Change {
    Done(Box<Backup>),
    NoBackup,
    /// Only what is running or complete can be locked.
    Failed,
}

/// Renames, locks or unlocks a backup. The entry is stored when something became different.
pub async fn update(
    pool: &PgPool,
    server_id: Uuid,
    id: Uuid,
    name: Option<&str>,
    locked: Option<bool>,
    note: Note,
) -> Result<Change, DbError> {
    let mut tx = pool.begin().await?;
    lock(&mut tx, server_id, id).await?;
    let Some(old) = find_in(&mut tx, server_id, id).await? else {
        return Ok(Change::NoBackup);
    };
    if locked == Some(true) && old.shown.status == BackupStatus::Failed {
        return Ok(Change::Failed);
    }
    let mut new = old.shown.clone();
    if let Some(name) = name {
        new.name = name.to_owned();
    }
    if let Some(locked) = locked {
        new.locked = locked;
    }
    let mut note = note.with("name", new.name.clone());
    if new.locked != old.shown.locked {
        note = note.with("locked", new.locked);
    } else if new.name == old.shown.name {
        return Ok(Change::Done(Box::new(new)));
    }
    sqlx::query("UPDATE backups SET name = $2, locked = $3 WHERE id = $1")
        .bind(id)
        .bind(&new.name)
        .bind(new.locked)
        .execute(&mut *tx)
        .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Change::Done(Box::new(new)))
}

async fn lock(db: &mut PgConnection, server_id: Uuid, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT 1 FROM backups WHERE id = $1 AND server_id = $2 FOR UPDATE")
        .bind(id)
        .bind(server_id)
        .execute(db)
        .await?;
    Ok(())
}

#[derive(Debug, Eq, PartialEq)]
pub enum Deletion {
    Marked,
    NoBackup,
    Locked,
    Running,
    Restoring,
}

/// Marks a backup for deletion.
pub async fn delete(
    pool: &PgPool,
    server_id: Uuid,
    id: Uuid,
    note: Note,
) -> Result<Deletion, DbError> {
    let mut tx = pool.begin().await?;
    lock(&mut tx, server_id, id).await?;
    let Some(row) = find_in(&mut tx, server_id, id).await? else {
        return Ok(Deletion::NoBackup);
    };
    if row.shown.locked {
        return Ok(Deletion::Locked);
    }
    if row.shown.status == BackupStatus::Running {
        return Ok(Deletion::Running);
    }
    // A restore locks the backup before its job is stored, so none can slip in. A move takes
    // every backup along; one that is marked just as a move begins is left out at the switch.
    let restoring: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE server_id = $1 \
                        AND (backup_id = $2 OR kind = 'move') AND status IN ('pending', 'running')) \
         OR EXISTS (SELECT 1 FROM backups b JOIN server_changes c ON c.id = b.change_id \
                    WHERE b.id = $2 AND c.finished_at IS NULL)",
    )
    .bind(server_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if restoring {
        return Ok(Deletion::Restoring);
    }
    sqlx::query("UPDATE backups SET status = 'deleting' WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    note.with("name", row.shown.name).store(&mut tx).await?;
    tx.commit().await?;
    Ok(Deletion::Marked)
}

/// Opens the job that restores a complete backup. None when the server is not off, other work
/// on it is under way, or the backup has gone.
pub async fn open_restore(
    pool: &PgPool,
    job_id: Uuid,
    server_id: Uuid,
    backup_id: Uuid,
    user_id: Uuid,
    note: &Note,
    change: Option<Uuid>,
) -> Result<Option<Job>, DbError> {
    let mut tx = pool.begin().await?;
    let off: Option<bool> = sqlx::query_scalar(
        "SELECT desired_state <> 'deleted' \
                AND observed_state IN ('install_failed', 'offline', 'crashed') \
         FROM servers WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(server_id)
    .fetch_optional(&mut *tx)
    .await?;
    lock(&mut tx, server_id, backup_id).await?;
    let backup = find_in(&mut tx, server_id, backup_id).await?;
    let working: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE server_id = $1 AND status IN ('pending', 'running'))",
    )
    .bind(server_id)
    .fetch_one(&mut *tx)
    .await?;
    if off != Some(true)
        || working
        || backup.is_none_or(|row| row.shown.status != BackupStatus::Complete)
    {
        return Ok(None);
    }
    let job = insert_job(
        &mut tx,
        job_id,
        JobKind::Restore,
        server_id,
        Some(user_id),
        Some(backup_id),
        change,
    )
    .await?;
    let Some(job) = job else {
        return Ok(None);
    };
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Some(job))
}

/// A backup of which something may be left that is not wanted any more.
pub struct Leftover {
    pub id: Uuid,
    pub server_id: Uuid,
    pub node_id: Uuid,
    pub storage_id: Option<Uuid>,
    pub object_key: Option<String>,
    pub upload_id: Option<String>,
    /// Whether it was complete once, so that no upload can be left of it.
    pub made: bool,
}

/// Those being deleted, and failed ones that have not been cleaned up.
pub async fn leftovers(pool: &PgPool) -> Result<Vec<Leftover>, DbError> {
    let rows = sqlx::query(
        "SELECT id, server_id, node_id, storage_id, object_key, upload_id, \
                sha256 IS NOT NULL AS made FROM backups \
         WHERE status = 'deleting' OR (status = 'failed' AND stored) ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            Ok::<_, sqlx::Error>(Leftover {
                id: row.try_get("id")?,
                server_id: row.try_get("server_id")?,
                node_id: row.try_get("node_id")?,
                storage_id: row.try_get("storage_id")?,
                object_key: row.try_get("object_key")?,
                upload_id: row.try_get("upload_id")?,
                made: row.try_get("made")?,
            })
        })
        .collect::<Result<_, _>>()?)
}

/// Nothing of this backup is stored any more. A deleted one goes. A failed one stays to be read
/// until there are too many.
pub async fn cleaned_up(pool: &PgPool, id: Uuid) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM backups WHERE id = $1 AND status = 'deleting'")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let server: Option<Uuid> = sqlx::query_scalar(
        "UPDATE backups SET stored = false, upload_id = NULL \
         WHERE id = $1 AND status = 'failed' RETURNING server_id",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM backups WHERE server_id = $1 AND status = 'failed' AND NOT stored \
         AND id NOT IN (SELECT id FROM backups WHERE server_id = $1 AND status = 'failed' \
                        ORDER BY id DESC LIMIT $2)",
    )
    .bind(server)
    .bind(FAILED_KEPT)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}
