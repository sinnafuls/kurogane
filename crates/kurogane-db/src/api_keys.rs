//! API keys. Only the SHA-256 of a key ever reaches this module.

use kurogane_core::{Permission, User, account::ApiKey, budgets::KeyScope};
use sqlx::{PgConnection, Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool, users::user_from_row};

/// A key that has not expired, with its owner as they are now. `admin` is false while the owner
/// would have to use two-factor as an admin and does not.
pub struct Key {
    pub id: Uuid,
    pub user: User,
    pub name: String,
    pub permissions: Vec<Permission>,
    pub scopes: Vec<KeyScope>,
    pub server_ids: Option<Vec<Uuid>>,
    pub admin: bool,
    pub allowed_ips: Vec<String>,
    pub last_used_at: Option<OffsetDateTime>,
}

macro_rules! select_keys {
    ($condition:literal) => {
        concat!(
            "SELECT k.id, k.name, k.permissions, k.server_ids, k.allowed_ips, \
                    k.admin AND ",
            two_factor_allows_admin!(),
            " AS admin, k.last_used_at, u.id AS user_id, u.username, u.email, u.is_admin, \
                    u.created_at AS user_created_at, ",
            avatar_hash!(),
            " FROM api_keys k JOIN users u ON u.id = k.user_id \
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
        scopes: permissions
            .iter()
            .filter_map(|name| KeyScope::parse(name))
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

/// Stores a new key. `key_hash` is the SHA-256 of the whole key.
pub async fn insert(
    connection: &mut PgConnection,
    user_id: Uuid,
    key: &ApiKey,
    key_hash: &[u8],
) -> Result<(), DbError> {
    // Scopes are kept with the permissions; their names are apart.
    let permissions: Vec<&str> = key
        .permissions
        .iter()
        .map(|p| p.as_str())
        .chain(key.scopes.iter().map(|s| s.as_str()))
        .collect();
    sqlx::query(
        "INSERT INTO api_keys (id, user_id, name, prefix, key_hash, permissions, server_ids, \
                               admin, allowed_ips, created_at, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(key.id)
    .bind(user_id)
    .bind(&key.name)
    .bind(&key.prefix)
    .bind(key_hash)
    .bind(permissions)
    .bind(&key.server_ids)
    .bind(key.admin)
    .bind(&key.allowed_ips)
    .bind(key.created_at)
    .bind(key.expires_at)
    .execute(connection)
    .await?;
    Ok(())
}

/// How many of these servers exist and, with `user`, are theirs or have them as a member.
pub async fn reachable(
    connection: &mut PgConnection,
    server_ids: &[Uuid],
    user: Option<Uuid>,
) -> Result<i64, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM servers s WHERE s.id = ANY($1) \
         AND ($2::uuid IS NULL OR s.owner_id = $2 OR EXISTS \
              (SELECT 1 FROM server_members m WHERE m.server_id = s.id AND m.user_id = $2))",
    )
    .bind(server_ids)
    .bind(user)
    .fetch_one(connection)
    .await?)
}

pub async fn count(connection: &mut PgConnection, user_id: Uuid) -> Result<i64, DbError> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM api_keys WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(connection)
            .await?,
    )
}

/// A person's keys, newest first, expired ones too.
pub async fn list(pool: &PgPool, user_id: Uuid) -> Result<Vec<ApiKey>, DbError> {
    let rows = sqlx::query(
        "SELECT id, name, prefix, permissions, server_ids, admin, allowed_ips, created_at, \
                expires_at, last_used_at \
         FROM api_keys WHERE user_id = $1 ORDER BY id DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let permissions: Vec<String> = row.try_get("permissions")?;
            Ok(ApiKey {
                id: row.try_get("id")?,
                name: row.try_get("name")?,
                prefix: row.try_get("prefix")?,
                permissions: permissions
                    .iter()
                    .filter_map(|name| Permission::parse(name))
                    .collect(),
                scopes: permissions
                    .iter()
                    .filter_map(|name| KeyScope::parse(name))
                    .collect(),
                server_ids: row.try_get("server_ids")?,
                admin: row.try_get("admin")?,
                allowed_ips: row.try_get("allowed_ips")?,
                created_at: row.try_get("created_at")?,
                expires_at: row.try_get("expires_at")?,
                last_used_at: row.try_get("last_used_at")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

/// Revokes a person's key and says what it was called.
pub async fn delete(
    connection: &mut PgConnection,
    user_id: Uuid,
    id: Uuid,
) -> Result<Option<String>, DbError> {
    Ok(
        sqlx::query_scalar("DELETE FROM api_keys WHERE id = $1 AND user_id = $2 RETURNING name")
            .bind(id)
            .bind(user_id)
            .fetch_optional(connection)
            .await?,
    )
}

/// Revokes every key of a person. True when there was one.
pub async fn delete_of(connection: &mut PgConnection, user_id: Uuid) -> Result<bool, DbError> {
    let done = sqlx::query("DELETE FROM api_keys WHERE user_id = $1")
        .bind(user_id)
        .execute(connection)
        .await?;
    Ok(done.rows_affected() > 0)
}
