//! Making, restoring and removing backups, as `docs/api/backups.md` describes it.
//!
//! The database says what may be stored somewhere, so whatever a stop of the panel or of a node
//! cuts short is found again and either finished or cleaned up.

pub(crate) mod storage;
#[cfg(test)]
mod tests;

use crate::extensions::events;
use crate::schedules;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures_util::{StreamExt, stream::FuturesUnordered};
use kurogane_core::{
    ErrorCode, FieldError,
    account::ActivityArea,
    api::{Job, JobStatus},
    backups::Backup,
};
use kurogane_db::{
    DbError,
    audit::{Actor, Note},
    backups::{self as db, Creation, Earlier, Leftover, Made, NewBackup, Upload},
    servers,
};
use kurogane_proto::v1::{
    self, BackupPlace, BackupUrl, BackupUrlRequest, FileOutcome, backup_request::Operation,
};
use tokio::{sync::Notify, time::Instant};
use uuid::Uuid;

use crate::{AppState, Problem, auth::limiter::Quota, hub::CommandError, supervisor};
use storage::Storage;

/// How often what is left of old backups is looked for.
const SWEEP_EVERY: Duration = Duration::from_secs(30);
/// Storage that cannot be reached is tried less and less often, down to this.
const RETRY_AT_MOST: Duration = Duration::from_secs(30 * 60);
/// How long removing from one storage or node goes on before what failed there is put off.
const PLACE_TIME: Duration = Duration::from_secs(2 * 60);
const MAX_PARTS: usize = 10_000;
const MAX_NOTES: usize = 100;
const MAX_NAME_CHARS: usize = 64;
/// How what a node itself says about a failure begins, and all that notifications repeat of it.
const NODE_REFUSED: &str = "The node could not do that";

