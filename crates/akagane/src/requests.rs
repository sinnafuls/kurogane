//! What the panel asks to be done with a server's files, and the archive jobs that take
//! longer than a request.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use kurogane_proto::v1::{
    ArchiveFormat, BackupMade, FileEntry, FileJobStatus, FileKind, FileOutcome, FileRequest,
    FileResponse, NodeMessage, file_request::Operation, node_message,
};
use prost::Message as _;
use tokio::sync::OwnedSemaphorePermit;
use uuid::Uuid;

use crate::{
    console::now_ms,
    files::{self, FileError, Files, Kind, Task},
    node::Node,
};

const MAX_LISTED: usize = 10_000;
const MAX_REMOVED: usize = 1000;
/// Requests worked on at once; the rest wait, and commands are not among them.
pub const AT_ONCE: usize = 16;
/// Archives packed or unpacked at once on a node; the others wait their turn. Each may hold
/// many names in memory.
pub const ARCHIVES: usize = 4;
/// Imports from other panels at once. A slow source can hold one for as long as it likes, so
/// they do not take the places of archives.
pub const IMPORTS: usize = 4;
/// Requests taken in and not yet answered. Past this they are turned away, so that a panel
/// that asks without reading cannot pile them up.
pub const WAITING: usize = 64;
/// Hashing and measuring take minutes, so they have places and turns of their own.
pub const LONG_AT_ONCE: usize = 2;
pub const LONG_WAITING: usize = 16;
/// Bytes of replies that are being built or wait for the panel.
pub const REPLY_BYTES: usize = 32 * 1024 * 1024;
/// Set aside before a listing is built: more than the largest one takes.
const LISTING_BYTES: u32 = 8 * 1024 * 1024;
/// As much for an answer to `read` or a list of the trash.
const READ_BYTES: u32 = 5 * 1024 * 1024;
/// How long Hello tells of a job that has ended.
const KEPT_MS: i64 = 60 * 60 * 1000;
/// How many ended jobs of one server it tells of.
const LISTED_ENDED: usize = 8;
const REPORT_EVERY: Duration = Duration::from_secs(1);
pub const ANOTHER: &str = "Another archive or backup is being worked on";

#[derive(Clone)]
pub struct Job {
    pub status: FileJobStatus,
    /// None while it runs.
    pub ended_at_ms: Option<i64>,
    /// Its place among those that ended. The clock cannot tell: it may be set back.
    order: u64,
}

/// What became of asking for a new job.
pub enum Claim {
    Begin(FileJobStatus),
    /// The ID was used, so it does not begin again, whatever became of it.
    Known,
    Busy,
}

/// Those that have not ended, and those that ended within the last hour.
#[derive(Default)]
pub struct Jobs {
    /// By ID, what Hello says: of the ended ones the latest of each server.
    listed: HashMap<String, Job>,
    /// The IDs of the other ended ones, and when they ended: they stay used.
    spent: HashMap<String, i64>,
    /// How many have ended.
    ended: u64,
}

impl Jobs {
    /// Notes the end of a job that is listed.
    fn end(&mut self, id: &str, at_ms: i64) {
        self.ended += 1;
        if let Some(job) = self.listed.get_mut(id) {
            job.ended_at_ms = Some(at_ms);
            job.order = self.ended;
        }
    }

    fn forget_old(&mut self) {
        let since = now_ms() - KEPT_MS;
        self.listed
            .retain(|_, job| job.ended_at_ms.is_none_or(|at| at > since));
        self.spent.retain(|_, at| *at > since);
        let mut ended: Vec<(u64, i64, &String, &String)> = self
            .listed
            .iter()
            .filter_map(|(id, job)| Some((job.order, job.ended_at_ms?, id, &job.status.server_id)))
            .collect();
        ended.sort_unstable_by(|a, b| b.cmp(a));
        let mut kept: HashMap<&String, usize> = HashMap::new();
        let mut over = Vec::new();
        for (_, at, id, server) in ended {
            let count = kept.entry(server).or_default();
            *count += 1;
            if *count > LISTED_ENDED {
                over.push((id.clone(), at));
            }
        }
        for (id, at) in over {
            self.listed.remove(&id);
            self.spent.insert(id, at);
        }
    }

    pub fn known(&self, id: &str) -> bool {
        self.listed.contains_key(id) || self.spent.contains_key(id)
    }

