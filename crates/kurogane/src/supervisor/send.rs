//! Sending a node the settings of a server.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use kurogane_db::servers::{self, Desired};
use kurogane_proto::v1::command::Action;
use tokio::sync::OwnedMutexGuard;
use uuid::Uuid;

use super::spec::server_spec;
use crate::{AppState, hub::CommandError};

/// Per server, whether its node has accepted the settings as they are stored. The lock is held
/// while they are sent and while they are changed, so an older `apply` never follows a newer one.
/// Nothing is confirmed after a restart of the panel.
#[derive(Default)]
pub(crate) struct Specs(Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<bool>>>>);

impl Specs {
    fn inner(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Arc<tokio::sync::Mutex<bool>>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whoever changes the settings holds this, and sets it to false before storing them.
    pub(crate) async fn hold(&self, server_id: Uuid) -> OwnedMutexGuard<bool> {
        let lock = self.inner().entry(server_id).or_default().clone();
        lock.lock_owned().await
    }

    pub(crate) fn forget(&self, server_id: Uuid) {
        self.inner().remove(&server_id);
    }

    /// The servers whose node may hold older settings, and that nothing is being done about.
    pub(super) fn stale(&self) -> Vec<Uuid> {
        self.inner()
            .iter()
            .filter(|(_, lock)| lock.try_lock().is_ok_and(|current| !*current))
            .map(|(id, _)| *id)
            .collect()
    }
}

/// Sends `apply` and waits for the node. Without `always`, only when the node is not known to
/// have the stored settings. Nothing is sent for a server that is gone or being deleted.
pub(crate) async fn send_spec(
    state: &AppState,
    server_id: Uuid,
    always: bool,
) -> anyhow::Result<Result<(), CommandError>> {
    let mut current = state.specs.hold(server_id).await;
    if *current && !always {
        return Ok(Ok(()));
    }
    let Some(row) = servers::find(&state.db, server_id).await? else {
        drop(current);
        state.specs.forget(server_id);
        return Ok(Ok(()));
    };
    if row.desired == Desired::Deleted {
        return Ok(Ok(()));
    }
    *current = false;
    if !state.hub.is_online(row.node_id) {
        return Ok(Err(CommandError::NotConnected));
    }
    let spec = server_spec(&state.db, &row).await?;
    let sent = state.hub.command(server_id, Action::Apply(spec)).await;
    *current = sent.is_ok();
    Ok(sent)
}

/// As [`send_spec`] for stale settings, in the background. The node also gets them when it
/// next connects and before the server is next started.
pub(crate) fn send_stale_spec(state: &AppState, server_id: Uuid) {
    let state = state.clone();
    tokio::spawn(async move {
        match send_spec(&state, server_id, false).await {
            Ok(Ok(()) | Err(CommandError::NotConnected)) => {}
            Ok(Err(error)) => {
                tracing::warn!(%server_id, %error, "a node did not take a server's settings");
            }
            Err(error) => {
                tracing::warn!(%server_id, %error, "could not send a server's settings");
            }
        }
    });
}
