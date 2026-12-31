//! Notification targets, what has been told, and the messages that wait.
//!
//! A happening is stored once: the row of its state and one delivery for each target that wants
//! it go in one transaction.

use kurogane_core::notifications::{Event, Item, Message, Subject};
use sqlx::{PgConnection, Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note, banners::there};

/// Of messages to one target, how many go out in a minute before the rest become one.
const A_MINUTE: i64 = 20;
/// The waits after a try that failed. After one more failure the message is given up.
const WAITS: [i64; 3] = [60, 5 * 60, 30 * 60];

/// A target. The address and the secret are encrypted, and null once the key to them was lost.
#[derive(Clone)]
pub struct TargetRow {
    pub id: Uuid,
    /// None for the panel's own.
    pub owner_id: Option<Uuid>,
    pub name: String,
    pub channel: String,
    /// Null for mail to the owner.
    pub address: Option<Vec<u8>>,
    pub address_hint: String,
    pub secret: Option<Vec<u8>>,
    pub events: Vec<String>,
    pub enabled: bool,
    pub last_sent_at: Option<OffsetDateTime>,
    pub problem: Option<String>,
}

const COLUMNS: &str = "id, owner_id, name, channel, address, address_hint, secret, events, \
                       enabled, last_sent_at, problem";

fn from_row(row: &PgRow) -> Result<TargetRow, sqlx::Error> {
    Ok(TargetRow {
        id: row.try_get("id")?,
        owner_id: row.try_get("owner_id")?,
        name: row.try_get("name")?,
        channel: row.try_get("channel")?,
        address: row.try_get("address")?,
        address_hint: row.try_get("address_hint")?,
        secret: row.try_get("secret")?,
        events: row.try_get("events")?,
        enabled: row.try_get("enabled")?,
        last_sent_at: row.try_get("last_sent_at")?,
        problem: row.try_get("problem")?,
    })
}

/// The panel's own targets, or those of one person. By name.
pub async fn targets(pool: &PgPool, owner: Option<Uuid>) -> Result<Vec<TargetRow>, DbError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM notification_targets \
         WHERE owner_id IS NOT DISTINCT FROM $1 ORDER BY lower(name), id"
    )))
    .bind(owner)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(from_row).collect::<Result<_, _>>()?)
}

/// Whoever it belongs to: check `owner_id` before showing it to anyone.
pub async fn target(pool: &PgPool, id: Uuid) -> Result<Option<TargetRow>, DbError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM notification_targets WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

/// An account's address, and whether it is confirmed.
pub async fn mailbox(pool: &PgPool, user: Uuid) -> Result<Option<(String, bool)>, DbError> {
    Ok(
        sqlx::query_as("SELECT email, email_confirmed_at IS NOT NULL FROM users WHERE id = $1")
            .bind(user)
            .fetch_optional(pool)
            .await?,
    )
}

