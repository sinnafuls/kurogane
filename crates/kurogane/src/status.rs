//! The public status page, as `docs/api/status-page.md` describes it: what `GET /api/v1/status`
//! answers, kept for a short while, and the count of each minute.

use std::{
    collections::HashMap,
    future::Future,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use axum::body::Bytes;
use kurogane_core::{
    lifecycle::State,
    status::{
        Facts, IncidentState, PublicState, StatusDay, StatusIncident, StatusMaintenance,
        StatusPage, StatusServer, StatusUpdate, count as count_of, public_state, uptime,
    },
};
use kurogane_db::{
    DbError,
    status::{self as db, Chosen, Counted},
};
use time::{OffsetDateTime, UtcOffset};
use tokio::time::{Instant, MissedTickBehavior};

use crate::{AppState, extensions, hub::minute_of, supervisor};

/// How long an answer is kept.
const KEPT: Duration = Duration::from_secs(15);
/// The days that are counted and shown.
const DAYS: i64 = 90;
/// How long the panel has to have run before it counts, so that nodes can connect again.
const SETTLED: Duration = Duration::from_secs(60);

/// What is served, and whether search engines may list the page.
#[derive(Clone)]
pub(crate) struct Published {
    pub(crate) body: Bytes,
    pub(crate) indexed: bool,
}

struct Kept {
    at: Instant,
    changes: u64,
    page: Option<Published>,
}

/// The last answer, also when it was that there is no page.
#[derive(Default)]
pub(crate) struct Cache {
    /// Counts what makes a kept answer wrong.
    changes: AtomicU64,
    /// Held while an answer is made, so that only one is at a time.
    kept: tokio::sync::Mutex<Option<Kept>>,
}

impl Cache {
    fn changed(&self) {
        self.changes.fetch_add(1, Ordering::SeqCst);
    }

    async fn get<E>(
        &self,
        make: impl Future<Output = Result<Option<Published>, E>>,
    ) -> Result<Option<Published>, E> {
        let mut kept = self.kept.lock().await;
        // Read before making, so that a change meanwhile is seen by the next request.
        let changes = self.changes.load(Ordering::SeqCst);
        if let Some(kept) = kept.as_ref()
            && kept.changes == changes
            && kept.at.elapsed() < KEPT
        {
            return Ok(kept.page.clone());
        }
        let at = Instant::now();
        let page = make.await?;
        *kept = Some(Kept {
            at,
            changes,
            page: page.clone(),
        });
        Ok(page)
    }
}

/// Something that the page shows, or whether there is one, has changed.
pub(crate) fn changed(state: &AppState) {
    state.status_cache.changed();
}

/// The page as it is served now, or `None` when there is none.
pub(crate) async fn published(state: &AppState) -> Result<Option<Published>, DbError> {
    if extensions::safe_mode(state) {
        return Ok(None);
    }
    state
        .status_cache
        .get(make(state, OffsetDateTime::now_utc()))
        .await
}

fn public_of(state: &AppState, server: &Chosen) -> PublicState {
    public_state(Facts {
        // One that cannot be read is taken for off, which is down if it should run.
        state: State::parse(&server.state).unwrap_or(State::Offline),
        wanted_running: server.desired == "running",
        asleep: server.asleep,
        suspended: server.suspended,
        node_away: !state.hub.is_online(server.node_id),
        held: server.held,
        start_under_way: supervisor::start_under_way(server.server_id),
    })
}

fn incident_state(text: &str) -> IncidentState {
    IncidentState::parse(text).unwrap_or(IncidentState::Investigating)
}

/// Builds the answer. Only what `kurogane_core::status` has a field for gets in.
async fn make(state: &AppState, now: OffsetDateTime) -> Result<Option<Published>, DbError> {
    let pool = &state.db;
    let Some(settings) = db::published(pool).await? else {
        return Ok(None);
    };
    let today = now.to_offset(UtcOffset::UTC).date();
    let dates: Vec<_> = (0..DAYS)
        .rev()
        .map(|back| today - time::Duration::days(back))
        .collect();
    let mut counted: HashMap<_, _> = db::days(pool, dates[0])
        .await?
        .into_iter()
        .map(|day| {
            (
                (day.server_id, day.day),
                (i64::from(day.up), i64::from(day.down)),
            )
        })
        .collect();
    let servers = db::chosen(pool)
        .await?
        .into_iter()
        .map(|server| {
            let (mut up, mut down) = (0, 0);
            let days = dates
                .iter()
                .map(|date| {
                    let (of_up, of_down) = counted
                        .remove(&(server.server_id, *date))
                        .unwrap_or_default();
                    up += of_up;
                    down += of_down;
                    StatusDay {
                        date: date.to_string(),
                        uptime: uptime(of_up, of_down),
                    }
                })
                .collect();
            StatusServer {
                state: public_of(state, &server),
                label: server.label,
                uptime: uptime(up, down),
                days,
            }
        })
        .collect();
    let incidents = db::incidents(pool, now - time::Duration::days(DAYS))
        .await?
        .into_iter()
        .map(|incident| StatusIncident {
            title: incident.title,
            state: incident_state(&incident.state),
            began_at: incident.began_at,
            ended_at: incident.ended_at,
            updates: incident
                .updates
                .into_iter()
                .map(|update| StatusUpdate {
                    state: incident_state(&update.state),
                    text: update.text,
                    at: update.at,
                })
                .collect(),
        })
        .collect();
    let maintenance = if settings.show_maintenance {
        db::maintenance(pool, now)
            .await?
            .into_iter()
            .map(|one| StatusMaintenance {
                title: one.title,
                text: one.text,
                from: one.from,
                until: one.until,
            })
            .collect()
    } else {
        Vec::new()
    };
    let page = StatusPage {
        title: settings.title,
        text: settings.text,
        updated_at: now,
        servers,
        incidents,
        maintenance,
    };
    // Writing this type cannot fail.
    let body = serde_json::to_vec(&page).unwrap_or_default();
    Ok(Some(Published {
        body: body.into(),
        indexed: settings.indexed,
    }))
}

/// Counts the minute that `now` is in, once, also across restarts of the panel.
#[doc(hidden)]
pub async fn count(state: &AppState, now: OffsetDateTime) -> Result<(), DbError> {
    if extensions::safe_mode(state) {
        return Ok(());
    }
    let maintenance = db::maintenance(&state.db, now)
        .await?
        .iter()
        .any(|one| one.from <= now);
    let minute = minute_of(now.to_offset(UtcOffset::UTC));
    let Some(counting) = db::begin_count(&state.db, minute).await? else {
        return Ok(());
    };
    let maintenance = maintenance && counting.show_maintenance;
    let counted: Vec<Counted> = counting
        .chosen
        .iter()
        .map(|server| {
            let public = public_of(state, server);
            let (up, was_up) = count_of(public, server.was_up, server.held || maintenance);
            Counted {
                server_id: server.server_id,
                up,
                was_up,
            }
        })
        .collect();
    counting.store(minute.date(), &counted).await
}

/// Counts until the panel stops.
pub fn start(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        let mut stopping = state.stopping.subscribe();
        let began = Instant::now();
        let mut every = tokio::time::interval(Duration::from_secs(1));
        every.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut last = None;
        loop {
            tokio::select! {
                _ = stopping.wait_for(|stopping| *stopping) => break,
                _ = every.tick() => {}
            }
            if began.elapsed() < SETTLED {
                continue;
            }
            let now = OffsetDateTime::now_utc();
            let minute = minute_of(now);
            if last == Some(minute) {
                continue;
            }
            match count(&state, now).await {
                Ok(()) => last = Some(minute),
                // Tried again in the next second, and said once a minute.
                Err(error) if now.second() == 0 => {
                    tracing::warn!(%error, "could not count for the status page");
                }
                Err(_) => {}
            }
        }
    });
}

