//! What the panel knows about its nodes right now, in memory.
//!
//! The node gateway feeds it from each node's connection. The API sends commands through it
//! and reads live state from it. Nothing here touches the database: what is kept of the
//! readings is gathered here and taken away by `history`.
//!
//! A node may only speak about its own servers, so every server has to be registered with
//! [`Hub::add_server`]. Whatever a node says about any other server is dropped.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
    time::Duration,
};

use kurogane_core::{
    api::{ConsoleLine, ConsoleSource, NodeUsage, ServerStats, SocketMessage},
    extensions::PhraseSource,
};
use kurogane_db::history::Minute;
use kurogane_proto::v1::{
    self, CommandOutcome, CommandResult, ConsolePosition, FileJobStatus, FileResponse, Heartbeat,
    Hello, NodeMessage, OpenTransfer, PanelMessage, ServerStatus, backup_request, command::Action,
    file_request, node_message, open_transfer, panel_message,
};
use time::OffsetDateTime;
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    time::Instant,
};
use uuid::Uuid;

use crate::{extensions::phrases, gateway::daemons::Build};

/// A phrase counts once in this long for each server.
const TOLD_EVERY: Duration = Duration::from_secs(60);
/// Lines sent to a browser that has seen none yet.
const REPLAY_LINES: usize = 500;
/// Lines kept for each server.
const KEPT_LINES: usize = 1000;
const MAX_LINE_BYTES: usize = 4096;
/// A node that has been silent this long is offline.
const SILENCE: Duration = Duration::from_secs(30);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
/// What is done about a backup when a node does not answer is costly, so it gets longer.
const BACKUP_TIMEOUT: Duration = Duration::from_secs(30);
/// The node gives itself 10 seconds.
const HOST_KEY_TIMEOUT: Duration = Duration::from_secs(15);
/// The node gives itself 3 seconds. Less than an extension's run waits for nodes, so that a
/// node that says nothing is told apart.
const PORT_TIMEOUT: Duration = Duration::from_secs(4);
/// File requests that one node may have unanswered. The daemon calls itself busy not far
/// beyond this.
const FILE_REQUESTS: usize = 32;
/// The last millisecond of the year 9999, which RFC 3339 can still write.
const MAX_MILLIS: i64 = 253_402_300_799_999;

/// Something the panel has to act on or store. They arrive in order.
#[derive(Debug)]
pub enum NodeEvent {
    /// `hello.servers` and `hello.file_jobs` are only about servers that belong to the node.
    Connected {
        node_id: Uuid,
        connection: u64,
        hello: Hello,
    },
    /// An archive job moved on or ended. The server belongs to the node.
    FileJob {
        server_id: Uuid,
        status: FileJobStatus,
    },
    Status {
        node_id: Uuid,
        server_id: Uuid,
        status: ServerStatus,
    },
    /// Silent for too long, or revoked. Its servers are now in an unknown state.
    Offline { node_id: Uuid },
}

#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    #[error("the node is not connected")]
    NotConnected,
    /// The command may or may not have been carried out.
    #[error("the node did not answer in time")]
    NoAnswer,
    /// Only for file requests: the node has as many as it may.
    #[error("the node has too many requests to answer")]
    TooMany,
    #[error("the node refused: {detail}")]
    Refused {
        outcome: CommandOutcome,
        detail: String,
    },
}

/// One node's connection. When `messages` ends, the connection has to be closed.
pub struct Connection {
    pub node_id: Uuid,
    id: u64,
    pub messages: mpsc::Receiver<PanelMessage>,
    /// For the `Welcome`.
    pub consoles: Vec<ConsolePosition>,
}

/// One browser's place in a server's console.
pub struct ConsoleReader {
    server_id: Uuid,
    /// The last line seen, if any.
    seen: Option<u64>,
    changed: watch::Receiver<()>,
}

impl ConsoleReader {
    /// Waits for new lines. False once the server is gone.
    pub async fn changed(&mut self) -> bool {
        self.changed.changed().await.is_ok()
    }
}

#[derive(Debug, Default)]
pub struct ConsoleChunk {
    /// Lines that are lost to this reader, before `lines`.
    pub skipped: u64,
    pub lines: Vec<ConsoleLine>,
}

/// A line that began with a phrase of an extension.
pub(crate) struct Told {
    pub(crate) server_id: Uuid,
    pub(crate) extension: std::sync::Arc<str>,
    pub(crate) phrase: std::sync::Arc<str>,
    /// Without the time and level, and as the game wrote it: secrets are still in it.
    pub(crate) line: String,
    pub(crate) at: OffsetDateTime,
}

pub struct Hub {
    inner: Mutex<Inner>,
    events: mpsc::Sender<NodeEvent>,
    receiver: Mutex<Option<mpsc::Receiver<NodeEvent>>>,
    /// The panel's builds of the daemon, read once at start.
    builds: OnceLock<Vec<Build>>,
}

#[derive(Default)]
struct Inner {
    /// Phrases to look for in new lines, and where to tell of them. Absent without any.
    watch: Option<(phrases::Phrases, mpsc::Sender<Told>)>,
    /// When the panel started. A node repeats older lines, which have been told of or missed.
    since_ms: i64,
    nodes: HashMap<Uuid, Node>,
    servers: HashMap<Uuid, Server>,
    /// Servers that are being moved or copied in. Nothing that could change their files or start them is sent.
    moving: HashMap<Uuid, Moving>,
    /// Servers with an open change. Only the change may change their files.
    holds: HashMap<Uuid, Uuid>,
    connections: u64,
    /// Minutes of readings that are over and wait to be stored.
    finished: Vec<Minute>,
}

struct Moving {
    job_id: Uuid,
    /// The node whose word on the move's job is wanted now.
    watched: Option<(Uuid, watch::Sender<Option<FileJobStatus>>)>,
}

impl Moving {
    /// The first end that is heard stands.
    fn hear(&self, status: FileJobStatus) {
        if let Some((_, watched)) = &self.watched {
            watched.send_if_modified(|held| {
                let over = held.as_ref().is_some_and(|held| held.ended);
                if !over {
                    *held = Some(status);
                }
                !over
            });
        }
    }

    fn lost(&self, server_id: Uuid, why: &str) {
        self.hear(FileJobStatus {
            job_id: self.job_id.to_string(),
            server_id: server_id.to_string(),
            ended: true,
            error: why.into(),
            ..Default::default()
        });
    }

    fn waits_for(&self, node_id: Uuid) -> bool {
        self.watched
            .as_ref()
            .is_some_and(|(watched, _)| *watched == node_id)
    }

    fn is_about(&self, node_id: Uuid, status: &FileJobStatus) -> bool {
        self.waits_for(node_id) && Uuid::parse_str(&status.job_id) == Ok(self.job_id)
    }
}

struct Node {
    /// Absent after the connection broke, while the node still counts as online.
    link: Option<Link>,
    heard_at: Instant,
    usage: Option<NodeUsage>,
    /// SHA-256 of the daemon's program, as it said in `Hello`.
    build: Option<[u8; 32]>,
}

struct Link {
    id: u64,
    messages: mpsc::Sender<PanelMessage>,
    pending: HashMap<String, oneshot::Sender<CommandResult>>,
    files: HashMap<String, oneshot::Sender<FileResponse>>,
    host_keys: HashMap<String, oneshot::Sender<v1::HostKey>>,
    ports: HashMap<String, oneshot::Sender<v1::PortAnswer>>,
    /// Archive jobs begun on this connection, which its `Hello` could not list, and the
    /// server of each. A job stays until it is over.
    jobs: HashMap<Uuid, Uuid>,
}

struct Server {
    node_id: Uuid,
    lines: VecDeque<ConsoleLine>,
    changed: watch::Sender<()>,
    feed: broadcast::Sender<SocketMessage>,
    stats: Option<ServerStats>,
    /// Added to the line numbers of the node, which began anew when the server moved there.
    seq_base: u64,
    /// When the network counters were last read, and their sum.
    network: Option<(Instant, u64)>,
    /// When each phrase was last told of, by extension and phrase.
    told: HashMap<(std::sync::Arc<str>, std::sync::Arc<str>), Instant>,
    /// The readings of the minute that is under way.
    gathering: Option<Gathering>,
}

