//! Changes that can be undone, as `docs/api/changes.md` describes them: stop, back up, store the
//! settings and reinstall, put files in place, start.
//!
//! An open change holds its server. The database opens no job for anyone else
//! ([`kurogane_db::changes`]), the hub sends nobody else's file changes ([`Hub::hold`]), and what
//! needs neither asks whether there is one.
//!
//! What a change does is its [`Request`], stored with it, which comes to a [`Plan`].
//!
//! [`Hub::hold`]: crate::hub::Hub::hold

pub(crate) mod deploy;
pub mod files;
pub(crate) mod rollback;
pub(crate) mod wipe;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use kurogane_core::{
    ErrorCode,
    account::ActivityArea,
    api::{JobKind, JobStatus, SocketMessage},
    changes::{Change, ChangeKind, ChangeStatus},
    content::WantedContent,
    lifecycle::State as Lifecycle,
};
use kurogane_db::{
    DbError,
    audit::{self, Actor, Note},
    backups::{self as backup_db},
    changes::{self as db, ChangeRow, NewChange, Opening},
    installed::{self as installed_db, PackRow},
    servers::{self, Desired, ServerRow},
    startup,
};
use kurogane_proto::v1;
use reqwest::header::HeaderValue;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use crate::{
    AppState, Problem, backups,
    content::Kind,
    installed::{self, Hint, pack},
    supervisor,
};
use files::FileStep;
pub(crate) use files::{download, fetch_to, receive, send_file};
pub use kurogane_db::changes::Settings;

/// How often a wait looks again.
const LOOK_EVERY: Duration = Duration::from_millis(200);
/// How long a server has to be ready after the change started it.
const START_WITHIN: Duration = Duration::from_secs(10 * 60);
/// How long a change waits for the files that people have to bring.
const WAIT_FOR_FILES: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const NEVER_CAME: &str = "The files that had to be brought did not come within 7 days.";
/// What is allowed beyond the template's stop timeout before the panel kills.
const STOP_GRACE: Duration = Duration::from_secs(30);

pub const CANCELLED: &str = "It was cancelled.";
const RESTARTED: &str = "The panel was restarted while it was at work.";

/// What a change does once the server is off and backed up.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Plan {
    /// Settings to store first.
    pub settings: Option<Settings>,
    /// Whether to run the install then.
    pub install: bool,
    /// And what to do with the files after that, in this order.
    pub files: Vec<FileStep>,
    /// What to store once that is done.
    #[serde(default)]
    pub record: Option<Record>,
    /// The server is neither stopped nor started: it loads the files as they change.
    #[serde(default)]
    pub keep_running: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "as", rename_all = "snake_case")]
pub enum Record {
    /// Where the mods that were put in place came from.
    Content { kind: Kind, hints: Vec<Hint> },
    /// The pack that the server now has.
    Pack(Box<PackRow>),
}

/// What was asked for. Kept with the change, so that it can go on after waiting for files.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "of", rename_all = "snake_case")]
pub enum Request {
    /// Everything is known when it is asked for.
    Planned {
        plan: Plan,
        /// Start the server afterwards, also when it was off.
        start: bool,
    },
    /// Mods or plugins that take the place of others.
    Content {
        items: Vec<WantedContent>,
        loader: Option<String>,
        version: Option<String>,
    },
    /// A modpack.
    Pack(Box<pack::Asked>),
    /// Files to remove, which are listed once the server has stopped.
    Wipe(Box<wipe::Asked>),
    /// A commit of a Git link, fetched before the backup and put in place after it.
    Deploy(Box<deploy::Asked>),
}

/// What preparing comes to.
pub enum Prepared {
    Ready {
        plan: Box<Plan>,
        start: bool,
        title: Option<String>,
    },
    /// People have to bring these first. [`go_on`] prepares again.
    Waiting {
        blocked: serde_json::Value,
        title: String,
    },
}

