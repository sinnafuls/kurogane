//! Resource history, its marks and the alerts on it. Times come from the caller, so that tests
//! can choose them.

use kurogane_core::{
    history::{Alert, AlertMetric, HistoryMark, HistorySample, MarkKind},
    lifecycle::State,
};
use sqlx::{PgConnection, Row, postgres::PgRow};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note, notifications, servers::Observed};

/// The most marks that one answer has.
const MARKS: i64 = 500;

/// What one server used in one minute.
#[derive(Clone, Debug)]
pub struct Minute {
    pub server_id: Uuid,
    /// When the minute began.
    pub at: OffsetDateTime,
    pub readings: i16,
    pub cpu: f32,
    pub cpu_max: f32,
    pub memory: i64,
    pub memory_max: i64,
    pub network: f32,
    pub disk: i64,
}

/// Stores finished minutes in one statement. Those of servers that are gone are left out.
pub async fn write(pool: &PgPool, minutes: &[Minute]) -> Result<(), DbError> {
    let Some(oldest) = minutes.iter().map(|minute| minute.at).min() else {
        return Ok(());
    };
    macro_rules! column {
        ($name:ident) => {
            minutes.iter().map(|m| m.$name).collect::<Vec<_>>()
        };
    }
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO resource_samples (server_id, step, at, readings, cpu, cpu_max, memory, \
                                       memory_max, network, disk) \
         SELECT m.server_id, 60, m.at, m.readings, m.cpu, m.cpu_max, m.memory, m.memory_max, \
                m.network, m.disk \
         FROM unnest($1::uuid[], $2::timestamptz[], $3::smallint[], $4::real[], $5::real[], \
                     $6::bigint[], $7::bigint[], $8::real[], $9::bigint[]) \
              AS m (server_id, at, readings, cpu, cpu_max, memory, memory_max, network, disk) \
         JOIN servers s ON s.id = m.server_id \
         ON CONFLICT DO NOTHING",
    )
    .bind(column!(server_id))
    .bind(column!(at))
    .bind(column!(readings))
    .bind(column!(cpu))
    .bind(column!(cpu_max))
    .bind(column!(memory))
    .bind(column!(memory_max))
    .bind(column!(network))
    .bind(column!(disk))
    .execute(&mut *tx)
    .await?;
    // A minute that could not be stored in time may be in a step that was made without it.
    sqlx::query(
        "UPDATE resource_thinning \
         SET made_until = date_bin(make_interval(secs => step), $1, 'epoch') \
         WHERE made_until > $1",
    )
    .bind(oldest)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The rows of one step for all servers in a range of time. A join with the servers, so that
/// the primary key finds them.
macro_rules! of_step {
    ($step:literal) => {
        concat!(
            "r.server_id = s.id AND r.step = ",
            $step,
            " AND r.at >= t.made_until AND r.at < date_bin(make_interval(secs => t.step), $1, 'epoch')"
        )
    };
}

