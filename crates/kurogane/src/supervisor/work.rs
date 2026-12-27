//! What the panel asks of a node for one server: installs, deletions and starts.
//!
//! Each of these waits for the node, so they run in their own tasks, one at a time per server.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::Duration,
};

use kurogane_core::{
    api::{Job, JobKind, JobStatus, SocketMessage},
    lifecycle::State,
};
use kurogane_db::servers::{self, Desired, Observed, ServerRow};
use kurogane_proto::v1::{self, CommandOutcome, command::Action};
use time::OffsetDateTime;
use uuid::Uuid;

use super::spec::server_spec;
use crate::{AppState, api::servers::status_of, hub::CommandError};

/// How often an install is sent to a node that does not take it up, before it fails.
const ATTEMPTS: u32 = 5;
/// Between one `delete` and the next, while the node is still removing.
const DELETE_AGAIN: Duration = Duration::from_secs(3);

type Locks = Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>;

static LOCKS: LazyLock<Locks> = LazyLock::new(Locks::default);
/// Apart from [`LOCKS`], which a deletion holds for as long as the node takes.
static WISHES: LazyLock<Locks> = LazyLock::new(Locks::default);
/// By install job. Lost with the panel, which only gives a job more tries.
static TRIES: LazyLock<Mutex<HashMap<Uuid, u32>>> = LazyLock::new(Mutex::default);

fn turn_of(locks: &Locks, server_id: Uuid) -> Arc<tokio::sync::Mutex<()>> {
    let mut locks = locks.lock().unwrap_or_else(PoisonError::into_inner);
    locks.retain(|id, lock| *id == server_id || Arc::strong_count(lock) > 1);
    locks.entry(server_id).or_default().clone()
}

async fn lock(server_id: Uuid) -> tokio::sync::OwnedMutexGuard<()> {
    turn_of(&LOCKS, server_id).lock_owned().await
}

/// Held from reading what the user wants of a server until what follows from it has been
/// sent and answered, so that nothing acts on a wish that is about to change.
pub(crate) async fn wish_turn(server_id: Uuid) -> tokio::sync::OwnedMutexGuard<()> {
    turn_of(&WISHES, server_id).lock_owned().await
}

fn tries(job_id: Uuid, change: i32) -> u32 {
    let mut all = TRIES.lock().unwrap_or_else(PoisonError::into_inner);
    let count = all.entry(job_id).or_default();
    *count = count.saturating_add_signed(change);
    *count
}

fn forget(job_id: Uuid) {
    TRIES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&job_id);
}

/// Sends whatever the server's open job still needs, in the background.
pub(crate) fn drive(state: &AppState, server_id: Uuid) {
    let state = state.clone();
    tokio::spawn(async move {
        let _turn = lock(server_id).await;
        if let Err(error) = advance(&state, server_id).await {
            tracing::warn!(%server_id, %error, "could not carry on with a job");
        }
    });
}

/// As [`drive`], unless work on the server is under way already.
pub(super) fn drive_if_idle(state: &AppState, server_id: Uuid) {
    if turn_of(&LOCKS, server_id).try_lock_owned().is_ok() {
        drive(state, server_id);
    }
}

/// Brings the node in line after it connected. `reported` is what it said of the server, and
/// `may_start` is false for a server that had crashed.
pub(super) fn reconcile(
    state: &AppState,
    server_id: Uuid,
    reported: Option<State>,
    may_start: bool,
) {
    let state = state.clone();
    tokio::spawn(async move {
        let _turn = lock(server_id).await;
        let done = async {
            let Some(row) = servers::find(&state.db, server_id).await? else {
                return Ok(());
            };
            if row.desired == Desired::Deleted
                || servers::open_job(&state.db, server_id).await?.is_some()
            {
                return advance(&state, server_id).await;
            }
            if reported == Some(State::Installing) {
                return Ok(());
            }
            let applied = apply(&state, &row).await?;
            let _wish = wish_turn(server_id).await;
            let Some(row) = servers::find(&state.db, server_id).await? else {
                return Ok(());
            };
            // A stop that was asked for and got lost. A refused `apply` does not hold it up.
            if row.desired == Desired::Offline
                && matches!(reported, Some(State::Starting | State::Running))
            {
                send_power(&state, server_id, v1::PowerAction::Stop).await?;
            }
            applied?;
            let offline = matches!(reported, None | Some(State::Offline));
            if may_start && offline && should_run(&row) {
                send_power(&state, server_id, v1::PowerAction::Start).await?;
            }
            anyhow::Ok(())
        };
        if let Err(error) = done.await {
            tracing::warn!(%server_id, %error, "could not bring a node up to date");
        }
    });
}

/// Starts a server whose install has just succeeded.
pub(super) fn start_installed(state: &AppState, server_id: Uuid) {
    let state = state.clone();
    tokio::spawn(async move {
        let _turn = lock(server_id).await;
        let done = async {
            let _wish = wish_turn(server_id).await;
            let row = servers::find(&state.db, server_id).await?;
            if row.is_some_and(|row| should_run(&row))
                && servers::open_job(&state.db, server_id).await?.is_none()
            {
                send_power(&state, server_id, v1::PowerAction::Start).await?;
            }
            anyhow::Ok(())
        };
        if let Err(error) = done.await {
            tracing::warn!(%server_id, %error, "could not start a server after its install");
        }
    });
}