/// Finds out everything that will be downloaded. Nothing has been touched when it ends.
async fn prepare(state: &AppState, row: &ChangeRow, request: Request) -> Result<Prepared, Halt> {
    let (server_id, id) = (row.server_id, row.shown.id);
    Ok(match request {
        Request::Planned { plan, start } => Prepared::Ready {
            plan: Box::new(plan),
            start,
            title: None,
        },
        // The server loads the files as they change, or is restarted afterwards.
        Request::Deploy(_) => Prepared::Ready {
            plan: Box::new(Plan {
                keep_running: true,
                ..Plan::default()
            }),
            start: false,
            title: None,
        },
        // Nothing to find out before the server has stopped.
        Request::Wipe(_) => Prepared::Ready {
            plan: Box::default(),
            start: false,
            title: None,
        },
        Request::Content {
            items,
            loader,
            version,
        } => {
            let server = row_of(state, server_id).await?;
            let plan =
                installed::replacing(state, &server, &items, (loader, version), &spool(state, id))
                    .await?;
            Prepared::Ready {
                plan: Box::new(plan),
                start: false,
                title: None,
            }
        }
        Request::Pack(asked) => {
            let server = row_of(state, server_id).await?;
            match pack::prepare(state, &server, id, &asked).await? {
                pack::Outcome::Ready { plan, title } => Prepared::Ready {
                    plan,
                    start: true,
                    title: Some(title),
                },
                pack::Outcome::Waiting { blocked, title } => Prepared::Waiting { blocked, title },
            }
        }
    })
}

/// The panel's directory for what belongs to one change. It goes when the change ends.
pub(crate) fn spool(state: &AppState, id: Uuid) -> PathBuf {
    state.config.data_dir.join("changes").join(id.to_string())
}

fn discard(state: &AppState, id: Uuid) {
    match std::fs::remove_dir_all(spool(state, id)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(%id, %error, "could not remove the files of a change");
        }
        _ => {}
    }
}

/// A directory beside those of the changes, for files that are sent without one. It goes
/// when this is dropped.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(state: &AppState) -> Self {
        Self(spool(state, Uuid::now_v7()))
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Removes the directories that belong to no open change, such as after a crash.
fn sweep(state: &AppState, open: &HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(state.config.data_dir.join("changes")) else {
        return;
    };
    for entry in entries.flatten() {
        let kept = entry.file_name().to_str().is_some_and(|n| open.contains(n));
        if !kept
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Err(error) = std::fs::remove_dir_all(entry.path())
        {
            tracing::warn!(path = %entry.path().display(), %error, "could not remove old files");
        }
    }
}

#[derive(Default)]
pub struct Work {
    /// Instead of [`START_WITHIN`], in tests.
    start_within: Mutex<Option<Duration>>,
    /// Certificates trusted for downloads beside the system's, in tests.
    pub(crate) roots: Mutex<Vec<Vec<u8>>>,
    /// Keys of download sources by their names, in tests.
    pub(crate) keys: Mutex<HashMap<String, HeaderValue>>,
    /// One at a time takes a file in, or prepares a change again.
    pub(crate) receiving: tokio::sync::Mutex<()>,
    /// The files being uploaded for changes that wait, so that one is taken once at a time.
    pub(crate) uploading: Mutex<HashSet<(Uuid, u64)>>,
}

pub(crate) fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Work {
    pub(crate) fn set_start_within(&self, within: Duration) {
        *held(&self.start_within) = Some(within);
    }

    fn start_within(&self) -> Duration {
        held(&self.start_within).unwrap_or(START_WITHIN)
    }
}

/// Why the work on a change stops.
pub(crate) enum Halt {
    Failed(String),
    /// The change was ended by someone else: cancelled, or the server was killed or deleted.
    Over,
}

impl From<DbError> for Halt {
    fn from(error: DbError) -> Self {
        tracing::warn!(%error, "a change could not reach the database");
        Self::Failed("The panel could not reach its database.".into())
    }
}

fn failed(why: impl Into<String>) -> Halt {
    Halt::Failed(why.into())
}

impl From<Problem> for Halt {
    fn from(error: Problem) -> Self {
        match error.errors.into_iter().next() {
            Some(field) => Self::Failed(field.message),
            None => Self::Failed(error.detail),
        }
    }
}