/// The sums and highest values of one minute.
#[derive(Clone, Copy)]
struct Gathering {
    at: OffsetDateTime,
    readings: i16,
    cpu: f64,
    cpu_max: f64,
    memory: i128,
    memory_max: i64,
    network: f64,
    disk: i128,
}

impl Gathering {
    fn new(at: OffsetDateTime) -> Self {
        Self {
            at,
            readings: 0,
            cpu: 0.0,
            cpu_max: 0.0,
            memory: 0,
            memory_max: 0,
            network: 0.0,
            disk: 0,
        }
    }

    fn add(&mut self, stats: &ServerStats) {
        // A node sends six a minute. One that floods is not heard beyond this, which also keeps
        // the count of an hour within its column.
        if self.readings == 500 {
            return;
        }
        self.readings += 1;
        self.cpu += stats.cpu_percent;
        self.cpu_max = self.cpu_max.max(stats.cpu_percent);
        self.memory += i128::from(stats.memory_bytes);
        self.memory_max = self.memory_max.max(stats.memory_bytes);
        self.network += stats.network_bytes_per_second;
        self.disk += i128::from(stats.disk_bytes);
    }

    fn finish(self, server_id: Uuid) -> Minute {
        let count = f64::from(self.readings);
        let whole =
            |sum: i128| i64::try_from(sum / i128::from(self.readings.max(1))).unwrap_or(i64::MAX);
        Minute {
            server_id,
            at: self.at,
            readings: self.readings,
            cpu: (self.cpu / count) as f32,
            cpu_max: self.cpu_max as f32,
            memory: whole(self.memory),
            memory_max: self.memory_max,
            network: (self.network / count) as f32,
            disk: whole(self.disk),
        }
    }
}

/// When the minute of `at` began.
pub(crate) fn minute_of(at: OffsetDateTime) -> OffsetDateTime {
    at - time::Duration::seconds(at.unix_timestamp().rem_euclid(60))
        - time::Duration::nanoseconds(i64::from(at.nanosecond()))
}

