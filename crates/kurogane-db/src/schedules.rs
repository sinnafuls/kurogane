//! Schedules and their runs, as `docs/api/schedules.md` describes them. Every time comes from
//! the caller, so that nothing here depends on the database's clock.

use std::collections::HashMap;

use kurogane_core::schedules::{RunStatus, Schedule, ScheduleRun, ScheduleTask, TaskKind};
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

macro_rules! select_schedules {
    ($rest:literal) => {
        concat!(
            "SELECT s.id, s.name, s.cron, s.time_zone, s.enabled, s.next_at, s.created_at, \
                    (SELECT jsonb_agg(jsonb_build_object('kind', t.kind, 'value', t.value, \
                            'delay_seconds', t.delay_seconds) ORDER BY t.position)::text \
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
        cron: row.try_get("cron")?,
        time_zone: row.try_get("time_zone")?,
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

/// A step that is not in `grants` keeps those it was saved with.
async fn write_tasks(
    db: &mut PgConnection,
    id: Uuid,
    tasks: &[ScheduleTask],
    grants: &Grants,
) -> Result<(), sqlx::Error> {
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
        sqlx::query(
            "INSERT INTO schedule_tasks \
                 (schedule_id, position, kind, value, delay_seconds, grants) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(id)
        .bind(position)
        .bind(word(task.kind)?)
        .bind(&task.value)
        .bind(task.delay_seconds)
        .bind(kept.map(Vec::as_slice).unwrap_or_default())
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
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO schedules (id, server_id, name, cron, time_zone, enabled, next_at, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(schedule.id)
    .bind(server_id)
    .bind(&schedule.name)
    .bind(&schedule.cron)
    .bind(&schedule.time_zone)
    .bind(schedule.enabled)
    .bind(schedule.next_at)
    .bind(schedule.created_at)
    .execute(&mut *tx)
    .await?;
    write_tasks(tx, schedule.id, &schedule.tasks, grants).await?;
    Ok(())
}

/// Stores a new schedule. False when the server has as many as it may, or is gone.
pub async fn create(
    pool: &PgPool,
    server_id: Uuid,
    schedule: &Schedule,
    grants: &Grants,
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
    insert(&mut tx, server_id, schedule, grants).await?;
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
    pub async fn save(mut self, grants: &Grants, note: &Note) -> Result<Schedule, DbError> {
        let schedule = &self.schedule;
        sqlx::query(
            "UPDATE schedules SET name = $2, cron = $3, time_zone = $4, enabled = $5, \
                    next_at = $6 WHERE id = $1",
        )
        .bind(schedule.id)
        .bind(&schedule.name)
        .bind(&schedule.cron)
        .bind(&schedule.time_zone)
        .bind(schedule.enabled)
        .bind(schedule.next_at)
        .execute(&mut *self.tx)
        .await?;
        write_tasks(&mut self.tx, schedule.id, &schedule.tasks, grants).await?;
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
        let tasks = &self.schedule.tasks;
        let run = insert_run(&mut self.tx, self.schedule.id, None, tasks, now, false).await?;
        if run.is_some() {
            note.store(&mut self.tx).await?;
            self.tx.commit().await?;
        }
        Ok(run)
    }
}

/// Adds a run and drops those beyond the latest. `None` when it is there already: one for that
/// time, or one that is still running.
async fn insert_run(
    db: &mut PgConnection,
    schedule_id: Uuid,
    scheduled_for: Option<OffsetDateTime>,
    tasks: &[ScheduleTask],
    now: OffsetDateTime,
    missed: bool,
) -> Result<Option<ScheduleRun>, DbError> {
    let delay = tasks.first().map_or(0, |task| task.delay_seconds);
    let status = if missed {
        RunStatus::Missed
    } else {
        RunStatus::Running
    };
    let json = serde_json::to_string(tasks).map_err(|e| sqlx::Error::Encode(e.into()))?;
    let row = sqlx::query(concat!(
        "INSERT INTO schedule_runs \
             (id, schedule_id, scheduled_for, tasks, next_task_at, status, created_at, finished_at) \
         VALUES ($1, $2, $3, $4::jsonb, $5, $6, $7, $8) ON CONFLICT DO NOTHING RETURNING ",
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
    .fetch_optional(&mut *db)
    .await?;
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
            let (id, tasks) = (self.schedule.id, &self.schedule.tasks);
            insert_run(&mut self.tx, id, Some(time), tasks, now, missed).await?;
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
}

pub async fn steps(pool: &PgPool, now: OffsetDateTime) -> Result<Vec<Step>, DbError> {
    let rows = sqlx::query(
        "SELECT r.id, r.schedule_id, s.name, s.server_id, r.tasks::text AS tasks, r.tasks_begun \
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