/// Repeats a query until the database answers: how a backup ended is worth waiting for.
macro_rules! until_stored {
    ($id:expr, $query:expr) => {
        loop {
            match $query.await {
                Ok(done) => break done,
                Err(error) => {
                    tracing::error!(backup_id = %$id, %error, "could not store how a backup ended");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    };
}

/// What the panel is doing about backups right now. Lost when it stops, and nothing depends on
/// that.
#[derive(Default)]
pub(crate) struct Work {
    /// Wakes the clean-up.
    wake: Notify,
    /// Backups that a task here is talking to a node or storage about. The clean-up keeps off
    /// them, so that nothing is begun behind its back.
    held: Mutex<HashSet<Uuid>>,
    /// Set when what failed before is worth another try at once.
    again: AtomicBool,
    /// How often each person has had storage tested.
    pub tests: Quota,
}

impl Work {
    fn held(&self) -> MutexGuard<'_, HashSet<Uuid>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// None when another task holds it.
    pub(crate) fn hold(self: &Arc<Self>, id: Uuid) -> Option<Held> {
        self.held().insert(id).then(|| Held {
            work: self.clone(),
            id,
        })
    }

    /// Something may be there to clean up.
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }

    /// As [`Work::wake`], also for what could not be removed before.
    pub(crate) fn retry(&self) {
        self.again.store(true, Ordering::Release);
        self.wake();
    }
}

pub(crate) struct Held {
    work: Arc<Work>,
    id: Uuid,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.work.held().remove(&self.id);
        self.work.wake();
    }
}

/// Who or what has a backup made.
pub(crate) enum Origin {
    Person {
        user_id: Uuid,
        actor: Actor,
    },
    Schedule {
        schedule_id: Uuid,
        name: String,
    },
    /// Made before a change, for it to be rolled back to.
    Change {
        change_id: Uuid,
        title: String,
        user_id: Uuid,
    },
}

/// The name as it is stored, or what is wrong with it.
pub(crate) fn parse_name(name: &str) -> Result<&str, Problem> {
    let name = name.trim();
    let visible = |c: char| !c.is_control() && !supervisor::unseen(c);
    if (1..=MAX_NAME_CHARS).contains(&name.chars().count()) && name.chars().all(visible) {
        Ok(name)
    } else {
        Err(Problem::validation(vec![FieldError {
            field: "name".into(),
            message: "Use 1 to 64 visible characters.".into(),
        }]))
    }
}

/// Stores a backup and has the server's node make it. `Ok` means that it is on its way: one
/// that the node or the storage then refuses shows as failed.
///
/// Permissions and suspension are for the caller to check.
pub(crate) async fn begin(
    state: &AppState,
    server_id: Uuid,
    name: &str,
    by: Origin,
) -> Result<(Backup, Job), Problem> {
    match begin_once(state, server_id, name, by, None).await? {
        Begun::New(backup, job) => Ok((*backup, job)),
        Begun::Repeated(_) => Err(Problem::internal(&"a backup without a key was a repeat")),
    }
}

pub(crate) enum Begun {
    New(Box<Backup>, Job),
    /// The `Idempotency-Key` was used before.
    Repeated(Earlier),
}

/// As [`begin`], with a person's `Idempotency-Key` and the hash of the request.
pub(crate) async fn begin_once(
    state: &AppState,
    server_id: Uuid,
    name: &str,
    by: Origin,
    key: Option<(String, Vec<u8>)>,
) -> Result<Begun, Problem> {
    let name = parse_name(name)?.to_owned();
    let row = servers::find(&state.db, server_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let area = Some(ActivityArea::Data);
    let note = |actor: &Actor| {
        Note::server(actor, "backup.create", area, server_id, &row.name).with("name", name.clone())
    };
    let mut change_id = None;
    let (user_id, schedule_id, note) = match by {
        Origin::Person { user_id, actor } => (Some(user_id), None, note(&actor)),
        Origin::Change {
            change_id: id,
            title,
            user_id,
        } => {
            change_id = Some(id);
            let note = note(&Actor::system()).with("change", title);
            (Some(user_id), None, note)
        }
        Origin::Schedule {
            schedule_id,
            name: schedule,
        } => (
            None,
            Some(schedule_id),
            note(&Actor::system()).with("schedule", schedule),
        ),
    };
    let state = state.clone();
    // In its own task, so that a browser that gives up cannot leave the job unsent.
    let stored = tokio::spawn(async move {
        let id = Uuid::now_v7();
        let connection = state
            .hub
            .begin_job(server_id, id)
            .ok_or_else(node_offline)?;
        let held = state.backups.hold(id);
        let new = NewBackup {
            id,
            server_id,
            name: &name,
            created_by: user_id,
            schedule_id,
            scheduled: schedule_id.is_some(),
            change_id,
            key: user_id
                .zip(key.as_ref())
                .map(|(user, (key, hash))| (user, key.as_str(), hash.as_slice())),
        };
        let refused = match db::create(&state.db, &new, &note).await {
            Ok(Creation::Created(backup, job)) => {
                let in_storage = backup.storage.is_some();
                tokio::spawn(async move {
                    let _held = held;
                    send(&state, row.node_id, connection, server_id, id, in_storage).await;
                });
                return Ok(Begun::New(backup, job));
            }
            Ok(Creation::Repeated(earlier)) => Ok(Begun::Repeated(earlier)),
            Ok(Creation::Busy) => Err(Problem::new(
                ErrorCode::Conflict,
                "Other work on this server is under way.",
            )),
            Ok(Creation::LimitReached) => Err(Problem::new(
                ErrorCode::BackupLimit,
                "The server may have no more backups, and none of them can make room.",
            )),
            Ok(Creation::NoServer) => Err(Problem::not_found()),
            Err(error) => Err(error.into()),
        };
        state.hub.job_over(server_id, id);
        refused
    });
    stored.await.map_err(|e| Problem::internal(&e))?
}

fn node_offline() -> Problem {
    Problem::new(
        ErrorCode::NodeOffline,
        "The server's node is not connected.",
    )
}

/// Begins the upload, if there is to be one, and has the node begin. Whatever goes wrong ends
/// the backup.
async fn send(
    state: &AppState,
    node_id: Uuid,
    connection: u64,
    server_id: Uuid,
    id: Uuid,
    in_storage: bool,
) {
    let sent = try_send(state, node_id, connection, server_id, id, in_storage).await;
    if let Err(why) = sent {
        end_failed(state, server_id, id, &why, own_words(&why)).await;
    }
}

async fn try_send(
    state: &AppState,
    node_id: Uuid,
    connection: u64,
    server_id: Uuid,
    id: Uuid,
    in_storage: bool,
) -> Result<(), String> {
    if in_storage && !begin_upload(state, id).await? {
        return Ok(());
    }
    let place = if in_storage {
        BackupPlace::Storage
    } else {
        BackupPlace::Node
    };
    let create = Operation::Create(v1::CreateBackup {
        place: place.into(),
        moving: false,
    });
    let answer = state
        .hub
        .backup(node_id, Some(connection), id, server_id, create)
        .await;
    accepted(answer)
}

/// False when the backup has been cancelled meanwhile.
async fn begin_upload(state: &AppState, id: Uuid) -> Result<bool, String> {
    let database = |error: kurogane_db::DbError| {
        tracing::error!(backup_id = %id, %error, "could not begin a backup");
        "The panel could not begin the upload.".to_owned()
    };
    let Some(upload) = db::upload_of(&state.db, id).await.map_err(database)? else {
        return Ok(false);
    };
    let storage = Storage::of(state, &upload.storage).map_err(|fault| fault.say)?;
    let upload_id = storage
        .begin_upload(&upload.object_key)
        .await
        .map_err(|fault| fault.say)?;
    db::upload_begun(&state.db, id, &upload_id)
        .await
        .map_err(database)
}

/// A node's answer to a request about a backup, as why it failed.
pub(crate) fn accepted(answer: Result<v1::FileResponse, CommandError>) -> Result<(), String> {
    let answer = answer.map_err(|error| match error {
        CommandError::NoAnswer => "The node did not answer in time.".to_owned(),
        CommandError::TooMany => "The node has too much work waiting.".to_owned(),
        CommandError::NotConnected | CommandError::Refused { .. } => {
            "The connection to the node was lost.".to_owned()
        }
    })?;
    let say = match FileOutcome::try_from(answer.outcome) {
        Ok(FileOutcome::Ok) => return Ok(()),
        Ok(FileOutcome::Busy) => "Other work on this server is under way.",
        Ok(FileOutcome::DiskFull) => "The node's disk does not have enough room.",
        Ok(FileOutcome::UnknownServer) => "The node does not hold this server yet.",
        _ => {
            let detail = readable(&answer.detail);
            return Err(if detail.is_empty() {
                format!("{NODE_REFUSED}.")
            } else {
                format!("{NODE_REFUSED}: {detail}")
            });
        }
    };
    Err(say.to_owned())
}

/// A node's words, without an address that was signed for it, should one ever be in them.
fn readable(text: &str) -> String {
    if text.to_ascii_lowercase().contains("x-amz-") {
        "The transfer to or from the storage failed.".to_owned()
    } else {
        supervisor::clean(text)
    }
}

/// The reason as notifications give it. What a node says is not the panel's own words, and may
/// name files.
fn own_words(why: &str) -> &str {
    if why.starts_with(NODE_REFUSED) {
        "The node could not do that."
    } else {
        why
    }
}

/// Ends a running backup as failed and has what it left cleaned up. `told` is the reason that
/// notifications give.
async fn end_failed(state: &AppState, server_id: Uuid, id: Uuid, why: &str, told: &str) {
    // Nothing is told about the servers of a node that is away.
    let told = state.hub.reaches(server_id).then_some(told);
    if until_stored!(id, db::fail(&state.db, server_id, id, why, told, None)) {
        events::backup_finished(state, server_id, id, false);
        schedules::events::backup_ended(state, server_id, id, false);
    }
    state.hub.job_over(server_id, id);
    state.backups.wake();
}

/// A node says that a backup of one of its servers has ended.
pub(crate) fn ended(state: &AppState, server_id: Uuid, id: Uuid, status: &v1::FileJobStatus) {
    let error = readable(&status.error);
    let made = status.backup.clone().filter(|_| error.is_empty());
    let by_node = !error.is_empty();
    let state = state.clone();
    // In its own task: storage may take minutes to put an upload together.
    tokio::spawn(async move {
        // A small backup may be done before the answer to its request has been looked at.
        let _held = loop {
            match state.backups.hold(id) {
                Some(held) => break held,
                None => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        };
        let done = match made {
            Some(made) => keep(&state, server_id, id, made).await,
            None if error.is_empty() => Err("The node did not say what it made.".to_owned()),
            None => Err(error),
        };
        if let Err(why) = done {
            let told = if by_node {
                "The node could not do that."
            } else {
                own_words(&why)
            };
            end_failed(&state, server_id, id, &why, told).await;
        }
        state.hub.job_over(server_id, id);
        // The oldest may have to go now.
        state.backups.wake();
    });
}

/// Ends the upload, if there is one, and stores the backup as complete.
async fn keep(
    state: &AppState,
    server_id: Uuid,
    id: Uuid,
    said: v1::BackupMade,
) -> Result<(), String> {
    let size_bytes = i64::try_from(said.size_bytes)
        .ok()
        .filter(|size| *size > 0 && said.sha256.len() == 32)
        .ok_or("The node did not say what it made.")?;
    let upload = until_stored!(id, db::upload_of(&state.db, id));
    if let Some(Upload {
        storage,
        object_key,
        upload_id,
    }) = upload
    {
        let sound = |etag: &String| (1..=256).contains(&etag.len()) && !etag.contains('\0');
        if !(1..=MAX_PARTS).contains(&said.etags.len()) || !said.etags.iter().all(sound) {
            return Err("The node did not say which parts it uploaded.".to_owned());
        }
        let upload_id = upload_id.ok_or("The upload was not begun.")?;
        Storage::of(state, &storage)
            .map_err(|fault| fault.say)?
            .complete_upload(&object_key, &upload_id, &said.etags, size_bytes)
            .await
            .map_err(|fault| fault.say)?;
    }
    let notes: Vec<String> = said
        .notes
        .iter()
        .take(MAX_NOTES)
        .map(|note| readable(note))
        .collect();
    // A rollback puts the files back as the archive has them, so nothing may be missing from
    // the one made before a change.
    if !said.complete && until_stored!(id, db::of_change(&state.db, id)) {
        let mut why = "Not everything could be packed.".to_owned();
        if !notes.is_empty() {
            why = readable(&format!("{why} {}", notes[..notes.len().min(3)].join("; ")));
        }
        return Err(why);
    }
    let made = Made {
        size_bytes,
        sha256: said.sha256,
        log: Some(notes.join("\n")).filter(|log| !log.is_empty()),
    };
    // Nothing changes when it was cancelled meanwhile, and the clean-up then finds it.
    if until_stored!(id, db::complete(&state.db, server_id, id, &made)) {
        events::backup_finished(state, server_id, id, true);
        schedules::events::backup_ended(state, server_id, id, true);
    }
    Ok(())
}

/// Ends a backup of which its node no longer knows, unless the panel is just finishing it.
pub(crate) async fn cut_short(state: &AppState, server_id: Uuid, id: Uuid, why: &str) {
    if let Some(_held) = state.backups.hold(id) {
        end_failed(state, server_id, id, why, own_words(why)).await;
    }
}

/// Cancels a running backup. False when it is not running.
pub(crate) async fn cancel(
    state: &AppState,
    server_id: Uuid,
    id: Uuid,
    note: &Note,
) -> Result<bool, Problem> {
    let ended = db::fail(
        &state.db,
        server_id,
        id,
        "It was cancelled.",
        None,
        Some(note),
    )
    .await?;
    if ended {
        events::backup_finished(state, server_id, id, false);
        state.hub.job_over(server_id, id);
        state.backups.wake();
    }
    Ok(ended)
}

/// Has the node replace the server's files with those of a backup.
pub(crate) async fn restore(
    state: &AppState,
    row: &servers::ServerRow,
    backup: &db::BackupRow,
    user_id: Uuid,
    note: Note,
    change: Option<Uuid>,
) -> Result<Job, Problem> {
    let (Some(size), Some(sha256)) = (backup.shown.size_bytes, backup.sha256.clone()) else {
        return Err(not_now());
    };
    let request = Operation::Restore(v1::RestoreBackup {
        backup_id: backup.shown.id.to_string(),
        place: if backup.object_key.is_some() {
            BackupPlace::Storage
        } else {
            BackupPlace::Node
        }
        .into(),
        size_bytes: size.unsigned_abs(),
        sha256,
    });
    let (db, server_id, backup_id) = (state.db.clone(), row.id, backup.shown.id);
    let open = move |id| async move {
        db::open_restore(&db, id, server_id, backup_id, user_id, &note, change).await
    };
    on_stopped_server(state, row, request, open, not_now).await
}

/// Opens a job that replaces a stopped server's files, and sends its request to the node.
/// `open` stores the job with the ID it is given, or says that it may not be.
pub(crate) async fn on_stopped_server<F>(
    state: &AppState,
    row: &servers::ServerRow,
    request: Operation,
    open: impl FnOnce(Uuid) -> F + Send + 'static,
    refused: fn() -> Problem,
) -> Result<Job, Problem>
where
    F: Future<Output = Result<Option<Job>, DbError>> + Send + 'static,
{
    let (state, server_id, node_id) = (state.clone(), row.id, row.node_id);
    // In its own task, so that a browser that gives up cannot leave the job unsent.
    let begun = tokio::spawn(async move {
        // A start that is being sent is either seen here, or finds the job.
        let _turn = supervisor::wish_turn(server_id).await;
        if supervisor::start_under_way(server_id) {
            return Err(refused());
        }
        let id = Uuid::now_v7();
        let connection = state
            .hub
            .begin_job(server_id, id)
            .ok_or_else(node_offline)?;
        let job = match open(id).await {
            Ok(Some(job)) => job,
            not_opened => {
                state.hub.job_over(server_id, id);
                not_opened?;
                return Err(refused());
            }
        };
        let answer = state
            .hub
            .backup(node_id, Some(connection), id, server_id, request)
            .await;
        // Without an answer it may well be at work, so the job stays open: the node says how it
        // ended, or no longer knows it when it connects anew.
        if matches!(answer, Err(CommandError::NoAnswer)) {
            return Ok(job);
        }
        let lost = answer.is_err();
        if let Err(why) = accepted(answer) {
            servers::finish_archive(&state.db, id, server_id, Some(&why)).await?;
            state.hub.job_over(server_id, id);
            let code = if lost {
                ErrorCode::NodeOffline
            } else {
                ErrorCode::Conflict
            };
            return Err(Problem::new(code, why));
        }
        Ok(job)
    });
    begun.await.map_err(|e| Problem::internal(&e))?
}

fn not_now() -> Problem {
    Problem::new(
        ErrorCode::Conflict,
        "The server has to be off, with no other work on it, and the backup complete.",
    )
}

/// The address a node asks for: of one part of the object that an open job writes, or of the
/// object that it reads. None when the panel cannot tell now, and the node asks again.
pub(crate) async fn signed_url(
    state: &AppState,
    node_id: Uuid,
    request: &BackupUrlRequest,
) -> Option<BackupUrl> {
    let mut answer = BackupUrl {
        id: request.id.clone(),
        ..Default::default()
    };
    let Ok(job_id) = Uuid::parse_str(&request.job_id) else {
        return Some(answer);
    };
    let Some(part) = i32::try_from(request.part)
        .ok()
        .filter(|part| *part <= MAX_PARTS as i32)
    else {
        return Some(answer);
    };
    let found = db::transfer_of(&state.db, node_id, job_id, part == 0).await;
    let found = match found {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(%job_id, %error, "could not look up a backup's storage");
            return None;
        }
    };
    let Some(upload) = found else {
        return Some(answer);
    };
    let signed = match Storage::of(state, &upload.storage) {
        Ok(storage) => match (part, &upload.upload_id) {
            (0, _) => storage.object_url(&upload.object_key).await,
            (part, Some(id)) => storage.part_url(&upload.object_key, id, part).await,
            (_, None) => return Some(answer),
        },
        Err(fault) => Err(fault),
    };
    match signed {
        Ok(url) => {
            answer.url = url;
            answer.private_allowed = upload.storage.owner_id.is_none();
        }
        Err(fault) => tracing::warn!(%job_id, reason = fault.say, "could not sign an address"),
    }
    Some(answer)
}

/// Removes what is left of backups that are not wanted any more, for as long as the panel runs.
pub(crate) fn start(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        let mut waits = HashMap::new();
        let mut running = FuturesUnordered::new();
        let mut busy = HashSet::new();
        loop {
            if state.backups.again.swap(false, Ordering::AcqRel) {
                waits.clear();
            }
            match due(&state, &mut waits, &busy).await {
                Ok(places) => {
                    for (place, rows) in places {
                        busy.insert(place);
                        let state = state.clone();
                        running.push(async move { (place, remove_all(&state, rows).await) });
                    }
                }
                Err(error) => tracing::warn!(%error, "could not look for backups to remove"),
            }
            tokio::select! {
                _ = tokio::time::timeout(SWEEP_EVERY, state.backups.wake.notified()) => {}
                Some((place, done)) = running.next() => {
                    busy.remove(&place);
                    put_off(&mut waits, done);
                }
            }
        }
    });
}