impl Default for Hub {
    fn default() -> Self {
        let (events, receiver) = mpsc::channel(1024);
        // shortcut: old lines are known by the node's clock; upgrade when nodes' clocks can be
        // off: one ahead repeats its newest lines after a restart, one behind is not heard for
        // as long as it is behind.
        let since_ms = (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64;
        Self {
            inner: Mutex::new(Inner {
                since_ms,
                ..Inner::default()
            }),
            events,
            receiver: Mutex::new(Some(receiver)),
            builds: OnceLock::new(),
        }
    }
}

impl Hub {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The events, for the one task that handles them. It must keep reading, because nodes
    /// wait when the queue is full. `None` after the first call.
    pub fn take_events(&self) -> Option<mpsc::Receiver<NodeEvent>> {
        self.receiver
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    // For the gateway.

    /// Registers a connection whose certificate and version were checked. An older
    /// connection of the same node ends.
    pub async fn connect(&self, node_id: Uuid, mut hello: Hello) -> Connection {
        let (sender, messages) = mpsc::channel(256);
        let (id, consoles) = {
            let mut inner = self.inner();
            inner.connections += 1;
            let id = inner.connections;
            inner.nodes.insert(
                node_id,
                Node {
                    link: Some(Link {
                        id,
                        messages: sender,
                        pending: HashMap::new(),
                        files: HashMap::new(),
                        host_keys: HashMap::new(),
                        ports: HashMap::new(),
                        jobs: HashMap::new(),
                    }),
                    heard_at: Instant::now(),
                    usage: None,
                    build: hello.build_sha256.as_slice().try_into().ok(),
                },
            );
            hello
                .servers
                .retain(|status| inner.owned(node_id, &status.server_id).is_some());
            // What the node does not list any more was cut short.
            for (server_id, moving) in &inner.moving {
                if !moving.waits_for(node_id) {
                    continue;
                }
                let listed = hello.file_jobs.iter().find(|status| {
                    Uuid::parse_str(&status.server_id) == Ok(*server_id)
                        && moving.is_about(node_id, status)
                });
                match listed {
                    Some(status) => moving.hear(status.clone()),
                    None => moving.lost(*server_id, "The node stopped before the job was done."),
                }
            }
            hello
                .file_jobs
                .retain(|job| inner.owned(node_id, &job.server_id).is_some());
            let consoles = inner
                .servers
                .iter()
                .filter(|(_, server)| server.node_id == node_id)
                .filter_map(|(server_id, server)| {
                    Some(ConsolePosition {
                        server_id: server_id.to_string(),
                        last_seq: server.lines.back()?.seq.saturating_sub(server.seq_base),
                    })
                })
                .collect();
            (id, consoles)
        };
        self.emit(NodeEvent::Connected {
            node_id,
            connection: id,
            hello,
        })
        .await;
        Connection {
            node_id,
            id,
            messages,
            consoles,
        }
    }

    /// Takes in one message. Ignored when the connection has been replaced or revoked.
    pub async fn received(&self, connection: &Connection, message: NodeMessage) {
        let node_id = connection.node_id;
        let event = {
            let mut inner = self.inner();
            let Some(node) = inner.nodes.get_mut(&node_id) else {
                return;
            };
            let Some(link) = node.link.as_mut().filter(|link| link.id == connection.id) else {
                return;
            };
            node.heard_at = Instant::now();
            match message.message {
                Some(node_message::Message::Heartbeat(beat)) => {
                    inner.heartbeat(node_id, beat);
                    None
                }
                Some(node_message::Message::Result(result)) => {
                    if let Some(waiting) = link.pending.remove(&result.command_id) {
                        // The caller may have given up already.
                        let _ = waiting.send(result);
                    }
                    None
                }
                Some(node_message::Message::Console(batch)) => {
                    match inner.owned(node_id, &batch.server_id) {
                        Some(server_id) => inner.append(server_id, batch.lines),
                        None => log_foreign(node_id, &batch.server_id),
                    }
                    None
                }
                Some(node_message::Message::Status(status)) => {
                    let owned = inner.owned(node_id, &status.server_id);
                    if owned.is_none() {
                        log_foreign(node_id, &status.server_id);
                    }
                    owned.map(|server_id| NodeEvent::Status {
                        node_id,
                        server_id,
                        status,
                    })
                }
                Some(node_message::Message::File(response)) => {
                    if let Some(waiting) = link.files.remove(&response.request_id) {
                        let _ = waiting.send(response);
                    }
                    None
                }
                Some(node_message::Message::HostKey(key)) => {
                    if let Some(waiting) = link.host_keys.remove(&key.request_id) {
                        let _ = waiting.send(key);
                    }
                    None
                }
                Some(node_message::Message::Port(answer)) => {
                    if let Some(waiting) = link.ports.remove(&answer.request_id) {
                        let _ = waiting.send(answer);
                    }
                    None
                }
                Some(node_message::Message::FileJob(status))
                    if Uuid::parse_str(&status.server_id).is_ok_and(|server_id| {
                        inner
                            .moving
                            .get(&server_id)
                            .is_some_and(|moving| moving.is_about(node_id, &status))
                    }) =>
                {
                    if let Ok(server_id) = Uuid::parse_str(&status.server_id) {
                        inner.moving[&server_id].hear(status);
                    }
                    None
                }
                Some(node_message::Message::FileJob(status)) => {
                    let owned = inner.owned(node_id, &status.server_id);
                    if owned.is_none() {
                        log_foreign(node_id, &status.server_id);
                    }
                    owned.map(|server_id| NodeEvent::FileJob { server_id, status })
                }
                // A second Hello means nothing, and newer daemons may send what we do not know.
                Some(_) | None => None,
            }
        };
        if let Some(event) = event {
            self.emit(event).await;
        }
    }

    /// The connection broke. The node stays online until it has been silent for too long, so
    /// that a restarting daemon does not make its servers flicker.
    pub fn closed(&self, connection: &Connection) {
        if let Some(node) = self.inner().nodes.get_mut(&connection.node_id) {
            node.link.take_if(|link| link.id == connection.id);
        }
    }

    /// Ends the node's connection at once, as when its certificate is revoked.
    pub async fn disconnect(&self, node_id: Uuid) {
        if self.inner().forget_node(node_id) {
            self.emit(NodeEvent::Offline { node_id }).await;
        }
    }

    /// Marks silent nodes as offline. Runs for as long as the panel does.
    pub async fn watch_for_silence(&self) {
        let mut every = tokio::time::interval(Duration::from_secs(1));
        loop {
            every.tick().await;
            let now = Instant::now();
            let silent: Vec<Uuid> = {
                let mut inner = self.inner();
                let silent: Vec<_> = inner
                    .nodes
                    .iter()
                    .filter(|(_, node)| now.duration_since(node.heard_at) >= SILENCE)
                    .map(|(id, _)| *id)
                    .collect();
                for node_id in &silent {
                    inner.forget_node(*node_id);
                }
                silent
            };
            for node_id in silent {
                self.emit(NodeEvent::Offline { node_id }).await;
            }
        }
    }

    // For the API.

    /// Lets `node_id` speak about this server. Call it for every stored server at start, and
    /// for a new one before its node hears of it.
    pub fn add_server(&self, server_id: Uuid, node_id: Uuid) {
        self.add_placed(server_id, node_id, 0);
    }

    /// As [`Hub::add_server`], for one that may have been moved: `seq_base` is added to the line
    /// numbers of its node.
    pub(crate) fn add_placed(&self, server_id: Uuid, node_id: Uuid, seq_base: u64) {
        self.inner()
            .servers
            .entry(server_id)
            .or_insert_with(|| Server {
                node_id,
                lines: VecDeque::new(),
                changed: watch::Sender::new(()),
                feed: broadcast::Sender::new(64),
                stats: None,
                seq_base,
                network: None,
                gathering: None,
                told: HashMap::new(),
            });
    }

    /// Looks for these phrases in the lines that arrive from now on, or for none.
    pub(crate) fn watch_consoles(&self, watch: Option<(phrases::Phrases, mpsc::Sender<Told>)>) {
        self.inner().watch = watch;
    }

    /// Forgets a deleted server. Its feeds and console readers end.
    pub fn remove_server(&self, server_id: Uuid) {
        self.jobs_over(server_id);
        self.inner().servers.remove(&server_id);
    }

    #[must_use]
    pub fn is_online(&self, node_id: Uuid) -> bool {
        self.inner().nodes.contains_key(&node_id)
    }

    /// Whether the node of this server is connected.
    #[must_use]
    pub fn reaches(&self, server_id: Uuid) -> bool {
        self.inner().link_of(server_id).is_some()
    }

    #[must_use]
    pub fn usage(&self, node_id: Uuid) -> Option<NodeUsage> {
        self.inner().nodes.get(&node_id)?.usage.clone()
    }

    #[must_use]
    pub fn stats(&self, server_id: Uuid) -> Option<ServerStats> {
        self.inner().servers.get(&server_id)?.stats.clone()
    }

    /// Takes the minutes of readings that are over at `now`, to store them.
    pub(crate) fn take_minutes(&self, now: OffsetDateTime) -> Vec<Minute> {
        let current = minute_of(now);
        let mut inner = self.inner();
        let mut minutes = std::mem::take(&mut inner.finished);
        for (server_id, server) in &mut inner.servers {
            if let Some(gathering) = server.gathering.take_if(|g| g.at < current) {
                minutes.push(gathering.finish(*server_id));
            }
        }
        minutes
    }

    /// SHA-256 of the daemon that a connected node runs. `None` when the node is not
    /// connected, or does not say which build it is.
    #[must_use]
    pub fn node_build(&self, node_id: Uuid) -> Option<[u8; 32]> {
        self.inner().nodes.get(&node_id)?.build
    }

    /// SHA-256 of the panel's daemon for a processor, such as `x86_64`. `None` when the panel
    /// has no build for it.
    #[must_use]
    pub fn panel_build(&self, arch: &str) -> Option<[u8; 32]> {
        Some(self.daemon(arch)?.sha256)
    }

    /// Once, at start.
    pub(crate) fn set_daemons(&self, builds: Vec<Build>) {
        // A second list would be another panel's.
        let _ = self.builds.set(builds);
    }

    pub(crate) fn daemon(&self, arch: &str) -> Option<&Build> {
        self.builds.get()?.iter().find(|build| build.arch == arch)
    }

    /// Sends a command to the server's node and waits until the node has accepted it.
    pub async fn command(&self, server_id: Uuid, action: Action) -> Result<(), CommandError> {
        self.command_to(None, server_id, action).await
    }

    /// As [`Hub::command`], to a named node: the server need not be on it. Only for moves.
    pub(crate) async fn command_on(
        &self,
        node_id: Uuid,
        server_id: Uuid,
        action: Action,
    ) -> Result<(), CommandError> {
        self.command_to(Some(node_id), server_id, action).await
    }

    async fn command_to(
        &self,
        node_id: Option<Uuid>,
        server_id: Uuid,
        action: Action,
    ) -> Result<(), CommandError> {
        let id = Uuid::now_v7().to_string();
        let (sender, answer) = oneshot::channel();
        {
            let mut inner = self.inner();
            let starts = matches!(&action, Action::Power(power) if matches!(
                v1::PowerAction::try_from(*power),
                Ok(v1::PowerAction::Start | v1::PowerAction::Restart)
            )) || matches!(action, Action::Install(_));
            if node_id.is_none() && starts {
                inner.not_moving(server_id)?;
            }
            let link = match node_id {
                Some(node_id) => inner.nodes.get_mut(&node_id).and_then(|n| n.link.as_mut()),
                None => inner.link_of(server_id),
            }
            .ok_or(CommandError::NotConnected)?;
            link.pending.retain(|_, waiting| !waiting.is_closed());
            // Sent before the first await, which `supervisor::wish` relies on to order a kill, and
            // under the lock, so commands arrive in the order they were given.
            link.send(panel_message::Message::Command(v1::Command {
                id: id.clone(),
                server_id: server_id.to_string(),
                action: Some(action),
            }))?;
            link.pending.insert(id, sender);
        }
        let result = tokio::time::timeout(COMMAND_TIMEOUT, answer)
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(CommandError::NoAnswer)?;
        match result.outcome() {
            CommandOutcome::Accepted => Ok(()),
            outcome => Err(CommandError::Refused {
                outcome,
                detail: result.detail,
            }),
        }
    }

    /// Asks the server's node about its files and waits for the answer.
    pub async fn file(
        &self,
        server_id: Uuid,
        operation: file_request::Operation,
    ) -> Result<FileResponse, CommandError> {
        self.file_on(server_id, None, Uuid::now_v7(), operation)
            .await
    }

    /// As [`Hub::file`], with a given ID, and only over `connection` when one is named.
    pub async fn file_on(
        &self,
        server_id: Uuid,
        connection: Option<u64>,
        id: Uuid,
        operation: file_request::Operation,
    ) -> Result<FileResponse, CommandError> {
        let answer = {
            let mut inner = self.inner();
            if !matches!(operation, file_request::Operation::List(_)) {
                inner.not_moving(server_id)?;
            }
            if !matches!(
                operation,
                file_request::Operation::List(_)
                    | file_request::Operation::Read(_)
                    | file_request::Operation::Hash(_)
                    | file_request::Operation::Measure(_)
                    | file_request::Operation::ListTrash(_)
            ) {
                inner.not_held(server_id)?;
            }
            inner
                .link_of(server_id)
                .filter(|link| connection.is_none_or(|wanted| link.id == wanted))
                .ok_or(CommandError::NotConnected)?
                .ask(
                    id,
                    panel_message::Message::File(v1::FileRequest {
                        id: id.to_string(),
                        server_id: server_id.to_string(),
                        operation: Some(operation),
                    }),
                )?
        };
        answered(COMMAND_TIMEOUT, answer).await
    }

    /// Asks a node about a backup, also of a server that is gone, and only over `connection`
    /// when one is named.
    pub async fn backup(
        &self,
        node_id: Uuid,
        connection: Option<u64>,
        id: Uuid,
        server_id: Uuid,
        operation: backup_request::Operation,
    ) -> Result<FileResponse, CommandError> {
        let answer = self
            .inner()
            .nodes
            .get_mut(&node_id)
            .and_then(|node| node.link.as_mut())
            .filter(|link| connection.is_none_or(|wanted| link.id == wanted))
            .ok_or(CommandError::NotConnected)?
            .ask(
                id,
                panel_message::Message::Backup(v1::BackupRequest {
                    id: id.to_string(),
                    server_id: server_id.to_string(),
                    operation: Some(operation),
                }),
            )?;
        answered(BACKUP_TIMEOUT, answer).await
    }

    /// Asks a node which host key an SFTP server has. None means it did not answer.
    pub async fn host_key(
        &self,
        node_id: Uuid,
        host: String,
        port: u16,
        private_allowed: bool,
    ) -> Result<v1::HostKey, CommandError> {
        let id = Uuid::now_v7().to_string();
        let (sender, answer) = oneshot::channel();
        {
            let mut inner = self.inner();
            let link = inner
                .nodes
                .get_mut(&node_id)
                .and_then(|node| node.link.as_mut())
                .ok_or(CommandError::NotConnected)?;
            link.host_keys.retain(|_, waiting| !waiting.is_closed());
            if link.host_keys.len() >= FILE_REQUESTS {
                return Err(CommandError::TooMany);
            }
            link.send(panel_message::Message::HostKey(v1::HostKeyRequest {
                id: id.clone(),
                host,
                port: u32::from(port),
                private_allowed,
            }))?;
            link.host_keys.insert(id, sender);
        }
        tokio::time::timeout(HOST_KEY_TIMEOUT, answer)
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(CommandError::NoAnswer)
    }

    /// Asks the server's node something of the game at one of the server's ports. `NoAnswer`
    /// also for a node whose daemon does not know the question.
    pub async fn port(
        &self,
        server_id: Uuid,
        port: u16,
        ask: v1::port_request::Ask,
    ) -> Result<v1::PortAnswer, CommandError> {
        let id = Uuid::now_v7().to_string();
        let (sender, answer) = oneshot::channel();
        {
            let mut inner = self.inner();
            let link = inner.link_of(server_id).ok_or(CommandError::NotConnected)?;
            link.ports.retain(|_, waiting| !waiting.is_closed());
            if link.ports.len() >= FILE_REQUESTS {
                return Err(CommandError::TooMany);
            }
            link.send(panel_message::Message::Port(v1::PortRequest {
                id: id.clone(),
                server_id: server_id.to_string(),
                port: port.into(),
                ask: Some(ask),
            }))?;
            link.ports.insert(id, sender);
        }
        tokio::time::timeout(PORT_TIMEOUT, answer)
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(CommandError::NoAnswer)
    }

    /// Notes that an archive job is about to begin on the server's connection, and says which
    /// that is. Call it before the job is stored, so that the connection's own `Hello`, which
    /// cannot list the job, does not end it.
    pub fn begin_job(&self, server_id: Uuid, job_id: Uuid) -> Option<u64> {
        let mut inner = self.inner();
        let link = inner.link_of(server_id)?;
        link.jobs.insert(job_id, server_id);
        Some(link.id)
    }

    /// Whether a job that the `Hello` of `connection` did not list was cut short: that is
    /// still the node's connection, and the job was not begun on it.
    #[must_use]
    pub fn cut_short(&self, node_id: Uuid, connection: u64, job_id: Uuid) -> bool {
        self.inner()
            .nodes
            .get(&node_id)
            .and_then(|node| node.link.as_ref())
            .is_some_and(|link| link.id == connection && !link.jobs.contains_key(&job_id))
    }

    /// How many archive jobs the node's connection remembers.
    #[cfg(test)]
    pub(crate) fn jobs_begun(&self, node_id: Uuid) -> usize {
        self.inner()
            .nodes
            .get(&node_id)
            .and_then(|node| node.link.as_ref())
            .map_or(0, |link| link.jobs.len())
    }

    /// Forgets a job that [`Hub::begin_job`] noted. Call it only once the job is stored as
    /// ended, or was never stored, so that no `Hello` can find it open and unnoted.
    pub fn job_over(&self, server_id: Uuid, job_id: Uuid) {
        if let Some(link) = self.inner().link_of(server_id) {
            link.jobs.remove(&job_id);
        }
    }

    /// Forgets every job of a server whose archive jobs are all over.
    pub fn jobs_over(&self, server_id: Uuid) {
        if let Some(link) = self.inner().link_of(server_id) {
            link.jobs.retain(|_, server| *server != server_id);
        }
    }

    /// Asks the server's node to open a transfer.
    pub fn open_transfer(&self, transfer: OpenTransfer) -> Result<(), CommandError> {
        let server_id =
            Uuid::parse_str(&transfer.server_id).map_err(|_| CommandError::NotConnected)?;
        let mut inner = self.inner();
        if matches!(
            transfer.direction,
            Some(open_transfer::Direction::Upload(_))
        ) {
            inner.not_moving(server_id)?;
            inner.not_held(server_id)?;
        }
        inner
            .link_of(server_id)
            .ok_or(CommandError::NotConnected)?
            .send(panel_message::Message::Transfer(transfer))
    }

    // For changes.

    /// From now on nobody but the change may change the server's files.
    pub(crate) fn hold(&self, server_id: Uuid, change: Uuid) {
        self.inner().holds.insert(server_id, change);
    }

    pub(crate) fn release(&self, server_id: Uuid, change: Uuid) {
        let mut inner = self.inner();
        if inner.holds.get(&server_id) == Some(&change) {
            inner.holds.remove(&server_id);
        }
    }

    /// As [`Hub::file_on`], for the change that holds the server.
    pub(crate) async fn file_of_change(
        &self,
        server_id: Uuid,
        change: Uuid,
        id: Uuid,
        operation: file_request::Operation,
    ) -> Result<FileResponse, CommandError> {
        let answer = {
            let mut inner = self.inner();
            inner.held_by(server_id, change)?;
            inner
                .link_of(server_id)
                .ok_or(CommandError::NotConnected)?
                .ask(
                    id,
                    panel_message::Message::File(v1::FileRequest {
                        id: id.to_string(),
                        server_id: server_id.to_string(),
                        operation: Some(operation),
                    }),
                )?
        };
        answered(COMMAND_TIMEOUT, answer).await
    }

    /// As [`Hub::open_transfer`], for the change that holds the server.
    pub(crate) fn transfer_of_change(
        &self,
        change: Uuid,
        transfer: OpenTransfer,
    ) -> Result<(), CommandError> {
        let server_id =
            Uuid::parse_str(&transfer.server_id).map_err(|_| CommandError::NotConnected)?;
        let mut inner = self.inner();
        inner.held_by(server_id, change)?;
        inner
            .link_of(server_id)
            .ok_or(CommandError::NotConnected)?
            .send(panel_message::Message::Transfer(transfer))
    }

    // For moves.

    /// From now on nothing is sent that could change the server's files or start it. Whatever
    /// was sent before is ahead of what the move sends. Replaces the seal of a move that was
    /// cancelled and has not let go yet.
    pub(crate) fn seal(&self, server_id: Uuid, job_id: Uuid) {
        let moving = Moving {
            job_id,
            watched: None,
        };
        self.inner().moving.insert(server_id, moving);
    }

    pub(crate) fn unseal(&self, server_id: Uuid, job_id: Uuid) {
        let mut inner = self.inner();
        if inner
            .moving
            .get(&server_id)
            .is_some_and(|moving| moving.job_id == job_id)
        {
            inner.moving.remove(&server_id);
        }
    }

    /// Calls `send` with whether the server is being moved or changed, so that neither can
    /// begin between the look and what `send` queues. It must not block.
    pub(crate) fn unless_moving(&self, server_id: Uuid, send: impl FnOnce(bool)) {
        let inner = self.inner();
        send(inner.moving.contains_key(&server_id) || inner.holds.contains_key(&server_id));
    }

    /// Listens to one node about the job of the server's move, and names its connection, to
    /// send the request on. A lost connection ends the job.
    pub(crate) fn watch_move(
        &self,
        server_id: Uuid,
        node_id: Uuid,
    ) -> Option<(u64, watch::Receiver<Option<FileJobStatus>>)> {
        let mut inner = self.inner();
        let connection = inner.nodes.get(&node_id)?.link.as_ref()?.id;
        let (sender, receiver) = watch::channel(None);
        inner.moving.get_mut(&server_id)?.watched = Some((node_id, sender));
        Some((connection, receiver))
    }

    /// As [`Hub::open_transfer`], to a named node. Only for moves.
    pub(crate) fn open_transfer_on(
        &self,
        node_id: Uuid,
        transfer: OpenTransfer,
    ) -> Result<(), CommandError> {
        self.inner()
            .nodes
            .get_mut(&node_id)
            .and_then(|node| node.link.as_mut())
            .ok_or(CommandError::NotConnected)?
            .send(panel_message::Message::Transfer(transfer))
    }

    /// The number of the last console line, from which the lines of another node would go on.
    pub(crate) fn console_end(&self, server_id: Uuid) -> i64 {
        let end = self.inner().servers.get(&server_id).map_or(0, Server::end);
        i64::try_from(end).unwrap_or(i64::MAX)
    }

    /// The server is on another node now. Its console goes on where it was: the answer is the
    /// number from which it does, or nothing when the server was there already.
    pub(crate) fn set_node(&self, server_id: Uuid, node_id: Uuid) -> Option<i64> {
        let mut inner = self.inner();
        let server = inner.servers.get_mut(&server_id)?;
        if server.node_id == node_id {
            return None;
        }
        server.node_id = node_id;
        server.seq_base = server.end();
        server.stats = None;
        server.network = None;
        Some(i64::try_from(server.seq_base).unwrap_or(i64::MAX))
    }

    /// Everything about a server but its console. A reader that falls behind has to read the
    /// current state again.
    #[must_use]
    pub fn subscribe(&self, server_id: Uuid) -> Option<broadcast::Receiver<SocketMessage>> {
        Some(self.inner().servers.get(&server_id)?.feed.subscribe())
    }

    /// Tells the browsers that watch a server.
    pub fn publish(&self, server_id: Uuid, message: SocketMessage) {
        if let Some(server) = self.inner().servers.get(&server_id) {
            // Fails only when nobody is watching.
            let _ = server.feed.send(message);
        }
    }

    /// Starts reading a console after line `after`, or else at the most recent lines.
    #[must_use]
    pub fn read_console(&self, server_id: Uuid, after: Option<u64>) -> Option<ConsoleReader> {
        let inner = self.inner();
        let server = inner.servers.get(&server_id)?;
        let recent = server.lines.len().saturating_sub(REPLAY_LINES);
        let mut changed = server.changed.subscribe();
        // The lines already here count as a change.
        changed.mark_changed();
        Some(ConsoleReader {
            server_id,
            seen: after.or_else(|| Some(server.lines.get(recent)?.seq.saturating_sub(1))),
            changed,
        })
    }

    /// The latest lines that are kept of a console, at most `max`.
    #[must_use]
    pub fn recent_lines(&self, server_id: Uuid, max: usize) -> Vec<ConsoleLine> {
        let inner = self.inner();
        inner
            .servers
            .get(&server_id)
            .map_or_else(Vec::new, |server| {
                let from = server.lines.len().saturating_sub(max);
                server.lines.range(from..).cloned().collect()
            })
    }

    /// The next lines, at most `max` and without a gap between them. Empty when the reader
    /// has seen everything.
    pub fn next_lines(&self, reader: &mut ConsoleReader, max: usize) -> ConsoleChunk {
        let inner = self.inner();
        let Some(server) = inner.servers.get(&reader.server_id) else {
            return ConsoleChunk::default();
        };
        let from = match reader.seen {
            Some(seen) => server.lines.partition_point(|line| line.seq <= seen),
            None => 0,
        };
        let mut chunk = ConsoleChunk::default();
        for line in server.lines.range(from..).take(max) {
            let missing = reader.seen.map_or(0, |seen| line.seq - seen - 1);
            if missing > 0 {
                if !chunk.lines.is_empty() {
                    break;
                }
                chunk.skipped = missing;
            }
            reader.seen = Some(line.seq);
            chunk.lines.push(line.clone());
        }
        chunk
    }

    async fn emit(&self, event: NodeEvent) {
        // Fails only when the handler has stopped, which is when the panel stops.
        let _ = self.events.send(event).await;
    }
}

fn log_foreign(node_id: Uuid, server_id: &str) {
    tracing::warn!(%node_id, ?server_id, "a node spoke about a server that is not its own");
}

fn being_changed() -> CommandError {
    CommandError::Refused {
        outcome: CommandOutcome::Conflict,
        detail: "The server is being changed".into(),
    }
}

async fn answered(
    within: Duration,
    answer: oneshot::Receiver<FileResponse>,
) -> Result<FileResponse, CommandError> {
    tokio::time::timeout(within, answer)
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(CommandError::NoAnswer)
}

impl Link {
    /// Sends what a `FileResponse` with this ID answers.
    fn ask(
        &mut self,
        id: Uuid,
        message: panel_message::Message,
    ) -> Result<oneshot::Receiver<FileResponse>, CommandError> {
        // Whoever gave up, in time or not, frees a place here.
        self.files.retain(|_, waiting| !waiting.is_closed());
        if self.files.len() >= FILE_REQUESTS {
            return Err(CommandError::TooMany);
        }
        self.send(message)?;
        let (sender, answer) = oneshot::channel();
        self.files.insert(id.to_string(), sender);
        Ok(answer)
    }

