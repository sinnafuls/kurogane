//! Installed mods and plugins and a server's pack, as `migrations/0012_game_tools.sql` has
//! them. Only IDs, hashes and paths of what a source said are kept.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note};

#[derive(Clone, Debug)]
pub struct ContentRow {
    pub id: Uuid,
    /// Without the `.disabled` of one that is turned off.
    pub path: String,
    /// All its files when there is more than one.
    pub files: Vec<String>,
    pub size_bytes: i64,
    pub modified_at: OffsetDateTime,
    pub sha512: Vec<u8>,
    pub enabled: bool,
    pub pinned: bool,
    pub source: Option<String>,
    pub project_id: Option<String>,
    pub version_id: Option<String>,
    pub installed_at: OffsetDateTime,
}

fn from_row(row: &PgRow) -> Result<ContentRow, sqlx::Error> {
    Ok(ContentRow {
        id: row.try_get("id")?,
        path: row.try_get("path")?,
        files: row.try_get("files")?,
        size_bytes: row.try_get("size_bytes")?,
        modified_at: row.try_get("modified_at")?,
        sha512: row.try_get("sha512")?,
        enabled: row.try_get("enabled")?,
        pinned: row.try_get("pinned")?,
        source: row.try_get("source")?,
        project_id: row.try_get("project_id")?,
        version_id: row.try_get("version_id")?,
        installed_at: row.try_get("installed_at")?,
    })
}

const COLUMNS: &str = "id, path, files, size_bytes, modified_at, sha512, enabled, pinned, \
                       source, project_id, version_id, installed_at";

pub async fn list(pool: &PgPool, server_id: Uuid) -> Result<Vec<ContentRow>, DbError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM installed_content WHERE server_id = $1 ORDER BY path"
    )))
    .bind(server_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(from_row).collect::<Result<_, _>>()?)
}

/// What is kept of a plugin's file.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PluginFile {
    pub sha1: Vec<u8>,
    pub title: Option<String>,
    /// Every SHA-1 that uMod published of it and that was seen here.
    pub published: Vec<Vec<u8>>,
}

/// By the ID of the content, for those of `ids` that are plugins.
pub async fn plugin_files(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<BTreeMap<Uuid, PluginFile>, DbError> {
    let rows = sqlx::query(
        "SELECT f.content_id, f.sha1, f.title, \
                ARRAY(SELECT p.sha1 FROM umod_published p WHERE p.content_id = f.content_id) \
                    AS published \
         FROM umod_files f WHERE f.content_id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    let mut files = BTreeMap::new();
    for row in &rows {
        let file = PluginFile {
            sha1: row.try_get("sha1")?,
            title: row.try_get("title")?,
            published: row.try_get("published")?,
        };
        files.insert(row.try_get("content_id")?, file);
    }
    Ok(files)
}

/// Does nothing when the content is gone meanwhile.
pub async fn put_plugin_file(
    pool: &PgPool,
    id: Uuid,
    sha1: &[u8],
    title: Option<&str>,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO umod_files (content_id, sha1, title) \
         SELECT id, $2, $3 FROM installed_content WHERE id = $1 \
         ON CONFLICT (content_id) DO UPDATE SET sha1 = $2, title = $3",
    )
    .bind(id)
    .bind(sha1)
    .bind(title)
    .execute(pool)
    .await?;
    Ok(())
}

/// Keeps that uMod published this of the content, and that it is uMod's plugin `name`.
pub async fn published(pool: &PgPool, id: Uuid, name: &str, sha1: &[u8]) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO umod_published (content_id, sha1) \
         SELECT id, $2 FROM installed_content WHERE id = $1 ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(sha1)
    .execute(pool)
    .await?;
    of_umod(pool, id, name).await
}

/// Keeps that the content is uMod's plugin `name`.
pub async fn of_umod(pool: &PgPool, id: Uuid, name: &str) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE installed_content SET source = 'umod', project_id = $2 \
         WHERE id = $1 AND source IS NULL",
    )
    .bind(id)
    .bind(name)
    .execute(pool)
    .await?;
    Ok(())
}

