//! The Cloudflare tokens, the shared domains, and the names of servers with their DNS records.
//!
//! A name has one address record and, for Minecraft, one `SRV` record, all stored with it. A
//! record whose row is gone was changed by someone else and is not made again.

use kurogane_core::domains::DomainKind;
use sqlx::{Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note, servers::unreadable};

/// How many names a server may have in all.
pub const MOST_PER_SERVER: i64 = 50;

#[derive(Clone)]
pub struct Credential {
    pub id: Uuid,
    /// None for the panel's own.
    pub owner_id: Option<Uuid>,
    pub name: String,
    /// Sealed, bound to `id`. None once the key was lost.
    pub token: Option<Vec<u8>>,
    pub last_four: String,
    pub tested_at: OffsetDateTime,
    pub problem: Option<String>,
}

/// What a change of a token or a shared domain came to.
#[derive(Debug, Eq, PartialEq)]
pub enum Change {
    Done,
    NameTaken,
    TooMany,
    InUse,
    /// It went or changed in the meantime.
    Changed,
}

fn credential_from_row(row: &PgRow) -> Result<Credential, sqlx::Error> {
    Ok(Credential {
        id: row.try_get("id")?,
        owner_id: row.try_get("owner_id")?,
        name: row.try_get("name")?,
        token: row.try_get("token")?,
        last_four: row.try_get("last_four")?,
        tested_at: row.try_get("tested_at")?,
        problem: row.try_get("problem")?,
    })
}

/// Those of `owner`, by name.
pub async fn credentials(pool: &PgPool, owner: Option<Uuid>) -> Result<Vec<Credential>, DbError> {
    let rows = sqlx::query(
        "SELECT * FROM dns_credentials WHERE owner_id IS NOT DISTINCT FROM $1 \
         ORDER BY lower(name)",
    )
    .bind(owner)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(credential_from_row)
        .collect::<Result<_, _>>()?)
}