    /// Without waiting. A full queue means that the node has stopped reading.
    fn send(&self, message: panel_message::Message) -> Result<(), CommandError> {
        self.messages
            .try_send(PanelMessage {
                message: Some(message),
            })
            .map_err(|_| CommandError::NotConnected)
    }
}

impl Inner {
    fn link_of(&mut self, server_id: Uuid) -> Option<&mut Link> {
        let node_id = self.servers.get(&server_id)?.node_id;
        self.nodes.get_mut(&node_id)?.link.as_mut()
    }

    fn not_moving(&self, server_id: Uuid) -> Result<(), CommandError> {
        if self.moving.contains_key(&server_id) {
            Err(CommandError::Refused {
                outcome: CommandOutcome::Conflict,
                detail: "The server is being moved or copied".into(),
            })
        } else {
            Ok(())
        }
    }

    fn not_held(&self, server_id: Uuid) -> Result<(), CommandError> {
        if self.holds.contains_key(&server_id) {
            Err(being_changed())
        } else {
            Ok(())
        }
    }

    fn held_by(&self, server_id: Uuid, change: Uuid) -> Result<(), CommandError> {
        if self.holds.get(&server_id) == Some(&change) {
            Ok(())
        } else {
            Err(being_changed())
        }
    }

    fn owned(&self, node_id: Uuid, server_id: &str) -> Option<Uuid> {
        let server_id = Uuid::parse_str(server_id).ok()?;
        (self.servers.get(&server_id)?.node_id == node_id).then_some(server_id)
    }

