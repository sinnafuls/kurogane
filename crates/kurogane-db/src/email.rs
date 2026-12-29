//! The one row that says how email is sent. The password in it is encrypted.

use sqlx::{PgConnection, PgExecutor, Row, postgres::PgRow};
use uuid::Uuid;

use crate::{DbError, PgPool};

#[derive(Clone, Eq, PartialEq)]
pub struct Settings {
    /// What the password is encrypted for.
    pub id: Uuid,
    pub host: String,
    pub port: i32,
    /// `tls`, `starttls` or `off`.
    pub security: String,
    pub username: Option<String>,
    /// Encrypted. Null without a username, or once the key to it was lost.
    pub password: Option<Vec<u8>>,
    pub from_address: String,
    pub from_name: String,
}

impl Settings {
    /// Whether letters can be sent with these.
    #[must_use]
    pub fn usable(&self) -> bool {
        self.username.is_none() || self.password.is_some()
    }
}

fn from_row(row: &PgRow) -> Result<Settings, sqlx::Error> {
    Ok(Settings {
        id: row.try_get("id")?,
        host: row.try_get("host")?,
        port: row.try_get("port")?,
        security: row.try_get("security")?,
        username: row.try_get("username")?,
        password: row.try_get("password")?,
        from_address: row.try_get("from_address")?,
        from_name: row.try_get("from_name")?,
    })
}

pub async fn get(executor: impl PgExecutor<'_>) -> Result<Option<Settings>, DbError> {
    let row = sqlx::query(
        "SELECT id, host, port, security, username, password, from_address, from_name \
         FROM email_settings",
    )
    .fetch_optional(executor)
    .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

/// As [`get`], holding the row against other changes.
pub async fn lock(connection: &mut PgConnection) -> Result<Option<Settings>, DbError> {
    let row = sqlx::query(
        "SELECT id, host, port, security, username, password, from_address, from_name \
         FROM email_settings FOR UPDATE",
    )
    .fetch_optional(connection)
    .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

/// Whether there are settings that letters can be sent with.
pub async fn is_set_up(pool: &PgPool) -> Result<bool, DbError> {
    Ok(get(pool).await?.is_some_and(|settings| settings.usable()))
}

pub async fn put(connection: &mut PgConnection, settings: &Settings) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO email_settings \
             (id, host, port, security, username, password, from_address, from_name) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (only_row) DO UPDATE \
         SET id = excluded.id, host = excluded.host, port = excluded.port, \
             security = excluded.security, username = excluded.username, \
             password = excluded.password, from_address = excluded.from_address, \
             from_name = excluded.from_name",
    )
    .bind(settings.id)
    .bind(&settings.host)
    .bind(settings.port)
    .bind(&settings.security)
    .bind(&settings.username)
    .bind(&settings.password)
    .bind(&settings.from_address)
    .bind(&settings.from_name)
    .execute(connection)
    .await?;
    Ok(())
}

/// True when there were settings.
pub async fn delete(connection: &mut PgConnection) -> Result<bool, DbError> {
    let done = sqlx::query("DELETE FROM email_settings")
        .execute(connection)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// Clears the password, for when the key to it is lost. True when there was one.
pub async fn forget_secrets(connection: &mut PgConnection) -> Result<bool, DbError> {
    let done = sqlx::query("UPDATE email_settings SET password = NULL WHERE password IS NOT NULL")
        .execute(connection)
        .await?;
    Ok(done.rows_affected() > 0)
}
