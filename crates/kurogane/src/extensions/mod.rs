//! Extensions, as `docs/api/extensions.md` describes them: tools that are added to the panel
//! without changing it.

mod banners;
mod engine;
pub(crate) mod events;
pub(crate) mod files;
mod git;
mod host;
mod images;
mod own;
pub(crate) mod package;
pub(crate) mod phrases;
mod ports;
mod status;
mod wipes;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use axum::body::Bytes;
use kurogane_core::{
    ErrorCode, Permission,
    account::{AuditCategory, TargetKind},
    extensions::{Grant, Manifest},
};
use kurogane_db::{
    PgConnection,
    audit::{Actor, Entry, Note, Target},
    extensions as db, schedules, servers,
};
use serde_json::{Map, Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::sync::Semaphore;
use uuid::Uuid;
use wasmtime::{Engine, Module};

pub(crate) use host::Who;

use crate::{AppState, Problem, api::servers as server_api, email::Limit, supervisor};

const RUNS_EACH: usize = 4;
const RUNS_IN_ALL: usize = 16;
/// Of one person, to all extensions.
const CALLS_A_MINUTE: usize = 120;
const WAIT_FOR_A_RUN: Duration = Duration::from_secs(5);
const INSPECTION_KEPT: Duration = Duration::from_secs(15 * 60);
/// Each holds a package in memory, so only the latest wait for an answer.
const INSPECTIONS: usize = 4;

/// A package that was read and compiled, ready to be served and run.
pub(crate) struct Loaded {
    pub(crate) files: HashMap<String, Bytes>,
    module: Option<Module>,
}

/// One that ships with the panel.
pub(crate) struct Bundled {
    pub(crate) manifest: Manifest,
    pub(crate) bytes: Bytes,
}

/// A package that waits for an admin's approval.
#[derive(Clone)]
pub(crate) struct Pending {
    pub(crate) manifest: Manifest,
    pub(crate) bytes: Bytes,
    pub(crate) hash: String,
}

/// What the panel knows about extensions beside the database.
pub(crate) struct Service {
    safe_mode: AtomicBool,
    bundled: OnceLock<Vec<Bundled>>,
    engine: OnceLock<Option<Engine>>,
    /// By the hash of the package.
    loaded: Mutex<HashMap<String, Arc<Loaded>>>,
    /// Held while a package is read and compiled, so that only one is at a time.
    loading: Arc<tokio::sync::Mutex<()>>,
    inspections: Mutex<Vec<(Uuid, Instant, Pending)>>,
    runs: Arc<Semaphore>,
    runs_of: Mutex<HashMap<String, Arc<Semaphore>>>,
    events: events::Queues,
    /// What games answered `server.query` of late.
    answers: ports::Answers,
    /// Calls of all extensions, by who makes them.
    calls: Limit,
}

impl Default for Service {
    fn default() -> Self {
        Self {
            safe_mode: AtomicBool::new(false),
            bundled: OnceLock::new(),
            engine: OnceLock::new(),
            loaded: Mutex::default(),
            loading: Arc::default(),
            inspections: Mutex::default(),
            runs: Arc::new(Semaphore::new(RUNS_IN_ALL)),
            runs_of: Mutex::default(),
            events: events::Queues::default(),
            answers: ports::Answers::default(),
            calls: Limit::new(CALLS_A_MINUTE, Duration::from_secs(60)),
        }
    }
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Takes in the bundled packages and starts handing over events. Once, before the panel serves.
pub fn start(state: &AppState, bundled_dir: Option<PathBuf>, safe_mode: bool) {
    let service = &state.extensions;
    service.safe_mode.store(safe_mode, Ordering::Relaxed);
    let bundled = bundled_dir.map_or_else(Vec::new, |dir| read_bundled(&dir));
    let _ = service.bundled.set(bundled);
    if safe_mode {
        tracing::warn!("safe mode: no extension is loaded");
    } else {
        events::start(state);
    }
}

/// The `{id}.zip` files of a folder. One that cannot be read is left out, and says why.
fn read_bundled(dir: &Path) -> Vec<Bundled> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::error!(%error, dir = %dir.display(), "cannot read the bundled extensions");
            return Vec::new();
        }
    };
    let mut bundled: Vec<Bundled> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|kind| kind != "zip") {
            continue;
        }
        match read_one(&path) {
            Ok(found) => bundled.push(found),
            Err(why) => {
                tracing::error!(%why, path = %path.display(), "a bundled extension is left out");
            }
        }
    }
    bundled.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    bundled
}

