//! Git deploy, as `docs/api/git.md` describes it: the repository of a link is fetched into the
//! panel's data folder, compared with the server's files, and deployed as a change. The calls of
//! the extension are in [`crate::extensions`], the pushes come in through the API.

pub(crate) mod compare;
mod fetch;
mod pack;
pub(crate) mod url;

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    time::{Duration, Instant},
};

use kurogane_core::{
    ErrorCode,
    account::ActivityArea,
    changes::ChangeKind,
    git::{OnPush, Preview},
};
use kurogane_db::{
    audit::{Actor, Note},
    changes as change_db,
    git::{self as db, LinkRow},
    servers::{self, Desired},
};
use serde_json::Value;
use tokio::{
    sync::{Notify, OwnedMutexGuard, Semaphore, SemaphorePermit, watch},
    task::JoinHandle,
};
use uuid::Uuid;

pub(crate) use fetch::new_key;
pub(crate) use pack::Checkout;

use crate::{
    AppState, Problem,
    changes::{self, New, Request, deploy},
    email::Limit,
    extensions,
};

/// The bundled extension that is the page. Turned off, its links take no pushes.
pub(crate) const EXTENSION: &str = "git-deploy";

/// Fetches at once, in the whole panel. Of them, one for a server.
const AT_ONCE: usize = 2;
/// What one person may have being worked on at once, and one of them for a link.
const UNFINISHED: usize = 2;
/// How long a repository has to be fetched and read.
const WITHIN: Duration = Duration::from_secs(120);
const PREVIEWS_A_MINUTE: usize = 10;
const PUSHES_A_MINUTE: usize = 10;
/// How long what a call started is kept for the calls that ask for it.
const KEPT: Duration = Duration::from_secs(5 * 60);
/// The most answers that are worked on and kept.
const MOST_JOBS: usize = 64;
const LOOK_EVERY: Duration = Duration::from_secs(5);

type Answer = Result<Value, (ErrorCode, String)>;

/// Who asked for what: a preview, or the deploy of one digest.
#[derive(Clone, Eq, Hash, PartialEq)]
pub(crate) struct Key {
    pub user: Uuid,
    pub link: Uuid,
    pub digest: Option<String>,
}

type Done = watch::Receiver<Option<(Instant, Answer)>>;

/// One of the places for fetching, held for a server.
pub(crate) struct Place<'a> {
    _global: SemaphorePermit<'a>,
    _server: OwnedMutexGuard<()>,
}

/// A push that is being received, counted until this is dropped.
pub(crate) struct Receiving<'a> {
    list: &'a Mutex<Vec<IpAddr>>,
    from: IpAddr,
}

impl Drop for Receiving<'_> {
    fn drop(&mut self) {
        let mut list = held(self.list);
        if let Some(at) = list.iter().position(|from| *from == self.from) {
            list.swap_remove(at);
        }
    }
}

/// A person's unfinished work on a link, listed for as long as this lives.
struct Unfinished {
    list: Arc<Mutex<Vec<(Uuid, Uuid)>>>,
    entry: (Uuid, Uuid),
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        let mut list = held(&self.list);
        if let Some(at) = list.iter().position(|entry| *entry == self.entry) {
            list.swap_remove(at);
        }
    }
}

pub(crate) struct Work {
    fetching: Semaphore,
    /// Who holds or waits for a server's turn to fetch.
    turns: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    /// The person and link of each job that is still worked on, also of a forgotten one.
    unfinished: Arc<Mutex<Vec<(Uuid, Uuid)>>>,
    /// The addresses of the pushes that are being received.
    receiving: Mutex<Vec<IpAddr>>,
    pub(crate) previews: Limit,
    pub(crate) pushes: Limit,
    jobs: Mutex<HashMap<Key, Done>>,
    /// What a deploy has fetched, for its change.
    ready: Mutex<HashMap<Uuid, Fetched>>,
    /// The links whose push is being worked on.
    busy: Mutex<HashSet<Uuid>>,
    /// Only tests write to it, to keep a deploy's change from going on.
    pub(crate) gate: Arc<tokio::sync::RwLock<()>>,
    /// Told when a push arrives.
    pub(crate) pushed: Notify,
    /// Only set in tests, which have servers on this machine, on any port: the certificates
    /// they are trusted by.
    local: OnceLock<Vec<Vec<u8>>>,
    /// Only set in tests: the bytes a fetch may receive and how long it may take.
    limits: OnceLock<(u64, Duration)>,
}

