//! Copying a server, as `docs/api/more-tools.md` describes it.
//!
//! A copy has two jobs of kind `clone`: one on the new server, which is what people watch, and
//! one on the source, which keeps everything else off it while it is packed. The ID of the
//! source's job is also that of the archive. What the nodes are asked to make is noted in
//! `node_leftovers` under the new server's job, as for a move, so nothing else is stored.

use kurogane_core::{
    account::ActivityArea,
    api::{Job, JobKind, Limits},
};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::{Actor, Note},
    budgets::{self, BudgetFull},
    moves::{choose, leave, ports_of},
    nodes::{self, NodeFull},
    servers,
};

/// An open copy, as it was when it began.
pub struct Plan {
    /// The new server's job.
    pub job: Job,
    /// The source's job.
    pub hold: Job,
    pub server_id: Uuid,
    pub source_id: Uuid,
    pub from: Uuid,
    pub to: Uuid,
}

pub struct NewClone<'a> {
    pub job_id: Uuid,
    pub hold_id: Uuid,
    pub server_id: Uuid,
    pub source_id: Uuid,
    pub name: &'a str,
    /// The source's when left out.
    pub node_id: Option<Uuid>,
    pub owner_id: Option<Uuid>,
    pub user_id: Uuid,
    pub actor: &'a Actor,
}

pub enum Start {
    Started(Box<Plan>),
    NoServer,
    /// The source is not off, or has a job.
    Busy,
    NoSuchNode,
    NoSuchOwner,
    TooFewPorts,
    NodeFull(NodeFull),
    BudgetFull(BudgetFull),
}

/// A job that ended with the copy, on the server it is of.
pub struct Ended {
    pub server_id: Uuid,
    pub job: Job,
}

pub struct Failed {
    /// The source's job, then the new server's.
    pub ended: Vec<Ended>,
    /// What removes the new server.
    pub delete: Job,
}