/// After a failure: when to try again, and how long that was put off.
type Waits = HashMap<Uuid, (Instant, Duration)>;

/// Where backups are: the storage, or the node with them on its own disk. Each is cleaned up by
/// itself, so that one that does not answer holds up no other.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    Storage(Uuid),
    Node(Uuid),
}

/// What is to be removed now, by the places that nothing is being removed from.
async fn due(
    state: &AppState,
    waits: &mut Waits,
    busy: &HashSet<Place>,
) -> Result<HashMap<Place, Vec<Leftover>>, kurogane_db::DbError> {
    // Before the rows are read, so that none is read while a task may still add to it.
    let held = state.backups.held().clone();
    let left = db::leftovers(&state.db).await?;
    waits.retain(|id, _| left.iter().any(|row| row.id == *id));
    let mut places: HashMap<Place, Vec<Leftover>> = HashMap::new();
    for row in left {
        let place = row
            .storage_id
            .map_or(Place::Node(row.node_id), Place::Storage);
        let waiting = waits
            .get(&row.id)
            .is_some_and(|(at, _)| *at > Instant::now());
        if !waiting
            && !busy.contains(&place)
            && !held.contains(&row.id)
            && !state.backups.held().contains(&row.id)
        {
            places.entry(place).or_default().push(row);
        }
    }
    Ok(places)
}

