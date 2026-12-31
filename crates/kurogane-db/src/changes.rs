//! Changes that can be undone, as `docs/api/changes.md` describes them.
//!
//! An open change holds its server: [`servers::insert_job`] opens no job but the change's own,
//! and what needs no job asks [`open`]. Both happen under the server's lock, which opening a
//! change takes too.

use std::collections::BTreeMap;

use kurogane_core::changes::{BlockedFile, Change, ChangeKind, ChangeStatus};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Row, postgres::PgRow};
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note, servers::unreadable};

/// A server's settings that a change stores, or goes back to.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Settings {
    pub template_id: Uuid,
    pub image: String,
    pub command: Option<String>,
    pub variables: BTreeMap<String, String>,
}

pub struct ChangeRow {
    pub shown: Change,
    pub server_id: Uuid,
    pub request: serde_json::Value,
    pub before: Settings,
    pub was_on: bool,
}

pub struct NewChange<'a> {
    pub id: Uuid,
    pub server_id: Uuid,
    pub kind: ChangeKind,
    pub title: &'a str,
    pub notes: &'a [String],
    pub request: &'a serde_json::Value,
    pub created_by: Option<Uuid>,
}

pub enum Opening {
    Opened(Box<ChangeRow>),
    NoServer,
    /// The server has a job or a change, or is being installed or deleted.
    Busy,
}

fn kind_name(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Software => "software",
        ChangeKind::Update => "update",
        ChangeKind::Modpack => "modpack",
        ChangeKind::Wipe => "wipe",
        ChangeKind::Deploy => "deploy",
    }
}

#[must_use]
pub fn status_name(status: ChangeStatus) -> &'static str {
    match status {
        ChangeStatus::Preparing => "preparing",
        ChangeStatus::WaitingForFiles => "waiting_for_files",
        ChangeStatus::Stopping => "stopping",
        ChangeStatus::BackingUp => "backing_up",
        ChangeStatus::Installing => "installing",
        ChangeStatus::Starting => "starting",
        ChangeStatus::Succeeded => "succeeded",
        ChangeStatus::Failed => "failed",
        ChangeStatus::RollingBack => "rolling_back",
        ChangeStatus::RolledBack => "rolled_back",
    }
}

fn status_of(name: &str) -> Result<ChangeStatus, sqlx::Error> {
    Ok(match name {
        "preparing" => ChangeStatus::Preparing,
        "waiting_for_files" => ChangeStatus::WaitingForFiles,
        "stopping" => ChangeStatus::Stopping,
        "backing_up" => ChangeStatus::BackingUp,
        "installing" => ChangeStatus::Installing,
        "starting" => ChangeStatus::Starting,
        "succeeded" => ChangeStatus::Succeeded,
        "failed" => ChangeStatus::Failed,
        "rolling_back" => ChangeStatus::RollingBack,
        "rolled_back" => ChangeStatus::RolledBack,
        _ => return Err(unreadable("change status")),
    })
}

/// A file that a change waits for, as it is stored: CurseForge's terms forbid storing its
/// data, so only the IDs and whether it has come.
#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub struct Wanted {
    pub project: u64,
    pub file: u64,
    pub received: bool,
}

impl Wanted {
    /// What is shown when CurseForge cannot be asked.
    #[must_use]
    pub fn unnamed(&self) -> BlockedFile {
        BlockedFile {
            name: format!("CurseForge file {}", self.file),
            page_url: format!("https://www.curseforge.com/projects/{}", self.project),
            received: self.received,
        }
    }
}

macro_rules! select_changes {
    ($rest:literal) => {
        concat!(
            "SELECT c.id, c.server_id, c.kind, c.title, c.status, c.error, c.notes, \
                    c.request::text AS request, c.before::text AS before, c.was_on, \
                    c.created_at, c.finished_at, c.blocked::text AS blocked, u.username, \
                    (c.status IN ('succeeded', 'failed') \
                     AND c.finished_at > now() - interval '7 days' \
                     AND NOT EXISTS (SELECT 1 FROM server_changes l \
                                     WHERE l.server_id = c.server_id AND l.id > c.id) \
                     AND EXISTS (SELECT 1 FROM backups b \
                                 WHERE b.change_id = c.id AND b.status = 'complete')) \
                        AS can_roll_back \
             FROM server_changes c LEFT JOIN users u ON u.id = c.created_by WHERE ",
            $rest
        )
    };
}

