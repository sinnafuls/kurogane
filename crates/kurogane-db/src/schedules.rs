//! Schedules and their runs, as `docs/api/schedules.md` describes them. Every time comes from
//! the caller, so that nothing here depends on the database's clock.

use std::collections::HashMap;

use kurogane_core::schedules::{
    Condition, RunStatus, Schedule, ScheduleRun, ScheduleTask, TaskKind, Trigger,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Row, Transaction, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note};

/// The most schedules one server can have.
pub const PER_SERVER: i64 = 50;
/// The runs of each that are kept.
pub const RUNS_KEPT: i64 = 20;
/// Crashes in a row, each soon after a start by the schedule, that hold it.
const HELD_AT: i16 = 3;
/// What `runs_per_hour` is counted over, and how often an event past it is listed.
const HOUR: time::Duration = time::Duration::hours(1);

macro_rules! select_schedules {
    ($rest:literal) => {
        concat!(
            "SELECT s.id, s.name, s.trigger, s.cron, s.time_zone, s.conditions::text AS conditions, \
                    s.cooldown_seconds, s.runs_per_hour, s.enabled, s.next_at, s.created_at, \
                    s.crashes_in_a_row >= 3 AS held, \
                    (SELECT jsonb_agg(jsonb_strip_nulls(jsonb_build_object('id', t.id, \
                            'kind', t.kind, 'value', t.value, 'delay_seconds', t.delay_seconds, \
                            'address_hint', t.address_hint)) ORDER BY t.position)::text \
                     FROM schedule_tasks t WHERE t.schedule_id = s.id) AS tasks \
             FROM schedules s ",
            $rest
        )
    };
}

macro_rules! run_columns {
    () => {
        "id, schedule_id, status, scheduled_for, tasks_begun, error, created_at, finished_at"
    };
}

fn decode<T: DeserializeOwned>(json: &str) -> Result<T, sqlx::Error> {
    serde_json::from_str(json).map_err(|e| sqlx::Error::Decode(e.into()))
}

fn word(value: impl Serialize) -> Result<String, sqlx::Error> {
    match serde_json::to_value(value) {
        Ok(Value::String(word)) => Ok(word),
        other => Err(sqlx::Error::Encode(format!("not a word: {other:?}").into())),
    }
}

fn schedule_from_row(row: &PgRow) -> Result<Schedule, sqlx::Error> {
    let tasks: Option<String> = row.try_get("tasks")?;
    Ok(Schedule {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        trigger: serde_json::from_value(Value::String(row.try_get("trigger")?))
            .map_err(|e| sqlx::Error::Decode(e.into()))?,
        cron: row.try_get("cron")?,
        time_zone: row.try_get("time_zone")?,
        conditions: decode(row.try_get("conditions")?)?,
        cooldown_seconds: row.try_get("cooldown_seconds")?,
        runs_per_hour: row.try_get("runs_per_hour")?,
        held: row.try_get("held")?,
        enabled: row.try_get("enabled")?,
        tasks: tasks
            .as_deref()
            .map(decode)
            .transpose()?
            .unwrap_or_default(),
        next_at: row.try_get("next_at")?,
        last_run: None,
        created_at: row.try_get("created_at")?,
    })
}

fn run_from_row(row: &PgRow) -> Result<ScheduleRun, sqlx::Error> {
    let status: String = row.try_get("status")?;
    Ok(ScheduleRun {
        id: row.try_get("id")?,
        status: serde_json::from_value::<RunStatus>(Value::String(status))
            .map_err(|e| sqlx::Error::Decode(e.into()))?,
        scheduled_for: row.try_get("scheduled_for")?,
        tasks_begun: row.try_get("tasks_begun")?,
        error: row.try_get("error")?,
        created_at: row.try_get("created_at")?,
        finished_at: row.try_get("finished_at")?,
    })
}

