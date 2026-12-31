use kurogane_core::{User, account::UserEntry, avatar_path};
use sqlx::{PgConnection, PgExecutor, Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool};

/// A user together with what is needed to check their password.
pub struct Credentials {
    pub user: User,
    pub password_hash: String,
}

pub struct NewUser<'a> {
    pub id: Uuid,
    pub username: &'a str,
    pub email: &'a str,
    pub password_hash: &'a str,
    pub is_admin: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum CreateUserError {
    #[error("that username is already taken")]
    UsernameTaken,
    #[error("that email address is already in use")]
    EmailTaken,
    #[error(transparent)]
    Db(#[from] DbError),
}

pub(crate) fn user_from_row(row: &PgRow) -> Result<User, sqlx::Error> {
    let id = row.try_get("user_id")?;
    Ok(User {
        id,
        avatar: avatar_path(id, row.try_get("avatar_hash")?),
        username: row.try_get("username")?,
        email: row.try_get("email")?,
        is_admin: row.try_get("is_admin")?,
        created_at: row.try_get("user_created_at")?,
    })
}

/// Lower-cases a name the way the unique indexes and [`find_by_login`] do, which is not
/// quite what Rust does outside ASCII.
pub async fn fold_case(pool: &PgPool, name: &str) -> Result<String, DbError> {
    Ok(sqlx::query_scalar("SELECT lower($1)")
        .bind(name)
        .fetch_one(pool)
        .await?)
}

/// Finds a user by username or email address, without regard to case.
pub async fn find_by_login(pool: &PgPool, login: &str) -> Result<Option<Credentials>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT id AS user_id, username, email, is_admin, created_at AS user_created_at, \
                password_hash, ",
        avatar_hash!(),
        " FROM users u WHERE lower(username) = lower($1) OR lower(email) = lower($1)"
    ))
    .bind(login)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(Credentials {
            user: user_from_row(&row)?,
            password_hash: row.try_get("password_hash")?,
        })
    })
    .transpose()
}

pub async fn find(pool: &PgPool, id: Uuid) -> Result<Option<User>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT id AS user_id, username, email, is_admin, created_at AS user_created_at, ",
        avatar_hash!(),
        " FROM users u WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(user_from_row).transpose()?)
}

/// The hash of an account's own password.
pub async fn password_hash(pool: &PgPool, id: Uuid) -> Result<Option<String>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?,
    )
}

pub async fn create(pool: &PgPool, user: &NewUser<'_>) -> Result<(), CreateUserError> {
    insert(pool, user).await
}

/// As [`create`], in a transaction of the caller's.
pub async fn insert(
    executor: impl PgExecutor<'_>,
    user: &NewUser<'_>,
) -> Result<(), CreateUserError> {
    sqlx::query(
        "INSERT INTO users (id, username, email, password_hash, is_admin) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(user.id)
    .bind(user.username)
    .bind(user.email)
    .bind(user.password_hash)
    .bind(user.is_admin)
    .execute(executor)
    .await
    .map_err(
        |error| match error.as_database_error().and_then(|e| e.constraint()) {
            Some("users_username_key") => CreateUserError::UsernameTaken,
            Some("users_email_key") => CreateUserError::EmailTaken,
            _ => CreateUserError::Db(error.into()),
        },
    )?;
    Ok(())
}

/// An account as it is while its row is locked.
pub struct Locked {
    pub user: User,
    pub password_hash: String,
    /// Encrypted. Set while two-factor is on.
    pub totp_secret: Option<Vec<u8>>,
    /// The secret of a setup under way, encrypted, and when it began.
    pub pending: Option<(Vec<u8>, OffsetDateTime)>,
    pub email_confirmed: bool,
}

/// Locks an account against other changes until the transaction ends.
pub async fn lock(connection: &mut PgConnection, id: Uuid) -> Result<Option<Locked>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT id AS user_id, username, email, is_admin, created_at AS user_created_at, \
                password_hash, totp_secret, totp_pending_secret, totp_pending_at, \
                email_confirmed_at IS NOT NULL AS email_confirmed, ",
        avatar_hash!(),
        " FROM users u WHERE id = $1 FOR NO KEY UPDATE"
    ))
    .bind(id)
    .fetch_optional(connection)
    .await?;
    row.map(|row| {
        let secret: Option<Vec<u8>> = row.try_get("totp_pending_secret")?;
        let since: Option<OffsetDateTime> = row.try_get("totp_pending_at")?;
        Ok(Locked {
            user: user_from_row(&row)?,
            password_hash: row.try_get("password_hash")?,
            totp_secret: row.try_get("totp_secret")?,
            pending: secret.zip(since),
            email_confirmed: row.try_get("email_confirmed")?,
        })
    })
    .transpose()
}

