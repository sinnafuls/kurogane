//! The audit log. `docs/api/members.md` says what is recorded and what never is.

use kurogane_core::account::{ActivityArea, ActorKind, AuditCategory, TargetKind};
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::DbError;

/// Who did something, and from where.
#[derive(Clone, Debug)]
pub struct Actor {
    pub kind: ActorKind,
    /// The person, also when they used an API key.
    pub id: Option<Uuid>,
    pub name: Option<String>,
    pub api_key: Option<(Uuid, String)>,
    pub ip: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Target {
    pub kind: TargetKind,
    pub id: Option<Uuid>,
    pub name: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Entry<'a> {
    pub category: AuditCategory,
    /// Only with [`AuditCategory::Server`] and a `server_id`.
    pub area: Option<ActivityArea>,
    pub action: &'a str,
    pub target: Option<Target>,
    pub server_id: Option<Uuid>,
    pub details: Map<String, Value>,
}

/// Adds an entry. Takes a connection so that it can share the transaction of what it records.
pub async fn record(
    connection: &mut PgConnection,
    actor: &Actor,
    entry: &Entry<'_>,
) -> Result<(), DbError> {
    let target = entry.target.as_ref();
    let (key_id, key_name) = actor.api_key.clone().unzip();
    sqlx::query(
        "INSERT INTO audit_log \
             (id, category, area, action, actor_kind, actor_id, actor_name, api_key_id, \
              api_key_name, target_kind, target_id, target_name, server_id, ip, details) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15::jsonb)",
    )
    .bind(Uuid::now_v7())
    .bind(name(entry.category))
    .bind(entry.area.and_then(name))
    .bind(entry.action)
    .bind(name(actor.kind))
    .bind(actor.id)
    .bind(&actor.name)
    .bind(key_id)
    .bind(key_name)
    .bind(target.and_then(|target| name(target.kind)))
    .bind(target.and_then(|target| target.id))
    .bind(target.and_then(|target| target.name.as_deref()))
    .bind(entry.server_id)
    .bind(&actor.ip)
    .bind(Value::Object(entry.details.clone()).to_string())
    .execute(connection)
    .await?;
    Ok(())
}

/// The name that the API and the table both use.
fn name(value: impl Serialize) -> Option<String> {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => Some(name),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use kurogane_core::account::{ActivityArea, ActorKind, AuditCategory, TargetKind};
    use serde_json::{Map, json};
    use uuid::Uuid;

    use super::{Actor, Entry, Target, record};
    use crate::PgPool;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn entries_are_added_and_never_changed(pool: PgPool) {
        let mut connection = pool.acquire().await.expect("connection");
        let mut actor = Actor {
            kind: ActorKind::ApiKey,
            id: Some(Uuid::now_v7()),
            name: Some("alice".into()),
            api_key: Some((Uuid::now_v7(), "deploy".into())),
            ip: Some("192.0.2.1".into()),
        };
        for kind in [
            ActorKind::ApiKey,
            ActorKind::User,
            ActorKind::System,
            ActorKind::Node,
            ActorKind::Unknown,
        ] {
            actor.kind = kind;
            for area in [
                None,
                Some(ActivityArea::Power),
                Some(ActivityArea::Files),
                Some(ActivityArea::Console),
                Some(ActivityArea::Settings),
            ] {
                let entry = Entry {
                    category: AuditCategory::Server,
                    area,
                    action: "power.start",
                    target: Some(Target {
                        kind: TargetKind::Server,
                        id: None,
                        name: Some("smp".into()),
                    }),
                    server_id: Some(Uuid::now_v7()),
                    details: Map::from_iter([("count".into(), json!(1))]),
                };
                record(&mut connection, &actor, &entry)
                    .await
                    .expect("recorded");
            }
        }
        for category in [
            AuditCategory::SignIn,
            AuditCategory::Admin,
            AuditCategory::Key,
        ] {
            for kind in [
                TargetKind::User,
                TargetKind::Invite,
                TargetKind::ApiKey,
                TargetKind::Node,
                TargetKind::Template,
                TargetKind::Settings,
            ] {
                let entry = Entry {
                    category,
                    area: None,
                    action: "test",
                    target: Some(Target {
                        kind,
                        id: None,
                        name: None,
                    }),
                    server_id: None,
                    details: Map::new(),
                };
                record(&mut connection, &actor, &entry)
                    .await
                    .expect("recorded");
            }
        }
        for change in [
            "UPDATE audit_log SET action = 'other'",
            "DELETE FROM audit_log",
            "TRUNCATE audit_log",
        ] {
            assert!(
                sqlx::query(change).execute(&pool).await.is_err(),
                "{change}"
            );
        }
        let kept: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_log WHERE action IN ('power.start', 'test')",
        )
        .fetch_one(&pool)
        .await
        .expect("count");
        assert_eq!(kept, 25 + 18);
    }
}
