//! The audit log. `docs/api/members.md` says what is recorded and what never is.

use kurogane_core::account::{
    ActivityArea, ActorKind, AuditActor, AuditCategory, AuditEntry, AuditTarget, TargetKind,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use sqlx::{PgConnection, Postgres, QueryBuilder, Row, Transaction, postgres::PgRow};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{DbError, PgPool};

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

impl Actor {
    /// The panel by itself.
    #[must_use]
    pub fn system() -> Self {
        Self {
            kind: ActorKind::System,
            id: None,
            name: None,
            api_key: None,
            ip: None,
        }
    }

    /// A node, for what it does by itself.
    #[must_use]
    pub fn node(id: Uuid, name: String, ip: Option<String>) -> Self {
        Self {
            kind: ActorKind::Node,
            id: Some(id),
            name: Some(name),
            api_key: None,
            ip,
        }
    }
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

/// An entry with who did it, for the function that makes the change to store with it.
#[derive(Clone, Debug)]
pub struct Note {
    pub actor: Actor,
    pub entry: Entry<'static>,
}

impl Note {
    /// Something done to a server.
    #[must_use]
    pub fn server(
        actor: &Actor,
        action: &'static str,
        area: Option<ActivityArea>,
        server_id: Uuid,
        server_name: &str,
    ) -> Self {
        Self {
            actor: actor.clone(),
            entry: Entry {
                category: AuditCategory::Server,
                area,
                action,
                target: Some(Target {
                    kind: TargetKind::Server,
                    id: Some(server_id),
                    name: Some(server_name.to_owned()),
                }),
                server_id: Some(server_id),
                details: Map::new(),
            },
        }
    }

    /// Something an admin does that is not about one server.
    #[must_use]
    pub fn admin(
        actor: &Actor,
        action: &'static str,
        kind: TargetKind,
        id: Uuid,
        name: String,
    ) -> Self {
        Self {
            actor: actor.clone(),
            entry: Entry {
                category: AuditCategory::Admin,
                area: None,
                action,
                target: Some(Target {
                    kind,
                    id: Some(id),
                    name: Some(name),
                }),
                server_id: None,
                details: Map::new(),
            },
        }
    }

    #[must_use]
    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.add(key, value);
        self
    }

    /// As [`Note::with`], for one that is being built up.
    pub(crate) fn add(&mut self, key: &str, value: impl Into<Value>) {
        self.entry.details.insert(key.to_owned(), value.into());
    }

    /// Stores it in the transaction of the change.
    pub async fn store(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        record(connection, &self.actor, &self.entry).await
    }
}

/// Stores an entry for a change that is not made in the database, such as what a node is about
/// to be asked to do.
pub async fn add(pool: &PgPool, note: &Note) -> Result<(), DbError> {
    let mut connection = pool.acquire().await?;
    note.store(&mut connection).await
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

/// Which entries are asked for.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    /// The activity of this server only.
    pub server_id: Option<Uuid>,
    pub category: Option<AuditCategory>,
    pub area: Option<ActivityArea>,
    /// Part of a name, action, target or address, matched as text.
    pub q: Option<String>,
    /// Off for those who are not shown addresses, so that a search cannot tell them either.
    pub search_ip: bool,
    /// What this person did, and the failed sign-ins to their account.
    pub of_account: Option<Uuid>,
}

/// Totals are not counted beyond this.
const COUNTED: i64 = 10_000;

fn matching(query: &mut QueryBuilder<Postgres>, filter: &Filter) {
    query.push(" WHERE true");
    if let Some(server_id) = filter.server_id {
        query.push(" AND server_id = ").push_bind(server_id);
    }
    if let Some(user_id) = filter.of_account {
        query.push(" AND (actor_id = ").push_bind(user_id);
        // The category first, which has an index.
        query
            .push(" OR (category = 'sign_in' AND action = 'auth.login_failed' AND target_id = ")
            .push_bind(user_id)
            .push("))");
    }
    if let Some(category) = filter.category.and_then(name) {
        query.push(" AND category = ").push_bind(category);
    }
    if let Some(area) = filter.area.and_then(name) {
        query.push(" AND area = ").push_bind(area);
    }
    if let Some(q) = &filter.q {
        let escaped = q
            .replace('\\', r"\\")
            .replace('%', r"\%")
            .replace('_', r"\_");
        let pattern = format!("%{escaped}%");
        let ip = filter.search_ip.then_some("ip");
        query.push(" AND (false");
        for column in ["actor_name", "api_key_name", "action", "target_name"]
            .into_iter()
            .chain(ip)
        {
            query
                .push(" OR ")
                .push(column)
                .push(" ILIKE ")
                .push_bind(pattern.clone());
        }
        query.push(")");
    }
}

fn parse<T: DeserializeOwned>(name: String) -> Result<T, sqlx::Error> {
    serde_json::from_value(Value::String(name)).map_err(|e| sqlx::Error::Decode(e.into()))
}

fn entry_from_row(row: &PgRow) -> Result<AuditEntry, sqlx::Error> {
    let area: Option<String> = row.try_get("area")?;
    let target: Option<String> = row.try_get("target_kind")?;
    let details: String = row.try_get("details")?;
    Ok(AuditEntry {
        id: row.try_get("id")?,
        created_at: row.try_get("created_at")?,
        category: parse(row.try_get("category")?)?,
        area: area.map(parse).transpose()?,
        action: row.try_get("action")?,
        actor: AuditActor {
            kind: parse(row.try_get("actor_kind")?)?,
            id: row.try_get("actor_id")?,
            name: row.try_get("actor_name")?,
            api_key_name: row.try_get("api_key_name")?,
        },
        target: match target {
            Some(kind) => Some(AuditTarget {
                kind: parse(kind)?,
                id: row.try_get("target_id")?,
                name: row.try_get("target_name")?,
            }),
            None => None,
        },
        ip: row.try_get("ip")?,
        details: serde_json::from_str(&details).map_err(|e| sqlx::Error::Decode(e.into()))?,
    })
}

/// A search reads as much of the log as it has to, so none may take long.
async fn limited(pool: &PgPool) -> Result<Transaction<'static, Postgres>, DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL statement_timeout = '5s'")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// Whether the database gave up on a query because it took too long.
#[must_use]
pub fn timed_out(error: &DbError) -> bool {
    matches!(error, DbError::Sqlx(error)
        if error.as_database_error().and_then(|e| e.code()).as_deref() == Some("57014"))
}

/// Newest first, those before the entry `before`.
pub async fn list(
    pool: &PgPool,
    filter: &Filter,
    before: Option<Uuid>,
    rows: i64,
) -> Result<Vec<AuditEntry>, DbError> {
    let mut query = QueryBuilder::new(
        "SELECT id, created_at, category, area, action, actor_kind, actor_id, actor_name, \
                api_key_name, target_kind, target_id, target_name, ip, details::text AS details \
         FROM audit_log",
    );
    matching(&mut query, filter);
    if let Some(before) = before {
        query.push(" AND id < ").push_bind(before);
    }
    query.push(" ORDER BY id DESC LIMIT ").push_bind(rows);
    let mut tx = limited(pool).await?;
    let found = query.build().fetch_all(&mut *tx).await?;
    Ok(found.iter().map(entry_from_row).collect::<Result<_, _>>()?)
}

/// How many match, or `None` above 10,000.
pub async fn count(pool: &PgPool, filter: &Filter) -> Result<Option<i64>, DbError> {
    let mut query = QueryBuilder::new("SELECT count(*) FROM (SELECT 1 FROM audit_log");
    matching(&mut query, filter);
    query.push(" LIMIT ").push_bind(COUNTED + 1).push(") found");
    let mut tx = limited(pool).await?;
    let found: i64 = query.build_query_scalar().fetch_one(&mut *tx).await?;
    Ok((found <= COUNTED).then_some(found))
}

/// Removes the entries that are more than a year old, and says how many there were. The table
/// itself refuses to give up newer ones.
pub async fn delete_old(pool: &PgPool) -> Result<u64, DbError> {
    const AT_ONCE: i64 = 5000;
    let limit = OffsetDateTime::now_utc() - Duration::days(365);
    let millis = u128::try_from(limit.unix_timestamp_nanos() / 1_000_000).unwrap_or(0);
    // IDs begin with the time in milliseconds, so the key finds old entries without a scan.
    let before = Uuid::from_u128(millis << 80);
    let mut removed = 0;
    loop {
        let done = sqlx::query(
            "DELETE FROM audit_log WHERE id IN ( \
                 SELECT id FROM audit_log \
                 WHERE id < $1 AND created_at <= now() - interval '365 days' \
                 ORDER BY id LIMIT $2)",
        )
        .bind(before)
        .bind(AT_ONCE)
        .execute(pool)
        .await?
        .rows_affected();
        removed += done;
        if done < AT_ONCE.unsigned_abs() {
            return Ok(removed);
        }
    }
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

    use super::{Actor, Entry, Target, delete_old, record};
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
                Some(ActivityArea::Data),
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
                TargetKind::BackupStorage,
                TargetKind::DatabaseHost,
                TargetKind::Mount,
                TargetKind::SshKey,
                TargetKind::NotificationTarget,
                TargetKind::Integration,
                TargetKind::Extension,
                TargetKind::PrivateNetwork,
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
        assert_eq!(kept, 30 + 42);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn entries_go_after_a_year_and_not_before(pool: PgPool) {
        // More than are removed at once.
        sqlx::query(
            "INSERT INTO audit_log (id, created_at, category, action, actor_kind) \
             SELECT (lpad(to_hex((extract(epoch FROM at) * 1000)::bigint), 12, '0') \
                        || '70008000' || lpad(to_hex(n), 12, '0'))::uuid, at, 'admin', \
                    CASE WHEN days > 365 THEN 'old' ELSE 'kept' END, 'system' \
             FROM (SELECT n, days, now() - make_interval(days => days) AS at \
                   FROM (SELECT n, CASE WHEN n <= 5001 THEN 366 ELSE 364 END AS days \
                         FROM generate_series(1, 5004) n) entries) dated",
        )
        .execute(&pool)
        .await
        .expect("entries");
        for change in [
            "UPDATE audit_log SET action = 'other' WHERE action = 'old'",
            "DELETE FROM audit_log WHERE action = 'kept'",
            "DELETE FROM audit_log",
        ] {
            assert!(
                sqlx::query(change).execute(&pool).await.is_err(),
                "{change}"
            );
        }
        assert_eq!(delete_old(&pool).await.expect("removed"), 5001);
        assert_eq!(delete_old(&pool).await.expect("none left"), 0);
        let kept: Vec<String> = sqlx::query_scalar("SELECT action FROM audit_log")
            .fetch_all(&pool)
            .await
            .expect("entries");
        assert_eq!(kept, ["kept"; 3]);
    }
}
