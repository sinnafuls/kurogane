//! Directories of the nodes that are shown inside servers, and which servers have them.
//!
//! What gives a server a mount locks the server and then the mounts, and what changes a mount
//! locks all of them, so that no two changes can put mounts of one server inside one another.

use kurogane_core::{
    account::{ActivityArea, TargetKind},
    network::{Mount, overlaps},
};
use sqlx::{PgConnection, Row, postgres::PgRow};
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::{Actor, Note},
};

/// The most mounts that one server has.
pub const MAX_PER_SERVER: usize = 10;

macro_rules! select_mounts {
    ($rest:literal) => {
        concat!(
            "SELECT m.id, m.name, m.source, m.target, m.read_only, \
                    ARRAY(SELECT node_id FROM mount_nodes n WHERE n.mount_id = m.id \
                          ORDER BY node_id) AS node_ids \
             FROM mounts m ",
            $rest
        )
    };
}

/// The nodes that a server is on, or is being moved to.
macro_rules! nodes_of_servers {
    () => {
        "(SELECT id AS server_id, node_id FROM servers \
          UNION ALL \
          SELECT j.server_id, v.to_node_id FROM server_moves v JOIN jobs j ON j.id = v.job_id \
          WHERE j.status IN ('pending', 'running'))"
    };
}

fn mount_from_row(row: &PgRow) -> Result<Mount, sqlx::Error> {
    Ok(Mount {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        source: row.try_get("source")?,
        target: row.try_get("target")?,
        read_only: row.try_get("read_only")?,
        node_ids: row.try_get("node_ids")?,
    })
}

fn mounts_from_rows(rows: &[PgRow]) -> Result<Vec<Mount>, DbError> {
    Ok(rows.iter().map(mount_from_row).collect::<Result<_, _>>()?)
}

/// Every mount, by name.
pub async fn list(pool: &PgPool) -> Result<Vec<Mount>, DbError> {
    let rows = sqlx::query(select_mounts!("ORDER BY lower(m.name)"))
        .fetch_all(pool)
        .await?;
    mounts_from_rows(&rows)
}

/// The mounts of a server, by name.
pub async fn of_server(pool: &PgPool, server_id: Uuid) -> Result<Vec<Mount>, DbError> {
    let mut connection = pool.acquire().await?;
    of_server_in(&mut connection, server_id).await
}

async fn of_server_in(
    connection: &mut PgConnection,
    server_id: Uuid,
) -> Result<Vec<Mount>, DbError> {
    let rows = sqlx::query(select_mounts!(
        "JOIN server_mounts s ON s.mount_id = m.id WHERE s.server_id = $1 ORDER BY lower(m.name)"
    ))
    .bind(server_id)
    .fetch_all(connection)
    .await?;
    mounts_from_rows(&rows)
}

#[derive(Debug, thiserror::Error)]
pub enum MountError {
    #[error("there is no such mount")]
    NoMount,
    #[error("that name is already taken")]
    NameTaken,
    #[error("there is no such node")]
    NoNode,
    /// The node of this name did not report the source as one that may be mounted.
    #[error("a node does not allow the directory")]
    NotAllowed(String),
    #[error("servers use the mount")]
    InUse,
    /// A server that has it would have two mounts inside one another.
    #[error("a server's mounts would be inside one another")]
    Overlap,
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for MountError {
    fn from(error: sqlx::Error) -> Self {
        match error.as_database_error().and_then(|e| e.constraint()) {
            Some("mounts_name_key") => Self::NameTaken,
            Some("mount_nodes_node_id_fkey") => Self::NoNode,
            Some("server_mounts_mount_id_fkey") => Self::InUse,
            _ => Self::Db(error.into()),
        }
    }
}

fn noted(actor: &Actor, action: &'static str, mount: &Mount) -> Note {
    Note::admin(
        actor,
        action,
        TargetKind::Mount,
        mount.id,
        mount.name.clone(),
    )
}

/// Every one of `nodes` must have reported `source`, exactly, as a directory it allows.
async fn allowed_on(
    connection: &mut PgConnection,
    nodes: &[Uuid],
    source: &str,
) -> Result<(), MountError> {
    let refusing: Option<String> = sqlx::query_scalar(
        "SELECT name FROM nodes WHERE id = ANY($1) AND NOT ($2 = ANY(mounts)) ORDER BY name LIMIT 1",
    )
    .bind(nodes)
    .bind(source)
    .fetch_optional(connection)
    .await?;
    refusing.map_or(Ok(()), |name| Err(MountError::NotAllowed(name)))
}

async fn set_nodes(connection: &mut PgConnection, mount: &Mount) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM mount_nodes WHERE mount_id = $1")
        .bind(mount.id)
        .execute(&mut *connection)
        .await?;
    sqlx::query("INSERT INTO mount_nodes (mount_id, node_id) SELECT $1, unnest($2::uuid[])")
        .bind(mount.id)
        .bind(&mount.node_ids)
        .execute(connection)
        .await?;
    Ok(())
}