/// Makes the longer steps from the shorter ones up to `now`, and deletes what is too old. Run
/// it regularly: a second run changes nothing, and one after days makes up for all of them.
pub async fn thin(pool: &PgPool, now: OffsetDateTime) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    // A minute that has just ended may not be stored yet.
    let ready = now - Duration::minutes(2);
    for (step, from) in [(300_i16, of_step!("60")), (3600, of_step!("300"))] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO resource_samples (server_id, step, at, readings, cpu, cpu_max, \
                                           memory, memory_max, network, disk) \
             SELECT r.server_id, t.step, date_bin(make_interval(secs => t.step), r.at, 'epoch'), \
                    sum(r.readings), sum(r.cpu::float8 * r.readings) / sum(r.readings), \
                    max(r.cpu_max), sum(r.memory::float8 * r.readings) / sum(r.readings), \
                    max(r.memory_max), \
                    sum(r.network::float8 * r.readings) / sum(r.readings), \
                    sum(r.disk::float8 * r.readings) / sum(r.readings) \
             FROM resource_thinning t, servers s, resource_samples r \
             WHERE t.step = $2 AND {from} \
             GROUP BY r.server_id, t.step, 3 \
             ON CONFLICT (server_id, step, at) DO UPDATE SET \
                 readings = excluded.readings, cpu = excluded.cpu, cpu_max = excluded.cpu_max, \
                 memory = excluded.memory, memory_max = excluded.memory_max, \
                 network = excluded.network, disk = excluded.disk"
        )))
        .bind(ready)
        .bind(step)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE resource_thinning \
             SET made_until = greatest(made_until, date_bin(make_interval(secs => step), $1, 'epoch')) \
             WHERE step = $2",
        )
        .bind(ready)
        .bind(step)
        .execute(&mut *tx)
        .await?;
    }
    // What a longer step has not been made from yet stays.
    for (step, kept, longer) in [
        (60_i16, Duration::hours(24), Some(300_i16)),
        (300, Duration::days(7), Some(3600)),
        (3600, Duration::days(90), None),
    ] {
        sqlx::query(
            "DELETE FROM resource_samples r USING servers s \
             WHERE r.server_id = s.id AND r.step = $1 AND r.at < least($2, coalesce( \
                 (SELECT made_until FROM resource_thinning WHERE step = $3), $2))",
        )
        .bind(step)
        .bind(now - kept)
        .bind(longer)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "DELETE FROM resource_marks m USING servers s WHERE m.server_id = s.id AND m.at < $1",
    )
    .bind(now - Duration::days(90))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The disk space that the server used at its latest reading, if there is one.
pub async fn last_disk(pool: &PgPool, server_id: Uuid) -> Result<Option<i64>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT disk FROM resource_samples WHERE server_id = $1 ORDER BY at DESC LIMIT 1",
    )
    .bind(server_id)
    .fetch_optional(pool)
    .await?)
}

