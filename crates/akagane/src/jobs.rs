//! The long work of one server: running a container, installing, and deleting. Each job
//! runs beside the server's task, which can cancel it at any point.

use std::{os::unix::fs::MetadataExt as _, sync::Arc, time::Duration};

use anyhow::Context as _;
use bollard::{
    container::LogOutput,
    models::ContainerState,
    query_parameters::{AttachContainerOptionsBuilder, LogsOptionsBuilder, StartContainerOptions},
};
use futures_util::StreamExt;
use kurogane_proto::v1::{BackupMade, ConsoleSource, ServerSpec};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{io::AsyncWriteExt, sync::mpsc, task::JoinHandle, time::Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    backups::Exchange,
    console::{Checkpoint, Console, Mark, Pending, Rate, Splitter, now_ms},
    docker::{Engine, Kind, Written, not_found},
    files,
    private_network::Membership,
    server::over_limit,
    tree,
};

pub enum JobEvent {
    Started {
        container: String,
        started_at_ms: i64,
        input: mpsc::Sender<String>,
    },
    Ready,
}

#[derive(Debug)]
pub enum JobEnd {
    Exited {
        code: i64,
        out_of_memory: bool,
    },
    /// The container could not be started.
    Failed(String),
    Installed(Result<(), String>),
    Removed(Result<(), String>),
    /// With what an import made.
    Restored(Result<Option<BackupMade>, String>),
    /// A server that is about to move was packed.
    Packed(Result<Option<BackupMade>, String>),
    Cancelled,
}

pub struct Job {
    pub handle: JoinHandle<JobEnd>,
    pub events: mpsc::UnboundedReceiver<JobEvent>,
    pub cancel: CancellationToken,
}

#[derive(Clone)]
pub struct Context {
    pub engine: Arc<Engine>,
    pub console: Arc<Console>,
    pub server: Uuid,
    pub files: files::Files,
    pub private: Membership,
}

pub type Events = mpsc::UnboundedSender<JobEvent>;

pub fn spawn<F>(run: impl FnOnce(Events, CancellationToken) -> F) -> Job
where
    F: Future<Output = JobEnd> + Send + 'static,
{
    let (sender, events) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    Job {
        handle: tokio::spawn(run(sender, cancel.clone())),
        events,
        cancel,
    }
}

/// Starts a new container and follows it until it ends.
pub fn start(context: Context, spec: ServerSpec) -> Job {
    spawn(|events, cancel| async move {
        match launch(&context, &spec, &events, &cancel).await {
            Ok(Some(container)) => follow(context, spec, container, events, cancel, true).await,
            Ok(None) => JobEnd::Cancelled,
            Err(problem) => JobEnd::Failed(problem),
        }
    })
}

/// Follows a container that was there when the daemon started.
pub fn resume(
    context: Context,
    spec: ServerSpec,
    container: String,
    starting: bool,
    first_seq: u64,
) -> Job {
    spawn(|events, cancel| async move {
        // A server that runs is never given up because its input cannot be opened: without
        // it, a stop command is replaced by SIGTERM.
        let (started_at_ms, input) = attach(&context, &container)
            .await
            .unwrap_or_else(|problem| {
                tracing::warn!(server = %context.server, %problem);
                (now_ms(), mpsc::channel(1).0)
            });
        // Fails only when the server's task has stopped listening.
        let _ = events.send(JobEvent::Started {
            container: container.clone(),
            started_at_ms,
            input,
        });
        // The daemon may have stopped after storing the line that says the server is ready,
        // and before storing that it is.
        let seen = starting && !spec.ready_contains.is_empty() && {
            // Lines of this start only, told apart by number: the clock may have moved.
            let since = first_seq.saturating_sub(1);
            let lines = context.console.after(since, usize::MAX).await;
            lines.iter().any(|line| {
                line.source() == ConsoleSource::Server
                    && says_ready(&spec.ready_contains, &line.text)
            })
        };
        if seen {
            let _ = events.send(JobEvent::Ready);
        }
        follow(context, spec, container, events, cancel, starting && !seen).await
    })
}