/// Locks every admin, always in the same order, and says who they are. Whoever takes an
/// admin away does this first, so that two at once cannot leave none.
pub async fn lock_admins(connection: &mut PgConnection) -> Result<Vec<Uuid>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT id FROM users WHERE is_admin ORDER BY id FOR NO KEY UPDATE")
            .fetch_all(connection)
            .await?,
    )
}

/// When the password was last set, whether two-factor is on, and whether the address is
/// confirmed.
pub async fn security(
    pool: &PgPool,
    id: Uuid,
) -> Result<Option<(OffsetDateTime, bool, bool)>, DbError> {
    Ok(sqlx::query_as(
        "SELECT password_changed_at, totp_secret IS NOT NULL, email_confirmed_at IS NOT NULL \
         FROM users WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn set_password(
    connection: &mut PgConnection,
    id: Uuid,
    password_hash: &str,
    now: OffsetDateTime,
) -> Result<(), DbError> {
    sqlx::query("UPDATE users SET password_hash = $2, password_changed_at = $3 WHERE id = $1")
        .bind(id)
        .bind(password_hash)
        .bind(now)
        .execute(connection)
        .await?;
    Ok(())
}

/// Sets the address, and whether it is confirmed as of now. Lock the account first. The unique
/// index decides between two accounts that take one address at once.
pub async fn set_email(
    connection: &mut PgConnection,
    id: Uuid,
    email: &str,
    confirmed: bool,
) -> Result<(), CreateUserError> {
    sqlx::query(
        "UPDATE users SET email = $2, email_confirmed_at = CASE WHEN $3 THEN now() END \
         WHERE id = $1",
    )
    .bind(id)
    .bind(email)
    .bind(confirmed)
    .execute(connection)
    .await
    .map_err(
        |error| match error.as_database_error().and_then(|e| e.constraint()) {
            Some("users_email_key") => CreateUserError::EmailTaken,
            _ => CreateUserError::Db(error.into()),
        },
    )?;
    Ok(())
}

/// Notes that the account's address is its owner's.
pub async fn confirm_email(connection: &mut PgConnection, id: Uuid) -> Result<(), DbError> {
    sqlx::query("UPDATE users SET email_confirmed_at = now() WHERE id = $1")
        .bind(id)
        .execute(connection)
        .await?;
    Ok(())
}

/// Locks the account that has this address, in any letter case, and says which it is.
pub async fn lock_by_email(
    connection: &mut PgConnection,
    email: &str,
) -> Result<Option<Uuid>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT id FROM users WHERE lower(email) = lower($1) FOR NO KEY UPDATE")
            .bind(email)
            .fetch_optional(connection)
            .await?,
    )
}

pub async fn email_has_account(
    connection: &mut PgConnection,
    email: &str,
) -> Result<bool, DbError> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE lower(email) = lower($1))")
            .bind(email)
            .fetch_one(connection)
            .await?,
    )
}

