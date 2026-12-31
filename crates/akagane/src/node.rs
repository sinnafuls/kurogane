//! The daemon as a whole: its servers, what the panel is told, and the machine's numbers.

use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::Context as _;
use kurogane_proto::v1::{
    BackupUrl, BackupUrlRequest, Command, CommandOutcome, CommandResult, Limits, NodeMessage,
    ServerSpec, ServerStatus, SftpAccess, SftpServer, command::Action, node_message,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, mpsc::error::TrySendError, oneshot, watch},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    backups,
    config::Settings,
    console::{Console, now_ms},
    docker::Engine,
    files::{FileError, Files, Moment, SCANS_AT_ONCE},
    identity, link, mounts,
    requests::{self, Jobs},
    server::{self, Message, Server, outcome},
    sftp, spec,
    store::{Record, Store},
    transfer,
    tree::{self, Usage},
    update,
};

const DISK_SCAN: Duration = Duration::from_secs(10);
const FIREWALL_CHECK: Duration = Duration::from_secs(5);
/// How often the trash is looked through for what has expired.
const TRASH_CHECK: Duration = Duration::from_secs(60 * 60);
/// Measurements running at once, so that one huge tree does not delay the other servers.
/// Messages that may wait for a panel that is not reading. Past this the connection is given
/// up: Hello carries the state again, and results of commands are stored for their repeats.
const OUTBOX: usize = 1024;

const UNREADABLE: &str = "The daemon cannot read what it stored about this server";

/// Replies to file requests that may wait for the panel; their bytes are limited apart
/// from this.
const REPLIES: usize = 256;

/// What a message holds on to until it has left for the panel.
pub type Leaving = [Option<OwnedSemaphorePermit>; 2];
/// A reply to a file request, with its share of the bytes that may wait.
pub type FileReply = (NodeMessage, Option<OwnedSemaphorePermit>);

/// What waits for the panel on one connection.
pub struct Queues {
    /// State and results, which go first.
    pub controls: mpsc::Receiver<NodeMessage>,
    pub replies: mpsc::Receiver<FileReply>,
    /// Cancelled when the panel fell so far behind that the connection is given up.
    pub full: CancellationToken,
}

struct Outbox {
    replies: mpsc::Sender<FileReply>,
    sender: mpsc::Sender<NodeMessage>,
    full: CancellationToken,
}

pub struct Held {
    mailbox: mpsc::Sender<Message>,
    pub console: Arc<Console>,
    pub status: ServerStatus,
    /// Set while the server is live.
    pub container: Option<String>,
    pub disk_bytes: u64,
    files: Files,
    disk_limit: u64,
    /// The private network the server should be in.
    network: Option<Uuid>,
    /// Held while this server's files are measured, which is never done twice at once.
    scanning: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Default)]
pub struct Shared {
    pub servers: HashMap<Uuid, Held>,
    /// Stored servers that cannot be read. Their files and containers are left alone.
    unreadable: HashSet<Uuid>,
    /// Where messages for the panel go, while it is connected.
    outbox: Option<Outbox>,
    /// What Hello says about SFTP. None while there is none.
    pub sftp: Option<SftpServer>,
    /// SFTP questions the panel has not answered, by their ID.
    asked: HashMap<String, oneshot::Sender<SftpAccess>>,
    pub jobs: Jobs,
    /// Backups being made or waiting to be, by their ID, and what ends each.
    pub creating: HashMap<Uuid, CancellationToken>,
    /// Addresses the panel was asked for, by the ID of the question.
    urls: HashMap<String, oneshot::Sender<BackupUrl>>,
}

impl Shared {
    /// Starts a queue for a new connection, which has to end when the token is cancelled.
    pub fn connect(&mut self) -> Queues {
        let (sender, controls) = mpsc::channel(OUTBOX);
        let (reply_sender, replies) = mpsc::channel(REPLIES);
        let full = CancellationToken::new();
        self.outbox = Some(Outbox {
            replies: reply_sender,
            sender,
            full: full.clone(),
        });
        Queues {
            controls,
            replies,
            full,
        }
    }