/// Stores the new server with its ports and both jobs, and what is to be removed from the
/// nodes should it fail, all in one transaction.
pub async fn start(pool: &PgPool, new: &NewClone<'_>) -> Result<Start, DbError> {
    let mut tx = pool.begin().await?;
    // The lock that opening any other job takes.
    let source: Option<(Uuid, String, bool, i64, i64, i32, Uuid)> = sqlx::query_as(
        "SELECT node_id, name, desired_state <> 'deleted' \
             AND observed_state IN ('offline', 'crashed'), memory_bytes, disk_bytes, cpu_percent, \
             owner_id \
         FROM servers WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(new.source_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((from, source_name, off, memory, disk, cpu, source_owner)) = source else {
        return Ok(Start::NoServer);
    };
    let to = new.node_id.unwrap_or(from);
    // The budget of the one who will own the copy, before the node.
    let owner = new.owner_id.unwrap_or(source_owner);
    let budget = budgets::lock(&mut tx, owner).await?;
    // The lock that creating a server takes, so that two cannot choose the same port.
    let Some(room) = nodes::lock_room(&mut tx, to).await? else {
        return Ok(Start::NoSuchNode);
    };
    let working: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE server_id = $1 AND status IN ('pending', 'running'))",
    )
    .bind(new.source_id)
    .fetch_one(&mut *tx)
    .await?;
    if working || !off {
        return Ok(Start::Busy);
    }
    if let Some(owner) = new.owner_id {
        let known: Option<i32> =
            sqlx::query_scalar("SELECT 1 FROM users WHERE id = $1 FOR KEY SHARE")
                .bind(owner)
                .fetch_optional(&mut *tx)
                .await?;
        if known.is_none() {
            return Ok(Start::NoSuchOwner);
        }
    }

    // As many ports as the source has, with its numbers where those are free.
    let ports = ports_of(&mut tx, new.source_id).await?;
    let free: Vec<(String, i32)> = sqlx::query_as(
        "SELECT host(ip), port FROM allocations \
         WHERE node_id = $1 AND server_id IS NULL AND move_id IS NULL \
         GROUP BY ip, port HAVING count(*) = 2 ORDER BY port, ip",
    )
    .bind(to)
    .fetch_all(&mut *tx)
    .await?;
    let numbers: Vec<i32> = ports.iter().map(|port| port.number).collect();
    let available: Vec<i32> = free.iter().map(|(_, number)| *number).collect();
    let Some(chosen) = choose(&numbers, None, &available) else {
        return Ok(Start::TooFewPorts);
    };
    if let Err(full) = room.take(memory, disk) {
        return Ok(Start::NodeFull(full));
    }
    if let Some(budget) = &budget {
        let more = servers::added(Limits {
            memory_bytes: memory,
            cpu_percent: cpu,
            disk_bytes: disk,
        });
        if let Err(full) = budgets::fits(&mut tx, owner, budget, more).await? {
            return Ok(Start::BudgetFull(full));
        }
    }

    sqlx::query(
        "INSERT INTO servers (id, name, owner_id, node_id, template_id, image, startup, \
             memory_bytes, cpu_percent, disk_bytes, process_limit, tags, backup_limit, \
             database_limit, port_limit, desired_state) \
         SELECT $1, $2, coalesce($3, owner_id), $4, template_id, image, startup, memory_bytes, \
             cpu_percent, disk_bytes, process_limit, tags, backup_limit, database_limit, \
             port_limit, 'offline' \
         FROM servers WHERE id = $5",
    )
    .bind(new.server_id)
    .bind(new.name)
    .bind(new.owner_id)
    .bind(to)
    .bind(new.source_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO server_variables (server_id, key, value) \
         SELECT $1, key, value FROM server_variables WHERE server_id = $2",
    )
    .bind(new.server_id)
    .bind(new.source_id)
    .execute(&mut *tx)
    .await?;
    for (port, choice) in ports.iter().zip(chosen) {
        let (ip, number) = &free[choice];
        sqlx::query(
            "UPDATE allocations SET server_id = $1, is_primary = $2, note = $3 \
             WHERE node_id = $4 AND ip = $5::inet AND port = $6 \
               AND server_id IS NULL AND move_id IS NULL",
        )
        .bind(new.server_id)
        .bind(port.primary)
        .bind(&port.note)
        .bind(to)
        .bind(ip)
        .bind(number)
        .execute(&mut *tx)
        .await?;
    }
    let job = servers::insert_job(
        &mut tx,
        new.job_id,
        JobKind::Clone,
        new.server_id,
        Some(new.user_id),
        None,
        None,
    )
    .await?;
    let hold = servers::insert_job(
        &mut tx,
        new.hold_id,
        JobKind::Clone,
        new.source_id,
        Some(new.user_id),
        None,
        None,
    )
    .await?;
    // None for the source while a change of it is open.
    let (Some(job), Some(hold)) = (job, hold) else {
        return Ok(Start::Busy);
    };
    // The archive on both nodes, and the new server.
    let archive = Some(new.hold_id);
    leave(&mut tx, new.job_id, from, new.source_id, archive).await?;
    leave(&mut tx, new.job_id, to, new.server_id, archive).await?;
    leave(&mut tx, new.job_id, to, new.server_id, None).await?;

    for (id, name) in [(new.source_id, &source_name[..]), (new.server_id, new.name)] {
        let area = Some(ActivityArea::Settings);
        Note::server(new.actor, "server.clone", area, id, name)
            .with("from", source_name.as_str())
            .with("to", new.name)
            .store(&mut tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Start::Started(Box::new(Plan {
        job,
        hold,
        server_id: new.server_id,
        source_id: new.source_id,
        from,
        to,
    })))
}

async fn end(db: &mut PgConnection, job_id: Uuid, why: Option<&str>) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE jobs SET status = CASE WHEN $2::text IS NULL THEN 'succeeded' ELSE 'failed' END, \
             progress = CASE WHEN $2::text IS NULL THEN 100 ELSE progress END, \
             error = $2, finished_at = now() \
         WHERE id = $1 AND status IN ('pending', 'running')",
    )
    .bind(job_id)
    .bind(why)
    .execute(db)
    .await?
    .rows_affected();
    Ok(done > 0)
}

