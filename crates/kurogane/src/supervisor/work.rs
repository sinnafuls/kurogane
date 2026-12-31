//! What the panel asks of a node for one server: installs, deletions and starts.
//!
//! Each of these waits for the node, so they run in their own tasks, one at a time per server.

use crate::extensions::events;
use crate::schedules;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
    time::Duration,
};

use kurogane_core::{
    api::{Job, JobKind, JobStatus, SocketMessage},
    lifecycle::State,
};
use kurogane_db::servers::{self, Desired, Observed, ServerRow};
use kurogane_proto::v1::{self, CommandOutcome, command::Action};
use time::OffsetDateTime;
use tokio::time::Instant;
use uuid::Uuid;

use super::{
    send::send_spec,
    wish::{Locks, Ticket, lock_of, wish_turn},
};
use crate::{AppState, api::servers::status_of, hub::CommandError};

/// How often an install is sent to a node that does not take it up, before it fails.
const ATTEMPTS: u32 = 5;
/// An install that the node accepted is not sent again for this long. After that the node
/// is taken to have lost it: it says `installing` long before.
const RESEND_AFTER: Duration = Duration::from_secs(30);
/// Between one `delete` and the next, while the node is still removing.
const DELETE_AGAIN: Duration = Duration::from_secs(3);

static LOCKS: LazyLock<Locks> = LazyLock::new(Locks::default);
/// By install job. Lost with the panel, which only gives a job more tries.
static SENDS: LazyLock<Mutex<HashMap<Uuid, Sends>>> = LazyLock::new(Mutex::default);

#[derive(Clone, Copy, Default)]
struct Sends {
    tries: u32,
    accepted: Option<Instant>,
}

pub(super) async fn lock(server_id: Uuid) -> tokio::sync::OwnedMutexGuard<()> {
    lock_of(&LOCKS, server_id).lock_owned().await
}

fn sends<T>(job_id: Uuid, change: impl FnOnce(&mut Sends) -> T) -> T {
    let mut all = SENDS.lock().unwrap_or_else(PoisonError::into_inner);
    change(all.entry(job_id).or_default())
}

pub(crate) fn forget(job_id: Uuid) {
    SENDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&job_id);
}

/// As if the node had accepted the job's install longer ago than it is waited for.
#[cfg(test)]
pub(super) fn age_install(job_id: Uuid) {
    sends(job_id, |sends| {
        sends.accepted = sends.accepted.and_then(|at| at.checked_sub(RESEND_AFTER));
    });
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

/// As [`drive`], for the job a create made, unless it has been sent already: the sweep knows
/// how long to wait before sending it again. A repeated create may come here before, after or
/// instead of the request that stored the server.
pub(crate) fn drive_unsent(state: &AppState, server_id: Uuid, job_id: Uuid) {
    let state = state.clone();
    tokio::spawn(async move {
        let _turn = lock(server_id).await;
        // Looked at under the lock, under which every send is noted.
        let sent = SENDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&job_id);
        let done = async {
            let open = servers::open_job(&state.db, server_id).await?;
            if !sent && open.is_some_and(|open| open.id == job_id) {
                advance(&state, server_id).await?;
            }
            anyhow::Ok(())
        };
        if let Err(error) = done.await {
            tracing::warn!(%server_id, %error, "could not carry on with a job");
        }
    });
}

/// As [`drive`], unless work on the server is under way already.
pub(super) fn drive_if_idle(state: &AppState, server_id: Uuid) {
    if lock_of(&LOCKS, server_id).try_lock_owned().is_ok() {
        drive(state, server_id);
    }
}

