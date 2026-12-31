//! The public status page: its settings, the chosen servers, their counted days and the
//! incidents. Times come from the caller, so that tests can choose them.

use sqlx::{PgConnection, Postgres, Row, Transaction, postgres::PgRow};
use time::{Date, Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note};

/// The extension whose page it is.
pub const EXTENSION: &str = "status-page";
/// The most updates of one incident.
const UPDATES: i64 = 100;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Settings {
    pub on: bool,
    pub title: String,
    pub text: String,
    pub show_maintenance: bool,
    pub indexed: bool,
}

/// A chosen server with what its public state follows from.
pub struct Chosen {
    pub server_id: Uuid,
    pub name: String,
    pub label: String,
    pub was_up: bool,
    pub node_id: Uuid,
    pub state: String,
    pub desired: String,
    pub asleep: bool,
    pub suspended: bool,
    /// A job holds the whole server.
    pub held: bool,
}

pub struct Day {
    pub server_id: Uuid,
    pub day: Date,
    pub up: i32,
    pub down: i32,
}

/// What one server's minute counted as.
pub struct Counted {
    pub server_id: Uuid,
    pub up: Option<bool>,
    pub was_up: bool,
}

pub struct Incident {
    pub id: Uuid,
    pub title: String,
    pub state: String,
    pub began_at: OffsetDateTime,
    pub ended_at: Option<OffsetDateTime>,
    /// The newest first.
    pub updates: Vec<Update>,
}

pub struct Update {
    pub state: String,
    pub text: String,
    pub at: OffsetDateTime,
}

pub struct Maintenance {
    pub title: String,
    pub text: String,
    pub from: OffsetDateTime,
    pub until: OffsetDateTime,
}

fn settings_from(row: &PgRow) -> Result<Settings, sqlx::Error> {
    Ok(Settings {
        on: row.try_get("is_on")?,
        title: row.try_get("title")?,
        text: row.try_get("body")?,
        show_maintenance: row.try_get("show_maintenance")?,
        indexed: row.try_get("indexed")?,
    })
}

/// The page, if the extension is on and may have it.
pub async fn published(pool: &PgPool) -> Result<Option<Settings>, DbError> {
    let row = sqlx::query(
        "SELECT p.is_on, p.title, p.body, p.show_maintenance, p.indexed FROM status_page p \
         JOIN extensions e ON e.id = p.extension_id AND e.enabled AND 'status' = ANY(e.grants) \
         WHERE p.is_on",
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(settings_from).transpose()?)
}

/// As stored, or as it starts.
pub async fn settings(pool: &PgPool) -> Result<Settings, DbError> {
    let row = sqlx::query(
        "SELECT is_on, title, body, show_maintenance, indexed FROM status_page \
         WHERE extension_id = $1",
    )
    .bind(EXTENSION)
    .fetch_optional(pool)
    .await?;
    Ok(row
        .as_ref()
        .map(settings_from)
        .transpose()?
        .unwrap_or_default())
}

const CHOSEN: &str = "SELECT c.server_id, s.name, c.label, c.was_up, s.node_id, s.observed_state, \
            s.desired_state, s.asleep, s.suspended, \
            EXISTS (SELECT 1 FROM jobs j WHERE j.server_id = s.id \
                    AND j.status IN ('pending', 'running') \
                    AND j.kind IN ('install', 'reinstall', 'delete', 'restore', 'move', 'import', \
                                   'clone')) AS held \
     FROM status_servers c JOIN servers s ON s.id = c.server_id \
     WHERE s.desired_state <> 'deleted' ORDER BY c.position, c.server_id";

