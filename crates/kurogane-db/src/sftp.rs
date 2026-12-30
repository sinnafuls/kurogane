//! SFTP passwords: one per person and server, stored as a hash.

use kurogane_core::User;
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::Note,
    sessions,
    users::{self, user_from_row},
};

/// What became of a password that was to be stored.
pub enum Stored {
    Done,
    /// The session that asked for it was ended, or may do nothing but set two-factor up.
    SessionGone,
    /// The person has no part in the server any more.
    NotTheirs,
}

/// Stores a new password, replacing the one before. `id` is new each time, so that sessions
/// opened with the old one end.
///
/// Locks the account, then the server. Whoever shuts a person out holds the account while ending
/// their sessions, so nothing is stored after that. A change of members holds the server and only
/// shares the account's key, which this lock allows, so the two cannot wait for each other.
pub async fn set_password(
    pool: &PgPool,
    id: Uuid,
    server_id: Uuid,
    user_id: Uuid,
    session_id: Uuid,
    password_hash: &str,
    note: &Note,
) -> Result<Stored, DbError> {
    let mut tx = pool.begin().await?;
    users::lock(&mut tx, user_id).await?;
    if !sessions::usable(&mut tx, session_id).await? {
        return Ok(Stored::SessionGone);
    }
    // Waits for a change to the members, which may be taking this person off.
    sqlx::query("SELECT 1 FROM servers WHERE id = $1 FOR SHARE")
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    let belongs: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM users u, servers s WHERE u.id = $2 AND s.id = $1 \
         AND (u.is_admin OR s.owner_id = u.id OR EXISTS (SELECT 1 FROM server_members m \
         WHERE m.server_id = s.id AND m.user_id = u.id)))",
    )
    .bind(server_id)
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;
    if !belongs {
        return Ok(Stored::NotTheirs);
    }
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
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Stored::Done)
}

/// Nothing is recorded when there was none.
pub async fn delete_password(
    pool: &PgPool,
    server_id: Uuid,
    user_id: Uuid,
    note: &Note,
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("DELETE FROM sftp_credentials WHERE server_id = $1 AND user_id = $2")
        .bind(server_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() > 0 {
        note.store(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Deletes a person's passwords for every server. True when there was one.
pub async fn delete_passwords_of(
    connection: &mut sqlx::PgConnection,
    user_id: Uuid,
) -> Result<bool, DbError> {
    let done = sqlx::query("DELETE FROM sftp_credentials WHERE user_id = $1")
        .bind(user_id)
        .execute(connection)
        .await?;
    Ok(done.rows_affected() > 0)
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

/// In what is returned here and by [`session_user`], `is_admin` is false for an admin who must
/// use two-factor and does not.
///
/// The credential that `username` and the last 12 hex digits of a server's ID name, among the
/// servers of `node_id` only.
pub async fn find_login(
    pool: &PgPool,
    node_id: Uuid,
    username: &str,
    server_suffix: &str,
) -> Result<Option<Credential>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT c.id AS credential_id, c.server_id, c.password_hash, u.id AS user_id, \
                u.username, u.email, u.is_admin AND ",
        two_factor_allows_admin!(),
        " AS is_admin, u.created_at AS user_created_at, ",
        avatar_hash!(),
        " FROM users u \
         JOIN sftp_credentials c ON c.user_id = u.id \
         JOIN servers s ON s.id = c.server_id \
         WHERE lower(u.username) = lower($1) AND s.node_id = $2 \
           AND right(s.id::text, 12) = lower($3) \
         ORDER BY s.id LIMIT 1"
    ))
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

/// Whose the credential is, if it is still the one for that server on that node. It is an SFTP
/// password for the server or one of the person's SSH keys.
pub async fn session_user(
    pool: &PgPool,
    node_id: Uuid,
    credential_id: Uuid,
    server_id: Uuid,
) -> Result<Option<User>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT u.id AS user_id, u.username, u.email, u.is_admin AND ",
        two_factor_allows_admin!(),
        " AS is_admin, u.created_at AS user_created_at, ",
        avatar_hash!(),
        " FROM users u \
         JOIN servers s ON s.id = $2 AND s.node_id = $3 \
         WHERE u.id IN (SELECT c.user_id FROM sftp_credentials c \
                        WHERE c.id = $1 AND c.server_id = $2 \
                        UNION ALL SELECT k.user_id FROM ssh_keys k WHERE k.id = $1)"
    ))
    .bind(credential_id)
    .bind(server_id)
    .bind(node_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(user_from_row).transpose()?)
}

/// Notes a sign-in. False when the password is gone by now.
pub async fn used(pool: &PgPool, credential_id: Uuid, note: &Note) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("UPDATE sftp_credentials SET last_used_at = now() WHERE id = $1")
        .bind(credential_id)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}