impl Default for Work {
    fn default() -> Self {
        Self {
            fetching: Semaphore::new(AT_ONCE),
            turns: Mutex::default(),
            unfinished: Arc::default(),
            receiving: Mutex::default(),
            previews: Limit::new(PREVIEWS_A_MINUTE, Duration::from_secs(60)),
            pushes: Limit::new(PUSHES_A_MINUTE, Duration::from_secs(60)),
            jobs: Mutex::default(),
            ready: Mutex::default(),
            busy: Mutex::default(),
            gate: Arc::default(),
            pushed: Notify::new(),
            local: OnceLock::new(),
            limits: OnceLock::new(),
        }
    }
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn conflict(why: impl Into<String>) -> Problem {
    Problem::new(ErrorCode::Conflict, why)
}

impl Work {
    pub(crate) fn allow_localhost(&self, roots: Vec<Vec<u8>>) {
        let _ = self.local.set(roots);
    }

    pub(crate) fn limit(&self, received: u64, within: Duration) {
        let _ = self.limits.set((received, within));
    }

    /// One of the places for fetching, once no other fetch is for this server. Whoever holds it also holds what the fetch keeps in
    /// memory, so it is given back only once that has been compared.
    pub(crate) async fn place(&self, server: Uuid) -> Result<Place<'_>, Problem> {
        let turn = {
            let mut turns = held(&self.turns);
            turns.retain(|_, turn| Arc::strong_count(turn) > 1);
            Arc::clone(turns.entry(server).or_default())
        };
        // The server's turn first, so that waiting for it takes no place from others.
        let _server = turn.lock_owned().await;
        let _global = self
            .fetching
            .acquire()
            .await
            .map_err(|e| Problem::internal(&e))?;
        Ok(Place { _global, _server })
    }