impl From<Halt> for Problem {
    fn from(halt: Halt) -> Self {
        let why = match halt {
            Halt::Failed(why) => why,
            Halt::Over => "It was stopped.".to_owned(),
        };
        Self::new(ErrorCode::Conflict, why)
    }
}

/// Stops the work when its change is over.
async fn live(state: &AppState, server_id: Uuid, id: Uuid) -> Result<(), Halt> {
    if db::open(&state.db, server_id).await? == Some(id) {
        Ok(())
    } else {
        Err(Halt::Over)
    }
}

fn publish(state: &AppState, server_id: Uuid, change: Change) {
    state
        .hub
        .publish(server_id, SocketMessage::Change { change });
}

async fn advance(
    state: &AppState,
    server_id: Uuid,
    id: Uuid,
    status: ChangeStatus,
) -> Result<(), Halt> {
    let change = db::advance(&state.db, id, status)
        .await?
        .ok_or(Halt::Over)?;
    publish(state, server_id, change);
    Ok(())
}

async fn row_of(state: &AppState, server_id: Uuid) -> Result<ServerRow, Halt> {
    servers::find(&state.db, server_id)
        .await?
        .ok_or_else(|| failed("The server is gone."))
}

pub struct New<'a> {
    pub server_id: Uuid,
    pub kind: ChangeKind,
    pub title: &'a str,
    pub notes: &'a [String],
    pub request: Request,
    /// None for a schedule, whose change then belongs to the server's owner.
    pub created_by: Option<Uuid>,
}

fn busy() -> Problem {
    Problem::new(
        ErrorCode::Conflict,
        "The server is being worked on. Try again when that is over.",
    )
}

/// Opens a change and begins its work. `note` is the entry of whoever asked.
///
/// # Errors
/// When the server is busy or gone, or the database cannot be reached.
pub async fn begin(state: &AppState, new: New<'_>, note: Note) -> Result<Change, Problem> {
    // A start that is being sent is either seen here, or finds the change.
    let _turn = supervisor::wish_turn(new.server_id).await;
    if supervisor::start_under_way(new.server_id) {
        return Err(busy());
    }
    let request = serde_json::to_value(&new.request).map_err(|e| Problem::internal(&e))?;
    let id = Uuid::now_v7();
    let new = NewChange {
        id,
        server_id: new.server_id,
        kind: new.kind,
        title: new.title,
        notes: new.notes,
        request: &request,
        created_by: new.created_by,
    };
    // The hold of a change that is open already stays.
    if db::open(&state.db, new.server_id).await?.is_some() {
        return Err(busy());
    }
    // Held before it is stored, so that nothing gets in between.
    state.hub.hold(new.server_id, id);
    let opened = db::create(&state.db, &new, &note).await;
    let row = match opened {
        Ok(Opening::Opened(row)) => row,
        other => {
            state.hub.release(new.server_id, id);
            return Err(match other? {
                Opening::NoServer => Problem::not_found(),
                _ => busy(),
            });
        }
    };
    let change = row.shown.clone();
    publish(state, row.server_id, change.clone());
    tokio::spawn(run(state.clone(), *row));
    Ok(change)
}

/// Prepares a change that waits for files again, once they have come. False when it is not
/// waiting. Whoever calls holds [`Work::receiving`].
///
/// # Errors
/// When the database cannot be reached.
pub(crate) async fn go_on(state: &AppState, id: Uuid) -> Result<bool, DbError> {
    let Some(row) = db::find(&state.db, id).await? else {
        return Ok(false);
    };
    if row.shown.status != ChangeStatus::WaitingForFiles {
        return Ok(false);
    }
    let Some(change) = db::advance(&state.db, id, ChangeStatus::Preparing).await? else {
        return Ok(false);
    };
    publish(state, row.server_id, change);
    tokio::spawn(run(state.clone(), row));
    Ok(true)
}

