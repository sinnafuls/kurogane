//! Installed extensions and what they keep, as `docs/api/extensions.md` describes them.

use sqlx::{PgExecutor, Row as _, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note};

/// The most keys that one extension keeps for one server, and for the panel.
pub const KEYS: i64 = 1000;
/// The failure within ten minutes that switches an extension off.
const FAILURES: i32 = 3;

#[derive(Clone, Debug)]
pub struct Row {
    pub id: String,
    /// JSON.
    pub manifest: String,
    pub hash: String,
    pub grants: Vec<String>,
    /// The settings that were changed, as a JSON object.
    pub settings: String,
    pub enabled: bool,
    pub last_error: Option<String>,
    pub failed_at: Option<OffsetDateTime>,
    pub installed_at: OffsetDateTime,
}

macro_rules! select {
    ($rest:literal) => {
        concat!(
            "SELECT id, manifest::text AS manifest, hash, grants, settings::text AS settings, \
                    enabled, last_error, failed_at, installed_at \
             FROM extensions ",
            $rest
        )
    };
}

fn from_row(row: &PgRow) -> Result<Row, sqlx::Error> {
    Ok(Row {
        id: row.try_get("id")?,
        manifest: row.try_get("manifest")?,
        hash: row.try_get("hash")?,
        grants: row.try_get("grants")?,
        settings: row.try_get("settings")?,
        enabled: row.try_get("enabled")?,
        last_error: row.try_get("last_error")?,
        failed_at: row.try_get("failed_at")?,
        installed_at: row.try_get("installed_at")?,
    })
}

pub async fn list(pool: &PgPool) -> Result<Vec<Row>, DbError> {
    let rows = sqlx::query(select!("ORDER BY id")).fetch_all(pool).await?;
    Ok(rows.iter().map(from_row).collect::<Result<_, _>>()?)
}

pub async fn find(db: impl PgExecutor<'_>, id: &str) -> Result<Option<Row>, DbError> {
    // PostgreSQL text cannot hold NUL, so no extension has such an ID.
    if id.contains('\0') {
        return Ok(None);
    }
    let row = sqlx::query(select!("WHERE id = $1"))
        .bind(id)
        .fetch_optional(db)
        .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

/// The one whose package has this hash.
pub async fn find_by_hash(pool: &PgPool, hash: &str) -> Result<Option<Row>, DbError> {
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let row = sqlx::query(select!("WHERE hash = $1 ORDER BY id LIMIT 1"))
        .bind(hash)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

/// The zip, if it is still the one with this hash.
pub async fn package(pool: &PgPool, id: &str, hash: &str) -> Result<Option<Vec<u8>>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT package FROM extensions WHERE id = $1 AND hash = $2")
            .bind(id)
            .bind(hash)
            .fetch_optional(pool)
            .await?,
    )
}

pub struct New<'a> {
    pub id: &'a str,
    pub version: &'a str,
    pub manifest: &'a str,
    pub package: &'a [u8],
    pub hash: &'a str,
    pub grants: &'a [String],
}

