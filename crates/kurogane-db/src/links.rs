//! Invites, password resets and links that confirm an address. Only the SHA-256 of a link's token ever reaches this module,
//! and a link that was used is deleted, so it cannot be used twice.

use kurogane_core::account::Invite;
use sqlx::{PgConnection, Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool};

fn invite_from_row(row: &PgRow) -> Result<Invite, sqlx::Error> {
    Ok(Invite {
        id: row.try_get("id")?,
        email: row.try_get("email")?,
        is_admin: row.try_get("is_admin")?,
        created_at: row.try_get("created_at")?,
        expires_at: row.try_get("expires_at")?,
    })
}

/// Stores an invite, replacing one for the same address. `by_email` says that the link goes out
/// by email only, so whoever uses it reads mail at the address.
pub async fn put_invite(
    connection: &mut PgConnection,
    invite: &Invite,
    token_hash: &[u8],
    created_by: Uuid,
    by_email: bool,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO invites \
             (id, email, is_admin, token_hash, created_by, created_at, expires_at, by_email) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (lower(email)) DO UPDATE \
         SET id = excluded.id, email = excluded.email, is_admin = excluded.is_admin, \
             token_hash = excluded.token_hash, created_by = excluded.created_by, \
             created_at = excluded.created_at, expires_at = excluded.expires_at, \
             by_email = excluded.by_email",
    )
    .bind(invite.id)
    .bind(&invite.email)
    .bind(invite.is_admin)
    .bind(token_hash)
    .bind(created_by)
    .bind(invite.created_at)
    .bind(invite.expires_at)
    .bind(by_email)
    .execute(connection)
    .await?;
    Ok(())
}

/// The invites that still work, newest first.
pub async fn invites(pool: &PgPool, now: OffsetDateTime) -> Result<Vec<Invite>, DbError> {
    let rows = sqlx::query(
        "SELECT id, email, is_admin, created_at, expires_at FROM invites \
         WHERE expires_at > $1 ORDER BY id DESC",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(invite_from_row).collect::<Result<_, _>>()?)
}

pub async fn find_invite(
    pool: &PgPool,
    token_hash: &[u8],
    now: OffsetDateTime,
) -> Result<Option<Invite>, DbError> {
    let row = sqlx::query(
        "SELECT id, email, is_admin, created_at, expires_at FROM invites \
         WHERE token_hash = $1 AND expires_at > $2",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(invite_from_row).transpose()?)
}