/// Stores a new mount, whose `node_ids` are sorted and without repeats.
pub async fn create(pool: &PgPool, mount: &Mount, actor: &Actor) -> Result<(), MountError> {
    let mut tx = pool.begin().await?;
    allowed_on(&mut tx, &mount.node_ids, &mount.source).await?;
    sqlx::query(
        "INSERT INTO mounts (id, name, source, target, read_only) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(mount.id)
    .bind(&mount.name)
    .bind(&mount.source)
    .bind(&mount.target)
    .bind(mount.read_only)
    .execute(&mut *tx)
    .await?;
    set_nodes(&mut tx, mount).await?;
    noted(actor, "mount.create", mount).store(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

/// What is to be different. `node_ids` is sorted and without repeats.
#[derive(Default)]
pub struct Change {
    pub name: Option<String>,
    pub source: Option<String>,
    pub target: Option<String>,
    pub read_only: Option<bool>,
    pub node_ids: Option<Vec<Uuid>>,
}

/// The mount as it is now, and the servers whose settings changed with it.
pub async fn update(
    pool: &PgPool,
    id: Uuid,
    change: Change,
    actor: &Actor,
) -> Result<(Mount, Vec<Uuid>), MountError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT 1 FROM mounts ORDER BY id FOR UPDATE")
        .execute(&mut *tx)
        .await?;
    let row = sqlx::query(select_mounts!("WHERE m.id = $1"))
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    let old = row
        .as_ref()
        .map(mount_from_row)
        .transpose()?
        .ok_or(MountError::NoMount)?;
    let new = Mount {
        id,
        name: change.name.unwrap_or_else(|| old.name.clone()),
        source: change.source.unwrap_or_else(|| old.source.clone()),
        target: change.target.unwrap_or_else(|| old.target.clone()),
        read_only: change.read_only.unwrap_or(old.read_only),
        node_ids: change.node_ids.unwrap_or_else(|| old.node_ids.clone()),
    };
    let in_the_container =
        new.source != old.source || new.target != old.target || new.read_only != old.read_only;
    if !in_the_container && new.name == old.name && new.node_ids == old.node_ids {
        return Ok((old, Vec::new()));
    }
    let removed: Vec<Uuid> = old
        .node_ids
        .iter()
        .filter(|node| !new.node_ids.contains(node))
        .copied()
        .collect();
    let in_use: bool = sqlx::query_scalar(concat!(
        "SELECT EXISTS (SELECT 1 FROM server_mounts s JOIN ",
        nodes_of_servers!(),
        " o ON o.server_id = s.server_id WHERE s.mount_id = $1 AND o.node_id = ANY($2))"
    ))
    .bind(id)
    .bind(&removed)
    .fetch_one(&mut *tx)
    .await?;
    if in_use {
        return Err(MountError::InUse);
    }
    // Only what changes is checked, so that a mount can still be renamed after a node has
    // dropped the directory from its list.
    let unchecked: Vec<Uuid> = new
        .node_ids
        .iter()
        .filter(|node| new.source != old.source || !old.node_ids.contains(node))
        .copied()
        .collect();
    allowed_on(&mut tx, &unchecked, &new.source).await?;
    let others: Vec<String> = sqlx::query_scalar(
        "SELECT m.target FROM server_mounts mine \
         JOIN server_mounts other ON other.server_id = mine.server_id AND other.mount_id <> $1 \
         JOIN mounts m ON m.id = other.mount_id WHERE mine.mount_id = $1",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    if others.iter().any(|other| overlaps(other, &new.target)) {
        return Err(MountError::Overlap);
    }
    sqlx::query(
        "UPDATE mounts SET name = $2, source = $3, target = $4, read_only = $5 WHERE id = $1",
    )
    .bind(id)
    .bind(&new.name)
    .bind(&new.source)
    .bind(&new.target)
    .bind(new.read_only)
    .execute(&mut *tx)
    .await?;
    set_nodes(&mut tx, &new).await?;
    let servers = if in_the_container {
        sqlx::query_scalar("SELECT server_id FROM server_mounts WHERE mount_id = $1")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?
    } else {
        Vec::new()
    };
    noted(actor, "mount.update", &new).store(&mut tx).await?;
    tx.commit().await?;
    Ok((new, servers))
}

/// Removes a mount that no server has.
pub async fn delete(pool: &PgPool, id: Uuid, actor: &Actor) -> Result<(), MountError> {
    let mut tx = pool.begin().await?;
    // The foreign key of `server_mounts` refuses one that a server has.
    let name: Option<String> =
        sqlx::query_scalar("DELETE FROM mounts WHERE id = $1 RETURNING name")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let name = name.ok_or(MountError::NoMount)?;
    Note::admin(actor, "mount.delete", TargetKind::Mount, id, name)
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub enum Assigned {
    Done(Vec<Mount>),
    NoServer,
    NoMount,
    /// The server's node, or the one it is moving to, does not have one of them.
    NotOnNode,
    Overlap,
}

/// Makes `mount_ids`, without repeats, the mounts of a server.
pub async fn assign(
    pool: &PgPool,
    server_id: Uuid,
    mount_ids: &[Uuid],
    actor: &Actor,
) -> Result<Assigned, DbError> {
    let mut tx = pool.begin().await?;
    let name: Option<String> =
        sqlx::query_scalar("SELECT name FROM servers WHERE id = $1 FOR NO KEY UPDATE")
            .bind(server_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(name) = name else {
        return Ok(Assigned::NoServer);
    };
    let targets: Vec<String> =
        sqlx::query_scalar("SELECT target FROM mounts WHERE id = ANY($1) ORDER BY id FOR SHARE")
            .bind(mount_ids)
            .fetch_all(&mut *tx)
            .await?;
    if targets.len() != mount_ids.len() {
        return Ok(Assigned::NoMount);
    }
    let missing: bool = sqlx::query_scalar(concat!(
        "SELECT EXISTS (SELECT 1 FROM unnest($2::uuid[]) AS wanted (id) CROSS JOIN ",
        nodes_of_servers!(),
        " o WHERE o.server_id = $1 AND NOT EXISTS (SELECT 1 FROM mount_nodes n \
          WHERE n.mount_id = wanted.id AND n.node_id = o.node_id))"
    ))
    .bind(server_id)
    .bind(mount_ids)
    .fetch_one(&mut *tx)
    .await?;
    if missing {
        return Ok(Assigned::NotOnNode);
    }
    let nested = targets
        .iter()
        .enumerate()
        .any(|(at, one)| targets[at + 1..].iter().any(|other| overlaps(one, other)));
    if nested {
        return Ok(Assigned::Overlap);
    }
    let before = of_server_in(&mut tx, server_id).await?;
    let same =
        before.len() == mount_ids.len() && before.iter().all(|mount| mount_ids.contains(&mount.id));
    if same {
        return Ok(Assigned::Done(before));
    }
    sqlx::query("DELETE FROM server_mounts WHERE server_id = $1")
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO server_mounts (server_id, mount_id) SELECT $1, unnest($2::uuid[])")
        .bind(server_id)
        .bind(mount_ids)
        .execute(&mut *tx)
        .await?;
    let after = of_server_in(&mut tx, server_id).await?;
    let names: Vec<&str> = after.iter().map(|mount| mount.name.as_str()).collect();
    let area = Some(ActivityArea::Settings);
    Note::server(actor, "server.mounts", area, server_id, &name)
        .with("mounts", names)
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(Assigned::Done(after))
}
