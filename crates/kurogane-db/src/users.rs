use kurogane_core::User;
use sqlx::{Row, postgres::PgRow};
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
    Ok(User {
        id: row.try_get("user_id")?,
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
    let row = sqlx::query(
        "SELECT id AS user_id, username, email, is_admin, created_at AS user_created_at, \
                password_hash \
         FROM users WHERE lower(username) = lower($1) OR lower(email) = lower($1)",
    )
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
    let row = sqlx::query(
        "SELECT id AS user_id, username, email, is_admin, created_at AS user_created_at \
         FROM users WHERE id = $1",
    )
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
    sqlx::query(
        "INSERT INTO users (id, username, email, password_hash, is_admin) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(user.id)
    .bind(user.username)
    .bind(user.email)
    .bind(user.password_hash)
    .bind(user.is_admin)
    .execute(pool)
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
