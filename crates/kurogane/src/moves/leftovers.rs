//! Asks the nodes to delete what `node_leftovers` says they still have, until each says that it
//! is gone. A node that is away is asked once it is back.

use std::{collections::HashSet, time::Duration};

use kurogane_db::moves::{self as db, Leftover};
use kurogane_proto::v1::{
    self, CommandOutcome, FileOutcome, backup_request::Operation, command::Action,
};
use tokio::time::{MissedTickBehavior, interval, sleep};
use uuid::Uuid;

use super::held;
use crate::{AppState, hub::CommandError};

const SWEEP_EVERY: Duration = Duration::from_secs(30);
/// Between one `delete` and the next, while a node is still removing.
const AGAIN: Duration = Duration::from_secs(3);

pub(super) fn start(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        let mut every = interval(SWEEP_EVERY);
        every.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = every.tick() => {}
                () = state.moves.wake.notified() => {}
            }
            if let Err(error) = sweep(&state).await {
                tracing::warn!(%error, "could not look for what nodes have to remove");
            }
        }
    });
}

/// One task for each node, so that a slow one holds up no other.
async fn sweep(state: &AppState) -> anyhow::Result<()> {
    let nodes: HashSet<Uuid> = db::leftovers(&state.db)
        .await?
        .iter()
        .map(|row| row.node_id)
        .collect();
    for node_id in nodes {
        if !state.hub.is_online(node_id) || !held(&state.moves.busy).insert(node_id) {
            continue;
        }
        let state = state.clone();
        tokio::spawn(async move {
            let mut under_way = false;
            // Read only now that the node is this task's. A row that an earlier task removed
            // meanwhile may let the server move back here, where a late `delete` would take it.
            let rows = db::leftovers(&state.db).await.unwrap_or_else(|error| {
                tracing::warn!(%error, "could not look for what a node has to remove");
                Vec::new()
            });
            for row in rows.into_iter().filter(|row| row.node_id == node_id) {
                // A cancelled move may still be sending what it then has to take back.
                if row.move_id.is_some_and(|id| state.moves.is_running(id)) {
                    continue;
                }
                match remove(&state, &row).await {
                    Ok(true) => {
                        if let Err(error) = db::removed(&state.db, row.id).await {
                            tracing::warn!(%error, "could not forget what a node removed");
                        }
                    }
                    Ok(false) => under_way = true,
                    Err(problem) => {
                        tracing::warn!(%node_id, server_id = %row.server_id, %problem, "a node did not remove a moved server's files");
                    }
                }
            }
            if under_way {
                sleep(AGAIN).await;
            }
            held(&state.moves.busy).remove(&node_id);
            if under_way {
                state.moves.wake();
            }
        });
    }
    Ok(())
}

/// Whether it is gone. False while the node is removing it.
async fn remove(state: &AppState, row: &Leftover) -> Result<bool, String> {
    let Some(backup_id) = row.backup_id else {
        let sent = state
            .hub
            .command_on(row.node_id, row.server_id, Action::Delete(v1::Delete {}))
            .await;
        return match sent {
            Ok(()) => Ok(false),
            Err(CommandError::Refused {
                outcome: CommandOutcome::UnknownServer,
                ..
            }) => Ok(true),
            Err(error) => Err(error.to_string()),
        };
    };
    let backup_id = backup_id.to_string();
    // The node may still be making it.
    ask(
        state,
        row,
        Operation::Cancel(v1::CancelBackup {
            backup_id: backup_id.clone(),
        }),
    )
    .await?;
    ask(
        state,
        row,
        Operation::Remove(v1::RemoveBackup { backup_id }),
    )
    .await?;
    Ok(true)
}

async fn ask(state: &AppState, row: &Leftover, operation: Operation) -> Result<(), String> {
    let answer = state
        .hub
        .backup(row.node_id, None, Uuid::now_v7(), row.server_id, operation)
        .await
        .map_err(|error| error.to_string())?;
    if answer.outcome == i32::from(FileOutcome::Ok) {
        Ok(())
    } else {
        Err(answer.detail)
    }
}
