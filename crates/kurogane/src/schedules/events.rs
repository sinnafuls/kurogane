//! What happens to a server, as its schedules hear of it. Nothing is kept for later: an event
//! that comes while the panel is off is lost, as `docs/api/schedules.md` says.

use std::sync::OnceLock;

use jiff::{Timestamp, civil::Time};
use kurogane_core::{
    lifecycle::State,
    schedules::{Condition, ExitCodeIs, Trigger},
};
use kurogane_db::{
    DbError, backups,
    history::Begun,
    schedules,
    servers::{Observed, ServerRow},
};
use time::OffsetDateTime;
use uuid::Uuid;

use super::times;
use crate::AppState;

/// An event that is older does not fire.
const OLD: time::Duration = time::Duration::minutes(10);
/// After this long of running, no crash counts against a schedule.
const SETTLED: time::Duration = time::Duration::minutes(10);

/// When the panel began to run its schedules.
static SINCE: OnceLock<OffsetDateTime> = OnceLock::new();

/// What happens before this is not made up for, also when a node only reports it afterwards.
pub(super) fn begun() {
    SINCE.get_or_init(OffsetDateTime::now_utc);
}

pub(crate) struct Happened {
    pub server_id: Uuid,
    pub trigger: Trigger,
    pub at: OffsetDateTime,
    /// What more there is to say, in the panel's own words.
    pub detail: Option<String>,
    pub exit_code: Option<i64>,
    pub out_of_memory: bool,
}

impl Happened {
    fn new(server_id: Uuid, trigger: Trigger, at: OffsetDateTime) -> Self {
        Self {
            server_id,
            trigger,
            at,
            detail: None,
            exit_code: None,
            out_of_memory: false,
        }
    }
}

/// A report has been stored over `row`.
pub(crate) fn changed(state: &AppState, row: &ServerRow, seen: &Observed<'_>) {
    // The same state said again, as after a reconnect, is no event.
    if row.state == seen.state {
        return;
    }
    let trigger = match seen.state {
        State::Crashed => Trigger::ServerCrashed,
        State::Running => Trigger::ServerRunning,
        State::Offline if row.state.is_live() => Trigger::ServerOffline,
        _ => return,
    };
    let mut happened = Happened::new(row.id, trigger, seen.changed_at);
    let ran_long = row.state == State::Running && seen.changed_at - row.changed_at >= SETTLED;
    if trigger == Trigger::ServerCrashed {
        happened.exit_code = seen.exit_code;
        happened.out_of_memory = seen.out_of_memory;
        happened.detail = match seen.exit_code {
            _ if seen.out_of_memory => Some("It ran out of memory.".to_owned()),
            Some(code) => Some(format!("Its exit code was {code}.")),
            None => None,
        };
    }
    let state = state.clone();
    tokio::spawn(async move {
        if ran_long && let Err(error) = schedules::settled(&state.db, happened.server_id).await {
            tracing::warn!(%error, "could not forget a server's earlier crashes");
        }
        fire(&state, happened).await;
    });
}

/// A backup has been made, or has failed by itself.
pub(crate) fn backup_ended(state: &AppState, server_id: Uuid, id: Uuid, ok: bool) {
    let trigger = if ok {
        Trigger::BackupSucceeded
    } else {
        Trigger::BackupFailed
    };
    let mut happened = Happened::new(server_id, trigger, OffsetDateTime::now_utc());
    let state = state.clone();
    tokio::spawn(async move {
        match backups::find(&state.db, server_id, id).await {
            Ok(backup) => {
                happened.detail = backup.map(|b| format!("The backup is {}.", b.shown.name));
            }
            Err(error) => tracing::warn!(%error, "could not read a backup"),
        }
        fire(&state, happened).await;
    });
}

