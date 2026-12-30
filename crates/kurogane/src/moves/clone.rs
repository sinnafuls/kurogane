//! Copies a server: the steps of a move, into a new server. The source is only packed, with the
//! hub sealed as for a move so that nothing changes meanwhile.
//!
//! A failure, a cancel by deleting the new server, or a restart of the panel ends both jobs and
//! deletes the new server in one transaction. The rows of `node_leftovers` remove the archives.

use std::sync::Arc;

use futures_util::FutureExt as _;
use kurogane_core::api::{Job, SocketMessage};
use kurogane_db::{
    DbError,
    audit::Actor,
    clones::{self as db, Ended, Failed, Plan},
    servers,
};
use kurogane_proto::v1::{self, backup_request::Operation};
use tokio::{sync::Notify, time::sleep};
use uuid::Uuid;

use super::{Asked, Counted, PACKED, RELAYED, held, pack, progress, relay, restore};
use crate::{
    AppState,
    api::servers::status_of,
    supervisor::{self, clean, send_spec, send_stale_spec},
};

/// Carries out a copy that [`db::start`] has just stored.
pub(crate) fn run(state: &AppState, plan: Plan) {
    // Whatever was sent to the source's node before is ahead of the archive's request.
    state.hub.seal(plan.source_id, plan.hold.id);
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
                    Ok(Some(open)) if open.0 == plan.job.id => steps(&state, &plan).await,
                    Ok(_) => Err("The copy was cancelled.".to_owned()),
                    Err(error) => {
                        tracing::warn!(%error, "could not read a copy");
                        Err("The panel could not read the copy.".to_owned())
                    }
                }
            } => Some(done),
        };
        if let Some(done) = done {
            finish(&state, &plan, done).await;
        }
        release(&state, plan.server_id, plan.job.id).await;
        release(&state, plan.source_id, plan.hold.id).await;
        held(&state.moves.running).remove(&plan.job.id);
        state.moves.wake();
    });
}

/// Lets a server be worked on again, and gives its node what was changed meanwhile.
async fn release(state: &AppState, server_id: Uuid, sealed_with: Uuid) {
    state.hub.unseal(server_id, sealed_with);
    *state.specs.hold(server_id).await = false;
    send_stale_spec(state, server_id);
}

async fn steps(state: &AppState, plan: &Plan) -> Result<(), String> {
    let counted = Counted {
        server_id: plan.server_id,
        job_id: plan.job.id,
    };
    let source = Asked {
        node_id: plan.from,
        server_id: plan.source_id,
        id: plan.hold.id,
    };
    let (size, sha256) = pack(state, counted, source, "copied").await?;
    progress(state, counted, PACKED).await?;

    let ends = relay::Ends {
        from: (plan.from, plan.source_id),
        to: (plan.to, plan.server_id),
    };
    let part = relay::Part {
        before: 0,
        total: size.max(1),
        noted: PACKED,
    };
    relay::send(state, counted, ends, plan.hold.id, size, &sha256, part).await?;
    progress(state, counted, RELAYED).await?;

    match send_spec(state, plan.server_id, true).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            return Err(clean(&format!(
                "The node did not take the settings: {error}"
            )));
        }
        Err(error) => {
            tracing::warn!(server_id = %plan.server_id, %error, "could not put a copy's settings together");
            return Err("The server's settings could not be put together.".to_owned());
        }
    }
    state.hub.seal(plan.server_id, plan.job.id);
    let new = Asked {
        node_id: plan.to,
        server_id: plan.server_id,
        id: plan.job.id,
    };
    restore(state, counted, new, plan.hold.id, size, sha256).await
}

fn publish(state: &AppState, all: Vec<Ended>) {
    for Ended { server_id, job } in all {
        state.hub.publish(server_id, SocketMessage::Job { job });
    }
}

/// Ends the copy as done or failed, however long the database takes to be there again.
async fn finish(state: &AppState, plan: &Plan, done: Result<(), String>) {
    let why = match done {
        Ok(()) => match db::finish(&state.db, plan).await {
            Ok(Some(all)) => {
                publish(state, all);
                match servers::find(&state.db, plan.server_id).await {
                    Ok(Some(row)) => state
                        .hub
                        .publish(plan.server_id, SocketMessage::State(status_of(state, &row))),
                    Ok(None) => {}
                    Err(error) => tracing::warn!(%error, "could not read a copied server"),
                }
                return;
            }
            Ok(None) => "The copy was cancelled.".to_owned(),
            Err(error) => {
                tracing::error!(server_id = %plan.server_id, %error, "could not complete a copy");
                "The panel could not complete the copy.".to_owned()
            }
        },
        Err(why) => why,
    };
    // Queued before anything that may be done to the source again.
    cancel_packing(state, plan.from, plan.source_id, plan.hold.id);
    while let Err(error) = end_failed(state, plan.job.id, &why, &Actor::system(), None).await {
        tracing::error!(%error, "could not end a copy");
        sleep(std::time::Duration::from_secs(1)).await;
    }
}

fn cancel_packing(state: &AppState, node_id: Uuid, source_id: Uuid, hold_id: Uuid) {
    let cancel = Operation::Cancel(v1::CancelBackup {
        backup_id: hold_id.to_string(),
    });
    // The answer is not waited for: the leftover rows see to the rest.
    let _ = state
        .hub
        .backup(node_id, None, Uuid::now_v7(), source_id, cancel)
        .now_or_never();
}

/// Ends the copy and sets about deleting the new server. The job of that, unless the copy was
/// over already.
async fn end_failed(
    state: &AppState,
    job_id: Uuid,
    why: &str,
    by: &Actor,
    user_id: Option<Uuid>,
) -> Result<Option<Job>, DbError> {
    let Some(Failed { ended, delete }) = db::fail(&state.db, job_id, why, by, user_id).await?
    else {
        return Ok(None);
    };
    let server_id = delete.server_id;
    // So that the node can be told to delete it.
    state.hub.unseal(server_id, job_id);
    publish(state, ended);
    state.hub.publish(
        server_id,
        SocketMessage::Job {
            job: delete.clone(),
        },
    );
    supervisor::drive(state, server_id);
    Ok(Some(delete))
}

/// Stops the copy that fills this server, which deletes it. None when there is none.
pub(crate) async fn cancel(
    state: &AppState,
    server_id: Uuid,
    by: &Actor,
    user_id: Uuid,
) -> Result<Option<Job>, DbError> {
    let Some((job_id, from, source_id, hold_id)) = db::open(&state.db, server_id).await? else {
        return Ok(None);
    };
    cancel_packing(state, from, source_id, hold_id);
    let why = "The copy was cancelled.";
    let delete = end_failed(state, job_id, why, by, Some(user_id)).await?;
    if delete.is_some() {
        if let Some(stop) = held(&state.moves.running).get(&job_id) {
            stop.notify_one();
        }
        release(state, source_id, hold_id).await;
    }
    Ok(delete)
}

/// Fails the copies that a restart cut short, before nodes can connect.
pub(super) async fn fail_all(state: &AppState) -> anyhow::Result<()> {
    for job_id in db::all_open(&state.db).await? {
        let why = "The panel was restarted during the copy.";
        db::fail(&state.db, job_id, why, &Actor::system(), None).await?;
    }
    Ok(())
}
