//! Banners of extensions, and who has closed which.

use sqlx::{Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note};

/// The most one extension keeps.
const MOST: i64 = 50;

/// What is stored of one banner.
pub struct BannerRow {
    pub id: Uuid,
    /// Both of these are null for everyone.
    pub node_id: Option<Uuid>,
    /// Given to [`set`] as any version of the template, and read back as its newest.
    pub template_id: Option<Uuid>,
    pub kind: String,
    pub title: String,
    pub text: String,
    pub from: OffsetDateTime,
    pub until: OffsetDateTime,
    pub notify: bool,
}

fn from_row(row: &PgRow) -> Result<BannerRow, sqlx::Error> {
    Ok(BannerRow {
        id: row.try_get("id")?,
        node_id: row.try_get("node_id")?,
        template_id: row.try_get("template_id")?,
        kind: row.try_get("kind")?,
        title: row.try_get("title")?,
        text: row.try_get("body")?,
        from: row.try_get("starts_at")?,
        until: row.try_get("ends_at")?,
        notify: row.try_get("notify")?,
    })
}

/// Whether a server `s` of a person is among those a banner `b` is for.
macro_rules! there {
    () => {
        "s.desired_state <> 'deleted' \
         AND (s.node_id = b.node_id OR s.template_id IN \
              (SELECT v.id FROM templates v JOIN templates f ON f.slug = v.slug \
               WHERE f.id = b.template_id))"
    };
}
pub(crate) use there;

/// The banners that person `$1` may see now.
macro_rules! shown {
    () => {
        concat!(
            "FROM extension_banners b \
             JOIN extensions e ON e.id = b.extension_id AND e.enabled AND 'banners' = ANY(e.grants) \
             WHERE b.ends_at > now() AND b.starts_at <= now() \
             AND ((b.node_id IS NULL AND b.template_id IS NULL) OR EXISTS \
                  (SELECT 1 FROM servers s \
                   WHERE (s.owner_id = $1 OR EXISTS (SELECT 1 FROM server_members m \
                          WHERE m.server_id = s.id AND m.user_id = $1)) AND ",
            there!(),
            "))"
        )
    };
}

/// What this person is shown now: warnings first, then maintenance, then the newest.
pub async fn shown_to(pool: &PgPool, user: Uuid) -> Result<Vec<BannerRow>, DbError> {
    let rows = sqlx::query(concat!(
        "SELECT b.id, b.node_id, b.template_id, b.kind, b.title, b.body, b.starts_at, b.ends_at, \
                b.notify ",
        shown!(),
        " AND NOT EXISTS (SELECT 1 FROM banner_dismissals d \
                          WHERE d.banner_id = b.id AND d.user_id = $1) \
          ORDER BY array_position(ARRAY['warning', 'maintenance', 'info'], b.kind), \
                   b.starts_at DESC, b.id"
    ))
    .bind(user)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(from_row).collect::<Result<_, _>>()?)
}

/// False when this person is shown no such banner. Closing it twice is fine.
pub async fn dismiss(pool: &PgPool, id: Uuid, user: Uuid) -> Result<bool, DbError> {
    let done = sqlx::query(concat!(
        "INSERT INTO banner_dismissals (banner_id, user_id) SELECT b.id, $1 ",
        shown!(),
        " AND b.id = $2 \
          ON CONFLICT (user_id, banner_id) DO UPDATE SET user_id = excluded.user_id"
    ))
    .bind(user)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// The banners of one extension, the latest to begin first.
pub async fn of_extension(pool: &PgPool, extension: &str) -> Result<Vec<BannerRow>, DbError> {
    let rows = sqlx::query(
        "SELECT b.id, b.node_id, \
                (SELECT v.id FROM templates v JOIN templates f ON f.slug = v.slug \
                 WHERE f.id = b.template_id ORDER BY v.version DESC LIMIT 1) AS template_id, \
                b.kind, b.title, b.body, b.starts_at, b.ends_at, b.notify \
         FROM extension_banners b WHERE b.extension_id = $1 ORDER BY b.starts_at DESC, b.id",
    )
    .bind(extension)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(from_row).collect::<Result<_, _>>()?)
}