/// Brings the node in line after it connected. `reported` is what it said of the server,
/// `may_start` is false for a server that had crashed, and `busy` is true when it had a job.
pub(super) fn reconcile(
    state: &AppState,
    server_id: Uuid,
    reported: Option<State>,
    may_start: bool,
    busy: bool,
) {
    let state = state.clone();
    tokio::spawn(async move {
        let _turn = lock(server_id).await;
        // A node that has connected anew is tried again at once.
        state.specs.retry(server_id);
        let done = async {
            let Some(row) = servers::find(&state.db, server_id).await? else {
                return Ok(());
            };
            if busy
                || row.desired == Desired::Deleted
                || servers::open_job(&state.db, server_id).await?.is_some()
            {
                return advance(&state, server_id).await;
            }
            if reported == Some(State::Installing) {
                return Ok(());
            }
            let applied = send_spec(&state, server_id, true).await?;
            let _wish = wish_turn(server_id).await;
            let ticket = Ticket::take(server_id).await;
            let Some(row) = servers::find(&state.db, server_id).await? else {
                return Ok(());
            };
            // A stop that was asked for and got lost. A refused `apply` does not hold it up.
            // Stopping a crashed server also cancels the node's own restart of it, and stopping
            // a sleeping one ends the sleep.
            let lost_stop = row.desired == Desired::Offline
                && (matches!(reported, Some(State::Starting | State::Running))
                    || (row.suspended && reported == Some(State::Crashed))
                    || row.asleep);
            if lost_stop {
                let sent = send_power(&state, ticket, v1::PowerAction::Stop).await;
                // A crashed server with no restart planned refuses, which is as wanted. So does
                // one that the `apply` above has woken from its sleep for good.
                if reported != Some(State::Crashed) && !row.asleep {
                    sent?;
                }
                applied?;
                return Ok(());
            }
            applied?;
            let offline = matches!(reported, None | Some(State::Offline));
            // A restore may have begun since.
            if may_start
                && offline
                && should_run(&row)
                && servers::open_job(&state.db, server_id).await?.is_none()
                // A change starts its server itself, when it has the files ready.
                && kurogane_db::changes::open(&state.db, server_id).await?.is_none()
            {
                send_power(&state, ticket, v1::PowerAction::Start).await?;
            }
            anyhow::Ok(())
        };
        if let Err(error) = done.await {
            tracing::warn!(%server_id, %error, "could not bring a node up to date");
        }
    });
}

/// Stops a server that must not be on: a suspended one, also calling off the restart its node
/// has planned after a crash, or one that sleeps although it is wanted off.
pub(crate) fn stop_unwanted(state: &AppState, server_id: Uuid) {
    let state = state.clone();
    tokio::spawn(async move {
        let _wish = wish_turn(server_id).await;
        let ticket = Ticket::take(server_id).await;
        let done = async {
            let row = servers::find(&state.db, server_id).await?;
            let unwanted =
                |row: &ServerRow| row.suspended || (row.asleep && row.desired == Desired::Offline);
            if row.is_some_and(|row| unwanted(&row) && state.hub.is_online(row.node_id)) {
                let wish = Some(Desired::Offline);
                let stop = v1::PowerAction::Stop;
                // Refused for a server that does not run or sleep, which is as wanted.
                ticket.power(&state, stop, wish, true, None).await?;
            }
            anyhow::Ok(())
        };
        if let Err(error) = done.await {
            tracing::warn!(%server_id, %error, "could not stop a server that must not be on");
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
            let ticket = Ticket::take(server_id).await;
            let row = servers::find(&state.db, server_id).await?;
            if row.is_some_and(|row| should_run(&row))
                && servers::open_job(&state.db, server_id).await?.is_none()
            {
                send_spec(&state, server_id, false).await??;
                send_power(&state, ticket, v1::PowerAction::Start).await?;
            }
            anyhow::Ok(())
        };
        if let Err(error) = done.await {
            tracing::warn!(%server_id, %error, "could not start a server after its install");
        }
    });
}

