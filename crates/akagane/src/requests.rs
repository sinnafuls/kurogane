//! What the panel asks to be done with a server's files, and the archive jobs that take
//! longer than a request.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use kurogane_proto::v1::{
    ArchiveFormat, FileEntry, FileJobStatus, FileKind, FileOutcome, FileRequest, FileResponse,
    file_request::Operation, node_message,
};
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
/// How long Hello tells of a job that has ended.
const KEPT_MS: i64 = 60 * 60 * 1000;
const REPORT_EVERY: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub struct Job {
    pub status: FileJobStatus,
    /// None while it runs.
    pub ended_at_ms: Option<i64>,
}

/// By ID: those that run, and those that ended within the last hour.
#[derive(Default)]
pub struct Jobs(HashMap<String, Job>);

impl Jobs {
    fn forget_old(&mut self) {
        let since = now_ms() - KEPT_MS;
        self.0
            .retain(|_, job| job.ended_at_ms.is_none_or(|at| at > since));
    }

    /// What Hello says.
    pub fn statuses(&mut self) -> Vec<FileJobStatus> {
        self.forget_old();
        self.0.values().map(|job| job.status.clone()).collect()
    }

    fn running(&self, server: &str) -> bool {
        self.0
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
        modified_at_ms: meta
            .modified
            .saturating_mul(1000)
            .saturating_add(meta.modified_nanos / 1_000_000),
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
fn work(files: &Files, operation: &Operation) -> Result<FileResponse, FileError> {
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
                files.remove_all(path)?;
            }
        }
        Operation::Compress(_) | Operation::Extract(_) => {
            return Err(FileError::Invalid("That is a job"));
        }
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

/// Answers one request, and runs the job it begins.
pub async fn handle(node: Arc<Node>, request: FileRequest) {
    let id = request.id.clone();
    let respond = |response| node.send(node_message::Message::File(response));
    let Ok(permit) = node.requests.acquire().await else {
        return;
    };
    let files = Uuid::parse_str(&request.server_id)
        .ok()
        .and_then(|server| node.files(server));
    let Some(files) = files else {
        respond(answer_with(
            &id,
            FileOutcome::UnknownServer,
            "This node does not hold that server",
        ));
        return;
    };
    let failed = |error: FileError| answer_with(&id, error.outcome(), error.to_string());
    let task = match request.operation {
        None => {
            respond(failed(FileError::Invalid("Nothing was asked for")));
            return;
        }
        Some(operation @ (Operation::Compress(_) | Operation::Extract(_))) => operation,
        Some(operation) => {
            let done = blocking(move || work(&files, &operation)).await;
            respond(match done {
                Ok(mut response) => {
                    response.request_id.clone_from(&id);
                    response.set_outcome(FileOutcome::Ok);
                    response
                }
                Err(error) => failed(error),
            });
            return;
        }
    };

    // A repeated ID does not begin again, whatever became of it.
    let (known, busy) = {
        let shared = node.shared();
        (
            shared.jobs.0.contains_key(&id),
            shared.jobs.running(&request.server_id),
        )
    };
    let ok = answer_with(&id, FileOutcome::Ok, "");
    let held = answer_with(
        &id,
        FileOutcome::Busy,
        "Another archive is being packed or unpacked",
    );
    if known || busy {
        respond(if known { ok } else { held });
        return;
    }
    if Uuid::parse_str(&id).is_err() {
        respond(failed(FileError::Invalid("The job has no ID")));
        return;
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
            ),
            _ => Err(FileError::Invalid("That is not a job")),
        })
        .await
    };
    let task = match prepared {
        Ok(task) => task,
        Err(error) => {
            respond(failed(error));
            return;
        }
    };
    let job = Job {
        status: FileJobStatus {
            job_id: id.clone(),
            server_id: request.server_id.clone(),
            ..Default::default()
        },
        ended_at_ms: None,
    };
    {
        // Another may have come in since the first look.
        let mut shared = node.shared();
        if shared.jobs.0.contains_key(&id) {
            drop(shared);
            respond(ok);
            return;
        }
        if shared.jobs.running(&request.server_id) {
            drop(shared);
            respond(held);
            return;
        }
        shared.jobs.forget_old();
        shared.jobs.0.insert(id.clone(), job.clone());
    }
    // Stored first, so that a restart knows of it.
    if let Err(error) = node.store.save_job(&job.status, None).await {
        tracing::error!(%error, "could not store a file job");
    }
    respond(ok);
    // The job takes as long as it takes, and is no longer a request.
    drop(permit);
    run(node, files, task, job.status).await;
}

async fn run(node: Arc<Node>, files: Files, task: Task, mut status: FileJobStatus) {
    let worker = node.clone();
    let mut report = status.clone();
    let done = blocking(move || {
        let mut told = Instant::now();
        let mut watch = |done: u64, total: u64| {
            if worker.stopping.is_cancelled() {
                return Err(FileError::Invalid("The node was stopped"));
            }
            // An install or a removal holds the server now.
            if files.is_busy() {
                return Err(FileError::Busy);
            }
            let percent = u128::from(done) * 100 / u128::from(total.max(1));
            // 100 is for when it has ended.
            let percent = u32::try_from(percent).unwrap_or(99).min(99);
            if percent > report.progress && told.elapsed() >= REPORT_EVERY {
                told = Instant::now();
                report.progress = percent;
                worker.tell_job(report.clone(), None);
            }
            Ok(())
        };
        files::run_task(&files, &task, &mut watch)
    })
    .await;
    status.ended = true;
    match done {
        Ok(()) => status.progress = 100,
        Err(error) => {
            let shared = node.shared();
            status.progress = shared
                .jobs
                .0
                .get(&status.job_id)
                .map_or(0, |j| j.status.progress);
            status.error = error.to_string();
        }
    }
    let at = now_ms();
    if let Err(error) = node.store.save_job(&status, Some(at)).await {
        tracing::error!(%error, "could not store the end of a file job");
    }
    node.tell_job(status, Some(at));
}

impl Node {
    fn tell_job(&self, status: FileJobStatus, ended_at_ms: Option<i64>) {
        // Kept and sent in one step, so that Hello cannot miss it.
        let mut shared = self.shared();
        if let Some(job) = shared.jobs.0.get_mut(&status.job_id) {
            job.status = status.clone();
            job.ended_at_ms = ended_at_ms;
        }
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
                ended_at_ms: Some(ended_at_ms),
            };
            self.shared().jobs.0.insert(job.status.job_id.clone(), job);
        }
        Ok(())
    }
}
