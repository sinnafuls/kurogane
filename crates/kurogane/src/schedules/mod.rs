//! Schedules: fires them at their times and sends their tasks one after the other. The database
//! says what is due and what has been begun, so a restart, or a second panel, repeats nothing.

pub(crate) mod cron;
pub(crate) mod events;
#[cfg(test)]
mod tests;
pub(crate) mod times;

use std::time::Duration;

use kurogane_core::{
    api::PowerAction,
    lifecycle::State,
    notifications::{Message, Subject},
    schedules::{ScheduleTask, TaskKind, Trigger},
};
use kurogane_db::{
    DbError,
    audit::Actor,
    schedules::{self, Step},
    servers::{self, Desired, ServerRow},
};
use reqwest::Url;
use time::OffsetDateTime;
use tokio::{task::JoinHandle, time::MissedTickBehavior};
use uuid::Uuid;

use crate::{
    AppState, Problem, api,
    backups::{self, Origin},
    extensions,
    notifications::send,
    supervisor,
};

use cron::Cron;

const EVERY: Duration = Duration::from_secs(1);
/// A time that was missed by no more than this still fires.
const LATE: time::Duration = time::Duration::minutes(10);
/// How long a run is left to whoever is sending its task, far longer than a node may take to
/// answer. After that the panel is taken to have stopped, and the run goes on without it.
const HELD: time::Duration = time::Duration::seconds(60);

/// Runs the schedules by the machine's clock until the panel stops.
pub fn start(state: &AppState) {
    events::begun();
    let state = state.clone();
    tokio::spawn(async move {
        let mut stopping = state.stopping.subscribe();
        let mut every = tokio::time::interval(EVERY);
        every.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = stopping.wait_for(|stopping| *stopping) => break,
                _ = every.tick() => {}
            }
            // What they start goes on by itself.
            drop(tick(&state, OffsetDateTime::now_utc()).await);
        }
    });
}

/// Does what is due at `now`. Each task is sent by a task of its own, returned to be waited
/// for, so that a slow server holds up no other.
pub async fn tick(state: &AppState, now: OffsetDateTime) -> Vec<JoinHandle<()>> {
    match schedules::due(&state.db, now).await {
        Ok(due) => {
            for id in due {
                if let Err(error) = fire(state, id, now).await {
                    tracing::warn!(%error, schedule_id = %id, "could not fire a schedule");
                }
            }
        }
        Err(error) => tracing::warn!(%error, "could not look for due schedules"),
    }
    if let Err(error) = schedules::settle_due(&state.db, now).await {
        tracing::warn!(%error, "could not forget servers' earlier crashes");
    }
    let steps = schedules::steps(&state.db, now)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "could not look for runs under way");
            Vec::new()
        });
    steps
        .into_iter()
        .map(|step| {
            let state = state.clone();
            tokio::spawn(async move {
                if let Err(error) = advance(&state, &step, now).await {
                    tracing::warn!(%error, run_id = %step.run_id, "could not go on with a run");
                }
            })
        })
        .collect()
}

/// Records the run for a schedule's time that has come, and moves it to the next.
async fn fire(state: &AppState, id: Uuid, now: OffsetDateTime) -> Result<(), DbError> {
    let Some(due) = schedules::claim(&state.db, id, now).await? else {
        return Ok(());
    };
    let cron = due.schedule.cron.as_deref().unwrap_or_default();
    let cron = Cron::parse(cron).ok();
    let zone = due.schedule.time_zone.as_deref().unwrap_or_default();
    let Some((cron, zone)) = cron.zip(times::zone(zone)) else {
        // Saved by a panel with other rules or other zone data.
        tracing::warn!(schedule_id = %id, "a schedule's times cannot be read");
        return due.advance(None, None, now).await;
    };
    let next = times::next_after(&cron, &zone, now);
    // A suspended server's times pass without a trace.
    let run = (!due.suspended).then(|| {
        let time = times::latest(&cron, &zone, due.since, now);
        (time, due.running || now - time > LATE)
    });
    due.advance(run, next, now).await
}

/// Sends the next task of a run, or ends it.
async fn advance(state: &AppState, step: &Step, now: OffsetDateTime) -> Result<(), DbError> {
    let index = usize::try_from(step.begun).unwrap_or_default();
    let Some(task) = step.tasks.get(index) else {
        // The last task was begun and nothing was heard of it since.
        let error = step.tasks.last().map(|task| {
            let why = "The panel stopped while it was being sent, so it may not have been done.";
            failure(index, task, why)
        });
        return schedules::finish(&state.db, step.run_id, step.begun, error.as_deref(), now).await;
    };
    let following = step.tasks.get(index + 1);
    let after = |task: &ScheduleTask| now + time::Duration::seconds(task.delay_seconds.into());
    let held = following.map_or(now, after).max(now + HELD);
    if !schedules::begin_task(&state.db, step, now, held).await? {
        return Ok(());
    }
    let begun = step.begun + 1;
    match (perform(state, step, task).await, following) {
        (Ok(()), Some(following)) => {
            schedules::next_task(&state.db, step.run_id, begun, after(following)).await
        }
        (Ok(()), None) => schedules::finish(&state.db, step.run_id, begun, None, now).await,
        (Err(problem), _) => {
            let error = failure(index + 1, task, &reason(&problem));
            schedules::finish(&state.db, step.run_id, begun, Some(&error), now).await
        }
    }
}

/// What a failed run says: the task, counted from 1, and why.
fn failure(number: usize, task: &ScheduleTask, why: &str) -> String {
    let what = match task.kind {
        TaskKind::Command => "command".to_owned(),
        TaskKind::Power => format!("power {}", task.value),
        TaskKind::Backup => "backup".to_owned(),
        TaskKind::Extension => format!("extension {}", task.value),
        TaskKind::Webhook => "webhook".to_owned(),
    };
    format!("Task {number} ({what}): {why}")
}

