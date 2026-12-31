//! Moving a server between nodes, as `docs/api/moves.md` describes it, and what a node still has to
//! delete (`node_leftovers`).
//!
//! Every change that decides a move (start, switch, failure) locks the server first, so that
//! exactly one of the switch and a failure happens.

use std::collections::HashSet;

use kurogane_core::{
    account::ActivityArea,
    api::{Job, JobKind},
};
use sqlx::{PgConnection, Row};
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::{Actor, Note},
    nodes::{self, NodeFull},
    servers::{self, Binding},
};

/// A complete backup on the old node's disk, which goes with the server.
pub struct LocalBackup {
    pub id: Uuid,
    pub size_bytes: i64,
    pub sha256: Vec<u8>,
}

/// An open move, as it was when it began.
pub struct Plan {
    pub job: Job,
    pub server_id: Uuid,
    pub from: Uuid,
    pub to: Uuid,
    pub backups: Vec<LocalBackup>,
}

pub struct NewMove<'a> {
    pub job_id: Uuid,
    pub server_id: Uuid,
    pub to: Uuid,
    /// The primary port on the new node, when one is named.
    pub port: Option<u16>,
    pub user_id: Uuid,
    pub actor: &'a Actor,
}

pub enum Start {
    Started(Box<Plan>),
    NoServer,
    /// The server is not off, or has a job.
    Busy,
    NoSuchNode,
    SameNode,
    /// The new node does not have one of the server's mounts.
    MissingMount,
    TooFewPorts,
    NoSuchPort,
    PortTaken,
    /// The new node has not yet removed what it had of this server.
    Leftovers,
    /// The server is in a private network, which is one node's.
    InPrivateNetwork,
    NodeFull(NodeFull),
}

/// One port of a server: a number on an address, with all its protocols.
pub(crate) struct Port {
    pub(crate) number: i32,
    pub(crate) primary: bool,
    pub(crate) note: String,
}

/// Whether a server is off, as SQL.
macro_rules! off {
    () => {
        "desired_state <> 'deleted' \
         AND observed_state IN ('install_failed', 'offline', 'crashed')"
    };
}

/// The server's ports, the primary one first.
pub(crate) async fn ports_of(
    db: &mut PgConnection,
    server_id: Uuid,
) -> Result<Vec<Port>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT port, bool_or(is_primary) AS is_primary, max(note) AS note FROM allocations \
         WHERE server_id = $1 GROUP BY ip, port ORDER BY is_primary DESC, port, ip",
    )
    .bind(server_id)
    .fetch_all(db)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(Port {
                number: row.try_get("port")?,
                primary: row.try_get("is_primary")?,
                note: row.try_get("note")?,
            })
        })
        .collect()
}

/// Which of `free`, sorted by number, each port gets: its own number where that is free, and
/// otherwise the lowest free one. `wanted` is what the first is to have. None with too few.
pub(crate) fn choose(numbers: &[i32], wanted: Option<i32>, free: &[i32]) -> Option<Vec<usize>> {
    let mut taken = HashSet::new();
    let mut chosen = vec![None; numbers.len()];
    for (at, number) in numbers.iter().enumerate() {
        let number = wanted.filter(|_| at == 0).unwrap_or(*number);
        let found = (0..free.len()).find(|i| free[*i] == number && !taken.contains(i));
        if let Some(i) = found {
            taken.insert(i);
            chosen[at] = Some(i);
        }
    }
    // Only now, so that none takes a number that a later one could have kept.
    let mut rest = (0..free.len()).filter(|i| !taken.contains(i));
    chosen
        .into_iter()
        .map(|choice| choice.or_else(|| rest.next()))
        .collect()
}