pub async fn credential(pool: &PgPool, id: Uuid) -> Result<Option<Credential>, DbError> {
    let row = sqlx::query("SELECT * FROM dns_credentials WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(credential_from_row).transpose()?)
}

fn taken(error: sqlx::Error) -> Result<Change, DbError> {
    match error.as_database_error() {
        Some(e) if e.is_unique_violation() => Ok(Change::NameTaken),
        Some(e) if e.is_foreign_key_violation() => Ok(Change::InUse),
        _ => Err(error.into()),
    }
}

/// Stores a new token. A person may have `most`.
pub async fn add_credential(
    pool: &PgPool,
    new: &Credential,
    most: i64,
    note: &Note,
) -> Result<Change, DbError> {
    let mut tx = pool.begin().await?;
    if let Some(owner) = new.owner_id {
        // Or two requests at once could both be the tenth.
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
            .bind(owner)
            .execute(&mut *tx)
            .await?;
        let has: i64 =
            sqlx::query_scalar("SELECT count(*) FROM dns_credentials WHERE owner_id = $1")
                .bind(owner)
                .fetch_one(&mut *tx)
                .await?;
        if has >= most {
            return Ok(Change::TooMany);
        }
    }
    let added = sqlx::query(
        "INSERT INTO dns_credentials (id, owner_id, name, token, last_four, tested_at) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(new.id)
    .bind(new.owner_id)
    .bind(&new.name)
    .bind(&new.token)
    .bind(&new.last_four)
    .bind(new.tested_at)
    .execute(&mut *tx)
    .await;
    if let Err(error) = added {
        return taken(error);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Change::Done)
}

/// Stores `new` over `old`, unless it changed in the meantime.
pub async fn update_credential(
    pool: &PgPool,
    old: &Credential,
    new: &Credential,
    note: &Note,
) -> Result<Change, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query(
        "UPDATE dns_credentials SET name = $2, token = $3, last_four = $4, tested_at = $5, \
             problem = $6 \
         WHERE id = $1 AND name = $7 AND token IS NOT DISTINCT FROM $8",
    )
    .bind(new.id)
    .bind(&new.name)
    .bind(&new.token)
    .bind(&new.last_four)
    .bind(new.tested_at)
    .bind(&new.problem)
    .bind(&old.name)
    .bind(&old.token)
    .execute(&mut *tx)
    .await;
    match done {
        Err(error) => return taken(error),
        Ok(done) if done.rows_affected() == 0 => return Ok(Change::Changed),
        Ok(_) => {}
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Change::Done)
}

/// Stores how a test went.
pub async fn tested(
    pool: &PgPool,
    id: Uuid,
    at: OffsetDateTime,
    problem: Option<&str>,
) -> Result<(), DbError> {
    sqlx::query("UPDATE dns_credentials SET tested_at = $2, problem = $3 WHERE id = $1")
        .bind(id)
        .bind(at)
        .bind(problem)
        .execute(pool)
        .await?;
    Ok(())
}

/// Deletes a token that no shared domain and no record needs.
pub async fn delete_credential(pool: &PgPool, id: Uuid, note: &Note) -> Result<Change, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("DELETE FROM dns_credentials WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await;
    match done {
        Err(error) => return taken(error),
        Ok(done) if done.rows_affected() == 0 => return Ok(Change::Changed),
        Ok(_) => {}
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Change::Done)
}

#[derive(Clone)]
pub struct Zone {
    pub id: Uuid,
    pub credential_id: Uuid,
    pub zone_id: String,
    pub domain: String,
    pub enabled: bool,
    pub per_server: i16,
    pub reserved: Vec<String>,
    /// How many names are on it, without those being removed.
    pub used: i64,
}

macro_rules! zones {
    ($rest:literal) => {
        concat!(
            "SELECT z.*, (SELECT count(*) FROM server_domains d \
                 WHERE d.shared_zone_id = z.id AND d.status <> 'deleting') AS used \
             FROM dns_zones z ",
            $rest
        )
    };
}

fn zone_from_row(row: &PgRow) -> Result<Zone, sqlx::Error> {
    Ok(Zone {
        id: row.try_get("id")?,
        credential_id: row.try_get("credential_id")?,
        zone_id: row.try_get("zone_id")?,
        domain: row.try_get("domain")?,
        enabled: row.try_get("enabled")?,
        per_server: row.try_get("per_server")?,
        reserved: row.try_get("reserved")?,
        used: row.try_get("used")?,
    })
}

/// The shared domains, by name.
pub async fn zones(pool: &PgPool) -> Result<Vec<Zone>, DbError> {
    let rows = sqlx::query(zones!("ORDER BY z.domain"))
        .fetch_all(pool)
        .await?;
    Ok(rows.iter().map(zone_from_row).collect::<Result<_, _>>()?)
}

pub async fn zone(pool: &PgPool, id: Uuid) -> Result<Option<Zone>, DbError> {
    let row = sqlx::query(zones!("WHERE z.id = $1"))
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(zone_from_row).transpose()?)
}

pub async fn add_zone(pool: &PgPool, new: &Zone, note: &Note) -> Result<Change, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query(
        "INSERT INTO dns_zones (id, credential_id, zone_id, domain, per_server, reserved) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(new.id)
    .bind(new.credential_id)
    .bind(&new.zone_id)
    .bind(&new.domain)
    .bind(new.per_server)
    .bind(&new.reserved)
    .execute(&mut *tx)
    .await;
    if let Err(error) = done {
        return taken(error);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Change::Done)
}

/// False when there is no such domain.
pub async fn update_zone(
    pool: &PgPool,
    id: Uuid,
    enabled: Option<bool>,
    per_server: Option<i16>,
    reserved: Option<&[String]>,
    note: &Note,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query(
        "UPDATE dns_zones SET enabled = coalesce($2, enabled), \
             per_server = coalesce($3, per_server), reserved = coalesce($4, reserved) \
         WHERE id = $1",
    )
    .bind(id)
    .bind(enabled)
    .bind(per_server)
    .bind(reserved)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn delete_zone(pool: &PgPool, id: Uuid, note: &Note) -> Result<Change, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("DELETE FROM dns_zones WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await;
    match done {
        Err(error) => return taken(error),
        Ok(done) if done.rows_affected() == 0 => return Ok(Change::Changed),
        Ok(_) => {}
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Change::Done)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Active,
    Updating,
    Failed,
    Deleting,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Updating => "updating",
            Self::Failed => "failed",
            Self::Deleting => "deleting",
        }
    }
}

