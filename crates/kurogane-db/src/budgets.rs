//! Budgets for self-service servers, from `docs/api/self-service.md`.
//!
//! When a person makes a server or raises its limits, that asks here, in its own transaction:
//! it locks their budget and then counts what they own in a statement of its own, so that two
//! requests cannot both take the last of it. Whoever locks more than one takes servers first,
//! then the budget, then nodes. What an admin does is not held to a budget.

use std::collections::HashSet;

use kurogane_core::{
    account::TargetKind,
    budgets::{Budget, BudgetEntry, BudgetUser, Named, Used},
};
use sqlx::{PgConnection, PgExecutor, PgPool, Row, postgres::PgRow};
use uuid::Uuid;

use crate::{
    DbError,
    audit::{Actor, Note},
    nodes::amount,
    users,
};

/// What a budget is short of, with what is left of it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BudgetFull {
    Servers(i64),
    Memory(i64),
    /// Percent of one core.
    Cpu(i64),
    Disk(i64),
}

impl std::fmt::Display for BudgetFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The budget does not have enough ")?;
        match *self {
            Self::Servers(left) => write!(f, "servers left: {} can still be made.", left.max(0)),
            Self::Memory(left) => write!(f, "memory left: {} can still be given.", amount(left)),
            Self::Cpu(left) => write!(
                f,
                "processor left: {} percent of one core can still be given.",
                left.max(0)
            ),
            Self::Disk(left) => write!(f, "disk space left: {} can still be given.", amount(left)),
        }
    }
}

/// What is short when `more` is added to `used`. Once anything is raised, the whole has to fit:
/// over a budget that was lowered, nothing is made or raised.
fn short(budget: &Budget, used: Used, more: Used) -> Option<BudgetFull> {
    let raised = [
        more.servers,
        more.memory_bytes,
        more.cpu_percent,
        more.disk_bytes,
    ]
    .iter()
    .any(|more| *more > 0);
    let over = |limit: Option<i64>, used: i64, more: i64| {
        limit
            .filter(|limit| used.saturating_add(more) > *limit)
            .map(|limit| limit.saturating_sub(used))
    };
    if !raised {
        return None;
    }
    over(Some(budget.servers), used.servers, more.servers)
        .map(BudgetFull::Servers)
        .or_else(|| {
            over(budget.memory_bytes, used.memory_bytes, more.memory_bytes).map(BudgetFull::Memory)
        })
        .or_else(|| {
            over(budget.cpu_percent, used.cpu_percent, more.cpu_percent).map(BudgetFull::Cpu)
        })
        .or_else(|| over(budget.disk_bytes, used.disk_bytes, more.disk_bytes).map(BudgetFull::Disk))
}

macro_rules! columns {
    () => {
        "b.servers, b.memory_bytes, b.cpu_percent, b.disk_bytes, b.node_ids, b.group_ids, \
         b.root_installs, b.may_delete"
    };
}

/// What `$1` owns, those being deleted too. A sum too large for its type is the largest there is.
macro_rules! used_of {
    ($user:literal) => {
        concat!(
            "SELECT count(*) AS used_servers, \
             least(coalesce(sum(memory_bytes), 0), 9223372036854775807)::bigint AS used_memory, \
             coalesce(sum(cpu_percent), 0)::bigint AS used_cpu, \
             least(coalesce(sum(disk_bytes), 0), 9223372036854775807)::bigint AS used_disk \
             FROM servers WHERE owner_id = ",
            $user
        )
    };
}

fn budget_from(row: &PgRow) -> Result<Budget, sqlx::Error> {
    Ok(Budget {
        servers: row.try_get("servers")?,
        memory_bytes: row.try_get("memory_bytes")?,
        cpu_percent: row.try_get("cpu_percent")?,
        disk_bytes: row.try_get("disk_bytes")?,
        node_ids: row.try_get("node_ids")?,
        group_ids: row.try_get("group_ids")?,
        root_installs: row.try_get("root_installs")?,
        may_delete: row.try_get("may_delete")?,
    })
}

fn used_from(row: &PgRow) -> Result<Used, sqlx::Error> {
    Ok(Used {
        servers: row.try_get("used_servers")?,
        memory_bytes: row.try_get("used_memory")?,
        cpu_percent: row.try_get("used_cpu")?,
        disk_bytes: row.try_get("used_disk")?,
    })
}

pub async fn get(executor: impl PgExecutor<'_>, user_id: Uuid) -> Result<Option<Budget>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM budgets b WHERE b.user_id = $1"
    ))
    .bind(user_id)
    .fetch_optional(executor)
    .await?;
    Ok(row.as_ref().map(budget_from).transpose()?)
}