/// Removes backups of one place, one after the other, for as long as a place gets. Says which
/// were removed and which could not be; the others are left for the next time.
async fn remove_all(state: &AppState, rows: Vec<Leftover>) -> Vec<(Uuid, Result<(), String>)> {
    let end = Instant::now() + PLACE_TIME;
    let mut done = Vec::new();
    for row in rows {
        let removed = match tokio::time::timeout_at(end, remove(state, &row)).await {
            Ok(Ok(true)) => db::cleaned_up(&state.db, row.id)
                .await
                .map_err(|error| error.to_string()),
            // The node is away. Asking again costs nothing.
            Ok(Ok(false)) => continue,
            Ok(Err(why)) => Err(why),
            Err(_) => {
                done.push((row.id, Err("it took too long".to_owned())));
                break;
            }
        };
        done.push((row.id, removed));
    }
    done
}

fn put_off(waits: &mut Waits, done: Vec<(Uuid, Result<(), String>)>) {
    for (id, removed) in done {
        let Err(why) = removed else {
            waits.remove(&id);
            continue;
        };
        tracing::warn!(backup_id = %id, reason = why, "could not remove a backup");
        let wait = waits
            .get(&id)
            .map_or(SWEEP_EVERY, |(_, wait)| (*wait * 2).min(RETRY_AT_MOST));
        waits.insert(id, (Instant::now() + wait, wait));
    }
}