/// Opens the job of a move, holds the ports on the new node, and stores what is to be removed
/// from the nodes should it fail, all in one transaction.
pub async fn start(pool: &PgPool, new: &NewMove<'_>) -> Result<Start, DbError> {
    let mut tx = pool.begin().await?;
    // The lock that opening any other job takes.
    let server = sqlx::query(concat!(
        "SELECT node_id, name, ",
        off!(),
        " AS off, memory_bytes, disk_bytes FROM servers WHERE id = $1 FOR NO KEY UPDATE"
    ))
    .bind(new.server_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(server) = server else {
        return Ok(Start::NoServer);
    };
    let from: Uuid = server.try_get("node_id")?;
    let name: String = server.try_get("name")?;
    if from == new.to {
        return Ok(Start::SameNode);
    }
    // With the server's row locked, which joining one also takes.
    let networked: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM private_network_members WHERE server_id = $1)",
    )
    .bind(new.server_id)
    .fetch_one(&mut *tx)
    .await?;
    if networked {
        return Ok(Start::InPrivateNetwork);
    }
    // The lock that creating a server takes, so that two cannot choose the same port.
    let Some(room) = nodes::lock_room(&mut tx, new.to).await? else {
        return Ok(Start::NoSuchNode);
    };
    let to_name: String = sqlx::query_scalar("SELECT name FROM nodes WHERE id = $1")
        .bind(new.to)
        .fetch_one(&mut *tx)
        .await?;
    let working: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE server_id = $1 AND status IN ('pending', 'running'))",
    )
    .bind(new.server_id)
    .fetch_one(&mut *tx)
    .await?;
    if working || !server.try_get::<bool, _>("off")? {
        return Ok(Start::Busy);
    }
    // Removing them could otherwise hit what this move puts there.
    let left: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM node_leftovers WHERE node_id = $1 AND server_id = $2)",
    )
    .bind(new.to)
    .bind(new.server_id)
    .fetch_one(&mut *tx)
    .await?;
    if left {
        return Ok(Start::Leftovers);
    }
    // So that none can lose the new node between this look and the job that holds it there.
    sqlx::query(
        "SELECT 1 FROM mounts WHERE id IN (SELECT mount_id FROM server_mounts WHERE server_id = $1) \
         ORDER BY id FOR SHARE",
    )
    .bind(new.server_id)
    .execute(&mut *tx)
    .await?;
    let missing: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM server_mounts s WHERE s.server_id = $1 AND NOT EXISTS \
         (SELECT 1 FROM mount_nodes n WHERE n.mount_id = s.mount_id AND n.node_id = $2))",
    )
    .bind(new.server_id)
    .bind(new.to)
    .fetch_one(&mut *tx)
    .await?;
    if missing {
        return Ok(Start::MissingMount);
    }

    let ports = ports_of(&mut tx, new.server_id).await?;
    let free: Vec<(String, i32)> = sqlx::query_as(
        "SELECT host(ip), port FROM allocations \
         WHERE node_id = $1 AND server_id IS NULL AND move_id IS NULL \
         GROUP BY ip, port HAVING count(*) = 2 ORDER BY port, ip",
    )
    .bind(new.to)
    .fetch_all(&mut *tx)
    .await?;
    let numbers: Vec<i32> = ports.iter().map(|port| port.number).collect();
    let available: Vec<i32> = free.iter().map(|(_, number)| *number).collect();
    let wanted = new.port.map(i32::from);
    if let Some(wanted) = wanted.filter(|wanted| !available.contains(wanted)) {
        let known: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM allocations WHERE node_id = $1 AND port = $2)",
        )
        .bind(new.to)
        .bind(wanted)
        .fetch_one(&mut *tx)
        .await?;
        return Ok(if known {
            Start::PortTaken
        } else {
            Start::NoSuchPort
        });
    }
    let Some(chosen) = choose(&numbers, wanted, &available) else {
        return Ok(Start::TooFewPorts);
    };
    let (memory, disk) = (
        server.try_get("memory_bytes")?,
        server.try_get("disk_bytes")?,
    );
    if let Err(full) = room.take(memory, disk) {
        return Ok(Start::NodeFull(full));
    }

    let job = servers::insert_job(
        &mut tx,
        new.job_id,
        JobKind::Move,
        new.server_id,
        Some(new.user_id),
        None,
        None,
    )
    .await?;
    let Some(job) = job else {
        return Ok(Start::Busy);
    };
    for (port, choice) in ports.iter().zip(chosen) {
        let (ip, number) = &free[choice];
        let held = sqlx::query(
            "UPDATE allocations SET move_id = $1, is_primary = $2, note = $3 \
             WHERE node_id = $4 AND ip = $5::inet AND port = $6 \
               AND server_id IS NULL AND move_id IS NULL",
        )
        .bind(new.job_id)
        .bind(port.primary)
        .bind(&port.note)
        .bind(new.to)
        .bind(ip)
        .bind(number)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if held != 2 {
            return Ok(Start::PortTaken);
        }
    }
    sqlx::query("INSERT INTO server_moves (job_id, from_node_id, to_node_id) VALUES ($1, $2, $3)")
        .bind(new.job_id)
        .bind(from)
        .bind(new.to)
        .execute(&mut *tx)
        .await?;

    let rows = sqlx::query(
        "SELECT id, size_bytes, sha256 FROM backups \
         WHERE server_id = $1 AND node_id = $2 AND storage_id IS NULL AND status = 'complete' \
         ORDER BY id",
    )
    .bind(new.server_id)
    .bind(from)
    .fetch_all(&mut *tx)
    .await?;
    let backups = rows
        .iter()
        .map(|row| {
            Ok(LocalBackup {
                id: row.try_get("id")?,
                size_bytes: row.try_get("size_bytes")?,
                sha256: row.try_get("sha256")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    // Everything the two nodes are about to be asked to make: the archive on both, and on the
    // new one the server and the backups.
    leave(&mut tx, new.job_id, from, new.server_id, Some(new.job_id)).await?;
    leave(&mut tx, new.job_id, new.to, new.server_id, Some(new.job_id)).await?;
    leave(&mut tx, new.job_id, new.to, new.server_id, None).await?;
    for backup in &backups {
        leave(&mut tx, new.job_id, new.to, new.server_id, Some(backup.id)).await?;
    }

    let from_name: String = sqlx::query_scalar("SELECT name FROM nodes WHERE id = $1")
        .bind(from)
        .fetch_one(&mut *tx)
        .await?;
    let area = Some(ActivityArea::Settings);
    Note::server(new.actor, "server.move", area, new.server_id, &name)
        .with("from", from_name)
        .with("to", to_name)
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(Start::Started(Box::new(Plan {
        job,
        server_id: new.server_id,
        from,
        to: new.to,
        backups,
    })))
}

pub(crate) async fn leave(
    db: &mut PgConnection,
    job_id: Uuid,
    node_id: Uuid,
    server_id: Uuid,
    backup_id: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO node_leftovers (id, node_id, server_id, backup_id, move_id) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (node_id, server_id, backup_id) DO UPDATE SET move_id = excluded.move_id",
    )
    .bind(Uuid::now_v7())
    .bind(node_id)
    .bind(server_id)
    .bind(backup_id)
    .bind(job_id)
    .execute(db)
    .await?;
    Ok(())
}

/// The ports held for a move, the primary one first.
pub async fn held(pool: &PgPool, job_id: Uuid) -> Result<Vec<Binding>, DbError> {
    let rows: Vec<(String, i32, bool)> = sqlx::query_as(
        "SELECT host(ip), port, protocol = 'udp' FROM allocations \
         WHERE move_id = $1 ORDER BY is_primary DESC, port, protocol",
    )
    .bind(job_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(ip, port, udp)| Binding { ip, port, udp })
        .collect())
}

/// Notes how far a move or a copy is. None when it is over. Progress never goes back.
pub async fn progress(pool: &PgPool, job_id: Uuid, percent: i16) -> Result<Option<Job>, DbError> {
    let changed = sqlx::query(
        "UPDATE jobs SET status = 'running', progress = greatest(coalesce(progress, 0), $2) \
         WHERE id = $1 AND kind IN ('move', 'clone') AND status IN ('pending', 'running') \
           AND (status = 'pending' OR coalesce(progress, -1) < $2)",
    )
    .bind(job_id)
    .bind(percent.clamp(0, 99))
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Ok(None);
    }
    servers::job(pool, job_id).await
}