pub async fn used(executor: impl PgExecutor<'_>, user_id: Uuid) -> Result<Used, DbError> {
    let row = sqlx::query(used_of!("$1"))
        .bind(user_id)
        .fetch_one(executor)
        .await?;
    Ok(used_from(&row)?)
}

/// Locks a person's budget until the transaction ends. None when they have none.
pub(crate) async fn lock(
    db: &mut PgConnection,
    user_id: Uuid,
) -> Result<Option<Budget>, sqlx::Error> {
    let row = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM budgets b WHERE b.user_id = $1 FOR NO KEY UPDATE"
    ))
    .bind(user_id)
    .fetch_optional(db)
    .await?;
    row.as_ref().map(budget_from).transpose()
}

/// Whether `more` fits the budget that [`lock`] holds, counted now.
pub(crate) async fn fits(
    db: &mut PgConnection,
    user_id: Uuid,
    budget: &Budget,
    more: Used,
) -> Result<Result<(), BudgetFull>, sqlx::Error> {
    // A statement of its own, so that it sees what was stored while the lock was waited for.
    let row = sqlx::query(used_of!("$1"))
        .bind(user_id)
        .fetch_one(db)
        .await?;
    Ok(short(budget, used_from(&row)?, more).map_or(Ok(()), Err))
}

/// The servers that the person may delete themselves: those they made through their budget and
/// still own, that are not suspended, if their budget allows it.
pub async fn deletable(pool: &PgPool, user_id: Uuid) -> Result<HashSet<Uuid>, DbError> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT s.id FROM servers s JOIN budgets b ON b.user_id = s.owner_id \
         WHERE s.owner_id = $1 AND s.made_by = $1 AND NOT s.suspended AND b.may_delete",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(ids.into_iter().collect())
}

/// Whether [`deletable`] has this server, for a transaction that has locked it.
pub(crate) async fn may_delete(
    db: &mut PgConnection,
    user_id: Uuid,
    server_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM servers s JOIN budgets b ON b.user_id = s.owner_id \
         WHERE s.id = $2 AND s.owner_id = $1 AND s.made_by = $1 AND NOT s.suspended \
           AND b.may_delete)",
    )
    .bind(user_id)
    .bind(server_id)
    .fetch_one(db)
    .await
}

/// The names of these nodes, or of every node, by name. Those that are gone are left out.
pub async fn nodes(pool: &PgPool, only: Option<&[Uuid]>) -> Result<Vec<Named>, DbError> {
    let rows = sqlx::query(
        "SELECT id, name FROM nodes WHERE $1::uuid[] IS NULL OR id = ANY($1) \
         ORDER BY lower(name), id",
    )
    .bind(only)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            Ok(Named {
                id: row.try_get("id")?,
                name: row.try_get("name")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

/// The servers that a person owns.
pub async fn owned(pool: &PgPool, user_id: Uuid) -> Result<Vec<Uuid>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT id FROM servers WHERE owner_id = $1 ORDER BY id DESC")
            .bind(user_id)
            .fetch_all(pool)
            .await?,
    )
}

/// Every budget, by username.
pub async fn list(pool: &PgPool) -> Result<Vec<BudgetEntry>, DbError> {
    let rows = sqlx::query(concat!(
        "SELECT b.user_id, u.username, ",
        columns!(),
        ", used.* FROM budgets b JOIN users u ON u.id = b.user_id CROSS JOIN LATERAL (",
        used_of!("b.user_id"),
        ") used ORDER BY lower(u.username)"
    ))
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            Ok(BudgetEntry {
                user: BudgetUser {
                    id: row.try_get("user_id")?,
                    username: row.try_get("username")?,
                },
                budget: budget_from(row)?,
                used: used_from(row)?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

/// The audit entry of a change, with the budget as its details.
fn note(
    actor: &Actor,
    action: &'static str,
    user_id: Uuid,
    name: String,
    budget: &Budget,
    extension: Option<&str>,
) -> Note {
    let note = Note::admin(actor, action, TargetKind::User, user_id, name)
        .with("servers", budget.servers)
        .with("memory_bytes", budget.memory_bytes)
        .with("cpu_percent", budget.cpu_percent)
        .with("disk_bytes", budget.disk_bytes)
        .with("node_ids", serde_json::json!(budget.node_ids))
        .with("group_ids", serde_json::json!(budget.group_ids))
        .with("root_installs", budget.root_installs)
        .with("may_delete", budget.may_delete);
    match extension {
        Some(extension) => note.with("extension", extension),
        None => note,
    }
}

pub enum Saved {
    Done(Used),
    NoUser,
    Admin,
    /// A node or a group that there is not.
    NoNode,
    NoGroup,
}

pub async fn set(
    pool: &PgPool,
    user_id: Uuid,
    budget: &Budget,
    actor: &Actor,
    extension: Option<&str>,
) -> Result<Saved, DbError> {
    let mut tx = pool.begin().await?;
    // What making someone an admin locks, which also removes their budget.
    let Some(user) = users::lock(&mut tx, user_id).await? else {
        return Ok(Saved::NoUser);
    };
    if user.user.is_admin {
        return Ok(Saved::Admin);
    }
    let nodes: bool = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM nodes WHERE id = ANY($1)) = cardinality($1)",
    )
    .bind(&budget.node_ids)
    .fetch_one(&mut *tx)
    .await?;
    if !nodes {
        return Ok(Saved::NoNode);
    }
    if let Some(groups) = &budget.group_ids {
        let known: bool = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM template_groups WHERE id = ANY($1)) = cardinality($1)",
        )
        .bind(groups)
        .fetch_one(&mut *tx)
        .await?;
        if !known {
            return Ok(Saved::NoGroup);
        }
    }
    // The same again is no change, and nothing to record.
    if lock(&mut tx, user_id).await?.as_ref() == Some(budget) {
        return Ok(Saved::Done(used(&mut *tx, user_id).await?));
    }
    sqlx::query(
        "INSERT INTO budgets (user_id, servers, memory_bytes, cpu_percent, disk_bytes, \
                              node_ids, group_ids, root_installs, may_delete) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
         ON CONFLICT (user_id) DO UPDATE SET servers = $2, memory_bytes = $3, cpu_percent = $4, \
             disk_bytes = $5, node_ids = $6, group_ids = $7, root_installs = $8, may_delete = $9",
    )
    .bind(user_id)
    .bind(budget.servers)
    .bind(budget.memory_bytes)
    .bind(budget.cpu_percent)
    .bind(budget.disk_bytes)
    .bind(&budget.node_ids)
    .bind(&budget.group_ids)
    .bind(budget.root_installs)
    .bind(budget.may_delete)
    .execute(&mut *tx)
    .await?;
    let name = user.user.username;
    note(actor, "budget.set", user_id, name, budget, extension)
        .store(&mut tx)
        .await?;
    let used = used(&mut *tx, user_id).await?;
    tx.commit().await?;
    Ok(Saved::Done(used))
}

