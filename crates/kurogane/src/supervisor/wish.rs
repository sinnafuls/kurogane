//! Power actions and the wishes they record, for requests that overtake each other.
//!
//! Actions take turns with [`wish_turn`], except a kill, which goes out at once. So a kill
//! can pass an action that was asked for before it: that one must then neither be sent, if
//! it has not been yet, nor put its own wish back over the kill's.

use std::{
    collections::{HashMap, HashSet},
    pin::pin,
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
};

use futures_util::FutureExt;
use kurogane_db::{
    DbError,
    audit::Note,
    servers::{self, Desired},
};
use kurogane_proto::v1::{self, command::Action};
use uuid::Uuid;

use crate::{AppState, hub::CommandError};

pub(super) type Locks<T = ()> = Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<T>>>>;

static TURNS: LazyLock<Locks> = LazyLock::new(Locks::default);
static LEDGERS: LazyLock<Locks<Ledger>> = LazyLock::new(Locks::default);

/// The servers that have been sent a start or a restart that was not refused and that no report
/// has shown to have taken effect. Lost with the panel: a start that is under way then is taken
/// for the node's own.
static STARTS: LazyLock<Mutex<HashSet<Uuid>>> = LazyLock::new(Mutex::default);

fn starts() -> MutexGuard<'static, HashSet<Uuid>> {
    STARTS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn start_under_way(server_id: Uuid) -> bool {
    starts().contains(&server_id)
}

/// A report has shown the server starting, or crashing anew.
pub(super) fn start_over(server_id: Uuid) {
    starts().remove(&server_id);
}

/// Locked only to store a wish and hand a command to the hub, never while a node is awaited.
#[derive(Default)]
struct Ledger {
    /// How many kills have been sent.
    kills: u64,
    next: u64,
    /// The wish to fall back to when every open one is refused.
    settled: Option<Desired>,
    /// Wishes whose node has not answered yet, oldest first.
    open: Vec<(u64, Desired)>,
}

/// The server's lock. Those nobody holds are dropped on the way.
pub(super) fn lock_of<T: Default>(locks: &Locks<T>, server_id: Uuid) -> Arc<tokio::sync::Mutex<T>> {
    let mut locks = locks.lock().unwrap_or_else(PoisonError::into_inner);
    locks.retain(|id, lock| *id == server_id || Arc::strong_count(lock) > 1);
    locks.entry(server_id).or_default().clone()
}

/// Held from reading what the user wants of a server until what follows from it has been
/// sent and answered, so that nothing acts on a wish that is about to change.
pub(crate) async fn wish_turn(server_id: Uuid) -> tokio::sync::OwnedMutexGuard<()> {
    lock_of(&TURNS, server_id).lock_owned().await
}

/// What was asked for and not yet sent is not sent any more, as after a kill.
pub(crate) async fn overtake(server_id: Uuid) {
    lock_of(&LEDGERS, server_id).lock().await.kills += 1;
}

/// Taken when an action is asked for, or before the panel reads the wish it is about to act
/// on. A kill sent after that overtakes it.
pub(crate) struct Ticket {
    server_id: Uuid,
    ledger: Arc<tokio::sync::Mutex<Ledger>>,
    kills: u64,
}

impl Ticket {
    pub(crate) async fn take(server_id: Uuid) -> Self {
        let ledger = lock_of(&LEDGERS, server_id);
        let kills = ledger.lock().await.kills;
        Self {
            server_id,
            ledger,
            kills,
        }
    }

    /// Stores `wish`, if there is one, with `note` as the entry of whoever asked for it, sends
    /// the action and waits for the node. A refused wish is taken back unless `keep` is set. `None` when a kill has overtaken the action,
    /// which is then not sent.
    pub(crate) async fn power(
        self,
        state: &AppState,
        action: v1::PowerAction,
        wish: Option<Desired>,
        keep: bool,
        note: Option<&Note>,
    ) -> Result<Option<Result<(), CommandError>>, DbError> {
        let kill = action == v1::PowerAction::Kill;
        let mut ledger = self.ledger.lock().await;
        if !kill && ledger.kills != self.kills {
            return Ok(None);
        }
        let mut entry = None;
        if let Some(wish) = wish {
            if ledger.open.is_empty() {
                let row = servers::find(&state.db, self.server_id).await?;
                ledger.settled = row.map(|row| row.desired);
            }
            // Stored first: the node may act and drop the connection before its answer is
            // here. A panel that dies before a refusal arrives leaves the refused wish.
            servers::set_desired(&state.db, self.server_id, wish, note).await?;
            ledger.next += 1;
            let number = ledger.next;
            ledger.open.push((number, wish));
            entry = Some(number);
        }
        ledger.kills += u64::from(kill);
        // Noted before the send, as the node may report before it answers.
        let start = matches!(action, v1::PowerAction::Start | v1::PowerAction::Restart);
        let noted = start && starts().insert(self.server_id);
        let command = Action::Power(action.into());
        let mut sending = pin!(state.hub.command(self.server_id, command));
        // The first poll sends, so nothing can get between the check above and the node.
        let sent = (&mut sending).now_or_never();
        drop(ledger);
        let sent = match sent {
            Some(sent) => sent,
            None => sending.await,
        };
        // An earlier start that is still under way is left standing.
        if noted && !matches!(sent, Ok(()) | Err(CommandError::NoAnswer)) {
            start_over(self.server_id);
        }
        if let Some(number) = entry {
            // Without an answer the node may still act.
            let stands = keep || matches!(sent, Ok(()) | Err(CommandError::NoAnswer));
            let mut ledger = self.ledger.lock().await;
            // Gone when a newer action has been accepted since.
            if let Some(at) = ledger.open.iter().position(|(open, _)| *open == number) {
                if stands {
                    ledger.settled = Some(ledger.open[at].1);
                    ledger.open.drain(..=at);
                } else {
                    ledger.open.remove(at);
                }
                let newest = ledger.open.last().map(|(_, wish)| *wish);
                if let Some(wish) = newest.or(ledger.settled) {
                    servers::set_desired(&state.db, self.server_id, wish, None).await?;
                }
            }
        }
        Ok(Some(sent))
    }
}