async fn add_last_runs(db: &mut PgConnection, schedules: &mut [Schedule]) -> Result<(), DbError> {
    let ids: Vec<Uuid> = schedules.iter().map(|schedule| schedule.id).collect();
    let rows = sqlx::query(concat!(
        "SELECT DISTINCT ON (schedule_id) ",
        run_columns!(),
        " FROM schedule_runs WHERE schedule_id = ANY($1) \
         ORDER BY schedule_id, created_at DESC, id DESC"
    ))
    .bind(ids)
    .fetch_all(db)
    .await?;
    for row in &rows {
        let id: Uuid = row.try_get("schedule_id")?;
        let run = run_from_row(row)?;
        if let Some(schedule) = schedules.iter_mut().find(|schedule| schedule.id == id) {
            schedule.last_run = Some(run);
        }
    }
    Ok(())
}

/// Whether a step of this value was saved by someone who had every one of `grants` in view.
pub async fn saved_with(
    pool: &PgPool,
    schedule_id: Uuid,
    value: &str,
    grants: &[String],
) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM schedule_tasks \
             WHERE schedule_id = $1 AND kind = 'extension' AND value = $2 AND grants @> $3)",
    )
    .bind(schedule_id)
    .bind(value)
    .bind(grants)
    .fetch_one(pool)
    .await?)
}

/// A server's schedules, oldest first.
pub async fn list(pool: &PgPool, server_id: Uuid) -> Result<Vec<Schedule>, DbError> {
    let mut db = pool.acquire().await?;
    let rows = sqlx::query(select_schedules!(
        "WHERE s.server_id = $1 ORDER BY s.created_at, s.id"
    ))
    .bind(server_id)
    .fetch_all(&mut *db)
    .await?;
    let mut found = rows
        .iter()
        .map(schedule_from_row)
        .collect::<Result<Vec<_>, _>>()?;
    add_last_runs(&mut db, &mut found).await?;
    Ok(found)
}

/// The latest runs of a server's schedule, newest first. `None` when it has no such schedule.
pub async fn runs(
    pool: &PgPool,
    server_id: Uuid,
    id: Uuid,
) -> Result<Option<Vec<ScheduleRun>>, DbError> {
    let known = sqlx::query("SELECT 1 FROM schedules WHERE id = $1 AND server_id = $2")
        .bind(id)
        .bind(server_id)
        .fetch_optional(pool)
        .await?;
    if known.is_none() {
        return Ok(None);
    }
    let rows = sqlx::query(concat!(
        "SELECT ",
        run_columns!(),
        " FROM schedule_runs WHERE schedule_id = $1 ORDER BY created_at DESC, id DESC LIMIT $2"
    ))
    .bind(id)
    .bind(RUNS_KEPT)
    .fetch_all(pool)
    .await?;
    Ok(Some(
        rows.iter()
            .map(run_from_row)
            .collect::<Result<Vec<_>, _>>()?,
    ))
}

/// The grants each extension had when whoever saves a step of its was checked against them, by
/// the step's value.
pub type Grants = HashMap<String, Vec<String>>;

/// The address and the secret of a webhook, encrypted.
#[derive(Clone, Default)]
pub struct Sealed {
    pub address: Option<Vec<u8>>,
    pub secret: Option<Vec<u8>>,
}

type SealedRow = (Uuid, Option<Vec<u8>>, Option<Vec<u8>>);

/// Those of the webhooks whose address is set now, by the task's ID.
pub type Webhooks = HashMap<Uuid, Sealed>;

