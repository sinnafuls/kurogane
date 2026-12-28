//! Transfers on their way: what the panel has asked nodes to open, and how many are open.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use kurogane_proto::v1::Chunk;
use tokio::{
    sync::{mpsc, oneshot},
    time::Instant,
};
use tonic::{Status, Streaming};
use uuid::Uuid;

use super::listener::Serving;

/// How long a node has to open a transfer that it was asked for.
pub const OPEN_WITHIN: Duration = Duration::from_secs(10);
/// The most data in one chunk.
pub const MAX_DATA_BYTES: usize = 256 * 1024;
const PER_USER: usize = 8;
const PER_NODE: usize = 32;

/// A transfer the node has opened.
pub struct Wire {
    pub inbound: Streaming<Chunk>,
    /// Dropping it ends the panel's side of the stream.
    pub out: mpsc::Sender<Result<Chunk, Status>>,
    /// The node's certificate, to be checked while the transfer lasts.
    pub certificate: [u8; 32],
    /// Keeps the connection open while the transfer lasts.
    pub(super) _serving: Serving,
}

#[derive(Default)]
pub struct Transfers {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    waiting: HashMap<Uuid, Waiting>,
    by_user: HashMap<Uuid, usize>,
    by_node: HashMap<Uuid, usize>,
}

struct Waiting {
    node_id: Uuid,
    until: Instant,
    wire: oneshot::Sender<Wire>,
}

/// One of a user's and a node's open transfers, counted until dropped.
pub struct Slot {
    transfers: Arc<Transfers>,
    user_id: Uuid,
    node_id: Uuid,
}

impl Drop for Slot {
    fn drop(&mut self) {
        fn give_back(counts: &mut HashMap<Uuid, usize>, id: Uuid) {
            if let Some(count) = counts.get_mut(&id) {
                *count -= 1;
                if *count == 0 {
                    counts.remove(&id);
                }
            }
        }
        let mut inner = self.transfers.inner();
        give_back(&mut inner.by_user, self.user_id);
        give_back(&mut inner.by_node, self.node_id);
    }
}

/// A transfer that has been asked for. Its ID stops working when this is dropped.
pub struct Expected {
    transfers: Arc<Transfers>,
    pub id: Uuid,
    wire: oneshot::Receiver<Wire>,
}

impl Expected {
    /// The transfer, unless the node does not open it in time.
    pub async fn arrive(mut self) -> Option<Wire> {
        tokio::time::timeout(OPEN_WITHIN, &mut self.wire)
            .await
            .ok()?
            .ok()
    }
}

impl Drop for Expected {
    fn drop(&mut self) {
        self.transfers.inner().waiting.remove(&self.id);
    }
}

impl Transfers {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` when the user or the node has as many transfers open as it may.
    pub fn slot(self: &Arc<Self>, user_id: Uuid, node_id: Uuid) -> Option<Slot> {
        let mut inner = self.inner();
        let user = inner.by_user.get(&user_id).copied().unwrap_or(0);
        let node = inner.by_node.get(&node_id).copied().unwrap_or(0);
        if user >= PER_USER || node >= PER_NODE {
            return None;
        }
        inner.by_user.insert(user_id, user + 1);
        inner.by_node.insert(node_id, node + 1);
        Some(Slot {
            transfers: self.clone(),
            user_id,
            node_id,
        })
    }

    /// A new ID that `node_id` may open once.
    pub fn expect(self: &Arc<Self>, node_id: Uuid) -> Result<Expected, getrandom::Error> {
        // Random all through, unlike a version 7 ID.
        let mut random = [0; 16];
        getrandom::fill(&mut random)?;
        let id = uuid::Builder::from_random_bytes(random).into_uuid();
        let (sender, wire) = oneshot::channel();
        self.inner().waiting.insert(
            id,
            Waiting {
                node_id,
                until: Instant::now() + OPEN_WITHIN,
                wire: sender,
            },
        );
        Ok(Expected {
            transfers: self.clone(),
            id,
            wire,
        })
    }

    /// Spends the ID, if `node_id` is the node that was asked and it is not too late.
    pub(super) fn claim(&self, id: Uuid, node_id: Uuid) -> Option<oneshot::Sender<Wire>> {
        let mut inner = self.inner();
        let waiting = inner.waiting.get(&id)?;
        if waiting.node_id != node_id || Instant::now() >= waiting.until {
            return None;
        }
        inner.waiting.remove(&id).map(|waiting| waiting.wire)
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use uuid::Uuid;

    use super::{OPEN_WITHIN, PER_NODE, PER_USER, Transfers};

    #[tokio::test(start_paused = true)]
    async fn an_id_is_good_once_in_time_and_for_one_node() {
        let transfers = Arc::new(Transfers::default());
        let [node, other] = [1, 2].map(Uuid::from_u128);
        let expected = transfers.expect(node).expect("random");
        assert!(transfers.claim(expected.id, other).is_none());
        assert!(transfers.claim(expected.id, node).is_some());
        assert!(transfers.claim(expected.id, node).is_none());

        let late = transfers.expect(node).expect("random");
        tokio::time::advance(OPEN_WITHIN + Duration::from_millis(1)).await;
        assert!(transfers.claim(late.id, node).is_none());

        let given_up = transfers.expect(node).expect("random");
        let id = given_up.id;
        assert!(given_up.arrive().await.is_none());
        assert!(transfers.claim(id, node).is_none());
    }

    #[test]
    fn users_and_nodes_have_a_limit_that_dropping_a_slot_gives_back() {
        let transfers = Arc::new(Transfers::default());
        let node = Uuid::from_u128(1);
        let user = Uuid::from_u128(2);
        let mut slots: Vec<_> = (0..PER_USER)
            .map(|_| transfers.slot(user, node).expect("room"))
            .collect();
        assert!(transfers.slot(user, node).is_none());
        assert!(transfers.slot(user, Uuid::from_u128(9)).is_none());
        for n in PER_USER..PER_NODE {
            let someone = Uuid::from_u128(100 + n as u128);
            slots.push(transfers.slot(someone, node).expect("room"));
        }
        assert!(transfers.slot(Uuid::from_u128(3), node).is_none());
        slots.clear();
        assert!(transfers.slot(user, node).is_some());
    }
}