/// False when there is no such person. Nothing is recorded when they had no budget.
pub async fn remove(
    pool: &PgPool,
    user_id: Uuid,
    actor: &Actor,
    extension: Option<&str>,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let Some(user) = users::lock(&mut tx, user_id).await? else {
        return Ok(false);
    };
    let removed: Option<PgRow> = sqlx::query(concat!(
        "DELETE FROM budgets b WHERE b.user_id = $1 RETURNING ",
        columns!()
    ))
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(row) = removed {
        let budget = budget_from(&row)?;
        let name = user.user.username;
        note(actor, "budget.remove", user_id, name, &budget, extension)
            .store(&mut tx)
            .await?;
        tx.commit().await?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use kurogane_core::budgets::{Budget, Used};

    use super::{BudgetFull, short};

    #[test]
    fn the_whole_has_to_fit_once_anything_is_raised() {
        let budget = Budget {
            servers: 2,
            memory_bytes: Some(1000),
            cpu_percent: None,
            disk_bytes: Some(5000),
            node_ids: Vec::new(),
            group_ids: None,
            root_installs: false,
            may_delete: false,
        };
        let used = |servers, memory_bytes, disk_bytes| Used {
            servers,
            memory_bytes,
            cpu_percent: 900,
            disk_bytes,
        };
        let more = |servers, memory_bytes, cpu_percent, disk_bytes| Used {
            servers,
            memory_bytes,
            cpu_percent,
            disk_bytes,
        };
        assert_eq!(short(&budget, used(1, 500, 0), more(1, 500, 10, 0)), None);
        assert_eq!(
            short(&budget, used(1, 500, 0), more(1, 501, 10, 0)),
            Some(BudgetFull::Memory(500))
        );
        assert_eq!(
            short(&budget, used(2, 0, 0), more(1, 1, 1, 1)),
            Some(BudgetFull::Servers(0))
        );
        // Over a lowered budget: nothing goes up, but anything may come down.
        assert_eq!(
            short(&budget, used(1, 500, 6000), more(0, 1, 0, 0)),
            Some(BudgetFull::Disk(-1000))
        );
        assert_eq!(
            short(&budget, used(3, 2000, 6000), more(0, -1, -1, 0)),
            None
        );
        // What is lowered in the same change counts as lowered.
        assert_eq!(
            short(&budget, used(1, 1000, 0), more(0, -100, 100, 0)),
            None
        );
        assert_eq!(
            short(&budget, used(1, 1, 0), more(0, i64::MAX, 0, 0)),
            Some(BudgetFull::Memory(999))
        );
    }
}