/// The account with this address, in any letter case, and its username.
pub async fn by_email(
    connection: &mut PgConnection,
    email: &str,
) -> Result<Option<(Uuid, String)>, DbError> {
    Ok(
        sqlx::query_as("SELECT id, username FROM users WHERE lower(email) = lower($1)")
            .bind(email)
            .fetch_optional(connection)
            .await?,
    )
}

/// Whether they may act as an admin without a session that asks them to set two-factor up.
/// `None` when there is no such account.
pub async fn is_admin(connection: &mut PgConnection, id: Uuid) -> Result<Option<bool>, DbError> {
    Ok(sqlx::query_scalar(concat!(
        "SELECT u.is_admin AND ",
        two_factor_allows_admin!(),
        " FROM users u WHERE u.id = $1"
    ))
    .bind(id)
    .fetch_optional(connection)
    .await?)
}

pub async fn set_admin(
    connection: &mut PgConnection,
    id: Uuid,
    is_admin: bool,
) -> Result<(), DbError> {
    sqlx::query("UPDATE users SET is_admin = $2 WHERE id = $1")
        .bind(id)
        .bind(is_admin)
        .execute(&mut *connection)
        .await?;
    // An admin has no budget, and none comes back with the loss of that.
    if is_admin {
        sqlx::query("DELETE FROM budgets WHERE user_id = $1")
            .bind(id)
            .execute(connection)
            .await?;
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum DeleteUserError {
    #[error("that person still owns servers")]
    OwnsServers,
    #[error("that person still has backup storage")]
    HasStorage,
    #[error("that person still has Cloudflare tokens")]
    HasTokens,
    #[error(transparent)]
    Db(#[from] DbError),
}

/// Deletes an account with its sessions, keys, memberships and SFTP passwords.
pub async fn delete(connection: &mut PgConnection, id: Uuid) -> Result<(), DeleteUserError> {
    // The budget before the account, the order of who stores a server: that holds the budget and
    // then needs the account for the owner's key. The cascade would take them the other way round.
    sqlx::query("DELETE FROM budgets WHERE user_id = $1")
        .bind(id)
        .execute(&mut *connection)
        .await
        .map_err(|e| DeleteUserError::Db(e.into()))?;
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(id)
        .execute(connection)
        .await
        .map_err(|error| {
            // Only what they own holds an account back.
            match error.as_database_error() {
                Some(e) if e.constraint() == Some("backup_storages_owner_id_fkey") => {
                    DeleteUserError::HasStorage
                }
                Some(e) if e.constraint() == Some("dns_credentials_owner_id_fkey") => {
                    DeleteUserError::HasTokens
                }
                Some(e) if e.is_foreign_key_violation() => DeleteUserError::OwnsServers,
                _ => DeleteUserError::Db(error.into()),
            }
        })?;
    Ok(())
}

/// Which accounts a list shows.
#[derive(Default)]
pub struct Filter<'a> {
    pub id: Option<Uuid>,
    pub is_admin: Option<bool>,
    /// Part of a username or email address.
    pub text: Option<&'a str>,
    pub before: Option<Uuid>,
}

/// How many match, or `None` above `limit`.
pub async fn count(pool: &PgPool, filter: &Filter<'_>, limit: i64) -> Result<Option<i64>, DbError> {
    let found: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT 1 FROM users u \
         WHERE ($1::boolean IS NULL OR u.is_admin = $1) \
           AND ($2::text IS NULL OR position(lower($2) IN lower(u.username)) > 0 \
                OR position(lower($2) IN lower(u.email)) > 0) \
         LIMIT $3) found",
    )
    .bind(filter.is_admin)
    .bind(filter.text)
    .bind(limit + 1)
    .fetch_one(pool)
    .await?;
    Ok((found <= limit).then_some(found))
}

pub async fn id_of_username(
    connection: &mut PgConnection,
    username: &str,
) -> Result<Option<Uuid>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT id FROM users WHERE lower(username) = lower($1)")
            .bind(username)
            .fetch_optional(connection)
            .await?,
    )
}