/// Asks the backup's node something. False when it is not connected.
async fn ask(state: &AppState, row: &Leftover, operation: Operation) -> Result<bool, String> {
    // Each request has an ID of its own, or the node could take it for a repeat.
    let id = Uuid::now_v7();
    let answer = state
        .hub
        .backup(row.node_id, None, id, row.server_id, operation)
        .await;
    match answer {
        Err(CommandError::NotConnected) => Ok(false),
        answer => accepted(answer).map(|()| true),
    }
}

/// Whether nothing of the backup is stored any more. False when its node is not connected.
async fn remove(state: &AppState, row: &Leftover) -> Result<bool, String> {
    let backup_id = row.id.to_string();
    // The node may still be at work on one that did not get to its end.
    let cancelled = if row.made {
        Ok(true)
    } else {
        ask(
            state,
            row,
            Operation::Cancel(v1::CancelBackup {
                backup_id: backup_id.clone(),
            }),
        )
        .await
    };
    let (Some(storage_id), Some(key)) = (row.storage_id, &row.object_key) else {
        return Ok(cancelled?
            && ask(
                state,
                row,
                Operation::Remove(v1::RemoveBackup { backup_id }),
            )
            .await?);
    };
    // A node that goes on regardless finds its upload gone.
    let storage = db::storage(&state.db, storage_id)
        .await
        .map_err(|error| error.to_string())?
        .ok_or("the storage is gone")?;
    let storage = Storage::of(state, &storage).map_err(|fault| fault.say)?;
    if !row.made {
        storage
            .abort_uploads(key, row.upload_id.as_deref())
            .await
            .map_err(|fault| fault.say)?;
    }
    storage.delete(key).await.map_err(|fault| fault.say)?;
    Ok(true)
}

/// Whether this job is the backup of that server and has not ended.
pub(crate) fn is_open(job: &Job, server_id: Uuid) -> bool {
    job.server_id == server_id && matches!(job.status, JobStatus::Pending | JobStatus::Running)
}