/// A step that is not in `grants` keeps those it was saved with, and a webhook that is not in
/// `webhooks` its address and secret.
async fn write_tasks(
    db: &mut PgConnection,
    id: Uuid,
    tasks: &[ScheduleTask],
    grants: &Grants,
    webhooks: &Webhooks,
) -> Result<(), sqlx::Error> {
    let kept_webhooks: Vec<SealedRow> = sqlx::query_as(
        "SELECT id, address, secret FROM schedule_tasks \
         WHERE schedule_id = $1 AND kind = 'webhook'",
    )
    .bind(id)
    .fetch_all(&mut *db)
    .await?;
    let kept_webhooks: Webhooks = kept_webhooks
        .into_iter()
        .map(|(task, address, secret)| (task, Sealed { address, secret }))
        .collect();
    let before: Vec<(String, Vec<String>)> = sqlx::query_as(
        "SELECT value, grants FROM schedule_tasks WHERE schedule_id = $1 AND kind = 'extension'",
    )
    .bind(id)
    .fetch_all(&mut *db)
    .await?;
    let before: Grants = before.into_iter().collect();
    sqlx::query("DELETE FROM schedule_tasks WHERE schedule_id = $1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    for (position, task) in (1_i16..).zip(tasks) {
        let kept = grants.get(&task.value).or_else(|| before.get(&task.value));
        let kept = kept.filter(|_| task.kind == TaskKind::Extension);
        let task_id = task.id.unwrap_or_else(Uuid::now_v7);
        let sealed = webhooks
            .get(&task_id)
            .or_else(|| kept_webhooks.get(&task_id))
            .filter(|_| task.kind == TaskKind::Webhook);
        sqlx::query(
            "INSERT INTO schedule_tasks \
                 (schedule_id, position, kind, value, delay_seconds, grants, id, address, secret, \
                  address_hint) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(id)
        .bind(position)
        .bind(word(task.kind)?)
        .bind(&task.value)
        .bind(task.delay_seconds)
        .bind(kept.map(Vec::as_slice).unwrap_or_default())
        .bind(task_id)
        .bind(sealed.and_then(|sealed| sealed.address.as_deref()))
        .bind(sealed.and_then(|sealed| sealed.secret.as_deref()))
        .bind(&task.address_hint)
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

pub(crate) async fn insert(
    tx: &mut PgConnection,
    server_id: Uuid,
    schedule: &Schedule,
    grants: &Grants,
    webhooks: &Webhooks,
) -> Result<(), DbError> {
    let conditions =
        serde_json::to_string(&schedule.conditions).map_err(|e| sqlx::Error::Encode(e.into()))?;
    sqlx::query(
        "INSERT INTO schedules (id, server_id, name, cron, time_zone, enabled, next_at, created_at, \
                                trigger, conditions, cooldown_seconds, runs_per_hour) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::jsonb, $11, $12)",
    )
    .bind(schedule.id)
    .bind(server_id)
    .bind(&schedule.name)
    .bind(&schedule.cron)
    .bind(&schedule.time_zone)
    .bind(schedule.enabled)
    .bind(schedule.next_at)
    .bind(schedule.created_at)
    .bind(schedule.trigger.as_str())
    .bind(conditions)
    .bind(schedule.cooldown_seconds)
    .bind(schedule.runs_per_hour)
    .execute(&mut *tx)
    .await?;
    write_tasks(tx, schedule.id, &schedule.tasks, grants, webhooks).await?;
    Ok(())
}

/// Stores a new schedule. False when the server has as many as it may, or is gone.
pub async fn create(
    pool: &PgPool,
    server_id: Uuid,
    schedule: &Schedule,
    grants: &Grants,
    webhooks: &Webhooks,
    note: &Note,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    // So that two made at once are counted one after the other.
    let server = sqlx::query("SELECT 1 FROM servers WHERE id = $1 FOR NO KEY UPDATE")
        .bind(server_id)
        .fetch_optional(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM schedules WHERE server_id = $1")
        .bind(server_id)
        .fetch_one(&mut *tx)
        .await?;
    if server.is_none() || count >= PER_SERVER {
        return Ok(false);
    }
    insert(&mut tx, server_id, schedule, grants, webhooks).await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// A schedule locked against other changes and against firing, so that what was decided from it
/// still holds when it is stored. Dropping it changes nothing.
pub struct Change {
    tx: Transaction<'static, Postgres>,
    pub schedule: Schedule,
}

/// `None` when the server has no such schedule.
pub async fn begin(pool: &PgPool, server_id: Uuid, id: Uuid) -> Result<Option<Change>, DbError> {
    let mut tx = pool.begin().await?;
    let locked = sqlx::query("SELECT 1 FROM schedules WHERE id = $1 AND server_id = $2 FOR UPDATE")
        .bind(id)
        .bind(server_id)
        .fetch_optional(&mut *tx)
        .await?;
    if locked.is_none() {
        return Ok(None);
    }
    // Read after the lock, so that the tasks are those of the last change.
    let row = sqlx::query(select_schedules!("WHERE s.id = $1"))
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let mut found = [schedule_from_row(&row)?];
    add_last_runs(&mut tx, &mut found).await?;
    let [schedule] = found;
    Ok(Some(Change { tx, schedule }))
}

impl Change {
    /// For what has to be read while the schedule is locked. Asking the pool for a second
    /// connection then could leave every request waiting for one.
    pub fn connection(&mut self) -> &mut PgConnection {
        &mut self.tx
    }

    /// Stores the schedule as it is now.
    pub async fn save(
        mut self,
        grants: &Grants,
        webhooks: &Webhooks,
        note: &Note,
    ) -> Result<Schedule, DbError> {
        // Someone has looked at it, so a hold is over.
        self.schedule.held = false;
        let schedule = &self.schedule;
        let conditions = serde_json::to_string(&schedule.conditions)
            .map_err(|e| sqlx::Error::Encode(e.into()))?;
        sqlx::query(
            "UPDATE schedules SET name = $2, cron = $3, time_zone = $4, enabled = $5, \
                    next_at = $6, trigger = $7, conditions = $8::jsonb, cooldown_seconds = $9, \
                    runs_per_hour = $10, revived = false, crashes_in_a_row = 0 \
             WHERE id = $1",
        )
        .bind(schedule.id)
        .bind(&schedule.name)
        .bind(&schedule.cron)
        .bind(&schedule.time_zone)
        .bind(schedule.enabled)
        .bind(schedule.next_at)
        .bind(schedule.trigger.as_str())
        .bind(conditions)
        .bind(schedule.cooldown_seconds)
        .bind(schedule.runs_per_hour)
        .execute(&mut *self.tx)
        .await?;
        write_tasks(&mut self.tx, schedule.id, &schedule.tasks, grants, webhooks).await?;
        note.store(&mut self.tx).await?;
        self.tx.commit().await?;
        Ok(self.schedule)
    }

    pub async fn delete(mut self, note: &Note) -> Result<(), DbError> {
        sqlx::query("DELETE FROM schedules WHERE id = $1")
            .bind(self.schedule.id)
            .execute(&mut *self.tx)
            .await?;
        note.store(&mut self.tx).await?;
        self.tx.commit().await?;
        Ok(())
    }

    /// Starts a run by hand. `None` while one is running.
    pub async fn run(
        mut self,
        now: OffsetDateTime,
        note: &Note,
    ) -> Result<Option<ScheduleRun>, DbError> {
        let new = NewRun {
            schedule_id: self.schedule.id,
            scheduled_for: None,
            tasks: &self.schedule.tasks,
            now,
            event: None,
            detail: None,
            missed: None,
        };
        let run = insert_run(&mut self.tx, new).await?;
        if run.is_some() {
            sqlx::query(
                "UPDATE schedules SET revived = false, crashes_in_a_row = 0, \
                        began = array_append(ARRAY(SELECT t FROM unnest(began) t WHERE t > $2), $3) \
                 WHERE id = $1",
            )
            .bind(self.schedule.id)
            .bind(now - HOUR)
            .bind(now)
            .execute(&mut *self.tx)
            .await?;
            note.store(&mut self.tx).await?;
            self.tx.commit().await?;
        }
        Ok(run)
    }
}

struct NewRun<'a> {
    schedule_id: Uuid,
    /// The time, or the event, that it is for. None by hand.
    scheduled_for: Option<OffsetDateTime>,
    tasks: &'a [ScheduleTask],
    now: OffsetDateTime,
    event: Option<Trigger>,
    detail: Option<&'a str>,
    /// Only listed, with why when there is more to say than that its time was missed.
    missed: Option<Option<&'a str>>,
}

/// Adds a run and drops those beyond the latest. `None` when it is there already: one for that
/// time, or one that is still running.
async fn insert_run(
    db: &mut PgConnection,
    new: NewRun<'_>,
) -> Result<Option<ScheduleRun>, DbError> {
    let NewRun {
        schedule_id,
        scheduled_for,
        tasks,
        now,
        ..
    } = new;
    let missed = new.missed.is_some();
    let delay = tasks.first().map_or(0, |task| task.delay_seconds);
    let status = if missed {
        RunStatus::Missed
    } else {
        RunStatus::Running
    };
    let json = serde_json::to_string(tasks).map_err(|e| sqlx::Error::Encode(e.into()))?;
    let row = sqlx::query(concat!(
        "INSERT INTO schedule_runs \
             (id, schedule_id, scheduled_for, tasks, next_task_at, status, created_at, finished_at, \
              event, detail, error) \
         VALUES ($1, $2, $3, $4::jsonb, $5, $6, $7, $8, $9, $10, $11) ON CONFLICT DO NOTHING \
         RETURNING ",
        run_columns!()
    ))
    .bind(Uuid::now_v7())
    .bind(schedule_id)
    .bind(scheduled_for)
    .bind(json)
    .bind((!missed).then(|| now + time::Duration::seconds(delay.into())))
    .bind(word(status)?)
    .bind(now)
    .bind(missed.then_some(now))
    .bind(new.event.map(Trigger::as_str))
    .bind(new.detail)
    .bind(new.missed.flatten())
    .fetch_optional(&mut *db)
    .await?;
    if let Some(row) = row.as_ref().filter(|_| !missed) {
        sqlx::query(
            "INSERT INTO schedule_run_webhooks (run_id, task_id, address, secret) \
             SELECT $1, id, address, secret FROM schedule_tasks \
             WHERE schedule_id = $2 AND kind = 'webhook'",
        )
        .bind(row.try_get::<Uuid, _>("id")?)
        .bind(schedule_id)
        .execute(&mut *db)
        .await?;
    }
    sqlx::query(
        "DELETE FROM schedule_runs WHERE schedule_id = $1 AND status <> 'running' AND id NOT IN \
             (SELECT id FROM schedule_runs WHERE schedule_id = $1 \
              ORDER BY created_at DESC, id DESC LIMIT $2)",
    )
    .bind(schedule_id)
    .bind(RUNS_KEPT)
    .execute(db)
    .await?;
    Ok(row.as_ref().map(run_from_row).transpose()?)
}

/// The schedules whose time has come.
pub async fn due(pool: &PgPool, now: OffsetDateTime) -> Result<Vec<Uuid>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT id FROM schedules WHERE next_at <= $1 ORDER BY next_at")
            .bind(now)
            .fetch_all(pool)
            .await?,
    )
}

/// A schedule whose time has come, held by the one panel that deals with it.
pub struct Due {
    tx: Transaction<'static, Postgres>,
    pub schedule: Schedule,
    /// The first of its times that has not been dealt with.
    pub since: OffsetDateTime,
    pub suspended: bool,
    /// A run of it is still running.
    pub running: bool,
}

/// `None` when its time has not come, or someone else holds it.
pub async fn claim(pool: &PgPool, id: Uuid, now: OffsetDateTime) -> Result<Option<Due>, DbError> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT s.next_at, v.suspended FROM schedules s JOIN servers v ON v.id = s.server_id \
         WHERE s.id = $1 AND s.next_at <= $2 FOR UPDATE OF s SKIP LOCKED",
    )
    .bind(id)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let found = sqlx::query(select_schedules!("WHERE s.id = $1"))
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let running = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM schedule_runs \
                        WHERE schedule_id = $1 AND status = 'running')",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    Ok(Some(Due {
        since: row.try_get("next_at")?,
        suspended: row.try_get("suspended")?,
        schedule: schedule_from_row(&found)?,
        running,
        tx,
    }))
}