/// Newest first.
pub async fn entries(
    executor: impl PgExecutor<'_>,
    filter: &Filter<'_>,
    rows: i64,
) -> Result<Vec<UserEntry>, DbError> {
    let found = sqlx::query(concat!(
        "SELECT u.id AS user_id, u.username, u.email, u.is_admin, \
                u.created_at AS user_created_at, u.totp_secret IS NOT NULL AS two_factor, \
                u.email_confirmed_at IS NOT NULL AS email_confirmed, \
                (SELECT count(*) FROM servers s WHERE s.owner_id = u.id) AS server_count, \
                (SELECT max(last_seen_at) FROM sessions s WHERE s.user_id = u.id) \
                    AS last_active_at, ",
        avatar_hash!(),
        " FROM users u \
         WHERE ($1::uuid IS NULL OR u.id = $1) \
           AND ($2::boolean IS NULL OR u.is_admin = $2) \
           AND ($3::text IS NULL OR position(lower($3) IN lower(u.username)) > 0 \
                OR position(lower($3) IN lower(u.email)) > 0) \
           AND ($4::uuid IS NULL OR u.id < $4) \
         ORDER BY u.id DESC LIMIT $5"
    ))
    .bind(filter.id)
    .bind(filter.is_admin)
    .bind(filter.text)
    .bind(filter.before)
    .bind(rows)
    .fetch_all(executor)
    .await?;
    Ok(found
        .iter()
        .map(|row| {
            Ok(UserEntry {
                user: user_from_row(row)?,
                email_confirmed: row.try_get("email_confirmed")?,
                two_factor: row.try_get("two_factor")?,
                server_count: row.try_get("server_count")?,
                last_active_at: row.try_get("last_active_at")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

/// A person's picture and its hash, if they have one.
pub async fn avatar(pool: &PgPool, id: Uuid) -> Result<Option<(Vec<u8>, String)>, DbError> {
    Ok(
        sqlx::query_as("SELECT picture, hash FROM user_avatars WHERE user_id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?,
    )
}

pub async fn set_avatar(
    connection: &mut PgConnection,
    id: Uuid,
    picture: &[u8],
    hash: &str,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO user_avatars (user_id, picture, hash) VALUES ($1, $2, $3) \
         ON CONFLICT (user_id) DO UPDATE SET picture = $2, hash = $3",
    )
    .bind(id)
    .bind(picture)
    .bind(hash)
    .execute(connection)
    .await?;
    Ok(())
}

/// Whether there was one to remove.
pub async fn delete_avatar(connection: &mut PgConnection, id: Uuid) -> Result<bool, DbError> {
    let done = sqlx::query("DELETE FROM user_avatars WHERE user_id = $1")
        .bind(id)
        .execute(connection)
        .await?;
    Ok(done.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::{CreateUserError, NewUser, create, find_by_login};
    use crate::PgPool;

    fn user<'a>(username: &'a str, email: &'a str) -> NewUser<'a> {
        NewUser {
            id: Uuid::now_v7(),
            username,
            email,
            password_hash: "hash",
            is_admin: false,
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn names_are_unique_and_found_in_any_case(pool: PgPool) {
        create(&pool, &user("Alice", "Alice@example.com"))
            .await
            .expect("created");
        for login in ["alice", "ALICE@EXAMPLE.COM"] {
            let found = find_by_login(&pool, login).await.expect("query");
            assert_eq!(found.expect("found").user.username, "Alice");
        }
        assert!(find_by_login(&pool, "bob").await.expect("query").is_none());
        assert!(matches!(
            create(&pool, &user("ALICE", "other@example.com")).await,
            Err(CreateUserError::UsernameTaken)
        ));
        assert!(matches!(
            create(&pool, &user("bob", "alice@EXAMPLE.com")).await,
            Err(CreateUserError::EmailTaken)
        ));
    }
}