    /// Counts a push from `from` in, unless there are `most` already, `most_from` of them
    /// from there.
    pub(crate) fn receive(
        &self,
        from: IpAddr,
        most: usize,
        most_from: usize,
    ) -> Option<Receiving<'_>> {
        let mut list = held(&self.receiving);
        if list.len() >= most || list.iter().filter(|one| **one == from).count() >= most_from {
            return None;
        }
        list.push(from);
        Some(Receiving {
            list: &self.receiving,
            from,
        })
    }

    /// Whether an address may be a private one, with any port.
    pub(crate) fn local(&self) -> bool {
        self.local.get().is_some()
    }

    /// Forgets what was worked out for a link, which has changed.
    pub(crate) fn forget(&self, link: Uuid) {
        held(&self.jobs).retain(|key, _| key.link != link);
        held(&self.ready).remove(&link);
    }

    /// The answer to what `key` asks for, if it is there within `wait`, and None while it is
    /// worked on. A call that asks for the same again waits for the same work: `start` runs only
    /// when there is none.
    pub(crate) async fn job<F>(
        &self,
        key: Key,
        wait: Duration,
        start: impl FnOnce() -> Result<F, Problem>,
    ) -> Result<Option<Value>, Problem>
    where
        F: Future<Output = Result<Value, Problem>> + Send + 'static,
    {
        let mut done = {
            let mut jobs = held(&self.jobs);
            jobs.retain(|_, done| match &*done.borrow() {
                Some((at, _)) => at.elapsed() < KEPT,
                // Gone without an answer.
                None => done.has_changed().is_ok(),
            });
            match jobs.get(&key) {
                Some(done) => done.clone(),
                None => {
                    if jobs.len() >= MOST_JOBS {
                        let oldest = jobs
                            .iter()
                            .filter_map(|(key, done)| {
                                done.borrow().as_ref().map(|(at, _)| (*at, key.clone()))
                            })
                            .min_by_key(|(at, _)| *at)
                            .ok_or_else(|| conflict("Too much is being fetched. Try again."))?;
                        jobs.remove(&oldest.1);
                    }
                    let entry = (key.user, key.link);
                    let place = {
                        let mut list = held(&self.unfinished);
                        let own = list.iter().filter(|(user, _)| *user == key.user).count();
                        if own >= UNFINISHED || list.contains(&entry) {
                            return Err(conflict(
                                "Your earlier request is still being worked on. Try again after it.",
                            ));
                        }
                        list.push(entry);
                        Unfinished {
                            list: Arc::clone(&self.unfinished),
                            entry,
                        }
                    };
                    let work = start()?;
                    // A new look makes what an earlier deploy answered stale.
                    if key.digest.is_none() {
                        jobs.retain(|other, done| {
                            other.link != key.link
                                || other.digest.is_none()
                                || done.borrow().is_none()
                        });
                    }
                    let (answer, done) = watch::channel(None);
                    tokio::spawn(async move {
                        let done = work.await.map_err(|problem| (problem.code, problem.detail));
                        // Before the answer, so that who has it can ask for something else.
                        drop(place);
                        let _ = answer.send(Some((Instant::now(), done)));
                    });
                    jobs.insert(key.clone(), done.clone());
                    done
                }
            }
        };
        let found = tokio::time::timeout(wait, done.wait_for(Option::is_some)).await;
        let answer = match found {
            Err(_) => return Ok(None),
            Ok(Ok(found)) => found.as_ref().map(|(_, answer)| answer.clone()),
            Ok(Err(_)) => None,
        };
        let answer = answer.ok_or_else(|| conflict("The work stopped. Try again."))?;
        // A deploy that was done stays, so that asking again never does it again.
        if key.digest.is_none() || answer.is_err() {
            held(&self.jobs).remove(&key);
        }
        answer
            .map(Some)
            .map_err(|(code, detail)| Problem::new(code, detail))
    }
}

/// A directory that goes when this is dropped.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "could not remove a fetched repository");
        }
    }
}

fn base(state: &AppState) -> PathBuf {
    state.config.data_dir.join("git")
}

/// A commit of a link's branch, in the panel's data folder until this is dropped.
pub(crate) struct Fetched {
    pub checkout: Checkout,
    _dir: Scratch,
}

/// Why nothing could be fetched, noted on the link.
async fn refused(state: &AppState, link: Uuid, why: &str) -> Problem {
    if let Err(error) = db::set_problem(&state.db, link, Some(why)).await {
        return error.into();
    }
    conflict(why)
}

const UNCONFIRMED: &str = "Confirm the host's key first.";
const ANOTHER_KEY: &str =
    "The host showed another key than the confirmed one. Check it and confirm it.";