/// Opens the container's standard input. Also returns when it last started.
async fn attach(context: &Context, container: &str) -> Result<(i64, mpsc::Sender<String>), String> {
    let options = AttachContainerOptionsBuilder::default()
        .stdin(true)
        .stream(true)
        .build();
    let attached = context
        .engine
        .docker
        .attach_container(container, Some(options))
        .await
        .map_err(|e| format!("could not open the server's input: {e}"))?;
    let (input, mut lines) = mpsc::channel::<String>(64);
    tokio::spawn(async move {
        let mut writer = attached.input;
        // Held so that the connection stays open; output is read from the log instead.
        let _output = attached.output;
        while let Some(mut line) = lines.recv().await {
            line.push('\n');
            if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                break;
            }
        }
    });
    let started_at_ms = context
        .engine
        .docker
        .inspect_container(container, None)
        .await
        .ok()
        .and_then(|found| found.state?.started_at)
        .and_then(|text| parse_nanos(&text))
        .filter(|nanos| *nanos > 0)
        .map_or_else(now_ms, |nanos| nanos / 1_000_000);
    Ok((started_at_ms, input))
}

/// Everything up to the container running. `None` when cancelled.
async fn launch(
    context: &Context,
    spec: &ServerSpec,
    events: &Events,
    cancel: &CancellationToken,
) -> Result<Option<String>, String> {
    let engine = &context.engine;
    let server = context.server;
    engine.prepare().await?;
    tokio::select! {
        () = cancel.cancelled() => return Ok(None),
        pulled = engine.ensure_image(&spec.image) => pulled?,
    }
    // The old container has to be gone before the files are touched.
    engine.remove(server, Kind::Run).await?;
    // An install as root that was not cleared up after must be, before the server runs.
    hand_over(context).await?;
    write_config(context, spec, cancel).await?;
    let container = engine.create(server, Kind::Run, spec).await?;
    if cancel.is_cancelled() {
        return Ok(None);
    }
    // Input is attached before the start, so that nothing written at once is missed.
    let (_, input) = attach(context, &container).await?;
    // Joined before the start, and held so that it is not on a network that was left meanwhile.
    let private = context.private.lock().await;
    engine.sync_private(server, private.as_ref()).await?;
    engine
        .docker
        .start_container(&container, None::<StartContainerOptions>)
        .await
        .map_err(|e| format!("could not start the container: {e}"))?;
    drop(private);
    let _ = events.send(JobEvent::Started {
        container: container.clone(),
        started_at_ms: now_ms(),
        input,
    });
    Ok(Some(container))
}

/// How long all config files of one start may take.
const CONFIG_TIME: Duration = Duration::from_secs(60);

/// Sets the keys in the config files. It ends between keys once the job is cancelled, so that
/// a delete is never kept waiting by what an egg or a game made of them.
async fn write_config(
    context: &Context,
    spec: &ServerSpec,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let path = context.engine.server_dir(context.server);
    let user = context.engine.settings.container_user;
    let configs = spec.config_files.clone();
    let held = context.files.clone();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        // The container needs it, whether or not there is anything to write.
        files::create_server_dir(&path, user)?;
        let began = std::time::Instant::now();
        let go_on = move || {
            anyhow::ensure!(!cancel.is_cancelled(), "the start was cancelled");
            anyhow::ensure!(
                began.elapsed() < CONFIG_TIME,
                "they took more than {} seconds",
                CONFIG_TIME.as_secs()
            );
            Ok(())
        };
        for file in configs {
            held.configure(&file, &go_on)?;
        }
        anyhow::Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("could not write the config files: {e:#}"))
}

fn says_ready(wanted: &[String], line: &str) -> bool {
    wanted.iter().any(|text| line.contains(text))
}