    /// Lists a new job, unless the ID was used or the server has another.
    pub fn claim(&mut self, id: &str, server: &str) -> Claim {
        if self.known(id) {
            return Claim::Known;
        }
        if self.running(server) {
            return Claim::Busy;
        }
        self.forget_old();
        let status = FileJobStatus {
            job_id: id.to_owned(),
            server_id: server.to_owned(),
            ..Default::default()
        };
        let job = Job {
            status: status.clone(),
            ended_at_ms: None,
            order: 0,
        };
        self.listed.insert(id.to_owned(), job);
        Claim::Begin(status)
    }

    /// Forgets a job that was refused after all.
    pub fn unclaim(&mut self, id: &str) {
        self.listed.remove(id);
    }

    /// What Hello says.
    pub fn statuses(&mut self) -> Vec<FileJobStatus> {
        self.forget_old();
        self.listed.values().map(|job| job.status.clone()).collect()
    }

    pub fn running(&self, server: &str) -> bool {
        self.listed
            .values()
            .any(|job| job.ended_at_ms.is_none() && job.status.server_id == server)
    }
}

fn entry(files: &Files, directory: &str, found: files::Entry) -> FileEntry {
    let meta = found.meta;
    let kind = |kind| match kind {
        Kind::File => FileKind::File,
        Kind::Directory => FileKind::Directory,
        Kind::Symlink => FileKind::Symlink,
        Kind::Other => FileKind::Other,
    };
    let mut listed = FileEntry {
        name: found.name.to_string_lossy().into_owned(),
        size_bytes: meta.size,
        modified_at_ms: meta.modified_ms(),
        ..Default::default()
    };
    // A name that is not Unicode cannot be named in another request.
    let Some(name) = found.name.to_str() else {
        listed.set_kind(FileKind::Other);
        return listed;
    };
    listed.set_kind(kind(meta.kind));
    if meta.kind == Kind::Symlink {
        let path = if directory.is_empty() {
            name.to_owned()
        } else {
            format!("{directory}/{name}")
        };
        // Unspecified when it leads nowhere or outside.
        if let Ok(target) = files.metadata(&path) {
            listed.set_target_kind(kind(target.kind));
        }
    }
    listed
}

/// Everything but the archive jobs. Blocks.
fn work(
    files: &Files,
    operation: &Operation,
    go_on: &files::GoOn<'_>,
) -> Result<FileResponse, FileError> {
    let mut response = FileResponse::default();
    match operation {
        Operation::List(list) => {
            let mut found = files.read_dir(&list.path)?;
            for next in found.by_ref().take(MAX_LISTED) {
                response.entries.push(entry(files, &list.path, next?));
            }
            response.truncated = found.next().is_some();
        }
        Operation::CreateDirectory(create) => files.create_dir(&create.path)?,
        Operation::Rename(rename) => files.rename(&rename.from, &rename.to)?,
        Operation::Remove(remove) => {
            if remove.paths.is_empty() || remove.paths.len() > MAX_REMOVED {
                return Err(FileError::Invalid("Name 1 to 1000 paths"));
            }
            for path in &remove.paths {
                if remove.trash {
                    files.trash(path, now_ms(), go_on)?;
                } else {
                    files.remove_all(path)?;
                }
            }
        }
        Operation::Compress(_) | Operation::Extract(_) => {
            return Err(FileError::Invalid("That is a job"));
        }
        Operation::Read(read) => {
            (response.files, response.truncated) = files::read_files(files, read)?;
        }
        Operation::Hash(hash) => {
            (response.hashes, response.truncated) = files::hash_files(files, hash, go_on)?;
        }
        Operation::Measure(measure) => {
            (response.sizes, response.truncated) =
                files::measure_paths(files, &measure.paths, go_on)?;
        }
        Operation::ListTrash(_) => (response.trash, response.truncated) = files.list_trash()?,
        Operation::RestoreTrash(restore) => files.restore_trash(&restore.ids)?,
        Operation::EmptyTrash(empty) => files.empty_trash(&empty.ids, empty.all)?,
    }
    Ok(response)
}

fn answer_with(id: &str, outcome: FileOutcome, detail: impl Into<String>) -> FileResponse {
    FileResponse {
        request_id: id.to_owned(),
        outcome: outcome.into(),
        detail: detail.into(),
        ..Default::default()
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, FileError> + Send + 'static,
) -> Result<T, FileError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(FileError::Io(std::io::Error::other(error))))
}

/// Queues a reply, which waits its turn behind everything else the panel is told.
async fn reply(node: &Node, response: FileResponse, bytes: Option<OwnedSemaphorePermit>) {
    // Not connected: nobody waits for this any more.
    let Some(replies) = node.shared().replies() else {
        return;
    };
    // An error means that the connection has ended, which frees the bytes.
    let _ = replies.send((wrap(response), bytes)).await;
}

