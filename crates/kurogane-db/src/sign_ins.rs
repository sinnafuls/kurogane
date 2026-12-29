//! Where people have signed in from, as the audit log has it.

use uuid::Uuid;

use crate::{DbError, PgPool};

/// The addresses of a person's last `count` sign-ins.
pub async fn last_addresses(
    pool: &PgPool,
    user_id: Uuid,
    count: i64,
) -> Result<Vec<String>, DbError> {
    let addresses: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT ip FROM audit_log WHERE actor_id = $1 AND action = 'auth.login' \
         ORDER BY id DESC LIMIT $2",
    )
    .bind(user_id)
    .bind(count)
    .fetch_all(pool)
    .await?;
    Ok(addresses.into_iter().flatten().collect())
}