impl Due {
    /// In one step, records `run` (the time it is for, and whether it is only listed as
    /// missed) and moves the schedule on to `next_at`.
    pub async fn advance(
        mut self,
        run: Option<(OffsetDateTime, bool)>,
        next_at: Option<OffsetDateTime>,
        now: OffsetDateTime,
    ) -> Result<(), DbError> {
        if let Some((time, missed)) = run {
            let new = NewRun {
                schedule_id: self.schedule.id,
                scheduled_for: Some(time),
                tasks: &self.schedule.tasks,
                now,
                event: None,
                detail: None,
                missed: missed.then_some(None),
            };
            insert_run(&mut self.tx, new).await?;
        }
        sqlx::query("UPDATE schedules SET next_at = $2 WHERE id = $1")
            .bind(self.schedule.id)
            .bind(next_at)
            .execute(&mut *self.tx)
            .await?;
        self.tx.commit().await?;
        Ok(())
    }
}

/// A run whose next step has come.
pub struct Step {
    pub run_id: Uuid,
    pub schedule_id: Uuid,
    pub schedule_name: String,
    pub server_id: Uuid,
    /// As they were when it fired.
    pub tasks: Vec<ScheduleTask>,
    pub begun: i16,
    /// What its schedule fires on.
    pub trigger: Trigger,
    /// What fired this run. None by time or by hand.
    pub event: Option<String>,
    pub detail: Option<String>,
    pub created_at: OffsetDateTime,
}