/// What a change waits for, as it is stored.
pub(crate) async fn wanted(state: &AppState, id: Uuid) -> Result<Vec<db::Wanted>, Problem> {
    let stored = db::blocked(&state.db, id).await?.unwrap_or_default();
    serde_json::from_str(&stored).map_err(|e| Problem::internal(&e))
}

/// Gives up on a change that has waited too long, counted from when it was asked for.
fn expire(state: &AppState, row: &ChangeRow) {
    let (state, server_id, id) = (state.clone(), row.server_id, row.shown.id);
    let waited = OffsetDateTime::now_utc() - row.shown.created_at;
    let left = WAIT_FOR_FILES.saturating_sub(waited.try_into().unwrap_or_default());
    tokio::spawn(async move {
        sleep(left).await;
        let waiting = [ChangeStatus::WaitingForFiles];
        let failed = ChangeStatus::Failed;
        let ended = end(
            &state,
            server_id,
            id,
            failed,
            Some(NEVER_CAME),
            Some(&waiting),
        )
        .await;
        if let Err(error) = ended {
            tracing::error!(%server_id, %error, "could not give up on a change");
        }
    });
}

/// Ends an open change, if it is at one of the steps `only` names, and lets go of its server.
pub(crate) async fn end(
    state: &AppState,
    server_id: Uuid,
    id: Uuid,
    status: ChangeStatus,
    error: Option<&str>,
    only: Option<&[ChangeStatus]>,
) -> Result<Option<ChangeStatus>, DbError> {
    let note = match (status, servers::find(&state.db, server_id).await?) {
        (ChangeStatus::Failed, Some(server)) if error != Some(CANCELLED) => {
            let area = Some(ActivityArea::Settings);
            let by = Actor::system();
            Some(Note::server(
                &by,
                "change.failed",
                area,
                server_id,
                &server.name,
            ))
        }
        _ => None,
    };
    let ended = db::finish(&state.db, id, status, error, only, note.as_ref()).await?;
    let Some((was, row)) = ended else {
        return Ok(None);
    };
    state.hub.release(server_id, id);
    discard(state, id);
    // A deploy that ended early has not taken what was fetched for it.
    if let Ok(Request::Deploy(asked)) = serde_json::from_value(row.request) {
        crate::git::drop_ready(state, asked.link);
    }
    publish(state, server_id, row.shown);
    Ok(Some(was))
}

/// Fails the server's open change, for a kill or a delete.
pub(crate) async fn interrupt(state: &AppState, server_id: Uuid, why: &str) -> Result<(), DbError> {
    if let Some(id) = db::open(&state.db, server_id).await? {
        end(state, server_id, id, ChangeStatus::Failed, Some(why), None).await?;
    }
    Ok(())
}

/// Cancels a change that has not changed any file. False when it has, or is over.
pub(crate) async fn cancel(
    state: &AppState,
    server_id: Uuid,
    id: Uuid,
    note: &Note,
) -> Result<bool, Problem> {
    let early = [
        ChangeStatus::Preparing,
        ChangeStatus::WaitingForFiles,
        ChangeStatus::Stopping,
        ChangeStatus::BackingUp,
    ];
    let failed = ChangeStatus::Failed;
    let was = end(state, server_id, id, failed, Some(CANCELLED), Some(&early)).await?;
    if was.is_none() {
        return Ok(false);
    }
    audit::add(&state.db, note).await?;
    // Its backup, if it is still being made.
    if let Some(backup) = db::running_backup(&state.db, id).await?
        && let Some(server) = servers::find(&state.db, server_id).await?
    {
        let by = Actor::system();
        let area = Some(ActivityArea::Data);
        let note = Note::server(&by, "backup.cancel", area, server_id, &server.name);
        backups::cancel(state, server_id, backup, &note).await?;
    }
    Ok(true)
}

