//! The long work of one server: running a container, installing, and deleting. Each job
//! runs beside the server's task, which can cancel it at any point.

use std::{sync::Arc, time::Duration};

use bollard::{
    container::LogOutput,
    models::ContainerState,
    query_parameters::{AttachContainerOptionsBuilder, LogsOptionsBuilder, StartContainerOptions},
};
use futures_util::StreamExt;
use kurogane_proto::v1::{ConsoleSource, ServerSpec};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{io::AsyncWriteExt, sync::mpsc, task::JoinHandle, time::Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    console::{Checkpoint, Console, Mark, Pending, Rate, Splitter, now_ms},
    docker::{Engine, Kind, not_found},
    files,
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
}

type Events = mpsc::UnboundedSender<JobEvent>;

fn spawn<F>(run: impl FnOnce(Events, CancellationToken) -> F) -> Job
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
pub fn resume(context: Context, spec: ServerSpec, container: String, starting: bool) -> Job {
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
        let seen = match spec.ready_contains.as_deref().filter(|_| starting) {
            Some(wanted) => context
                .console
                .after(0, usize::MAX)
                .await
                .iter()
                .any(|line| {
                    line.source() == ConsoleSource::Server
                        && line.at_ms >= started_at_ms
                        && line.text.contains(wanted)
                }),
            None => false,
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
    write_config(context, spec).await?;
    let container = engine.create(server, Kind::Run, spec).await?;
    if cancel.is_cancelled() {
        return Ok(None);
    }
    // Input is attached before the start, so that nothing written at once is missed.
    let (_, input) = attach(context, &container).await?;
    engine
        .docker
        .start_container(&container, None::<StartContainerOptions>)
        .await
        .map_err(|e| format!("could not start the container: {e}"))?;
    let _ = events.send(JobEvent::Started {
        container: container.clone(),
        started_at_ms: now_ms(),
        input,
    });
    Ok(Some(container))
}

async fn write_config(context: &Context, spec: &ServerSpec) -> Result<(), String> {
    let path = context.engine.server_dir(context.server);
    let user = context.engine.settings.container_user;
    let configs = spec.config_files.clone();
    tokio::task::spawn_blocking(move || {
        let root = files::create_server_dir(&path, user)?;
        for file in configs {
            let set = file.set.into_iter().collect();
            files::set_properties(&root, &file.path, &set, user)?;
        }
        anyhow::Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("could not write the config files: {e:#}"))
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
    let mut ready = spec.ready_contains.filter(|_| starting);
    if starting && ready.is_none() {
        let _ = events.send(JobEvent::Ready);
    }
    loop {
        let read = read_log(&context, &container, ConsoleSource::Server, |line| {
            if ready.as_deref().is_some_and(|wanted| line.contains(wanted)) {
                ready = None;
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

/// Where one stream of the log is. Several entries can carry the same time.
struct Position {
    /// What had been read when this reading began.
    resume: Mark,
    at: i64,
    seen: usize,
}

impl Position {
    fn new(resume: Mark) -> Self {
        Self {
            resume,
            at: 0,
            seen: 0,
        }
    }

    /// Takes Docker's timestamp off a log entry and leaves out what was read before.
    fn unread<'a>(&mut self, message: &'a [u8]) -> Option<Entry<'a>> {
        let space = message.iter().position(|b| *b == b' ')?;
        let at = parse_nanos(std::str::from_utf8(&message[..space]).ok()?)?;
        let bytes = &message[space + 1..];
        if at != self.at {
            self.at = at;
            self.seen = 0;
        }
        let start = self.seen;
        self.seen += bytes.len();
        let skip = match at.cmp(&self.resume.at) {
            std::cmp::Ordering::Less => return None,
            std::cmp::Ordering::Equal => self.resume.used.saturating_sub(start).min(bytes.len()),
            std::cmp::Ordering::Greater => 0,
        };
        let bytes = &bytes[skip..];
        (!bytes.is_empty()).then_some(Entry {
            at,
            before: start + skip,
            bytes,
        })
    }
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
    let since = checkpoint.stdout.at.min(checkpoint.stderr.at) / 1_000_000_000;
    let options = LogsOptionsBuilder::default()
        .follow(true)
        .stdout(true)
        .stderr(true)
        .timestamps(true)
        .since(i32::try_from(since).unwrap_or(0))
        .build();
    let mut log = context.engine.docker.logs(container, Some(options));
    let mut splitters = [
        Splitter::new(checkpoint.stdout.discarding),
        Splitter::new(checkpoint.stderr.discarding),
    ];
    let mut positions = [
        Position::new(checkpoint.stdout),
        Position::new(checkpoint.stderr),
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
        let (stream, message) = match next {
            Some(Ok(LogOutput::StdErr { message })) => (1, message),
            Some(Ok(LogOutput::StdOut { message } | LogOutput::Console { message })) => {
                (0, message)
            }
            Some(Ok(LogOutput::StdIn { .. })) => continue,
            Some(Err(error)) => {
                tracing::warn!(server = %context.server, %error, "the log stream broke");
                break;
            }
            None => break,
        };
        let Some(entry) = positions[stream].unread(&message) else {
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
        // Whatever happened, nothing may keep writing to the server's files.
        let removed = context.engine.remove(context.server, Kind::Install).await;
        match outcome {
            None => JobEnd::Cancelled,
            Some(result) => JobEnd::Installed(result.and(removed)),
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
    let path = engine.server_dir(server);
    let script_path = engine.script_path(server);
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
        anyhow::Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("could not prepare the server's files: {e:#}"))?;
    let container = engine.create(server, Kind::Install, spec).await?;
    engine
        .docker
        .start_container(&container, None::<StartContainerOptions>)
        .await
        .map_err(|e| format!("could not start the install: {e}"))?;
    read_log(context, &container, ConsoleSource::Install, |_| {}).await;
    let mut ends = engine.docker.wait_container(&container, None);
    let code = match ends.next().await {
        Some(Ok(end)) => end.status_code,
        Some(Err(bollard::errors::Error::DockerContainerWaitError { code, .. })) => code,
        Some(Err(error)) => return Err(format!("lost sight of the install: {error}")),
        None => return Err("lost sight of the install".into()),
    };
    let out_of_memory = engine
        .docker
        .inspect_container(&container, None)
        .await
        .ok()
        .and_then(|c| c.state?.oom_killed)
        == Some(true);
    if out_of_memory {
        Err("The install ran out of memory".into())
    } else if code != 0 {
        Err(format!("The install script ended with exit code {code}"))
    } else {
        Ok(())
    }
}

/// Removes everything a server has on this machine.
pub fn remove(context: Context) -> Job {
    spawn(|_, _| async move {
        let engine = &context.engine;
        let server = context.server;
        let result = async {
            engine.remove(server, Kind::Install).await?;
            engine.remove(server, Kind::Run).await?;
            let path = engine.server_dir(server);
            let script = engine.script_path(server);
            tokio::task::spawn_blocking(move || {
                let gone = |result: std::io::Result<()>| match result {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                    _ => Ok(()),
                };
                // The standard library does not follow links while removing a tree.
                gone(std::fs::remove_dir_all(path))?;
                gone(std::fs::remove_file(script))
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("could not remove the server's files: {e}"))
        }
        .await;
        JobEnd::Removed(result)
    })
}

#[cfg(test)]
mod tests {
    use super::Position;
    use crate::console::Mark;

    #[test]
    fn a_resumed_log_skips_exactly_what_was_read() {
        // Two entries of one time, as Docker writes the parts of a long line.
        let first = b"2026-01-01T00:00:00.000000005Z abc";
        let second = b"2026-01-01T00:00:00.000000005Z def";
        let mut fresh = Position::new(Mark::default());
        let at = fresh.unread(first).expect("new").at;
        let next = fresh.unread(second).expect("same time, still new");
        assert_eq!((next.bytes, next.before), (&b"def"[..], 3));

        let mut resumed = Position::new(Mark {
            at,
            used: 4,
            discarding: false,
        });
        assert!(resumed.unread(first).is_none());
        let rest = resumed.unread(second).expect("half read");
        assert_eq!((rest.bytes, rest.before), (&b"ef"[..], 4));
        let mut later = Position::new(Mark {
            at: at + 1,
            used: 0,
            discarding: false,
        });
        assert!(later.unread(first).is_none());
    }
}