/// Installs one, or replaces the version that is there, which keeps its settings, its storage
/// and whether it is on. `install` and `update` are recorded, one of them.
pub async fn install(
    pool: &PgPool,
    new: &New<'_>,
    install: &Note,
    update: &Note,
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    let inserted: bool = sqlx::query_scalar(
        "INSERT INTO extensions (id, version, manifest, package, hash, grants) \
         VALUES ($1, $2, $3::jsonb, $4, $5, $6) \
         ON CONFLICT (id) DO UPDATE SET version = $2, manifest = $3::jsonb, package = $4, \
             hash = $5, grants = $6, last_error = NULL, failed_at = NULL, failures = '{}', \
             installed_at = now() \
         RETURNING xmax = 0",
    )
    .bind(new.id)
    .bind(new.version)
    .bind(new.manifest)
    .bind(new.package)
    .bind(new.hash)
    .bind(new.grants)
    .fetch_one(&mut *tx)
    .await?;
    if inserted { install } else { update }
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Switches one on or off and stores its changed settings. Switching it on forgets its failures.
/// Each note is stored only if its part is given. False when there is none.
pub async fn update(
    pool: &PgPool,
    id: &str,
    enabled: Option<(bool, &Note)>,
    settings: Option<(&str, &Note)>,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let was: Option<bool> =
        sqlx::query_scalar("SELECT enabled FROM extensions WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(was) = was else {
        return Ok(false);
    };
    if let Some((enabled, note)) = enabled.filter(|(enabled, _)| *enabled != was) {
        sqlx::query(
            "UPDATE extensions SET enabled = $2, \
                 last_error = CASE WHEN $2 THEN NULL ELSE last_error END, \
                 failed_at = CASE WHEN $2 THEN NULL ELSE failed_at END, \
                 failures = CASE WHEN $2 THEN '{}' ELSE failures END \
             WHERE id = $1",
        )
        .bind(id)
        .bind(enabled)
        .execute(&mut *tx)
        .await?;
        note.store(&mut tx).await?;
    }
    if let Some((settings, note)) = settings {
        // The keys that are given take their place; the others stay as they are.
        let changed = sqlx::query(
            "UPDATE extensions SET settings = settings || $2::jsonb \
             WHERE id = $1 AND settings <> settings || $2::jsonb",
        )
        .bind(id)
        .bind(settings)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() > 0 {
            note.store(&mut tx).await?;
        }
    }
    tx.commit().await?;
    Ok(true)
}

/// Removes one with all it keeps. False when there is none.
pub async fn delete(pool: &PgPool, id: &str, note: &Note) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let gone = sqlx::query("DELETE FROM extensions WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if gone.rows_affected() == 0 {
        return Ok(false);
    }
    // So that installing it again does not set schedules going that may have changed since.
    sqlx::query(
        "UPDATE schedule_tasks SET grants = '{}' \
         WHERE kind = 'extension' AND starts_with(value, $1 || '/')",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// Counts a failure of the package with this hash, and switches it off at the third within ten
/// minutes, or `at_once`. `disabled` is recorded when this is what switched it off.
pub async fn fail(
    pool: &PgPool,
    id: &str,
    hash: &str,
    why: &str,
    at_once: bool,
    disabled: &Note,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let found = sqlx::query(
        "SELECT enabled, cardinality(ARRAY(SELECT at FROM unnest(failures) AS at \
                 WHERE at > clock_timestamp() - interval '10 minutes')) AS recent \
         FROM extensions WHERE id = $1 AND hash = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(hash)
    .fetch_optional(&mut *tx)
    .await?;
    // It was removed or replaced while this ran.
    let Some(found) = found else {
        return Ok(false);
    };
    let enabled: bool = found.try_get("enabled")?;
    let recent: i32 = found.try_get("recent")?;
    let off = enabled && (at_once || recent + 1 >= FAILURES);
    sqlx::query(
        "UPDATE extensions SET last_error = $2, failed_at = clock_timestamp(), \
             enabled = enabled AND NOT $3, \
             failures = array_append(ARRAY(SELECT at FROM unnest(failures) AS at \
                 WHERE at > clock_timestamp() - interval '10 minutes' \
                 ORDER BY at DESC LIMIT 2), clock_timestamp()) \
         WHERE id = $1",
    )
    .bind(id)
    .bind(why)
    .bind(off)
    .execute(&mut *tx)
    .await?;
    if off {
        disabled.store(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(off)
}

/// A stored value, as JSON.
pub async fn get(
    pool: &PgPool,
    extension: &str,
    server_id: Option<Uuid>,
    key: &str,
) -> Result<Option<String>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT value::text FROM extension_storage \
         WHERE extension_id = $1 AND server_id IS NOT DISTINCT FROM $2 AND key = $3",
    )
    .bind(extension)
    .bind(server_id)
    .bind(key)
    .fetch_optional(pool)
    .await?)
}

/// Stores `value`, which is JSON, or removes the key when there is none. False when there is no
/// room for one more key, or the extension is gone.
pub async fn set(
    pool: &PgPool,
    extension: &str,
    server_id: Option<Uuid>,
    key: &str,
    value: Option<&str>,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    // So that two that are new at once are counted one after the other.
    let known = sqlx::query("SELECT 1 FROM extensions WHERE id = $1 FOR NO KEY UPDATE")
        .bind(extension)
        .fetch_optional(&mut *tx)
        .await?;
    if known.is_none() {
        return Ok(false);
    }
    let Some(value) = value else {
        sqlx::query(
            "DELETE FROM extension_storage \
             WHERE extension_id = $1 AND server_id IS NOT DISTINCT FROM $2 AND key = $3",
        )
        .bind(extension)
        .bind(server_id)
        .bind(key)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(true);
    };
    let others: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM extension_storage \
         WHERE extension_id = $1 AND server_id IS NOT DISTINCT FROM $2 AND key <> $3",
    )
    .bind(extension)
    .bind(server_id)
    .bind(key)
    .fetch_one(&mut *tx)
    .await?;
    if others >= KEYS {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO extension_storage (extension_id, server_id, key, value) \
         VALUES ($1, $2, $3, $4::jsonb) \
         ON CONFLICT (extension_id, server_id, key) DO UPDATE SET value = $4::jsonb",
    )
    .bind(extension)
    .bind(server_id)
    .bind(key)
    .bind(value)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// The keys that begin with `prefix`.
pub async fn keys(
    pool: &PgPool,
    extension: &str,
    server_id: Option<Uuid>,
    prefix: &str,
) -> Result<Vec<String>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT key FROM extension_storage \
         WHERE extension_id = $1 AND server_id IS NOT DISTINCT FROM $2 AND starts_with(key, $3) \
         ORDER BY key",
    )
    .bind(extension)
    .bind(server_id)
    .bind(prefix)
    .fetch_all(pool)
    .await?)
}