fn change_from_row(row: &PgRow) -> Result<ChangeRow, sqlx::Error> {
    let kind = match row.try_get::<&str, _>("kind")? {
        "software" => ChangeKind::Software,
        "update" => ChangeKind::Update,
        "modpack" => ChangeKind::Modpack,
        "wipe" => ChangeKind::Wipe,
        "deploy" => ChangeKind::Deploy,
        _ => return Err(unreadable("change kind")),
    };
    let status = status_of(row.try_get("status")?)?;
    let progress = match status {
        ChangeStatus::Preparing | ChangeStatus::WaitingForFiles => Some(0),
        ChangeStatus::Stopping => Some(10),
        ChangeStatus::BackingUp => Some(25),
        ChangeStatus::Installing => Some(60),
        ChangeStatus::Starting => Some(90),
        ChangeStatus::RollingBack => Some(50),
        ChangeStatus::Succeeded | ChangeStatus::RolledBack => Some(100),
        ChangeStatus::Failed => None,
    };
    let request: &str = row.try_get("request")?;
    let before: &str = row.try_get("before")?;
    Ok(ChangeRow {
        shown: Change {
            id: row.try_get("id")?,
            kind,
            title: row.try_get("title")?,
            status,
            progress,
            error: row.try_get("error")?,
            notes: row.try_get("notes")?,
            can_roll_back: row.try_get("can_roll_back")?,
            blocked: row
                .try_get::<Option<&str>, _>("blocked")?
                .filter(|_| status == ChangeStatus::WaitingForFiles)
                // A list in another form is shown as empty.
                .map(|stored| {
                    let files: Vec<Wanted> = serde_json::from_str(stored).unwrap_or_default();
                    files.iter().map(Wanted::unnamed).collect()
                }),
            created_by: row.try_get("username")?,
            created_at: row.try_get("created_at")?,
            finished_at: row.try_get("finished_at")?,
        },
        server_id: row.try_get("server_id")?,
        request: serde_json::from_str(request).map_err(|_| unreadable("change request"))?,
        before: serde_json::from_str(before).map_err(|_| unreadable("settings of a change"))?,
        was_on: row.try_get("was_on")?,
    })
}

async fn find_in(db: &mut PgConnection, id: Uuid) -> Result<Option<ChangeRow>, sqlx::Error> {
    let row = sqlx::query(select_changes!("c.id = $1"))
        .bind(id)
        .fetch_optional(db)
        .await?;
    row.as_ref().map(change_from_row).transpose()
}

pub async fn find(pool: &PgPool, id: Uuid) -> Result<Option<ChangeRow>, DbError> {
    Ok(find_in(&mut *pool.acquire().await?, id).await?)
}

pub async fn created_by(pool: &PgPool, id: Uuid) -> Result<Option<Uuid>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT created_by FROM server_changes WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?
            .flatten(),
    )
}

/// Newest first.
pub async fn list(pool: &PgPool, server_id: Uuid, rows: i64) -> Result<Vec<Change>, DbError> {
    let found = sqlx::query(select_changes!(
        "c.server_id = $1 ORDER BY c.id DESC LIMIT $2"
    ))
    .bind(server_id)
    .bind(rows)
    .fetch_all(pool)
    .await?;
    Ok(found
        .iter()
        .map(|row| change_from_row(row).map(|row| row.shown))
        .collect::<Result<_, _>>()?)
}

/// The latest change, if it was made or ended within the last day.
pub async fn recent(pool: &PgPool, server_id: Uuid) -> Result<Option<Change>, DbError> {
    let row = sqlx::query(select_changes!(
        "c.server_id = $1 \
         AND (c.finished_at IS NULL OR c.finished_at > now() - interval '1 day') \
         ORDER BY c.id DESC LIMIT 1"
    ))
    .bind(server_id)
    .fetch_optional(pool)
    .await?;
    Ok(row
        .as_ref()
        .map(change_from_row)
        .transpose()?
        .map(|row| row.shown))
}

/// The server's change that is not over.
pub async fn open(pool: &PgPool, server_id: Uuid) -> Result<Option<Uuid>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM server_changes WHERE server_id = $1 AND finished_at IS NULL",
    )
    .bind(server_id)
    .fetch_optional(pool)
    .await?)
}

