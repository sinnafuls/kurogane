//! PostgreSQL access for the panel. All SQL lives in this crate.

/// SQL about the `users` row `u`: whether an admin among them may act as one where no session
/// asks them to set two-factor up, as with an API key or over SFTP. False while the rules want
/// it of admins and they have none.
macro_rules! two_factor_allows_admin {
    () => {
        "(u.totp_secret IS NOT NULL OR (SELECT require_two_factor FROM sign_in_rules) = 'nobody')"
    };
}

/// The hash of the picture of the user `u`, and nothing of the picture itself.
macro_rules! avatar_hash {
    () => {
        "(SELECT av.hash FROM user_avatars av WHERE av.user_id = u.id) AS avatar_hash"
    };
}

pub mod api_keys;
pub mod audit;
pub mod backups;
pub mod banners;
pub mod branding;
pub mod budgets;
pub mod changes;
pub mod clones;
pub mod databases;
pub mod domains;
pub mod email;
pub mod extensions;
pub mod git;
pub mod history;
pub mod installed;
pub mod integrations;
pub mod links;
pub mod member_invites;
pub mod members;
pub mod migrations;
pub mod mounts;
pub mod moves;
pub mod nodes;
pub mod notifications;
pub mod overview;
pub mod ports;
pub mod private_networks;
pub mod rules;
pub mod schedules;
pub mod servers;
pub mod sessions;
pub mod sftp;
pub mod sign_ins;
pub mod ssh_keys;
pub mod startup;
pub mod status;
pub mod template_groups;
pub mod templates;
pub mod two_factor;
pub mod users;

use std::time::Duration;

use sqlx::{migrate::Migrator, postgres::PgPoolOptions};

pub use sqlx::{PgConnection, PgPool};

/// Every migration in `/migrations`, embedded in the binary.
pub static MIGRATOR: Migrator = sqlx::migrate!("../../migrations");

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error("could not apply database migrations: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

/// Opens a connection pool. Fails if the database cannot be reached.
pub async fn connect(url: &str) -> Result<PgPool, DbError> {
    Ok(PgPoolOptions::new()
        .max_connections(16)
        .acquire_timeout(Duration::from_secs(5))
        .connect(url)
        .await?)
}

/// Applies any migrations that have not run yet.
pub async fn migrate(pool: &PgPool) -> Result<(), DbError> {
    Ok(MIGRATOR.run(pool).await?)
}

/// Checks that the database answers.
pub async fn ping(pool: &PgPool) -> Result<(), DbError> {
    sqlx::query("SELECT 1").execute(pool).await?;
    Ok(())
}