pub async fn steps(pool: &PgPool, now: OffsetDateTime) -> Result<Vec<Step>, DbError> {
    let rows = sqlx::query(
        "SELECT r.id, r.schedule_id, s.name, s.server_id, r.tasks::text AS tasks, r.tasks_begun, \
                s.trigger, r.event, r.detail, r.created_at \
         FROM schedule_runs r JOIN schedules s ON s.id = r.schedule_id \
         WHERE r.status = 'running' AND r.next_task_at <= $1 ORDER BY r.next_task_at",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let tasks: String = row.try_get("tasks")?;
            Ok(Step {
                run_id: row.try_get("id")?,
                schedule_id: row.try_get("schedule_id")?,
                schedule_name: row.try_get("name")?,
                server_id: row.try_get("server_id")?,
                tasks: decode(&tasks)?,
                begun: row.try_get("tasks_begun")?,
                trigger: serde_json::from_value(Value::String(row.try_get("trigger")?))
                    .map_err(|e| sqlx::Error::Decode(e.into()))?,
                event: row.try_get("event")?,
                detail: row.try_get("detail")?,
                created_at: row.try_get("created_at")?,
            })
        })
        .collect()
}

/// Counts a task as begun before it is sent, so that none is sent twice. Until `held`, the run
/// is left to whoever sends it. False when someone else was first.
pub async fn begin_task(
    pool: &PgPool,
    step: &Step,
    now: OffsetDateTime,
    held: OffsetDateTime,
) -> Result<bool, DbError> {
    let done = sqlx::query(
        "UPDATE schedule_runs SET tasks_begun = $2 + 1, next_task_at = $4 \
         WHERE id = $1 AND status = 'running' AND tasks_begun = $2 AND next_task_at <= $3",
    )
    .bind(step.run_id)
    .bind(step.begun)
    .bind(now)
    .bind(held)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Says when the task after the `begun`th is to be sent.
pub async fn next_task(
    pool: &PgPool,
    run_id: Uuid,
    begun: i16,
    at: OffsetDateTime,
) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE schedule_runs SET next_task_at = $3 \
         WHERE id = $1 AND status = 'running' AND tasks_begun = $2",
    )
    .bind(run_id)
    .bind(begun)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Ends a run that has begun `begun` tasks, as failed when there is an error.