/// Adds a target. False when its owner, or the panel, has `most` already.
pub async fn add(pool: &PgPool, new: &TargetRow, most: i64, note: &Note) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    // One at a time for each owner, so that two cannot both be the last.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('notification_targets'), hashtext($1))")
        .bind(new.owner_id.unwrap_or_else(Uuid::nil).to_string())
        .execute(&mut *tx)
        .await?;
    let has: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notification_targets WHERE owner_id IS NOT DISTINCT FROM $1",
    )
    .bind(new.owner_id)
    .fetch_one(&mut *tx)
    .await?;
    if has >= most {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO notification_targets \
             (id, owner_id, name, channel, address, address_hint, secret, events, enabled) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(new.id)
    .bind(new.owner_id)
    .bind(&new.name)
    .bind(&new.channel)
    .bind(&new.address)
    .bind(&new.address_hint)
    .bind(&new.secret)
    .bind(&new.events)
    .bind(new.enabled)
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// Stores what may be changed, and forgets the last problem. False when the target is gone.
pub async fn update(pool: &PgPool, new: &TargetRow, note: &Note) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query(
        "UPDATE notification_targets SET name = $2, address = $3, address_hint = $4, \
                secret = $5, events = $6, enabled = $7, problem = NULL \
         WHERE id = $1",
    )
    .bind(new.id)
    .bind(&new.name)
    .bind(&new.address)
    .bind(&new.address_hint)
    .bind(&new.secret)
    .bind(&new.events)
    .bind(new.enabled)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    // Turning it on again later must not bring up what is old.
    if !new.enabled {
        drop_waiting(&mut tx, new.id).await?;
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// False when the target is gone.
pub async fn delete(pool: &PgPool, id: Uuid, note: &Note) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("DELETE FROM notification_targets WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// Clears addresses and secrets, for when the key to them is lost. Returns how many targets had
/// one.
pub async fn forget_secrets(connection: &mut PgConnection) -> Result<u64, DbError> {
    let done = sqlx::query(
        "UPDATE notification_targets SET address = NULL, secret = NULL \
         WHERE address IS NOT NULL OR secret IS NOT NULL",
    )
    .execute(connection)
    .await?;
    Ok(done.rows_affected())
}

async fn drop_waiting(connection: &mut PgConnection, target: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM notification_deliveries WHERE target_id = $1 AND status = 'waiting'")
        .bind(target)
        .execute(connection)
        .await?;
    Ok(())
}

async fn insert_delivery(
    connection: &mut PgConnection,
    target: Uuid,
    message: &Message,
    server_id: Option<Uuid>,
    wait_seconds: f64,
) -> Result<(), DbError> {
    let text = serde_json::to_string(message).map_err(|e| sqlx::Error::Encode(e.into()))?;
    sqlx::query(
        "INSERT INTO notification_deliveries (id, target_id, message, server_id, next_try_at) \
         VALUES ($1, $2, $3::jsonb, $4, now() + make_interval(secs => $5))",
    )
    .bind(message.id)
    .bind(target)
    .bind(text)
    .bind(server_id)
    .bind(wait_seconds)
    .execute(connection)
    .await?;
    Ok(())
}

/// What happened, before it is addressed to anyone.
struct Happening {
    event: Event,
    subject: Subject,
    title: String,
    text: String,
    /// The server it is about, and whose it is.
    server: Option<(Uuid, Uuid)>,
}

/// A message for each target that wants to hear of this.
async fn tell(connection: &mut PgConnection, what: Happening) -> Result<(), DbError> {
    let (server_id, owner) = what.server.unzip();
    let targets: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM notification_targets \
         WHERE enabled AND $1 = ANY(events) AND (owner_id IS NULL OR owner_id = $2) \
         FOR KEY SHARE",
    )
    .bind(what.event.as_str())
    .bind(owner)
    .fetch_all(&mut *connection)
    .await?;
    for target in targets {
        let message = Message {
            id: Uuid::now_v7(),
            event: what.event.as_str().to_owned(),
            at: OffsetDateTime::now_utc().truncate_to_second(),
            subject: Some(what.subject.clone()),
            title: what.title.clone(),
            text: what.text.clone(),
            url: None,
            of: Vec::new(),
        };
        insert_delivery(connection, target, &message, server_id, 0.0).await?;
    }
    Ok(())
}

/// Stores the message of each banner that asks for one and has begun, once, also when the panel
/// was off at that moment. `plain` takes the marks off a banner's text.
pub async fn banners_begun(pool: &PgPool, plain: fn(&str) -> String) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    let begun: Vec<(Uuid, String, String)> = sqlx::query_as(
        "UPDATE extension_banners b SET told = true FROM extensions e \
         WHERE e.id = b.extension_id AND e.enabled AND 'banners' = ANY(e.grants) \
           AND b.notify AND NOT b.told AND b.starts_at <= now() AND b.ends_at > now() \
         RETURNING b.id, b.title, b.body",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (banner, title, text) in begun {
        // For a node or a template, only those who own a server there. The panel's own
        // targets hear of each.
        let targets: Vec<Uuid> = sqlx::query_scalar(concat!(
            "SELECT t.id FROM notification_targets t, extension_banners b \
             WHERE b.id = $1 AND t.enabled AND $2 = ANY(t.events) \
               AND (t.owner_id IS NULL OR (b.node_id IS NULL AND b.template_id IS NULL) \
                    OR EXISTS (SELECT 1 FROM servers s WHERE s.owner_id = t.owner_id AND ",
            there!(),
            ")) FOR KEY SHARE OF t"
        ))
        .bind(banner)
        .bind(Event::Maintenance.as_str())
        .fetch_all(&mut *tx)
        .await?;
        let text = plain(&text);
        for target in targets {
            let message = Message {
                id: Uuid::now_v7(),
                event: Event::Maintenance.as_str().to_owned(),
                at: OffsetDateTime::now_utc().truncate_to_second(),
                subject: None,
                title: title.clone(),
                text: text.clone(),
                url: None,
                of: Vec::new(),
            };
            insert_delivery(&mut tx, target, &message, None, 0.0).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// True when this was not already the case.
async fn begins(
    connection: &mut PgConnection,
    event: Event,
    subject: Uuid,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "INSERT INTO notification_states (event, subject_id) VALUES ($1, $2) \
         ON CONFLICT DO NOTHING",
    )
    .bind(event.as_str())
    .bind(subject)
    .execute(connection)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// What is over, so that it is told again when it comes back.
pub async fn over(pool: &PgPool, event: Event, subjects: &[Uuid]) -> Result<(), DbError> {
    sqlx::query("DELETE FROM notification_states WHERE event = $1 AND subject_id = ANY($2)")
        .bind(event.as_str())
        .bind(subjects)
        .execute(pool)
        .await?;
    Ok(())
}

/// A server is reported as crashed. Called in the transaction that stores the report, before
/// it does.
pub(crate) async fn crashed(
    connection: &mut PgConnection,
    server_id: Uuid,
    exit_code: Option<i64>,
    out_of_memory: bool,
) -> Result<(), DbError> {
    // The lock makes a second report wait, and then see that the first was stored.
    let row: Option<(String, Uuid, bool, bool)> = sqlx::query_as(
        "SELECT name, owner_id, observed_state = 'crashed', \
                observed_state = 'running' AND state_changed_at <= now() - interval '10 minutes' \
         FROM servers WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(server_id)
    .fetch_optional(&mut *connection)
    .await?;
    let Some((name, owner, already, ran_long)) = row else {
        return Ok(());
    };
    if already {
        return Ok(());
    }
    // It ran long enough, whether or not anything has looked since.
    if ran_long {
        sqlx::query("DELETE FROM notification_states WHERE event = $1 AND subject_id = $2")
            .bind(Event::ServerCrashed.as_str())
            .bind(server_id)
            .execute(&mut *connection)
            .await?;
    }
    if !begins(connection, Event::ServerCrashed, server_id).await? {
        return Ok(());
    }
    let why = match exit_code {
        _ if out_of_memory => " It ran out of memory.".to_owned(),
        // The node calls that a crash only when there is a report.
        Some(0) => " It wrote a crash report.".to_owned(),
        Some(code) => format!(" It ended with exit code {code}."),
        None => String::new(),
    };
    let what = Happening {
        event: Event::ServerCrashed,
        title: format!("{name} crashed"),
        text: format!("The server {name} crashed.{why}"),
        subject: Subject {
            kind: "server".to_owned(),
            id: server_id,
            name,
        },
        server: Some((server_id, owner)),
    };
    tell(connection, what).await
}

/// A backup has failed. `reason` is in the panel's own words. Called in the transaction that
/// ends it.
pub(crate) async fn backup_failed(
    connection: &mut PgConnection,
    server_id: Uuid,
    backup_id: Uuid,
    reason: &str,
) -> Result<(), DbError> {
    let row: Option<(String, String, Uuid)> = sqlx::query_as(
        "SELECT b.name, s.name, s.owner_id FROM backups b JOIN servers s ON s.id = b.server_id \
         WHERE b.id = $1 AND s.id = $2",
    )
    .bind(backup_id)
    .bind(server_id)
    .fetch_optional(&mut *connection)
    .await?;
    let Some((name, server, owner)) = row else {
        return Ok(());
    };
    let what = Happening {
        event: Event::BackupFailed,
        title: format!("A backup of {server} failed"),
        text: format!("The backup {name} of the server {server} failed. {reason}"),
        subject: Subject {
            kind: "backup".to_owned(),
            id: backup_id,
            name,
        },
        server: Some((server_id, owner)),
    };
    tell(connection, what).await
}

/// A server's files have reached 90% of its limit.
pub async fn server_disk_low(pool: &PgPool, server_id: Uuid) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    let row: Option<(String, Uuid)> =
        sqlx::query_as("SELECT name, owner_id FROM servers WHERE id = $1 FOR NO KEY UPDATE")
            .bind(server_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((name, owner)) = row else {
        return Ok(());
    };
    if begins(&mut tx, Event::DiskLow, server_id).await? {
        let what = Happening {
            event: Event::DiskLow,
            title: format!("{name} is almost out of disk space"),
            text: format!("The files of the server {name} fill 90% or more of its disk limit."),
            subject: Subject {
                kind: "server".to_owned(),
                id: server_id,
                name,
            },
            server: Some((server_id, owner)),
        };
        tell(&mut tx, what).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// An alert has been true for its whole time. Called in a transaction that holds the alert.
/// True when it has begun now.
pub(crate) async fn resource_high(
    connection: &mut PgConnection,
    alert: Uuid,
    metric: &str,
    percent: i16,
    minutes: i16,
    (server_id, name, owner): (Uuid, String, Uuid),
) -> Result<bool, DbError> {
    if !begins(connection, Event::ResourceHigh, alert).await? {
        return Ok(false);
    }
    let used = if metric == "cpu" { "CPU" } else { metric };
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    let what = Happening {
        event: Event::ResourceHigh,
        title: format!("{name} is using much of its {used} limit"),
        text: format!(
            "The server {name} has used {percent}% or more of its {used} limit \
             for {minutes} {unit}."
        ),
        subject: Subject {
            kind: "server".to_owned(),
            id: server_id,
            name,
        },
        server: Some((server_id, owner)),
    };
    tell(connection, what).await?;
    Ok(true)
}

/// Something about a node, which only the panel's targets hear of.
pub async fn node_happening(
    pool: &PgPool,
    event: Event,
    node_id: Uuid,
    name: &str,
) -> Result<(), DbError> {
    let (title, text) = if event == Event::NodeOffline {
        (
            format!("Node {name} is offline"),
            format!("The node {name} has been away for 2 minutes."),
        )
    } else {
        (
            format!("Node {name} is almost out of disk space"),
            format!("The disk of the node {name} is 90% full or more."),
        )
    };
    let mut tx = pool.begin().await?;
    if begins(&mut tx, event, node_id).await? {
        let what = Happening {
            event,
            title,
            text,
            subject: Subject {
                kind: "node".to_owned(),
                id: node_id,
                name: name.to_owned(),
            },
            server: None,
        };
        tell(&mut tx, what).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// An enrolled node, as far as telling about it goes.
#[derive(sqlx::FromRow)]
pub struct NodeSeen {
    pub id: Uuid,
    pub name: String,
    pub disk_bytes: Option<i64>,
    /// It was connected once, and was last heard from 2 minutes ago or more.
    pub long_unheard: bool,
}

pub async fn nodes(pool: &PgPool) -> Result<Vec<NodeSeen>, DbError> {
    Ok(sqlx::query_as(
        "SELECT id, name, disk_bytes, \
                coalesce(last_seen_at <= now() - interval '2 minutes', false) AS long_unheard \
         FROM nodes WHERE certificate_fingerprint IS NOT NULL",
    )
    .fetch_all(pool)
    .await?)
}

/// Every server with its disk limit.
pub async fn disk_limits(pool: &PgPool) -> Result<Vec<(Uuid, i64)>, DbError> {
    Ok(sqlx::query_as("SELECT id, disk_bytes FROM servers")
        .fetch_all(pool)
        .await?)
}

/// What is already told of, for one event.
pub async fn told(pool: &PgPool, event: Event) -> Result<Vec<Uuid>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT subject_id FROM notification_states WHERE event = $1")
            .bind(event.as_str())
            .fetch_all(pool)
            .await?,
    )
}

/// Lets a crash be told again for servers that have run for 10 minutes since, and a node that
/// has been heard from again.
pub async fn rearm(pool: &PgPool) -> Result<(), DbError> {
    sqlx::query(
        "DELETE FROM notification_states x USING servers s, nodes n \
         WHERE x.event = 'server.crashed' AND x.subject_id = s.id AND n.id = s.node_id \
           AND s.observed_state = 'running' \
           AND s.state_changed_at <= now() - interval '10 minutes' \
           AND n.last_seen_at > now() - interval '2 minutes'",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "DELETE FROM notification_states x USING nodes n \
         WHERE x.event = 'node.offline' AND x.subject_id = n.id AND n.last_seen_at > x.since",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Removes messages that were sent or given up 7 days ago, and states of what is gone.
pub async fn clean_up(pool: &PgPool) -> Result<(), DbError> {
    sqlx::query(
        "DELETE FROM notification_deliveries \
         WHERE status <> 'waiting' AND next_try_at < now() - interval '7 days'",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "DELETE FROM notification_states x \
         WHERE NOT EXISTS (SELECT 1 FROM servers WHERE id = x.subject_id) \
           AND NOT EXISTS (SELECT 1 FROM nodes WHERE id = x.subject_id) \
           AND NOT EXISTS (SELECT 1 FROM resource_alerts WHERE id = x.subject_id)",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// The targets that have a message which is due.
pub async fn due(pool: &PgPool) -> Result<Vec<Uuid>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT d.target_id FROM notification_deliveries d \
         JOIN notification_targets t ON t.id = d.target_id \
         WHERE d.status = 'waiting' AND d.next_try_at <= now() AND t.enabled",
    )
    .fetch_all(pool)
    .await?)
}

/// A message that is to be sent now.
pub struct Due {
    pub target: TargetRow,
    pub message: Message,
    pub server_id: Option<Uuid>,
}

fn message_from(text: &str) -> Result<Message, sqlx::Error> {
    serde_json::from_str(text).map_err(|e| sqlx::Error::Decode(e.into()))
}

/// The next message for a target, if one is due. Puts what is over the limit of a minute into
/// one summary, and drops what a person's target may no longer hear.
///
/// Only one task at a time may send to a target.
pub async fn next(pool: &PgPool, target_id: Uuid) -> Result<Option<Due>, DbError> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM notification_targets WHERE id = $1 AND enabled \
         FOR NO KEY UPDATE"
    )))
    .bind(target_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(target) = row.as_ref().map(from_row).transpose()? else {
        return Ok(None);
    };
    // The server may have been given to someone else since.
    if let Some(owner) = target.owner_id {
        sqlx::query(
            "DELETE FROM notification_deliveries d USING servers s \
             WHERE d.target_id = $1 AND d.status = 'waiting' AND s.id = d.server_id \
               AND s.owner_id <> $2",
        )
        .bind(target_id)
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    }
    summarize_overflow(&mut tx, target_id).await?;
    let found = loop {
        let row: Option<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
            "SELECT id, message::text, server_id FROM notification_deliveries \
             WHERE target_id = $1 AND status = 'waiting' AND next_try_at <= now() \
             ORDER BY created_at, id LIMIT 1",
        )
        .bind(target_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((id, text, server_id)) = row else {
            break None;
        };
        let mut message = message_from(&text)?;
        if !message.of.is_empty() {
            // A summary names only servers that are still there, and still the person's.
            let theirs: Vec<Uuid> = sqlx::query_scalar(
                "SELECT id FROM servers WHERE $1::uuid IS NULL OR owner_id = $1",
            )
            .bind(target.owner_id)
            .fetch_all(&mut *tx)
            .await?;
            message.of.retain(|item| match item.server_id {
                Some(server) => theirs.contains(&server),
                None => target.owner_id.is_none(),
            });
            if message.of.is_empty() {
                sqlx::query("DELETE FROM notification_deliveries WHERE id = $1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                continue;
            }
            message.summarize();
        }
        break Some((message, server_id));
    };
    tx.commit().await?;
    Ok(found.map(|(message, server_id)| Due {
        target,
        message,
        server_id,
    }))
}

/// Of the new messages of a target, puts those past 20 in a minute into one that is sent when
/// the minute is over.
async fn summarize_overflow(tx: &mut PgConnection, target_id: Uuid) -> Result<(), DbError> {
    // For a message that was sent, `next_try_at` is when.
    let (sent, frees_in): (i64, f64) = sqlx::query_as(
        "SELECT count(*), \
                coalesce(extract(epoch FROM min(next_try_at) + interval '1 minute' - now()), 60) \
                    ::float8 \
         FROM notification_deliveries \
         WHERE target_id = $1 AND status = 'sent' AND next_try_at > now() - interval '1 minute'",
    )
    .bind(target_id)
    .fetch_one(&mut *tx)
    .await?;
    let fresh: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT id, message::text, server_id FROM notification_deliveries \
         WHERE target_id = $1 AND status = 'waiting' AND attempts = 0 AND next_try_at <= now() \
           AND NOT message ? 'of' \
         ORDER BY created_at, id",
    )
    .bind(target_id)
    .fetch_all(&mut *tx)
    .await?;
    let room = usize::try_from((A_MINUTE - sent).max(0)).unwrap_or(0);
    let Some(over) = fresh.get(room..).filter(|over| !over.is_empty()) else {
        return Ok(());
    };
    let waiting: Option<String> = sqlx::query_scalar(
        "SELECT message::text FROM notification_deliveries \
         WHERE target_id = $1 AND status = 'waiting' AND attempts = 0 AND message ? 'of'",
    )
    .bind(target_id)
    .fetch_optional(&mut *tx)
    .await?;
    let existing = waiting.is_some();
    let mut summary = match waiting {
        Some(text) => message_from(&text)?,
        None => Message {
            id: Uuid::now_v7(),
            event: "notification.bundle".to_owned(),
            at: OffsetDateTime::now_utc().truncate_to_second(),
            subject: None,
            title: String::new(),
            text: String::new(),
            url: None,
            of: Vec::new(),
        },
    };
    let mut ids = Vec::new();
    for (id, text, server_id) in over {
        summary.of.push(Item {
            title: message_from(text)?.title,
            server_id: *server_id,
        });
        ids.push(*id);
    }
    sqlx::query("DELETE FROM notification_deliveries WHERE id = ANY($1)")
        .bind(ids)
        .execute(&mut *tx)
        .await?;
    if existing {
        let text = serde_json::to_string(&summary).map_err(|e| sqlx::Error::Encode(e.into()))?;
        sqlx::query("UPDATE notification_deliveries SET message = $2::jsonb WHERE id = $1")
            .bind(summary.id)
            .bind(text)
            .execute(&mut *tx)
            .await?;
    } else {
        insert_delivery(tx, target_id, &summary, None, frees_in.max(0.0)).await?;
    }
    Ok(())
}

/// A message arrived.
pub async fn sent(pool: &PgPool, target_id: Uuid, delivery_id: Uuid) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE notification_deliveries SET status = 'sent', next_try_at = now() WHERE id = $1",
    )
    .bind(delivery_id)
    .execute(&mut *tx)
    .await?;
    reached(&mut tx, target_id).await?;
    tx.commit().await?;
    Ok(())
}

async fn reached(connection: &mut PgConnection, target_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE notification_targets SET last_sent_at = now(), problem = NULL WHERE id = $1",
    )
    .bind(target_id)
    .execute(connection)
    .await?;
    Ok(())
}

/// How a test went, which leaves what waits as it is.
pub async fn tested(pool: &PgPool, target_id: Uuid, problem: Option<&str>) -> Result<(), DbError> {
    let mut connection = pool.acquire().await?;
    match problem {
        None => reached(&mut connection, target_id).await?,
        Some(problem) => {
            sqlx::query("UPDATE notification_targets SET problem = $2 WHERE id = $1")
                .bind(target_id)
                .bind(problem)
                .execute(&mut *connection)
                .await?;
        }
    }
    Ok(())
}

/// A message did not arrive. It is tried again later, or given up. `asked` is how many seconds
/// the receiver said to wait, which holds for everything that waits for it.
pub async fn failed(
    pool: &PgPool,
    target_id: Uuid,
    delivery_id: Uuid,
    problem: &str,
    asked: Option<i64>,
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE notification_deliveries \
         SET status = CASE WHEN attempts >= cardinality($2::bigint[]) THEN 'failed' \
                           ELSE 'waiting' END, \
             next_try_at = now() + make_interval(secs => \
                 coalesce($3, ($2::bigint[])[attempts + 1], 0)::float8), \
             attempts = attempts + 1 \
         WHERE id = $1",
    )
    .bind(delivery_id)
    .bind(WAITS.as_slice())
    .bind(asked)
    .execute(&mut *tx)
    .await?;
    if let Some(seconds) = asked {
        sqlx::query(
            "UPDATE notification_deliveries \
             SET next_try_at = greatest(next_try_at, now() + make_interval(secs => $2)) \
             WHERE target_id = $1 AND status = 'waiting'",
        )
        .bind(target_id)
        .bind(seconds as f64)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE notification_targets SET problem = $2 WHERE id = $1")
        .bind(target_id)
        .bind(problem)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// The receiver is not there any more: the target is turned off.
pub async fn gone(pool: &PgPool, target_id: Uuid, problem: &str) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE notification_targets SET enabled = false, problem = $2 WHERE id = $1")
        .bind(target_id)
        .bind(problem)
        .execute(&mut *tx)
        .await?;
    drop_waiting(&mut tx, target_id).await?;
    tx.commit().await?;
    Ok(())
}