/// Fetches the newest commit of the link's branch and reads it. A host whose key is not
/// confirmed is only looked at: the connection ends before anything is sent to it.
pub(crate) async fn download(
    state: &AppState,
    row: &LinkRow,
    _place: &Place<'_>,
) -> Result<Fetched, Problem> {
    let link = &row.shown;
    let work = &state.git;
    let remote = url::parse(&link.url, work.local()).map_err(conflict)?;
    let (mut seed, mut host_key) = (None, None);
    if matches!(remote, url::Remote::Ssh { .. }) && link.host_confirmed {
        host_key = link.host_key.as_deref();
        let sealed = row
            .private_key
            .as_deref()
            .ok_or_else(|| conflict("The link has no key. Save it again."))?;
        let opened = state
            .secret_key()
            .and_then(|key| key.open(link.id, sealed))
            .map_err(|error| Problem::internal(&*error))?;
        seed = <[u8; 32]>::try_from(opened.as_slice()).ok();
    }
    let mut limits = pack::Limits::USUAL;
    let (received, within) = *work.limits.get().unwrap_or(&(limits.received, WITHIN));
    limits.received = received;
    let deadline = Instant::now() + within;
    let dir = base(state).join(Uuid::now_v7().to_string());
    std::fs::create_dir_all(&dir).map_err(|e| Problem::internal(&e))?;
    let dir = Scratch(dir);
    let pack_at = dir.0.join("pack");
    let net = fetch::Net {
        private_allowed: work.local(),
        roots: work.local.get().cloned().unwrap_or_default(),
    };
    let source = fetch::Source {
        remote: &remote,
        branch: &link.branch,
        seed,
        host_key,
    };
    let fetched = tokio::time::timeout_at(
        deadline.into(),
        fetch::fetch(&net, &source, &pack_at, limits.received),
    )
    .await;
    let want = match fetched {
        Err(_) => {
            return Err(refused(state, link.id, "Fetching took longer than 2 minutes.").await);
        }
        Ok(Err(fetch::FetchError::Failed(why))) => {
            return Err(refused(state, link.id, why).await);
        }
        Ok(Err(fetch::FetchError::HostKey(shown))) => {
            let why = match &link.host_key {
                Some(known) if *known != shown => ANOTHER_KEY.to_owned(),
                Some(_) => link
                    .problem
                    .clone()
                    .unwrap_or_else(|| UNCONFIRMED.to_owned()),
                None => UNCONFIRMED.to_owned(),
            };
            db::saw_host_key(&state.db, link.id, &shown, &why).await?;
            return Err(conflict(why));
        }
        Ok(Ok(want)) => want,
    };
    let subfolder = link.subfolder.clone();
    let store = dir.0.join("objects");
    let read = tokio::task::spawn_blocking(move || {
        let read = pack::checkout(&pack_at, &store, want, &subfolder, limits, deadline);
        let _ = std::fs::remove_file(&pack_at);
        // The directory goes with the work, should nobody wait for it any more.
        (read, dir)
    })
    .await
    .map_err(|e| Problem::internal(&e))?;
    match read {
        (Ok(checkout), dir) => Ok(Fetched {
            checkout,
            _dir: dir,
        }),
        (Err(pack::Refused(why)), _) => Err(refused(state, link.id, &why).await),
    }
}

/// Looks at the host's key of an `ssh` link that is not confirmed, and notes it.
pub(crate) async fn probe(state: &AppState, link: Uuid) {
    let row = db::find(&state.db, link).await.ok().flatten();
    if let Some(row) = row
        && !row.shown.host_confirmed
        && matches!(
            url::parse(&row.shown.url, state.git.local()),
            Ok(url::Remote::Ssh { .. })
        )
    {
        // What goes wrong is noted on the link.
        if let Ok(place) = state.git.place(row.server_id).await {
            let _ = download(state, &row, &place).await;
        }
    }
}

/// What a change takes over from the deploy that asked for it, or fetches again.
pub(crate) fn take_ready(state: &AppState, link: Uuid, commit: &str) -> Option<Fetched> {
    held(&state.git.ready)
        .remove(&link)
        .filter(|fetched| fetched.checkout.commit == commit)
}

/// Drops what was fetched for a change that has ended without taking it.
pub(crate) fn drop_ready(state: &AppState, link: Uuid) {
    held(&state.git.ready).remove(&link);
}

