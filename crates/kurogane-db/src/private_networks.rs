//! Private networks and the servers in them.
//!
//! Every change locks in one order: servers, then the network, then the node. A server joins with
//! its row locked, which a change of owner and the start of a move also hold.

use kurogane_core::{
    account::{ActivityArea, TargetKind},
    private_network::{
        MAX_PER_OWNER, MAX_SERVERS, PrivateNetwork, PrivateNetworkNode, PrivateNetworkOwner,
        PrivateNetworkServer,
    },
};
use sqlx::{PgConnection, Row};
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::{Actor, Note},
};

pub struct New<'a> {
    pub id: Uuid,
    pub name: &'a str,
    pub owner_id: Uuid,
    pub node_id: Uuid,
    /// The owner is no admin, and may only name a node on which they have a server.
    pub only_own_nodes: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum NetworkError {
    #[error("there is no such network")]
    NoNetwork,
    #[error("there is no such user")]
    NoUser,
    #[error("there is no such node")]
    NoNode,
    #[error("the node's daemon does not know private networks")]
    OldNode,
    #[error("the name is taken")]
    NameTaken,
    #[error("the owner has as many networks as anyone may")]
    TooManyNetworks,
    #[error("the server is not the network owner's, or not on its node")]
    NotHere,
    #[error("the server is in another network")]
    InAnother,
    #[error("the server is being moved or deleted")]
    Busy,
    #[error("the network is full")]
    Full,
    #[error("the alias is taken")]
    AliasTaken,
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for NetworkError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

fn taken(error: sqlx::Error) -> NetworkError {
    match error.as_database_error().and_then(|e| e.constraint()) {
        Some("private_networks_name") => NetworkError::NameTaken,
        Some("private_network_members_network_id_alias_key") => NetworkError::AliasTaken,
        _ => error.into(),
    }
}

/// The networks of `owner`, or all, by name. `online` says whether a node is connected, without
/// which nothing is applied.
pub async fn list(
    pool: &PgPool,
    owner: Option<Uuid>,
    id: Option<Uuid>,
    online: impl Fn(Uuid) -> bool,
) -> Result<Vec<PrivateNetwork>, DbError> {
    let rows = sqlx::query(
        "SELECT p.id, p.name, p.owner_id, u.username, p.node_id, n.name AS node_name, \
                n.private_networks AS knows \
         FROM private_networks p \
         JOIN users u ON u.id = p.owner_id JOIN nodes n ON n.id = p.node_id \
         WHERE ($1::uuid IS NULL OR p.owner_id = $1) AND ($2::uuid IS NULL OR p.id = $2) \
         ORDER BY lower(p.name), p.id",
    )
    .bind(owner)
    .bind(id)
    .fetch_all(pool)
    .await?;
    let ids: Vec<Uuid> = rows
        .iter()
        .map(|row| row.try_get("id"))
        .collect::<Result<_, _>>()?;
    let members = sqlx::query(
        "SELECT m.network_id, m.server_id, m.alias, m.applied, s.name, \
                (SELECT max(a.port) FROM allocations a \
                 WHERE a.server_id = s.id AND a.is_primary) AS port \
         FROM private_network_members m JOIN servers s ON s.id = m.server_id \
         WHERE m.network_id = ANY($1) ORDER BY m.alias",
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    let mut networks = Vec::with_capacity(rows.len());
    for row in &rows {
        let id: Uuid = row.try_get("id")?;
        let node_id: Uuid = row.try_get("node_id")?;
        let knows: bool = row.try_get("knows")?;
        let done_there = online(node_id) && knows;
        let mut servers = Vec::new();
        for member in &members {
            if member.try_get::<Uuid, _>("network_id")? != id {
                continue;
            }
            let port: Option<i32> = member.try_get("port")?;
            servers.push(PrivateNetworkServer {
                id: member.try_get("server_id")?,
                name: member.try_get("name")?,
                alias: member.try_get("alias")?,
                port: port.and_then(|p| u16::try_from(p).ok()).unwrap_or(0),
                applied: if done_there {
                    member.try_get("applied")?
                } else {
                    Some(false)
                },
            });
        }
        networks.push(PrivateNetwork {
            id,
            name: row.try_get("name")?,
            owner: PrivateNetworkOwner {
                id: row.try_get("owner_id")?,
                username: row.try_get("username")?,
            },
            node: PrivateNetworkNode {
                id: node_id,
                name: row.try_get("node_name")?,
                needs_update: !knows,
            },
            servers,
        });
    }
    Ok(networks)
}

/// The network's ID and the server's alias in it, for the server's settings.
pub async fn of_server(pool: &PgPool, server_id: Uuid) -> Result<Option<(Uuid, String)>, DbError> {
    Ok(
        sqlx::query_as(
            "SELECT network_id, alias FROM private_network_members WHERE server_id = $1",
        )
        .bind(server_id)
        .fetch_optional(pool)
        .await?,
    )
}

/// Stores what the server's node said: `joined` is the network and alias it spoke of, and
/// whether it could be done. A report of anything else than what is stored says nothing.
pub async fn reported(
    pool: &PgPool,
    server_id: Uuid,
    joined: Option<(Uuid, &str, bool)>,
) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE private_network_members SET applied = \
             CASE WHEN network_id = $2 AND alias = $3 THEN $4 END \
         WHERE server_id = $1 AND applied IS DISTINCT FROM \
             CASE WHEN network_id = $2 AND alias = $3 THEN $4 END",
    )
    .bind(server_id)
    .bind(joined.map(|(network, ..)| network))
    .bind(joined.map(|(_, alias, _)| alias))
    .bind(joined.map(|(.., applied)| applied))
    .execute(pool)
    .await?;
    Ok(())
}