    /// Where replies to file requests go, while the panel is connected.
    pub fn replies(&self) -> Option<mpsc::Sender<FileReply>> {
        self.outbox.as_ref().map(|outbox| outbox.replies.clone())
    }

    /// What Hello says about every server.
    pub fn statuses(&self) -> Vec<ServerStatus> {
        let held = self.servers.values().map(|h| h.status.clone());
        // No state is claimed, so the panel assumes nothing and does not take it for gone.
        let unreadable = self.unreadable.iter().map(|id| ServerStatus {
            server_id: id.to_string(),
            problem: UNREADABLE.into(),
            ..Default::default()
        });
        held.chain(unreadable).collect()
    }

    pub fn disconnect(&mut self) {
        self.outbox = None;
        // Whoever waits for an answer learns at once that none will come.
        self.asked.clear();
        self.urls.clear();
    }

    /// Asks the panel for an address in storage. None while there is no panel to ask.
    pub fn ask_for_url(
        &mut self,
        request: BackupUrlRequest,
    ) -> Option<oneshot::Receiver<BackupUrl>> {
        self.outbox.as_ref()?;
        // Those nobody waits for any more.
        self.urls.retain(|_, waiting| !waiting.is_closed());
        let (answer, answered) = oneshot::channel();
        self.urls.insert(request.id.clone(), answer);
        self.tell(node_message::Message::BackupUrl(request));
        Some(answered)
    }

    pub fn answer_url(&mut self, url: BackupUrl) {
        if let Some(waiting) = self.urls.remove(&url.id) {
            let _ = waiting.send(url);
        }
    }

    /// Asks the panel about SFTP. None while there is no panel to ask.
    pub fn ask(
        &mut self,
        id: &str,
        question: node_message::Message,
    ) -> Option<oneshot::Receiver<SftpAccess>> {
        self.outbox.as_ref()?;
        let (answer, answered) = oneshot::channel();
        self.asked.insert(id.to_owned(), answer);
        self.tell(question);
        Some(answered)
    }

    /// Takes in the panel's answer, if it is still waited for.
    pub fn answer(&mut self, access: SftpAccess) {
        if let Some(waiting) = self.asked.remove(&access.id) {
            let _ = waiting.send(access);
        }
    }

    pub fn forget_question(&mut self, id: &str) {
        self.asked.remove(id);
    }

    /// Hello is sent once, so a connection that did not hear of SFTP is made again.
    pub fn offer_sftp(&mut self, server: SftpServer) {
        self.sftp = Some(server);
        if let Some(outbox) = &self.outbox {
            outbox.full.cancel();
        }
    }

    pub fn tell(&mut self, message: node_message::Message) {
        let Some(outbox) = &self.outbox else { return };
        let message = NodeMessage {
            message: Some(message),
        };
        // Closed means that the connection is ending; Hello will carry the state next time.
        if let Err(TrySendError::Full(_)) = outbox.sender.try_send(message) {
            outbox.full.cancel();
            self.outbox = None;
        }
    }
}

pub struct Node {
    pub engine: Arc<Engine>,
    pub store: Store,
    pub console_changed: Arc<watch::Sender<()>>,
    scans: Semaphore,
    /// File requests and transfers that may be worked on at once.
    pub requests: Semaphore,
    /// Archives being packed or unpacked.
    pub archives: Semaphore,
    /// Imports being read.
    pub imports: Semaphore,
    /// File requests taken in and not yet answered.
    pub waiting: Arc<Semaphore>,
    /// As `requests` and `waiting`, for those that may take minutes.
    pub long: Semaphore,
    pub long_waiting: Arc<Semaphore>,
    /// Bytes of file replies being built or waiting for the panel.
    pub reply_bytes: Arc<Semaphore>,
    pub transfers: Semaphore,
    /// Cancelled when the daemon stops, which ends what runs on other threads.
    pub stopping: CancellationToken,
    /// SHA-256 of the program that is running. Empty when it could not be read.
    pub build: Vec<u8>,
    shared: Mutex<Shared>,
}