fn kind_str(kind: DomainKind) -> &'static str {
    match kind {
        DomainKind::Minecraft => "minecraft",
        DomainKind::Address => "address",
    }
}

pub(crate) fn kind_from(kind: &str) -> Result<DomainKind, sqlx::Error> {
    match kind {
        "minecraft" => Ok(DomainKind::Minecraft),
        "address" => Ok(DomainKind::Address),
        _ => Err(unreadable("domain kind")),
    }
}

/// A name of a server.
#[derive(Clone)]
pub struct Domain {
    pub id: Uuid,
    pub server_id: Uuid,
    pub credential_id: Uuid,
    /// Whose token that is. None for the panel's own.
    pub credential_owner: Option<Uuid>,
    /// None on a person's own domain.
    pub shared_zone_id: Option<Uuid>,
    /// Cloudflare's ID.
    pub zone_id: String,
    pub hostname: String,
    pub kind: DomainKind,
    /// None for the server's own node.
    pub target: Option<String>,
    pub status: Status,
    pub problem: Option<String>,
    /// How often in a row it has not worked.
    pub attempts: i32,
    /// Whether the pause after the last failure is over.
    pub due: bool,
    pub created_by: Option<String>,
    /// The server's node address and primary port now. None once the server is gone.
    pub server: Option<(String, u16)>,
}

/// A DNS record that the panel made or is about to make.
#[derive(Clone, Debug)]
pub struct Record {
    /// Also in the record's comment.
    pub id: Uuid,
    pub domain_id: Uuid,
    /// Cloudflare's ID. None until its answer came.
    pub record_id: Option<String>,
    /// `A`, `AAAA`, `CNAME` or `SRV`.
    pub kind: String,
    pub name: String,
    pub content: String,
    pub port: Option<u16>,
}

macro_rules! domains {
    ($rest:literal) => {
        concat!(
            "SELECT d.id, d.server_id, d.credential_id, c.owner_id AS credential_owner, \
                    d.shared_zone_id, d.zone_id, d.hostname, d.kind, d.target, d.status, \
                    d.problem, d.attempts, d.next_try_at <= now() AS due, \
                    u.username AS created_by, n.public_address, a.port \
             FROM server_domains d \
             JOIN dns_credentials c ON c.id = d.credential_id \
             LEFT JOIN users u ON u.id = d.created_by \
             LEFT JOIN servers s ON s.id = d.server_id \
             LEFT JOIN nodes n ON n.id = s.node_id \
             LEFT JOIN allocations a \
               ON a.server_id = s.id AND a.is_primary AND a.protocol = 'tcp' ",
            $rest
        )
    };
}

fn domain_from_row(row: &PgRow) -> Result<Domain, sqlx::Error> {
    let status = match row.try_get::<&str, _>("status")? {
        "active" => Status::Active,
        "updating" => Status::Updating,
        "failed" => Status::Failed,
        "deleting" => Status::Deleting,
        _ => return Err(unreadable("domain status")),
    };
    let kind = kind_from(row.try_get("kind")?)?;
    let address: Option<String> = row.try_get("public_address")?;
    let port: Option<i32> = row.try_get("port")?;
    let port = port
        .map(|port| u16::try_from(port).map_err(|_| unreadable("port")))
        .transpose()?;
    Ok(Domain {
        id: row.try_get("id")?,
        server_id: row.try_get("server_id")?,
        credential_id: row.try_get("credential_id")?,
        credential_owner: row.try_get("credential_owner")?,
        shared_zone_id: row.try_get("shared_zone_id")?,
        zone_id: row.try_get("zone_id")?,
        hostname: row.try_get("hostname")?,
        kind,
        target: row.try_get("target")?,
        status,
        problem: row.try_get("problem")?,
        attempts: row.try_get("attempts")?,
        due: row.try_get("due")?,
        created_by: row.try_get("created_by")?,
        server: address.zip(port),
    })
}

