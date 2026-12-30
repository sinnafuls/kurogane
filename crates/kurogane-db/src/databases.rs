//! Database hosts and the databases of servers. `docs/api/databases.md` says how they behave.
//!
//! A row of `databases` is stored before its host is asked for anything and removed only after
//! the host has confirmed that nothing is left, so what is on a host is always known here.

use kurogane_core::databases::{DatabaseHost, DatabaseHostRef, DatabaseStatus, DatabaseTls};
use sqlx::{PgConnection, Row, postgres::PgRow};
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note};

/// A host with everything that is stored of it.
#[derive(Clone)]
pub struct Host {
    pub id: Uuid,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub public_address: Option<String>,
    pub public_port: Option<u16>,
    pub tls: DatabaseTls,
    pub username: String,
    /// Sealed with the host's ID. None once the key was lost.
    pub password: Option<Vec<u8>>,
    pub node_id: Option<Uuid>,
}

impl Host {
    /// What someone who uses a database on it needs to know.
    #[must_use]
    pub fn reference(&self) -> DatabaseHostRef {
        DatabaseHostRef {
            id: self.id,
            name: self.name.clone(),
            address: self
                .public_address
                .clone()
                .unwrap_or_else(|| self.address.clone()),
            port: self.public_port.unwrap_or(self.port),
        }
    }
}

macro_rules! host_columns {
    () => {
        "h.id, h.name, h.address, h.port, h.public_address, h.public_port, h.tls, h.username, \
         h.password, h.node_id"
    };
}

fn tls_name(tls: DatabaseTls) -> &'static str {
    match tls {
        DatabaseTls::Off => "off",
        DatabaseTls::Required => "required",
        DatabaseTls::Verified => "verified",
    }
}

fn port_of(value: i32) -> Result<u16, sqlx::Error> {
    u16::try_from(value).map_err(|error| sqlx::Error::Decode(error.into()))
}

fn host_from_row(row: &PgRow) -> Result<Host, sqlx::Error> {
    Ok(Host {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        address: row.try_get("address")?,
        port: port_of(row.try_get("port")?)?,
        public_address: row.try_get("public_address")?,
        public_port: row
            .try_get::<Option<i32>, _>("public_port")?
            .map(port_of)
            .transpose()?,
        // The column allows these three only.
        tls: match row.try_get::<&str, _>("tls")? {
            "off" => DatabaseTls::Off,
            "required" => DatabaseTls::Required,
            _ => DatabaseTls::Verified,
        },
        username: row.try_get("username")?,
        password: row.try_get("password")?,
        node_id: row.try_get("node_id")?,
    })
}

pub async fn host(pool: &PgPool, id: Uuid) -> Result<Option<Host>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT ",
        host_columns!(),
        " FROM database_hosts h WHERE h.id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(host_from_row).transpose()?)
}

/// A host as admins see it, never with its password.
fn admin_view(row: &PgRow) -> Result<DatabaseHost, sqlx::Error> {
    let host = host_from_row(row)?;
    Ok(DatabaseHost {
        id: host.id,
        name: host.name,
        address: host.address,
        port: host.port,
        public_address: host.public_address,
        public_port: host.public_port,
        tls: host.tls,
        username: host.username,
        password_set: host.password.is_some(),
        node_id: host.node_id,
        databases: row.try_get("databases")?,
        created_at: row.try_get("created_at")?,
    })
}

/// By name: every host, or the one asked for.
pub async fn admin_hosts(pool: &PgPool, id: Option<Uuid>) -> Result<Vec<DatabaseHost>, DbError> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        host_columns!(),
        ", h.created_at, (SELECT count(*) FROM databases d WHERE d.host_id = h.id) AS databases \
         FROM database_hosts h WHERE $1::uuid IS NULL OR h.id = $1 ORDER BY lower(h.name)"
    ))
    .bind(id)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(admin_view).collect::<Result<_, _>>()?)
}

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("another host has that name")]
    NameTaken,
    #[error("there is no such node")]
    NoNode,
    #[error("the host has databases")]
    InUse,
    #[error("there is no such host")]
    NotFound,
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for HostError {
    fn from(error: sqlx::Error) -> Self {
        match error.as_database_error().and_then(|e| e.constraint()) {
            Some("database_hosts_name_key") => Self::NameTaken,
            Some("database_hosts_node_id_fkey") => Self::NoNode,
            Some("databases_host_id_fkey") => Self::InUse,
            _ => Self::Db(error.into()),
        }
    }
}