/// Before any node connects: holds the servers of the changes that can go on, and fails the
/// others.
pub(crate) async fn start(state: &AppState) -> anyhow::Result<()> {
    let unfinished = db::unfinished(&state.db).await?;
    let open = unfinished
        .iter()
        .map(|row| row.shown.id.to_string())
        .collect();
    sweep(state, &open);
    for row in unfinished {
        let (server_id, id) = (row.server_id, row.shown.id);
        match row.shown.status {
            ChangeStatus::Preparing => {
                state.hub.hold(server_id, id);
                tokio::spawn(run(state.clone(), row));
            }
            ChangeStatus::WaitingForFiles => {
                state.hub.hold(server_id, id);
                expire(state, &row);
                // All may have come just before the panel stopped.
                if row
                    .shown
                    .blocked
                    .as_ref()
                    .is_some_and(|files| files.iter().all(|file| file.received))
                {
                    go_on(state, id).await?;
                }
            }
            status => {
                // Nothing has been changed yet, so it is left on if it was.
                // At `Starting` the files are in place, and the start may not have been sent.
                if row.was_on
                    && matches!(
                        status,
                        ChangeStatus::Stopping | ChangeStatus::BackingUp | ChangeStatus::Starting
                    )
                {
                    db::want_on(&state.db, server_id).await?;
                }
                let failed = ChangeStatus::Failed;
                end(state, server_id, id, failed, Some(RESTARTED), None).await?;
            }
        }
    }
    Ok(())
}

/// How far the work got, for what a failure has to put back.
#[derive(Default)]
struct Reached {
    /// The server was running and the change stopped it.
    stopped: bool,
    /// Settings or files may have been changed.
    touched: bool,
}

async fn run(state: AppState, row: ChangeRow) {
    let (server_id, id) = (row.server_id, row.shown.id);
    let mut reached = Reached::default();
    let done = work(&state, &row, &mut reached).await;
    let ended = match &done {
        Ok(false) => return,
        Ok(true) => Some((ChangeStatus::Succeeded, None)),
        Err(Halt::Failed(why)) => Some((ChangeStatus::Failed, Some(supervisor::clean(why)))),
        Err(Halt::Over) => None,
    };
    // Looked at before the server is let go. A change that someone else ended, such as by a
    // kill, starts the server again only when they cancelled it.
    let restore_power = !reached.touched
        && reached.stopped
        && match db::find(&state.db, id).await {
            Ok(Some(row)) if row.shown.status.is_over() => {
                row.shown.error.as_deref() == Some(CANCELLED)
            }
            Ok(Some(_)) => matches!(done, Err(Halt::Failed(_))),
            _ => false,
        };
    if let Some((status, error)) = ended
        && let Err(error) = end(&state, server_id, id, status, error.as_deref(), None).await
    {
        tracing::error!(%server_id, %error, "could not end a change");
    }
    // Also when someone else ended it: the work may have written there since they removed it.
    if db::open(&state.db, server_id)
        .await
        .is_ok_and(|open| open != Some(id))
    {
        discard(&state, id);
    }
    if restore_power && let Err(Halt::Failed(why)) = start_again(&state, server_id).await {
        tracing::warn!(%server_id, %why, "could not start a server again after its change");
    }
}

