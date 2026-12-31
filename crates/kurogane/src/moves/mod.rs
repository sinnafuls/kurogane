//! Moves a server from one node to another, and removes what moves leave on the nodes.
//!
//! The database decides a move: [`db::switch`] and [`db::fail`] lock the server, so exactly one of
//! them happens. Before the switch nothing on the old node is touched but the temporary archive.
//! Meanwhile the hub is sealed: it sends nothing that could change the server's files or start it,
//! also for a request that looked for open jobs before the move began.
//!
//! A restart of the panel before the switch, at whatever step, fails the move before a node can
//! connect: the server is on the old node with its old ports, and the rows of `node_leftovers`
//! stored with the job have the archive and the half-made copy removed. After the switch the job
//! has succeeded and the rows for the old node are all that is left to do.

pub(crate) mod clone;
mod leftovers;
mod relay;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use futures_util::FutureExt;
use kurogane_core::api::{Job, JobStatus, SocketMessage};
use kurogane_db::{
    DbError,
    moves::{self as db, Plan},
    servers,
};
use kurogane_proto::v1::{self, FileJobStatus, backup_request::Operation, command::Action};
use tokio::{
    sync::{Notify, watch},
    time::{sleep, timeout},
};
use uuid::Uuid;

use crate::{
    AppState,
    api::servers::status_of,
    backups,
    hub::CommandError,
    supervisor::{clean, send_stale_spec, server_spec_with},
};

/// A node that says nothing new about a job for this long has lost it.
const STALL: Duration = Duration::from_secs(60 * 60);
/// Of the whole, packing is up to here and the relay up to the next.
const PACKED: u64 = 30;
const RELAYED: u64 = 80;

/// The job that a step of a move or a copy counts for, and the server it is on.
#[derive(Clone, Copy)]
struct Counted {
    server_id: Uuid,
    job_id: Uuid,
}

impl Counted {
    fn of(plan: &Plan) -> Self {
        Self {
            server_id: plan.server_id,
            job_id: plan.job.id,
        }
    }
}

/// Work that a node is asked to do and tells the panel about. `id` is what the server was
/// sealed with.
struct Asked {
    node_id: Uuid,
    server_id: Uuid,
    id: Uuid,
}

#[derive(Default)]
pub(crate) struct Work {
    /// The moves this process is at work on, and how to stop each.
    running: Mutex<HashMap<Uuid, Arc<Notify>>>,
    /// Nodes that leftovers are being removed from.
    busy: Mutex<HashSet<Uuid>>,
    wake: Notify,
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Work {
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }

    fn is_running(&self, job_id: Uuid) -> bool {
        held(&self.running).contains_key(&job_id)
    }
}

/// Fails the moves that a restart cut short, and removes leftovers from then on. Runs before
/// nodes can connect.
pub(crate) async fn start(state: &AppState) -> anyhow::Result<()> {
    for job_id in db::all_open(&state.db).await? {
        db::fail(
            &state.db,
            job_id,
            "The panel was restarted during the move.",
        )
        .await?;
    }
    clone::fail_all(state).await?;
    leftovers::start(state);
    Ok(())
}

/// Carries out a move that [`db::start`] has just stored.
pub(crate) fn run(state: &AppState, plan: Plan) {
    // Whatever was sent to the old node before is ahead of the archive's request.
    state.hub.seal(plan.server_id, plan.job.id);
    let stop = Arc::new(Notify::new());
    held(&state.moves.running).insert(plan.job.id, stop.clone());
    let state = state.clone();
    tokio::spawn(async move {
        let done = tokio::select! {
            biased;
            () = stop.notified() => None,
            done = async {
                // A cancel may have come before there was anything to stop.
                match db::open(&state.db, plan.server_id).await {
                    Ok(Some((job_id, _))) if job_id == plan.job.id => steps(&state, &plan).await,
                    Ok(_) => Err("The move was cancelled.".to_owned()),
                    Err(error) => {
                        tracing::warn!(%error, "could not read a move");
                        Err("The panel could not read the move.".to_owned())
                    }
                }
            } => Some(done),
        };
        if let Some(done) = done {
            finish(&state, &plan, done).await;
        }
        state.hub.unseal(plan.server_id, plan.job.id);
        held(&state.moves.running).remove(&plan.job.id);
        state.moves.wake();
    });
}

