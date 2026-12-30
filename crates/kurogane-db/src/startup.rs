//! Changing how a server is started: its template version, image, command and variables.

use std::collections::BTreeMap;

use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note, templates};

/// A server's startup settings while they are locked against other changes and new jobs.
pub struct Change {
    tx: Transaction<'static, Postgres>,
    server_id: Uuid,
    pub template_id: Uuid,
    /// The template version's definition, as JSON.
    pub definition: String,
    pub image: String,
    /// The server's own command. None means the template's.
    pub command: Option<String>,
    pub variables: BTreeMap<String, String>,
    /// An install, reinstall or delete is under way.
    pub busy: bool,
}

/// What the settings become.
pub struct Settings<'a> {
    pub template_id: Uuid,
    pub image: &'a str,
    pub command: Option<&'a str>,
    /// All of them.
    pub variables: &'a BTreeMap<String, String>,
}

/// How a server is started, as it was at one moment.
pub struct Snapshot {
    pub template_id: Uuid,
    pub image: String,
    pub command: Option<String>,
    pub variables: BTreeMap<String, String>,
}

/// Takes no lock. It is one statement, so the values are those of the version read with them.
pub async fn read(pool: &PgPool, server_id: Uuid) -> Result<Option<Snapshot>, DbError> {
    let row = sqlx::query(
        "SELECT template_id, image, startup, \
                ARRAY(SELECT key FROM server_variables v WHERE v.server_id = s.id \
                      ORDER BY key) AS keys, \
                ARRAY(SELECT value FROM server_variables v WHERE v.server_id = s.id \
                      ORDER BY key) AS values \
         FROM servers s WHERE id = $1",
    )
    .bind(server_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let keys: Vec<String> = row.try_get("keys")?;
    let values: Vec<String> = row.try_get("values")?;
    Ok(Some(Snapshot {
        template_id: row.try_get("template_id")?,
        image: row.try_get("image")?,
        command: row.try_get("startup")?,
        variables: keys.into_iter().zip(values).collect(),
    }))
}

/// None when there is no such server. Dropping the result changes nothing.
/// `change` is the software change that stores these, if one does: while it is open, nobody
/// else may.
pub async fn begin(
    pool: &PgPool,
    server_id: Uuid,
    change: Option<Uuid>,
) -> Result<Option<Change>, DbError> {
    let mut tx = pool.begin().await?;
    // The lock that opening a job takes.
    let locked = sqlx::query("SELECT 1 FROM servers WHERE id = $1 FOR NO KEY UPDATE")
        .bind(server_id)
        .fetch_optional(&mut *tx)
        .await?;
    if locked.is_none() {
        return Ok(None);
    }
    // Read after the lock, so that a job opened while it was waited for is seen.
    let row = sqlx::query(
        "SELECT s.template_id, t.definition::text AS definition, s.image, s.startup, \
                s.desired_state = 'deleted' OR s.observed_state = 'installing' \
                OR EXISTS (SELECT 1 FROM jobs j WHERE j.server_id = s.id \
                           AND j.status IN ('pending', 'running') \
                           AND j.kind IN ('install', 'reinstall', 'delete', 'restore', 'move', 'import', 'clone')) \
                OR EXISTS (SELECT 1 FROM server_changes c WHERE c.server_id = s.id \
                           AND c.finished_at IS NULL AND c.id IS DISTINCT FROM $2) AS busy \
         FROM servers s JOIN templates t ON t.id = s.template_id WHERE s.id = $1",
    )
    .bind(server_id)
    .bind(change)
    .fetch_one(&mut *tx)
    .await?;
    let variables: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM server_variables WHERE server_id = $1")
            .bind(server_id)
            .fetch_all(&mut *tx)
            .await?;
    Ok(Some(Change {
        server_id,
        template_id: row.try_get("template_id")?,
        definition: row.try_get("definition")?,
        image: row.try_get("image")?,
        command: row.try_get("startup")?,
        busy: row.try_get("busy")?,
        variables: variables.into_iter().collect(),
        tx,
    }))
}

impl Change {
    /// The latest version of the server's template: its ID, definition and number. No newer one
    /// can be added until this change is over.
    pub async fn latest(&mut self) -> Result<(Uuid, String, i32), DbError> {
        let slug: String = sqlx::query_scalar("SELECT slug FROM templates WHERE id = $1")
            .bind(self.template_id)
            .fetch_one(&mut *self.tx)
            .await?;
        templates::lock_slug(&mut self.tx, &slug, true).await?;
        Ok(sqlx::query_as(
            "SELECT id, definition::text, version FROM templates WHERE slug = $1 \
             ORDER BY version DESC LIMIT 1",
        )
        .bind(slug)
        .fetch_one(&mut *self.tx)
        .await?)
    }

    /// Stores the settings, all or nothing.
    pub async fn store(
        mut self,
        settings: &Settings<'_>,
        note: Option<&Note>,
    ) -> Result<(), DbError> {
        sqlx::query("UPDATE servers SET template_id = $2, image = $3, startup = $4 WHERE id = $1")
            .bind(self.server_id)
            .bind(settings.template_id)
            .bind(settings.image)
            .bind(settings.command)
            .execute(&mut *self.tx)
            .await?;
        sqlx::query("DELETE FROM server_variables WHERE server_id = $1")
            .bind(self.server_id)
            .execute(&mut *self.tx)
            .await?;
        for (key, value) in settings.variables {
            sqlx::query("INSERT INTO server_variables (server_id, key, value) VALUES ($1, $2, $3)")
                .bind(self.server_id)
                .bind(key)
                .bind(value)
                .execute(&mut *self.tx)
                .await?;
        }
        if let Some(note) = note {
            note.store(&mut self.tx).await?;
        }
        self.tx.commit().await?;
        Ok(())
    }
}
