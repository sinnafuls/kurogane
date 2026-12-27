//! People a server is shared with.

use std::collections::HashMap;

use kurogane_core::Permission;
use uuid::Uuid;

use crate::{DbError, PgPool};

fn known(names: &[String]) -> Vec<Permission> {
    names
        .iter()
        .filter_map(|name| Permission::parse(name))
        .collect()
}

/// What `user_id` was granted on a server. `None` when they are not a member of it.
pub async fn permissions(
    pool: &PgPool,
    server_id: Uuid,
    user_id: Uuid,
) -> Result<Option<Vec<Permission>>, DbError> {
    let names: Option<Vec<String>> = sqlx::query_scalar(
        "SELECT permissions FROM server_members WHERE server_id = $1 AND user_id = $2",
    )
    .bind(server_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    Ok(names.as_deref().map(known))
}

/// What `user_id` was granted on each server they are a member of.
pub async fn granted_to(
    pool: &PgPool,
    user_id: Uuid,
) -> Result<HashMap<Uuid, Vec<Permission>>, DbError> {
    let rows: Vec<(Uuid, Vec<String>)> =
        sqlx::query_as("SELECT server_id, permissions FROM server_members WHERE user_id = $1")
            .bind(user_id)
            .fetch_all(pool)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(server_id, names)| (server_id, known(&names)))
        .collect())
}