/// Switches, or ends the move as failed.
async fn finish(state: &AppState, plan: &Plan, done: Result<(), String>) {
    let why = match done {
        Ok(()) => {
            // Held over the switch: settings on their way were read for the node they go to.
            let current = state.specs.hold(plan.server_id).await;
            let console_base = state.hub.console_end(plan.server_id);
            match db::switch(&state.db, plan, console_base).await {
                Ok(true) => {
                    let base = state.hub.set_node(plan.server_id, plan.to);
                    drop(current);
                    // The old node had more to say while the switch was stored.
                    if let Some(base) = base.filter(|base| *base != console_base)
                        && let Err(error) =
                            db::set_console_base(&state.db, plan.server_id, base).await
                    {
                        tracing::warn!(server_id = %plan.server_id, %error, "could not store where a console goes on");
                    }
                    return switched(state, plan).await;
                }
                Ok(false) => "The server is no longer as it was when the move began.".to_owned(),
                Err(error) => {
                    tracing::error!(server_id = %plan.server_id, %error, "could not switch a server");
                    "The panel could not complete the move.".to_owned()
                }
            }
        }
        Err(why) => why,
    };
    loop {
        match end_failed(state, plan.server_id, plan.job.id, plan.from, &why).await {
            Ok(true) => return,
            // It is over already: cancelled, or switched after all.
            Ok(false) => match servers::job(&state.db, plan.job.id).await {
                Ok(Some(job)) if job.status == JobStatus::Succeeded => {
                    return switched(state, plan).await;
                }
                Ok(_) => return,
                Err(error) => tracing::error!(%error, "could not read a move"),
            },
            Err(error) => tracing::error!(%error, "could not end a move"),
        }
        sleep(Duration::from_secs(1)).await;
    }
}

async fn switched(state: &AppState, plan: &Plan) {
    let id = plan.server_id;
    state.hub.set_node(id, plan.to);
    *state.specs.hold(id).await = false;
    state.hub.unseal(id, plan.job.id);
    // Whatever was changed during the move went to the old node only.
    send_stale_spec(state, id);
    state.backups.wake();
    match servers::job(&state.db, plan.job.id).await {
        Ok(Some(job)) => publish(state, id, job),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "could not read a move"),
    }
    match servers::find(&state.db, id).await {
        Ok(Some(row)) => state
            .hub
            .publish(id, SocketMessage::State(status_of(state, &row))),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "could not read a moved server"),
    }
}

fn publish(state: &AppState, server_id: Uuid, job: Job) {
    state.hub.publish(server_id, SocketMessage::Job { job });
}

/// False when the move is over already.
async fn end_failed(
    state: &AppState,
    server_id: Uuid,
    job_id: Uuid,
    from: Uuid,
    why: &str,
) -> Result<bool, DbError> {
    // Queued before anything that may be done to the server again, so that the old node has
    // stopped packing by the time it is asked to start it. The answer is not waited for: the
    // leftover rows see to the rest.
    let cancel = Operation::Cancel(v1::CancelBackup {
        backup_id: job_id.to_string(),
    });
    let _ = state
        .hub
        .backup(from, None, Uuid::now_v7(), server_id, cancel)
        .now_or_never();
    let Some(job) = db::fail(&state.db, job_id, why).await? else {
        return Ok(false);
    };
    state.hub.unseal(server_id, job_id);
    publish(state, server_id, job);
    Ok(true)
}

/// Stops the server's move. False when it has none that is not past the switch.
pub(crate) async fn cancel(state: &AppState, server_id: Uuid) -> Result<bool, DbError> {
    let Some((job_id, from)) = db::open(&state.db, server_id).await? else {
        return Ok(false);
    };
    if !end_failed(state, server_id, job_id, from, "The move was cancelled.").await? {
        return Ok(false);
    }
    if let Some(stop) = held(&state.moves.running).get(&job_id) {
        stop.notify_one();
    }
    Ok(true)
}

async fn progress(state: &AppState, plan: Counted, percent: u64) -> Result<(), String> {
    let percent = i16::try_from(percent).unwrap_or(99);
    let job = db::progress(&state.db, plan.job_id, percent)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "could not note a job's progress");
            "The panel could not store the progress.".to_owned()
        })?;
    if let Some(job) = job {
        publish(state, plan.server_id, job);
    }
    Ok(())
}

