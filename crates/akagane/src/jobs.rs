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
    docker::{Engine, Kind},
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
        match attach(&context, &container).await {
            Ok((started_at_ms, input)) => {
                // Fails only when the server's task has stopped listening.
                let _ = events.send(JobEvent::Started {
                    container: container.clone(),
                    started_at_ms,
                    input,
                });
                follow(context, spec, container, events, cancel, starting).await
            }
            Err(problem) => JobEnd::Failed(problem),
        }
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
        let state = match context
            .engine
            .docker
            .inspect_container(&container, None)
            .await
        {
            Ok(found) => found.state.unwrap_or_default(),
            Err(error) => {
                tracing::warn!(server = %context.server, %error, "lost sight of the container");
                ContainerState::default()
            }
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

fn parse_nanos(text: &str) -> Option<i64> {
    let at = OffsetDateTime::parse(text, &Rfc3339).ok()?;
    i64::try_from(at.unix_timestamp_nanos()).ok()
}

/// What is left to read of one log entry.
struct Entry<'a> {
    at: i64,
    skipped: usize,
    bytes: &'a [u8],
}

/// Takes Docker's timestamp off a log entry and leaves out what `mark` says was read.
fn unread<'a>(message: &'a [u8], mark: &Mark) -> Option<Entry<'a>> {
    let space = message.iter().position(|b| *b == b' ')?;
    let at = parse_nanos(std::str::from_utf8(&message[..space]).ok()?)?;
    let bytes = &message[space + 1..];
    let skipped = match at.cmp(&mark.at) {
        std::cmp::Ordering::Less => return None,
        std::cmp::Ordering::Equal => mark.used.min(bytes.len()),
        std::cmp::Ordering::Greater => 0,
    };
    let bytes = &bytes[skipped..];
    (!bytes.is_empty()).then_some(Entry { at, skipped, bytes })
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
        let mark = if stream == 0 {
            &mut checkpoint.stdout
        } else {
            &mut checkpoint.stderr
        };
        let Some(entry) = unread(&message, mark) else {
            continue;
        };
        let at_ms = entry.at / 1_000_000;
        let used = splitters[stream].push(entry.bytes, |line| {
            seen(&line);
            batch.push(Pending {
                source,
                at_ms,
                text: rate.allow().then_some(line),
            });
        });
        if let Some(used) = used {
            *mark = Mark {
                at: entry.at,
                used: entry.skipped + used,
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
    use super::unread;
    use crate::console::Mark;

    #[test]
    fn a_resumed_log_skips_exactly_what_was_read() {
        let entry = b"2026-01-01T00:00:00.000000005Z abc\ndef";
        let mut mark = Mark::default();
        let first = unread(entry, &mark).expect("new");
        assert_eq!(first.bytes, b"abc\ndef");
        mark.at = first.at;
        mark.used = 4;
        let again = unread(entry, &mark).expect("half read");
        assert_eq!((again.bytes, again.skipped), (&b"def"[..], 4));
        mark.used = 7;
        assert!(unread(entry, &mark).is_none());
        mark.at += 1;
        assert!(unread(entry, &mark).is_none());
    }
}