impl Node {
    pub fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn send(&self, message: node_message::Message) {
        self.shared().tell(message);
    }

    /// Takes in a server's state, and tells the panel when it changed.
    pub fn publish(
        &self,
        status: ServerStatus,
        container: Option<String>,
        limits: Option<Limits>,
        network: Option<Uuid>,
    ) {
        let Ok(id) = Uuid::parse_str(&status.server_id) else {
            return;
        };
        let mut shared = self.shared();
        let Some(held) = shared.servers.get_mut(&id) else {
            return;
        };
        held.container = container;
        held.network = network;
        held.disk_limit = limits.unwrap_or_default().disk_bytes;
        held.files.set_limit(held.disk_limit);
        if held.status == status {
            return;
        }
        held.status = status.clone();
        shared.tell(node_message::Message::Status(status));
    }

    fn set_aside(&self, id: &str, error: &anyhow::Error) {
        tracing::error!(
            server = id,
            error = %format!("{error:#}"),
            "{UNREADABLE}; it is not managed, and its files and container are left as they are"
        );
        if let Ok(id) = Uuid::parse_str(id) {
            self.shared().unreadable.insert(id);
        }
    }

    pub fn gone(&self, id: Uuid) {
        self.shared().servers.remove(&id);
    }

    async fn hold(
        self: &Arc<Self>,
        id: Uuid,
        spec: ServerSpec,
        record: Record,
    ) -> anyhow::Result<()> {
        let console =
            Arc::new(Console::open(id, self.store.clone(), self.console_changed.clone()).await?);
        let (mailbox, receiver) = mpsc::channel(64);
        let disk_limit = spec.limits.unwrap_or_default().disk_bytes;
        let files = Files::new(
            self.engine.server_dir(id),
            self.engine.staging_dir(id),
            self.engine.settings.container_user,
            disk_limit,
        );
        files.set_busy(server::files_busy(&record));
        let network = crate::private_network::parse(&spec)
            .ok()
            .flatten()
            .map(|wanted| wanted.network);
        let held = Held {
            mailbox,
            console: console.clone(),
            status: server::status(id, &record),
            container: None,
            disk_bytes: 0,
            files: files.clone(),
            disk_limit,
            network,
            scanning: Arc::default(),
        };
        self.shared().servers.insert(id, held);
        let server = Server::new(self.clone(), id, spec, record, console, files);
        tokio::spawn(server.run(receiver));
        Ok(())
    }

    /// The files of a server the daemon holds, as of now. A change is refused while the
    /// server is being installed, restored or deleted, and for good once it was packed to
    /// be moved.
    pub fn files(&self, server: Uuid) -> Option<Files> {
        let shared = self.shared();
        let held = shared.servers.get(&server);
        held.map(|h| h.files.as_of(Moment::now()))
    }

    /// Hands a message to its server, if the node holds it and it is not too busy.
    pub fn pass(&self, server: Uuid, message: Message) -> bool {
        let shared = self.shared();
        let held = shared.servers.get(&server);
        held.is_some_and(|held| held.mailbox.try_send(message).is_ok())
    }

    /// Hands a command to its server. Call it in the order the panel sent them; the answer
    /// may be awaited later.
    pub async fn dispatch(
        self: &Arc<Self>,
        command: Command,
    ) -> impl Future<Output = CommandResult> + Send + use<> {
        let id = command.id.clone();
        let (reply, answer) = oneshot::channel();
        let refused = self.route(command, reply).await.err();
        async move {
            match refused {
                Some(result) => result,
                // The server was deleted while the command waited.
                None => answer.await.unwrap_or_else(|_| {
                    outcome(&id, CommandOutcome::UnknownServer, "No such server")
                }),
            }
        }
    }

