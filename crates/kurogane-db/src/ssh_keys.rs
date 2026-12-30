//! The public keys people sign in to SFTP with. They belong to the account, not to a server.

use kurogane_core::User;
use sqlx::{PgConnection, Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note, users::user_from_row};

pub struct SshKey {
    pub id: Uuid,
    pub name: String,
    pub fingerprint: String,
    pub created_at: OffsetDateTime,
    pub last_used_at: Option<OffsetDateTime>,
}

fn from_row(row: &PgRow) -> Result<SshKey, sqlx::Error> {
    Ok(SshKey {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        fingerprint: row.try_get("fingerprint")?,
        created_at: row.try_get("created_at")?,
        last_used_at: row.try_get("last_used_at")?,
    })
}

/// Newest first.
pub async fn list(pool: &PgPool, user_id: Uuid) -> Result<Vec<SshKey>, DbError> {
    let rows = sqlx::query(
        "SELECT id, name, fingerprint, created_at, last_used_at FROM ssh_keys \
         WHERE user_id = $1 ORDER BY id DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(from_row).collect::<Result<_, _>>()?)
}

pub async fn count(connection: &mut PgConnection, user_id: Uuid) -> Result<i64, DbError> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM ssh_keys WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(connection)
            .await?,
    )
}

/// False when this account has the key already.
pub async fn insert(
    connection: &mut PgConnection,
    user_id: Uuid,
    key: &SshKey,
    public_key: &[u8],
) -> Result<bool, DbError> {
    let done = sqlx::query(
        "INSERT INTO ssh_keys (id, user_id, name, public_key, fingerprint, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (user_id, public_key) DO NOTHING",
    )
    .bind(key.id)
    .bind(user_id)
    .bind(&key.name)
    .bind(public_key)
    .bind(&key.fingerprint)
    .bind(key.created_at)
    .execute(connection)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Deletes one of a person's keys and says what it was called.
pub async fn delete(
    connection: &mut PgConnection,
    user_id: Uuid,
    id: Uuid,
) -> Result<Option<String>, DbError> {
    Ok(
        sqlx::query_scalar("DELETE FROM ssh_keys WHERE id = $1 AND user_id = $2 RETURNING name")
            .bind(id)
            .bind(user_id)
            .fetch_optional(connection)
            .await?,
    )
}

/// Deletes all of a person's keys. True when there was one.
pub async fn delete_of(connection: &mut PgConnection, user_id: Uuid) -> Result<bool, DbError> {
    let done = sqlx::query("DELETE FROM ssh_keys WHERE user_id = $1")
        .bind(user_id)
        .execute(connection)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// A key that a sign-in names, and the server it names.
pub struct Login {
    pub id: Uuid,
    pub name: String,
    pub server_id: Uuid,
    pub user: User,
}

/// The key of `username` with this public key, and the server among those of `node_id` that the
/// last 12 hex digits of its ID name. As in [`crate::sftp::find_login`], `is_admin` is false for
/// an admin who must use two-factor and does not.
pub async fn find_login(
    pool: &PgPool,
    node_id: Uuid,
    username: &str,
    server_suffix: &str,
    public_key: &[u8],
) -> Result<Option<Login>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT k.id AS key_id, k.name, s.id AS server_id, u.id AS user_id, \
                u.username, u.email, u.is_admin AND ",
        two_factor_allows_admin!(),
        " AS is_admin, u.created_at AS user_created_at, ",
        avatar_hash!(),
        " FROM users u \
         JOIN ssh_keys k ON k.user_id = u.id \
         JOIN servers s ON s.node_id = $2 AND right(s.id::text, 12) = lower($3) \
         WHERE lower(u.username) = lower($1) AND k.public_key = $4 \
         ORDER BY s.id LIMIT 1"
    ))
    .bind(username)
    .bind(node_id)
    .bind(server_suffix)
    .bind(public_key)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(Login {
            id: row.try_get("key_id")?,
            name: row.try_get("name")?,
            server_id: row.try_get("server_id")?,
            user: user_from_row(&row)?,
        })
    })
    .transpose()
}

/// Notes a sign-in. False when the key is gone by now.
pub async fn used(pool: &PgPool, id: Uuid, note: &Note) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("UPDATE ssh_keys SET last_used_at = now() WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}