pub async fn domain(pool: &PgPool, id: Uuid) -> Result<Option<Domain>, DbError> {
    let row = sqlx::query(domains!("WHERE d.id = $1"))
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(domain_from_row).transpose()?)
}

/// The names of a server, oldest first, without those being removed.
pub async fn of_server(pool: &PgPool, server_id: Uuid) -> Result<Vec<Domain>, DbError> {
    let rows = sqlx::query(domains!(
        "WHERE d.server_id = $1 AND d.status <> 'deleting' ORDER BY d.id"
    ))
    .bind(server_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(domain_from_row).collect::<Result<_, _>>()?)
}

/// Every name, for the worker.
pub async fn all(pool: &PgPool) -> Result<Vec<Domain>, DbError> {
    let rows = sqlx::query(domains!("ORDER BY d.next_try_at"))
        .fetch_all(pool)
        .await?;
    Ok(rows.iter().map(domain_from_row).collect::<Result<_, _>>()?)
}

/// The records of one name, or of all of them. The address record before the `SRV` record.
pub async fn records(pool: &PgPool, domain_id: Option<Uuid>) -> Result<Vec<Record>, DbError> {
    let rows = sqlx::query(
        "SELECT * FROM dns_records WHERE $1::uuid IS NULL OR domain_id = $1 \
         ORDER BY kind = 'SRV'",
    )
    .bind(domain_id)
    .fetch_all(pool)
    .await?;
    let record = |row: &PgRow| -> Result<Record, sqlx::Error> {
        let port: Option<i32> = row.try_get("port")?;
        Ok(Record {
            id: row.try_get("id")?,
            domain_id: row.try_get("domain_id")?,
            record_id: row.try_get("record_id")?,
            kind: row.try_get("kind")?,
            name: row.try_get("name")?,
            content: row.try_get("content")?,
            port: port
                .map(|port| u16::try_from(port).map_err(|_| unreadable("port")))
                .transpose()?,
        })
    };
    Ok(rows.iter().map(record).collect::<Result<_, _>>()?)
}

pub struct NewDomain<'a> {
    pub id: Uuid,
    pub server_id: Uuid,
    pub credential_id: Uuid,
    pub shared_zone_id: Option<Uuid>,
    pub zone_id: &'a str,
    pub hostname: &'a str,
    pub kind: DomainKind,
    pub target: Option<&'a str>,
    pub created_by: Uuid,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Inserted {
    Done,
    /// No such server, or it is being deleted.
    NoServer,
    /// The shared domain went, or takes no new names.
    Closed,
    /// The server has as many names on the shared domain as it may have.
    SharedLimit,
    /// The server has as many names as it may have.
    Limit,
    Taken,
}

