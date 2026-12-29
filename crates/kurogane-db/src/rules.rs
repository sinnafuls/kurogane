//! The sign-in rules: one row, made by the migration.

use kurogane_core::account::{RequireTwoFactor, SignInRules};
use sqlx::{PgExecutor, Row};

use crate::DbError;

fn name(require: RequireTwoFactor) -> &'static str {
    match require {
        RequireTwoFactor::Nobody => "nobody",
        RequireTwoFactor::Admins => "admins",
        RequireTwoFactor::Everyone => "everyone",
    }
}

pub async fn get(executor: impl PgExecutor<'_>) -> Result<SignInRules, DbError> {
    let row = sqlx::query("SELECT require_two_factor, invite_days FROM sign_in_rules")
        .fetch_one(executor)
        .await?;
    let require: String = row.try_get("require_two_factor")?;
    Ok(SignInRules {
        require_two_factor: match require.as_str() {
            "nobody" => RequireTwoFactor::Nobody,
            "everyone" => RequireTwoFactor::Everyone,
            _ => RequireTwoFactor::Admins,
        },
        invite_days: row.try_get("invite_days")?,
    })
}

/// False, and nothing written, when these are the rules already.
pub async fn set(executor: impl PgExecutor<'_>, rules: SignInRules) -> Result<bool, DbError> {
    let done = sqlx::query(
        "UPDATE sign_in_rules SET require_two_factor = $1, invite_days = $2 \
         WHERE require_two_factor <> $1 OR invite_days <> $2",
    )
    .bind(name(rules.require_two_factor))
    .bind(rules.invite_days)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() > 0)
}