/// Stores one, in the place of what is at its path.
pub async fn put(pool: &PgPool, server_id: Uuid, row: &ContentRow) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO installed_content (id, server_id, path, files, size_bytes, modified_at, \
                sha512, enabled, pinned, source, project_id, version_id, installed_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) \
         ON CONFLICT (server_id, path) DO UPDATE SET files = $4, size_bytes = $5, \
                modified_at = $6, sha512 = $7, enabled = $8, pinned = $9, source = $10, \
                project_id = $11, version_id = $12, installed_at = $13",
    )
    .bind(row.id)
    .bind(server_id)
    .bind(&row.path)
    .bind(&row.files)
    .bind(row.size_bytes)
    .bind(row.modified_at)
    .bind(&row.sha512)
    .bind(row.enabled)
    .bind(row.pinned)
    .bind(&row.source)
    .bind(&row.project_id)
    .bind(&row.version_id)
    .bind(row.installed_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Turns one on or off, or pins it.
pub async fn set(
    pool: &PgPool,
    id: Uuid,
    enabled: bool,
    pinned: bool,
    notes: &[Note],
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    // Turning one on or off counts like putting it in place: a running server has to restart.
    sqlx::query(
        "UPDATE installed_content SET enabled = $2, pinned = $3, \
                installed_at = CASE WHEN enabled <> $2 THEN now() ELSE installed_at END \
         WHERE id = $1",
    )
    .bind(id)
    .bind(enabled)
    .bind(pinned)
    .execute(&mut *tx)
    .await?;
    for note in notes {
        note.store(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn remove(pool: &PgPool, ids: &[Uuid], note: Option<&Note>) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM installed_content WHERE id = ANY($1)")
        .bind(ids)
        .execute(&mut *tx)
        .await?;
    if let Some(note) = note {
        note.store(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// A pack that was installed on a server.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct PackRow {
    /// Null for an uploaded one that names no project.
    pub source: Option<String>,
    pub project_id: Option<String>,
    pub version_id: Option<String>,
    pub name: String,
    pub version_name: String,
    /// Each file it put in place with its SHA-1.
    pub files: BTreeMap<String, String>,
}

pub async fn pack(
    pool: &PgPool,
    server_id: Uuid,
) -> Result<Option<(PackRow, OffsetDateTime)>, DbError> {
    let row = sqlx::query(
        "SELECT source, project_id, version_id, name, version_name, files::text AS files, \
                installed_at FROM server_packs WHERE server_id = $1",
    )
    .bind(server_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let files: &str = row.try_get("files")?;
    let pack = PackRow {
        source: row.try_get("source")?,
        project_id: row.try_get("project_id")?,
        version_id: row.try_get("version_id")?,
        name: row.try_get("name")?,
        version_name: row.try_get("version_name")?,
        files: serde_json::from_str(files).map_err(|_| crate::servers::unreadable("pack"))?,
    };
    Ok(Some((pack, row.try_get("installed_at")?)))
}

/// Stores the server's pack, or that it has none.
pub async fn set_pack(
    connection: &mut PgConnection,
    server_id: Uuid,
    pack: Option<&PackRow>,
) -> Result<(), DbError> {
    let Some(pack) = pack else {
        sqlx::query("DELETE FROM server_packs WHERE server_id = $1")
            .bind(server_id)
            .execute(connection)
            .await?;
        return Ok(());
    };
    let files =
        serde_json::to_string(&pack.files).map_err(|_| crate::servers::unreadable("pack"))?;
    sqlx::query(
        "INSERT INTO server_packs (server_id, source, project_id, version_id, name, \
                version_name, files) VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb) \
         ON CONFLICT (server_id) DO UPDATE SET source = $2, project_id = $3, version_id = $4, \
                name = $5, version_name = $6, files = $7::jsonb, installed_at = now()",
    )
    .bind(server_id)
    .bind(&pack.source)
    .bind(&pack.project_id)
    .bind(&pack.version_id)
    .bind(&pack.name)
    .bind(&pack.version_name)
    .bind(files)
    .execute(connection)
    .await?;
    Ok(())
}
