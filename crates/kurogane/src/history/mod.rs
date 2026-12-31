//! Keeps what servers used, as `docs/api/history.md` describes: stores each finished minute,
//! looks at the alerts after it, and thins what is old.

#[cfg(test)]
mod tests;

use crate::schedules;
use std::{collections::BTreeSet, time::Duration};

use kurogane_db::{
    DbError,
    history::{self as db, Minute},
};
use time::OffsetDateTime;
use tokio::time::MissedTickBehavior;

use crate::{AppState, hub::minute_of};

const EVERY: Duration = Duration::from_secs(1);
/// How many ticks lie between two runs of thinning.
const THIN_EVERY: u64 = 60;
/// Minutes that could not be stored are tried again for this long.
const PENDING: time::Duration = time::Duration::hours(1);

/// Stores and thins until the panel stops.
pub fn start(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        let mut stopping = state.stopping.subscribe();
        let mut every = tokio::time::interval(EVERY);
        every.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut pending = Vec::new();
        for tick in 0_u64.. {
            tokio::select! {
                _ = stopping.wait_for(|stopping| *stopping) => break,
                _ = every.tick() => {}
            }
            let now = OffsetDateTime::now_utc();
            pending.extend(state.hub.take_minutes(now));
            if let Err(error) = store(&state, &mut pending).await {
                let oldest = minute_of(now) - PENDING;
                pending.retain(|minute: &Minute| minute.at >= oldest);
                // Once a minute is enough to say.
                if tick % 60 == 0 {
                    tracing::warn!(%error, "could not store resource history");
                }
            }
            if tick % THIN_EVERY == 0
                && let Err(error) = db::thin(&state.db, now).await
            {
                tracing::warn!(%error, "could not thin the resource history");
            }
        }
    });
}

/// Stores the minutes, then looks at the alerts after each, oldest first. `pending` is emptied
/// once they are stored.
pub(crate) async fn store(state: &AppState, pending: &mut Vec<Minute>) -> Result<(), DbError> {
    db::write(&state.db, pending).await?;
    let written: BTreeSet<OffsetDateTime> = pending.drain(..).map(|minute| minute.at).collect();
    for at in written {
        match db::evaluate(&state.db, at).await {
            Ok(begun) => {
                for alert in begun {
                    schedules::events::resource_high(state, &alert, at);
                }
            }
            Err(error) => tracing::warn!(%error, "could not look at the resource alerts"),
        }
    }
    Ok(())
}
