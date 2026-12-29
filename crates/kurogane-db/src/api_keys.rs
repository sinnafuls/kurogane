//! API keys. Only the SHA-256 of a key ever reaches this module.

use kurogane_core::{Permission, User};
use sqlx::{Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool, users::user_from_row};

/// A key that has not expired, with its owner as they are now.
pub struct Key {
    pub id: Uuid,
    pub user: User,
    pub name: String,
    pub permissions: Vec<Permission>,
    pub server_ids: Option<Vec<Uuid>>,
    pub admin: bool,
    pub allowed_ips: Vec<String>,
    pub last_used_at: Option<OffsetDateTime>,
}

macro_rules! select_keys {
    ($condition:literal) => {
        concat!(
            "SELECT k.id, k.name, k.permissions, k.server_ids, k.admin, k.allowed_ips, \
                    k.last_used_at, u.id AS user_id, u.username, u.email, u.is_admin, \
                    u.created_at AS user_created_at \
             FROM api_keys k JOIN users u ON u.id = k.user_id \
             WHERE (k.expires_at IS NULL OR k.expires_at > $2) AND ",
            $condition
        )
    };
}

fn key_from_row(row: &PgRow) -> Result<Key, sqlx::Error> {
    let permissions: Vec<String> = row.try_get("permissions")?;
    Ok(Key {
        id: row.try_get("id")?,
        user: user_from_row(row)?,
        name: row.try_get("name")?,
        permissions: permissions
            .iter()
            .filter_map(|name| Permission::parse(name))
            .collect(),
        server_ids: row.try_get("server_ids")?,
        admin: row.try_get("admin")?,
        allowed_ips: row.try_get("allowed_ips")?,
        last_used_at: row.try_get("last_used_at")?,
    })
}

pub async fn find(
    pool: &PgPool,
    key_hash: &[u8],
    now: OffsetDateTime,
) -> Result<Option<Key>, DbError> {
    let row = sqlx::query(select_keys!("k.key_hash = $1"))
        .bind(key_hash)
        .bind(now)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(key_from_row).transpose()?)
}

pub async fn find_by_id(
    pool: &PgPool,
    id: Uuid,
    now: OffsetDateTime,
) -> Result<Option<Key>, DbError> {
    let row = sqlx::query(select_keys!("k.id = $1"))
        .bind(id)
        .bind(now)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(key_from_row).transpose()?)
}

pub async fn record_use(
    pool: &PgPool,
    id: Uuid,
    now: OffsetDateTime,
    ip: &str,
) -> Result<(), DbError> {
    sqlx::query("UPDATE api_keys SET last_used_at = $2, last_ip = $3 WHERE id = $1")
        .bind(id)
        .bind(now)
        .bind(ip)
        .execute(pool)
        .await?;
    Ok(())
}