fn read_one(path: &Path) -> Result<Bundled, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !size.is_file() || size.len() > package::MAX_PACKAGE as u64 {
        return Err("it is not a file of at most 8 MiB".into());
    }
    let bytes = Bytes::from(std::fs::read(path).map_err(|e| e.to_string())?);
    let manifest = package::read(&bytes)?.manifest;
    if path.file_stem().and_then(|stem| stem.to_str()) != Some(manifest.id.as_str()) {
        return Err(format!(
            "its id is {}, so it is not named after it",
            manifest.id
        ));
    }
    Ok(Bundled { manifest, bytes })
}

pub(crate) fn safe_mode(state: &AppState) -> bool {
    state.extensions.safe_mode.load(Ordering::Relaxed)
}

pub(crate) fn bundled(state: &AppState) -> &[Bundled] {
    state.extensions.bundled.get().map_or(&[], Vec::as_slice)
}

fn engine(state: &AppState) -> Option<&Engine> {
    state
        .extensions
        .engine
        .get_or_init(|| {
            engine::new()
                .inspect_err(|error| tracing::error!(%error, "cannot run WebAssembly"))
                .ok()
        })
        .as_ref()
}

/// Reads and compiles a package away from the threads that serve requests. The text says what is
/// wrong with it.
async fn open(
    state: &AppState,
    bytes: Bytes,
    one: tokio::sync::OwnedMutexGuard<()>,
) -> Result<(Manifest, Loaded), String> {
    let Some(engine) = engine(state).cloned() else {
        return Err("This machine cannot run extensions.".into());
    };
    tokio::task::spawn_blocking(move || {
        // Held until the work is done, also when whoever asked for it has gone.
        let _one = one;
        let package = package::read(&bytes)?;
        let module = package
            .wasm
            .map(|wasm| engine::compile(&engine, &wasm))
            .transpose()?;
        Ok((
            package.manifest,
            Loaded {
                files: package.files,
                module,
            },
        ))
    })
    .await
    .unwrap_or_else(|_| Err("The package could not be read.".into()))
}

/// Checks a package and keeps it for the admin's approval.
pub(crate) async fn inspect(state: &AppState, bytes: Bytes) -> Result<(Uuid, Pending), String> {
    let one = state.extensions.loading.clone().lock_owned().await;
    let (manifest, _) = open(state, bytes.clone(), one).await?;
    let pending = Pending {
        manifest,
        hash: package::hash(&bytes),
        bytes,
    };
    let id = Uuid::now_v7();
    let mut waiting = held(&state.extensions.inspections);
    waiting.retain(|(_, since, _)| since.elapsed() < INSPECTION_KEPT);
    while waiting.len() >= INSPECTIONS {
        waiting.remove(0);
    }
    waiting.push((id, Instant::now(), pending.clone()));
    Ok((id, pending))
}

pub(crate) fn inspection(state: &AppState, id: Uuid) -> Option<Pending> {
    held(&state.extensions.inspections)
        .iter()
        .find(|(known, since, _)| *known == id && since.elapsed() < INSPECTION_KEPT)
        .map(|(_, _, pending)| pending.clone())
}

pub(crate) fn forget_inspection(state: &AppState, id: Uuid) {
    held(&state.extensions.inspections).retain(|(known, _, _)| *known != id);
}

/// Drops what is held in memory of packages that are no longer installed.
pub(crate) async fn prune(state: &AppState) -> Result<(), Problem> {
    let rows = db::list(&state.db).await?;
    let hashes: HashSet<&str> = rows.iter().map(|row| row.hash.as_str()).collect();
    held(&state.extensions.loaded).retain(|hash, _| hashes.contains(hash.as_str()));
    let ids: HashSet<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    held(&state.extensions.runs_of).retain(|id, _| ids.contains(id.as_str()));
    state.extensions.events.retain(&ids);
    phrases::reload(state).await;
    crate::status::changed(state);
    Ok(())
}

/// A manifest as it was stored, if this panel can read it.
pub(crate) fn manifest_of(row: &db::Row) -> Option<Manifest> {
    serde_json::from_str(&row.manifest).ok()
}

