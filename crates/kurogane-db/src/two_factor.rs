//! Two-factor sign-in. Secrets arrive and leave encrypted, and recovery codes hashed.

use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool};

/// Begins a setup, which replaces one begun before.
pub async fn set_pending(
    connection: &mut PgConnection,
    user_id: Uuid,
    secret: &[u8],
    now: OffsetDateTime,
) -> Result<(), DbError> {
    sqlx::query("UPDATE users SET totp_pending_secret = $2, totp_pending_at = $3 WHERE id = $1")
        .bind(user_id)
        .bind(secret)
        .bind(now)
        .execute(connection)
        .await?;
    Ok(())
}

/// Turns two-factor on with the secret of the setup, spending the step of the code that
/// confirmed it. False when that step was used before.
pub async fn enable(
    connection: &mut PgConnection,
    user_id: Uuid,
    pending: &[u8],
    step: i64,
) -> Result<bool, DbError> {
    let done = sqlx::query(
        "UPDATE users SET totp_secret = totp_pending_secret, totp_pending_secret = NULL, \
                          totp_pending_at = NULL, totp_last_step = $3 \
         WHERE id = $1 AND totp_pending_secret = $2 AND totp_last_step < $3",
    )
    .bind(user_id)
    .bind(pending)
    .bind(step)
    .execute(connection)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Accepts a step once: false when it or a later one was accepted before, or when the account
/// no longer has this secret.
pub async fn accept_step(
    connection: &mut PgConnection,
    user_id: Uuid,
    secret: &[u8],
    step: i64,
) -> Result<bool, DbError> {
    let done = sqlx::query(
        "UPDATE users SET totp_last_step = $3 \
         WHERE id = $1 AND totp_secret = $2 AND totp_last_step < $3",
    )
    .bind(user_id)
    .bind(secret)
    .bind(step)
    .execute(connection)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Spends a recovery code. False when the account has no such code.
pub async fn use_recovery_code(
    connection: &mut PgConnection,
    user_id: Uuid,
    code_hash: &[u8],
) -> Result<bool, DbError> {
    let done = sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1 AND code_hash = $2")
        .bind(user_id)
        .bind(code_hash)
        .execute(connection)
        .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn replace_recovery_codes(
    connection: &mut PgConnection,
    user_id: Uuid,
    code_hashes: &[Vec<u8>],
) -> Result<(), DbError> {
    sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *connection)
        .await?;
    sqlx::query(
        "INSERT INTO recovery_codes (user_id, code_hash) SELECT $1, * FROM unnest($2::bytea[])",
    )
    .bind(user_id)
    .bind(code_hashes)
    .execute(connection)
    .await?;
    Ok(())
}

pub async fn recovery_codes_left(pool: &PgPool, user_id: Uuid) -> Result<i64, DbError> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM recovery_codes WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(pool)
            .await?,
    )
}

/// Turns two-factor off for one account, with its recovery codes and any setup under way.
pub async fn remove(connection: &mut PgConnection, user_id: Uuid) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE users SET totp_secret = NULL, totp_pending_secret = NULL, totp_pending_at = NULL \
         WHERE id = $1",
    )
    .bind(user_id)
    .execute(&mut *connection)
    .await?;
    sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1")
        .bind(user_id)
        .execute(connection)
        .await?;
    Ok(())
}

/// The accounts that have two-factor on or a setup under way, locked, as ID and username.
pub async fn lock_accounts_with_secrets(
    connection: &mut PgConnection,
) -> Result<Vec<(Uuid, String)>, DbError> {
    Ok(sqlx::query_as(
        "SELECT id, username FROM users \
         WHERE totp_secret IS NOT NULL OR totp_pending_secret IS NOT NULL \
         ORDER BY id FOR NO KEY UPDATE",
    )
    .fetch_all(connection)
    .await?)
}

/// One encrypted secret of each kind, to check that the key still opens them: after a partial
/// recovery they may not all be of one key.
pub async fn any_secret(pool: &PgPool) -> Result<Vec<Stored>, DbError> {
    let rows: Vec<(bool, Uuid, Vec<u8>)> = sqlx::query_as(
        "(SELECT true, id, coalesce(totp_secret, totp_pending_secret) FROM users \
          WHERE totp_secret IS NOT NULL OR totp_pending_secret IS NOT NULL \
          ORDER BY totp_secret IS NULL, id LIMIT 1) \
         UNION ALL \
         (SELECT false, id, secret_key FROM backup_storages WHERE secret_key IS NOT NULL \
          ORDER BY id LIMIT 1) \
         UNION ALL \
         (SELECT false, id, password FROM database_hosts WHERE password IS NOT NULL \
          ORDER BY id LIMIT 1) \
         UNION ALL \
         (SELECT false, id, password FROM databases WHERE password IS NOT NULL \
          ORDER BY id LIMIT 1) \
         UNION ALL \
         (SELECT false, id, token FROM dns_credentials WHERE token IS NOT NULL \
          ORDER BY id LIMIT 1) \
         UNION ALL \
         (SELECT false, id, password FROM email_settings WHERE password IS NOT NULL) \
         UNION ALL \
         (SELECT false, id, key FROM integrations WHERE key IS NOT NULL ORDER BY id LIMIT 1) \
         UNION ALL \
         (SELECT false, id, coalesce(address, secret) FROM notification_targets \
          WHERE address IS NOT NULL OR secret IS NOT NULL ORDER BY id LIMIT 1) \
         UNION ALL \
         (SELECT false, id, coalesce(address, secret) FROM schedule_tasks \
          WHERE address IS NOT NULL OR secret IS NOT NULL ORDER BY id LIMIT 1) \
         UNION ALL \
         (SELECT false, id, coalesce(private_key, hook_secret) FROM git_links \
          WHERE private_key IS NOT NULL OR hook_secret IS NOT NULL ORDER BY id LIMIT 1)",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(two_factor, owner, sealed)| Stored {
            two_factor,
            owner,
            sealed,
        })
        .collect())
}

/// An encrypted secret of the database.
pub struct Stored {
    /// Whether it belongs to two-factor sign-in, which is recovered by a command of its own.
    pub two_factor: bool,
    /// The ID that it is bound to.
    pub owner: Uuid,
    pub sealed: Vec<u8>,
}