async fn chosen_in(connection: &mut PgConnection) -> Result<Vec<Chosen>, DbError> {
    let rows = sqlx::query(CHOSEN).fetch_all(connection).await?;
    let from = |row: &PgRow| -> Result<Chosen, sqlx::Error> {
        Ok(Chosen {
            server_id: row.try_get("server_id")?,
            name: row.try_get("name")?,
            label: row.try_get("label")?,
            was_up: row.try_get("was_up")?,
            node_id: row.try_get("node_id")?,
            state: row.try_get("observed_state")?,
            desired: row.try_get("desired_state")?,
            asleep: row.try_get("asleep")?,
            suspended: row.try_get("suspended")?,
            held: row.try_get("held")?,
        })
    };
    Ok(rows.iter().map(from).collect::<Result<_, _>>()?)
}

/// The chosen servers, in their order.
pub async fn chosen(pool: &PgPool) -> Result<Vec<Chosen>, DbError> {
    let mut connection = pool.acquire().await?;
    chosen_in(&mut connection).await
}

/// The counted days from `first` on.
pub async fn days(pool: &PgPool, first: Date) -> Result<Vec<Day>, DbError> {
    let rows: Vec<(Uuid, Date, i32, i32)> = sqlx::query_as(
        "SELECT server_id, day, up_minutes, down_minutes FROM status_days WHERE day >= $1",
    )
    .bind(first)
    .fetch_all(pool)
    .await?;
    let day = |(server_id, day, up, down)| Day {
        server_id,
        day,
        up,
        down,
    };
    Ok(rows.into_iter().map(day).collect())
}

/// Those not over, and those that ended after `since`, the newest first.
pub async fn incidents(pool: &PgPool, since: OffsetDateTime) -> Result<Vec<Incident>, DbError> {
    let rows = sqlx::query(
        "SELECT i.id, i.title, i.state, i.began_at, i.ended_at, \
                u.state AS update_state, u.body, u.at \
         FROM status_incidents i JOIN status_updates u ON u.incident_id = i.id \
         WHERE i.ended_at IS NULL OR i.ended_at >= $1 \
         ORDER BY i.began_at DESC, i.id DESC, u.id DESC",
    )
    .bind(since)
    .fetch_all(pool)
    .await?;
    let mut found: Vec<Incident> = Vec::new();
    for row in &rows {
        let id: Uuid = row.try_get("id")?;
        if found.last().is_none_or(|last| last.id != id) {
            found.push(Incident {
                id,
                title: row.try_get("title")?,
                state: row.try_get("state")?,
                began_at: row.try_get("began_at")?,
                ended_at: row.try_get("ended_at")?,
                updates: Vec::new(),
            });
        }
        if let Some(incident) = found.last_mut() {
            incident.updates.push(Update {
                state: row.try_get("update_state")?,
                text: row.try_get("body")?,
                at: row.try_get("at")?,
            });
        }
    }
    Ok(found)
}