/// The same, or for one that cannot be read its name alone, to show it by.
pub(crate) fn manifest_or_bare(row: &db::Row) -> Manifest {
    manifest_of(row).unwrap_or_else(|| Manifest {
        api: 1,
        id: row.id.clone(),
        name: row.id.clone(),
        version: String::new(),
        description: String::new(),
        author: String::new(),
        licence: String::new(),
        grants: Vec::new(),
        events: Vec::new(),
        slots: Vec::new(),
        actions: Vec::new(),
        settings: Vec::new(),
        phrases: Vec::new(),
        wipes: Vec::new(),
    })
}

/// What a module and the Extensions page see of the settings: the stored values over the
/// defaults.
pub(crate) fn settings_of(manifest: &Manifest, row: &db::Row) -> Map<String, Value> {
    let stored: Map<String, Value> = serde_json::from_str(&row.settings).unwrap_or_default();
    manifest
        .settings
        .iter()
        .map(|field| {
            let value = stored
                .get(&field.key)
                .filter(|value| package::fits(field.kind, value))
                .unwrap_or(&field.default);
            (field.key.clone(), value.clone())
        })
        .collect()
}

pub(crate) fn grants_of(names: &[String]) -> Vec<Grant> {
    names
        .iter()
        .filter_map(|name| serde_json::from_value(Value::String(name.clone())).ok())
        .collect()
}

/// An entry about an extension, whose ID is not a UUID.
pub(crate) fn note(actor: &Actor, action: &'static str, id: &str, name: &str) -> Note {
    Note {
        actor: actor.clone(),
        entry: Entry {
            category: AuditCategory::Admin,
            area: None,
            action,
            target: Some(Target {
                kind: TargetKind::Extension,
                id: None,
                name: Some(name.to_owned()),
            }),
            server_id: None,
            details: Map::new(),
        },
    }
    .with("extension", id)
}

fn failed(why: &str) -> Problem {
    Problem::new(ErrorCode::ExtensionFailed, why)
}

/// Counts a failure, and switches the extension off when it was one too many.
async fn record_failure(state: &AppState, row: &db::Row, why: &str, at_once: bool) {
    let name = manifest_or_bare(row).name;
    let off = note(&Actor::system(), "extension.disable", &row.id, &name).with("reason", why);
    tracing::warn!(extension = %row.id, why, "an extension failed");
    match db::fail(&state.db, &row.id, &row.hash, why, at_once, &off).await {
        Ok(true) => {
            tracing::warn!(extension = %row.id, "it is switched off");
            phrases::reload(state).await;
            crate::status::changed(state);
        }
        Ok(false) => {}
        Err(error) => tracing::error!(%error, extension = %row.id, "could not store a failure"),
    }
}

/// The package of an installed one, from memory or from the database. One that cannot be loaded
/// is switched off.
pub(crate) async fn load(state: &AppState, row: &db::Row) -> Result<Arc<Loaded>, Problem> {
    if let Some(found) = held(&state.extensions.loaded).get(&row.hash) {
        return Ok(found.clone());
    }
    let one = state.extensions.loading.clone().lock_owned().await;
    // Another request may have loaded it while this one waited.
    if let Some(found) = held(&state.extensions.loaded).get(&row.hash) {
        return Ok(found.clone());
    }
    // Replaced or removed meanwhile.
    let bytes = db::package(&state.db, &row.id, &row.hash)
        .await?
        .ok_or_else(Problem::not_found)?;
    // Not the extension's fault, so nothing is switched off for it.
    if engine(state).is_none() {
        return Err(failed("This machine cannot run extensions."));
    }
    let opened = open(state, Bytes::from(bytes), one).await;
    match opened {
        Ok((_, loaded)) if manifest_of(row).is_some() => {
            let loaded = Arc::new(loaded);
            held(&state.extensions.loaded).insert(row.hash.clone(), loaded.clone());
            Ok(loaded)
        }
        opened => {
            let why = opened
                .err()
                .unwrap_or_else(|| "This panel cannot read its manifest.".into());
            let why = supervisor::clean(&format!("It could not be loaded. {why}"));
            record_failure(state, row, &why, true).await;
            Err(failed(&why))
        }
    }
}

/// An installed extension that is on, and not held back by safe mode.
pub(crate) async fn enabled(state: &AppState, id: &str) -> Result<Option<db::Row>, Problem> {
    if safe_mode(state) {
        return Ok(None);
    }
    Ok(db::find(&state.db, id).await?.filter(|row| row.enabled))
}

