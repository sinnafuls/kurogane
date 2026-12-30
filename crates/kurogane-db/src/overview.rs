//! What the admin overview counts, in three queries however many servers there are.

use sqlx::Row;
use uuid::Uuid;

use crate::{DbError, PgPool};

pub struct Node {
    pub id: Uuid,
    pub name: String,
    pub enrolled: bool,
    pub memory_bytes: Option<i64>,
    pub disk_bytes: Option<i64>,
    pub ports_used: i64,
    pub ports_total: i64,
}

/// The servers of one node that are alike.
pub struct Servers {
    pub node_id: Uuid,
    pub state: String,
    pub asleep: bool,
    pub suspended: bool,
    pub count: i64,
    pub memory_bytes: i64,
    pub disk_bytes: i64,
}

pub struct Totals {
    pub users: i64,
    pub databases: i64,
    pub backups: i64,
    pub backup_bytes: i64,
}

pub async fn read(pool: &PgPool) -> Result<(Vec<Node>, Vec<Servers>, Totals), DbError> {
    // A port number is stored once for TCP and once for UDP.
    let nodes = sqlx::query(
        "SELECT n.id, n.name, n.certificate_fingerprint IS NOT NULL AS enrolled, \
                n.memory_bytes, n.disk_bytes, \
                coalesce(p.used, 0) AS used, coalesce(p.total, 0) AS total \
         FROM nodes n LEFT JOIN ( \
             SELECT node_id, \
                    count(DISTINCT (ip, port)) \
                        FILTER (WHERE server_id IS NOT NULL OR move_id IS NOT NULL) AS used, \
                    count(DISTINCT (ip, port)) AS total \
             FROM allocations GROUP BY node_id) p ON p.node_id = n.id \
         ORDER BY n.name, n.id",
    )
    .fetch_all(pool)
    .await?;
    let nodes = nodes
        .iter()
        .map(|row| {
            Ok(Node {
                id: row.try_get("id")?,
                name: row.try_get("name")?,
                enrolled: row.try_get("enrolled")?,
                memory_bytes: row.try_get("memory_bytes")?,
                disk_bytes: row.try_get("disk_bytes")?,
                ports_used: row.try_get("used")?,
                ports_total: row.try_get("total")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?;
    let servers = sqlx::query(
        "SELECT node_id, observed_state, asleep, suspended, count(*) AS count, \
                sum(memory_bytes)::bigint AS memory_bytes, sum(disk_bytes)::bigint AS disk_bytes \
         FROM servers GROUP BY node_id, observed_state, asleep, suspended",
    )
    .fetch_all(pool)
    .await?;
    let servers = servers
        .iter()
        .map(|row| {
            Ok(Servers {
                node_id: row.try_get("node_id")?,
                state: row.try_get("observed_state")?,
                asleep: row.try_get("asleep")?,
                suspended: row.try_get("suspended")?,
                count: row.try_get("count")?,
                memory_bytes: row.try_get("memory_bytes")?,
                disk_bytes: row.try_get("disk_bytes")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?;
    let row = sqlx::query(
        "SELECT (SELECT count(*) FROM users) AS users, \
                (SELECT count(*) FROM databases WHERE status <> 'deleting') AS databases, \
                count(*) AS backups, coalesce(sum(size_bytes), 0)::bigint AS backup_bytes \
         FROM backups WHERE status = 'complete'",
    )
    .fetch_one(pool)
    .await?;
    let totals = Totals {
        users: row.try_get("users")?,
        databases: row.try_get("databases")?,
        backups: row.try_get("backups")?,
        backup_bytes: row.try_get("backup_bytes")?,
    };
    Ok((nodes, servers, totals))
}