/// True when it has succeeded, false when it now waits for files.
async fn work(state: &AppState, row: &ChangeRow, reached: &mut Reached) -> Result<bool, Halt> {
    let (server_id, id) = (row.server_id, row.shown.id);
    live(state, server_id, id).await?;
    let request: Request = serde_json::from_value(row.request.clone())
        .map_err(|_| failed("What was asked for cannot be read any more."))?;
    let wipe = match &request {
        Request::Wipe(asked) => Some(asked.clone()),
        _ => None,
    };
    let deploy = match &request {
        Request::Deploy(asked) => Some(asked.clone()),
        _ => None,
    };
    let (plan, start) = match prepare(state, row, request).await? {
        Prepared::Ready { plan, start, title } => {
            if let Some(title) = title {
                db::retitle(&state.db, id, &title).await?;
            }
            (plan, start)
        }
        Prepared::Waiting { blocked, title } => {
            db::retitle(&state.db, id, &title).await?;
            let mut change = db::wait_for_files(&state.db, id, &blocked)
                .await?
                .ok_or(Halt::Over)?;
            pack::name_blocked(state, &mut change).await;
            publish(state, server_id, change);
            expire(state, row);
            return Ok(false);
        }
    };

    let row = &db::find(&state.db, id).await?.ok_or(Halt::Over)?;
    if !plan.keep_running {
        advance(state, server_id, id, ChangeStatus::Stopping).await?;
        stop(state, server_id, id, &mut reached.stopped).await?;
    }

    // Listed now that the server is off, and before the backup, so that all that is removed
    // was there to be packed. A list that fails changes nothing.
    let found = match &wipe {
        Some(asked) => Some(wipe::list_stopped(state, row, asked).await?),
        None => None,
    };

    let fetched = match &deploy {
        Some(asked) => Some(deploy::fetch(state, asked).await?),
        None => None,
    };

    // A wipe removes what nothing else can bring back, and a deploy replaces it, whatever
    // Integrations says.
    if wipe.is_some() || deploy.is_some() || db::backup_first(&state.db).await? {
        advance(state, server_id, id, ChangeStatus::BackingUp).await?;
        back_up(state, row).await?;
    }

    advance(state, server_id, id, ChangeStatus::Installing).await?;
    reached.touched = true;
    if let Some(settings) = &plan.settings {
        store(state, server_id, id, settings).await?;
    }
    if plan.install {
        reinstall(state, row).await?;
    }
    files::run(state, row, &plan.files).await?;
    if let Some((asked, found)) = wipe.as_deref().zip(found) {
        wipe::remove(state, row, asked, &found).await?;
    }
    if let Some((asked, fetched)) = deploy.as_deref().zip(fetched) {
        deploy::apply(state, row, asked, fetched).await?;
    }
    if let Some(record) = &plan.record {
        keep(state, server_id, record).await?;
    }

    if (row.was_on && !plan.keep_running) || start {
        advance(state, server_id, id, ChangeStatus::Starting).await?;
        start_and_wait(state, server_id, id).await?;
    }
    Ok(true)
}

async fn keep(state: &AppState, server_id: Uuid, record: &Record) -> Result<(), Halt> {
    match record {
        Record::Pack(pack) => {
            let mut connection = state.db.acquire().await.map_err(DbError::from)?;
            installed_db::set_pack(&mut connection, server_id, Some(pack)).await?;
        }
        Record::Content { kind, hints } => {
            let server = row_of(state, server_id).await?;
            // The files are in place; reading the list again finds out what they are.
            if let Err(error) = installed::scan(state, &server, *kind, hints).await {
                tracing::warn!(%server_id, error = %error.detail, "could not read the new mods");
            }
        }
    }
    Ok(())
}

/// Stops the server as its owner would, and kills it only after the template's time. `stopped`
/// is set when it was running.
async fn stop(state: &AppState, server_id: Uuid, id: Uuid, stopped: &mut bool) -> Result<(), Halt> {
    let row = row_of(state, server_id).await?;
    let is_live = row.state.is_live();
    // A crashed one may be about to be started again by its node, and a sleeping one by a player.
    // A stop prevents both.
    if !is_live && row.state != Lifecycle::Crashed && !row.asleep {
        return Ok(());
    }
    if !state.hub.is_online(row.node_id) {
        return Err(failed("The node is not connected."));
    }
    let template = db::template(&state.db, row.template_id)
        .await?
        .and_then(|t| serde_json::from_str::<kurogane_template::Template>(&t.definition).ok())
        .ok_or_else(|| failed("The server's template cannot be read."))?;
    let within = Duration::from_secs(u64::from(template.stop.timeout.0)) + STOP_GRACE;
    *stopped = is_live || row.asleep;
    let off = Desired::Offline;
    let sent = power(state, server_id, Some(id), v1::PowerAction::Stop, off).await?;
    if !is_live {
        return Ok(());
    }
    sent.map_err(|_| failed("The node did not stop the server."))?;
    if !wait_off(state, server_id, id, within).await? {
        let _ = power(state, server_id, Some(id), v1::PowerAction::Kill, off).await?;
        if !wait_off(state, server_id, id, STOP_GRACE).await? {
            return Err(failed("The server did not stop."));
        }
    }
    Ok(())
}