/// What a run is for.
pub(crate) enum Run {
    Call {
        method: String,
        input: Value,
        /// What the person may do on the server, and whether they are an admin.
        person: (bool, Vec<Permission>),
    },
    Action(String),
    Event {
        event: &'static str,
        data: Value,
    },
}

/// The server as the module is told of it.
async fn server_of(
    state: &AppState,
    server_id: Option<Uuid>,
    grants: &[Grant],
) -> Result<Value, Problem> {
    let Some(id) = server_id else {
        return Ok(Value::Null);
    };
    if !grants.contains(&Grant::ServerRead) {
        return Ok(json!({ "id": id }));
    }
    let row = servers::find(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    // The primary port comes first.
    let bindings = servers::bindings(&state.db, id).await?;
    let ports: Vec<Value> = bindings
        .iter()
        .map(|binding| {
            json!({
                "port": binding.port,
                "protocol": if binding.udp { "udp" } else { "tcp" },
                "primary": bindings
                    .first()
                    .is_some_and(|first| (&first.ip, first.port) == (&binding.ip, binding.port)),
            })
        })
        .collect();
    Ok(json!({
        "id": id,
        "name": row.name,
        "state": server_api::status_of(state, &row).state,
        "capabilities": row.capabilities,
        "address": server_api::address_of(&row),
        "template": { "id": row.template_id, "name": row.template_name },
        "ports": ports,
    }))
}

fn request(run: Run, server: Value, settings: Map<String, Value>) -> Value {
    let mut request = match run {
        Run::Call {
            method,
            input,
            person: (admin, permissions),
        } => json!({
            "kind": "call",
            "method": method,
            "input": input,
            "person": { "admin": admin, "permissions": permissions },
        }),
        Run::Action(action) => json!({ "kind": "action", "action": action, "person": null }),
        Run::Event { event, data } => {
            json!({ "kind": "event", "event": event, "data": data, "person": null })
        }
    };
    request["server"] = server;
    request["settings"] = Value::Object(settings);
    request["now"] = json!(OffsetDateTime::now_utc().format(&Rfc3339).ok());
    request
}

/// The answer of a module: a result, or a text for the person.
fn answer(mut answer: Value) -> Option<Result<Value, String>> {
    let map = answer.as_object_mut()?;
    if map.len() != 1 {
        return None;
    }
    if let Some(value) = map.remove("ok") {
        return Some(Ok(value));
    }
    let text = supervisor::clean(map.get("error")?.as_str()?);
    Some(Err(if text.is_empty() {
        "The extension refused.".to_owned()
    } else {
        text
    }))
}

/// Counts a call that a person makes, so that one alone cannot keep extensions busy without end.
pub(crate) fn count_call(state: &AppState, user: Uuid) -> Result<(), Problem> {
    let counted = state.extensions.calls.take(user, Instant::now());
    counted.map_err(|wait| {
        let mut problem = Problem::rate_limited(wait);
        problem.detail = "You have called extensions too often. Wait a moment.".into();
        problem
    })
}

/// Runs the module of an extension once.
pub(crate) async fn invoke(
    state: &AppState,
    row: db::Row,
    run: Run,
    server: Option<Uuid>,
    who: Who,
) -> Result<Value, Problem> {
    let busy = || Problem::rate_limited(5);
    let each = held(&state.extensions.runs_of)
        .entry(row.id.clone())
        .or_insert_with(|| Arc::new(Semaphore::new(RUNS_EACH)))
        .clone();
    // Events wait in their queue for as long as it takes; a person does not.
    let wait = if matches!(run, Run::Event { .. }) {
        Duration::from_secs(3600)
    } else {
        WAIT_FOR_A_RUN
    };
    let all = state.extensions.runs.clone();
    let turn = tokio::time::timeout(wait, async move {
        // The extension's own first, so that one that waits takes no place of the others.
        let each = each.acquire_owned().await;
        (each, all.acquire_owned().await)
    });
    let Ok((Ok(each), Ok(all))) = turn.await else {
        return Err(busy());
    };

    let loaded = load(state, &row).await?;
    let (Some(module), Some(engine)) = (loaded.module.clone(), engine(state).cloned()) else {
        return Err(Problem::not_found());
    };
    let manifest = manifest_of(&row).ok_or_else(Problem::not_found)?;
    let grants = grants_of(&row.grants);
    let request = request(
        run,
        server_of(state, server, &grants).await?,
        settings_of(&manifest, &row),
    );
    let request = serde_json::to_vec(&request).map_err(|e| Problem::internal(&e))?;
    let host = host::Host {
        state: state.clone(),
        extension: row.id.clone(),
        grants,
        server,
        who,
        players: None,
        waited: Duration::ZERO,
    };
    let state = state.clone();
    // In its own task: a panic stays in it, and a failure is counted even when whoever asked
    // has gone.
    let task = tokio::spawn(async move {
        let _turn = (each, all);
        let ran = tokio::spawn(async move { engine::run(&engine, &module, host, &request).await });
        let done = ran
            .await
            .unwrap_or(Err(engine::Failure::Crashed))
            .and_then(|value| answer(value).ok_or(engine::Failure::Answer));
        match done {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(text)) => Err(Problem::new(ErrorCode::ExtensionRefused, text)),
            Err(failure) => {
                record_failure(&state, &row, failure.why(), false).await;
                Err(failed(failure.why()))
            }
        }
    });
    task.await.map_err(|e| Problem::internal(&e))?
}

