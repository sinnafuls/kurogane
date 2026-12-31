//! Keeps the stored servers and what the nodes report in step.

mod send;
mod spec;
mod wish;
mod work;

#[cfg(test)]
mod tests;

use crate::extensions::events;
use crate::schedules;
use std::time::Duration;

use anyhow::Context;
use kurogane_core::{
    account::ActivityArea,
    api::{JobKind, JobStatus, SocketMessage},
    lifecycle::State,
};
use kurogane_db::{
    audit::{Actor, Note},
    private_networks,
    servers::{self, Desired, Observed, ServerRow},
};
use kurogane_proto::v1::{self, Hello};
use kurogane_template::BUNDLED;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    AppState,
    api::templates::suggested_group,
    backups,
    hub::{NodeEvent, time_from_millis},
    moves,
};

pub(crate) use send::{Specs, send_spec, send_stale_spec};
pub(crate) use spec::{CAN_SLEEP, server_spec_with};
pub(crate) use wish::{Ticket, overtake, start_under_way, wish_turn};
pub(crate) use work::{clean, drive, drive_unsent, forget, stop_unwanted, unseen};

const SWEEP_EVERY: Duration = Duration::from_secs(30);
/// How often an event is tried again when the database fails.
const EVENT_TRIES: u32 = 5;

/// Stores the bundled templates, registers every server with the hub, and starts handling
/// what the nodes report, in the background. Runs before nodes can connect.
pub async fn start(state: &AppState) -> anyhow::Result<()> {
    for bundled in BUNDLED {
        let template = bundled.template()?;
        let definition = serde_json::to_string(&template)?;
        let group = suggested_group(&template, None);
        servers::store_template(&state.db, Uuid::now_v7(), bundled.slug, &definition, group)
            .await?;
    }
    for (server_id, node_id, console_base) in servers::placements(&state.db).await? {
        let console_base = console_base.unsigned_abs();
        state.hub.add_placed(server_id, node_id, console_base);
    }
    let mut events = state
        .hub
        .take_events()
        .context("the node events are already being handled")?;
    let handler = state.clone();
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            handle(&handler, event).await;
        }
    });
    backups::start(state);
    // Before any node connects: the changes, moves and copies that a restart cut short.
    crate::changes::start(state).await?;
    moves::start(state).await?;
    crate::migration::resume(state).await?;
    let sweeper = state.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(SWEEP_EVERY);
        loop {
            every.tick().await;
            // An `apply` that was lost or refused is sent again.
            sweeper
                .specs
                .stale()
                .into_iter()
                .for_each(|id| send_stale_spec(&sweeper, id));
            match servers::unsent_jobs(&sweeper.db, time::Duration::seconds(30)).await {
                Ok(waiting) => waiting
                    .into_iter()
                    .for_each(|id| work::drive_if_idle(&sweeper, id)),
                Err(error) => tracing::warn!(%error, "could not look for waiting jobs"),
            }
        }
    });
    Ok(())
}