/// Whether the panel is to start the server by itself.
///
/// The wish alone does not say: a server that fell asleep was never told to stop, so it is still
/// wanted `running`, and its node wakes it when someone joins. So the wish and what the node
/// reported are read together: `running` and asleep is as it should be. When a sleep ends without
/// a start (stop, kill, suspension, sleep turned off, a restore or a move on the node), the wish
/// becomes `offline` where that report or change is stored (`servers::record_status`,
/// `servers::set_sleep`), so it is not started afterwards either.
fn should_run(row: &ServerRow) -> bool {
    // The panel is no admin, so it never starts a suspended server by itself.
    row.desired == Desired::Running && row.state == State::Offline && !row.asleep && !row.suspended
}

/// Sends what the panel decides by itself. Nothing is sent once a kill has overtaken it.
async fn send_power(
    state: &AppState,
    ticket: Ticket,
    action: v1::PowerAction,
) -> anyhow::Result<()> {
    if let Some(sent) = ticket.power(state, action, None, false, None).await? {
        sent?;
    }
    Ok(())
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
        Some(job)
            if matches!(job.kind, JobKind::Install | JobKind::Reinstall)
                && job.status == JobStatus::Pending =>
        {
            install(state, &row, &job).await
        }
        _ => Ok(()),
    }
}

async fn install(state: &AppState, row: &ServerRow, job: &Job) -> anyhow::Result<()> {
    // Both the request that made the job and the node's connection come here.
    let recently = |sends: &mut Sends| sends.accepted.is_some_and(|at| at.elapsed() < RESEND_AFTER);
    if sends(job.id, recently) {
        return Ok(());
    }
    let tries = sends(job.id, |sends| {
        sends.tries += 1;
        sends.tries
    });
    if tries > ATTEMPTS {
        return fail_install(state, row, job, "The node did not begin the install.").await;
    }
    let mut sent = send_spec(state, row.id, true).await?;
    // A delete may have ended the job while the node was answering.
    let open = servers::open_job(&state.db, row.id).await?;
    if open.is_none_or(|open| open.id != job.id) {
        return Ok(());
    }
    if sent.is_ok() {
        sent = state
            .hub
            .command(row.id, Action::Install(v1::Install {}))
            .await;
    }
    // The job becomes running when the node says that it is installing.
    match sent {
        Ok(()) => {
            sends(job.id, |sends| sends.accepted = Some(Instant::now()));
            Ok(())
        }
        Err(CommandError::NotConnected | CommandError::TooMany) => {
            sends(job.id, |sends| sends.tries -= 1);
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
            asleep: false,
        };
        servers::record_status(&state.db, row.id, &seen, None).await?;
        events::changed(state, row, &seen);
        schedules::events::changed(state, row, &seen);
        publish_state(state, row.id).await?;
    }
    finish(state, job.id, Some(why)).await?;
    Ok(())
}

/// Repeats `delete` until the node says that it no longer knows the server, which alone
/// means that nothing of it is left.
async fn delete(state: &AppState, row: &ServerRow, job: Option<Job>) -> anyhow::Result<()> {
    // Waits for an `apply` on its way. One sent later finds the deletion stored and is not
    // sent, so none can make the node take the server up again.
    drop(state.specs.hold(row.id).await);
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
            Err(CommandError::NotConnected | CommandError::TooMany) => return Ok(()),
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
    state.specs.forget(row.id);
    // Its backups go with it.
    state.backups.wake();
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
        let status = status_of(state, &row);
        state.hub.publish(server_id, SocketMessage::State(status));
    }
    Ok(())
}

/// Soft hyphen, fillers, separators, direction marks and overrides, and other characters
/// that take no space, so that text holding one does not show as it is written.
pub(crate) fn unseen(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0d}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e007f}'
            | '\u{e0100}'..='\u{e01ef}'
    )
}

/// A node's words, made safe to store and short enough to show.
pub(crate) fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() || unseen(c) { ' ' } else { c })
        .take(500)
        .collect::<String>()
        .trim()
        .to_owned()
}
