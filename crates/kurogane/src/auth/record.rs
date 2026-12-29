//! Audit entries about accounts. Each is written in the transaction of what it records.

use kurogane_core::account::{AuditCategory, TargetKind};
use kurogane_db::{
    DbError,
    audit::{self, Actor, Entry, Target},
};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

async fn add(
    connection: &mut PgConnection,
    actor: &Actor,
    category: AuditCategory,
    action: &str,
    target: Option<Target>,
    details: Value,
) -> Result<(), DbError> {
    let entry = Entry {
        category,
        area: None,
        action,
        target,
        server_id: None,
        details: match details {
            Value::Object(details) => details,
            _ => serde_json::Map::new(),
        },
    };
    audit::record(connection, actor, &entry).await
}

#[must_use]
pub fn target(kind: TargetKind, id: Option<Uuid>, name: Option<&str>) -> Target {
    Target {
        kind,
        id,
        name: name.map(str::to_owned),
    }
}

#[must_use]
pub fn user(id: Uuid, name: &str) -> Target {
    target(TargetKind::User, Some(id), Some(name))
}

/// The `sign_in` category, about the person themselves.
pub async fn sign_in(
    connection: &mut PgConnection,
    actor: &Actor,
    action: &str,
    details: Value,
) -> Result<(), DbError> {
    let about = actor
        .id
        .zip(actor.name.as_deref())
        .map(|(id, name)| user(id, name));
    add(
        connection,
        actor,
        AuditCategory::SignIn,
        action,
        about,
        details,
    )
    .await
}

/// A failed sign-in. `account` is the one tried, when there is such a one.
pub async fn failed_sign_in(
    connection: &mut PgConnection,
    actor: &Actor,
    account: Option<Target>,
    details: Value,
) -> Result<(), DbError> {
    add(
        connection,
        actor,
        AuditCategory::SignIn,
        "auth.login_failed",
        account,
        details,
    )
    .await
}

/// Someone asked for a link that sets the account's password.
pub async fn reset_request(
    connection: &mut PgConnection,
    actor: &Actor,
    account: Target,
) -> Result<(), DbError> {
    add(
        connection,
        actor,
        AuditCategory::SignIn,
        "auth.password_reset_request",
        Some(account),
        json!({}),
    )
    .await
}

/// The `key` category, for an SSH key.
pub async fn ssh_key(
    connection: &mut PgConnection,
    actor: &Actor,
    action: &str,
    id: Uuid,
    name: &str,
) -> Result<(), DbError> {
    let about = target(TargetKind::SshKey, Some(id), Some(name));
    add(
        connection,
        actor,
        AuditCategory::Key,
        action,
        Some(about),
        json!({}),
    )
    .await
}

/// The `key` category.
pub async fn key(
    connection: &mut PgConnection,
    actor: &Actor,
    action: &str,
    id: Uuid,
    name: &str,
    details: Value,
) -> Result<(), DbError> {
    let about = target(TargetKind::ApiKey, Some(id), Some(name));
    add(
        connection,
        actor,
        AuditCategory::Key,
        action,
        Some(about),
        details,
    )
    .await
}

/// The `admin` category.
pub async fn admin(
    connection: &mut PgConnection,
    actor: &Actor,
    action: &str,
    about: Option<Target>,
    details: Value,
) -> Result<(), DbError> {
    add(
        connection,
        actor,
        AuditCategory::Admin,
        action,
        about,
        details,
    )
    .await
}