/// Maintenance banners for everyone that are not over at `now`, the first to begin first.
pub async fn maintenance(pool: &PgPool, now: OffsetDateTime) -> Result<Vec<Maintenance>, DbError> {
    let rows = sqlx::query(
        "SELECT b.title, b.body, b.starts_at, b.ends_at FROM extension_banners b \
         JOIN extensions e ON e.id = b.extension_id AND e.enabled AND 'banners' = ANY(e.grants) \
         WHERE b.kind = 'maintenance' AND b.node_id IS NULL AND b.template_id IS NULL \
           AND b.ends_at > $1 \
         ORDER BY b.starts_at, b.id",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    let from = |row: &PgRow| -> Result<Maintenance, sqlx::Error> {
        Ok(Maintenance {
            title: row.try_get("title")?,
            text: row.try_get("body")?,
            from: row.try_get("starts_at")?,
            until: row.try_get("ends_at")?,
        })
    };
    Ok(rows.iter().map(from).collect::<Result<_, _>>()?)
}

/// Makes the page's row if there is none, and holds it so that changes and counts take turns.
/// False when the extension is gone.
async fn hold(connection: &mut PgConnection) -> Result<bool, DbError> {
    sqlx::query(
        "INSERT INTO status_page (extension_id) SELECT id FROM extensions WHERE id = $1 \
         ON CONFLICT DO NOTHING",
    )
    .bind(EXTENSION)
    .execute(&mut *connection)
    .await?;
    let held = sqlx::query("SELECT 1 FROM status_page WHERE extension_id = $1 FOR UPDATE")
        .bind(EXTENSION)
        .fetch_optional(connection)
        .await?;
    Ok(held.is_some())
}

/// `note` is stored only when something changed.
pub async fn set_settings(pool: &PgPool, new: &Settings, note: &Note) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    if !hold(&mut tx).await? {
        return Ok(());
    }
    let done = sqlx::query(
        "UPDATE status_page SET is_on = $2, title = $3, body = $4, show_maintenance = $5, \
             indexed = $6 \
         WHERE extension_id = $1 AND (is_on, title, body, show_maintenance, indexed) \
             IS DISTINCT FROM ($2, $3, $4, $5, $6)",
    )
    .bind(EXTENSION)
    .bind(new.on)
    .bind(&new.title)
    .bind(&new.text)
    .bind(new.show_maintenance)
    .bind(new.indexed)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() > 0 {
        note.store(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Chooses these servers, in this order. Those that were chosen before keep their counts, and the
/// counts of the others are deleted. False when one of them is not a server.
pub async fn set_servers(
    pool: &PgPool,
    servers: &[(Uuid, String)],
    note: &Note,
) -> Result<bool, DbError> {
    let ids: Vec<Uuid> = servers.iter().map(|(id, _)| *id).collect();
    let labels: Vec<&str> = servers.iter().map(|(_, label)| label.as_str()).collect();
    let mut tx = pool.begin().await?;
    if !hold(&mut tx).await? {
        return Ok(false);
    }
    // Held, so that none is deleted before the choice is stored.
    let there = sqlx::query(
        "SELECT 1 FROM servers WHERE id = ANY($1) AND desired_state <> 'deleted' FOR KEY SHARE",
    )
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await?;
    if there.len() != ids.len() {
        return Ok(false);
    }
    let before: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT server_id, label FROM status_servers ORDER BY position, server_id")
            .fetch_all(&mut *tx)
            .await?;
    if before == servers {
        return Ok(true);
    }
    sqlx::query("DELETE FROM status_servers WHERE server_id <> ALL($1)")
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO status_servers (server_id, extension_id, position, label) \
         SELECT id, $1, position, label \
         FROM unnest($2::uuid[], $3::text[]) WITH ORDINALITY AS c (id, label, position) \
         ON CONFLICT (server_id) DO UPDATE SET position = excluded.position, \
             label = excluded.label",
    )
    .bind(EXTENSION)
    .bind(&ids)
    .bind(&labels)
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// At most 50 servers whose name has `search` in it, by name.
pub async fn search(pool: &PgPool, search: &str) -> Result<Vec<(Uuid, String)>, DbError> {
    Ok(sqlx::query_as(
        "SELECT id, name FROM servers WHERE desired_state <> 'deleted' \
         AND ($1 = '' OR strpos(lower(name), lower($1)) > 0) \
         ORDER BY lower(name), id LIMIT 50",
    )
    .bind(search)
    .fetch_all(pool)
    .await?)
}

#[derive(Debug, Eq, PartialEq)]
pub enum Posted {
    Done,
    NotFound,
    /// The incident has as many updates as it may.
    Full,
}

/// Opens an incident, or adds an update to the one with this ID.
pub async fn post_incident(
    pool: &PgPool,
    id: Uuid,
    new: bool,
    title: &str,
    state: &str,
    text: &str,
    note: &Note,
) -> Result<Posted, DbError> {
    let mut tx = pool.begin().await?;
    if !hold(&mut tx).await? {
        return Ok(Posted::NotFound);
    }
    let sql = if new {
        "INSERT INTO status_incidents (id, extension_id, title, state, ended_at) \
         VALUES ($1, $4, $2, $3, CASE WHEN $3 = 'resolved' THEN now() END)"
    } else {
        "UPDATE status_incidents SET title = $2, state = $3, \
             ended_at = CASE WHEN $3 = 'resolved' THEN coalesce(ended_at, now()) END \
         WHERE id = $1 AND extension_id = $4"
    };
    let done = sqlx::query(sql)
        .bind(id)
        .bind(title)
        .bind(state)
        .bind(EXTENSION)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Ok(Posted::NotFound);
    }
    let held: i64 =
        sqlx::query_scalar("SELECT count(*) FROM status_updates WHERE incident_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if held >= UPDATES {
        return Ok(Posted::Full);
    }
    sqlx::query(
        "INSERT INTO status_updates (id, incident_id, state, body) VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(id)
    .bind(state)
    .bind(text)
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Posted::Done)
}

/// False when there is no such incident. `note` gets its title.
pub async fn remove_incident(pool: &PgPool, id: Uuid, note: Note) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let title: Option<String> =
        sqlx::query_scalar("DELETE FROM status_incidents WHERE id = $1 RETURNING title")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(title) = title else {
        return Ok(false);
    };
    note.with("incident", title).store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// A minute that is being counted.
pub struct Counting {
    tx: Transaction<'static, Postgres>,
    pub show_maintenance: bool,
    pub chosen: Vec<Chosen>,
}

/// Takes the minute that begins at `minute`, unless it or a later one has been counted, or the
/// extension is off.
pub async fn begin_count(
    pool: &PgPool,
    minute: OffsetDateTime,
) -> Result<Option<Counting>, DbError> {
    let mut tx = pool.begin().await?;
    let show: Option<bool> = sqlx::query_scalar(
        "UPDATE status_page p SET counted_to = $1 FROM extensions e \
         WHERE e.id = p.extension_id AND e.enabled AND 'status' = ANY(e.grants) \
           AND (p.counted_to IS NULL OR p.counted_to < $1) \
         RETURNING p.show_maintenance",
    )
    .bind(minute)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(show_maintenance) = show else {
        return Ok(None);
    };
    let chosen = chosen_in(&mut tx).await?;
    Ok(Some(Counting {
        tx,
        show_maintenance,
        chosen,
    }))
}

impl Counting {
    /// Adds the minute to `day`, and drops the days that are older than 90.
    pub async fn store(mut self, day: Date, counted: &[Counted]) -> Result<(), DbError> {
        let ids: Vec<Uuid> = counted.iter().map(|one| one.server_id).collect();
        let up: Vec<Option<bool>> = counted.iter().map(|one| one.up).collect();
        let was_up: Vec<bool> = counted.iter().map(|one| one.was_up).collect();
        sqlx::query(
            "INSERT INTO status_days AS d (server_id, day, up_minutes, down_minutes) \
             SELECT c.id, $1, c.up::int, (NOT c.up)::int \
             FROM unnest($2::uuid[], $3::bool[]) AS c (id, up) \
             JOIN status_servers s ON s.server_id = c.id \
             WHERE c.up IS NOT NULL \
             ON CONFLICT (server_id, day) DO UPDATE SET \
                 up_minutes = d.up_minutes + excluded.up_minutes, \
                 down_minutes = d.down_minutes + excluded.down_minutes",
        )
        .bind(day)
        .bind(&ids)
        .bind(&up)
        .execute(&mut *self.tx)
        .await?;
        sqlx::query(
            "UPDATE status_servers s SET was_up = c.was_up \
             FROM unnest($1::uuid[], $2::bool[]) AS c (id, was_up) \
             WHERE s.server_id = c.id AND s.was_up <> c.was_up",
        )
        .bind(&ids)
        .bind(&was_up)
        .execute(&mut *self.tx)
        .await?;
        sqlx::query("DELETE FROM status_days WHERE day < $1")
            .bind(day - Duration::days(89))
            .execute(&mut *self.tx)
            .await?;
        self.tx.commit().await?;
        Ok(())
    }
}