/// A problem as one sentence or more, with what is wrong with each field.
fn reason(problem: &Problem) -> String {
    if problem.errors.is_empty() {
        return problem.detail.clone();
    }
    let fields: Vec<&str> = problem.errors.iter().map(|e| e.message.as_str()).collect();
    fields.join(" ")
}

fn cannot(detail: &str) -> Problem {
    Problem::new(kurogane_core::ErrorCode::Conflict, detail)
}

/// Does one task as the panel itself. What the person who saved it might do is not asked
/// again, but what rules it out for anyone is.
async fn perform(state: &AppState, step: &Step, task: &ScheduleTask) -> Result<(), Problem> {
    let id = step.server_id;
    let row = servers::find(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    if row.suspended {
        return Err(cannot("The server is suspended."));
    }
    if row.desired == Desired::Deleted {
        return Err(cannot("The server is being deleted."));
    }
    // It does nothing to the server, so no other work on it is in the way.
    if task.kind == TaskKind::Webhook {
        return call(state, step, task, &row).await;
    }
    if let Some(job) = schedules::busy(&state.db, id).await? {
        return Err(cannot(match job.as_str() {
            "delete" => "The server is being deleted.",
            "restore" => "The server is being restored from a backup.",
            _ => "The server is being installed.",
        }));
    }
    let name = step.schedule_name.as_str();
    match task.kind {
        TaskKind::Command => {
            let text = task.value.clone();
            api::servers::run_command(state, id, &Actor::system(), text, Some(name), None).await
        }
        TaskKind::Power => {
            let action: PowerAction =
                serde_json::from_value(serde_json::Value::String(task.value.clone()))
                    .map_err(|e| Problem::internal(&e))?;
            let event = step.trigger != Trigger::Time;
            // The node may have restarted it by itself.
            if event
                && action == PowerAction::Start
                && matches!(row.state, State::Starting | State::Running)
                && state.hub.is_online(row.node_id)
            {
                return Ok(());
            }
            // Noted before it is sent, as the crash may be reported before the answer.
            let revives = step.trigger == Trigger::ServerCrashed
                && matches!(action, PowerAction::Start | PowerAction::Restart);
            if revives {
                schedules::revived(&state.db, step.schedule_id, true).await?;
            }
            let ticket = supervisor::Ticket::take(id).await;
            let schedule = Some(name.to_owned());
            let by = Actor::system();
            let sent =
                api::servers::send_power(state.clone(), id, action, ticket, by, schedule, None)
                    .await;
            if revives && sent.is_err() {
                schedules::revived(&state.db, step.schedule_id, false).await?;
            }
            sent.map(drop)
        }
        TaskKind::Backup => {
            let by = Origin::Schedule {
                schedule_id: step.schedule_id,
                name: name.to_owned(),
            };
            // Done once it has begun. How it ends is for the backup to say.
            backups::begin(state, id, &task.value, by).await.map(drop)
        }
        TaskKind::Extension => {
            extensions::scheduled(state, step.schedule_id, id, &task.value, name).await
        }
        // Sent above.
        TaskKind::Webhook => call(state, step, task, &row).await,
    }
}

/// What the webhook of a run is told.
fn message(step: &Step, row: &ServerRow) -> Message {
    let server = &row.name;
    let name = &step.schedule_name;
    let mut text = match step.event.as_deref() {
        Some("server.crashed") => format!("The server {server} crashed."),
        Some("server.running") => format!("The server {server} is running."),
        Some("server.offline") => format!("The server {server} is offline."),
        Some("backup.succeeded") => format!("A backup of the server {server} succeeded."),
        Some("backup.failed") => format!("A backup of the server {server} failed."),
        Some("resource.high") => format!("The server {server} is using much of a limit."),
        _ => format!("The schedule {name} of the server {server} ran."),
    };
    if let Some(detail) = &step.detail {
        text.push(' ');
        text.push_str(detail);
    }
    Message {
        id: Uuid::now_v7(),
        event: step.event.as_deref().unwrap_or("schedule.run").to_owned(),
        at: step
            .created_at
            .replace_nanosecond(0)
            .unwrap_or(step.created_at),
        subject: Some(Subject {
            kind: "server".to_owned(),
            id: row.id,
            name: server.clone(),
        }),
        title: format!("{server}: {name}"),
        text,
        url: None,
        of: Vec::new(),
    }
}

/// Sends the webhook of a task. No error holds anything of the address.
async fn call(
    state: &AppState,
    step: &Step,
    task: &ScheduleTask,
    row: &ServerRow,
) -> Result<(), Problem> {
    let lost = || cannot("The address has to be entered again.");
    let task_id = task.id.ok_or_else(lost)?;
    let sealed = schedules::run_webhook(&state.db, step.run_id, task_id).await?;
    let open = |sealed: Option<Vec<u8>>| {
        let key = state.secret_key().ok()?;
        String::from_utf8(key.open(task_id, &sealed?).ok()?).ok()
    };
    let address = open(sealed.address).ok_or_else(lost)?;
    let secret = open(sealed.secret).ok_or_else(lost)?;
    let url = Url::parse(&address).map_err(|_| cannot("The address cannot be used."))?;
    let mut message = message(step, row);
    message.url = send::link(state, &message, Some(row.id));
    send::webhook(state, url, &secret, &message)
        .await
        .map_err(|failure| match failure {
            send::Failure::Gone(_) => cannot("The webhook is not there any more."),
            send::Failure::Later { problem, .. } => cannot(&problem),
        })
}