pub async fn insert_host(pool: &PgPool, host: &Host, note: &Note) -> Result<(), HostError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO database_hosts (id, name, address, port, public_address, public_port, tls, \
                                     username, password, node_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(host.id)
    .bind(&host.name)
    .bind(&host.address)
    .bind(i32::from(host.port))
    .bind(&host.public_address)
    .bind(host.public_port.map(i32::from))
    .bind(tls_name(host.tls))
    .bind(&host.username)
    .bind(&host.password)
    .bind(host.node_id)
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Stores what `host` now says. A host with databases keeps its address and port.
pub async fn update_host(pool: &PgPool, host: &Host, note: &Note) -> Result<(), HostError> {
    let mut tx = pool.begin().await?;
    // Against a database being made on it, which takes a share of this lock.
    let stored: Option<(String, i32)> =
        sqlx::query_as("SELECT address, port FROM database_hosts WHERE id = $1 FOR UPDATE")
            .bind(host.id)
            .fetch_optional(&mut *tx)
            .await?;
    let (address, port) = stored.ok_or(HostError::NotFound)?;
    if address != host.address || port != i32::from(host.port) {
        let used: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM databases WHERE host_id = $1)")
                .bind(host.id)
                .fetch_one(&mut *tx)
                .await?;
        if used {
            return Err(HostError::InUse);
        }
    }
    sqlx::query(
        "UPDATE database_hosts SET name = $2, address = $3, port = $4, public_address = $5, \
                public_port = $6, tls = $7, username = $8, password = $9, node_id = $10 \
         WHERE id = $1",
    )
    .bind(host.id)
    .bind(&host.name)
    .bind(&host.address)
    .bind(i32::from(host.port))
    .bind(&host.public_address)
    .bind(host.public_port.map(i32::from))
    .bind(tls_name(host.tls))
    .bind(&host.username)
    .bind(&host.password)
    .bind(host.node_id)
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn delete_host(pool: &PgPool, id: Uuid, note: &Note) -> Result<(), HostError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("DELETE FROM database_hosts WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Err(HostError::NotFound);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

/// A database and the host it is on.
#[derive(Clone)]
pub struct Database {
    pub id: Uuid,
    pub server_id: Uuid,
    pub name: String,
    pub note: String,
    pub username: String,
    /// Sealed with the database's ID. None once the key was lost.
    pub password: Option<Vec<u8>>,
    pub connect_from: String,
    /// None once it is being deleted.
    pub status: Option<DatabaseStatus>,
    pub created_at: time::OffsetDateTime,
    pub host: Host,
}

macro_rules! select_databases {
    ($rest:literal) => {
        concat!(
            "SELECT ",
            host_columns!(),
            ", d.id AS database_id, d.server_id, d.name AS database_name, d.note, \
               d.username AS database_username, d.password AS database_password, d.connect_from, \
               d.status, d.created_at \
             FROM databases d JOIN database_hosts h ON h.id = d.host_id ",
            $rest
        )
    };
}

fn database_from_row(row: &PgRow) -> Result<Database, sqlx::Error> {
    Ok(Database {
        id: row.try_get("database_id")?,
        server_id: row.try_get("server_id")?,
        name: row.try_get("database_name")?,
        note: row.try_get("note")?,
        username: row.try_get("database_username")?,
        password: row.try_get("database_password")?,
        connect_from: row.try_get("connect_from")?,
        status: match row.try_get::<&str, _>("status")? {
            "creating" => Some(DatabaseStatus::Creating),
            "ready" => Some(DatabaseStatus::Ready),
            _ => None,
        },
        created_at: row.try_get("created_at")?,
        host: host_from_row(row)?,
    })
}

/// A server's databases, newest first, without those being deleted.
pub async fn list(pool: &PgPool, server_id: Uuid) -> Result<Vec<Database>, DbError> {
    let rows = sqlx::query(select_databases!(
        "WHERE d.server_id = $1 AND d.status <> 'deleting' ORDER BY d.id DESC"
    ))
    .bind(server_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(database_from_row)
        .collect::<Result<_, _>>()?)
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<Database>, DbError> {
    let row = sqlx::query(select_databases!("WHERE d.id = $1"))
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(database_from_row).transpose()?)
}

/// How many databases the server may have, and the hosts it may use.
pub async fn limit_and_hosts(
    pool: &PgPool,
    server_id: Uuid,
) -> Result<Option<(i16, Vec<Host>)>, DbError> {
    let server: Option<(i16, Uuid)> =
        sqlx::query_as("SELECT database_limit, node_id FROM servers WHERE id = $1")
            .bind(server_id)
            .fetch_optional(pool)
            .await?;
    let Some((limit, node_id)) = server else {
        return Ok(None);
    };
    let rows = sqlx::query(concat!(
        "SELECT ",
        host_columns!(),
        " FROM database_hosts h \
         WHERE h.password IS NOT NULL AND (h.node_id IS NULL OR h.node_id = $1) \
         ORDER BY lower(h.name)"
    ))
    .bind(node_id)
    .fetch_all(pool)
    .await?;
    let hosts = rows.iter().map(host_from_row).collect::<Result<_, _>>()?;
    Ok(Some((limit, hosts)))
}

/// How many of a server's databases may wait for their host to remove them before it gets no new
/// ones. Otherwise a host that is away would let anyone pile them up.
const MAX_DELETING: i64 = 20;

/// A database that is about to be made.
pub struct NewDatabase<'a> {
    pub id: Uuid,
    pub server_id: Uuid,
    /// None lets the panel choose.
    pub host_id: Option<Uuid>,
    pub name: &'a str,
    pub note: &'a str,
    pub username: &'a str,
    pub password: &'a [u8],
    pub connect_from: &'a str,
}

#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error("there is no such server")]
    NoServer,
    #[error("the server has a database with that name")]
    NameTaken,
    #[error("the server may have no more databases")]
    Limit,
    #[error("too many of the server's databases are still being deleted")]
    Deleting,
    #[error("the server may use no host")]
    NoHost,
    #[error("the server may not use that host")]
    BadHost,
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for CreateError {
    fn from(error: sqlx::Error) -> Self {
        match error.as_database_error().and_then(|e| e.constraint()) {
            // Two servers whose IDs end alike.
            Some("databases_host_id_name_key") => Self::NameTaken,
            _ => Self::Db(error.into()),
        }
    }
}

/// Stores the row, as `creating`, and chooses its host.
pub async fn insert(pool: &PgPool, new: &NewDatabase<'_>) -> Result<Host, CreateError> {
    let mut tx = pool.begin().await?;
    // Creates of one server take turns, so that two cannot both pass the limit.
    let server: Option<(i16, Uuid)> = sqlx::query_as(
        "SELECT database_limit, node_id FROM servers WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(new.server_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (limit, node_id) = server.ok_or(CreateError::NoServer)?;
    // Also against those being deleted, whose removal would take the new one with them. Without
    // regard to case, as a host may hold names that way.
    let (taken, count, deleting): (bool, i64, i64) = sqlx::query_as(
        "SELECT coalesce(bool_or(lower(name) = lower($2)), false), \
                count(*) FILTER (WHERE status <> 'deleting'), \
                count(*) FILTER (WHERE status = 'deleting') \
         FROM databases WHERE server_id = $1",
    )
    .bind(new.server_id)
    .bind(new.name)
    .fetch_one(&mut *tx)
    .await?;
    if taken {
        return Err(CreateError::NameTaken);
    }
    if count >= i64::from(limit) {
        return Err(CreateError::Limit);
    }
    if deleting >= MAX_DELETING {
        return Err(CreateError::Deleting);
    }
    let row = sqlx::query(concat!(
        "SELECT ",
        host_columns!(),
        " FROM database_hosts h \
         WHERE h.password IS NOT NULL AND (h.node_id IS NULL OR h.node_id = $1) \
           AND ($2::uuid IS NULL OR h.id = $2) \
         ORDER BY h.node_id IS NULL, \
                  (SELECT count(*) FROM databases d WHERE d.host_id = h.id), h.id \
         LIMIT 1 FOR SHARE OF h"
    ))
    .bind(node_id)
    .bind(new.host_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Err(if new.host_id.is_some() {
            CreateError::BadHost
        } else {
            CreateError::NoHost
        });
    };
    let host = host_from_row(&row)?;
    sqlx::query(
        "INSERT INTO databases (id, server_id, host_id, name, note, username, password, \
                                connect_from) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(new.id)
    .bind(new.server_id)
    .bind(host.id)
    .bind(new.name)
    .bind(new.note)
    .bind(new.username)
    .bind(new.password)
    .bind(new.connect_from)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(host)
}

/// The host has made it. False when it is to be deleted by now.
pub async fn ready(pool: &PgPool, id: Uuid, note: &Note) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done =
        sqlx::query("UPDATE databases SET status = 'ready' WHERE id = $1 AND status = 'creating'")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// Marks it for deletion, with the entry for who asked. False when it was already.
pub async fn mark_deleting(pool: &PgPool, id: Uuid, note: Option<&Note>) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query(
        "UPDATE databases SET status = 'deleting' WHERE id = $1 AND status <> 'deleting'",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    if let Some(note) = note {
        note.store(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// What was still being made when the panel stopped is to be undone.
pub async fn abandon_creating(pool: &PgPool) -> Result<(), DbError> {
    sqlx::query("UPDATE databases SET status = 'deleting' WHERE status = 'creating'")
        .execute(pool)
        .await?;
    Ok(())
}

/// Those whose host still has to remove them.
pub async fn deleting(pool: &PgPool) -> Result<Vec<Uuid>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT id FROM databases WHERE status = 'deleting' ORDER BY id")
            .fetch_all(pool)
            .await?,
    )
}

/// Forgets a database that its host no longer has.
pub async fn remove(pool: &PgPool, id: Uuid) -> Result<(), DbError> {
    sqlx::query("DELETE FROM databases WHERE id = $1 AND status <> 'ready'")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Stores a password that the host has taken. False when the database is not ready any more.
pub async fn set_password(
    pool: &PgPool,
    id: Uuid,
    sealed: &[u8],
    note: &Note,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("UPDATE databases SET password = $2 WHERE id = $1 AND status = 'ready'")
        .bind(id)
        .bind(sealed)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// Sets how many databases a server may have. False without such a server.
pub async fn set_limit(
    pool: &PgPool,
    server_id: Uuid,
    limit: i16,
    note: &Note,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("UPDATE servers SET database_limit = $2 WHERE id = $1")
        .bind(server_id)
        .bind(limit)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// How many secrets were cleared.
pub struct Forgotten {
    pub storages: u64,
    pub hosts: u64,
    pub databases: u64,
    pub tokens: u64,
}

/// Clears every stored secret that can be entered or made again, for when `secret.key` is lost.
pub async fn forget_secrets(connection: &mut PgConnection) -> Result<Forgotten, DbError> {
    let storages =
        sqlx::query("UPDATE backup_storages SET secret_key = NULL WHERE secret_key IS NOT NULL")
            .execute(&mut *connection)
            .await?
            .rows_affected();
    let hosts = sqlx::query("UPDATE database_hosts SET password = NULL WHERE password IS NOT NULL")
        .execute(&mut *connection)
        .await?
        .rows_affected();
    let databases = sqlx::query("UPDATE databases SET password = NULL WHERE password IS NOT NULL")
        .execute(&mut *connection)
        .await?
        .rows_affected();
    let tokens = sqlx::query("UPDATE dns_credentials SET token = NULL WHERE token IS NOT NULL")
        .execute(&mut *connection)
        .await?
        .rows_affected();
    Ok(Forgotten {
        storages,
        hosts,
        databases,
        tokens,
    })
}
