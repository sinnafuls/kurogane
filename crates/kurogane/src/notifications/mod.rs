//! Notifications, as `docs/api/notifications.md` describes them: watches for what is to be told,
//! and sends what waits. The database says what has been told and what is still to be sent.

pub(crate) mod send;
#[cfg(test)]
mod tests;

use std::{
    collections::HashSet,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use kurogane_core::notifications::Event;
use kurogane_db::{DbError, notifications as db};
use tokio::{task::JoinHandle, time::MissedTickBehavior};
use uuid::Uuid;

use crate::{AppState, email::Limit};

const EVERY: Duration = Duration::from_secs(1);
/// How many ticks lie between looks at nodes and disks, and between clean-ups.
const WATCH_EVERY: u64 = 5;
const CLEAN_EVERY: u64 = 3600;
/// How long after its start the panel waits for its nodes before it calls any of them offline.
const SETTLE: Duration = Duration::from_secs(120);
/// How many messages one task sends to a target before it makes room.
const AT_ONCE: usize = 25;

pub(crate) struct Work {
    /// The targets that a task here is sending to, so that each gets one message at a time.
    busy: Mutex<HashSet<Uuid>>,
    /// Tests, by who asks.
    pub(crate) tests: Limit,
    /// Lets tests reach a receiver on this machine. Production has no such thing.
    #[cfg(test)]
    pub(crate) local: std::sync::atomic::AtomicBool,
}

impl Default for Work {
    fn default() -> Self {
        Self {
            busy: Mutex::default(),
            tests: Limit::new(10, Duration::from_secs(900)),
            #[cfg(test)]
            local: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

impl Work {
    fn busy(&self) -> MutexGuard<'_, HashSet<Uuid>> {
        self.busy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn private_allowed(&self) -> bool {
        #[cfg(test)]
        return self.local.load(std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(test))]
        false
    }
}

/// Watches and sends until the panel stops.
pub fn start(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        let mut stopping = state.stopping.subscribe();
        let mut every = tokio::time::interval(EVERY);
        every.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let began = Instant::now();
        for tick in 0_u64.. {
            tokio::select! {
                _ = stopping.wait_for(|stopping| *stopping) => break,
                _ = every.tick() => {}
            }
            if tick % WATCH_EVERY == 0
                && let Err(error) = watch(&state, began.elapsed() >= SETTLE).await
            {
                tracing::warn!(%error, "could not look for what to notify of");
            }
            if tick % CLEAN_EVERY == 0
                && let Err(error) = db::clean_up(&state.db).await
            {
                tracing::warn!(%error, "could not remove old notifications");
            }
            // What they send goes on by itself.
            drop(deliver(&state).await);
        }
    });
}

/// Where a use of a disk stands: full enough to tell of, or low enough to forget.
fn disk(used: i64, size: i64) -> Option<bool> {
    // Nothing used is what a node says before it has measured.
    if used <= 0 || size <= 0 {
        return None;
    }
    let (used, size) = (i128::from(used) * 100, i128::from(size));
    if used >= size * 90 {
        Some(true)
    } else if used < size * 85 {
        Some(false)
    } else {
        None
    }
}

/// Stores what has newly become the case, and forgets what is over. `settled` once the nodes
/// have had their time to connect since the panel started.
pub(crate) async fn watch(state: &AppState, settled: bool) -> Result<(), DbError> {
    let pool = &state.db;
    let away = db::told(pool, Event::NodeOffline).await?;
    let low: HashSet<Uuid> = db::told(pool, Event::DiskLow).await?.into_iter().collect();
    let mut room = Vec::new();
    for node in db::nodes(pool).await? {
        if settled && node.long_unheard && !state.hub.is_online(node.id) && !away.contains(&node.id)
        {
            db::node_happening(pool, Event::NodeOffline, node.id, &node.name).await?;
        }
        let used = state.hub.usage(node.id).map(|usage| usage.disk_bytes);
        match used
            .zip(node.disk_bytes)
            .and_then(|(used, size)| disk(used, size))
        {
            Some(true) if !low.contains(&node.id) => {
                db::node_happening(pool, Event::DiskLow, node.id, &node.name).await?;
            }
            Some(false) if low.contains(&node.id) => room.push(node.id),
            _ => {}
        }
    }
    for (server, limit) in db::disk_limits(pool).await? {
        // A server that is not running has no reading, and stays as it was.
        let Some(stats) = state.hub.stats(server) else {
            continue;
        };
        match disk(stats.disk_bytes, limit) {
            Some(true) if !low.contains(&server) => db::server_disk_low(pool, server).await?,
            Some(false) if low.contains(&server) => room.push(server),
            _ => {}
        }
    }
    db::over(pool, Event::DiskLow, &room).await?;
    // In safe mode no banner is shown, so none is told of either.
    if !crate::extensions::safe_mode(state) {
        db::banners_begun(pool, kurogane_core::banners::plain_text).await?;
    }
    db::rearm(pool).await
}

/// Sends what is due, each target in a task of its own, returned to be waited for, so that a
/// slow receiver holds up no other.
pub(crate) async fn deliver(state: &AppState) -> Vec<JoinHandle<()>> {
    let due = db::due(&state.db).await.unwrap_or_else(|error| {
        tracing::warn!(%error, "could not look for notifications to send");
        Vec::new()
    });
    due.into_iter()
        .filter(|target| state.notifications.busy().insert(*target))
        .map(|target| {
            let state = state.clone();
            tokio::spawn(async move {
                if let Err(error) = drain(&state, target).await {
                    tracing::warn!(%error, target_id = %target, "could not send notifications");
                }
                state.notifications.busy().remove(&target);
            })
        })
        .collect()
}

async fn drain(state: &AppState, target: Uuid) -> Result<(), DbError> {
    for _ in 0..AT_ONCE {
        let Some(due) = db::next(&state.db, target).await? else {
            break;
        };
        let id = due.message.id;
        match send::send(state, &due.target, due.message, due.server_id).await {
            Ok(()) => db::sent(&state.db, target, id).await?,
            Err(send::Failure::Gone(problem)) => db::gone(&state.db, target, &problem).await?,
            Err(send::Failure::Later { problem, asked }) => {
                // Neither the address nor what it answered: only which target.
                tracing::warn!(target_id = %target, problem, "could not send a notification");
                db::failed(&state.db, target, id, &problem, asked).await?;
                break;
            }
        }
    }
    Ok(())
}