pub async fn finish(
    pool: &PgPool,
    run_id: Uuid,
    begun: i16,
    error: Option<&str>,
    now: OffsetDateTime,
) -> Result<(), DbError> {
    let status = if error.is_some() {
        RunStatus::Failed
    } else {
        RunStatus::Succeeded
    };
    sqlx::query(
        "UPDATE schedule_runs SET status = $3, error = $4, finished_at = $5, next_task_at = NULL \
         WHERE id = $1 AND status = 'running' AND tasks_begun = $2",
    )
    .bind(run_id)
    .bind(begun)
    .bind(word(status)?)
    .bind(error)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// What is being done with a server that rules out a task: its install, deletion or restore.
pub async fn busy(pool: &PgPool, server_id: Uuid) -> Result<Option<String>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT kind FROM jobs WHERE server_id = $1 AND status IN ('pending', 'running') \
           AND kind IN ('install', 'reinstall', 'delete', 'restore', 'move', 'import', 'clone') LIMIT 1",
    )
    .bind(server_id)
    .fetch_optional(pool)
    .await?)
}

/// The webhook of one task of a run.
pub async fn run_webhook(pool: &PgPool, run_id: Uuid, task_id: Uuid) -> Result<Sealed, DbError> {
    let row: Option<SealedRow> = sqlx::query_as(
        "SELECT task_id, address, secret FROM schedule_run_webhooks WHERE run_id = $1 AND task_id = $2",
    )
    .bind(run_id)
    .bind(task_id)
    .fetch_optional(pool)
    .await?;
    Ok(
        row.map_or_else(Sealed::default, |(_, address, secret)| Sealed {
            address,
            secret,
        }),
    )
}