/// Fetches, and compares with the server's files.
async fn looked(state: &AppState, row: &LinkRow) -> Result<(Fetched, compare::Compared), Problem> {
    let place = state.git.place(row.server_id).await?;
    let fetched = download(state, row, &place).await?;
    let record = db::files(&state.db, row.shown.id).await?;
    let compared = compare::compare(
        state,
        row.server_id,
        None,
        &row.shown.folder,
        &fetched.checkout,
        &record,
    )
    .await?;
    Ok((fetched, compared))
}

fn pairs(files: &[(String, [u8; 32])]) -> Vec<(&str, [u8; 32])> {
    files
        .iter()
        .map(|(path, hash)| (path.as_str(), *hash))
        .collect()
}

async fn find(state: &AppState, link: Uuid) -> Result<LinkRow, Problem> {
    db::find(&state.db, link)
        .await?
        .ok_or_else(Problem::not_found)
}

pub(crate) async fn preview(state: AppState, link: Uuid) -> Result<Value, Problem> {
    let row = find(&state, link).await?;
    let (fetched, compared) = looked(&state, &row).await?;
    let checkout = &fetched.checkout;
    let ([added, changed, removed, edited], left_out, more) = compared.named(&checkout.left_out);
    db::set_problem(&state.db, link, None).await?;
    let preview = Preview {
        commit: checkout.commit.clone(),
        subject: checkout.subject.clone(),
        author: checkout.author.clone(),
        at: checkout.at,
        added,
        changed,
        removed,
        edited,
        left_out,
        more,
        digest: compared.digest,
    };
    serde_json::to_value(preview).map_err(|e| Problem::internal(&e))
}

/// Who a deploy is by. A push is the panel's own.
pub(crate) struct By {
    pub actor: Actor,
    pub user: Option<Uuid>,
}