/// The node is there and its daemon knows private networks. The last lock a change takes.
async fn check_node(connection: &mut PgConnection, node_id: Uuid) -> Result<(), NetworkError> {
    let knows: Option<bool> =
        sqlx::query_scalar("SELECT private_networks FROM nodes WHERE id = $1 FOR KEY SHARE")
            .bind(node_id)
            .fetch_optional(connection)
            .await?;
    match knows {
        None => Err(NetworkError::NoNode),
        Some(false) => Err(NetworkError::OldNode),
        Some(true) => Ok(()),
    }
}

pub async fn create(pool: &PgPool, new: &New<'_>, actor: &Actor) -> Result<(), NetworkError> {
    let mut tx = pool.begin().await?;
    // Makes a second network of the same owner wait, so that both are counted.
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
        .bind(new.owner_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(NetworkError::NoUser)?;
    if new.only_own_nodes {
        let has: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM servers WHERE owner_id = $1 AND node_id = $2)",
        )
        .bind(new.owner_id)
        .bind(new.node_id)
        .fetch_one(&mut *tx)
        .await?;
        if !has {
            return Err(NetworkError::NoNode);
        }
    }
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM private_networks WHERE owner_id = $1")
            .bind(new.owner_id)
            .fetch_one(&mut *tx)
            .await?;
    if count >= MAX_PER_OWNER {
        return Err(NetworkError::TooManyNetworks);
    }
    check_node(&mut tx, new.node_id).await?;
    sqlx::query(
        "INSERT INTO private_networks (id, name, owner_id, node_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(new.id)
    .bind(new.name)
    .bind(new.owner_id)
    .bind(new.node_id)
    .execute(&mut *tx)
    .await
    .map_err(taken)?;
    note(actor, "private_network.create", new.id, new.name)
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

fn note(actor: &Actor, action: &'static str, id: Uuid, name: &str) -> Note {
    Note::admin(
        actor,
        action,
        TargetKind::PrivateNetwork,
        id,
        name.to_owned(),
    )
    .with("network", name)
}

fn server_note(
    actor: &Actor,
    action: &'static str,
    server_id: Uuid,
    server: &str,
    network: &str,
) -> Note {
    let area = Some(ActivityArea::Settings);
    Note::server(actor, action, area, server_id, server).with("network", network)
}

/// The network's name, its owner and its node, with its row locked.
async fn lock(
    connection: &mut PgConnection,
    id: Uuid,
) -> Result<(String, Uuid, Uuid), NetworkError> {
    sqlx::query_as(
        "SELECT name, owner_id, node_id FROM private_networks WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(id)
    .fetch_optional(connection)
    .await?
    .ok_or(NetworkError::NoNetwork)
}

pub async fn rename(
    pool: &PgPool,
    id: Uuid,
    name: &str,
    actor: &Actor,
) -> Result<(), NetworkError> {
    let mut tx = pool.begin().await?;
    let (old, ..) = lock(&mut tx, id).await?;
    if old == name {
        return Ok(());
    }
    sqlx::query("UPDATE private_networks SET name = $2 WHERE id = $1")
        .bind(id)
        .bind(name)
        .execute(&mut *tx)
        .await
        .map_err(taken)?;
    note(actor, "private_network.update", id, name)
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn members(connection: &mut PgConnection, id: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT server_id FROM private_network_members WHERE network_id = $1 ORDER BY server_id",
    )
    .bind(id)
    .fetch_all(connection)
    .await
}

/// Removes the network, and returns the servers that left it with that. `only` are the servers
/// that the caller reaches, when not all: `None`, changing nothing, when one in it is not among
/// them.
pub async fn delete(
    pool: &PgPool,
    id: Uuid,
    only: Option<&[Uuid]>,
    actor: &Actor,
) -> Result<Option<Vec<Uuid>>, NetworkError> {
    loop {
        let mut tx = pool.begin().await?;
        let servers = members(&mut tx, id).await?;
        let names: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT id, name FROM servers WHERE id = ANY($1) ORDER BY id FOR NO KEY UPDATE",
        )
        .bind(&servers)
        .fetch_all(&mut *tx)
        .await?;
        let (name, ..) = lock(&mut tx, id).await?;
        // One joined before the network was locked, and its server is not: once more.
        if members(&mut tx, id).await? != servers {
            continue;
        }
        if only.is_some_and(|only| servers.iter().any(|server| !only.contains(server))) {
            return Ok(None);
        }
        for (server, server_name) in &names {
            server_note(actor, "private_network.leave", *server, server_name, &name)
                .store(&mut tx)
                .await?;
        }
        sqlx::query("DELETE FROM private_networks WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        note(actor, "private_network.delete", id, &name)
            .store(&mut tx)
            .await?;
        tx.commit().await?;
        return Ok(Some(servers));
    }
}

/// Puts a server into a network, or gives it another alias in the one it is in.
pub async fn join(
    pool: &PgPool,
    id: Uuid,
    server_id: Uuid,
    alias: &str,
    actor: &Actor,
) -> Result<(), NetworkError> {
    let mut tx = pool.begin().await?;
    let server: Option<(String, Uuid, Uuid, bool)> = sqlx::query_as(
        "SELECT name, owner_id, node_id, desired_state = 'deleted' FROM servers \
         WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(server_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (network, owner, node) = lock(&mut tx, id).await?;
    let Some((name, server_owner, server_node, deleting)) = server else {
        return Err(NetworkError::NotHere);
    };
    if server_owner != owner || server_node != node {
        return Err(NetworkError::NotHere);
    }
    let moving: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM server_moves v JOIN jobs j ON j.id = v.job_id \
         WHERE j.server_id = $1 AND j.status IN ('pending', 'running'))",
    )
    .bind(server_id)
    .fetch_one(&mut *tx)
    .await?;
    if deleting || moving {
        return Err(NetworkError::Busy);
    }
    let now: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT network_id, alias FROM private_network_members WHERE server_id = $1",
    )
    .bind(server_id)
    .fetch_optional(&mut *tx)
    .await?;
    match now {
        Some((other, _)) if other != id => return Err(NetworkError::InAnother),
        Some((_, old)) if old == alias => return Ok(()),
        Some(_) => {}
        None => {
            if i64::try_from(members(&mut tx, id).await?.len()).unwrap_or(i64::MAX) >= MAX_SERVERS {
                return Err(NetworkError::Full);
            }
        }
    }
    check_node(&mut tx, node).await?;
    sqlx::query(
        "INSERT INTO private_network_members (server_id, network_id, alias) VALUES ($1, $2, $3) \
         ON CONFLICT (server_id) DO UPDATE SET alias = excluded.alias, applied = NULL",
    )
    .bind(server_id)
    .bind(id)
    .bind(alias)
    .execute(&mut *tx)
    .await
    .map_err(taken)?;
    server_note(actor, "private_network.join", server_id, &name, &network)
        .with("alias", alias)
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Takes a server out of a network. False when it was not in it.
pub async fn leave(
    pool: &PgPool,
    id: Uuid,
    server_id: Uuid,
    actor: &Actor,
) -> Result<bool, NetworkError> {
    let mut tx = pool.begin().await?;
    let name: Option<String> =
        sqlx::query_scalar("SELECT name FROM servers WHERE id = $1 FOR NO KEY UPDATE")
            .bind(server_id)
            .fetch_optional(&mut *tx)
            .await?;
    let (network, ..) = lock(&mut tx, id).await?;
    let done =
        sqlx::query("DELETE FROM private_network_members WHERE server_id = $1 AND network_id = $2")
            .bind(server_id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    let Some(name) = name.filter(|_| done.rows_affected() > 0) else {
        return Ok(false);
    };
    server_note(actor, "private_network.leave", server_id, &name, &network)
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

/// Takes a server out of whatever network it is in, in a transaction that holds its row and
/// gives it another owner.
pub(crate) async fn leave_for_owner(
    connection: &mut PgConnection,
    server_id: Uuid,
    server: &str,
    actor: &Actor,
) -> Result<(), DbError> {
    let network: Option<String> = sqlx::query_scalar(
        "DELETE FROM private_network_members m USING private_networks p \
         WHERE m.server_id = $1 AND p.id = m.network_id RETURNING p.name",
    )
    .bind(server_id)
    .fetch_optional(&mut *connection)
    .await?;
    if let Some(network) = network {
        server_note(actor, "private_network.leave", server_id, server, &network)
            .store(connection)
            .await?;
    }
    Ok(())
}
