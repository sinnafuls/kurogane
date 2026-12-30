//! The console socket. One task reads the browser and checks that it may still watch, one
//! writes to it, so that a browser that reads slowly holds up only itself.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
    time::Duration,
};

use axum::{
    extract::{
        Query, State,
        rejection::QueryRejection,
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code},
    },
    response::Response,
};
use futures_util::{SinkExt, StreamExt, stream::SplitSink};
use kurogane_core::{
    ErrorCode, Permission,
    account::ActivityArea,
    api::{SocketCommand, SocketMessage},
};
use kurogane_db::{
    audit::{self, Actor, Note},
    servers,
};
use kurogane_proto::v1::command::Action;
use serde::Deserialize;
use tokio::{
    sync::{broadcast, broadcast::error::RecvError, mpsc, oneshot},
    time::{Instant, MissedTickBehavior},
};
use uuid::Uuid;

use super::{Id, actions::refused, load_for, node_offline, status_of, still_may};
use crate::{
    AppState, Problem,
    auth::{Credential, CurrentUser},
    hub::ConsoleReader,
};

const MAX_MESSAGE_BYTES: usize = 8 * 1024;
/// A message is read up to this size before it is refused: a connection dropped with data
/// unread loses the close code. Anything larger is cut off as it stands.
const READ_LIMIT: usize = 2 * 1024 * 1024;
/// The most lines that the hub keeps, and so the most that a replay sends.
const REPLAY_LIMIT: usize = 1000;
const MAX_COMMAND_CHARS: usize = 1024;
const MAX_SOCKETS_PER_USER: usize = 20;
const LINES_PER_FRAME: usize = 200;
/// New lines are gathered for this long, so that a noisy server does not send a frame each.
const GATHER: Duration = Duration::from_millis(50);
/// With the time a check may take, this stays within the five seconds promised.
const CHECK_EVERY: Duration = Duration::from_secs(3);
const CHECK_TIMEOUT: Duration = Duration::from_millis(1500);
const PING_EVERY: Duration = Duration::from_secs(15);
/// A browser that has said nothing for this long, not even a pong, is gone.
const SILENCE: Duration = Duration::from_secs(45);
/// A frame that cannot be written in this time ends the socket.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// Commands a browser may send at once, and how fast that refills.
const COMMAND_BURST: f64 = 10.0;
const COMMANDS_PER_SECOND: f64 = 5.0;

static OPEN: LazyLock<Mutex<HashMap<Uuid, usize>>> = LazyLock::new(Mutex::default);

/// One of a user's open sockets, counted until dropped.
struct Slot(Uuid);