fn wrap(response: FileResponse) -> NodeMessage {
    NodeMessage {
        message: Some(node_message::Message::File(response)),
    }
}

/// Whether answering may take minutes.
fn long(request: &FileRequest) -> bool {
    matches!(
        request.operation,
        Some(Operation::Hash(_) | Operation::Measure(_))
    )
}

/// Takes a request in, without waiting.
pub fn accept(node: &Arc<Node>, request: FileRequest) {
    let places = if long(&request) {
        &node.long_waiting
    } else {
        &node.waiting
    };
    if let Ok(place) = places.clone().try_acquire_owned() {
        // Taken now: a change that was asked for before a move must not outlast it.
        let server = Uuid::parse_str(&request.server_id).ok();
        let files = server.and_then(|server| node.files(server));
        tokio::spawn(handle(node.clone(), request, files, place));
        return;
    }
    let refused = answer_with(
        &request.id,
        FileOutcome::Busy,
        "The node has too many file requests waiting",
    );
    if let Some(replies) = node.shared().replies() {
        // A panel this far behind goes without the answer and gives up on the request.
        let _ = replies.try_send((wrap(refused), None));
    }
}

/// Answers a request without waiting.
pub fn answer(node: &Node, id: &str, outcome: FileOutcome, detail: &str) {
    let response = answer_with(id, outcome, detail);
    if let Some(replies) = node.shared().replies() {
        // As in `accept`.
        let _ = replies.try_send((wrap(response), None));
    }
}

/// Answers one request, and runs the job it begins.
async fn handle(
    node: Arc<Node>,
    request: FileRequest,
    files: Option<Files>,
    place: OwnedSemaphorePermit,
) {
    let id = request.id.clone();
    // Before a listing is built, and before a turn is taken that others need.
    let mut set_aside = None;
    let largest = match request.operation {
        Some(Operation::List(_)) => Some(LISTING_BYTES),
        Some(Operation::Read(_) | Operation::ListTrash(_)) => Some(READ_BYTES),
        _ => None,
    };
    if let Some(largest) = largest {
        let bytes = node.reply_bytes.clone();
        let Ok(permit) = bytes.acquire_many_owned(largest).await else {
            return;
        };
        set_aside = Some(permit);
    }
    let turns = if long(&request) {
        &node.long
    } else {
        &node.requests
    };
    let Ok(turn) = turns.acquire().await else {
        return;
    };
    let server = Uuid::parse_str(&request.server_id).ok();
    let failed = |error: FileError| answer_with(&id, error.outcome(), error.to_string());
    let response = match (files, request.operation) {
        (None, _) => answer_with(
            &id,
            FileOutcome::UnknownServer,
            "This node does not hold that server",
        ),
        (_, None) => failed(FileError::Invalid("Nothing was asked for")),
        (Some(files), Some(task @ (Operation::Compress(_) | Operation::Extract(_)))) => {
            // However the panel wrote the ID, one server is one server.
            let server = server.map(|id| id.to_string()).unwrap_or_default();
            match begin(&node, files.clone(), &id, &server, task).await {
                Ok((task, status)) => {
                    begun(&node, &status).await;
                    // The job takes as long as it takes, and is no longer a request.
                    drop(turn);
                    drop(place);
                    run(node.clone(), files, task, status).await;
                    return;
                }
                Err(response) => *response,
            }
        }
        (Some(files), Some(operation)) => {
            let stopping = node.stopping.clone();
            let done = blocking(move || {
                // Reading is allowed whatever holds the server, so only a stop ends it.
                let go_on = || match stopping.is_cancelled() {
                    true => Err(FileError::Invalid("The node was stopped")),
                    false => Ok(()),
                };
                work(&files, &operation, &go_on)
            });
            match done.await {
                Ok(mut response) => {
                    response.request_id.clone_from(&id);
                    response.set_outcome(FileOutcome::Ok);
                    response
                }
                Err(error) => failed(error),
            }
        }
    };
    drop(turn);
    let size = response.encoded_len().min(REPLY_BYTES);
    // What was set aside is kept only as far as it was needed.
    let bytes = match set_aside.and_then(|mut aside| aside.split(size)) {
        Some(part) => Some(part),
        None => {
            let size = u32::try_from(size).unwrap_or(u32::MAX);
            node.reply_bytes.clone().acquire_many_owned(size).await.ok()
        }
    };
    reply(&node, response, bytes).await;
    drop(place);
}