    fn forget_node(&mut self, node_id: Uuid) -> bool {
        for (server_id, moving) in &self.moving {
            if moving.waits_for(node_id) {
                moving.lost(*server_id, "The connection to the node was lost.");
            }
        }
        for server in self.servers.values_mut() {
            if server.node_id == node_id {
                server.stats = None;
                server.network = None;
            }
        }
        self.nodes.remove(&node_id).is_some()
    }

    fn heartbeat(&mut self, node_id: Uuid, beat: Heartbeat) {
        let now = Instant::now();
        if let Some(node) = self.nodes.get_mut(&node_id) {
            node.usage = Some(NodeUsage {
                cpu_percent: finite(beat.cpu_percent),
                memory_bytes: signed(beat.memory_used_bytes),
                disk_bytes: signed(beat.disk_used_bytes),
            });
        }
        let mut readings: HashMap<Uuid, v1::ServerStats> = HashMap::new();
        for stats in beat.servers {
            match self.owned(node_id, &stats.server_id) {
                Some(server_id) => {
                    readings.insert(server_id, stats);
                }
                None => log_foreign(node_id, &stats.server_id),
            }
        }
        for (server_id, server) in &mut self.servers {
            if server.node_id != node_id {
                continue;
            }
            let Some(reading) = readings.get(server_id) else {
                server.stats = None;
                server.network = None;
                continue;
            };
            let total = reading
                .network_received_bytes
                .saturating_add(reading.network_sent_bytes);
            // The counters start again with each container.
            let rate = server.network.map_or(0.0, |(at, before)| {
                let elapsed = now.duration_since(at).as_secs_f64().max(0.001);
                total.saturating_sub(before) as f64 / elapsed
            });
            server.network = Some((now, total));
            let stats = ServerStats {
                at: OffsetDateTime::now_utc(),
                cpu_percent: finite(reading.cpu_percent),
                memory_bytes: signed(reading.memory_bytes),
                network_bytes_per_second: rate,
                disk_bytes: signed(reading.disk_bytes),
            };
            // A server without a container uses no memory, and the first reading of a new one
            // has no rates yet: neither is kept.
            let had_one = server.stats.as_ref().is_some_and(|s| s.memory_bytes > 0);
            if had_one && stats.memory_bytes > 0 {
                let at = minute_of(stats.at);
                if let Some(over) = server.gathering.take_if(|g| g.at != at) {
                    self.finished.push(over.finish(*server_id));
                }
                server
                    .gathering
                    .get_or_insert_with(|| Gathering::new(at))
                    .add(&stats);
            }
            server.stats = Some(stats.clone());
            let _ = server.feed.send(SocketMessage::Stats(stats));
        }
    }