    /// Sends the command to its server's task, or answers it here.
    async fn route(
        self: &Arc<Self>,
        command: Command,
        reply: oneshot::Sender<CommandResult>,
    ) -> Result<(), CommandResult> {
        let id = command.id.clone();
        let refuse = |code, detail: &str| outcome(&id, code, detail);
        // It is stored, so it must not be of any length the sender likes.
        if Uuid::parse_str(&id).is_err() {
            return Err(refuse(
                CommandOutcome::Invalid,
                "The command ID is not a UUID",
            ));
        }
        let Ok(server_id) = Uuid::parse_str(&command.server_id) else {
            return Err(refuse(
                CommandOutcome::Invalid,
                "The server ID is not a UUID",
            ));
        };
        let mailbox = self
            .shared()
            .servers
            .get(&server_id)
            .map(|h| h.mailbox.clone());
        if let Some(mailbox) = mailbox {
            // Never waits: one busy server must not hold up the commands for the others.
            return mailbox
                .try_send(Message::Command(Box::new(command), reply))
                .map_err(|error| match error {
                    TrySendError::Full(_) => refuse(CommandOutcome::Conflict, "The server is busy"),
                    TrySendError::Closed(_) => {
                        refuse(CommandOutcome::UnknownServer, "No such server")
                    }
                });
        }
        // Above all not UNKNOWN_SERVER: that would mean that it is deleted.
        if self.shared().unreadable.contains(&server_id) {
            return Err(refuse(CommandOutcome::Failed, UNREADABLE));
        }
        // Not UNKNOWN_SERVER from memory: a delete must hear that the server is gone.
        if !matches!(command.action, Some(Action::Delete(_)))
            && let Ok(Some(earlier)) = self.store.result(&id).await
        {
            return Err(earlier);
        }
        let Some(Action::Apply(new)) = command.action else {
            return Err(refuse(CommandOutcome::UnknownServer, "No such server"));
        };
        if let Err(problem) = spec::check(&new) {
            return Err(refuse(CommandOutcome::Invalid, &problem));
        }
        let record = Record::new();
        let status = server::status(server_id, &record);
        let added = async {
            self.store.save(server_id, &new, &record).await?;
            self.hold(server_id, new, record).await
        };
        if let Err(error) = added.await {
            tracing::error!(%error, "could not add a server");
            return Err(refuse(
                CommandOutcome::Failed,
                "The daemon could not store the server",
            ));
        }
        self.send(node_message::Message::Status(status));
        let result = refuse(CommandOutcome::Accepted, "");
        if let Err(error) = self.store.remember(&result).await {
            tracing::error!(%error, "could not remember a command");
        }
        Err(result)
    }

    /// Measures one server's files. None when it has none.
    pub async fn measure(&self, id: Uuid) -> Option<io::Result<Usage>> {
        let scanning = self.shared().servers.get(&id)?.scanning.clone();
        let _one = scanning.lock().await;
        self.scan(id).await
    }

    /// Away from the threads that answer the panel. The caller holds the server's lock.
    async fn scan(&self, id: Uuid) -> Option<io::Result<Usage>> {
        // Never closed.
        let _slot = self.scans.acquire().await.ok()?;
        let files = self.files(id)?;
        tokio::task::spawn_blocking(move || files.measure())
            .await
            .unwrap_or_else(|error| Err(io::Error::other(error)))
            .transpose()
    }