/// Everything before the switch.
async fn steps(state: &AppState, plan: &Plan) -> Result<(), String> {
    let counted = Counted::of(plan);
    let pack_on_old = Asked {
        node_id: plan.from,
        server_id: plan.server_id,
        id: plan.job.id,
    };
    let (size, sha256) = pack(state, counted, pack_on_old, "moved").await?;
    progress(state, counted, PACKED).await?;

    let archive = (plan.job.id, size, sha256.clone());
    let mut all = vec![archive];
    for backup in &plan.backups {
        let size = u64::try_from(backup.size_bytes).map_err(|_| "A backup has no size.")?;
        all.push((backup.id, size, backup.sha256.clone()));
    }
    let total = all
        .iter()
        .fold(0u64, |total, (_, size, _)| total.saturating_add(*size))
        .max(1);
    let mut before = 0u64;
    let ends = relay::Ends {
        from: (plan.from, plan.server_id),
        to: (plan.to, plan.server_id),
    };
    for (id, size, sha256) in &all {
        let part = relay::Part {
            before,
            total,
            noted: PACKED,
        };
        relay::send(state, counted, ends, *id, *size, sha256, part).await?;
        before = before.saturating_add(*size);
    }
    progress(state, counted, RELAYED).await?;

    apply(state, plan).await?;
    let restore_on_new = Asked {
        node_id: plan.to,
        server_id: plan.server_id,
        id: plan.job.id,
    };
    restore(state, counted, restore_on_new, plan.job.id, size, sha256).await
}

/// Has a node pack the server's files, and says the size and hash of the archive. `what` names
/// what is not done when something is left out.
async fn pack(
    state: &AppState,
    counted: Counted,
    on: Asked,
    what: &str,
) -> Result<(u64, Vec<u8>), String> {
    let create = Operation::Create(v1::CreateBackup {
        place: v1::BackupPlace::Node.into(),
        moving: true,
    });
    let status = node_job(state, counted, on, create, 0, PACKED).await?;
    let Some(made) = status.backup else {
        return Err("The old node did not say what it packed.".into());
    };
    // Nothing may be missing from the archive: a move deletes the original.
    if !made.complete {
        let notes: Vec<_> = made.notes.iter().take(3).map(|note| clean(note)).collect();
        let mut why = format!("Not everything could be packed, so the server was not {what}.");
        if !notes.is_empty() {
            why = clean(&format!("{why} {}", notes.join("; ")));
        }
        return Err(why);
    }
    if made.sha256.len() != 32 {
        return Err("The old node did not say what it packed.".into());
    }
    Ok((made.size_bytes, made.sha256))
}

/// Has the new node take the settings.
async fn apply(state: &AppState, plan: &Plan) -> Result<(), String> {
    let spec = async {
        let row = servers::find(&state.db, plan.server_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("the server is gone"))?;
        let ports = db::held(&state.db, plan.job.id).await?;
        server_spec_with(&state.db, &row, &ports).await
    };
    let spec = spec.await.map_err(|error| {
        tracing::warn!(server_id = %plan.server_id, %error, "could not put a move's settings together");
        "The server's settings could not be put together.".to_owned()
    })?;
    state
        .hub
        .command_on(plan.to, plan.server_id, Action::Apply(spec))
        .await
        .map_err(|error| match error {
            CommandError::Refused { detail, .. } => {
                format!("The new node refused the settings: {}", clean(&detail))
            }
            _ => "The new node did not take the settings.".to_owned(),
        })
}

/// Has a node unpack the archive.
async fn restore(
    state: &AppState,
    counted: Counted,
    on: Asked,
    archive: Uuid,
    size_bytes: u64,
    sha256: Vec<u8>,
) -> Result<(), String> {
    let restore = Operation::Restore(v1::RestoreBackup {
        backup_id: archive.to_string(),
        place: v1::BackupPlace::Node.into(),
        size_bytes,
        sha256,
    });
    node_job(state, counted, on, restore, RELAYED, 99).await?;
    Ok(())
}

/// Asks a node to do a job there and waits for its end.
async fn node_job(
    state: &AppState,
    counted: Counted,
    on: Asked,
    operation: Operation,
    from: u64,
    to: u64,
) -> Result<FileJobStatus, String> {
    let lost = || "The connection to the node was lost.".to_owned();
    let (connection, news) = state
        .hub
        .watch_move(on.server_id, on.node_id)
        .ok_or_else(lost)?;
    let answer = state
        .hub
        .backup(on.node_id, Some(connection), on.id, on.server_id, operation)
        .await;
    backups::accepted(answer)?;
    ended(state, counted, news, from, to).await
}

async fn ended(
    state: &AppState,
    counted: Counted,
    mut news: watch::Receiver<Option<FileJobStatus>>,
    from: u64,
    to: u64,
) -> Result<FileJobStatus, String> {
    loop {
        let status = news.borrow_and_update().clone();
        if let Some(status) = status {
            if status.ended {
                let error = clean(&status.error);
                return if error.is_empty() {
                    Ok(status)
                } else {
                    Err(error)
                };
            }
            let share = (to - from) * u64::from(status.progress.min(100)) / 100;
            progress(state, counted, from + share).await?;
        }
        match timeout(STALL, news.changed()).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err("The node was not heard from again.".into()),
            Err(_) => return Err("The node has not got any further for an hour.".into()),
        }
    }
}