/// Opens the change that deploys what was compared. Null when nothing differs.
async fn begin(
    state: &AppState,
    row: &LinkRow,
    fetched: Fetched,
    compared: compare::Compared,
    by: By,
) -> Result<Value, Problem> {
    let link = &row.shown;
    let commit = fetched.checkout.commit.clone();
    // A fetch takes long enough for the link to have been changed since it was read.
    let now = find(state, link.id).await?.shown;
    let same = now.on_push == link.on_push
        && now.after == link.after
        && now.url == link.url
        && now.branch == link.branch
        && now.subfolder == link.subfolder
        && now.folder == link.folder
        && now.host_confirmed == link.host_confirmed
        && (!now.host_confirmed || now.host_key == link.host_key);
    if !same {
        return Err(conflict(
            "The link was changed while the repository was fetched. Look again.",
        ));
    }
    if !compared.differs() {
        db::up_to_date(&state.db, link.id, &commit, &pairs(&compared.matching)).await?;
        return Ok(Value::Null);
    }
    let server = servers::find(&state.db, row.server_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    // A fetch takes long enough for either to have happened since it was asked for.
    if server.suspended {
        return Err(conflict("The server is suspended."));
    }
    if extensions::enabled(state, EXTENSION).await?.is_none() {
        return Err(conflict("Git deploy is turned off."));
    }
    let host = url::parse(&link.url, state.git.local())
        .map_err(conflict)?
        .host();
    let area = Some(ActivityArea::Files);
    let note = Note::server(&by.actor, "git.deploy", area, server.id, &server.name)
        .with("host", host)
        .with("folder", link.folder.clone())
        .with("commit", commit.clone());
    let short = commit.get(..7).unwrap_or(&commit);
    let title = format!("Deploy {short}");
    let new = New {
        server_id: server.id,
        kind: ChangeKind::Deploy,
        title: &title,
        notes: &[],
        request: Request::Deploy(Box::new(deploy::Asked {
            link: link.id,
            commit: commit.clone(),
            digest: compared.digest,
            after: link.after.clone(),
        })),
        created_by: by.user,
    };
    held(&state.git.ready).insert(link.id, fetched);
    let change = changes::begin(state, new, note).await;
    if change.is_err() {
        held(&state.git.ready).remove(&link.id);
    }
    Ok(serde_json::json!(change?.id))
}

/// Deploys what a person saw, if both sides are still as they were.
pub(crate) async fn deploy(
    state: AppState,
    link: Uuid,
    digest: String,
    by: By,
) -> Result<Value, Problem> {
    let row = find(&state, link).await?;
    let (fetched, compared) = looked(&state, &row).await?;
    if compared.digest != digest {
        return Err(conflict(
            "The repository or the files have changed since you looked. Look again.",
        ));
    }
    begin(&state, &row, fetched, compared, by).await
}

/// Does what a link does with a push.
async fn push(state: &AppState, id: Uuid) -> Result<(), Problem> {
    let Some(row) = db::find(&state.db, id).await? else {
        return Ok(());
    };
    let on_push = row.shown.on_push;
    let server = servers::find(&state.db, row.server_id).await?;
    let takes = server.is_some_and(|s| !s.suspended && s.desired != Desired::Deleted)
        && on_push != OnPush::Nothing
        && extensions::enabled(state, EXTENSION).await?.is_some();
    if !takes {
        db::take_push(&state.db, id).await?;
        return Ok(());
    }
    // Stays until the server is free.
    if change_db::open(&state.db, row.server_id).await?.is_some()
        || servers::open_job(&state.db, row.server_id).await?.is_some()
        || !db::take_push(&state.db, id).await?
    {
        return Ok(());
    }
    let (fetched, compared) = match looked(state, &row).await {
        Ok(found) => found,
        Err(problem) => {
            db::set_problem(&state.db, id, Some(&problem.detail)).await?;
            return Ok(());
        }
    };
    let commit = fetched.checkout.commit.clone();
    if on_push == OnPush::Check {
        let waiting = compared.differs().then_some(commit.as_str());
        db::set_waiting(&state.db, id, waiting, None).await?;
        return Ok(());
    }
    if !compared.edited.is_empty() {
        let why = "A push was not deployed: it would replace files that were edited on the server.";
        db::set_waiting(&state.db, id, Some(&commit), Some(why)).await?;
        return Ok(());
    }
    let by = By {
        actor: Actor::system(),
        user: None,
    };
    if let Err(problem) = begin(state, &row, fetched, compared, by).await {
        db::set_waiting(&state.db, id, Some(&commit), Some(&problem.detail)).await?;
    }
    Ok(())
}

/// Takes the pushes that wait, each on its own.
async fn round(state: &AppState) -> Vec<JoinHandle<()>> {
    let waiting = match db::pushed(&state.db).await {
        Ok(waiting) => waiting,
        Err(error) => {
            tracing::warn!(%error, "could not look for pushes");
            return Vec::new();
        }
    };
    waiting
        .into_iter()
        .filter(|id| held(&state.git.busy).insert(*id))
        .map(|id| {
            let state = state.clone();
            tokio::spawn(async move {
                if let Err(problem) = push(&state, id).await {
                    tracing::warn!(%id, error = %problem.detail, "could not act on a push");
                }
                held(&state.git.busy).remove(&id);
            })
        })
        .collect()
}

/// Takes the pushes that wait and finishes them, for tests.
#[doc(hidden)]
pub async fn act_on_pushes(state: &AppState) {
    for task in round(state).await {
        let _ = task.await;
    }
}

/// Removes what a fetch left behind when the panel stopped, and acts on pushes from then on.
pub fn start(state: &AppState) {
    drop(Scratch(base(state)));
    let state: AppState = state.clone();
    let work: Arc<Work> = Arc::clone(&state.git);
    tokio::spawn(async move {
        let mut stopping = state.stopping.subscribe();
        loop {
            tokio::select! {
                _ = stopping.wait_for(|stopping| *stopping) => break,
                () = work.pushed.notified() => {}
                () = tokio::time::sleep(LOOK_EVERY) => {}
            }
            drop(round(&state).await);
        }
    });
}