/// Checks and records an archive job. The error is the answer when there is none to run.
async fn begin(
    node: &Arc<Node>,
    files: Files,
    id: &str,
    server: &str,
    task: Operation,
) -> Result<(Task, FileJobStatus), Box<FileResponse>> {
    let id = id.to_owned();
    let failed = |error: FileError| answer_with(&id, error.outcome(), error.to_string());
    // A repeated ID does not begin again, whatever became of it.
    let (known, busy) = {
        let shared = node.shared();
        (shared.jobs.known(&id), shared.jobs.running(server))
    };
    let ok = answer_with(&id, FileOutcome::Ok, "");
    let held = answer_with(&id, FileOutcome::Busy, ANOTHER);
    if known || busy {
        return Err(Box::new(if known { ok } else { held }));
    }
    if Uuid::parse_str(&id).is_err() {
        return Err(Box::new(failed(FileError::Invalid("The job has no ID"))));
    }
    let prepared = {
        let files = files.clone();
        blocking(move || match task {
            Operation::Compress(c) => files::prepare_compress(
                &files,
                &c.directory,
                &c.names,
                &c.destination,
                ArchiveFormat::try_from(c.format).unwrap_or_default(),
            ),
            Operation::Extract(e) => files::prepare_extract(
                &files,
                &e.path,
                &e.destination,
                ArchiveFormat::try_from(e.format).unwrap_or_default(),
                &e.folder,
            ),
            _ => Err(FileError::Invalid("That is not a job")),
        })
        .await
    };
    let task = match prepared {
        Ok(task) => task,
        Err(error) => return Err(Box::new(failed(error))),
    };
    // Another may have come in since the first look.
    let claimed = node.shared().jobs.claim(&id, server);
    match claimed {
        Claim::Begin(status) => Ok((task, status)),
        Claim::Known => Err(Box::new(ok)),
        Claim::Busy => Err(Box::new(held)),
    }
}

/// Stores a job and says that it has begun.
pub async fn begun(node: &Node, status: &FileJobStatus) {
    // Stored first, so that a restart knows of it.
    if let Err(error) = node.store.save_job(status, None).await {
        tracing::error!(%error, "could not store a file job");
    }
    // With the state, so that news of the job never overtakes it.
    let begun = answer_with(&status.job_id, FileOutcome::Ok, "");
    node.send(node_message::Message::File(begun));
}

/// Tells the panel how far a job is, at most once a second.
pub struct Progress {
    node: Arc<Node>,
    report: FileJobStatus,
    told: Instant,
}

impl Progress {
    pub fn new(node: Arc<Node>, report: FileJobStatus) -> Self {
        Self {
            node,
            report,
            told: Instant::now(),
        }
    }

    pub fn at(&mut self, done: u64, total: u64) {
        let percent = u128::from(done) * 100 / u128::from(total.max(1));
        // 100 is for when it has ended.
        let percent = u32::try_from(percent).unwrap_or(99).min(99);
        if percent > self.report.progress && self.told.elapsed() >= REPORT_EVERY {
            self.told = Instant::now();
            self.report.progress = percent;
            self.node.tell_job(self.report.clone(), None);
        }
    }
}

async fn run(node: Arc<Node>, files: Files, task: Task, status: FileJobStatus) {
    let worker = node.clone();
    let mut progress = Progress::new(node.clone(), status.clone());
    // An install or a removal ends a job that waits, as it ends one that runs.
    let (slot, held) = (files.clone(), node.archives.acquire());
    let slot = tokio::select! {
        biased;
        () = slot.busy() => None,
        slot = held => slot.ok(),
    };
    let work = move || {
        let mut watch = |done: u64, total: u64| {
            if worker.stopping.is_cancelled() {
                return Err(FileError::Invalid("The node was stopped"));
            }
            // An install or a removal holds the server now.
            if files.is_busy() {
                return Err(FileError::Busy);
            }
            progress.at(done, total);
            Ok(())
        };
        files::run_task(&files, &task, &mut watch)
    };
    let done = match slot {
        Some(_) => blocking(work).await,
        None => Err(FileError::Busy),
    };
    drop(slot);
    finish(
        &node,
        status,
        done.map(|()| None).map_err(|e| e.to_string()),
    )
    .await;
}

/// Stores and tells how a job ended.
pub async fn finish(
    node: &Node,
    mut status: FileJobStatus,
    done: Result<Option<BackupMade>, String>,
) {
    status.ended = true;
    match done {
        Ok(backup) => {
            status.progress = 100;
            status.backup = backup;
        }
        Err(problem) => {
            let shared = node.shared();
            status.progress = shared
                .jobs
                .listed
                .get(&status.job_id)
                .map_or(0, |j| j.status.progress);
            status.error = problem;
        }
    }
    let at = now_ms();
    if let Err(error) = node.store.save_job(&status, Some(at)).await {
        tracing::error!(%error, "could not store the end of a file job");
    }
    if let Err(error) = node.store.forget_jobs(at - KEPT_MS).await {
        tracing::error!(%error, "could not forget old file jobs");
    }
    node.tell_job(status, Some(at));
}