async fn wait_off(
    state: &AppState,
    server_id: Uuid,
    id: Uuid,
    within: Duration,
) -> Result<bool, Halt> {
    let until = Instant::now() + within;
    loop {
        live(state, server_id, id).await?;
        if !row_of(state, server_id).await?.state.is_live() {
            return Ok(true);
        }
        if Instant::now() >= until {
            return Ok(false);
        }
        sleep(LOOK_EVERY).await;
    }
}

/// `change` is the one that must still be open, if it is one's.
async fn power(
    state: &AppState,
    server_id: Uuid,
    change: Option<Uuid>,
    action: v1::PowerAction,
    wish: Desired,
) -> Result<Result<(), String>, Halt> {
    let _turn = supervisor::wish_turn(server_id).await;
    let ticket = supervisor::Ticket::take(server_id).await;
    // After the ticket, so that a kill that ends the change in between overtakes what is sent.
    // What is sent for no change must not get into a later one's way.
    if db::open(&state.db, server_id).await? != change {
        return Err(Halt::Over);
    }
    // Looked at again here: a suspension may have come while the node took the settings.
    if wish == Desired::Running && row_of(state, server_id).await?.suspended {
        return Err(failed("The server is suspended."));
    }
    let sent = ticket
        .power(state, action, Some(wish), false, None)
        .await?
        .ok_or_else(|| failed("The server was killed or suspended meanwhile."))?;
    Ok(sent.map_err(|error| error.to_string()))
}

/// Has the node take the settings and start the server.
async fn send_start(state: &AppState, server_id: Uuid, change: Option<Uuid>) -> Result<(), Halt> {
    if row_of(state, server_id).await?.suspended {
        return Err(failed("The server is suspended."));
    }
    let spec = supervisor::send_spec(state, server_id, false)
        .await
        .map_err(|error| {
            tracing::warn!(%server_id, %error, "could not send a change's settings");
            failed("The panel could not send the server's settings.")
        })?;
    spec.map_err(|_| failed("The node did not take the server's settings."))?;
    let on = Desired::Running;
    power(state, server_id, change, v1::PowerAction::Start, on)
        .await?
        .map_err(|why| failed(format!("The node did not start the server: {why}")))
}

/// For a change that failed or was cancelled before it changed anything.
async fn start_again(state: &AppState, server_id: Uuid) -> Result<(), Halt> {
    // A stop may still be under way.
    let until = Instant::now() + START_WITHIN;
    loop {
        let row = row_of(state, server_id).await?;
        if !row.state.is_live() {
            break;
        }
        if row.state == Lifecycle::Running && row.desired == Desired::Running {
            return Ok(());
        }
        if Instant::now() >= until {
            return Err(failed("The server did not stop."));
        }
        sleep(LOOK_EVERY).await;
    }
    send_start(state, server_id, None).await
}

/// Starts the server and waits until it is ready.
async fn start_and_wait(state: &AppState, server_id: Uuid, id: Uuid) -> Result<(), Halt> {
    live(state, server_id, id).await?;
    let before = row_of(state, server_id).await?.changed_at;
    let within = state.changes.start_within();
    let until = Instant::now() + within;
    send_start(state, server_id, Some(id)).await?;
    loop {
        live(state, server_id, id).await?;
        let row = row_of(state, server_id).await?;
        match row.state {
            Lifecycle::Running => return Ok(()),
            _ if row.changed_at == before => {}
            Lifecycle::Crashed => return Err(failed("The server crashed while starting.")),
            Lifecycle::Offline | Lifecycle::InstallFailed => {
                return Err(failed("The server stopped while starting."));
            }
            _ => {}
        }
        if Instant::now() >= until {
            return Err(failed("The server was not ready in time."));
        }
        sleep(LOOK_EVERY).await;
    }
}