/// Changes what is added to the line numbers of the server's node.
pub async fn set_console_base(pool: &PgPool, server_id: Uuid, base: i64) -> Result<(), DbError> {
    sqlx::query("UPDATE servers SET console_base = $2 WHERE id = $1")
        .bind(server_id)
        .bind(base)
        .execute(pool)
        .await?;
    Ok(())
}

/// The switch: the server, its ports and its backups go to the new node, and what is on the old
/// one is marked for removal. False, with nothing changed, when the move is over or the server
/// is no longer as it was. The new node's console lines are numbered on from `console_base`.
pub async fn switch(pool: &PgPool, plan: &Plan, console_base: i64) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    // Its node changes, which other tables refer to.
    let off: Option<bool> = sqlx::query_scalar(concat!(
        "SELECT ",
        off!(),
        " AND node_id = $2 FROM servers WHERE id = $1 FOR UPDATE"
    ))
    .bind(plan.server_id)
    .bind(plan.from)
    .fetch_optional(&mut *tx)
    .await?;
    if off != Some(true) {
        return Ok(false);
    }
    let done = sqlx::query(
        "UPDATE jobs SET status = 'succeeded', progress = 100, finished_at = now() \
         WHERE id = $1 AND kind = 'move' AND status IN ('pending', 'running')",
    )
    .bind(plan.job.id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if done == 0 {
        return Ok(false);
    }
    // A backup that was not taken along would be left behind.
    let moved: Vec<Uuid> = plan.backups.iter().map(|backup| backup.id).collect();
    let left_behind: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM backups WHERE server_id = $1 AND node_id = $2 \
         AND storage_id IS NULL AND status IN ('running', 'complete') AND NOT id = ANY($3))",
    )
    .bind(plan.server_id)
    .bind(plan.from)
    .bind(&moved)
    .fetch_one(&mut *tx)
    .await?;
    let ports = ports_of(&mut tx, plan.server_id).await?.len();
    let held: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT DISTINCT ip, port FROM allocations WHERE move_id = $1) p",
    )
    .bind(plan.job.id)
    .fetch_one(&mut *tx)
    .await?;
    if left_behind || usize::try_from(held).ok() != Some(ports) {
        return Ok(false);
    }

    sqlx::query(
        "UPDATE allocations SET server_id = NULL, is_primary = false, note = '' WHERE server_id = $1",
    )
    .bind(plan.server_id)
    .execute(&mut *tx)
    .await?;
    // One that was never installed properly stays so.
    sqlx::query(
        "UPDATE servers SET node_id = $2, desired_state = 'offline', asleep = false, \
             observed_state = CASE observed_state WHEN 'install_failed' THEN observed_state \
                                                  ELSE 'offline' END, \
             state_changed_at = now(), started_at = NULL, exit_code = NULL, \
             out_of_memory = false, problem = NULL, console_base = $3 \
         WHERE id = $1",
    )
    .bind(plan.server_id)
    .bind(plan.to)
    .bind(console_base)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE allocations SET server_id = $2, move_id = NULL WHERE move_id = $1")
        .bind(plan.job.id)
        .bind(plan.server_id)
        .execute(&mut *tx)
        .await?;
    // Those on the old node's disk that are to be removed there stay with it.
    sqlx::query(
        "UPDATE backups SET node_id = $3 WHERE server_id = $1 AND node_id = $2 \
         AND (status = 'complete' OR (status = 'failed' AND NOT stored))",
    )
    .bind(plan.server_id)
    .bind(plan.from)
    .bind(plan.to)
    .execute(&mut *tx)
    .await?;
    leave(&mut tx, plan.job.id, plan.from, plan.server_id, None).await?;
    for id in &moved {
        leave(&mut tx, plan.job.id, plan.from, plan.server_id, Some(*id)).await?;
    }
    // What the new node now holds for good. A backup deleted meanwhile is not among them.
    sqlx::query(
        "DELETE FROM node_leftovers l WHERE l.node_id = $1 AND l.server_id = $2 \
         AND (l.backup_id IS NULL OR EXISTS \
              (SELECT 1 FROM backups b WHERE b.id = l.backup_id AND b.node_id = $1 \
               AND b.status = 'complete'))",
    )
    .bind(plan.to)
    .bind(plan.server_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Ends an open move as failed and frees the ports held for it. None when it is over, after
/// which it cannot switch either.
pub async fn fail(pool: &PgPool, job_id: Uuid, why: &str) -> Result<Option<Job>, DbError> {
    let mut tx = pool.begin().await?;
    let server_id: Option<Uuid> =
        sqlx::query_scalar("SELECT server_id FROM jobs WHERE id = $1 AND kind = 'move'")
            .bind(job_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(server_id) = server_id else {
        return Ok(None);
    };
    // The server before its jobs, as in the switch.
    let name: Option<String> =
        sqlx::query_scalar("SELECT name FROM servers WHERE id = $1 FOR NO KEY UPDATE")
            .bind(server_id)
            .fetch_optional(&mut *tx)
            .await?;
    let done = sqlx::query(
        "UPDATE jobs SET status = 'failed', error = $2, finished_at = now() \
         WHERE id = $1 AND status IN ('pending', 'running')",
    )
    .bind(job_id)
    .bind(why)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if done == 0 {
        return Ok(None);
    }
    sqlx::query(
        "UPDATE allocations SET move_id = NULL, is_primary = false, note = '' WHERE move_id = $1",
    )
    .bind(job_id)
    .execute(&mut *tx)
    .await?;
    let nodes: Option<(String, String)> = sqlx::query_as(
        "SELECT f.name, t.name FROM server_moves m JOIN nodes f ON f.id = m.from_node_id \
         JOIN nodes t ON t.id = m.to_node_id WHERE m.job_id = $1",
    )
    .bind(job_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let (Some(name), Some((from, to))) = (name, nodes) {
        let area = Some(ActivityArea::Settings);
        Note::server(
            &Actor::system(),
            "server.move_failed",
            area,
            server_id,
            &name,
        )
        .with("from", from)
        .with("to", to)
        .store(&mut tx)
        .await?;
    }
    tx.commit().await?;
    servers::job(pool, job_id).await
}

/// The open move of a server, with the node it leaves.
pub async fn open(pool: &PgPool, server_id: Uuid) -> Result<Option<(Uuid, Uuid)>, DbError> {
    Ok(sqlx::query_as(
        "SELECT j.id, m.from_node_id FROM jobs j JOIN server_moves m ON m.job_id = j.id \
         WHERE j.server_id = $1 AND j.status IN ('pending', 'running')",
    )
    .bind(server_id)
    .fetch_optional(pool)
    .await?)
}

/// Every open move, by job.
pub async fn all_open(pool: &PgPool) -> Result<Vec<Uuid>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM jobs WHERE kind = 'move' AND status IN ('pending', 'running')",
    )
    .fetch_all(pool)
    .await?)
}