/// Clears the addresses and secrets of webhooks, for when the key to them is lost. Returns how
/// many steps had one.
pub async fn forget_secrets(connection: &mut PgConnection) -> Result<u64, DbError> {
    sqlx::query("UPDATE schedule_run_webhooks SET address = NULL, secret = NULL")
        .execute(&mut *connection)
        .await?;
    let done = sqlx::query(
        "UPDATE schedule_tasks SET address = NULL, secret = NULL \
         WHERE address IS NOT NULL OR secret IS NOT NULL",
    )
    .execute(connection)
    .await?;
    Ok(done.rows_affected())
}

/// The schedules of a server that fire on `trigger`, also those that are off.
pub async fn listening(
    pool: &PgPool,
    server_id: Uuid,
    trigger: Trigger,
) -> Result<Vec<Uuid>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM schedules WHERE server_id = $1 AND trigger = $2 ORDER BY created_at, id",
    )
    .bind(server_id)
    .bind(trigger.as_str())
    .fetch_all(pool)
    .await?)
}

/// An event of a server, as one of its schedules hears of it.
pub struct Event<'a> {
    pub trigger: Trigger,
    /// When it happened.
    pub at: OffsetDateTime,
    pub now: OffsetDateTime,
    pub detail: Option<&'a str>,
}