    fn append(&mut self, server_id: Uuid, lines: Vec<v1::ConsoleLine>) {
        let Some(server) = self.servers.get_mut(&server_id) else {
            return;
        };
        for line in lines {
            let seq = line.seq.saturating_add(server.seq_base);
            // A daemon repeats lines after a reconnect.
            if server.lines.back().is_some_and(|last| seq <= last.seq) {
                continue;
            }
            if server.lines.len() == KEPT_LINES {
                server.lines.pop_front();
            }
            let source = match line.source() {
                v1::ConsoleSource::Install => ConsoleSource::Install,
                v1::ConsoleSource::Daemon => ConsoleSource::Daemon,
                v1::ConsoleSource::Server | v1::ConsoleSource::Unspecified => ConsoleSource::Server,
            };
            let mut text = line.text;
            text.truncate(text.floor_char_boundary(MAX_LINE_BYTES));
            if let Some((phrases, told)) = &self.watch
                && let Some(from) = match source {
                    ConsoleSource::Server => Some(PhraseSource::Server),
                    ConsoleSource::Daemon => Some(PhraseSource::Daemon),
                    ConsoleSource::Install => None,
                }
                && line.at_ms >= self.since_ms
            {
                server.tell(server_id, phrases, told, from, &text, line.at_ms);
            }
            server.lines.push_back(ConsoleLine {
                seq,
                at: time_from_millis(line.at_ms),
                source,
                text,
            });
        }
        server.changed.send_replace(());
    }
}

impl Server {
    fn end(&self) -> u64 {
        self.lines.back().map_or(self.seq_base, |line| line.seq)
    }

