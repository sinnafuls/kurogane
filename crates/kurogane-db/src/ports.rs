//! The ports of a server. Each is a TCP and a UDP allocation of its node, which change together.
//!
//! Every change locks the server, which no job can then begin on, and whoever takes a free port
//! locks the node after it.

use kurogane_core::{account::ActivityArea, network::Port};
use sqlx::{Postgres, Row, Transaction, postgres::PgRow};
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::{Actor, Note},
    servers,
};

/// A free port of a node `$1`: not used, and not held for a server that is being moved to it.
macro_rules! free {
    ($rest:literal) => {
        concat!(
            "SELECT host(ip), port FROM allocations \
             WHERE node_id = $1 AND server_id IS NULL AND move_id IS NULL ",
            $rest
        )
    };
}

macro_rules! ports_of {
    ($rest:literal) => {
        concat!(
            "SELECT id, host(ip) AS ip, port, note, is_primary FROM allocations \
             WHERE server_id = $1 AND protocol = 'tcp' ",
            $rest
        )
    };
}

fn port_from_row(row: &PgRow) -> Result<Port, sqlx::Error> {
    Ok(Port {
        id: row.try_get("id")?,
        ip: row.try_get("ip")?,
        port: u16::try_from(row.try_get::<i32, _>("port")?)
            .map_err(|_| servers::unreadable("port"))?,
        note: row.try_get("note")?,
        primary: row.try_get("is_primary")?,
    })
}

/// The primary port first.
pub async fn list(pool: &PgPool, server_id: Uuid) -> Result<Vec<Port>, DbError> {
    let rows = sqlx::query(ports_of!("ORDER BY is_primary DESC, port, ip"))
        .bind(server_id)
        .fetch_all(pool)
        .await?;
    Ok(rows.iter().map(port_from_row).collect::<Result<_, _>>()?)
}

/// The server's limit, and whether its node has a free port. `None` when there is no server.
pub async fn room(pool: &PgPool, server_id: Uuid) -> Result<Option<(i16, bool)>, DbError> {
    Ok(sqlx::query_as(
        "SELECT port_limit, EXISTS (SELECT 1 FROM allocations a WHERE a.node_id = s.node_id \
             AND a.server_id IS NULL AND a.move_id IS NULL GROUP BY ip, port HAVING count(*) = 2) \
         FROM servers s WHERE s.id = $1",
    )
    .bind(server_id)
    .fetch_optional(pool)
    .await?)
}

/// A server locked against other changes of its ports and against new jobs.
struct Locked {
    tx: Transaction<'static, Postgres>,
    server_id: Uuid,
    name: String,
    node_id: Uuid,
    limit: i16,
}

enum Lock {
    Held(Locked),
    NoServer,
    /// It is being installed, restored, moved or deleted.
    Busy,
}

async fn lock(pool: &PgPool, server_id: Uuid) -> Result<Lock, DbError> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT name, node_id, port_limit FROM servers WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(server_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(Lock::NoServer);
    };
    if servers::open_job_in(&mut tx, server_id).await?.is_some() {
        return Ok(Lock::Busy);
    }
    Ok(Lock::Held(Locked {
        server_id,
        name: row.try_get("name")?,
        node_id: row.try_get("node_id")?,
        limit: row.try_get("port_limit")?,
        tx,
    }))
}

impl Locked {
    fn note(&self, actor: &Actor, action: &'static str, port: u16) -> Note {
        let area = Some(ActivityArea::Settings);
        Note::server(actor, action, area, self.server_id, &self.name).with("port", port)
    }

    async fn find(&mut self, id: Uuid) -> Result<Option<Port>, DbError> {
        let row = sqlx::query(ports_of!("AND id = $2"))
            .bind(self.server_id)
            .bind(id)
            .fetch_optional(&mut *self.tx)
            .await?;
        Ok(row.as_ref().map(port_from_row).transpose()?)
    }
}

/// What both allocations of a port are found by, after the server.
const BOTH: &str = "server_id = $1 AND ip = $2::inet AND port = $3";

pub enum Added {
    Done(Port),
    NoServer,
    Busy,
    /// The server has as many extra ports as people may add.
    Limit,
    /// The asked one is used or held.
    Taken,
    NoneFree,
    /// The node has no allocation for the asked one.
    NoSuchPort,
}

