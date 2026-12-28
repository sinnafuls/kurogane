//! Sending a node the settings of a server.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use kurogane_db::servers::{self, Desired};
use kurogane_proto::v1::{CommandOutcome, command::Action};
use tokio::{sync::OwnedMutexGuard, time::Instant};
use uuid::Uuid;

use super::{
    clean,
    spec::{TooLarge, server_spec},
    work::publish_state,
};
use crate::{AppState, hub::CommandError};

/// Per server, whether its node has accepted the settings as they are stored. The lock is held
/// while they are sent and while they are changed, so an older `apply` never follows a newer one.
/// Nothing is confirmed after a restart of the panel.
#[derive(Default)]
pub(crate) struct Specs {
    locks: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<bool>>>>,
    refused: Mutex<HashMap<Uuid, Refusal>>,
}

/// A node did not take a server's settings.
struct Refusal {
    problem: String,
    /// Since the settings changed or the node connected.
    failures: u32,
    /// Not sent again by itself before then.
    retry_at: Instant,
}

const RETRY_FIRST: Duration = Duration::from_secs(30);
const RETRY_MOST: Duration = Duration::from_secs(60 * 60);

/// How long to leave a node alone that has refused `failures` times in a row.
fn backoff(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    RETRY_FIRST.saturating_mul(1 << doublings).min(RETRY_MOST)
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Specs {
    /// Whoever changes the settings holds this, and sets it to false before storing them.
    pub(crate) async fn hold(&self, server_id: Uuid) -> OwnedMutexGuard<bool> {
        let lock = held(&self.locks).entry(server_id).or_default().clone();
        lock.lock_owned().await
    }

    pub(crate) fn forget(&self, server_id: Uuid) {
        held(&self.locks).remove(&server_id);
        held(&self.refused).remove(&server_id);
    }

    /// What to show as the server's problem, when its node refused its settings.
    pub(crate) fn problem(&self, server_id: Uuid) -> Option<String> {
        held(&self.refused)
            .get(&server_id)
            .map(|refusal| refusal.problem.clone())
    }

    /// Ends the waiting, after a change of the settings or a new connection. What was refused
    /// is still shown until the node has answered again.
    pub(crate) fn retry(&self, server_id: Uuid) {
        if let Some(refusal) = held(&self.refused).get_mut(&server_id) {
            refusal.failures = 0;
            refusal.retry_at = Instant::now();
        }
    }

    fn refuse(&self, server_id: Uuid, problem: String) {
        let mut refused = held(&self.refused);
        let refusal = refused.entry(server_id).or_insert_with(|| Refusal {
            problem: String::new(),
            failures: 0,
            retry_at: Instant::now(),
        });
        refusal.problem = problem;
        refusal.failures += 1;
        refusal.retry_at = Instant::now() + backoff(refusal.failures);
    }

    #[cfg(test)]
    pub(crate) fn failures(&self, server_id: Uuid) -> u32 {
        held(&self.refused)
            .get(&server_id)
            .map_or(0, |refusal| refusal.failures)
    }

    /// Whether there was a refusal to take back.
    fn accept(&self, server_id: Uuid) -> bool {
        held(&self.refused).remove(&server_id).is_some()
    }

    /// The servers whose node may hold older settings, that nothing is being done about and
    /// that are not being left alone.
    pub(crate) fn stale(&self) -> Vec<Uuid> {
        let now = Instant::now();
        let refused = held(&self.refused);
        held(&self.locks)
            .iter()
            .filter(|(id, lock)| {
                refused
                    .get(id)
                    .is_none_or(|refusal| refusal.retry_at <= now)
                    && lock.try_lock().is_ok_and(|current| !*current)
            })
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
    let sent = match server_spec(&state.db, &row).await {
        Ok(spec) => state.hub.command(server_id, Action::Apply(spec)).await,
        Err(error) if error.is::<TooLarge>() => Err(CommandError::Refused {
            outcome: CommandOutcome::Invalid,
            detail: error.to_string(),
        }),
        // Left alone like a refusal, as trying again at once would end the same way.
        Err(error) => {
            let why = "The server's settings could not be put together.";
            state.specs.refuse(server_id, why.into());
            publish_state(state, server_id).await?;
            return Err(error);
        }
    };
    *current = sent.is_ok();
    let changed = match &sent {
        Ok(()) => state.specs.accept(server_id),
        Err(CommandError::Refused { detail, .. }) => {
            let why = format!("The server's settings were refused: {}", clean(detail));
            state.specs.refuse(server_id, why);
            true
        }
        Err(_) => false,
    };
    if changed {
        publish_state(state, server_id).await?;
    }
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use uuid::Uuid;

    use super::{Specs, backoff};

    #[tokio::test(start_paused = true)]
    async fn a_refused_server_is_stale_again_only_when_it_is_due() {
        let specs = Specs::default();
        let id = Uuid::nil();
        drop(specs.hold(id).await);
        let after = async |seconds| {
            tokio::time::advance(Duration::from_secs(seconds)).await;
            specs.stale() == [id]
        };
        for _ in 0..3 {
            specs.refuse(id, "no".into());
        }
        assert!(!after(119).await);
        assert!(after(1).await);
        specs.refuse(id, "no".into());
        specs.retry(id);
        assert!(after(0).await);
        specs.refuse(id, "no".into());
        assert!(after(30).await);
    }

    #[test]
    fn a_node_that_keeps_refusing_is_asked_ever_more_rarely() {
        let seconds = |failures| backoff(failures).as_secs();
        assert_eq!([1, 2, 3, 7].map(seconds), [30, 60, 120, 1920]);
        assert_eq!(backoff(8), Duration::from_secs(3600));
        assert_eq!(backoff(u32::MAX), Duration::from_secs(3600));
    }
}