/// The new server has everything: it is off, and both are free again. None when the copy is over
/// already, or the new server is being deleted.
pub async fn finish(pool: &PgPool, plan: &Plan) -> Result<Option<Vec<Ended>>, DbError> {
    let mut tx = pool.begin().await?;
    let wanted: Option<bool> = sqlx::query_scalar(
        "SELECT desired_state <> 'deleted' FROM servers WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(plan.server_id)
    .fetch_optional(&mut *tx)
    .await?;
    if wanted != Some(true) || !end(&mut tx, plan.job.id, None).await? {
        return Ok(None);
    }
    end(&mut tx, plan.hold.id, None).await?;
    sqlx::query(
        "UPDATE servers SET observed_state = 'offline', state_changed_at = now(), problem = NULL \
         WHERE id = $1",
    )
    .bind(plan.server_id)
    .execute(&mut *tx)
    .await?;
    // The new server stays. The archives are temporary.
    sqlx::query(
        "DELETE FROM node_leftovers WHERE node_id = $1 AND server_id = $2 AND backup_id IS NULL",
    )
    .bind(plan.to)
    .bind(plan.server_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    ended(
        pool,
        plan.source_id,
        plan.hold.id,
        plan.server_id,
        plan.job.id,
    )
    .await
    .map(Some)
}

async fn ended(
    pool: &PgPool,
    source_id: Uuid,
    hold_id: Uuid,
    server_id: Uuid,
    job_id: Uuid,
) -> Result<Vec<Ended>, DbError> {
    let mut all = Vec::new();
    for (server_id, id) in [(source_id, hold_id), (server_id, job_id)] {
        if let Some(job) = servers::job(pool, id).await? {
            all.push(Ended { server_id, job });
        }
    }
    Ok(all)
}

/// Ends an open copy as failed, frees the source, and asks for the new server's deletion, in one
/// transaction. None when the job is no open copy to a new server.
pub async fn fail(
    pool: &PgPool,
    job_id: Uuid,
    why: &str,
    by: &Actor,
    user_id: Option<Uuid>,
) -> Result<Option<Failed>, DbError> {
    let mut tx = pool.begin().await?;
    // The one row that names the new server, and the one that names the source.
    let found: Option<(Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT n.server_id, s.server_id, s.backup_id FROM node_leftovers n \
         JOIN jobs j ON j.id = n.move_id AND j.kind = 'clone' AND j.server_id = n.server_id \
         JOIN node_leftovers s ON s.move_id = j.id AND s.server_id <> j.server_id \
         WHERE n.move_id = $1 AND n.backup_id IS NULL",
    )
    .bind(job_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((server_id, source_id, hold_id)) = found else {
        return Ok(None);
    };
    // The server before its jobs, as everywhere.
    let name: Option<String> =
        sqlx::query_scalar("SELECT name FROM servers WHERE id = $1 FOR NO KEY UPDATE")
            .bind(server_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(name) = name else {
        return Ok(None);
    };
    if !end(&mut tx, job_id, Some(why)).await? {
        return Ok(None);
    }
    end(&mut tx, hold_id, Some(why)).await?;
    sqlx::query("UPDATE servers SET desired_state = 'deleted' WHERE id = $1")
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    let delete = servers::insert_job(
        &mut tx,
        Uuid::now_v7(),
        JobKind::Delete,
        server_id,
        user_id,
        None,
        None,
    )
    .await?
    .ok_or_else(|| servers::unreadable("job of a copy"))?;
    Note::server(by, "server.delete", None, server_id, &name)
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(Some(Failed {
        ended: ended(pool, source_id, hold_id, server_id, job_id).await?,
        delete,
    }))
}

/// The open copy that fills this server, with the source's node and ID and the archive's ID.
pub async fn open(
    pool: &PgPool,
    server_id: Uuid,
) -> Result<Option<(Uuid, Uuid, Uuid, Uuid)>, DbError> {
    Ok(sqlx::query_as(
        "SELECT j.id, s.node_id, s.server_id, s.backup_id FROM jobs j \
         JOIN node_leftovers s ON s.move_id = j.id AND s.server_id <> j.server_id \
         WHERE j.server_id = $1 AND j.kind = 'clone' AND j.status IN ('pending', 'running')",
    )
    .bind(server_id)
    .fetch_optional(pool)
    .await?)
}

/// The new server's job of every open copy.
pub async fn all_open(pool: &PgPool) -> Result<Vec<Uuid>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT j.id FROM jobs j JOIN node_leftovers n \
             ON n.move_id = j.id AND n.server_id = j.server_id AND n.backup_id IS NULL \
         WHERE j.kind = 'clone' AND j.status IN ('pending', 'running')",
    )
    .fetch_all(pool)
    .await?)
}