/// The lock that opening a job takes, and whether the server is free for a change.
async fn free(db: &mut PgConnection, server_id: Uuid) -> Result<Option<bool>, sqlx::Error> {
    let locked = sqlx::query("SELECT 1 FROM servers WHERE id = $1 FOR NO KEY UPDATE")
        .bind(server_id)
        .fetch_optional(&mut *db)
        .await?;
    if locked.is_none() {
        return Ok(None);
    }
    // Read after the lock, so that what was opened while it was waited for is seen.
    sqlx::query_scalar(
        "SELECT s.desired_state <> 'deleted' AND s.observed_state <> 'installing' \
                AND NOT EXISTS (SELECT 1 FROM jobs j WHERE j.server_id = s.id \
                                AND j.status IN ('pending', 'running')) \
                AND NOT EXISTS (SELECT 1 FROM server_changes c WHERE c.server_id = s.id \
                                AND c.finished_at IS NULL) \
         FROM servers s WHERE s.id = $1",
    )
    .bind(server_id)
    .fetch_one(db)
    .await
    .map(Some)
}

/// Opens a change, noting the settings as they are and whether the server is wanted on.
pub async fn create(pool: &PgPool, new: &NewChange<'_>, note: &Note) -> Result<Opening, DbError> {
    let mut tx = pool.begin().await?;
    match free(&mut tx, new.server_id).await? {
        None => return Ok(Opening::NoServer),
        Some(false) => return Ok(Opening::Busy),
        Some(true) => {}
    }
    let server = sqlx::query(
        "SELECT template_id, image, startup, desired_state = 'running' AS was_on \
         FROM servers WHERE id = $1",
    )
    .bind(new.server_id)
    .fetch_one(&mut *tx)
    .await?;
    let variables: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM server_variables WHERE server_id = $1")
            .bind(new.server_id)
            .fetch_all(&mut *tx)
            .await?;
    let before = Settings {
        template_id: server.try_get("template_id")?,
        image: server.try_get("image")?,
        command: server.try_get("startup")?,
        variables: variables.into_iter().collect(),
    };
    let before = serde_json::to_string(&before).map_err(|_| unreadable("settings of a change"))?;
    sqlx::query(
        "INSERT INTO server_changes \
             (id, server_id, kind, title, status, notes, request, before, was_on, created_by) \
         VALUES ($1, $2, $3, $4, 'preparing', $5, $6::jsonb, $7::jsonb, $8, $9)",
    )
    .bind(new.id)
    .bind(new.server_id)
    .bind(kind_name(new.kind))
    .bind(new.title)
    .bind(new.notes)
    .bind(new.request.to_string())
    .bind(before)
    .bind(server.try_get::<bool, _>("was_on")?)
    .bind(new.created_by)
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    let row = find_in(&mut tx, new.id)
        .await?
        .ok_or_else(|| unreadable("change"))?;
    tx.commit().await?;
    Ok(Opening::Opened(Box::new(row)))
}

/// Opens a change again, to roll it back. `Busy` also when it cannot be rolled back.
pub async fn reopen(
    pool: &PgPool,
    server_id: Uuid,
    id: Uuid,
    note: &Note,
) -> Result<Opening, DbError> {
    let mut tx = pool.begin().await?;
    match free(&mut tx, server_id).await? {
        None => return Ok(Opening::NoServer),
        Some(false) => return Ok(Opening::Busy),
        Some(true) => {}
    }
    let found = find_in(&mut tx, id).await?;
    if !found.is_some_and(|row| row.server_id == server_id && row.shown.can_roll_back) {
        return Ok(Opening::Busy);
    }
    sqlx::query(
        "UPDATE server_changes SET status = 'rolling_back', error = NULL, finished_at = NULL \
         WHERE id = $1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    let row = find_in(&mut tx, id)
        .await?
        .ok_or_else(|| unreadable("change"))?;
    tx.commit().await?;
    Ok(Opening::Opened(Box::new(row)))
}

/// Moves an open change on. None when it is over.
pub async fn advance(
    pool: &PgPool,
    id: Uuid,
    status: ChangeStatus,
) -> Result<Option<Change>, DbError> {
    let done = sqlx::query(
        "UPDATE server_changes SET status = $2, blocked = NULL \
         WHERE id = $1 AND finished_at IS NULL",
    )
    .bind(id)
    .bind(status_name(status))
    .execute(pool)
    .await?
    .rows_affected();
    if done == 0 {
        return Ok(None);
    }
    Ok(find(pool, id).await?.map(|row| row.shown))
}

/// An open change that waits for files that people have to bring, with what `blocked` says of them.
pub async fn wait_for_files(
    pool: &PgPool,
    id: Uuid,
    blocked: &serde_json::Value,
) -> Result<Option<Change>, DbError> {
    let done = sqlx::query(
        "UPDATE server_changes SET status = 'waiting_for_files', blocked = $2::jsonb \
         WHERE id = $1 AND finished_at IS NULL",
    )
    .bind(id)
    .bind(blocked.to_string())
    .execute(pool)
    .await?
    .rows_affected();
    if done == 0 {
        return Ok(None);
    }
    Ok(find(pool, id).await?.map(|row| row.shown))
}

/// What a change waits for, as it was stored.
pub async fn blocked(pool: &PgPool, id: Uuid) -> Result<Option<String>, DbError> {
    let found = sqlx::query_scalar("SELECT blocked::text FROM server_changes WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(found.flatten())
}

/// Names a change after what preparing it found.
pub async fn retitle(pool: &PgPool, id: Uuid, title: &str) -> Result<(), DbError> {
    sqlx::query("UPDATE server_changes SET title = $2 WHERE id = $1 AND finished_at IS NULL")
        .bind(id)
        .bind(title)
        .execute(pool)
        .await?;
    Ok(())
}

/// Adds to what there is to know about an open change.
pub async fn add_notes(pool: &PgPool, id: Uuid, notes: &[String]) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE server_changes SET notes = notes || $2 WHERE id = $1 AND finished_at IS NULL",
    )
    .bind(id)
    .bind(notes)
    .execute(pool)
    .await?;
    Ok(())
}

