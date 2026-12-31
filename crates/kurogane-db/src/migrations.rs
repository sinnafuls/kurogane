//! Connections to other panels and the servers copied from them. Their keys and passwords are
//! never here.

use kurogane_core::{
    Permission,
    api::{JobKind, Limits},
    migration::{CopyStatus, MigrationServer},
    schedules::Schedule,
};
use sqlx::{Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::{Actor, Note},
    budgets::{self, BudgetFull},
    nodes::{self, NodeFull},
    schedules, servers, templates,
};

pub struct Migration {
    pub id: Uuid,
    pub url: String,
    pub created_at: OffsetDateTime,
}

fn from_row(row: &PgRow) -> Result<Migration, sqlx::Error> {
    Ok(Migration {
        id: row.try_get("id")?,
        url: row.try_get("url")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Stores a connection. `note` records it.
pub async fn insert(
    pool: &PgPool,
    id: Uuid,
    url: &str,
    user_id: Uuid,
    note: &Note,
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO migrations (id, url, created_by) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(url)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Newest first.
pub async fn list(pool: &PgPool) -> Result<Vec<Migration>, DbError> {
    let rows = sqlx::query("SELECT id, url, created_at FROM migrations ORDER BY id DESC")
        .fetch_all(pool)
        .await?;
    Ok(rows.iter().map(from_row).collect::<Result<_, _>>()?)
}

pub async fn find(pool: &PgPool, id: Uuid) -> Result<Option<Migration>, DbError> {
    let row = sqlx::query("SELECT id, url, created_at FROM migrations WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

pub async fn remove(pool: &PgPool, id: Uuid) -> Result<(), DbError> {
    sqlx::query("DELETE FROM migrations WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

fn status_of(name: &str) -> CopyStatus {
    match name {
        "waiting" => CopyStatus::Waiting,
        "copying" => CopyStatus::Copying,
        "done" => CopyStatus::Done,
        "cancelled" => CopyStatus::Cancelled,
        _ => CopyStatus::Failed,
    }
}

/// The servers asked to be copied over a connection, oldest first.
pub async fn items(pool: &PgPool, migration_id: Uuid) -> Result<Vec<MigrationServer>, DbError> {
    let rows = sqlx::query(
        "SELECT m.id, m.source_id, m.name, m.status, s.id AS server_id, m.error, m.notes, \
                CASE WHEN m.status = 'done' THEN 100 ELSE coalesce(j.progress, 0) END::smallint \
                    AS progress \
         FROM migration_servers m \
         LEFT JOIN jobs j ON j.id = m.job_id \
         LEFT JOIN servers s ON s.id = m.server_id \
         WHERE m.migration_id = $1 ORDER BY m.id",
    )
    .bind(migration_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            Ok(MigrationServer {
                id: row.try_get("id")?,
                source_id: row.try_get("source_id")?,
                name: row.try_get("name")?,
                status: status_of(row.try_get("status")?),
                progress: row.try_get("progress")?,
                server_id: row.try_get("server_id")?,
                error: row.try_get("error")?,
                notes: row.try_get("notes")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

pub struct Queued {
    pub id: Uuid,
    pub source_id: String,
    pub name: String,
    pub notes: Vec<String>,
}

/// Stores the servers that wait to be copied, all or none.
pub async fn queue(pool: &PgPool, migration_id: Uuid, items: &[Queued]) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    for item in items {
        sqlx::query(
            "INSERT INTO migration_servers (id, migration_id, source_id, name, notes) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(item.id)
        .bind(migration_id)
        .bind(&item.source_id)
        .bind(&item.name)
        .bind(&item.notes)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Takes a waiting one up. False when it does not wait any more.
pub async fn claim(pool: &PgPool, id: Uuid) -> Result<bool, DbError> {
    let done = sqlx::query(
        "UPDATE migration_servers SET status = 'copying' WHERE id = $1 AND status = 'waiting'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Cancels one that still waits. False when it does not.
pub async fn cancel_waiting(pool: &PgPool, id: Uuid) -> Result<bool, DbError> {
    let done = sqlx::query(
        "UPDATE migration_servers SET status = 'cancelled' WHERE id = $1 AND status = 'waiting'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Ends one that is waiting or being copied.
pub async fn end(
    pool: &PgPool,
    id: Uuid,
    status: CopyStatus,
    error: Option<&str>,
) -> Result<(), DbError> {
    let status = match status {
        CopyStatus::Done => "done",
        CopyStatus::Cancelled => "cancelled",
        _ => "failed",
    };
    sqlx::query(
        "UPDATE migration_servers SET status = $2, error = $3 \
         WHERE id = $1 AND status IN ('waiting', 'copying')",
    )
    .bind(id)
    .bind(status)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

/// Whether the job is that of a copy from another panel, which is cancelled there.
pub async fn is_copy_job(pool: &PgPool, job_id: Uuid) -> Result<bool, DbError> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM migration_servers WHERE job_id = $1)")
            .bind(job_id)
            .fetch_one(pool)
            .await?,
    )
}

/// What the node has to say about a copy, by its job.
pub async fn add_notes(pool: &PgPool, job_id: Uuid, notes: &[String]) -> Result<(), DbError> {
    // A report that is handled again adds nothing.
    sqlx::query(
        "UPDATE migration_servers SET notes = notes || $2 WHERE job_id = $1 AND NOT notes @> $2",
    )
    .bind(job_id)
    .bind(notes)
    .execute(pool)
    .await?;
    Ok(())
}

pub struct Unfinished {
    pub id: Uuid,
    pub server_id: Option<Uuid>,
    /// The files arrived, and only the record of it is missing.
    pub copied: bool,
    /// Who asked for the copy.
    pub created_by: Option<Uuid>,
}

/// Those that wait or are being copied, of every connection.
pub async fn unfinished(pool: &PgPool) -> Result<Vec<Unfinished>, DbError> {
    let rows = sqlx::query(
        "SELECT m.id, m.server_id, coalesce(j.status = 'succeeded', false) AS copied, \
                c.created_by \
         FROM migration_servers m JOIN migrations c ON c.id = m.migration_id \
         LEFT JOIN jobs j ON j.id = m.job_id \
         WHERE m.status IN ('waiting', 'copying')",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            Ok(Unfinished {
                id: row.try_get("id")?,
                server_id: row.try_get("server_id")?,
                copied: row.try_get("copied")?,
                created_by: row.try_get("created_by")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

/// The latest version of a template that says exactly this.
pub async fn same_template(pool: &PgPool, definition: &str) -> Result<Option<Uuid>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM templates t WHERE definition = $1::jsonb \
           AND version = (SELECT max(version) FROM templates u WHERE u.slug = t.slug) \
         ORDER BY id LIMIT 1",
    )
    .bind(definition)
    .fetch_optional(pool)
    .await?)
}

/// How many port numbers of a node no server has.
pub async fn free_ports(pool: &PgPool, node_id: Uuid) -> Result<i64, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT 1 FROM allocations \
         WHERE node_id = $1 AND server_id IS NULL AND move_id IS NULL \
         GROUP BY ip, port HAVING count(*) = 2) AS free",
    )
    .bind(node_id)
    .fetch_one(pool)
    .await?)
}

pub struct Port {
    /// The number it has on the source.
    pub number: u16,
    pub note: String,
}

/// A server to make for a copy, without an install.
pub struct NewCopy {
    pub item_id: Uuid,
    pub server_id: Uuid,
    pub job_id: Uuid,
    pub name: String,
    pub owner_id: Uuid,
    pub created_by: Uuid,
    pub node_id: Uuid,
    pub template_id: Uuid,
    pub image: String,
    pub command: Option<String>,
    pub limits: Limits,
    pub process_limit: i32,
    pub variables: Vec<(String, String)>,
    /// The primary one first.
    pub ports: Vec<Port>,
    /// Numbers that other copies are to keep. One of them replaces another number only when
    /// nothing else is free.
    pub spared: Vec<i32>,
    pub database_limit: i16,
    pub backup_limit: i16,
    pub port_limit: i16,
    pub members: Vec<(Uuid, Vec<Permission>)>,
    pub schedules: Vec<Schedule>,
}

pub enum Creation {
    /// The port each one got, in the order asked.
    Created(Vec<u16>),
    NoSuchNode,
    NodeFull(NodeFull),
    BudgetFull(BudgetFull),
    /// The template is gone or has a newer version.
    NoTemplate,
    NoFreePort,
}

/// Stores the server, all that is known of it, its ports and its import job, all or nothing.
pub async fn create(pool: &PgPool, new: &NewCopy, note: &Note) -> Result<Creation, DbError> {
    let mut tx = pool.begin().await?;
    let slug: Option<String> = sqlx::query_scalar("SELECT slug FROM templates WHERE id = $1")
        .bind(new.template_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(slug) = slug else {
        return Ok(Creation::NoTemplate);
    };
    templates::lock_slug(&mut tx, &slug, true).await?;
    if templates::latest_in(&mut tx, &slug).await? != Some(new.template_id) {
        return Ok(Creation::NoTemplate);
    }
    // As for new servers, so that two cannot choose the same port or take the same room.
    if let Some(budget) = budgets::lock(&mut tx, new.owner_id).await? {
        let more = servers::added(new.limits);
        if let Err(full) = budgets::fits(&mut tx, new.owner_id, &budget, more).await? {
            return Ok(Creation::BudgetFull(full));
        }
    }
    let Some(room) = nodes::lock_room(&mut tx, new.node_id).await? else {
        return Ok(Creation::NoSuchNode);
    };
    if let Err(full) = room.take(new.limits.memory_bytes, new.limits.disk_bytes) {
        return Ok(Creation::NodeFull(full));
    }
    sqlx::query(
        "INSERT INTO servers (id, name, owner_id, node_id, template_id, image, startup, \
                              memory_bytes, cpu_percent, disk_bytes, process_limit, \
                              database_limit, backup_limit, port_limit, desired_state) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, 'offline')",
    )
    .bind(new.server_id)
    .bind(&new.name)
    .bind(new.owner_id)
    .bind(new.node_id)
    .bind(new.template_id)
    .bind(&new.image)
    .bind(new.command.as_deref())
    .bind(new.limits.memory_bytes)
    .bind(new.limits.cpu_percent)
    .bind(new.limits.disk_bytes)
    .bind(new.process_limit)
    .bind(new.database_limit)
    .bind(new.backup_limit)
    .bind(new.port_limit)
    .execute(&mut *tx)
    .await?;

    // The numbers that are free as they are go first, so that no other takes one of them.
    let mut got = vec![None; new.ports.len()];
    for keep in [true, false] {
        for (n, port) in new.ports.iter().enumerate() {
            if got[n].is_some() {
                continue;
            }
            let wanted = keep.then(|| i32::from(port.number));
            let free: Option<(String, i32)> = sqlx::query_as(
                "SELECT host(ip), port FROM allocations \
                 WHERE node_id = $1 AND server_id IS NULL AND move_id IS NULL \
                   AND ($2::integer IS NULL OR port = $2) \
                 GROUP BY ip, port HAVING count(*) = 2 \
                 ORDER BY port = ANY($3), port, ip LIMIT 1",
            )
            .bind(new.node_id)
            .bind(wanted)
            .bind(&new.spared)
            .fetch_optional(&mut *tx)
            .await?;
            let Some((ip, number)) = free else {
                if keep {
                    continue;
                }
                return Ok(Creation::NoFreePort);
            };
            sqlx::query(
                "UPDATE allocations SET server_id = $1, is_primary = $5, note = $6 \
                 WHERE node_id = $2 AND ip = $3::inet AND port = $4 \
                   AND server_id IS NULL AND move_id IS NULL",
            )
            .bind(new.server_id)
            .bind(new.node_id)
            .bind(ip)
            .bind(number)
            .bind(n == 0)
            .bind(&port.note)
            .execute(&mut *tx)
            .await?;
            got[n] = u16::try_from(number).ok();
        }
    }

    for (key, value) in &new.variables {
        sqlx::query("INSERT INTO server_variables (server_id, key, value) VALUES ($1, $2, $3)")
            .bind(new.server_id)
            .bind(key)
            .bind(value)
            .execute(&mut *tx)
            .await?;
    }
    for (user_id, permissions) in &new.members {
        let names: Vec<&str> = permissions.iter().map(|p| p.as_str()).collect();
        // Someone who has been deleted since is left out.
        sqlx::query(
            "INSERT INTO server_members (server_id, user_id, permissions) \
             SELECT $1, id, $3 FROM users WHERE id = $2",
        )
        .bind(new.server_id)
        .bind(user_id)
        .bind(names)
        .execute(&mut *tx)
        .await?;
    }
    for schedule in &new.schedules {
        let (grants, webhooks) = Default::default();
        schedules::insert(&mut tx, new.server_id, schedule, &grants, &webhooks).await?;
    }
    servers::insert_job(
        &mut tx,
        new.job_id,
        JobKind::Import,
        new.server_id,
        Some(new.created_by),
        None,
        None,
    )
    .await?;
    // At once, so that a restart of the panel finds what to take away.
    sqlx::query("UPDATE migration_servers SET server_id = $2, job_id = $3 WHERE id = $1")
        .bind(new.item_id)
        .bind(new.server_id)
        .bind(new.job_id)
        .execute(&mut *tx)
        .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Creation::Created(got.into_iter().flatten().collect()))
}

/// Adds a sentence about the copy itself.
pub async fn add_note(pool: &PgPool, id: Uuid, note: &str) -> Result<(), DbError> {
    sqlx::query("UPDATE migration_servers SET notes = array_append(notes, $2) WHERE id = $1")
        .bind(id)
        .bind(note)
        .execute(pool)
        .await?;
    Ok(())
}

/// The note that records a new connection.
#[must_use]
pub fn connected(actor: &Actor, id: Uuid, host: &str) -> Note {
    Note::admin(
        actor,
        "migration.connect",
        kurogane_core::account::TargetKind::Settings,
        id,
        host.to_owned(),
    )
    .with("host", host)
}