/// An alert has begun after the minute that began at `at`.
pub(crate) fn resource_high(state: &AppState, alert: &Begun, at: OffsetDateTime) {
    // It begins when the minute is over.
    let ended = at + time::Duration::MINUTE;
    let mut happened = Happened::new(alert.server_id, Trigger::ResourceHigh, ended);
    let used = if alert.metric == "cpu" {
        "CPU"
    } else {
        &alert.metric
    };
    happened.detail = Some(format!(
        "It used {}% or more of its {used} limit for {} min.",
        alert.percent, alert.minutes
    ));
    let state = state.clone();
    tokio::spawn(async move { fire(&state, happened).await });
}

async fn fire(state: &AppState, happened: Happened) {
    if let Err(error) = happen(state, &happened, OffsetDateTime::now_utc()).await {
        tracing::warn!(%error, server_id = %happened.server_id, "could not fire a server's schedules");
    }
}

/// Records a run for every schedule of the server that the event is for at `now`.
pub(crate) async fn happen(
    state: &AppState,
    happened: &Happened,
    now: OffsetDateTime,
) -> Result<(), DbError> {
    // A node gives its times in whole milliseconds.
    let missed = SINCE
        .get()
        .is_some_and(|since| happened.at < *since - time::Duration::seconds(1));
    if missed || now - happened.at > OLD {
        return Ok(());
    }
    let listening = schedules::listening(&state.db, happened.server_id, happened.trigger).await?;
    for id in listening {
        let event = schedules::Event {
            trigger: happened.trigger,
            // As the database keeps it.
            at: happened.at.truncate_to_microsecond(),
            now: now.truncate_to_microsecond(),
            detail: happened.detail.as_deref(),
        };
        let holds = |conditions: &[Condition]| {
            conditions
                .iter()
                .all(|condition| holds(condition, happened, now))
        };
        schedules::on_event(&state.db, id, &event, holds).await?;
    }
    Ok(())
}

/// `HH:MM`, from `00:00` to `23:59`.
pub(crate) fn time_of_day(text: &str) -> Option<Time> {
    let (hour, minute) = text.split_once(':')?;
    let two = |part: &str| part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit());
    if !two(hour) || !two(minute) {
        return None;
    }
    Time::new(hour.parse().ok()?, minute.parse().ok()?, 0, 0).ok()
}

fn holds(condition: &Condition, happened: &Happened, now: OffsetDateTime) -> bool {
    match condition {
        Condition::Hours {
            from,
            to,
            time_zone,
        } => {
            // What cannot be read any more holds nothing.
            let read = time_of_day(from)
                .zip(time_of_day(to))
                .zip(times::zone(time_zone))
                .zip(Timestamp::from_second(now.unix_timestamp()).ok());
            read.is_some_and(|(((from, to), zone), now)| {
                within(zone.to_datetime(now).time(), from, to)
            })
        }
        Condition::ExitCode { is } => happened
            .exit_code
            .is_some_and(|code| (code == 0) == (*is == ExitCodeIs::Zero)),
        Condition::OutOfMemory { is } => happened.out_of_memory == *is,
    }
}

/// From `from` up to `to`, over midnight when `to` is the earlier.
fn within(at: Time, from: Time, to: Time) -> bool {
    if from <= to {
        from <= at && at < to
    } else {
        at >= from || at < to
    }
}

#[cfg(test)]
mod tests {
    use super::{time_of_day, within};

    #[test]
    fn hours_also_go_over_midnight() {
        let t = |text| time_of_day(text).expect("a time");
        assert!(within(t("23:30"), t("22:00"), t("06:00")));
        assert!(within(t("05:59"), t("22:00"), t("06:00")));
        assert!(!within(t("06:00"), t("22:00"), t("06:00")));
        assert!(!within(t("12:00"), t("22:00"), t("06:00")));
        assert!(within(t("22:00"), t("22:00"), t("23:00")));
        assert!(!within(t("23:00"), t("22:00"), t("23:00")));
        for wrong in ["24:00", "1:00", "+1:00", "12:60", "12", ""] {
            assert!(time_of_day(wrong).is_none(), "{wrong}");
        }
    }
}