    /// Tells of the phrases that a new line begins with. It never waits.
    fn tell(
        &mut self,
        server_id: Uuid,
        phrases: &phrases::Phrases,
        told: &mpsc::Sender<Told>,
        from: PhraseSource,
        text: &str,
        at_ms: i64,
    ) {
        let line = phrases::bare(text);
        for phrase in phrases.of(from, &line) {
            let key = (phrase.extension.clone(), phrase.id.clone());
            let now = Instant::now();
            if self
                .told
                .get(&key)
                .is_some_and(|last| now.duration_since(*last) < TOLD_EVERY)
            {
                continue;
            }
            let sent = told.try_send(Told {
                server_id,
                extension: key.0.clone(),
                phrase: key.1.clone(),
                line: line.to_string(),
                at: time_from_millis(at_ms),
            });
            match sent {
                Ok(()) => drop(self.told.insert(key, now)),
                Err(_) => tracing::debug!("too many console lines wait, so one is not told of"),
            }
        }
    }
}

/// The time a node named, or now if it is not a time RFC 3339 can write.
#[must_use]
pub fn time_from_millis(millis: i64) -> OffsetDateTime {
    Some(millis)
        .filter(|millis| (0..=MAX_MILLIS).contains(millis))
        .and_then(|millis| {
            OffsetDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000).ok()
        })
        .unwrap_or_else(OffsetDateTime::now_utc)
}

/// The most bytes that a node is believed to report. Averages of it still fit the database's
/// `bigint`: one that did not would stop the thinning of every server's history.
pub(crate) const MOST_BYTES: i64 = 1 << 60;
/// The same for percent of a core, which is stored as an `f32`.
const MOST_CPU: f64 = 1e9;

fn finite(number: f64) -> f64 {
    if number.is_finite() {
        number.clamp(0.0, MOST_CPU)
    } else {
        0.0
    }
}

fn signed(number: u64) -> i64 {
    i64::try_from(number).map_or(MOST_BYTES, |number| number.min(MOST_BYTES))
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use kurogane_core::{api::SocketMessage, extensions::PhraseSource};
    use kurogane_proto::v1::{
        self, CommandOutcome, CommandResult, ConsoleBatch, Heartbeat, Hello, NodeMessage,
        PowerAction, ServerStatus, command::Action, file_request, node_message::Message,
        panel_message,
    };
    use time::OffsetDateTime;
    use tokio::sync::mpsc;
    use uuid::Uuid;

    use super::{CommandError, Connection, Hub, NodeEvent, time_from_millis};

    const NODE: Uuid = Uuid::from_u128(1);
    const OTHER: Uuid = Uuid::from_u128(2);
    const SERVER: Uuid = Uuid::from_u128(3);
    const START: Action = Action::Power(PowerAction::Start as i32);

    fn message(message: Message) -> NodeMessage {
        NodeMessage {
            message: Some(message),
        }
    }

    fn lines(seqs: impl IntoIterator<Item = u64>) -> NodeMessage {
        message(Message::Console(ConsoleBatch {
            server_id: SERVER.to_string(),
            lines: seqs
                .into_iter()
                .map(|seq| v1::ConsoleLine {
                    seq,
                    text: format!("line {seq}"),
                    ..Default::default()
                })
                .collect(),
        }))
    }

    fn status(server_id: Uuid) -> ServerStatus {
        ServerStatus {
            server_id: server_id.to_string(),
            ..Default::default()
        }
    }

    fn beat(received: u64) -> NodeMessage {
        message(Message::Heartbeat(Heartbeat {
            servers: vec![v1::ServerStats {
                server_id: SERVER.to_string(),
                cpu_percent: f64::NAN,
                network_received_bytes: received,
                ..Default::default()
            }],
            ..Default::default()
        }))
    }

    async fn connected() -> (Arc<Hub>, Connection) {
        let hub = Arc::new(Hub::default());
        hub.add_server(SERVER, NODE);
        let connection = hub.connect(NODE, Hello::default()).await;
        (hub, connection)
    }

    fn seqs(hub: &Hub, reader: &mut super::ConsoleReader, max: usize) -> (u64, Vec<u64>) {
        let chunk = hub.next_lines(reader, max);
        (chunk.skipped, chunk.lines.iter().map(|l| l.seq).collect())
    }

    #[tokio::test]
    async fn a_command_returns_what_the_node_answers() {
        let (hub, mut connection) = connected().await;
        for (outcome, accepted) in [
            (CommandOutcome::Accepted, true),
            (CommandOutcome::Conflict, false),
        ] {
            let sent = tokio::spawn({
                let hub = hub.clone();
                async move { hub.command(SERVER, START).await }
            });
            let received = connection.messages.recv().await.expect("a command");
            let Some(panel_message::Message::Command(command)) = received.message else {
                panic!("not a command");
            };
            assert_eq!(command.server_id, SERVER.to_string());
            let result = CommandResult {
                command_id: command.id,
                outcome: outcome.into(),
                detail: String::new(),
            };
            hub.received(&connection, message(Message::Result(result)))
                .await;
            let answer = sent.await.expect("task");
            assert_eq!(answer.is_ok(), accepted);
            if let Err(error) = answer {
                assert!(matches!(error, CommandError::Refused { outcome: o, .. } if o == outcome));
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_command_fails_without_a_connection_or_an_answer() {
        let (hub, connection) = connected().await;
        assert!(matches!(
            hub.command(SERVER, START).await,
            Err(CommandError::NoAnswer)
        ));
        hub.closed(&connection);
        assert!(matches!(
            hub.command(SERVER, START).await,
            Err(CommandError::NotConnected)
        ));
        assert!(matches!(
            hub.command(Uuid::from_u128(9), START).await,
            Err(CommandError::NotConnected)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_node_has_32_file_requests_and_every_way_out_gives_one_back() {
        let (hub, mut connection) = connected().await;
        let mut messages = std::mem::replace(&mut connection.messages, mpsc::channel(1).1);
        // The ID of the next file request the node is sent.
        let mut sent = async move || loop {
            let message = messages.recv().await.expect("connected");
            if let Some(panel_message::Message::File(request)) = message.message {
                break request.id;
            }
        };
        let hub = Arc::new(hub);
        let ask = || {
            let hub = hub.clone();
            tokio::spawn(async move { hub.file(SERVER, list()).await })
        };
        let mut held = Vec::new();
        let mut ids = Vec::new();
        for _ in 0..32 {
            held.push(ask());
            ids.push(sent().await);
        }
        let full = async || matches!(hub.file(SERVER, list()).await, Err(CommandError::TooMany));
        assert!(full().await);

        // An answer.
        let answer = v1::FileResponse {
            request_id: ids.remove(0),
            ..Default::default()
        };
        hub.received(&connection, message(Message::File(answer)))
            .await;
        assert!(held.remove(0).await.expect("ran").is_ok());
        held.push(ask());
        sent().await;
        assert!(full().await);

        // A request that is given up.
        let gone = held.remove(0);
        gone.abort();
        assert!(gone.await.is_err());
        held.push(ask());
        sent().await;
        assert!(full().await);

        // Silence.
        for request in held {
            let outcome = request.await.expect("ran");
            assert!(matches!(outcome, Err(CommandError::NoAnswer)));
        }
        let held: Vec<_> = (0..32).map(|_| ask()).collect();
        for _ in 0..32 {
            sent().await;
        }
        assert!(full().await);

        // A lost connection, and the next one starts with none.
        hub.closed(&connection);
        for request in held {
            assert!(request.await.expect("ran").is_err());
        }
        let _next = hub.connect(NODE, Hello::default()).await;
        assert!(matches!(
            hub.file(SERVER, list()).await,
            Err(CommandError::NoAnswer)
        ));
    }

    fn list() -> file_request::Operation {
        file_request::Operation::List(v1::ListDirectory::default())
    }

    #[tokio::test]
    async fn a_node_cannot_speak_about_another_nodes_server() {
        let (hub, _connection) = connected().await;
        let mut events = hub.take_events().expect("events");
        assert!(hub.take_events().is_none());
        let intruder = hub
            .connect(
                OTHER,
                Hello {
                    servers: vec![status(SERVER)],
                    ..Default::default()
                },
            )
            .await;
        hub.received(&intruder, lines([1])).await;
        hub.received(&intruder, beat(5)).await;
        hub.received(&intruder, message(Message::Status(status(SERVER))))
            .await;
        hub.disconnect(OTHER).await;

        assert!(matches!(
            events.recv().await,
            Some(NodeEvent::Connected { node_id: NODE, .. })
        ));
        let Some(NodeEvent::Connected { hello, .. }) = events.recv().await else {
            panic!("not connected");
        };
        assert!(hello.servers.is_empty());
        assert!(matches!(
            events.recv().await,
            Some(NodeEvent::Offline { node_id: OTHER })
        ));
        assert!(hub.stats(SERVER).is_none());
        let mut reader = hub.read_console(SERVER, None).expect("reader");
        assert_eq!(seqs(&hub, &mut reader, 10), (0, vec![]));
    }

    #[tokio::test]
    async fn a_new_connection_replaces_the_old_one() {
        let (hub, mut old) = connected().await;
        let new = hub.connect(NODE, Hello::default()).await;
        assert!(old.messages.recv().await.is_none());
        hub.received(&old, lines([1])).await;
        hub.closed(&old);
        hub.received(&new, lines([2])).await;
        let mut reader = hub.read_console(SERVER, None).expect("reader");
        assert_eq!(seqs(&hub, &mut reader, 10), (0, vec![2]));
        let again = hub.connect(NODE, Hello::default()).await;
        assert_eq!(again.consoles[0].last_seq, 2);
    }

    #[tokio::test]
    async fn revoking_ends_the_connection_at_once() {
        let (hub, mut connection) = connected().await;
        hub.received(&connection, beat(1)).await;
        assert!(hub.stats(SERVER).is_some());
        hub.disconnect(NODE).await;
        assert!(connection.messages.recv().await.is_none());
        assert!(!hub.is_online(NODE));
        assert!(hub.stats(SERVER).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn thirty_seconds_of_silence_make_a_node_offline() {
        let (hub, connection) = connected().await;
        let mut events = hub.take_events().expect("events");
        events.recv().await.expect("connected");
        let watcher = tokio::spawn({
            let hub = hub.clone();
            async move { hub.watch_for_silence().await }
        });
        tokio::time::sleep(Duration::from_secs(20)).await;
        hub.received(&connection, beat(1)).await;
        hub.closed(&connection);
        tokio::time::sleep(Duration::from_secs(29)).await;
        assert!(hub.is_online(NODE));
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!hub.is_online(NODE));
        assert!(matches!(
            events.recv().await,
            Some(NodeEvent::Offline { node_id: NODE })
        ));
        watcher.abort();
    }

    #[tokio::test]
    async fn a_reader_gets_recent_lines_then_new_ones_without_repeats() {
        let (hub, connection) = connected().await;
        hub.received(&connection, lines(1..=600)).await;
        let mut reader = hub.read_console(SERVER, None).expect("reader");
        assert!(reader.changed().await);
        let (skipped, first) = seqs(&hub, &mut reader, 1000);
        assert_eq!((skipped, first.len(), first[0]), (0, 500, 101));
        hub.received(&connection, lines(599..=602)).await;
        assert!(reader.changed().await);
        assert_eq!(seqs(&hub, &mut reader, 1), (0, vec![601]));
        assert_eq!(seqs(&hub, &mut reader, 9), (0, vec![602]));
        assert_eq!(seqs(&hub, &mut reader, 9), (0, vec![]));
        let mut resumed = hub.read_console(SERVER, Some(600)).expect("reader");
        assert_eq!(seqs(&hub, &mut resumed, 9), (0, vec![601, 602]));
        hub.remove_server(SERVER);
        assert!(!reader.changed().await);
    }

    #[tokio::test]
    async fn lost_lines_are_counted_where_they_are_missing() {
        let (hub, connection) = connected().await;
        hub.received(&connection, lines([1, 2])).await;
        let mut reader = hub.read_console(SERVER, None).expect("reader");
        // The daemon dropped 4 and 5.
        hub.received(&connection, lines([3, 6])).await;
        assert_eq!(seqs(&hub, &mut reader, 9), (0, vec![1, 2, 3]));
        assert_eq!(seqs(&hub, &mut reader, 9), (2, vec![6]));
        // This reader is too slow: 7 to 106 are gone by the time it reads.
        hub.received(&connection, lines(7..=1106)).await;
        let (skipped, rest) = seqs(&hub, &mut reader, 2000);
        assert_eq!((skipped, rest.len(), rest[0]), (100, 1000, 107));
    }

    #[tokio::test(start_paused = true)]
    async fn network_use_is_a_rate_and_survives_a_counter_reset() {
        let (hub, connection) = connected().await;
        let mut feed = hub.subscribe(SERVER).expect("feed");
        for (received, rate) in [(1000, 0.0), (6000, 500.0), (100, 0.0)] {
            hub.received(&connection, beat(received)).await;
            let Ok(SocketMessage::Stats(stats)) = feed.recv().await else {
                panic!("no stats");
            };
            assert!((stats.network_bytes_per_second - rate).abs() < 0.01);
            assert_eq!(stats.cpu_percent, 0.0);
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
        hub.received(
            &connection,
            message(Message::Heartbeat(Heartbeat::default())),
        )
        .await;
        assert!(hub.stats(SERVER).is_none());
    }

    #[tokio::test]
    async fn readings_become_one_minute_each() {
        let (hub, connection) = connected().await;
        let beat = |cpu: f64, memory: u64| {
            message(Message::Heartbeat(Heartbeat {
                servers: vec![v1::ServerStats {
                    server_id: SERVER.to_string(),
                    cpu_percent: cpu,
                    memory_bytes: memory,
                    ..Default::default()
                }],
                ..Default::default()
            }))
        };
        // Without a container, then the first reading of one: neither counts.
        for (cpu, memory) in [(0.0, 0), (0.0, 10), (20.0, 20), (60.0, 40)] {
            hub.received(&connection, beat(cpu, memory)).await;
        }
        let now = OffsetDateTime::now_utc();
        let later = now + time::Duration::minutes(1);
        let minutes = hub.take_minutes(later);
        // Two, if the minute turned during the test.
        assert_eq!(minutes.iter().map(|m| m.readings).sum::<i16>(), 2);
        if let [minute] = minutes.as_slice() {
            assert_eq!((minute.cpu, minute.cpu_max), (40.0, 60.0));
            assert_eq!((minute.memory, minute.memory_max), (30, 40));
        }
        assert!(hub.take_minutes(later).is_empty(), "taken once");
    }

    #[tokio::test]
    async fn impossible_readings_are_capped() {
        let (hub, connection) = connected().await;
        for _ in 0..3 {
            let beat = Heartbeat {
                servers: vec![v1::ServerStats {
                    server_id: SERVER.to_string(),
                    cpu_percent: f64::MAX,
                    memory_bytes: u64::MAX,
                    disk_bytes: u64::MAX,
                    ..Default::default()
                }],
                ..Default::default()
            };
            hub.received(&connection, message(Message::Heartbeat(beat)))
                .await;
        }
        let minutes = hub.take_minutes(OffsetDateTime::now_utc() + time::Duration::minutes(1));
        assert!(!minutes.is_empty());
        for minute in minutes {
            assert!(minute.cpu.is_finite() && minute.cpu_max.is_finite());
            assert_eq!(
                (minute.memory, minute.memory_max, minute.disk),
                (super::MOST_BYTES, super::MOST_BYTES, super::MOST_BYTES)
            );
        }
    }

    #[tokio::test]
    async fn long_lines_are_cut_between_characters() {
        let (hub, connection) = connected().await;
        let batch = ConsoleBatch {
            server_id: SERVER.to_string(),
            lines: vec![v1::ConsoleLine {
                seq: 1,
                text: format!("a{}", "é".repeat(4000)),
                ..Default::default()
            }],
        };
        hub.received(&connection, message(Message::Console(batch)))
            .await;
        let mut reader = hub.read_console(SERVER, None).expect("reader");
        assert_eq!(hub.next_lines(&mut reader, 1).lines[0].text.len(), 4095);
    }

    #[test]
    fn impossible_times_become_now() {
        assert_eq!(time_from_millis(1500).unix_timestamp(), 1);
        for bad in [-1, i64::MIN, i64::MAX] {
            assert!(time_from_millis(bad).year() >= 2026, "{bad}");
        }
    }

    /// Lines of the game that begin with the watched phrase, written `after` ms from now.
    fn printed(seqs: impl IntoIterator<Item = u64>, after: i64) -> NodeMessage {
        let now = time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000;
        let at_ms = i64::try_from(now).expect("a time") + after;
        message(Message::Console(ConsoleBatch {
            server_id: SERVER.to_string(),
            lines: seqs
                .into_iter()
                .map(|seq| v1::ConsoleLine {
                    seq,
                    at_ms,
                    source: v1::ConsoleSource::Server.into(),
                    text: format!("[12:00:00 INFO]: Disk quota exceeded {seq}"),
                })
                .collect(),
        }))
    }

    fn watched(hub: &Hub) -> mpsc::Receiver<super::Told> {
        let mut phrases = crate::extensions::phrases::Phrases::default();
        let phrase = kurogane_core::extensions::ManifestPhrase {
            id: "full".to_owned(),
            begins: "Disk quota exceeded".to_owned(),
            source: PhraseSource::Server,
        };
        let of_the_node = kurogane_core::extensions::ManifestPhrase {
            id: "limit".to_owned(),
            begins: "Stopping: ".to_owned(),
            source: PhraseSource::Daemon,
        };
        phrases.add("doctor", vec![phrase, of_the_node]);
        let (sender, told) = mpsc::channel(8);
        hub.watch_consoles(Some((phrases, sender)));
        told
    }

    #[tokio::test(start_paused = true)]
    async fn a_phrase_is_told_once_a_minute_and_never_for_lines_repeated() {
        let (hub, connection) = connected().await;
        let mut told = watched(&hub);
        hub.received(&connection, printed(1..=3, 1000)).await;
        let first = told.try_recv().expect("told");
        assert_eq!(first.line, "Disk quota exceeded 1");
        assert_eq!((&*first.extension, &*first.phrase), ("doctor", "full"));
        assert!(told.try_recv().is_err(), "once for the three");

        tokio::time::advance(Duration::from_secs(61)).await;
        // After a reconnect a daemon repeats what the panel has.
        let connection = hub.connect(NODE, Hello::default()).await;
        hub.received(&connection, printed(1..=3, 1000)).await;
        assert!(told.try_recv().is_err(), "repeated lines");
        hub.received(&connection, printed([4], 1000)).await;
        assert_eq!(told.try_recv().expect("told").line, "Disk quota exceeded 4");
    }

    #[tokio::test]
    async fn after_a_restart_what_was_printed_before_is_not_new() {
        // The panel has no lines yet, so the node sends what it kept.
        let (hub, connection) = connected().await;
        let mut told = watched(&hub);
        hub.received(&connection, printed(1..=3, -60_000)).await;
        assert!(told.try_recv().is_err());
        hub.received(&connection, printed([4], 1000)).await;
        assert!(told.try_recv().is_ok());
    }

    #[tokio::test]
    async fn a_line_counts_only_from_whom_the_phrase_names() {
        let (hub, connection) = connected().await;
        let mut told = watched(&hub);
        for source in [v1::ConsoleSource::Install, v1::ConsoleSource::Daemon] {
            let mut batch = printed([source as u64 + 1], 1000);
            if let Some(Message::Console(batch)) = &mut batch.message {
                batch.lines[0].source = source.into();
            }
            hub.received(&connection, batch).await;
        }
        assert!(told.try_recv().is_err());

        for (seq, source) in [
            (10, v1::ConsoleSource::Server),
            (11, v1::ConsoleSource::Daemon),
        ] {
            let mut batch = printed([seq], 1000);
            if let Some(Message::Console(batch)) = &mut batch.message {
                batch.lines[0].source = source.into();
                batch.lines[0].text = format!("Stopping: {seq}");
            }
            hub.received(&connection, batch).await;
        }
        assert_eq!(told.try_recv().expect("told").line, "Stopping: 11");
        assert!(told.try_recv().is_err());
    }

    /// What `append` costs for a line, printed by
    /// `cargo test --release -p kurogane --lib measure_append -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "a measurement, not a test"]
    async fn measure_append() {
        const BATCHES: u64 = 20_000;
        const LINES: u64 = 100;
        for (name, phrases) in [("without", 0), ("12 phrases", 12), ("100 phrases", 100)] {
            let hub = Arc::new(Hub::default());
            hub.add_server(SERVER, NODE);
            let _told = (phrases > 0).then(|| {
                let mut set = crate::extensions::phrases::Phrases::default();
                let list = (0..phrases)
                    .map(|n| kurogane_core::extensions::ManifestPhrase {
                        id: format!("p{n}"),
                        begins: format!("Error number {n:03}: something failed"),
                        source: PhraseSource::Server,
                    })
                    .collect();
                set.add("doctor", list);
                let (sender, told) = mpsc::channel(8);
                hub.watch_consoles(Some((set, sender)));
                told
            });
            let mut spent = Duration::ZERO;
            for batch in 0..BATCHES {
                let lines: Vec<v1::ConsoleLine> = (0..LINES)
                    .map(|n| v1::ConsoleLine {
                        seq: batch * LINES + n + 1,
                        at_ms: i64::MAX,
                        source: v1::ConsoleSource::Server.into(),
                        text: "[12:00:00 INFO]: <Steve> a line of the usual length, or about that"
                            .to_owned(),
                    })
                    .collect();
                let mut inner = hub.inner();
                let began = std::time::Instant::now();
                inner.append(SERVER, lines);
                spent += began.elapsed();
            }
            let each = spent.as_nanos() / u128::from(BATCHES * LINES);
            println!("{name}: {each} ns a line");
        }
    }
}