/// Adds the asked port, or the lowest free one. `past_limit` is for admins.
pub async fn add(
    pool: &PgPool,
    server_id: Uuid,
    note: &str,
    wanted: Option<u16>,
    past_limit: bool,
    actor: &Actor,
) -> Result<Added, DbError> {
    let mut server = match lock(pool, server_id).await? {
        Lock::Held(server) => server,
        Lock::NoServer => return Ok(Added::NoServer),
        Lock::Busy => return Ok(Added::Busy),
    };
    if !past_limit {
        let extra: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM allocations \
             WHERE server_id = $1 AND protocol = 'tcp' AND NOT is_primary",
        )
        .bind(server_id)
        .fetch_one(&mut *server.tx)
        .await?;
        if extra >= i64::from(server.limit) {
            return Ok(Added::Limit);
        }
    }
    // One at a time on each node, as for new servers, so that two cannot choose the same port.
    sqlx::query("SELECT 1 FROM nodes WHERE id = $1 FOR NO KEY UPDATE")
        .bind(server.node_id)
        .execute(&mut *server.tx)
        .await?;
    let wanted = wanted.map(i32::from);
    let free: Option<(String, i32)> = sqlx::query_as(free!(
        "AND ($2::integer IS NULL OR port = $2) \
         GROUP BY ip, port HAVING count(*) = 2 ORDER BY port, ip LIMIT 1"
    ))
    .bind(server.node_id)
    .bind(wanted)
    .fetch_optional(&mut *server.tx)
    .await?;
    let Some((ip, port)) = free else {
        let Some(wanted) = wanted else {
            return Ok(Added::NoneFree);
        };
        let known: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM allocations WHERE node_id = $1 AND port = $2)",
        )
        .bind(server.node_id)
        .bind(wanted)
        .fetch_one(&mut *server.tx)
        .await?;
        return Ok(if known {
            Added::Taken
        } else {
            Added::NoSuchPort
        });
    };
    let taken = sqlx::query(
        "UPDATE allocations SET server_id = $1, is_primary = false, note = $5 \
         WHERE node_id = $2 AND ip = $3::inet AND port = $4 \
           AND server_id IS NULL AND move_id IS NULL",
    )
    .bind(server_id)
    .bind(server.node_id)
    .bind(&ip)
    .bind(port)
    .bind(note)
    .execute(&mut *server.tx)
    .await?;
    if taken.rows_affected() != 2 {
        return Ok(Added::Taken);
    }
    let row = sqlx::query(ports_of!("AND ip = $2::inet AND port = $3"))
        .bind(server_id)
        .bind(&ip)
        .bind(port)
        .fetch_one(&mut *server.tx)
        .await?;
    let added = port_from_row(&row)?;
    server
        .note(actor, "network.add", added.port)
        .store(&mut server.tx)
        .await?;
    server.tx.commit().await?;
    Ok(Added::Done(added))
}

pub enum Updated {
    Done(Port),
    NoServer,
    Busy,
    NoPort,
}

/// Changes the note, and makes the port the primary one if asked.
pub async fn update(
    pool: &PgPool,
    server_id: Uuid,
    id: Uuid,
    note: Option<&str>,
    primary: bool,
    actor: &Actor,
) -> Result<Updated, DbError> {
    let mut server = match lock(pool, server_id).await? {
        Lock::Held(server) => server,
        Lock::NoServer => return Ok(Updated::NoServer),
        Lock::Busy => return Ok(Updated::Busy),
    };
    let Some(mut port) = server.find(id).await? else {
        return Ok(Updated::NoPort);
    };
    let note = note.filter(|note| *note != port.note);
    let primary = primary && !port.primary;
    if note.is_none() && !primary {
        return Ok(Updated::Done(port));
    }
    if primary {
        // First, as there is never more than one.
        sqlx::query("UPDATE allocations SET is_primary = false WHERE server_id = $1")
            .bind(server_id)
            .execute(&mut *server.tx)
            .await?;
        port.primary = true;
    }
    if let Some(note) = note {
        note.clone_into(&mut port.note);
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE allocations SET note = $4, is_primary = $5 WHERE {BOTH}"
    )))
    .bind(server_id)
    .bind(&port.ip)
    .bind(i32::from(port.port))
    .bind(&port.note)
    .bind(port.primary)
    .execute(&mut *server.tx)
    .await?;
    server
        .note(actor, "network.update", port.port)
        .store(&mut server.tx)
        .await?;
    server.tx.commit().await?;
    Ok(Updated::Done(port))
}

pub enum Removed {
    Done,
    NoServer,
    Busy,
    NoPort,
    Primary,
}

pub async fn remove(
    pool: &PgPool,
    server_id: Uuid,
    id: Uuid,
    actor: &Actor,
) -> Result<Removed, DbError> {
    let mut server = match lock(pool, server_id).await? {
        Lock::Held(server) => server,
        Lock::NoServer => return Ok(Removed::NoServer),
        Lock::Busy => return Ok(Removed::Busy),
    };
    let Some(port) = server.find(id).await? else {
        return Ok(Removed::NoPort);
    };
    if port.primary {
        return Ok(Removed::Primary);
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE allocations SET server_id = NULL, note = '' WHERE {BOTH}"
    )))
    .bind(server_id)
    .bind(&port.ip)
    .bind(i32::from(port.port))
    .execute(&mut *server.tx)
    .await?;
    server
        .note(actor, "network.remove", port.port)
        .store(&mut server.tx)
        .await?;
    server.tx.commit().await?;
    Ok(Removed::Done)
}

/// How many extra ports people may add by themselves. False when there is no such server.
/// Nothing is recorded when it is so already.
pub async fn set_limit(
    pool: &PgPool,
    server_id: Uuid,
    limit: i16,
    actor: &Actor,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let row: Option<(String, i16)> =
        sqlx::query_as("SELECT name, port_limit FROM servers WHERE id = $1 FOR NO KEY UPDATE")
            .bind(server_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((name, old)) = row else {
        return Ok(false);
    };
    if old != limit {
        sqlx::query("UPDATE servers SET port_limit = $2 WHERE id = $1")
            .bind(server_id)
            .bind(limit)
            .execute(&mut *tx)
            .await?;
        let area = Some(ActivityArea::Settings);
        Note::server(actor, "network.settings", area, server_id, &name)
            .with("limit", limit)
            .store(&mut tx)
            .await?;
        tx.commit().await?;
    }
    Ok(true)
}