/// Reads a running container to its end.
async fn follow(
    context: Context,
    spec: ServerSpec,
    container: String,
    events: Events,
    cancel: CancellationToken,
    starting: bool,
) -> JobEnd {
    let mut waiting = starting && !spec.ready_contains.is_empty();
    if starting && !waiting {
        let _ = events.send(JobEvent::Ready);
    }
    loop {
        let read = read_log(&context, &container, ConsoleSource::Server, |line| {
            if waiting && says_ready(&spec.ready_contains, line) {
                waiting = false;
                let _ = events.send(JobEvent::Ready);
            }
        });
        tokio::select! {
            () = cancel.cancelled() => return JobEnd::Cancelled,
            () = read => {}
        }
        let state = tokio::select! {
            () = cancel.cancelled() => return JobEnd::Cancelled,
            state = container_state(&context, &container) => state,
        };
        if state.running != Some(true) {
            return JobEnd::Exited {
                code: state.exit_code.unwrap_or(-1),
                out_of_memory: state.oom_killed == Some(true),
            };
        }
        // The log stream broke while the server runs on, as when Docker restarts.
        tokio::select! {
            () = cancel.cancelled() => return JobEnd::Cancelled,
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}

/// Waits until Docker can say what became of the container: while it does not answer,
/// nothing is known, so nothing is claimed.
async fn container_state(context: &Context, container: &str) -> ContainerState {
    loop {
        match context
            .engine
            .docker
            .inspect_container(container, None)
            .await
        {
            Ok(found) => return found.state.unwrap_or_default(),
            Err(error) if not_found(&error) => return ContainerState::default(),
            Err(error) => {
                tracing::warn!(server = %context.server, %error, "lost sight of the container");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

fn parse_nanos(text: &str) -> Option<i64> {
    let at = OffsetDateTime::parse(text, &Rfc3339).ok()?;
    i64::try_from(at.unix_timestamp_nanos()).ok()
}

/// What is left to read of one log entry.
struct Entry<'a> {
    at: i64,
    /// Bytes logged at the same time that come before `bytes`.
    before: usize,
    bytes: &'a [u8],
}

/// Where one stream of the log is. Docker stamps entries with the wall clock, which can be
/// set back, so where reading stopped is found by meeting that entry again, never by asking
/// which times are later. Several entries can carry the same time.
struct Position {
    /// What had been read when this reading began.
    resume: Mark,
    /// Entries still to pass over before the one `resume` names. At most as many as were
    /// there when it was looked for, so that an entry rotated away since cannot silence
    /// the server.
    before: usize,
    at: i64,
    seen: usize,
}

impl Position {
    /// `before` is what [`entries_before`] found.
    fn new(resume: Mark, before: usize) -> Self {
        Self {
            resume,
            before,
            at: 0,
            seen: 0,
        }
    }

    /// Takes Docker's timestamp off a log entry and leaves out what was read before.
    fn unread<'a>(&mut self, message: &'a [u8]) -> Option<Entry<'a>> {
        let (at, bytes) = stamped(message)?;
        if at != self.at {
            self.at = at;
            self.seen = 0;
        }
        let start = self.seen;
        self.seen += bytes.len();
        let mut skip = 0;
        if at == self.resume.at {
            self.before = 0;
            skip = self.resume.used.saturating_sub(start).min(bytes.len());
        } else if self.before > 0 {
            self.before -= 1;
            return None;
        }
        let bytes = &bytes[skip..];
        (!bytes.is_empty()).then_some(Entry {
            at,
            before: start + skip,
            bytes,
        })
    }
}

/// A log entry's time and what was logged.
fn stamped(message: &[u8]) -> Option<(i64, &[u8])> {
    let space = message.iter().position(|b| *b == b' ')?;
    let at = parse_nanos(std::str::from_utf8(&message[..space]).ok()?)?;
    Some((at, &message[space + 1..]))
}

/// Which stream an entry belongs to, and the entry.
fn stream_of(output: &LogOutput) -> Option<(usize, &[u8])> {
    match output {
        LogOutput::StdOut { message } | LogOutput::Console { message } => Some((0, message)),
        LogOutput::StdErr { message } => Some((1, message)),
        LogOutput::StdIn { .. } => None,
    }
}

/// How many entries of each stream come before the one its mark names. None when it is not
/// in the log any more: then everything that is left was logged after it.
// shortcut: a resume reads the whole kept log (30 MB at most) twice; upgrade when a node is
// slow to come back.
async fn entries_before(context: &Context, container: &str, marks: [Mark; 2]) -> [usize; 2] {
    let mut found = [0, 0];
    if marks.iter().all(|mark| mark.at == 0) {
        return found;
    }
    let options = LogsOptionsBuilder::default()
        .stdout(true)
        .stderr(true)
        .timestamps(true)
        .build();
    let mut log = context.engine.docker.logs(container, Some(options));
    let mut passed = [0, 0];
    let mut met = [false, false];
    while let Some(Ok(output)) = log.next().await {
        let Some((stream, message)) = stream_of(&output) else {
            continue;
        };
        if !met[stream] && stamped(message).is_some_and(|(at, _)| at == marks[stream].at) {
            met[stream] = true;
            found[stream] = passed[stream];
        }
        passed[stream] += 1;
    }
    found
}

/// Turns a container's log into console lines from where reading last stopped, until the
/// container ends. `seen` gets every line.
async fn read_log(
    context: &Context,
    container: &str,
    source: ConsoleSource,
    mut seen: impl FnMut(&str),
) {
    const BATCH: usize = 500;
    let mut checkpoint: Checkpoint = context.console.checkpoint(container).await;
    let marks = [checkpoint.stdout, checkpoint.stderr];
    let before = entries_before(context, container, marks).await;
    let options = LogsOptionsBuilder::default()
        .follow(true)
        .stdout(true)
        .stderr(true)
        .timestamps(true)
        .build();
    let mut log = context.engine.docker.logs(container, Some(options));
    let mut splitters = [
        Splitter::new(checkpoint.stdout.discarding),
        Splitter::new(checkpoint.stderr.discarding),
    ];
    let mut positions = [
        Position::new(marks[0], before[0]),
        Position::new(marks[1], before[1]),
    ];
    let mut rate = Rate::new();
    let mut batch: Vec<Pending> = Vec::new();
    let mut flush_at = Instant::now();
    let mut dirty = false;
    loop {
        let next = tokio::select! {
            next = log.next() => next,
            () = tokio::time::sleep_until(flush_at), if dirty => {
                context.console.append(std::mem::take(&mut batch), Some(checkpoint.clone())).await;
                dirty = false;
                continue;
            }
        };
        let output = match next {
            Some(Ok(output)) => output,
            Some(Err(error)) => {
                tracing::warn!(server = %context.server, %error, "the log stream broke");
                break;
            }
            None => break,
        };
        let Some((stream, message)) = stream_of(&output) else {
            continue;
        };
        let Some(entry) = positions[stream].unread(message) else {
            continue;
        };
        let at_ms = entry.at / 1_000_000;
        let used = splitters[stream].push(entry.bytes, |line| {
            seen(&line);
            batch.push(Pending {
                source,
                at_ms,
                text: rate.allow(at_ms).then_some(line),
            });
        });
        if let Some(used) = used {
            let mark = if stream == 0 {
                &mut checkpoint.stdout
            } else {
                &mut checkpoint.stderr
            };
            *mark = Mark {
                at: entry.at,
                used: entry.before + used,
                discarding: splitters[stream].discarding,
            };
        }
        if !dirty {
            dirty = true;
            flush_at = Instant::now() + Duration::from_millis(50);
        }
        if batch.len() >= BATCH || Instant::now() >= flush_at {
            context
                .console
                .append(std::mem::take(&mut batch), Some(checkpoint.clone()))
                .await;
            dirty = false;
        }
    }
    // Only a container that has ended has written its last line.
    let ended = context
        .engine
        .docker
        .inspect_container(container, None)
        .await
        .map_or(true, |c| c.state.and_then(|s| s.running) != Some(true));
    if ended {
        for splitter in &mut splitters {
            if let Some(line) = splitter.finish() {
                seen(&line);
                batch.push(Pending {
                    source,
                    at_ms: now_ms(),
                    text: Some(line),
                });
            }
        }
    }
    context.console.append(batch, Some(checkpoint)).await;
}

/// How long an install or a removal waits for a change to the files that is under way.
const SETTLE: Duration = Duration::from_secs(60);

/// Runs the install script in a container of its own.
pub fn install(context: Context, spec: ServerSpec) -> Job {
    spawn(|_, cancel| async move {
        let limit = spec.install.as_ref().map_or(0, |i| i.timeout_seconds);
        let outcome = tokio::select! {
            () = cancel.cancelled() => None,
            outcome = tokio::time::timeout(
                Duration::from_secs(limit.into()),
                run_install(&context, &spec),
            ) => Some(outcome.unwrap_or_else(|_| {
                Err(format!("The install did not finish within {limit} seconds"))
            })),
        };
        // Cancelled: the delete, or `clear_up`, removes the container.
        let Some(result) = outcome else {
            return JobEnd::Cancelled;
        };
        // Whatever happened, nothing may keep writing to the server's files.
        if !remove_install(&context, &cancel).await {
            return JobEnd::Cancelled;
        }
        let handed = hand_over(&context).await.map_err(String::from);
        if let Err(problem) = &handed {
            tracing::error!(server = %context.server, %problem, "could not clear up the install");
        }
        JobEnd::Installed(result.and(handed))
    })
}

/// How long to wait before Docker, or a hand-over, is tried again.
const RETRY: Duration = Duration::from_secs(2);

/// Removes the install container, and does not give up: it may run as root with nothing
/// watching it. False when cancelled.
async fn remove_install(context: &Context, cancel: &CancellationToken) -> bool {
    let mut told = false;
    loop {
        let removed = tokio::select! {
            () = cancel.cancelled() => return false,
            removed = context.engine.remove(context.server, Kind::Install) => removed,
        };
        let Err(problem) = removed else { return true };
        tracing::error!(server = %context.server, %problem, "could not remove the install");
        if !std::mem::replace(&mut told, true) {
            context
                .console
                .say("Waiting to remove the install's container")
                .await;
        }
        tokio::select! {
            () = cancel.cancelled() => return false,
            () = tokio::time::sleep(RETRY) => {}
        }
    }
}

/// Ends an install that nothing watches any more: by a daemon restart, or by the disk limit.
/// The server stays busy installing until the container is gone and the files are handed over.
pub fn clear_up(context: Context, problem: String) -> Job {
    spawn(|_, cancel| async move {
        let mut told = false;
        loop {
            if !remove_install(&context, &cancel).await {
                return JobEnd::Cancelled;
            }
            match hand_over(&context).await {
                Ok(()) => return JobEnd::Installed(Err(problem)),
                // The marker stays, so nothing starts on these files.
                Err(error) if error.for_good => {
                    return JobEnd::Installed(Err(format!("{problem}; {error}")));
                }
                Err(error) => {
                    tracing::error!(server = %context.server, %error, "could not clear up");
                    // It may never succeed, and only this says why the install stays.
                    if !std::mem::replace(&mut told, true) {
                        context
                            .console
                            .say(format!("Still clearing up: {error}"))
                            .await;
                    }
                }
            }
            tokio::select! {
                () = cancel.cancelled() => return JobEnd::Cancelled,
                () = tokio::time::sleep(RETRY) => {}
            }
        }
    })
}

async fn run_install(context: &Context, spec: &ServerSpec) -> Result<(), String> {
    let engine = &context.engine;
    let server = context.server;
    let install = spec.install.as_ref().ok_or("install is missing")?;
    engine.prepare().await?;
    engine.ensure_image(&install.image).await?;
    engine.remove(server, Kind::Run).await?;
    engine.remove(server, Kind::Install).await?;
    // Nothing else changes the files from here on, once what was under way is done. The
    // containers go first: what they keep changing could be what is waited for.
    context.files.idle_within(SETTLE).await?;
    hand_over(context).await?;
    let path = engine.server_dir(server);
    let script_path = engine.script_path(server);
    let marker = install.root.then(|| engine.hand_over_marker(server));
    let script = install.script.clone();
    let user = engine.settings.container_user;
    tokio::task::spawn_blocking(move || {
        use std::os::unix::fs::PermissionsExt;
        files::create_server_dir(&path, user)?;
        if let Some(parent) = script_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&script_path, script)?;
        // Read by the container's user through its own mount.
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o444))?;
        // Before the container, so that no way of ending leaves it forgotten.
        if let Some(marker) = marker {
            std::fs::File::create(&marker)?.sync_all()?;
            // The name too has to outlast a power cut.
            let directory = marker.parent().context("the marker has no directory")?;
            std::fs::File::open(directory)?.sync_all()?;
        }
        anyhow::Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("could not prepare the server's files: {e:#}"))?;
    let container = engine.create(server, Kind::Install, spec).await?;
    let oom_before = engine.oom_kills(server);
    let limit = spec.limits.unwrap_or_default().disk_bytes;
    engine
        .docker
        .start_container(&container, None::<StartContainerOptions>)
        .await
        .map_err(|e| format!("could not start the install: {e}"))?;
    // Asked at once, while there is still a process to tell where it writes.
    let written = match install.root {
        false => None,
        true => Some(match engine.written_to(&container).await {
            Ok(written) => written,
            // Once more: Docker may only have stumbled.
            Err(_) => engine.written_to(&container).await.map_err(unmeasured)?,
        }),
    };
    let ended = async {
        read_log(context, &container, ConsoleSource::Install, |_| {}).await;
        match engine.docker.wait_container(&container, None).next().await {
            Some(Ok(end)) => Ok(end.status_code),
            Some(Err(bollard::errors::Error::DockerContainerWaitError { code, .. })) => Ok(code),
            Some(Err(error)) => Err(format!("lost sight of the install: {error}")),
            None => Err("lost sight of the install".into()),
        }
    };
    let too_big = async {
        let Some(written) = &written else {
            return std::future::pending().await;
        };
        loop {
            tokio::time::sleep(ROOT_SCAN).await;
            if let Err(problem) = root_usage(context, &container, written, limit).await {
                return problem;
            }
        }
    };
    let mut ended = std::pin::pin!(ended);
    let code = tokio::select! {
        code = &mut ended => code?,
        problem = too_big => {
            engine.signal(&container, "SIGKILL").await;
            // Its last lines say what it was doing.
            let _ = ended.await;
            return Err(problem);
        }
    };
    // Also what was written since the last look.
    if let Some(written) = &written {
        root_usage(context, &container, written, limit).await?;
    }
    let out_of_memory = engine
        .docker
        .inspect_container(&container, None)
        .await
        .ok()
        .and_then(|c| c.state?.oom_killed)
        == Some(true)
        || engine.oom_kills(server) > oom_before;
    if out_of_memory {
        Err("The install ran out of memory".into())
    } else if code != 0 {
        Err(format!("The install script ended with exit code {code}"))
    } else {
        Ok(())
    }
}

/// Why the files are not handed over.
#[derive(Debug, thiserror::Error)]
#[error("{problem}")]
pub struct Unhanded {
    problem: String,
    /// Trying again would go through the whole tree only to fail the same way.
    for_good: bool,
}

impl From<String> for Unhanded {
    fn from(problem: String) -> Self {
        Self {
            problem,
            for_good: false,
        }
    }
}

impl From<std::io::Error> for Unhanded {
    fn from(error: std::io::Error) -> Self {
        Self {
            for_good: error.get_ref().is_some_and(|e| e.is::<tree::TooMany>()),
            problem: format!("could not give the server's files to its user: {error}"),
        }
    }
}

impl From<Unhanded> for String {
    fn from(error: Unhanded) -> Self {
        error.problem
    }
}

/// After an install that ran as root: gives the server's files to the container user and
/// takes setuid and setgid bits away. Does nothing when there is nothing to clear up.
pub async fn hand_over(context: &Context) -> Result<(), Unhanded> {
    let engine = &context.engine;
    let server = context.server;
    let marker = engine.hand_over_marker(server);
    if !marker.try_exists()? {
        return Ok(());
    }
    // Nothing may write while the files are gone through.
    engine.remove(server, Kind::Install).await?;
    let frozen = context.files.freeze();
    context.files.idle_within(SETTLE).await?;
    let path = engine.server_dir(server);
    let staging = engine.staging_dir(server);
    let user = engine.settings.container_user;
    let to = tree::HandOver {
        uid: user.uid,
        gid: user.gid,
        limit: context.files.limit(),
    };
    // A walk that is no longer waited for may still be going.
    context
        .files
        .in_turn(SETTLE, move || {
            let _frozen = frozen;
            // That one may have done it all.
            if !marker.try_exists()? {
                return Ok(());
            }
            let replaced = tree::hand_over(&path, &staging, to)?;
            if replaced > 0 {
                tracing::warn!(%server, replaced, "copied files that were linked from outside");
            }
            std::fs::remove_file(marker)
        })
        .await??;
    Ok(())
}

fn unmeasured(problem: String) -> String {
    format!("The install's disk use could not be measured, so it was stopped: {problem}")
}

/// How long after one measurement of an install as root the next begins.
const ROOT_SCAN: Duration = Duration::from_secs(2);
/// A measurement that takes longer has not measured.
const ROOT_SCAN_DEADLINE: Duration = Duration::from_secs(30);

/// Whether a file system is so full that an install has to stop, whatever its own count says:
/// files that are deleted but held open are in no count. Backups and restores stop there too.
pub fn short_of_space(free: u64, total: u64) -> bool {
    free < (total / 20).min(1 << 30)
}

/// An error once an install that runs as root passes the server's disk limit, which counts
/// what it writes anywhere.
async fn root_usage(
    context: &Context,
    container: &str,
    written: &Written,
    limit: u64,
) -> Result<(), String> {
    let measure = || async {
        tokio::time::timeout(
            ROOT_SCAN_DEADLINE,
            root_measure(context, container, written),
        )
        .await
        .unwrap_or_else(|_| {
            Err(format!(
                "measuring took more than {} seconds",
                ROOT_SCAN_DEADLINE.as_secs()
            ))
        })
    };
    let usage = match measure().await {
        Ok(usage) => usage,
        // Once more: Docker or a changing tree may only have stumbled.
        Err(_) => measure().await.map_err(unmeasured)?,
    };
    match over_limit(&Ok(usage), limit) {
        Some(text) => Err(format!(
            "The install was stopped. Counting the server's files and what the install wrote in \
             its container: {text}"
        )),
        None => Ok(()),
    }
}

async fn root_measure(
    context: &Context,
    container: &str,
    written: &Written,
) -> Result<tree::Usage, String> {
    let engine = &context.engine;
    let mut usage = tree::Usage {
        bytes: 0,
        entries: 0,
    };
    if written.upper.is_none() {
        (usage.bytes, usage.entries) = engine.layer_usage(container).await?;
    }
    let server = engine.server_dir(context.server);
    let upper = written.upper.clone();
    let kept = written.kept.clone();
    tokio::task::spawn_blocking(move || {
        for path in [Some(&server), upper.as_ref()].into_iter().flatten() {
            let told = |e: std::io::Error| format!("{}: {e}", path.display());
            let space = rustix::fs::statvfs(path.as_path()).map_err(|e| told(e.into()))?;
            let size = |blocks: u64| blocks.saturating_mul(space.f_frsize);
            if short_of_space(size(space.f_bavail), size(space.f_blocks)) {
                return Err("the node's disk is nearly full".to_owned());
            }
            let found = tree::measure(path)
                .map_err(told)?
                .ok_or_else(|| format!("{} is gone", path.display()))?;
            usage.bytes = usage.bytes.saturating_add(found.bytes);
            usage.entries = usage.entries.saturating_add(found.entries);
        }
        // What was removed and can still be put back takes its place too.
        let trash = files::trash_dir(&server);
        let trashed = tree::measure(&trash).map_err(|e| format!("{}: {e}", trash.display()))?;
        if let Some(trashed) = trashed {
            usage.bytes = usage.bytes.saturating_add(trashed.bytes);
            usage.entries = usage.entries.saturating_add(trashed.entries);
        }
        for path in kept {
            match std::fs::symlink_metadata(&path) {
                Ok(data) => usage.bytes = usage.bytes.saturating_add(data.blocks() * 512),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        Ok(usage)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Removes everything a server has on this machine.
pub fn remove(context: Context) -> Job {
    spawn(|_, _| async move {
        let engine = &context.engine;
        let server = context.server;
        let result = async {
            // An install that may still run as root is not left to a later delete.
            let marker = engine.hand_over_marker(server);
            while let Err(problem) = engine.remove(server, Kind::Install).await {
                if !matches!(marker.try_exists(), Ok(true)) {
                    return Err(problem);
                }
                tracing::error!(%server, %problem, "could not remove the install");
                tokio::time::sleep(RETRY).await;
            }
            engine.remove(server, Kind::Run).await?;
            // After the containers, which could keep a change from ending.
            context.files.idle_within(SETTLE).await?;
            engine.remove_slice(server).await;
            let path = engine.server_dir(server);
            let script = engine.script_path(server);
            let staging = engine.staging_dir(server);
            let exchange = Exchange::new(engine, server);
            let removal = move || {
                let gone = |result: std::io::Result<()>| match result {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                    _ => Ok(()),
                };
                exchange.clear()?;
                // Not the standard library's removal, which can need a descriptor per level
                // of a tree the game server made as deep as it liked.
                tree::remove(&path)?;
                tree::remove(&staging)?;
                tree::remove(&files::trash_dir(&path))?;
                gone(std::fs::remove_file(marker))?;
                gone(std::fs::remove_file(script))
            };
            // Not beside a hand-over that an install left behind.
            context
                .files
                .in_turn(SETTLE, removal)
                .await?
                .map_err(|e| format!("could not remove the server's files: {e}"))
        }
        .await;
        JobEnd::Removed(result)
    })
}

#[cfg(test)]
mod tests {
    use super::{Position, Unhanded};
    use crate::{console::Mark, tree};

    #[test]
    fn only_a_tree_with_too_much_in_it_is_not_tried_again() {
        let too_many = Unhanded::from(std::io::Error::other(tree::TooMany));
        assert!(too_many.for_good);
        assert!(
            too_many
                .problem
                .contains("more than 1000000 files and folders")
        );
        assert!(!Unhanded::from(std::io::Error::other("busy")).for_good);
        assert!(!Unhanded::from("Docker is not answering".to_owned()).for_good);
    }

    #[test]
    fn a_resumed_log_skips_exactly_what_was_read() {
        // Two entries of one time, as Docker writes the parts of a long line.
        let first = b"2026-01-01T00:00:00.000000005Z abc";
        let second = b"2026-01-01T00:00:00.000000005Z def";
        let mut fresh = Position::new(Mark::default(), 0);
        let at = fresh.unread(first).expect("new").at;
        let next = fresh.unread(second).expect("same time, still new");
        assert_eq!((next.bytes, next.before), (&b"def"[..], 3));

        let mark = Mark {
            at,
            used: 4,
            discarding: false,
        };
        let mut resumed = Position::new(mark, 0);
        assert!(resumed.unread(first).is_none());
        let rest = resumed.unread(second).expect("half read");
        assert_eq!((rest.bytes, rest.before), (&b"ef"[..], 4));
    }

    #[test]
    fn a_file_system_is_short_of_space_below_a_twentieth_or_a_gibibyte() {
        const GIB: u64 = 1 << 30;
        for (free, total, short) in [
            (0, 10 * GIB, true),
            (GIB / 2 - 1, 10 * GIB, true),
            (GIB / 2, 10 * GIB, false),
            (GIB - 1, 1000 * GIB, true),
            (GIB, 1000 * GIB, false),
        ] {
            assert_eq!(
                super::short_of_space(free, total),
                short,
                "{free} of {total}"
            );
        }
    }

    #[test]
    fn a_clock_set_back_loses_no_lines() {
        let read: &[u8] = b"2026-01-01T00:00:09Z read";
        let marked: &[u8] = b"2026-01-01T00:00:10Z marked";
        let after: &[u8] = b"2026-01-01T00:00:03Z after";
        let mark = Mark {
            at: super::stamped(marked).expect("stamp").0,
            used: 6,
            discarding: false,
        };
        let mut resumed = Position::new(mark, 1);
        assert!(resumed.unread(read).is_none());
        assert!(resumed.unread(marked).is_none());
        assert!(resumed.unread(after).is_some());
        // The marked entry was rotated away after it was looked for: only so many entries
        // are passed over.
        let mut rotated = Position::new(mark, 1);
        assert!(rotated.unread(after).is_none());
        assert!(rotated.unread(after).is_some());
    }
}