impl Node {
    fn tell_job(&self, status: FileJobStatus, ended_at_ms: Option<i64>) {
        // Kept and sent in one step, so that Hello cannot miss it.
        let mut shared = self.shared();
        if let Some(job) = shared.jobs.listed.get_mut(&status.job_id) {
            job.status = status.clone();
        }
        if let Some(at) = ended_at_ms {
            shared.jobs.end(&status.job_id, at);
        }
        shared.jobs.forget_old();
        shared.tell(node_message::Message::FileJob(status));
    }

    /// Takes in the jobs an earlier run stored. Those that had not ended were cut short.
    pub async fn restore_jobs(&self) -> anyhow::Result<()> {
        let since = now_ms() - KEPT_MS;
        for (mut status, ended_at_ms) in self.store.jobs(since).await? {
            let ended_at_ms = match ended_at_ms {
                Some(at) => at,
                None => {
                    status.ended = true;
                    status.error = "The node was restarted while this was running".into();
                    let at = now_ms();
                    self.store.save_job(&status, Some(at)).await?;
                    at
                }
            };
            let job = Job {
                status,
                ended_at_ms: None,
                order: 0,
            };
            let id = job.status.job_id.clone();
            let mut shared = self.shared();
            shared.jobs.listed.insert(id.clone(), job);
            shared.jobs.end(&id, ended_at_ms);
        }
        self.shared().jobs.forget_old();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kurogane_proto::v1::{FileEntry, FileKind, FileResponse};
    use prost::Message as _;

    use super::{FileJobStatus, Job, Jobs, KEPT_MS, LISTING_BYTES, MAX_LISTED, now_ms};

    #[test]
    fn hello_tells_of_the_latest_8_ended_jobs_of_each_server() {
        let mut jobs = Jobs::default();
        let now = now_ms();
        let mut add = |id: String, server: &str, ended_at_ms| {
            let status = FileJobStatus {
                job_id: id.clone(),
                server_id: server.into(),
                ..Default::default()
            };
            jobs.listed.insert(
                id.clone(),
                Job {
                    status,
                    ended_at_ms: None,
                    order: 0,
                },
            );
            if let Some(at) = ended_at_ms {
                jobs.end(&id, at);
            }
        };
        for n in 0..1000 {
            add(format!("a{n}"), "a", Some(now - 1000 + n));
        }
        add("b".into(), "b", Some(now - 2000));
        add("old".into(), "b", Some(now - KEPT_MS - 1));
        add("running".into(), "a", None);
        let mut listed: Vec<_> = jobs.statuses().into_iter().map(|j| j.job_id).collect();
        listed.sort();
        let mut wanted: Vec<_> = (992..1000).map(|n| format!("a{n}")).collect();
        wanted.extend(["b".into(), "running".into()]);
        assert_eq!(listed, wanted);
        // None of them begins again within the hour.
        assert!(jobs.known("a0") && jobs.known("a999") && !jobs.known("old"));
    }

    #[test]
    fn the_latest_jobs_are_told_of_though_the_clock_was_set_back() {
        let mut jobs = Jobs::default();
        let now = now_ms();
        for n in 0..16 {
            let id = format!("{n:02}");
            let status = FileJobStatus {
                job_id: id.clone(),
                server_id: "a".into(),
                ..Default::default()
            };
            let job = Job {
                status,
                ended_at_ms: None,
                order: 0,
            };
            jobs.listed.insert(id.clone(), job);
            jobs.end(&id, if n < 8 { now } else { now - 3000 + n });
        }
        let mut listed: Vec<_> = jobs.statuses().into_iter().map(|j| j.job_id).collect();
        listed.sort();
        let wanted: Vec<_> = (8..16).map(|n| format!("{n:02}")).collect();
        assert_eq!(listed, wanted);
    }

    #[test]
    fn the_largest_listing_fits_what_is_set_aside_for_it() {
        let entry = FileEntry {
            // 255 bytes of a name that is not Unicode, each replaced by three.
            name: "\u{fffd}".repeat(255),
            size_bytes: u64::MAX,
            modified_at_ms: i64::MIN,
            kind: FileKind::Symlink.into(),
            target_kind: FileKind::Directory.into(),
        };
        let listing = FileResponse {
            entries: vec![entry; MAX_LISTED],
            truncated: true,
            ..Default::default()
        };
        assert!(listing.encoded_len() < LISTING_BYTES as usize);
    }
}
