//! Nodes, their enrolment tokens and their ports.
//!
//! Every transaction that touches both a node and its token locks the node first, so that
//! none of them can deadlock another.

use std::ops::RangeInclusive;

use kurogane_core::account::TargetKind;
use sqlx::{PgConnection, Postgres, Row, Transaction, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::{Actor, Note},
};

fn noted(actor: &Actor, action: &'static str, id: Uuid, name: String) -> Note {
    Note::admin(actor, action, TargetKind::Node, id, name)
}

pub struct Node {
    pub id: Uuid,
    pub name: String,
    pub public_address: String,
    /// Whether it has a certificate.
    pub enrolled: bool,
    /// Null until it first connects, like the five after it.
    pub version: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub cpu_cores: Option<i32>,
    pub memory_bytes: Option<i64>,
    pub disk_bytes: Option<i64>,
    pub last_seen_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub server_count: i64,
    pub memory_allocated_bytes: i64,
    /// The directories it allows to be mounted.
    pub mounts: Vec<String>,
}

/// What a node says about itself, already made safe to store.
pub struct System {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub cpu_cores: i32,
    pub memory_bytes: i64,
    pub disk_bytes: i64,
    /// Absent while it offers no SFTP.
    pub sftp: Option<Sftp>,
    /// The directories it allows to be mounted.
    pub mounts: Vec<String>,
}

/// Where a node listens for SFTP.
#[derive(Debug)]
pub struct Sftp {
    pub port: u16,
    pub host_key: String,
}

/// The node's public address, and its SFTP listener if it has one.
pub async fn sftp(pool: &PgPool, node_id: Uuid) -> Result<Option<(String, Option<Sftp>)>, DbError> {
    let row =
        sqlx::query("SELECT public_address, sftp_port, sftp_host_key FROM nodes WHERE id = $1")
            .bind(node_id)
            .fetch_optional(pool)
            .await?;
    row.map(|row| {
        let port: Option<i32> = row.try_get("sftp_port")?;
        let host_key: Option<String> = row.try_get("sftp_host_key")?;
        let sftp = port
            .and_then(|port| u16::try_from(port).ok())
            .zip(host_key)
            .map(|(port, host_key)| Sftp { port, host_key });
        Ok((row.try_get("public_address")?, sftp))
    })
    .transpose()
    .map_err(|error: sqlx::Error| error.into())
}

pub struct Allocation {
    pub id: Uuid,
    pub ip: String,
    pub port: i32,
    pub udp: bool,
    pub server_id: Option<Uuid>,
}