impl Slot {
    fn take(user_id: Uuid) -> Option<Self> {
        let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
        let count = open.entry(user_id).or_default();
        (*count < MAX_SOCKETS_PER_USER).then(|| {
            *count += 1;
            Self(user_id)
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = open.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                open.remove(&self.0);
            }
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Resume {
    after: Option<String>,
}

/// Follow a server's console, state, statistics and jobs over a WebSocket.
#[utoipa::path(
    get,
    path = "/servers/{id}/ws",
    tag = "servers",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("after" = Option<u64>, Query, description = "Resume after this line"),
    ),
    responses(
        (status = 101, description = "Switching to a WebSocket that carries `SocketMessage` and `SocketCommand`"),
        (status = 400, description = "A malformed query, as a problem document, or not a WebSocket request, as text", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "`origin_mismatch` or `forbidden`", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad `after`", body = Problem, content_type = "application/problem+json"),
        (status = 426, description = "The connection cannot be upgraded", body = String),
        (status = 429, description = "Too many open consoles", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn console_socket(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    query: Result<Query<Resume>, QueryRejection>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Problem> {
    load_for(&state, &current.caller, id, Permission::ConsoleRead).await?;
    let Query(resume) = query.map_err(|_| {
        Problem::new(
            ErrorCode::BadRequest,
            "The query is not in the expected format.",
        )
    })?;
    let after = resume
        .after
        .map(|after| after.parse::<u64>())
        .transpose()
        .map_err(|_| {
            Problem::validation(vec![kurogane_core::FieldError {
                field: "after".into(),
                message: "Use the number of a console line.".into(),
            }])
        })?;
    let slot = Slot::take(current.caller.id()).ok_or_else(|| {
        let mut problem = Problem::rate_limited(10);
        problem.detail = "You have too many consoles open. Close one.".into();
        problem
    })?;
    Ok(upgrade
        .max_message_size(READ_LIMIT)
        .max_frame_size(READ_LIMIT)
        .on_upgrade(async move |socket| {
            let watcher = Watcher {
                state,
                credential: current.credential,
                actor: current.actor,
                server_id: id,
            };
            watcher.run(socket, after).await;
            drop(slot);
        }))
}

#[derive(Clone)]
struct Watcher {
    state: AppState,
    credential: Credential,
    actor: Actor,
    server_id: Uuid,
}

/// Why the panel closes a socket.
#[derive(Clone, Copy)]
struct Close(u16, &'static str);

const NOT_UNDERSTOOD: Close = Close(close_code::POLICY, "message not understood");
const NO_ACCESS: Close = Close(close_code::POLICY, "access ended");
const RESTARTING: Close = Close(close_code::RESTART, "the panel is restarting");
const FAILED: Close = Close(close_code::ERROR, "the panel cannot check access");

impl Watcher {
    /// Whether the session or key still holds and still allows `permission`.
    async fn may(&self, permission: Permission) -> Result<bool, Problem> {
        match still_may(&self.state, self.credential, self.server_id, permission).await {
            Ok(()) => Ok(true),
            Err(problem)
                if matches!(
                    problem.code,
                    ErrorCode::Unauthenticated | ErrorCode::NotFound | ErrorCode::Forbidden
                ) =>
            {
                Ok(false)
            }
            Err(problem) => Err(problem),
        }
    }

    async fn run(self, socket: WebSocket, after: Option<u64>) {
        // Held until the socket is done, so that the panel waits for the close to be sent.
        let mut stopping = self.state.stopping.subscribe();
        // Subscribed before the state is read, so that no change is missed.
        let (Some(feed), Some(console)) = (
            self.state.hub.subscribe(self.server_id),
            self.state.hub.read_console(self.server_id, after),
        ) else {
            return;
        };
        let (sink, mut stream) = socket.split();
        let (replies, to_send) = mpsc::channel(16);
        let (close, closing) = oneshot::channel();
        let (commands, queued) = mpsc::channel(COMMAND_BURST as usize);
        let writer = Writer {
            watcher: self.clone(),
            sink,
            closing,
            state_sent: String::new(),
        };
        let mut writer = tokio::spawn(writer.run(feed, console, to_send));
        let commander = tokio::spawn(self.clone().send_commands(queued, replies.clone()));

        let mut check = tokio::time::interval_at(Instant::now() + CHECK_EVERY, CHECK_EVERY);
        check.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut heard = Instant::now();
        let mut allowance = COMMAND_BURST;
        let mut refilled = Instant::now();
        let why = loop {
            tokio::select! {
                () = async { let _ = stopping.wait_for(|stopping| *stopping).await; } => break Some(RESTARTING),
                _ = &mut writer => break None,
                _ = check.tick() => {
                    if heard.elapsed() > SILENCE {
                        break None;
                    }
                    match tokio::time::timeout(CHECK_TIMEOUT, self.may(Permission::ConsoleRead)).await {
                        Ok(Ok(true)) => {}
                        Ok(Ok(false)) => break Some(NO_ACCESS),
                        Ok(Err(_)) | Err(_) => break Some(FAILED),
                    }
                }
                received = stream.next() => {
                    heard = Instant::now();
                    let text = match received {
                        Some(Ok(Message::Text(text))) if text.len() <= MAX_MESSAGE_BYTES => text,
                        Some(Ok(Message::Text(_))) => break Some(NOT_UNDERSTOOD),
                        // Reading on after a close sends the answer to it.
                        Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Close(_))) => continue,
                        Some(Ok(Message::Binary(_))) => break Some(NOT_UNDERSTOOD),
                        None => break None,
                        // Too large, or not a WebSocket frame at all.
                        Some(Err(_)) => break Some(NOT_UNDERSTOOD),
                    };
                    let Ok(SocketCommand::Command { text }) = serde_json::from_str(&text) else {
                        break Some(NOT_UNDERSTOOD);
                    };
                    allowance = COMMAND_BURST
                        .min(allowance + refilled.elapsed().as_secs_f64() * COMMANDS_PER_SECOND);
                    refilled = Instant::now();
                    let refusal = if allowance < 1.0 {
                        Some(too_many())
                    } else {
                        allowance -= 1.0;
                        match check_command(&text) {
                            Some(detail) => Some((ErrorCode::ValidationFailed, detail.to_owned())),
                            None => commands.try_send(text).err().map(|_| too_many()),
                        }
                    };
                    if let Some((code, detail)) = refusal {
                        // A browser that does not read its errors loses them.
                        let _ = replies.try_send(SocketMessage::Error { code, detail });
                    }
                }
            }
        };
        commander.abort();
        if let Some(why) = why {
            // Fails only when the writer has ended already.
            let _ = close.send(why);
            let finished = async {
                let _ = (&mut writer).await;
                // Reading on lets the close arrive before the connection is dropped.
                let mut left = READ_LIMIT;
                while let Some(Ok(message)) = stream.next().await {
                    let Some(rest) = left.checked_sub(message.into_data().len()) else {
                        break;
                    };
                    left = rest;
                }
            };
            let _ = tokio::time::timeout(CLOSE_TIMEOUT * 2, finished).await;
        }
        writer.abort();
    }

    /// Passes commands to the node one at a time, in the order they came.
    async fn send_commands(
        self,
        mut queued: mpsc::Receiver<String>,
        replies: mpsc::Sender<SocketMessage>,
    ) {
        while let Some(text) = queued.recv().await {
            let problem = match self.may(Permission::ConsoleWrite).await {
                Ok(true) => {
                    let (state, id) = (&self.state, self.server_id);
                    run_command(state, id, &self.actor, text, None, None)
                        .await
                        .err()
                }
                Ok(false) => Some(super::forbidden()),
                Err(problem) => Some(problem),
            };
            if let Some(problem) = problem {
                let error = SocketMessage::Error {
                    code: problem.code,
                    detail: problem.detail,
                };
                if replies.send(error).await.is_err() {
                    break;
                }
            }
        }
    }
}

/// Records a command and passes it to the node. `schedule` and `extension` name what sends it.
pub(crate) async fn run_command(
    state: &AppState,
    server_id: Uuid,
    actor: &Actor,
    text: String,
    schedule: Option<&str>,
    extension: Option<&str>,
) -> Result<(), Problem> {
    let row = servers::find(&state.db, server_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    if !state.hub.is_online(row.node_id) {
        return Err(node_offline());
    }
    let area = Some(ActivityArea::Console);
    let mut note = Note::server(actor, "console.command", area, row.id, &row.name)
        .with("command", text.as_str());
    if let Some(schedule) = schedule {
        note = note.with("schedule", schedule);
    }
    if let Some(extension) = extension {
        note = note.with("extension", extension);
    }
    audit::add(&state.db, &note).await?;
    state
        .hub
        .command(server_id, Action::Input(text))
        .await
        .map_err(refused)
}

fn too_many() -> (ErrorCode, String) {
    (
        ErrorCode::RateLimited,
        "Too many commands. Wait a moment.".to_owned(),
    )
}

pub(crate) fn check_command(text: &str) -> Option<&'static str> {
    if text.is_empty() {
        Some("Enter a command.")
    } else if text.chars().count() > MAX_COMMAND_CHARS {
        Some("Use at most 1024 characters.")
    } else if text
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        Some("Use one line without control characters.")
    } else {
        None
    }
}

struct Writer {
    watcher: Watcher,
    sink: SplitSink<WebSocket, Message>,
    closing: oneshot::Receiver<Close>,
    /// The last `state` as sent, so that the same one is not sent twice.
    state_sent: String,
}

/// The socket is done: broken, or told to close.
struct Ended;

impl Writer {
    async fn run(
        mut self,
        feed: broadcast::Receiver<SocketMessage>,
        console: ConsoleReader,
        to_send: mpsc::Receiver<SocketMessage>,
    ) {
        // Ends only by an error.
        let _ = self.pump(feed, console, to_send).await;
    }

    async fn pump(
        &mut self,
        mut feed: broadcast::Receiver<SocketMessage>,
        mut console: ConsoleReader,
        mut to_send: mpsc::Receiver<SocketMessage>,
    ) -> Result<(), Ended> {
        self.current_state().await?;
        self.latest_job().await?;
        // The lines that are here come before anything live, which waits in the feed.
        let mut replayed = 0;
        while replayed < REPLAY_LIMIT {
            match self.send_lines(&mut console).await? {
                0 => break,
                lines => replayed += lines,
            }
        }
        // Set while there may be lines to send.
        let mut due = None;
        let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                why = &mut self.closing => return self.close(why.ok()).await,
                Some(message) = to_send.recv() => self.send(&message).await?,
                message = feed.recv() => match message {
                    Ok(message) => self.send(&message).await?,
                    // What was missed is replaced by how things are now.
                    Err(RecvError::Lagged(_)) => {
                        // Sent even if it reads as the last one did.
                        self.state_sent.clear();
                        self.current_state().await?;
                        self.latest_job().await?;
                    }
                    // The server has been deleted.
                    Err(RecvError::Closed) => return self.close(Some(NO_ACCESS)).await,
                },
                alive = console.changed(), if due.is_none() => {
                    if !alive {
                        // Lets the feed deliver its last messages and then close.
                        while let Ok(message) = feed.try_recv() {
                            self.send(&message).await?;
                        }
                        return self.close(Some(NO_ACCESS)).await;
                    }
                    due = Some(Instant::now() + GATHER);
                }
                () = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                    // One frame at a time, so that other messages get their turn.
                    // A chunk also ends before a gap in the numbering, so only an empty one
                    // means that there is nothing more.
                    due = match self.send_lines(&mut console).await? {
                        0 => None,
                        LINES_PER_FRAME => Some(Instant::now()),
                        _ => Some(Instant::now() + GATHER),
                    };
                }
                _ = ping.tick() => self.frame(Message::Ping(Vec::new().into())).await?,
            }
        }
    }

    /// Sends the next lines, and how many were lost before them. Returns how many it sent.
    async fn send_lines(&mut self, console: &mut ConsoleReader) -> Result<usize, Ended> {
        let hub = &self.watcher.state.hub;
        let chunk = hub.next_lines(console, LINES_PER_FRAME);
        let sent = chunk.lines.len();
        if chunk.skipped > 0 {
            let count = chunk.skipped;
            self.send(&SocketMessage::Skipped { count }).await?;
        }
        if sent > 0 {
            let lines = chunk.lines;
            self.send(&SocketMessage::Console { lines }).await?;
        }
        Ok(sent)
    }

    async fn current_state(&mut self) -> Result<(), Ended> {
        let state = &self.watcher.state;
        let Ok(Some(row)) = servers::find(&state.db, self.watcher.server_id).await else {
            return Ok(());
        };
        let status = status_of(state, &row);
        self.send(&SocketMessage::State(status)).await
    }

    async fn latest_job(&mut self) -> Result<(), Ended> {
        let db = &self.watcher.state.db.clone();
        if let Ok(Some(job)) = servers::latest_job(db, self.watcher.server_id).await {
            self.send(&SocketMessage::Job { job }).await?;
        }
        if let Ok(Some(mut change)) = kurogane_db::changes::recent(db, self.watcher.server_id).await
        {
            crate::installed::pack::name_blocked(&self.watcher.state, &mut change).await;
            self.send(&SocketMessage::Change { change }).await?;
        }
        Ok(())
    }

    async fn send(&mut self, message: &SocketMessage) -> Result<(), Ended> {
        let text = serde_json::to_string(message).map_err(|_| Ended)?;
        if matches!(message, SocketMessage::State(_)) {
            if text == self.state_sent {
                return Ok(());
            }
            self.state_sent.clone_from(&text);
        }
        self.frame(Message::Text(text.into())).await
    }

    /// Writes one frame, giving up when the browser is too slow or the socket has to close.
    async fn frame(&mut self, message: Message) -> Result<(), Ended> {
        let why = {
            let sent = tokio::time::timeout(SEND_TIMEOUT, self.sink.send(message));
            tokio::select! {
                sent = sent => return match sent {
                    Ok(Ok(())) => Ok(()),
                    _ => Err(Ended),
                },
                why = &mut self.closing => why.ok(),
            }
        };
        let _ = self.close(why).await;
        Err(Ended)
    }

    async fn close(&mut self, why: Option<Close>) -> Result<(), Ended> {
        if let Some(Close(code, reason)) = why {
            let frame = Message::Close(Some(CloseFrame {
                code,
                reason: reason.into(),
            }));
            // A browser that reads nothing does not get told.
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, self.sink.send(frame)).await;
        }
        Err(Ended)
    }
}
