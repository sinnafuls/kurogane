//! Hands events to the extensions that ask for them: at most once, in order, and never making
//! what caused them wait.

use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, OnceLock},
};

use kurogane_core::{extensions::ExtensionEvent, lifecycle::State};
use kurogane_db::{
    backups, extensions as db,
    servers::{self, Observed, ServerRow},
};
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{Run, Who, held, invoke, manifest_of, phrases};
use crate::{AppState, api::servers as server_api, game::redact, hub::Told};

/// The events that wait for each extension.
const WAITING: usize = 100;
/// The events that wait to be sorted into those queues.
const UNSORTED: usize = 1000;
/// Of a console line that an extension is told of.
const LINE_CHARS: usize = 500;

enum Happened {
    State {
        server_id: Uuid,
        from: State,
        to: State,
        exit_code: Option<i64>,
        out_of_memory: bool,
    },
    Backup {
        server_id: Uuid,
        id: Uuid,
        ok: bool,
    },
}

#[derive(Clone)]
struct Event {
    server_id: Uuid,
    name: &'static str,
    data: Value,
}

#[derive(Default)]
pub(super) struct Queues {
    unsorted: OnceLock<mpsc::Sender<Happened>>,
    lines: OnceLock<mpsc::Sender<Told>>,
    /// Held while the phrases are read and handed to the hub.
    pub(super) reloading: tokio::sync::Mutex<()>,
    of: Mutex<HashMap<String, mpsc::Sender<Event>>>,
}

impl Queues {
    /// Where the hub tells of console lines.
    pub(super) fn told(&self) -> Option<mpsc::Sender<Told>> {
        self.lines.get().cloned()
    }

    /// Ends the queues of those that are no longer installed.
    pub(super) fn retain(&self, ids: &HashSet<&str>) {
        held(&self.of).retain(|id, _| ids.contains(id.as_str()));
    }
}

fn happened(state: &AppState, happened: Happened) {
    // Not there in safe mode.
    if let Some(queue) = state.extensions.events.unsorted.get()
        && queue.try_send(happened).is_err()
    {
        tracing::warn!("too many events wait, so one is dropped");
    }
}

/// A node's report has been stored over `row`.
pub(crate) fn changed(state: &AppState, row: &ServerRow, seen: &Observed<'_>) {
    if row.state != seen.state {
        happened(
            state,
            Happened::State {
                server_id: row.id,
                from: row.state,
                to: seen.state,
                exit_code: seen.exit_code,
                out_of_memory: seen.out_of_memory,
            },
        );
    }
}

/// A backup has ended.
pub(crate) fn backup_finished(state: &AppState, server_id: Uuid, id: Uuid, ok: bool) {
    happened(state, Happened::Backup { server_id, id, ok });
}

pub(super) fn start(state: &AppState) {
    let (sender, mut receiver) = mpsc::channel(UNSORTED);
    if state.extensions.events.unsorted.set(sender).is_err() {
        return;
    }
    let (sender, mut lines) = mpsc::channel(UNSORTED);
    let _ = state.extensions.events.lines.set(sender);
    let told = state.clone();
    tokio::spawn(async move {
        phrases::reload(&told).await;
        while let Some(line) = lines.recv().await {
            if let Err(error) = phrase(&told, line).await {
                tracing::warn!(detail = %error.detail, "could not hand over a console line");
            }
        }
    });
    let state = state.clone();
    tokio::spawn(async move {
        while let Some(happened) = receiver.recv().await {
            if let Err(error) = sort(&state, happened).await {
                tracing::warn!(%error, "could not hand over an event");
            }
        }
    });
}

/// Hides what is secret in a line before the extension that asked for it sees it.
async fn phrase(state: &AppState, told: Told) -> Result<(), crate::Problem> {
    let Some(row) = servers::find(&state.db, told.server_id).await? else {
        return Ok(());
    };
    // Where they cannot all be known, nothing is told.
    let secrets = server_api::secrets(state, &row).await?;
    let (line, _) = redact::redact(&told.line, &secrets);
    let line: String = line.chars().take(LINE_CHARS).collect();
    let at = told.at.format(&Rfc3339).ok();
    hand_over(
        state,
        &told.extension,
        Event {
            server_id: told.server_id,
            name: "console.phrase",
            data: json!({ "phrase": &*told.phrase, "line": line, "at": at }),
        },
    );
    Ok(())
}

/// Puts an event in the queue of one extension.
fn hand_over(state: &AppState, id: &str, event: Event) {
    let queue = held(&state.extensions.events.of)
        .entry(id.to_owned())
        .or_insert_with(|| queue(state.clone(), id.to_owned()))
        .clone();
    if queue.try_send(event).is_err() {
        tracing::warn!(extension = %id, "too many events wait, so one is dropped");
    }
}

async fn sort(state: &AppState, happened: Happened) -> Result<(), kurogane_db::DbError> {
    let listening: Vec<(String, Vec<ExtensionEvent>)> = db::list(&state.db)
        .await?
        .into_iter()
        .filter(|row| row.enabled)
        .filter_map(|row| Some((row.id.clone(), manifest_of(&row)?.events)))
        .filter(|(_, events)| !events.is_empty())
        .collect();
    if listening.is_empty() {
        return Ok(());
    }
    let mut events = Vec::new();
    match happened {
        Happened::State {
            server_id,
            from,
            to,
            exit_code,
            out_of_memory,
        } => {
            events.push((
                ExtensionEvent::ServerState,
                Event {
                    server_id,
                    name: "server.state",
                    data: json!({ "from": from.as_str(), "to": to.as_str() }),
                },
            ));
            if to == State::Crashed {
                events.push((
                    ExtensionEvent::ServerCrashed,
                    Event {
                        server_id,
                        name: "server.crashed",
                        data: json!({ "exit_code": exit_code, "out_of_memory": out_of_memory }),
                    },
                ));
            }
        }
        Happened::Backup { server_id, id, ok } => {
            // One that was deleted at once is not told of.
            let Some(backup) = backups::find(&state.db, server_id, id).await? else {
                return Ok(());
            };
            events.push((
                ExtensionEvent::BackupFinished,
                Event {
                    server_id,
                    name: "backup.finished",
                    data: json!({ "name": backup.shown.name, "ok": ok }),
                },
            ));
        }
    }
    for (kind, event) in events {
        for (id, wanted) in &listening {
            if wanted.contains(&kind) {
                hand_over(state, id, event.clone());
            }
        }
    }
    Ok(())
}

/// The queue of one extension, which gets one event after the other.
fn queue(state: AppState, id: String) -> mpsc::Sender<Event> {
    let (sender, mut receiver) = mpsc::channel::<Event>(WAITING);
    tokio::spawn(async move {
        while let Some(event) = receiver.recv().await {
            let row = match super::enabled(&state, &id).await {
                Ok(Some(row)) => row,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(detail = %error.detail, extension = %id, "an event is lost");
                    continue;
                }
            };
            let run = Run::Event {
                event: event.name,
                data: event.data,
            };
            if let Err(error) = invoke(&state, row, run, Some(event.server_id), Who::Nobody).await {
                tracing::debug!(detail = %error.detail, extension = %id, "an event was not taken");
            }
        }
    });
    sender
}