/// What a schedule's step names: the grants of that extension, if it is installed, and whether
/// the action is there to be run now.
pub(crate) async fn step(
    state: &AppState,
    db: &mut PgConnection,
    value: &str,
) -> Result<(Vec<Grant>, bool), Problem> {
    let Some((id, action)) = value.split_once('/') else {
        return Ok((Vec::new(), false));
    };
    let Some(row) = db::find(db, id).await? else {
        return Ok((Vec::new(), false));
    };
    let there = row.enabled && !safe_mode(state) && has_action(&row, action);
    Ok((grants_of(&row.grants), there))
}

fn has_action(row: &db::Row, action: &str) -> bool {
    manifest_of(row).is_some_and(|m| m.actions.iter().any(|known| known.id == action))
}

/// What someone must be able to do by hand to have a schedule run an extension with `grants`.
pub(crate) fn permissions_of(grants: &[Grant]) -> Vec<Permission> {
    use Permission::{
        BackupsCreate, ConsoleRead, ConsoleWrite, FilesRead, FilesWrite, PowerKill, PowerRestart,
        PowerStart, PowerStop, StartupWrite,
    };
    grants
        .iter()
        .flat_map(|grant| match grant {
            Grant::ConsoleWrite => &[ConsoleWrite][..],
            Grant::Power => &[PowerStart, PowerStop, PowerRestart, PowerKill],
            Grant::PlayersRead => &[FilesRead],
            Grant::ServerQuery => &[ConsoleRead],
            Grant::ServerVotifier => &[ConsoleWrite],
            Grant::ConsoleRead => &[ConsoleRead],
            Grant::ImageWrite => &[StartupWrite],
            Grant::Wipe => &[FilesRead, FilesWrite, BackupsCreate, PowerStop, PowerStart],
            // Its calls are only a person's, so there is nothing a schedule could do with it.
            Grant::Git => &[FilesRead, FilesWrite, BackupsCreate],
            Grant::Storage
            | Grant::ServerRead
            | Grant::Banners
            | Grant::Status
            | Grant::ServersOwn => &[],
        })
        .copied()
        .collect()
}

/// One step of a schedule.
pub(crate) async fn scheduled(
    state: &AppState,
    schedule_id: Uuid,
    server_id: Uuid,
    value: &str,
    schedule_name: &str,
) -> Result<(), Problem> {
    let cannot = |why| Problem::new(ErrorCode::Conflict, why);
    let gone = || cannot("The extension is not installed, or it is off.");
    let (id, action) = value.split_once('/').ok_or_else(gone)?;
    let row = enabled(state, id)
        .await?
        .filter(|row| has_action(row, action))
        .ok_or_else(gone)?;
    if !schedules::saved_with(&state.db, schedule_id, value, &row.grants).await? {
        return Err(cannot(
            "The extension may do more than when this schedule was saved. Save the schedule \
             again.",
        ));
    }
    let who = Who::Schedule {
        name: schedule_name.to_owned(),
    };
    let run = Run::Action(action.to_owned());
    invoke(state, row, run, Some(server_id), who)
        .await
        .map(drop)
}
