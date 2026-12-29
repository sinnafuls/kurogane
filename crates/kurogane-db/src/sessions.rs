//! Browser sessions. Only the SHA-256 of a session token ever reaches this module.

use kurogane_core::User;
use sqlx::Row;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{DbError, PgPool, users::user_from_row};

pub struct Session {
    pub id: Uuid,
    pub user: User,
    pub created_at: OffsetDateTime,
    pub last_seen_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
    pub two_factor_setup_required: bool,
}

pub struct NewSession<'a> {
    pub id: Uuid,
    pub user_id: Uuid,
    pub token_hash: &'a [u8],
    pub now: OffsetDateTime,
    pub expires_at: OffsetDateTime,
    pub last_ip: &'a str,
    pub user_agent: &'a str,
}

/// What is recorded each time a session is used.
pub struct SessionUse<'a> {
    pub last_seen_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
    pub last_ip: &'a str,
    pub user_agent: &'a str,
}

/// Stores a session and, in the same transaction, ends the ones it replaces.
pub async fn create(
    pool: &PgPool,
    session: &NewSession<'_>,
    replaced: &[Vec<u8>],
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM sessions WHERE token_hash = ANY($1)")
        .bind(replaced)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO sessions \
             (id, user_id, token_hash, created_at, last_seen_at, expires_at, last_ip, user_agent) \
         VALUES ($1, $2, $3, $4, $4, $5, $6, $7)",
    )
    .bind(session.id)
    .bind(session.user_id)
    .bind(session.token_hash)
    .bind(session.now)
    .bind(session.expires_at)
    .bind(session.last_ip)
    .bind(session.user_agent)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The session with this token hash, unless it has expired.
pub async fn find(
    pool: &PgPool,
    token_hash: &[u8],
    now: OffsetDateTime,
) -> Result<Option<Session>, DbError> {
    let row = sqlx::query(
        "SELECT s.id, s.created_at, s.last_seen_at, s.expires_at, s.two_factor_setup_required, \
                u.id AS user_id, \
                u.username, u.email, u.is_admin, u.created_at AS user_created_at \
         FROM sessions s JOIN users u ON u.id = s.user_id \
         WHERE s.token_hash = $1 AND s.expires_at > $2",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(Session {
            id: row.try_get("id")?,
            user: user_from_row(&row)?,
            created_at: row.try_get("created_at")?,
            last_seen_at: row.try_get("last_seen_at")?,
            expires_at: row.try_get("expires_at")?,
            two_factor_setup_required: row.try_get("two_factor_setup_required")?,
        })
    })
    .transpose()
}

/// The user of a session that is still good. Unlike a request, this does not count as
/// using the session, so watching a console cannot keep one alive for ever.
pub async fn user_of(
    pool: &PgPool,
    session_id: Uuid,
    idle_limit: Duration,
    absolute_limit: Duration,
) -> Result<Option<User>, DbError> {
    let now = OffsetDateTime::now_utc();
    let row = sqlx::query(
        "SELECT u.id AS user_id, u.username, u.email, u.is_admin, \
                u.created_at AS user_created_at \
         FROM sessions s JOIN users u ON u.id = s.user_id \
         WHERE s.id = $1 AND s.expires_at > $2 AND s.last_seen_at > $3 AND s.created_at > $4",
    )
    .bind(session_id)
    .bind(now)
    .bind(now - idle_limit)
    .bind(now - absolute_limit)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(user_from_row).transpose()?)
}

pub async fn record_use(pool: &PgPool, id: Uuid, used: &SessionUse<'_>) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE sessions SET last_seen_at = $2, expires_at = $3, last_ip = $4, user_agent = $5 \
         WHERE id = $1",
    )
    .bind(id)
    .bind(used.last_seen_at)
    .bind(used.expires_at)
    .bind(used.last_ip)
    .bind(used.user_agent)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete(pool: &PgPool, token_hashes: &[Vec<u8>]) -> Result<(), DbError> {
    sqlx::query("DELETE FROM sessions WHERE token_hash = ANY($1)")
        .bind(token_hashes)
        .execute(pool)
        .await?;
    Ok(())
}

/// Removes expired sessions and says how many there were.
pub async fn delete_expired(pool: &PgPool, now: OffsetDateTime) -> Result<u64, DbError> {
    Ok(sqlx::query("DELETE FROM sessions WHERE expires_at <= $1")
        .bind(now)
        .execute(pool)
        .await?
        .rows_affected())
}

#[cfg(test)]
mod tests {
    use time::{Duration, OffsetDateTime};
    use uuid::Uuid;

    use super::{NewSession, create, delete_expired, find};
    use crate::{PgPool, users};

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn expired_sessions_are_absent_and_deleted(pool: PgPool) {
        let user_id = Uuid::now_v7();
        users::create(
            &pool,
            &users::NewUser {
                id: user_id,
                username: "alice",
                email: "alice@example.com",
                password_hash: "hash",
                is_admin: false,
            },
        )
        .await
        .expect("user");
        let now = OffsetDateTime::now_utc();
        for (hash, lifetime) in [([1; 32], 1), ([2; 32], -1)] {
            let session = NewSession {
                id: Uuid::now_v7(),
                user_id,
                token_hash: &hash,
                now,
                expires_at: now + Duration::hours(lifetime),
                last_ip: "127.0.0.1",
                user_agent: "",
            };
            create(&pool, &session, &[]).await.expect("session");
        }
        assert!(find(&pool, &[1; 32], now).await.expect("query").is_some());
        assert!(find(&pool, &[2; 32], now).await.expect("query").is_none());
        assert_eq!(delete_expired(&pool, now).await.expect("delete"), 1);
        assert!(find(&pool, &[1; 32], now).await.expect("query").is_some());
    }
}