/// Oldest first.
pub async fn samples(
    pool: &PgPool,
    server_id: Uuid,
    step: i16,
    since: OffsetDateTime,
) -> Result<Vec<HistorySample>, DbError> {
    let rows = sqlx::query(
        "SELECT at, cpu, cpu_max, memory, memory_max, network, disk FROM resource_samples \
         WHERE server_id = $1 AND step = $2 AND at >= $3 ORDER BY at",
    )
    .bind(server_id)
    .bind(step)
    .bind(since)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(HistorySample {
                at: row.try_get("at")?,
                cpu_percent: row.try_get::<f32, _>("cpu")?.into(),
                cpu_max: row.try_get::<f32, _>("cpu_max")?.into(),
                memory_bytes: row.try_get("memory")?,
                memory_max: row.try_get("memory_max")?,
                network_bytes_per_second: row.try_get::<f32, _>("network")?.into(),
                disk_bytes: row.try_get("disk")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(DbError::from)
}

/// Stores a mark if this report changes what the server does. `before` is what it did, read
/// with its row locked.
pub(crate) async fn mark(
    connection: &mut PgConnection,
    server_id: Uuid,
    before: State,
    seen: &Observed<'_>,
) -> Result<(), sqlx::Error> {
    let kind = match seen.state {
        State::Crashed if before != State::Crashed => MarkKind::Crashed,
        State::Starting if !matches!(before, State::Starting | State::Running) => MarkKind::Started,
        // Its start was not heard of.
        State::Running if !before.is_live() => MarkKind::Started,
        State::Offline if before.is_live() => MarkKind::Stopped,
        _ => return Ok(()),
    };
    let crashed = kind == MarkKind::Crashed;
    sqlx::query(
        "INSERT INTO resource_marks (server_id, at, kind, exit_code, out_of_memory) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(server_id)
    .bind(seen.changed_at)
    .bind(kind.as_str())
    .bind(seen.exit_code.filter(|_| crashed))
    .bind(seen.out_of_memory && crashed)
    .execute(connection)
    .await?;
    Ok(())
}

fn unreadable(what: &str) -> sqlx::Error {
    sqlx::Error::Decode(format!("unreadable {what}").into())
}

/// The newest 500 since then, oldest first.
pub async fn marks(
    pool: &PgPool,
    server_id: Uuid,
    since: OffsetDateTime,
) -> Result<Vec<HistoryMark>, DbError> {
    let rows = sqlx::query(
        "SELECT at, kind, exit_code, out_of_memory FROM resource_marks \
         WHERE server_id = $1 AND at >= $2 ORDER BY at DESC, id DESC LIMIT $3",
    )
    .bind(server_id)
    .bind(since)
    .bind(MARKS)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .rev()
        .map(|row| {
            Ok(HistoryMark {
                at: row.try_get("at")?,
                kind: MarkKind::parse(row.try_get("kind")?)
                    .ok_or_else(|| unreadable("mark kind"))?,
                exit_code: row.try_get("exit_code")?,
                out_of_memory: row.try_get("out_of_memory")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(DbError::from)
}

/// What a sample `r` of the server `s` is for the alert `a`, in percent of the limit.
macro_rules! used {
    () => {
        "CASE a.metric \
             WHEN 'cpu' THEN r.cpu::float8 * 100 / s.cpu_percent \
             WHEN 'memory' THEN r.memory::float8 * 100 / s.memory_bytes \
             ELSE r.disk::float8 * 100 / s.disk_bytes END"
    };
}

/// Whether the alert `a`, that is on and not yet told of, has been true for its whole time up
/// to the minute that began at `$1`.
macro_rules! newly_true {
    () => {
        concat!(
            "a.enabled \
             AND NOT EXISTS (SELECT 1 FROM notification_states x \
                             WHERE x.event = 'resource.high' AND x.subject_id = a.id) \
             AND a.minutes = (SELECT count(*) FROM resource_samples r \
                              WHERE r.server_id = s.id AND r.step = 60 AND r.at <= $1 \
                                AND r.at > $1 - make_interval(mins => a.minutes) \
                                AND ",
            used!(),
            " >= a.percent)"
        )
    };
}

/// Looks at every alert after the minute that began at `at`: what has cleared is forgotten, and
/// what has newly been true for its whole time is stored together with its messages. Returns
/// the alerts that began.
pub async fn evaluate(pool: &PgPool, at: OffsetDateTime) -> Result<Vec<Begun>, DbError> {
    sqlx::query(concat!(
        "DELETE FROM notification_states x USING resource_alerts a, servers s, resource_samples r \
         WHERE x.event = 'resource.high' AND x.subject_id = a.id AND s.id = a.server_id \
           AND r.server_id = s.id AND r.step = 60 AND r.at = $1 \
           AND ",
        used!(),
        " <= greatest(a.percent - 5, 0)"
    ))
    .bind(at)
    .execute(pool)
    .await?;
    let due: Vec<Uuid> = sqlx::query_scalar(concat!(
        "SELECT a.id FROM resource_alerts a JOIN servers s ON s.id = a.server_id WHERE ",
        newly_true!()
    ))
    .bind(at)
    .fetch_all(pool)
    .await?;
    let mut begun = Vec::new();
    for id in due {
        let mut tx = pool.begin().await?;
        // Holds off a change, which would clear what is stored here.
        sqlx::query("SELECT 1 FROM resource_alerts WHERE id = $1 FOR NO KEY UPDATE")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        // Asked again: it may have been changed before the lock.
        let row: Option<(String, i16, i16, Uuid, String, Uuid)> = sqlx::query_as(concat!(
            "SELECT a.metric, a.percent, a.minutes, s.id, s.name, s.owner_id \
             FROM resource_alerts a JOIN servers s ON s.id = a.server_id \
             WHERE a.id = $2 AND ",
            newly_true!()
        ))
        .bind(at)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let mut new = None;
        if let Some((metric, percent, minutes, server_id, name, owner)) = row {
            let server = (server_id, name, owner);
            if notifications::resource_high(&mut tx, id, &metric, percent, minutes, server).await? {
                new = Some(Begun {
                    server_id,
                    metric,
                    percent,
                    minutes,
                });
            }
        }
        tx.commit().await?;
        begun.extend(new);
    }
    Ok(begun)
}

/// An alert that has just begun.
pub struct Begun {
    pub server_id: Uuid,
    pub metric: String,
    pub percent: i16,
    pub minutes: i16,
}

macro_rules! alerts {
    ($more:literal) => {
        concat!(
            "SELECT a.id, a.metric, a.percent, a.minutes, a.enabled, x.since \
             FROM resource_alerts a LEFT JOIN notification_states x \
                 ON x.event = 'resource.high' AND x.subject_id = a.id \
             WHERE a.server_id = $1 ",
            $more
        )
    };
}

fn alert_from_row(row: &PgRow) -> Result<Alert, sqlx::Error> {
    Ok(Alert {
        id: row.try_get("id")?,
        metric: AlertMetric::parse(row.try_get("metric")?)
            .ok_or_else(|| unreadable("alert metric"))?,
        percent: row.try_get("percent")?,
        minutes: row.try_get("minutes")?,
        enabled: row.try_get("enabled")?,
        active_since: row.try_get("since")?,
    })
}

/// Oldest first.
pub async fn alerts(pool: &PgPool, server_id: Uuid) -> Result<Vec<Alert>, DbError> {
    let rows = sqlx::query(alerts!("ORDER BY a.created_at, a.id"))
        .bind(server_id)
        .fetch_all(pool)
        .await?;
    Ok(rows.iter().map(alert_from_row).collect::<Result<_, _>>()?)
}

pub async fn alert(pool: &PgPool, server_id: Uuid, id: Uuid) -> Result<Option<Alert>, DbError> {
    let row = sqlx::query(alerts!("AND a.id = $2"))
        .bind(server_id)
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(alert_from_row).transpose()?)
}

/// False when the server has `most` already.
pub async fn add_alert(
    pool: &PgPool,
    server_id: Uuid,
    new: &Alert,
    most: i64,
    note: &Note,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    // So that two cannot both be the last.
    sqlx::query("SELECT 1 FROM servers WHERE id = $1 FOR NO KEY UPDATE")
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    let has: i64 = sqlx::query_scalar("SELECT count(*) FROM resource_alerts WHERE server_id = $1")
        .bind(server_id)
        .fetch_one(&mut *tx)
        .await?;
    if has >= most {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO resource_alerts (id, server_id, metric, percent, minutes, enabled) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(new.id)
    .bind(server_id)
    .bind(new.metric.as_str())
    .bind(new.percent)
    .bind(new.minutes)
    .bind(new.enabled)
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

async fn forget(connection: &mut PgConnection, alert: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM notification_states WHERE event = 'resource.high' AND subject_id = $1",
    )
    .bind(alert)
    .execute(connection)
    .await?;
    Ok(())
}

/// Stores a change, which clears the alert. False when it is gone.
pub async fn update_alert(
    pool: &PgPool,
    server_id: Uuid,
    new: &Alert,
    note: &Note,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query(
        "UPDATE resource_alerts SET metric = $3, percent = $4, minutes = $5, enabled = $6 \
         WHERE id = $1 AND server_id = $2",
    )
    .bind(new.id)
    .bind(server_id)
    .bind(new.metric.as_str())
    .bind(new.percent)
    .bind(new.minutes)
    .bind(new.enabled)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    forget(&mut tx, new.id).await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// False when it is gone.
pub async fn delete_alert(
    pool: &PgPool,
    server_id: Uuid,
    id: Uuid,
    note: &Note,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("DELETE FROM resource_alerts WHERE id = $1 AND server_id = $2")
        .bind(id)
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    forget(&mut tx, id).await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}
