//! SFTP passwords: one per person and server, stored as a hash.

use kurogane_core::User;
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool, users::user_from_row};

/// Stores a new password, replacing the one before. `id` is new each time, so that sessions
/// opened with the old one end.
pub async fn set_password(
    pool: &PgPool,
    id: Uuid,
    server_id: Uuid,
    user_id: Uuid,
    password_hash: &str,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO sftp_credentials (id, user_id, server_id, password_hash) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (server_id, user_id) DO UPDATE \
         SET id = excluded.id, password_hash = excluded.password_hash, created_at = now(), \
             last_used_at = NULL",
    )
    .bind(id)
    .bind(user_id)
    .bind(server_id)
    .bind(password_hash)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete_password(pool: &PgPool, server_id: Uuid, user_id: Uuid) -> Result<(), DbError> {
    sqlx::query("DELETE FROM sftp_credentials WHERE server_id = $1 AND user_id = $2")
        .bind(server_id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// When the person's password for the server was made, if they have one.
pub async fn password_created_at(
    pool: &PgPool,
    server_id: Uuid,
    user_id: Uuid,
) -> Result<Option<OffsetDateTime>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT created_at FROM sftp_credentials WHERE server_id = $1 AND user_id = $2",
    )
    .bind(server_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?)
}

/// What a password is checked against.
pub struct Credential {
    pub id: Uuid,
    pub server_id: Uuid,
    pub password_hash: String,
    pub user: User,
}

/// The credential that `username` and the last 12 hex digits of a server's ID name, among the
/// servers of `node_id` only.
pub async fn find_login(
    pool: &PgPool,
    node_id: Uuid,
    username: &str,
    server_suffix: &str,
) -> Result<Option<Credential>, DbError> {
    let row = sqlx::query(
        "SELECT c.id AS credential_id, c.server_id, c.password_hash, u.id AS user_id, \
                u.username, u.email, u.is_admin, u.created_at AS user_created_at \
         FROM users u \
         JOIN sftp_credentials c ON c.user_id = u.id \
         JOIN servers s ON s.id = c.server_id \
         WHERE lower(u.username) = lower($1) AND s.node_id = $2 \
           AND right(s.id::text, 12) = lower($3) \
         ORDER BY s.id LIMIT 1",
    )
    .bind(username)
    .bind(node_id)
    .bind(server_suffix)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(Credential {
            id: row.try_get("credential_id")?,
            server_id: row.try_get("server_id")?,
            password_hash: row.try_get("password_hash")?,
            user: user_from_row(&row)?,
        })
    })
    .transpose()
}

/// Whose the credential is, if it is still the one for that server on that node.
pub async fn session_user(
    pool: &PgPool,
    node_id: Uuid,
    credential_id: Uuid,
    server_id: Uuid,
) -> Result<Option<User>, DbError> {
    let row = sqlx::query(
        "SELECT u.id AS user_id, u.username, u.email, u.is_admin, \
                u.created_at AS user_created_at \
         FROM sftp_credentials c \
         JOIN users u ON u.id = c.user_id \
         JOIN servers s ON s.id = c.server_id \
         WHERE c.id = $1 AND s.id = $2 AND s.node_id = $3",
    )
    .bind(credential_id)
    .bind(server_id)
    .bind(node_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(user_from_row).transpose()?)
}

pub async fn used(pool: &PgPool, credential_id: Uuid) -> Result<(), DbError> {
    sqlx::query("UPDATE sftp_credentials SET last_used_at = now() WHERE id = $1")
        .bind(credential_id)
        .execute(pool)
        .await?;
    Ok(())
}