#[derive(Debug, Eq, PartialEq)]
pub enum Stored {
    Done,
    /// The extension has no banner with this ID.
    NotFound,
    /// There are as many as there may be.
    Full,
    NoNode,
    NoTemplate,
}

/// Adds a banner, or changes the extension's one with this ID. A change is shown again to those
/// who had closed it. `note` is stored only when something changed.
pub async fn set(
    pool: &PgPool,
    extension: &str,
    banner: &BannerRow,
    new: bool,
    note: &Note,
) -> Result<Stored, DbError> {
    let mut tx = pool.begin().await?;
    // Or two that are added at once could both be the last one.
    sqlx::query("SELECT 1 FROM extensions WHERE id = $1 FOR NO KEY UPDATE")
        .bind(extension)
        .execute(&mut *tx)
        .await?;
    if let Some(node) = banner.node_id
        && sqlx::query("SELECT 1 FROM nodes WHERE id = $1 FOR KEY SHARE")
            .bind(node)
            .fetch_optional(&mut *tx)
            .await?
            .is_none()
    {
        return Ok(Stored::NoNode);
    }
    let mut template: Option<Uuid> = None;
    if let Some(given) = banner.template_id {
        template = sqlx::query_scalar(
            "SELECT f.id FROM templates f JOIN templates v ON v.slug = f.slug \
             WHERE v.id = $1 ORDER BY f.version LIMIT 1 FOR KEY SHARE OF f",
        )
        .bind(given)
        .fetch_optional(&mut *tx)
        .await?;
        if template.is_none() {
            return Ok(Stored::NoTemplate);
        }
    }
    if new {
        let held: i64 =
            sqlx::query_scalar("SELECT count(*) FROM extension_banners WHERE extension_id = $1")
                .bind(extension)
                .fetch_one(&mut *tx)
                .await?;
        if held >= MOST {
            return Ok(Stored::Full);
        }
    }
    let sql = if new {
        "INSERT INTO extension_banners \
             (id, extension_id, node_id, template_id, kind, title, body, starts_at, ends_at, notify) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"
    } else {
        "UPDATE extension_banners SET node_id = $3, template_id = $4, kind = $5, title = $6, \
             body = $7, starts_at = $8, ends_at = $9, notify = $10 \
         WHERE id = $1 AND extension_id = $2 AND (node_id, template_id, kind, title, body, \
             starts_at, ends_at, notify) IS DISTINCT FROM ($3, $4, $5, $6, $7, $8, $9, $10)"
    };
    let done = sqlx::query(sql)
        .bind(banner.id)
        .bind(extension)
        .bind(banner.node_id)
        .bind(template)
        .bind(&banner.kind)
        .bind(&banner.title)
        .bind(&banner.text)
        .bind(banner.from)
        .bind(banner.until)
        .bind(banner.notify)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        let there: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM extension_banners WHERE id = $1 AND extension_id = $2)",
        )
        .bind(banner.id)
        .bind(extension)
        .fetch_one(&mut *tx)
        .await?;
        return Ok(if there {
            Stored::Done
        } else {
            Stored::NotFound
        });
    }
    sqlx::query("DELETE FROM banner_dismissals WHERE banner_id = $1")
        .bind(banner.id)
        .execute(&mut *tx)
        .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Stored::Done)
}

/// False when the extension has no banner with this ID.
pub async fn remove(
    pool: &PgPool,
    extension: &str,
    id: Uuid,
    note: &Note,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("DELETE FROM extension_banners WHERE id = $1 AND extension_id = $2")
        .bind(id)
        .bind(extension)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// The nodes and the templates a banner can be for, by name. A template by its newest version.
pub async fn choices(pool: &PgPool) -> Result<[Vec<(Uuid, String)>; 2], DbError> {
    let nodes: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, name FROM nodes ORDER BY lower(name), id")
            .fetch_all(pool)
            .await?;
    let templates: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, coalesce(definition->>'name', '') AS name FROM templates t \
         WHERE version = (SELECT max(version) FROM templates u WHERE u.slug = t.slug) \
         ORDER BY lower(definition->>'name'), id",
    )
    .fetch_all(pool)
    .await?;
    Ok([nodes, templates])
}