/// Records a run for an event, if the schedule's conditions and limits let it. The lock on the
/// schedule makes two events at once be counted one after the other.
pub async fn on_event(
    pool: &PgPool,
    id: Uuid,
    event: &Event<'_>,
    holds: impl Fn(&[Condition]) -> bool,
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT s.enabled, v.suspended, s.began, s.limit_listed_at, s.revived, \
                s.crashes_in_a_row \
         FROM schedules s JOIN servers v ON v.id = s.server_id \
         WHERE s.id = $1 AND s.trigger = $2 FOR UPDATE OF s",
    )
    .bind(id)
    .bind(event.trigger.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(());
    };
    let mut crashes: i16 = row.try_get("crashes_in_a_row")?;
    // Counted also when nothing is run for this crash.
    if event.trigger == Trigger::ServerCrashed && row.try_get("revived")? {
        crashes = crashes.saturating_add(1);
        sqlx::query("UPDATE schedules SET revived = false, crashes_in_a_row = $2 WHERE id = $1")
            .bind(id)
            .bind(crashes)
            .execute(&mut *tx)
            .await?;
    }
    let found = sqlx::query(select_schedules!("WHERE s.id = $1"))
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let schedule = schedule_from_row(&found)?;
    let running: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM schedule_runs \
                        WHERE schedule_id = $1 AND status = 'running')",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let began: Vec<OffsetDateTime> = row.try_get("began")?;
    let cooldown = time::Duration::seconds(schedule.cooldown_seconds.unwrap_or_default().into());
    let wanted = row.try_get("enabled")?
        && !row.try_get("suspended")?
        && crashes < HELD_AT
        && !running
        && began
            .iter()
            .max()
            .is_none_or(|last| event.now - *last >= cooldown)
        && holds(&schedule.conditions);
    if !wanted {
        tx.commit().await?;
        return Ok(());
    }
    let mut recent: Vec<OffsetDateTime> = began
        .into_iter()
        .filter(|began| event.now - *began < HOUR)
        .collect();
    let most = schedule.runs_per_hour.unwrap_or_default();
    let past = recent.len() >= usize::try_from(most).unwrap_or_default();
    let listed: Option<OffsetDateTime> = row.try_get("limit_listed_at")?;
    if past && listed.is_some_and(|listed| event.now - listed < HOUR) {
        tx.commit().await?;
        return Ok(());
    }
    let why = format!("It may run at most {most} times in 60 minutes.");
    let new = NewRun {
        schedule_id: id,
        scheduled_for: Some(event.at),
        tasks: &schedule.tasks,
        now: event.now,
        event: Some(event.trigger),
        detail: event.detail,
        missed: past.then_some(Some(why.as_str())),
    };
    if insert_run(&mut tx, new).await?.is_some() {
        let update = if past {
            sqlx::query("UPDATE schedules SET limit_listed_at = $2 WHERE id = $1")
                .bind(id)
                .bind(event.now)
        } else {
            recent.push(event.now);
            sqlx::query("UPDATE schedules SET began = $2 WHERE id = $1")
                .bind(id)
                .bind(recent)
        };
        update.execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// The server has been running for long enough: no crash counts against its schedules.
pub async fn settled(pool: &PgPool, server_id: Uuid) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE schedules SET revived = false, crashes_in_a_row = 0 \
         WHERE server_id = $1 AND (revived OR crashes_in_a_row > 0)",
    )
    .bind(server_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// As [`settled`], for every server that has been running for 10 minutes at `now`.
pub async fn settle_due(pool: &PgPool, now: OffsetDateTime) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE schedules s SET revived = false, crashes_in_a_row = 0 FROM servers v \
         WHERE v.id = s.server_id AND (s.revived OR s.crashes_in_a_row > 0) \
           AND v.observed_state = 'running' \
           AND v.state_changed_at <= $1 - interval '10 minutes'",
    )
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// Notes that the schedule is starting the server, or with `false` that it did not after all.
pub async fn revived(pool: &PgPool, id: Uuid, revived: bool) -> Result<(), DbError> {
    sqlx::query("UPDATE schedules SET revived = $2 WHERE id = $1")
        .bind(id)
        .bind(revived)
        .execute(pool)
        .await?;
    Ok(())
}
