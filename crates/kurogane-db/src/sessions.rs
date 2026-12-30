//! Browser sessions. Only the SHA-256 of a session token ever reaches this module.

use kurogane_core::{User, account};
use sqlx::{PgConnection, Row};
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
    insert(&mut tx, session, replaced, false).await?;
    tx.commit().await?;
    Ok(())
}

/// As [`create`], in a transaction of the caller's. With `two_factor_setup_required` the
/// session can do nothing but set two-factor up.
pub async fn insert(
    connection: &mut PgConnection,
    session: &NewSession<'_>,
    replaced: &[Vec<u8>],
    two_factor_setup_required: bool,
) -> Result<(), DbError> {
    sqlx::query("DELETE FROM sessions WHERE token_hash = ANY($1)")
        .bind(replaced)
        .execute(&mut *connection)
        .await?;
    sqlx::query(
        "INSERT INTO sessions \
             (id, user_id, token_hash, created_at, last_seen_at, expires_at, last_ip, user_agent, \
              two_factor_setup_required) \
         VALUES ($1, $2, $3, $4, $4, $5, $6, $7, $8)",
    )
    .bind(session.id)
    .bind(session.user_id)
    .bind(session.token_hash)
    .bind(session.now)
    .bind(session.expires_at)
    .bind(session.last_ip)
    .bind(session.user_agent)
    .bind(two_factor_setup_required)
    .execute(connection)
    .await?;
    Ok(())
}

/// The session with this token hash, unless it has expired.
pub async fn find(
    pool: &PgPool,
    token_hash: &[u8],
    now: OffsetDateTime,
) -> Result<Option<Session>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT s.id, s.created_at, s.last_seen_at, s.expires_at, s.two_factor_setup_required, \
                u.id AS user_id, \
                u.username, u.email, u.is_admin, u.created_at AS user_created_at, ",
        avatar_hash!(),
        " FROM sessions s JOIN users u ON u.id = s.user_id \
         WHERE s.token_hash = $1 AND s.expires_at > $2"
    ))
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

/// The user of a session that is still good and may do things. Unlike a request, this does not count as
/// using the session, so watching a console cannot keep one alive for ever.
pub async fn user_of(
    pool: &PgPool,
    session_id: Uuid,
    idle_limit: Duration,
    absolute_limit: Duration,
) -> Result<Option<User>, DbError> {
    let now = OffsetDateTime::now_utc();
    let row = sqlx::query(concat!(
        "SELECT u.id AS user_id, u.username, u.email, u.is_admin, \
                u.created_at AS user_created_at, ",
        avatar_hash!(),
        " FROM sessions s JOIN users u ON u.id = s.user_id \
         WHERE s.id = $1 AND s.expires_at > $2 AND s.last_seen_at > $3 AND s.created_at > $4 \
           AND NOT s.two_factor_setup_required"
    ))
    .bind(session_id)
    .bind(now)
    .bind(now - idle_limit)
    .bind(now - absolute_limit)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(user_from_row).transpose()?)
}

/// Says whether every open session of a person has to set two-factor up before anything else.
pub async fn set_two_factor_setup_required(
    connection: &mut PgConnection,
    user_id: Uuid,
    required: bool,
) -> Result<(), DbError> {
    sqlx::query("UPDATE sessions SET two_factor_setup_required = $2 WHERE user_id = $1")
        .bind(user_id)
        .bind(required)
        .execute(connection)
        .await?;
    Ok(())
}

/// Whether the session has not been ended and may do more than set two-factor up. Asked while
/// the account is locked, before making something that would outlast the session.
pub async fn usable(connection: &mut PgConnection, id: Uuid) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sessions WHERE id = $1 AND NOT two_factor_setup_required)",
    )
    .bind(id)
    .fetch_one(connection)
    .await?)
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

/// Ends the sessions with these tokens, and says whose they were, as ID and username.
pub async fn delete(
    connection: &mut PgConnection,
    token_hashes: &[Vec<u8>],
) -> Result<Vec<(Uuid, String)>, DbError> {
    Ok(sqlx::query_as(
        "DELETE FROM sessions s USING users u \
         WHERE s.token_hash = ANY($1) AND u.id = s.user_id RETURNING u.id, u.username",
    )
    .bind(token_hashes)
    .fetch_all(connection)
    .await?)
}

/// A person's sessions that have not expired, latest used first.
pub async fn list(
    pool: &PgPool,
    user_id: Uuid,
    current: Uuid,
    now: OffsetDateTime,
) -> Result<Vec<account::Session>, DbError> {
    let rows = sqlx::query(
        "SELECT id, last_ip, user_agent, created_at, last_seen_at FROM sessions \
         WHERE user_id = $1 AND expires_at > $2 ORDER BY last_seen_at DESC, id DESC",
    )
    .bind(user_id)
    .bind(now)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let id = row.try_get("id")?;
            Ok(account::Session {
                id,
                current: id == current,
                ip: row.try_get("last_ip")?,
                user_agent: row.try_get("user_agent")?,
                created_at: row.try_get("created_at")?,
                last_seen_at: row.try_get("last_seen_at")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

/// Ends one session of a person. False when they have no such session.
pub async fn delete_one(
    connection: &mut PgConnection,
    user_id: Uuid,
    id: Uuid,
) -> Result<bool, DbError> {
    let done = sqlx::query("DELETE FROM sessions WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(connection)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// Ends every session of a person, but the one in `keep`. True when one that had not expired
/// was among them.
pub async fn delete_of(
    connection: &mut PgConnection,
    user_id: Uuid,
    keep: Option<Uuid>,
) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar(
        "WITH gone AS (DELETE FROM sessions \
                       WHERE user_id = $1 AND ($2::uuid IS NULL OR id <> $2) \
                       RETURNING expires_at) \
         SELECT EXISTS (SELECT 1 FROM gone WHERE expires_at > now())",
    )
    .bind(user_id)
    .bind(keep)
    .fetch_one(connection)
    .await?)
}

/// Once two-factor is set up in the session `current`, it may do everything. Other sessions that
/// still had to set it up were opened with the password alone, so they end.
pub async fn finish_two_factor_setup(
    connection: &mut PgConnection,
    user_id: Uuid,
    current: Uuid,
) -> Result<(), DbError> {
    sqlx::query(
        "DELETE FROM sessions WHERE user_id = $1 AND id <> $2 AND two_factor_setup_required",
    )
    .bind(user_id)
    .bind(current)
    .execute(&mut *connection)
    .await?;
    sqlx::query("UPDATE sessions SET two_factor_setup_required = false WHERE id = $1")
        .bind(current)
        .execute(connection)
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