/// Stores a name with its records, before Cloudflare is asked for anything. The limits are
/// counted under a lock on the server.
pub async fn insert(
    pool: &PgPool,
    new: &NewDomain<'_>,
    records: &[Record],
) -> Result<Inserted, DbError> {
    let mut tx = pool.begin().await?;
    let there: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM servers WHERE id = $1 AND desired_state <> 'deleted' FOR NO KEY UPDATE",
    )
    .bind(new.server_id)
    .fetch_optional(&mut *tx)
    .await?;
    if there.is_none() {
        return Ok(Inserted::NoServer);
    }
    let (total, shared): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE shared_zone_id = $2) FROM server_domains \
         WHERE server_id = $1 AND status <> 'deleting'",
    )
    .bind(new.server_id)
    .bind(new.shared_zone_id)
    .fetch_one(&mut *tx)
    .await?;
    if total >= MOST_PER_SERVER {
        return Ok(Inserted::Limit);
    }
    if let Some(zone) = new.shared_zone_id {
        let per_server: Option<i16> = sqlx::query_scalar(
            "SELECT per_server FROM dns_zones WHERE id = $1 AND enabled FOR SHARE",
        )
        .bind(zone)
        .fetch_optional(&mut *tx)
        .await?;
        match per_server {
            None => return Ok(Inserted::Closed),
            Some(most) if shared >= i64::from(most) => return Ok(Inserted::SharedLimit),
            Some(_) => {}
        }
    }
    let done = sqlx::query(
        "INSERT INTO server_domains \
             (id, server_id, credential_id, shared_zone_id, zone_id, hostname, kind, target, \
              created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(new.id)
    .bind(new.server_id)
    .bind(new.credential_id)
    .bind(new.shared_zone_id)
    .bind(new.zone_id)
    .bind(new.hostname)
    .bind(kind_str(new.kind))
    .bind(new.target)
    .bind(new.created_by)
    .execute(&mut *tx)
    .await;
    if let Err(error) = done {
        return match error.as_database_error() {
            Some(e) if e.is_unique_violation() => Ok(Inserted::Taken),
            // The token or the shared domain was deleted in the meantime.
            Some(e) if e.is_foreign_key_violation() => Ok(Inserted::Closed),
            _ => Err(error.into()),
        };
    }
    for record in records {
        sqlx::query(
            "INSERT INTO dns_records (id, domain_id, kind, name, content, port) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(record.id)
        .bind(new.id)
        .bind(&record.kind)
        .bind(&record.name)
        .bind(&record.content)
        .bind(record.port.map(i32::from))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Inserted::Done)
}

/// A record that takes the place of one of another type.
pub async fn add_record(pool: &PgPool, record: &Record) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO dns_records (id, domain_id, kind, name, content, port) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(record.id)
    .bind(record.domain_id)
    .bind(&record.kind)
    .bind(&record.name)
    .bind(&record.content)
    .bind(record.port.map(i32::from))
    .execute(pool)
    .await?;
    Ok(())
}

/// Tries again at once what could not be done with a token.
pub async fn retry(pool: &PgPool, credential_id: Uuid) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE server_domains SET attempts = 0, next_try_at = now() \
         WHERE credential_id = $1 AND status <> 'active'",
    )
    .bind(credential_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Stores what a record is now, or is about to be made as.
pub async fn set_record(pool: &PgPool, record: &Record) -> Result<(), DbError> {
    sqlx::query("UPDATE dns_records SET record_id = $2, content = $3, port = $4 WHERE id = $1")
        .bind(record.id)
        .bind(&record.record_id)
        .bind(&record.content)
        .bind(record.port.map(i32::from))
        .execute(pool)
        .await?;
    Ok(())
}

/// Forgets a record that is gone, or that is not the panel's any more.
pub async fn drop_record(pool: &PgPool, id: Uuid) -> Result<(), DbError> {
    sqlx::query("DELETE FROM dns_records WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Forgets a name, with its records.
pub async fn remove(pool: &PgPool, id: Uuid) -> Result<(), DbError> {
    sqlx::query("DELETE FROM server_domains WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Stores how the work on a name went, and how long to wait before the next try. One that is
/// being removed stays so.
pub async fn settle(
    pool: &PgPool,
    id: Uuid,
    status: Status,
    problem: Option<&str>,
    attempts: i32,
    wait_secs: f64,
) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE server_domains SET \
             status = CASE status WHEN 'deleting' THEN status ELSE $2 END, problem = $3, \
             attempts = $4, next_try_at = now() + make_interval(secs => $5) \
         WHERE id = $1",
    )
    .bind(id)
    .bind(status.as_str())
    .bind(problem)
    .bind(attempts)
    .bind(wait_secs)
    .execute(pool)
    .await?;
    Ok(())
}

/// Marks a name to be removed. False when there is none, or it is marked already.
pub async fn mark_deleting(pool: &PgPool, id: Uuid, note: Option<&Note>) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query(
        "UPDATE server_domains SET status = 'deleting', attempts = 0, next_try_at = now() \
         WHERE id = $1 AND status <> 'deleting'",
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

/// Marks the names of servers that are gone to be removed.
pub async fn mark_orphans(pool: &PgPool) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE server_domains d SET status = 'deleting', attempts = 0, next_try_at = now() \
         WHERE d.status <> 'deleting' \
           AND NOT EXISTS (SELECT 1 FROM servers s WHERE s.id = d.server_id)",
    )
    .execute(pool)
    .await?;
    Ok(())
}
