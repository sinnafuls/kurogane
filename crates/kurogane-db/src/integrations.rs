//! The mod sources and which templates they are for. Their keys are encrypted.

use sqlx::{Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note};

#[derive(Clone)]
pub struct Integration {
    pub source: String,
    pub enabled: bool,
    /// What the key is encrypted for.
    pub id: Uuid,
    /// Sealed, bound to `id`. None without one, or once the key to it was lost.
    pub key: Option<Vec<u8>>,
    pub last_four: Option<String>,
    pub tested_at: Option<OffsetDateTime>,
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settings {
    /// Slugs of templates. None for every Minecraft template.
    pub template_slugs: Option<Vec<String>>,
    pub members_may_install: bool,
    pub backup_first: bool,
}

fn from_row(row: &PgRow) -> Result<Integration, sqlx::Error> {
    Ok(Integration {
        source: row.try_get("source")?,
        enabled: row.try_get("enabled")?,
        id: row.try_get("id")?,
        key: row.try_get("key")?,
        last_four: row.try_get("last_four")?,
        tested_at: row.try_get("tested_at")?,
        problem: row.try_get("problem")?,
    })
}

pub async fn all(pool: &PgPool) -> Result<Vec<Integration>, DbError> {
    let rows = sqlx::query("SELECT * FROM integrations")
        .fetch_all(pool)
        .await?;
    Ok(rows.iter().map(from_row).collect::<Result<_, _>>()?)
}

pub async fn get(pool: &PgPool, source: &str) -> Result<Option<Integration>, DbError> {
    let row = sqlx::query("SELECT * FROM integrations WHERE source = $1")
        .bind(source)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

/// Stores `new` over `old`. False, with nothing stored, when it changed in the meantime.
pub async fn update(
    pool: &PgPool,
    old: &Integration,
    new: &Integration,
    note: &Note,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query(
        "UPDATE integrations SET enabled = $2, key = $3, last_four = $4, tested_at = $5, \
             problem = $6 \
         WHERE source = $1 AND enabled = $7 AND key IS NOT DISTINCT FROM $8",
    )
    .bind(&new.source)
    .bind(new.enabled)
    .bind(&new.key)
    .bind(&new.last_four)
    .bind(new.tested_at)
    .bind(&new.problem)
    .bind(old.enabled)
    .bind(&old.key)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// Stores the result of a test, unless the key changed in the meantime.
pub async fn tested(
    pool: &PgPool,
    source: &str,
    key: Option<&[u8]>,
    at: OffsetDateTime,
    problem: Option<&str>,
) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE integrations SET tested_at = $3, problem = $4 \
         WHERE source = $1 AND key IS NOT DISTINCT FROM $2",
    )
    .bind(source)
    .bind(key)
    .bind(at)
    .bind(problem)
    .execute(pool)
    .await?;
    Ok(())
}

/// Notes that the source no longer accepts this key.
pub async fn refused(
    pool: &PgPool,
    source: &str,
    key: &[u8],
    problem: &str,
) -> Result<(), DbError> {
    sqlx::query("UPDATE integrations SET problem = $3 WHERE source = $1 AND key = $2")
        .bind(source)
        .bind(key)
        .bind(problem)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn settings(pool: &PgPool) -> Result<Settings, DbError> {
    let row = sqlx::query(
        "SELECT template_slugs, members_may_install, backup_first FROM integration_settings",
    )
    .fetch_one(pool)
    .await?;
    Ok(Settings {
        template_slugs: row.try_get("template_slugs")?,
        members_may_install: row.try_get("members_may_install")?,
        backup_first: row.try_get("backup_first")?,
    })
}

pub async fn set_settings(pool: &PgPool, new: &Settings, note: &Note) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE integration_settings SET template_slugs = $1, members_may_install = $2, \
             backup_first = $3",
    )
    .bind(&new.template_slugs)
    .bind(new.members_may_install)
    .bind(new.backup_first)
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

/// The newest version of each of these templates.
pub async fn template_ids(pool: &PgPool, slugs: &[String]) -> Result<Vec<Uuid>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT ON (slug) id FROM templates WHERE slug = ANY($1) \
         ORDER BY slug, version DESC",
    )
    .bind(slugs)
    .fetch_all(pool)
    .await?)
}

/// The slugs of the templates with these IDs, without repeats. None when one is of none.
pub async fn template_slugs(pool: &PgPool, ids: &[Uuid]) -> Result<Option<Vec<String>>, DbError> {
    let rows: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, slug FROM templates WHERE id = ANY($1) ORDER BY slug")
            .bind(ids)
            .fetch_all(pool)
            .await?;
    if !ids
        .iter()
        .all(|id| rows.iter().any(|(found, _)| found == id))
    {
        return Ok(None);
    }
    let mut slugs: Vec<String> = rows.into_iter().map(|(_, slug)| slug).collect();
    slugs.dedup();
    Ok(Some(slugs))
}

/// Removes every stored key, for when the key to them is lost. CurseForge, which does
/// nothing without one, is turned off.
pub async fn forget_secrets(connection: &mut sqlx::PgConnection) -> Result<u64, DbError> {
    Ok(sqlx::query(
        "UPDATE integrations SET key = NULL, last_four = NULL, tested_at = NULL, \
             problem = NULL, enabled = enabled AND source <> 'curseforge' \
         WHERE key IS NOT NULL",
    )
    .execute(connection)
    .await?
    .rows_affected())
}
