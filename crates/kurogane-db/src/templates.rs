//! Changes to the templates that admins make. A version, once stored, never changes.

use kurogane_core::account::TargetKind;
use sqlx::{PgConnection, Row};
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::{Actor, Note},
};

/// Held by whoever adds or removes versions of a template, and shared by whoever puts a server
/// on one of them, until the end of the transaction.
pub(crate) async fn lock_slug(
    db: &mut PgConnection,
    slug: &str,
    shared: bool,
) -> Result<(), sqlx::Error> {
    let lock = if shared {
        "SELECT pg_advisory_xact_lock_shared(hashtextextended($1, 0))"
    } else {
        "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))"
    };
    sqlx::query(lock).bind(slug).execute(db).await?;
    Ok(())
}

/// The ID of the newest version under a slug.
pub(crate) async fn latest_in(
    db: &mut PgConnection,
    slug: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM templates WHERE slug = $1 ORDER BY version DESC LIMIT 1")
        .bind(slug)
        .fetch_optional(db)
        .await
}

pub async fn latest(pool: &PgPool, slug: &str) -> Result<Option<Uuid>, DbError> {
    let mut db = pool.acquire().await?;
    Ok(latest_in(&mut db, slug).await?)
}

/// Stores the first version of a template under a slug of its own.
pub async fn create(
    pool: &PgPool,
    id: Uuid,
    source: &str,
    definition: &str,
    user_id: Uuid,
    actor: &Actor,
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    let name: String = sqlx::query_scalar(
        "INSERT INTO templates (id, slug, version, source, definition, created_by) \
         VALUES ($1, $2, 1, $3, $4::jsonb, $5) RETURNING coalesce(definition->>'name', '')",
    )
    .bind(id)
    .bind(Uuid::now_v7().to_string())
    .bind(source)
    .bind(definition)
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;
    Note::admin(actor, "template.create", TargetKind::Template, id, name)
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Addition {
    Added,
    /// The latest version already says the same.
    Unchanged,
    NotFound,
    /// Came with the panel.
    Native,
    /// A newer version has been added since.
    NotLatest,
}

/// Adds the version that follows `base`, which must be the latest one.
pub async fn add_version(
    pool: &PgPool,
    base: Uuid,
    id: Uuid,
    definition: &str,
    user_id: Uuid,
    actor: &Actor,
) -> Result<Addition, DbError> {
    let mut tx = pool.begin().await?;
    let Some(row) = sqlx::query("SELECT slug FROM templates WHERE id = $1")
        .bind(base)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Addition::NotFound);
    };
    let slug: String = row.try_get("slug")?;
    lock_slug(&mut tx, &slug, false).await?;
    // Gone if it was deleted while the lock was waited for.
    let Some(row) = sqlx::query(
        "SELECT source, version, definition = $2::jsonb AS same, \
                version = (SELECT max(version) FROM templates u WHERE u.slug = t.slug) AS latest \
         FROM templates t WHERE id = $1",
    )
    .bind(base)
    .bind(definition)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Addition::NotFound);
    };
    let source: String = row.try_get("source")?;
    if source == "native" {
        return Ok(Addition::Native);
    }
    if !row.try_get::<bool, _>("latest")? {
        return Ok(Addition::NotLatest);
    }
    if row.try_get("same")? {
        return Ok(Addition::Unchanged);
    }
    let name: String = sqlx::query_scalar(
        "INSERT INTO templates (id, slug, version, source, definition, created_by) \
         VALUES ($1, $2, $3, $4, $5::jsonb, $6) RETURNING coalesce(definition->>'name', '')",
    )
    .bind(id)
    .bind(slug)
    .bind(row.try_get::<i32, _>("version")? + 1)
    .bind(source)
    .bind(definition)
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;
    Note::admin(actor, "template.update", TargetKind::Template, id, name)
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(Addition::Added)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Removal {
    Removed,
    NotFound,
    Native,
    /// A server is on one of its versions.
    InUse,
}

/// Removes every version of the template that `id` is a version of.
pub async fn remove(pool: &PgPool, id: Uuid, actor: &Actor) -> Result<Removal, DbError> {
    let mut tx = pool.begin().await?;
    let Some(row) = sqlx::query(
        "SELECT slug, source, coalesce(definition->>'name', '') AS name FROM templates \
         WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Removal::NotFound);
    };
    if row.try_get::<&str, _>("source")? == "native" {
        return Ok(Removal::Native);
    }
    let slug: String = row.try_get("slug")?;
    let name: String = row.try_get("name")?;
    lock_slug(&mut tx, &slug, false).await?;
    let removed = sqlx::query("DELETE FROM templates WHERE slug = $1")
        .bind(&slug)
        .execute(&mut *tx)
        .await;
    match removed {
        Ok(done) if done.rows_affected() == 0 => return Ok(Removal::NotFound),
        Ok(_) => {}
        Err(error)
            if error.as_database_error().and_then(|e| e.constraint())
                == Some("servers_template_id_fkey") =>
        {
            return Ok(Removal::InUse);
        }
        Err(error) => return Err(error.into()),
    }
    Note::admin(actor, "template.delete", TargetKind::Template, id, name)
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(Removal::Removed)
}