/// Ends an open change, if it is at one of the steps `only` names. Says at which it was.
pub async fn finish(
    pool: &PgPool,
    id: Uuid,
    status: ChangeStatus,
    error: Option<&str>,
    only: Option<&[ChangeStatus]>,
    note: Option<&Note>,
) -> Result<Option<(ChangeStatus, ChangeRow)>, DbError> {
    let mut tx = pool.begin().await?;
    let was: Option<String> = sqlx::query_scalar(
        "SELECT status FROM server_changes WHERE id = $1 AND finished_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(was) = was.map(|was| status_of(&was)).transpose()? else {
        return Ok(None);
    };
    if only.is_some_and(|only| !only.contains(&was)) {
        return Ok(None);
    }
    sqlx::query(
        "UPDATE server_changes SET status = $2, error = $3, finished_at = now(), blocked = NULL \
         WHERE id = $1",
    )
    .bind(id)
    .bind(status_name(status))
    .bind(error)
    .execute(&mut *tx)
    .await?;
    if let Some(note) = note {
        note.store(&mut tx).await?;
    }
    let row = find_in(&mut tx, id)
        .await?
        .ok_or_else(|| unreadable("change"))?;
    tx.commit().await?;
    Ok(Some((was, row)))
}

/// The changes that are not over, of all servers.
pub async fn unfinished(pool: &PgPool) -> Result<Vec<ChangeRow>, DbError> {
    let rows = sqlx::query(select_changes!("c.finished_at IS NULL"))
        .fetch_all(pool)
        .await?;
    Ok(rows.iter().map(change_from_row).collect::<Result<_, _>>()?)
}

/// The backup of the change that is still being made.
pub async fn running_backup(pool: &PgPool, id: Uuid) -> Result<Option<Uuid>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT id FROM backups WHERE change_id = $1 AND status = 'running'")
            .bind(id)
            .fetch_optional(pool)
            .await?,
    )
}

/// Wants a server on again that a change had stopped, for its node to start when it connects.
pub async fn want_on(pool: &PgPool, server_id: Uuid) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE servers SET desired_state = 'running' \
         WHERE id = $1 AND desired_state = 'offline' AND NOT suspended",
    )
    .bind(server_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The complete backup made before the change.
pub async fn backup(pool: &PgPool, id: Uuid) -> Result<Option<Uuid>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM backups WHERE change_id = $1 AND status = 'complete' \
         ORDER BY id DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

/// Whether an admin has left backups before changes on.
pub async fn backup_first(pool: &PgPool) -> Result<bool, DbError> {
    Ok(
        sqlx::query_scalar("SELECT backup_first FROM integration_settings")
            .fetch_one(pool)
            .await?,
    )
}

pub struct TemplateRow {
    pub id: Uuid,
    pub slug: String,
    pub definition: String,
}

/// The template version with this ID.
pub async fn template(pool: &PgPool, id: Uuid) -> Result<Option<TemplateRow>, DbError> {
    let row: Option<(Uuid, String, String)> =
        sqlx::query_as("SELECT id, slug, definition::text FROM templates WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(id, slug, definition)| TemplateRow {
        id,
        slug,
        definition,
    }))
}

/// The newest version of the template with this slug.
pub async fn latest_template(pool: &PgPool, slug: &str) -> Result<Option<TemplateRow>, DbError> {
    let row: Option<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id, slug, definition::text FROM templates WHERE slug = $1 \
         ORDER BY version DESC LIMIT 1",
    )
    .bind(slug)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id, slug, definition)| TemplateRow {
        id,
        slug,
        definition,
    }))
}