/// Whether search engines may list `/status`.
pub(crate) async fn indexed(state: &AppState) -> bool {
    matches!(published(state).await, Ok(Some(page)) if page.indexed)
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::*;

    fn page(body: &'static str) -> Result<Option<Published>, Infallible> {
        Ok(Some(Published {
            body: body.into(),
            indexed: false,
        }))
    }

    async fn get(cache: &Cache, body: &'static str) -> Bytes {
        let got = cache.get(async { page(body) }).await;
        got.expect("cannot fail").expect("a page").body
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_is_kept_for_15_seconds_or_until_a_change() {
        let cache = Cache::default();
        assert_eq!(get(&cache, "one").await, "one");
        tokio::time::advance(Duration::from_secs(14)).await;
        assert_eq!(get(&cache, "two").await, "one");
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(get(&cache, "two").await, "two");
        cache.changed();
        assert_eq!(get(&cache, "three").await, "three");
    }

    #[tokio::test]
    async fn a_change_while_an_answer_is_made_is_not_lost() {
        let cache = Cache::default();
        let made = async {
            cache.changed();
            page("old")
        };
        let _ = cache.get(made).await;
        assert_eq!(get(&cache, "new").await, "new");
    }

    #[tokio::test]
    async fn visitors_who_come_at_once_make_one_answer() {
        let cache = Cache::default();
        let made = AtomicU64::new(0);
        let visit = || {
            cache.get(async {
                made.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
                page("one")
            })
        };
        let _ = tokio::join!(visit(), visit(), visit());
        assert_eq!(made.load(Ordering::SeqCst), 1);
    }
}