/// Waits until a job of the change is over.
async fn job(state: &AppState, server_id: Uuid, id: Uuid, job_id: Uuid) -> Result<(), Halt> {
    loop {
        let job = servers::job(&state.db, job_id)
            .await?
            .ok_or_else(|| failed("The server is gone."))?;
        match job.status {
            JobStatus::Succeeded => return Ok(()),
            JobStatus::Failed => {
                return Err(failed(
                    job.error
                        .unwrap_or_else(|| "The node could not do it.".into()),
                ));
            }
            _ => {}
        }
        live(state, server_id, id).await?;
        sleep(LOOK_EVERY).await;
    }
}

fn problem(error: Problem) -> Halt {
    failed(error.detail)
}

async fn back_up(state: &AppState, row: &ChangeRow) -> Result<(), Halt> {
    let (server_id, id) = (row.server_id, row.shown.id);
    // A backup's name is at most 64 characters.
    let name: String = format!("Before {}", row.shown.title)
        .chars()
        .take(64)
        .collect();
    let server = row_of(state, server_id).await?;
    let by = backups::Origin::Change {
        change_id: id,
        title: row.shown.title.clone(),
        user_id: change_owner(state, &server, row).await?,
    };
    let (backup, _) = backups::begin(state, server_id, name.trim(), by)
        .await
        .map_err(problem)?;
    let done = job(state, server_id, id, backup.id).await;
    if let Err(Halt::Failed(why)) = done {
        return Err(failed(format!("The backup failed: {why}")));
    }
    done?;
    let complete = backup_db::find(&state.db, server_id, backup.id)
        .await?
        .is_some_and(|found| found.shown.status == kurogane_core::backups::BackupStatus::Complete);
    if complete {
        Ok(())
    } else {
        Err(failed("The backup failed."))
    }
}

/// Stores the settings and tells the node.
async fn store(
    state: &AppState,
    server_id: Uuid,
    id: Uuid,
    settings: &Settings,
) -> Result<(), Halt> {
    {
        let mut current = state.specs.hold(server_id).await;
        let change = startup::begin(&state.db, server_id, Some(id))
            .await?
            .ok_or_else(|| failed("The server is gone."))?;
        if change.busy {
            return Err(failed("The server is being worked on."));
        }
        let new = startup::Settings {
            template_id: settings.template_id,
            image: &settings.image,
            command: settings.command.as_deref(),
            variables: &settings.variables,
        };
        change.store(&new, None).await?;
        *current = false;
    }
    // Sent again before a start and by the sweep, should this be lost.
    if let Err(error) = supervisor::send_spec(state, server_id, false).await {
        tracing::warn!(%server_id, %error, "could not send a change's settings");
    }
    Ok(())
}

async fn reinstall(state: &AppState, change: &ChangeRow) -> Result<(), Halt> {
    let (server_id, id) = (change.server_id, change.shown.id);
    let row = row_of(state, server_id).await?;
    if !state.hub.is_online(row.node_id) {
        return Err(failed("The node is not connected."));
    }
    let area = Some(ActivityArea::Settings);
    let note = Note::server(
        &Actor::system(),
        "server.reinstall",
        area,
        row.id,
        &row.name,
    )
    .with("change", change.shown.title.clone());
    let by = change_owner(state, &row, change).await?;
    let job_id = Uuid::now_v7();
    let (opened, _) = servers::open(
        &state.db,
        job_id,
        JobKind::Reinstall,
        server_id,
        by,
        &note,
        Some(id),
    )
    .await?
    .ok_or_else(|| failed("The server cannot be reinstalled now."))?;
    state
        .hub
        .publish(server_id, SocketMessage::Job { job: opened });
    supervisor::drive(state, server_id);
    job(state, server_id, id, job_id)
        .await
        .map_err(|halt| match halt {
            Halt::Failed(why) => failed(format!("The install failed: {why}")),
            Halt::Over => Halt::Over,
        })
}

/// Whose jobs the change's are: who asked for it, or the server's owner once that account is
/// gone.
async fn change_owner(state: &AppState, row: &ServerRow, change: &ChangeRow) -> Result<Uuid, Halt> {
    Ok(db::created_by(&state.db, change.shown.id)
        .await?
        .unwrap_or(row.owner_id))
}