/// Never fails: what cannot be done is logged, and the node's next report or connection
/// puts it right.
async fn handle(state: &AppState, event: NodeEvent) {
    for attempt in 1..=EVENT_TRIES {
        let done = match &event {
            NodeEvent::Connected {
                node_id,
                connection,
                hello,
            } => match archives(state, *node_id, *connection, hello).await {
                Ok(()) => connected(state, *node_id, hello).await,
                failed => failed,
            },
            NodeEvent::FileJob { server_id, status } => file_job(state, *server_id, status).await,
            NodeEvent::Status {
                server_id, status, ..
            } => reported(state, *server_id, status).await,
            NodeEvent::Offline { node_id } => offline(state, *node_id).await,
        };
        match done {
            Ok(()) => return,
            Err(error) => {
                tracing::error!(%error, attempt, "could not handle a node's report");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

/// Brings the open archive, backup and restore jobs in line with what a node that has just
/// connected says.
async fn archives(
    state: &AppState,
    node_id: Uuid,
    connection: u64,
    hello: &Hello,
) -> anyhow::Result<()> {
    for row in servers::list_on_node(&state.db, node_id).await? {
        let Some(job) = servers::open_archive_job(&state.db, row.id).await? else {
            continue;
        };
        let id = job.id.to_string();
        let server = row.id.to_string();
        match hello
            .file_jobs
            .iter()
            .find(|status| status.job_id == id && status.server_id == server)
        {
            Some(status) => file_job(state, row.id, status).await?,
            None if state.hub.cut_short(node_id, connection, job.id) => {
                let why = "The node stopped before the job was done.";
                if job.kind == JobKind::Backup {
                    let (state, server_id) = (state.clone(), row.id);
                    // In its own task: it goes on until the database takes it, and the reports
                    // of every node wait for this one.
                    tokio::spawn(async move {
                        backups::cut_short(&state, server_id, job.id, why).await;
                    });
                } else {
                    servers::finish_archive(&state.db, job.id, row.id, Some(why)).await?;
                    if job.kind == JobKind::Extract {
                        let (state, server_id) = (state.clone(), row.id);
                        // In its own task: it asks the node, whose reports wait for this one.
                        tokio::spawn(async move {
                            crate::api::servers::world_abandoned(&state, server_id, job.id).await;
                        });
                    }
                }
            }
            None => {}
        }
    }
    // Some may have waited for this node to be removed from it.
    state.backups.wake();
    state.moves.wake();
    Ok(())
}

/// Stores how far an archive, backup or restore job is, or how it ended. Only a job of that server changes.
async fn file_job(
    state: &AppState,
    server_id: Uuid,
    status: &v1::FileJobStatus,
) -> anyhow::Result<()> {
    let Ok(job_id) = Uuid::parse_str(&status.job_id) else {
        return Ok(());
    };
    // At most 100, so it fits.
    let progress = status.progress.min(100) as i16;
    servers::archive_progress(&state.db, job_id, server_id, progress).await?;
    if status.ended {
        let job = servers::job(&state.db, job_id)
            .await?
            .filter(|job| backups::is_open(job, server_id));
        if job.as_ref().is_some_and(|job| job.kind == JobKind::Backup) {
            backups::ended(state, server_id, job_id, status);
            return Ok(());
        }
        let kind = job.as_ref().map(|job| job.kind);
        if kind == Some(JobKind::Import)
            && let Some(made) = &status.backup
        {
            let notes: Vec<String> = made.notes.iter().take(100).map(|n| clean(n)).collect();
            kurogane_db::migrations::add_notes(&state.db, job_id, &notes).await?;
        }
        let error = Some(clean(&status.error)).filter(|error| !error.is_empty());
        if kind == Some(JobKind::Extract) {
            let state = state.clone();
            // In its own task: a world import asks the node about what was unpacked.
            tokio::spawn(async move {
                let done =
                    crate::api::servers::world_extracted(&state, server_id, job_id, error).await;
                if let Err(error) = done {
                    tracing::error!(%error, "could not finish an extract job");
                }
            });
            return Ok(());
        }
        servers::finish_archive(&state.db, job_id, server_id, error.as_deref()).await?;
        state.hub.job_over(server_id, job_id);
        if matches!(kind, Some(JobKind::Restore | JobKind::Import)) {
            work::publish_state(state, server_id).await?;
        }
    }
    Ok(())
}

async fn offline(state: &AppState, node_id: Uuid) -> anyhow::Result<()> {
    for row in servers::list_on_node(&state.db, node_id).await? {
        work::publish_state(state, row.id).await?;
    }
    Ok(())
}

async fn connected(state: &AppState, node_id: Uuid, hello: &Hello) -> anyhow::Result<()> {
    for row in servers::list_on_node(&state.db, node_id).await? {
        let id = row.id.to_string();
        let status = hello.servers.iter().find(|status| status.server_id == id);
        let mut may_start = row.state != State::Crashed;
        let reported = match status.map(|status| (status, state_of(status))) {
            Some((status, Some(seen))) => {
                // An install that succeeded while the panel was away ends the earlier crash.
                may_start |= observe(state, &row, seen, status, true).await?;
                Some(seen)
            }
            // What the node holds cannot be read, so nothing is assumed about it.
            Some((_, None)) => continue,
            None => {
                missing(state, &row).await?;
                None
            }
        };
        // Looked at here, before any report on this connection is handled. A server with work
        // under way is left to that work, even if it is done by the time `reconcile` runs.
        let busy = servers::open_job(&state.db, row.id).await?.is_some();
        work::reconcile(state, row.id, reported, may_start, busy);
    }
    Ok(())
}

/// The node no longer holds a server that the panel placed on it.
async fn missing(state: &AppState, row: &ServerRow) -> anyhow::Result<()> {
    let job = servers::open_job(&state.db, row.id)
        .await?
        .filter(|job| matches!(job.kind, JobKind::Install | JobKind::Reinstall));
    let running = job.as_ref().filter(|job| job.status == JobStatus::Running);
    let (next, problem) = if running.is_some() || (job.is_none() && row.state == State::Installing)
    {
        (State::InstallFailed, Some("The install was interrupted."))
    // What the node no longer holds does not sleep there either.
    } else if row.state.is_live() || row.asleep {
        (State::Offline, None)
    } else {
        return work::publish_state(state, row.id).await;
    };
    let seen = Observed {
        state: next,
        changed_at: OffsetDateTime::now_utc(),
        started_at: None,
        exit_code: None,
        out_of_memory: false,
        problem,
        asleep: false,
    };
    servers::record_status(&state.db, row.id, &seen, None).await?;
    events::changed(state, row, &seen);
    schedules::events::changed(state, row, &seen);
    work::publish_state(state, row.id).await?;
    if let Some(job) = running {
        work::finish(state, job.id, problem).await?;
    }
    Ok(())
}

async fn reported(
    state: &AppState,
    server_id: Uuid,
    status: &v1::ServerStatus,
) -> anyhow::Result<()> {
    let Some(seen) = state_of(status) else {
        tracing::warn!(%server_id, state = status.state, "a node reported a state that does not exist");
        return Ok(());
    };
    let Some(row) = servers::find(&state.db, server_id).await? else {
        return Ok(());
    };
    let installed = observe(state, &row, seen, status, false).await?;
    if installed && seen == State::Offline && row.desired == Desired::Running {
        work::start_installed(state, server_id);
    }
    // A start that was under way when it was suspended, or a restart the node made by itself.
    // Or it sleeps although it is wanted off: a stop that the node never got. Only with the wish
    // `offline`: a node that wakes a sleeping server is doing as asked.
    if row.desired == Desired::Offline
        && ((row.suspended && matches!(seen, State::Starting | State::Running)) || status.asleep)
    {
        stop_unwanted(state, server_id);
    }
    Ok(())
}

/// Stores a report and moves the install job along. True when that job just succeeded.
async fn observe(
    state: &AppState,
    row: &ServerRow,
    seen: State,
    status: &v1::ServerStatus,
    after_connect: bool,
) -> anyhow::Result<bool> {
    let job = servers::open_job(&state.db, row.id)
        .await?
        .filter(|job| matches!(job.kind, JobKind::Install | JobKind::Reinstall));
    let running = job
        .as_ref()
        .is_some_and(|job| job.status == JobStatus::Running);

    let joined = status.private_network.as_ref().and_then(|private| {
        let network = Uuid::parse_str(&private.network_id).ok()?;
        Some((network, private.alias.as_str(), private.applied))
    });
    private_networks::reported(&state.db, row.id, joined).await?;

    // `created` says only that nothing has been installed. It never replaces what the panel
    // knows, except that after a restart it means an install was cut short.
    let interrupted = seen == State::Created && running && after_connect;
    if seen == State::Created && !interrupted && row.state != State::Created {
        work::publish_state(state, row.id).await?;
        return Ok(false);
    }

    let now = OffsetDateTime::now_utc();
    // A node's clock cannot put a change into the future.
    let changed_at = time_from_millis(status.changed_at_ms).min(now);
    let started_at = seen.is_live().then(|| {
        status
            .started_at_ms
            .map(|at| time_from_millis(at).min(now))
            .or(row.started_at)
            .unwrap_or(changed_at)
    });
    let mut problem = Some(clean(&status.problem)).filter(|problem| !problem.is_empty());
    if interrupted {
        problem = Some("The install was interrupted.".to_owned());
    }
    let observed = Observed {
        state: if interrupted {
            State::InstallFailed
        } else {
            seen
        },
        changed_at,
        started_at,
        exit_code: status.exit_code,
        out_of_memory: status.out_of_memory,
        problem: problem.as_deref(),
        asleep: status.asleep && seen == State::Offline,
    };
    let note = crash_note(row, observed.state);
    let lost = servers::record_status(&state.db, row.id, &observed, note.as_ref()).await?;
    if let Some(error) = lost {
        tracing::error!(server_id = %row.id, %error, "stored a node's report without its audit entry");
    }
    let crashed_anew = observed.state == State::Crashed && row.state != State::Crashed;
    if crashed_anew || matches!(observed.state, State::Starting | State::Running) {
        wish::start_over(row.id);
    }
    events::changed(state, row, &observed);
    schedules::events::changed(state, row, &observed);
    work::publish_state(state, row.id).await?;

    let Some(job) = job else {
        return Ok(false);
    };
    match observed.state {
        State::Installing => {
            if let Some(job) = servers::start_job(&state.db, job.id).await? {
                state.hub.publish(row.id, SocketMessage::Job { job });
            }
        }
        // Only a job that was seen installing has an outcome. Anything else is how the
        // server was before.
        State::Created => {}
        State::InstallFailed if running => {
            let why = problem.as_deref().unwrap_or("The install failed.");
            work::finish(state, job.id, Some(why)).await?;
        }
        State::InstallFailed => {}
        State::Offline | State::Starting | State::Running | State::Stopping | State::Crashed => {
            if running {
                return work::finish(state, job.id, None).await;
            }
        }
    }
    Ok(false)
}

/// The entry for a crash, or for the start that a node makes by itself after one.
fn crash_note(row: &ServerRow, next: State) -> Option<Note> {
    let action = if next == State::Crashed && row.state != State::Crashed {
        "server.crash"
    } else if row.state == State::Crashed
        && matches!(next, State::Starting | State::Running)
        // Someone who starts a crashed server leaves their own entry after the crash's.
        && !wish::start_under_way(row.id)
    {
        "server.crash_restart"
    } else {
        return None;
    };
    let node = Actor::node(row.node_id, row.node_name.clone(), None);
    let area = Some(ActivityArea::Power);
    Some(Note::server(&node, action, area, row.id, &row.name))
}

fn state_of(status: &v1::ServerStatus) -> Option<State> {
    use v1::ServerState as Wire;
    Some(match Wire::try_from(status.state).ok()? {
        Wire::Unspecified => return None,
        Wire::Created => State::Created,
        Wire::Installing => State::Installing,
        Wire::InstallFailed => State::InstallFailed,
        Wire::Offline => State::Offline,
        Wire::Starting => State::Starting,
        Wire::Running => State::Running,
        Wire::Stopping => State::Stopping,
        Wire::Crashed => State::Crashed,
    })
}