    /// Measures every server's files. Each is measured on its own, and one still being
    /// measured is left to that.
    async fn watch_disk(self: Arc<Self>) {
        let mut every = tokio::time::interval(DISK_SCAN);
        loop {
            every.tick().await;
            let servers: Vec<_> = self
                .shared()
                .servers
                .iter()
                .map(|(id, held)| (*id, held.scanning.clone()))
                .collect();
            for (id, scanning) in servers {
                let Ok(one) = scanning.try_lock_owned() else {
                    continue;
                };
                let node = self.clone();
                tokio::spawn(async move {
                    let _one = one;
                    let Some(measured) = node.scan(id).await else {
                        return;
                    };
                    let over = {
                        let mut shared = node.shared();
                        shared.servers.get_mut(&id).and_then(|held| {
                            if let Ok(usage) = &measured {
                                held.disk_bytes = usage.bytes;
                            }
                            server::over_limit(&measured, held.disk_limit)
                                .map(|_| held.mailbox.clone())
                        })
                    };
                    if let Some(mailbox) = over {
                        // A full mailbox is measured again in a few seconds.
                        let _ = mailbox.try_send(Message::OverDisk(measured));
                    }
                });
            }
        }
    }

    /// Removes what has been in a server's trash for a week, also of one that is off.
    async fn watch_trash(self: Arc<Self>) {
        let mut every = tokio::time::interval(TRASH_CHECK);
        loop {
            every.tick().await;
            let servers: Vec<_> = self.shared().servers.keys().copied().collect();
            for id in servers {
                let Some(files) = self.files(id) else {
                    continue;
                };
                let expired = tokio::task::spawn_blocking(move || files.expire_trash(now_ms()));
                match expired.await {
                    // A busy one is looked at again.
                    Ok(Ok(()) | Err(FileError::Busy)) => {}
                    Ok(Err(error)) => {
                        tracing::warn!(server = %id, %error, "could not expire its trash");
                    }
                    Err(error) => tracing::error!(server = %id, %error, "a task failed"),
                }
            }
        }
    }

    /// Puts the firewall rules back if anything took them away.
    async fn watch_firewall(self: Arc<Self>) {
        let mut every = tokio::time::interval(FIREWALL_CHECK);
        loop {
            every.tick().await;
            if let Err(problem) = self.engine.guard_network().await {
                tracing::error!(%problem, "the firewall rules are not in place");
            }
            // A server that cannot be read may still be in any of them.
            if !self.shared().unreadable.is_empty() {
                continue;
            }
            let pruned = self.engine.prune_private(|| {
                let shared = self.shared();
                shared.servers.values().filter_map(|h| h.network).collect()
            });
            if let Err(problem) = pruned.await {
                tracing::warn!(%problem, "unused private networks could not be removed");
            }
        }
    }
}

/// Checks `AKAGANE_MOUNTS`, which needs to know where Docker keeps its files.
async fn check_mounts(engine: &Engine) -> anyhow::Result<()> {
    let allowed = &engine.settings.mounts.0;
    if allowed.is_empty() {
        return Ok(());
    }
    let info = engine.docker.info().await;
    let docker = info
        .context("Docker did not say where its files are, to check AKAGANE_MOUNTS against")?
        .docker_root_dir
        .context("Docker named no data directory to check AKAGANE_MOUNTS against")?;
    mounts::check_allowed(allowed, &engine.settings.data_dir, docker.as_ref())
}

/// The namespace and network name end up in container names, labels and firewall rules.
fn plain_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