#[derive(Debug, thiserror::Error)]
pub enum CreateNodeError {
    #[error("that name is already taken")]
    NameTaken,
    #[error(transparent)]
    Db(#[from] DbError),
}

#[derive(Debug, thiserror::Error)]
pub enum DeleteNodeError {
    #[error("the node still has servers")]
    InUse,
    /// Backups of its former servers have not been removed yet.
    #[error("the node still has backups")]
    HasBackups,
    /// Something of a moved server has not been removed from it yet.
    #[error("the node still has files to remove")]
    HasLeftovers,
    #[error(transparent)]
    Db(#[from] DbError),
}

#[derive(Debug, Eq, PartialEq)]
pub enum TokenIssue {
    Issued { expires_at: OffsetDateTime },
    AlreadyEnrolled,
    NoNode,
}

fn node_from_row(row: &PgRow) -> Result<Node, sqlx::Error> {
    Ok(Node {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        public_address: row.try_get("public_address")?,
        enrolled: row.try_get("enrolled")?,
        version: row.try_get("version")?,
        os: row.try_get("os")?,
        arch: row.try_get("arch")?,
        cpu_cores: row.try_get("cpu_cores")?,
        memory_bytes: row.try_get("memory_bytes")?,
        disk_bytes: row.try_get("disk_bytes")?,
        last_seen_at: row.try_get("last_seen_at")?,
        created_at: row.try_get("created_at")?,
        server_count: row.try_get("server_count")?,
        memory_allocated_bytes: row.try_get("memory_allocated_bytes")?,
        mounts: row.try_get("mounts")?,
    })
}

async fn select(
    pool: &PgPool,
    id: Option<Uuid>,
    before: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Node>, DbError> {
    let rows = sqlx::query(
        "SELECT n.id, n.name, n.public_address, \
                n.certificate_fingerprint IS NOT NULL AS enrolled, \
                n.version, n.os, n.arch, n.cpu_cores, n.memory_bytes, n.disk_bytes, \
                n.last_seen_at, n.created_at, n.mounts, \
                count(s.id) AS server_count, \
                COALESCE(sum(s.memory_bytes), 0)::bigint AS memory_allocated_bytes \
         FROM nodes n LEFT JOIN servers s ON s.node_id = n.id \
         WHERE ($1::uuid IS NULL OR n.id = $1) AND ($2::uuid IS NULL OR n.id < $2) \
         GROUP BY n.id ORDER BY n.id DESC LIMIT $3",
    )
    .bind(id)
    .bind(before)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(node_from_row).collect::<Result<_, _>>()?)
}

/// Up to `limit` nodes with an ID below `before`, highest first.
pub async fn list(pool: &PgPool, before: Option<Uuid>, limit: i64) -> Result<Vec<Node>, DbError> {
    select(pool, None, before, limit).await
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<Node>, DbError> {
    Ok(select(pool, Some(id), None, 1).await?.pop())
}

/// Stores the token that enrols `node_id`, replacing any open one. It lasts 15 minutes.
async fn put_token(
    db: &mut PgConnection,
    node_id: Uuid,
    token_hash: &[u8],
) -> Result<OffsetDateTime, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO node_enrollments (node_id, token_hash, expires_at) \
         VALUES ($1, $2, now() + interval '15 minutes') \
         ON CONFLICT (node_id) DO UPDATE \
         SET token_hash = excluded.token_hash, expires_at = excluded.expires_at \
         RETURNING expires_at",
    )
    .bind(node_id)
    .bind(token_hash)
    .fetch_one(db)
    .await
}

/// Creates a node and its first token together. Returns when the token expires.
pub async fn create(
    pool: &PgPool,
    id: Uuid,
    name: &str,
    public_address: &str,
    token_hash: &[u8],
    actor: &Actor,
) -> Result<OffsetDateTime, CreateNodeError> {
    let mut tx = pool.begin().await.map_err(DbError::from)?;
    sqlx::query("INSERT INTO nodes (id, name, public_address) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(name)
        .bind(public_address)
        .execute(&mut *tx)
        .await
        .map_err(
            |error| match error.as_database_error().and_then(|e| e.constraint()) {
                Some("nodes_name_key") => CreateNodeError::NameTaken,
                _ => CreateNodeError::Db(error.into()),
            },
        )?;
    let expires_at = put_token(&mut tx, id, token_hash)
        .await
        .map_err(DbError::from)?;
    noted(actor, "node.create", id, name.to_owned())
        .store(&mut tx)
        .await?;
    tx.commit().await.map_err(DbError::from)?;
    Ok(expires_at)
}

/// False when there is no such node.
pub async fn delete(pool: &PgPool, id: Uuid, actor: &Actor) -> Result<bool, DeleteNodeError> {
    let mut tx = pool.begin().await.map_err(DbError::from)?;
    let name: Option<String> = sqlx::query_scalar("DELETE FROM nodes WHERE id = $1 RETURNING name")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(
            |error| match error.as_database_error().and_then(|e| e.constraint()) {
                Some("servers_node_id_fkey") => DeleteNodeError::InUse,
                Some("backups_node_id_fkey") => DeleteNodeError::HasBackups,
                Some("node_leftovers_node_id_fkey") => DeleteNodeError::HasLeftovers,
                _ => DeleteNodeError::Db(error.into()),
            },
        )?;
    let Some(name) = name else {
        return Ok(false);
    };
    noted(actor, "node.delete", id, name).store(&mut tx).await?;
    tx.commit().await.map_err(DbError::from)?;
    Ok(true)
}

/// Opens a new token for a node that has no certificate.
pub async fn issue_token(
    pool: &PgPool,
    node_id: Uuid,
    token_hash: &[u8],
    actor: &Actor,
) -> Result<TokenIssue, DbError> {
    let mut tx = pool.begin().await?;
    let node: Option<(bool, String)> = sqlx::query_as(
        "SELECT certificate_fingerprint IS NOT NULL, name FROM nodes WHERE id = $1 \
         FOR NO KEY UPDATE",
    )
    .bind(node_id)
    .fetch_optional(&mut *tx)
    .await?;
    let issue = match node {
        None => TokenIssue::NoNode,
        Some((true, _)) => TokenIssue::AlreadyEnrolled,
        Some((false, name)) => {
            let expires_at = put_token(&mut tx, node_id, token_hash).await?;
            noted(actor, "node.token", node_id, name)
                .store(&mut tx)
                .await?;
            TokenIssue::Issued { expires_at }
        }
    };
    tx.commit().await?;
    Ok(issue)
}

/// Takes away the node's certificate and any open token. False when there is no such node.
pub async fn revoke(pool: &PgPool, node_id: Uuid, actor: &Actor) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let node: Option<(bool, String)> = sqlx::query_as(
        "SELECT certificate_fingerprint IS NOT NULL, name FROM nodes WHERE id = $1 \
         FOR NO KEY UPDATE",
    )
    .bind(node_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((enrolled, name)) = node else {
        return Ok(false);
    };
    sqlx::query("UPDATE nodes SET certificate_fingerprint = NULL WHERE id = $1")
        .bind(node_id)
        .execute(&mut *tx)
        .await?;
    let tokens = sqlx::query("DELETE FROM node_enrollments WHERE node_id = $1")
        .bind(node_id)
        .execute(&mut *tx)
        .await?;
    if enrolled || tokens.rows_affected() > 0 {
        noted(actor, "node.revoke", node_id, name)
            .store(&mut tx)
            .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// A token that has been taken but not yet spent. Dropping it leaves the token as it was.
pub struct Redemption {
    tx: Transaction<'static, Postgres>,
    pub node_id: Uuid,
}

impl Redemption {
    /// Makes `fingerprint` the node's certificate and spends the token, in one step.
    pub async fn complete(mut self, fingerprint: &[u8], ip: String) -> Result<(), DbError> {
        let name: String = sqlx::query_scalar(
            "UPDATE nodes SET certificate_fingerprint = $2 WHERE id = $1 RETURNING name",
        )
        .bind(self.node_id)
        .bind(fingerprint)
        .fetch_one(&mut *self.tx)
        .await?;
        let node = Actor::node(self.node_id, name.clone(), Some(ip));
        noted(&node, "node.enroll", self.node_id, name)
            .store(&mut self.tx)
            .await?;
        self.tx.commit().await?;
        Ok(())
    }
}

/// Takes the token with this hash if it is open and has not expired. Of two callers with the
/// same token, the second waits for the first and then gets nothing.
pub async fn redeem(pool: &PgPool, token_hash: &[u8]) -> Result<Option<Redemption>, DbError> {
    let mut tx = pool.begin().await?;
    let node_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM nodes \
         WHERE id = (SELECT node_id FROM node_enrollments WHERE token_hash = $1) \
         FOR NO KEY UPDATE",
    )
    .bind(token_hash)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(node_id) = node_id else {
        return Ok(None);
    };
    // A new statement, so it sees what happened while this one waited for the node.
    let taken = sqlx::query(
        "DELETE FROM node_enrollments \
         WHERE node_id = $1 AND token_hash = $2 AND expires_at > now()",
    )
    .bind(node_id)
    .bind(token_hash)
    .execute(&mut *tx)
    .await?;
    Ok((taken.rows_affected() > 0).then_some(Redemption { tx, node_id }))
}

/// The node whose current certificate this is.
pub async fn find_by_fingerprint(
    pool: &PgPool,
    fingerprint: &[u8],
) -> Result<Option<Uuid>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT id FROM nodes WHERE certificate_fingerprint = $1")
            .bind(fingerprint)
            .fetch_optional(pool)
            .await?,
    )
}

/// Stores what a node said when it connected. False, storing nothing, when the certificate
/// is no longer the node's.
pub async fn connected(
    pool: &PgPool,
    node_id: Uuid,
    fingerprint: &[u8],
    system: &System,
) -> Result<bool, DbError> {
    let done = sqlx::query(
        "UPDATE nodes SET version = $3, os = $4, arch = $5, cpu_cores = $6, \
                memory_bytes = $7, disk_bytes = $8, sftp_port = $9, sftp_host_key = $10, \
                mounts = $11, last_seen_at = now() \
         WHERE id = $1 AND certificate_fingerprint = $2",
    )
    .bind(node_id)
    .bind(fingerprint)
    .bind(&system.version)
    .bind(&system.os)
    .bind(&system.arch)
    .bind(system.cpu_cores)
    .bind(system.memory_bytes)
    .bind(system.disk_bytes)
    .bind(system.sftp.as_ref().map(|sftp| i32::from(sftp.port)))
    .bind(system.sftp.as_ref().map(|sftp| sftp.host_key.as_str()))
    .bind(&system.mounts)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Records that the node was heard from `seconds_ago`. False when the certificate is no
/// longer the node's.
pub async fn seen(
    pool: &PgPool,
    node_id: Uuid,
    fingerprint: &[u8],
    seconds_ago: f64,
) -> Result<bool, DbError> {
    let done = sqlx::query(
        "UPDATE nodes SET last_seen_at = now() - make_interval(secs => $3) \
         WHERE id = $1 AND certificate_fingerprint = $2",
    )
    .bind(node_id)
    .bind(fingerprint)
    .bind(seconds_ago)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Adds each port for TCP and for UDP, leaving the ones that exist. False when there is no
/// such node.
pub async fn add_allocations(
    pool: &PgPool,
    node_id: Uuid,
    ip: &str,
    ports: RangeInclusive<u16>,
    actor: &Actor,
) -> Result<bool, DbError> {
    let range = if ports.start() == ports.end() {
        ports.start().to_string()
    } else {
        format!("{}-{}", ports.start(), ports.end())
    };
    let mut ids = Vec::new();
    let mut numbers = Vec::new();
    let mut protocols = Vec::new();
    for port in ports {
        for protocol in ["tcp", "udp"] {
            ids.push(Uuid::now_v7());
            numbers.push(i32::from(port));
            protocols.push(protocol);
        }
    }
    // Held until the insert commits, so the node cannot go in between.
    let mut tx = pool.begin().await?;
    let name: Option<String> =
        sqlx::query_scalar("SELECT name FROM nodes WHERE id = $1 FOR KEY SHARE")
            .bind(node_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(name) = name else {
        return Ok(false);
    };
    let added = sqlx::query(
        "INSERT INTO allocations (id, node_id, ip, port, protocol) \
         SELECT id, $1, $2::inet, port, protocol \
         FROM UNNEST($3::uuid[], $4::integer[], $5::text[]) AS new (id, port, protocol) \
         ON CONFLICT (node_id, ip, port, protocol) DO NOTHING",
    )
    .bind(node_id)
    .bind(ip)
    .bind(ids)
    .bind(numbers)
    .bind(protocols)
    .execute(&mut *tx)
    .await?;
    if added.rows_affected() > 0 {
        noted(actor, "node.allocations", node_id, name)
            .with("ip", ip)
            .with("ports", range)
            .store(&mut tx)
            .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// Up to `limit` of the node's ports with an ID below `before`, highest first.
pub async fn allocations(
    pool: &PgPool,
    node_id: Uuid,
    before: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Allocation>, DbError> {
    let rows = sqlx::query(
        "SELECT id, host(ip) AS ip, port, protocol = 'udp' AS udp, server_id FROM allocations \
         WHERE node_id = $1 AND ($2::uuid IS NULL OR id < $2) \
         ORDER BY id DESC LIMIT $3",
    )
    .bind(node_id)
    .bind(before)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            Ok(Allocation {
                id: row.try_get("id")?,
                ip: row.try_get("ip")?,
                port: row.try_get("port")?,
                udp: row.try_get("udp")?,
                server_id: row.try_get("server_id")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    const HASH: [u8; 32] = [1; 32];

    async fn node(pool: &PgPool, name: &str, hash: &[u8]) -> Uuid {
        let id = Uuid::now_v7();
        create(pool, id, name, "node.example.com", hash, &Actor::system())
            .await
            .expect("created");
        id
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_token_is_spent_once_and_only_while_it_lasts(pool: PgPool) {
        let id = node(&pool, "one", &HASH).await;
        assert!(redeem(&pool, &[9; 32]).await.expect("query").is_none());
        // Taken but not completed: still open.
        drop(redeem(&pool, &HASH).await.expect("query").expect("open"));
        let taken = redeem(&pool, &HASH).await.expect("query").expect("open");
        assert_eq!(taken.node_id, id);
        taken
            .complete(&[2; 32], "127.0.0.1".to_owned())
            .await
            .expect("completed");
        assert!(redeem(&pool, &HASH).await.expect("query").is_none());
        assert_eq!(
            find_by_fingerprint(&pool, &[2; 32]).await.expect("query"),
            Some(id)
        );
        assert_eq!(
            issue_token(&pool, id, &HASH, &Actor::system())
                .await
                .expect("query"),
            TokenIssue::AlreadyEnrolled
        );

        assert!(revoke(&pool, id, &Actor::system()).await.expect("revoked"));
        assert!(!seen(&pool, id, &[2; 32], 0.0).await.expect("query"));
        assert!(matches!(
            issue_token(&pool, id, &HASH, &Actor::system())
                .await
                .expect("query"),
            TokenIssue::Issued { .. }
        ));
        sqlx::query("UPDATE node_enrollments SET expires_at = now() - interval '1 second'")
            .execute(&pool)
            .await
            .expect("expired");
        assert!(redeem(&pool, &HASH).await.expect("query").is_none());
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn ports_are_added_for_both_protocols_once(pool: PgPool) {
        let id = node(&pool, "one", &HASH).await;
        for _ in 0..2 {
            assert!(
                add_allocations(&pool, id, "0.0.0.0", 25565..=25567, &Actor::system())
                    .await
                    .expect("added")
            );
        }
        let all = allocations(&pool, id, None, 100).await.expect("query");
        assert_eq!(all.len(), 6);
        assert_eq!(all.iter().filter(|a| a.udp).count(), 3);
        assert!(all.iter().all(|a| a.ip == "0.0.0.0"));
        assert!(
            !add_allocations(&pool, Uuid::now_v7(), "::", 2000..=2000, &Actor::system())
                .await
                .expect("query")
        );
        assert!(matches!(
            create(
                &pool,
                Uuid::now_v7(),
                "ONE",
                "x",
                &[3; 32],
                &Actor::system()
            )
            .await,
            Err(CreateNodeError::NameTaken)
        ));
    }
}