/// Something a node still has to delete.
#[derive(Clone, Debug)]
pub struct Leftover {
    pub id: Uuid,
    pub node_id: Uuid,
    pub server_id: Uuid,
    /// None for the server itself.
    pub backup_id: Option<Uuid>,
    /// The move that stored it, when it is the server's.
    pub move_id: Option<Uuid>,
}

/// What may be removed now: nothing of an open move, and never the server or a backup from the
/// node that it is stored on.
pub async fn leftovers(pool: &PgPool) -> Result<Vec<Leftover>, DbError> {
    let rows = sqlx::query(
        "SELECT l.id, l.node_id, l.server_id, l.backup_id, l.move_id FROM node_leftovers l \
         WHERE NOT EXISTS (SELECT 1 FROM jobs j WHERE j.id = l.move_id \
                           AND j.status IN ('pending', 'running')) \
           AND NOT EXISTS (SELECT 1 FROM servers s WHERE l.backup_id IS NULL \
                           AND s.id = l.server_id AND s.node_id = l.node_id) \
           AND NOT EXISTS (SELECT 1 FROM backups b WHERE b.id = l.backup_id \
                           AND b.node_id = l.node_id) \
         ORDER BY l.id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            Ok(Leftover {
                id: row.try_get("id")?,
                node_id: row.try_get("node_id")?,
                server_id: row.try_get("server_id")?,
                backup_id: row.try_get("backup_id")?,
                move_id: row.try_get("move_id")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

/// The node has said that it is gone.
pub async fn removed(pool: &PgPool, id: Uuid) -> Result<(), DbError> {
    sqlx::query("DELETE FROM node_leftovers WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::choose;

    #[test]
    fn ports_keep_their_numbers_or_take_the_lowest_free() {
        // The first may not take what the second can keep.
        assert_eq!(choose(&[7000, 2000], None, &[2000, 3000]), Some(vec![1, 0]));
        assert_eq!(choose(&[2000], Some(3000), &[2000, 3000]), Some(vec![1]));
        assert_eq!(choose(&[1, 2], None, &[9]), None);
    }
}