fn should_run(row: &ServerRow) -> bool {
    // The panel is no admin, so it never starts a suspended server by itself.
    row.desired == Desired::Running && row.state == State::Offline && !row.suspended
}

async fn send_power(
    state: &AppState,
    server_id: Uuid,
    action: v1::PowerAction,
) -> anyhow::Result<()> {
    let power = Action::Power(action.into());
    state.hub.command(server_id, power).await?;
    Ok(())
}

async fn apply(state: &AppState, row: &ServerRow) -> anyhow::Result<Result<(), CommandError>> {
    let spec = server_spec(&state.db, row).await?;
    Ok(state.hub.command(row.id, Action::Apply(spec)).await)
}

async fn advance(state: &AppState, server_id: Uuid) -> anyhow::Result<()> {
    let Some(row) = servers::find(&state.db, server_id).await? else {
        return Ok(());
    };
    // Again, in case the request that stored the server was dropped before it got this far.
    state.hub.add_server(row.id, row.node_id);
    let job = servers::open_job(&state.db, server_id).await?;
    if row.desired == Desired::Deleted {
        return delete(state, &row, job).await;
    }
    match job {
        Some(job) if job.kind != JobKind::Delete && job.status == JobStatus::Pending => {
            install(state, &row, &job).await
        }
        _ => Ok(()),
    }
}

async fn install(state: &AppState, row: &ServerRow, job: &Job) -> anyhow::Result<()> {
    if tries(job.id, 1) > ATTEMPTS {
        return fail_install(state, row, job, "The node did not begin the install.").await;
    }
    let mut sent = apply(state, row).await?;
    if sent.is_ok() {
        sent = state
            .hub
            .command(row.id, Action::Install(v1::Install {}))
            .await;
    }
    // The job becomes running when the node says that it is installing.
    match sent {
        Ok(()) => Ok(()),
        Err(CommandError::NotConnected) => {
            tries(job.id, -1);
            Ok(())
        }
        Err(CommandError::NoAnswer) => Ok(()),
        Err(CommandError::Refused {
            outcome: CommandOutcome::Conflict,
            ..
        }) => Ok(()),
        Err(CommandError::Refused { detail, .. }) => {
            let why = format!("The node refused the install: {}", clean(&detail));
            fail_install(state, row, job, &why).await
        }
    }
}

/// Ends a job whose install never began. A new server is left as `install_failed`, from
/// which it can be reinstalled.
async fn fail_install(
    state: &AppState,
    row: &ServerRow,
    job: &Job,
    why: &str,
) -> anyhow::Result<()> {
    if row.state == State::Created {
        let seen = Observed {
            state: State::InstallFailed,
            changed_at: OffsetDateTime::now_utc(),
            started_at: None,
            exit_code: None,
            out_of_memory: false,
            problem: Some(why),
        };
        servers::record_status(&state.db, row.id, &seen).await?;
        publish_state(state, row.id).await?;
    }
    finish(state, job.id, Some(why)).await?;
    Ok(())
}

/// Repeats `delete` until the node says that it no longer knows the server, which alone
/// means that nothing of it is left.
async fn delete(state: &AppState, row: &ServerRow, job: Option<Job>) -> anyhow::Result<()> {
    let failed = loop {
        // Each one has a new ID, or the node would repeat its earlier answer.
        match state
            .hub
            .command(row.id, Action::Delete(v1::Delete {}))
            .await
        {
            Err(CommandError::Refused {
                outcome: CommandOutcome::UnknownServer,
                ..
            }) => break None,
            Ok(()) => {
                if let Some(job) = &job
                    && let Some(job) = servers::start_job(&state.db, job.id).await?
                {
                    state.hub.publish(row.id, SocketMessage::Job { job });
                }
            }
            Err(
                CommandError::NoAnswer
                | CommandError::Refused {
                    outcome: CommandOutcome::Conflict,
                    ..
                },
            ) => {}
            // Sent again once the node connects.
            Err(CommandError::NotConnected) => return Ok(()),
            Err(CommandError::Refused { detail, .. }) => {
                break Some(format!("The node could not delete it: {}", clean(&detail)));
            }
        }
        tokio::time::sleep(DELETE_AGAIN).await;
    };
    // The server and its ports stay, and it can be deleted again.
    if let Some(why) = failed {
        if let Some(job) = job {
            finish(state, job.id, Some(&why)).await?;
        }
        return Ok(());
    }
    if let Some(job) = servers::remove(&state.db, row.id).await? {
        state.hub.publish(row.id, SocketMessage::Job { job });
    }
    state.hub.remove_server(row.id);
    Ok(())
}

/// Ends an open job and tells whoever is watching.
pub(super) async fn finish(
    state: &AppState,
    job_id: Uuid,
    error: Option<&str>,
) -> anyhow::Result<bool> {
    let Some(job) = servers::finish_job(&state.db, job_id, error).await? else {
        return Ok(false);
    };
    forget(job_id);
    state.hub.publish(job.server_id, SocketMessage::Job { job });
    Ok(true)
}

pub(super) async fn publish_state(state: &AppState, server_id: Uuid) -> anyhow::Result<()> {
    if let Some(row) = servers::find(&state.db, server_id).await? {
        let status = status_of(&row, state.hub.is_online(row.node_id));
        state.hub.publish(server_id, SocketMessage::State(status));
    }
    Ok(())
}

/// A node's words, made safe to store and short enough to show.
pub(crate) fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(500)
        .collect::<String>()
        .trim()
        .to_owned()
}