pub async fn run(mut settings: Settings, panel: Option<String>) -> anyhow::Result<()> {
    if !plain_name(&settings.namespace) || !plain_name(&settings.docker_network) {
        anyhow::bail!("--namespace and --docker-network take letters, digits, '-', '_' and '.'");
    }
    identity::create_data_dir(&settings.data_dir)?;
    // Docker needs absolute paths for what it mounts.
    settings.data_dir = settings.data_dir.canonicalize()?;
    let lock = std::fs::File::create(settings.data_dir.join("lock"))?;
    lock.try_lock()
        .context("another daemon is using this data directory")?;
    // What an earlier run said would be believed of this one.
    update::forget_welcome(&settings.data_dir)
        .context("could not remove the earlier welcome file")?;
    // Of the running program, though the file it was started from may be another by now.
    let build = tokio::task::spawn_blocking(|| update::sha256_of(Path::new("/proc/self/exe")))
        .await?
        .map(|hash| hash.to_vec())
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "could not read the daemon's own program");
            Vec::new()
        });
    let identity = identity::load(&settings)?;
    let store = Store::open(&settings.data_dir.join("state.db")).await?;
    let engine = Arc::new(Engine::connect(settings)?);
    // Before anything is touched: a list that is not allowed stops the daemon.
    check_mounts(&engine).await?;
    // First of all: the files a restore was putting in place are in the staging area.
    let unfinished = backups::finish_restores(&engine, &store).await?;
    let data = &engine.settings.data_dir;
    if unfinished.is_empty() {
        // What an earlier run was still writing when it stopped.
        tree::remove(&data.join("servers/.staging"))
            .context("could not remove the unfinished uploads")?;
    }
    backups::sweep(data).context("could not remove the unfinished backups")?;
    let node = Arc::new(Node {
        engine,
        store,
        console_changed: Arc::new(watch::Sender::new(())),
        scans: Semaphore::new(SCANS_AT_ONCE),
        requests: Semaphore::new(requests::AT_ONCE),
        archives: Semaphore::new(requests::ARCHIVES),
        imports: Semaphore::new(requests::IMPORTS),
        waiting: Arc::new(Semaphore::new(requests::WAITING)),
        long: Semaphore::new(requests::LONG_AT_ONCE),
        long_waiting: Arc::new(Semaphore::new(requests::LONG_WAITING)),
        reply_bytes: Arc::new(Semaphore::new(requests::REPLY_BYTES)),
        transfers: Semaphore::new(transfer::AT_ONCE),
        stopping: CancellationToken::new(),
        build,
        shared: Mutex::default(),
    });
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    // Servers that run are picked up even if this fails; starting one checks again.
    if let Err(problem) = node.engine.prepare().await {
        tracing::error!(%problem, "servers cannot be started until this is fixed");
    }
    for stored in node.store.servers().await? {
        match stored {
            Ok(stored) if unfinished.contains(&stored.id) => {
                let error = anyhow::anyhow!("a restore of its files could not be finished");
                node.set_aside(&stored.id.to_string(), &error);
            }
            Ok(stored) => {
                if let Err(error) = node.hold(stored.id, stored.spec, stored.record).await {
                    node.set_aside(&stored.id.to_string(), &error);
                }
            }
            Err((id, error)) => node.set_aside(&id, &error),
        }
    }
    node.restore_jobs().await?;
    tokio::spawn(node.clone().watch_disk());
    tokio::spawn(node.clone().watch_firewall());
    tokio::spawn(node.clone().watch_trash());
    // Before the panel is greeted, so that the first Hello already tells of it.
    sftp::start(&node).await;
    let panel = panel.unwrap_or_else(|| identity.panel.clone());
    let stopping = node.stopping.clone();
    tokio::select! {
        () = link::keep_connected(node, Arc::new(identity), panel) => {}
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
    stopping.cancel();
    // Leaving drops every task; containers run on without the daemon.
    tracing::info!("stopping; game servers keep running");
    Ok(())
}

#[cfg(test)]
mod tests {
    use kurogane_proto::v1::{Heartbeat, node_message};

    use super::{OUTBOX, Shared};

    #[test]
    fn a_panel_that_does_not_read_loses_the_connection() {
        let mut shared = Shared::default();
        let beat = || node_message::Message::Heartbeat(Heartbeat::default());
        let super::Queues {
            controls: mut queue,
            full,
            ..
        } = shared.connect();
        for _ in 0..OUTBOX {
            shared.tell(beat());
        }
        assert!(!full.is_cancelled());
        shared.tell(beat());
        assert!(full.is_cancelled());
        let waiting = std::iter::from_fn(|| queue.try_recv().ok()).count();
        assert_eq!(waiting, OUTBOX);
        assert!(queue.is_closed());
        // The next connection starts empty.
        let super::Queues {
            controls: mut queue,
            full,
            ..
        } = shared.connect();
        shared.tell(beat());
        assert!(queue.try_recv().is_ok() && !full.is_cancelled());
    }
}