/// Spends the invite with this token, and says whether its link went out by email.
pub async fn take_invite(
    connection: &mut PgConnection,
    token_hash: &[u8],
    now: OffsetDateTime,
) -> Result<Option<(Invite, bool)>, DbError> {
    let row = sqlx::query(
        "DELETE FROM invites WHERE token_hash = $1 AND expires_at > $2 \
         RETURNING id, email, is_admin, created_at, expires_at, by_email",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_optional(connection)
    .await?;
    Ok(row
        .map(|row| Ok::<_, sqlx::Error>((invite_from_row(&row)?, row.try_get("by_email")?)))
        .transpose()?)
}

/// Withdraws an invite that still works, and says which address it was for.
pub async fn delete_invite(
    connection: &mut PgConnection,
    id: Uuid,
    now: OffsetDateTime,
) -> Result<Option<String>, DbError> {
    Ok(
        sqlx::query_scalar("DELETE FROM invites WHERE id = $1 AND expires_at > $2 RETURNING email")
            .bind(id)
            .bind(now)
            .fetch_optional(connection)
            .await?,
    )
}

/// Stores a password reset, which voids an earlier one. One that is not made by an admin leaves
/// an admin's alone, as anyone may ask for it.
pub async fn put_reset(
    connection: &mut PgConnection,
    user_id: Uuid,
    token_hash: &[u8],
    expires_at: OffsetDateTime,
    by_admin: bool,
) -> Result<(), DbError> {
    if by_admin {
        delete_resets(connection, user_id).await?;
    }
    sqlx::query(
        "INSERT INTO password_resets (user_id, token_hash, expires_at, by_admin) \
         VALUES ($1, $2, $3, $4) ON CONFLICT (user_id, by_admin) DO UPDATE \
         SET token_hash = excluded.token_hash, created_at = now(), expires_at = excluded.expires_at",
    )
    .bind(user_id)
    .bind(token_hash)
    .bind(expires_at)
    .bind(by_admin)
    .execute(connection)
    .await?;
    Ok(())
}

/// Voids a person's reset links, if there are any.
pub async fn delete_resets(connection: &mut PgConnection, user_id: Uuid) -> Result<(), DbError> {
    sqlx::query("DELETE FROM password_resets WHERE user_id = $1")
        .bind(user_id)
        .execute(connection)
        .await?;
    Ok(())
}

/// Whose password the link resets, by ID and username, and until when.
pub async fn find_reset(
    pool: &PgPool,
    token_hash: &[u8],
    now: OffsetDateTime,
) -> Result<Option<(Uuid, String, OffsetDateTime)>, DbError> {
    Ok(sqlx::query_as(
        "SELECT u.id, u.username, r.expires_at FROM password_resets r JOIN users u ON u.id = r.user_id \
         WHERE r.token_hash = $1 AND r.expires_at > $2",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_optional(pool)
    .await?)
}

/// Spends the reset with this token, and says whose it was. Lock the account first, as whoever
/// else changes a reset does.
pub async fn take_reset(
    connection: &mut PgConnection,
    token_hash: &[u8],
    now: OffsetDateTime,
) -> Result<Option<Uuid>, DbError> {
    Ok(sqlx::query_scalar(
        "DELETE FROM password_resets WHERE token_hash = $1 AND expires_at > $2 RETURNING user_id",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_optional(connection)
    .await?)
}

/// Stores a link that confirms `email` for the account, which voids an earlier one.
pub async fn put_confirmation(
    connection: &mut PgConnection,
    user_id: Uuid,
    email: &str,
    token_hash: &[u8],
    expires_at: OffsetDateTime,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO email_confirmations (user_id, email, token_hash, expires_at) \
         VALUES ($1, $2, $3, $4) ON CONFLICT (user_id) DO UPDATE \
         SET email = excluded.email, token_hash = excluded.token_hash, created_at = now(), \
             expires_at = excluded.expires_at",
    )
    .bind(user_id)
    .bind(email)
    .bind(token_hash)
    .bind(expires_at)
    .execute(connection)
    .await?;
    Ok(())
}

/// Voids a person's link that confirms an address, if there is one.
pub async fn delete_confirmation(
    connection: &mut PgConnection,
    user_id: Uuid,
) -> Result<(), DbError> {
    sqlx::query("DELETE FROM email_confirmations WHERE user_id = $1")
        .bind(user_id)
        .execute(connection)
        .await?;
    Ok(())
}

/// The new address that waits for its link. A link for the address the account has is not one.
pub async fn pending_email(
    pool: &PgPool,
    user_id: Uuid,
    now: OffsetDateTime,
) -> Result<Option<String>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT c.email FROM email_confirmations c JOIN users u ON u.id = c.user_id \
         WHERE c.user_id = $1 AND c.expires_at > $2 AND c.email <> u.email",
    )
    .bind(user_id)
    .bind(now)
    .fetch_optional(pool)
    .await?)
}

/// Whose address the link confirms, by ID and username, which address, and until when.
pub async fn find_confirmation(
    pool: &PgPool,
    token_hash: &[u8],
    now: OffsetDateTime,
) -> Result<Option<(Uuid, String, String, OffsetDateTime)>, DbError> {
    Ok(sqlx::query_as(
        "SELECT u.id, u.username, c.email, c.expires_at \
         FROM email_confirmations c JOIN users u ON u.id = c.user_id \
         WHERE c.token_hash = $1 AND c.expires_at > $2",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_optional(pool)
    .await?)
}

/// Spends the link with this token, and says which address it confirms. Lock the account first.
pub async fn take_confirmation(
    connection: &mut PgConnection,
    token_hash: &[u8],
    now: OffsetDateTime,
) -> Result<Option<String>, DbError> {
    Ok(sqlx::query_scalar(
        "DELETE FROM email_confirmations WHERE token_hash = $1 AND expires_at > $2 \
         RETURNING email",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_optional(connection)
    .await?)
}
