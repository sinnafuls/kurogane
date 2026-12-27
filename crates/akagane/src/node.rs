//! The daemon as a whole: its servers, what the panel is told, and the machine's numbers.

use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::Context as _;
use kurogane_proto::v1::{
    Command, CommandOutcome, CommandResult, Limits, NodeMessage, ServerSpec, ServerStatus,
    command::Action, node_message,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{Semaphore, mpsc, mpsc::error::TrySendError, oneshot, watch},
};
use uuid::Uuid;

use crate::{
    config::Settings,
    console::Console,
    docker::Engine,
    identity, link,
    server::{self, Message, Server, outcome},
    spec,
    store::{Record, Store},
    tree::{self, Usage},
};

const DISK_SCAN: Duration = Duration::from_secs(10);
const FIREWALL_CHECK: Duration = Duration::from_secs(5);
/// Measurements running at once, so that one huge tree does not delay the other servers.
const SCANS_AT_ONCE: usize = 4;

pub struct Held {
    mailbox: mpsc::Sender<Message>,
    pub console: Arc<Console>,
    pub status: ServerStatus,
    /// Set while the server is live.
    pub container: Option<String>,
    pub disk_bytes: u64,
    disk_limit: u64,
    /// Held while this server's files are measured, which is never done twice at once.
    scanning: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Default)]
pub struct Shared {
    pub servers: HashMap<Uuid, Held>,
    /// Where messages for the panel go, while it is connected.
    pub outbox: Option<mpsc::UnboundedSender<NodeMessage>>,
}

pub struct Node {
    pub engine: Arc<Engine>,
    pub store: Store,
    pub console_changed: Arc<watch::Sender<()>>,
    scans: Semaphore,
    shared: Mutex<Shared>,
}

impl Node {
    pub fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn send(&self, message: node_message::Message) {
        if let Some(outbox) = &self.shared().outbox {
            // Fails when the connection is ending; Hello will carry the state next time.
            let _ = outbox.send(NodeMessage {
                message: Some(message),
            });
        }
    }

    /// Takes in a server's state, and tells the panel when it changed.
    pub fn publish(&self, status: ServerStatus, container: Option<String>, limits: Option<Limits>) {
        let Ok(id) = Uuid::parse_str(&status.server_id) else {
            return;
        };
        let mut shared = self.shared();
        let Some(held) = shared.servers.get_mut(&id) else {
            return;
        };
        held.container = container;
        held.disk_limit = limits.unwrap_or_default().disk_bytes;
        if held.status == status {
            return;
        }
        held.status = status.clone();
        if let Some(outbox) = &shared.outbox {
            let _ = outbox.send(NodeMessage {
                message: Some(node_message::Message::Status(status)),
            });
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
        let held = Held {
            mailbox,
            console: console.clone(),
            status: server::status(id, &record),
            container: None,
            disk_bytes: 0,
            disk_limit: spec.limits.unwrap_or_default().disk_bytes,
            scanning: Arc::default(),
        };
        self.shared().servers.insert(id, held);
        tokio::spawn(Server::new(self.clone(), id, spec, record, console).run(receiver));
        Ok(())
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
        let path = self.engine.server_dir(id);
        tokio::task::spawn_blocking(move || tree::measure(&path))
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

    /// Puts the firewall rules back if anything took them away.
    async fn watch_firewall(self: Arc<Self>) {
        let mut every = tokio::time::interval(FIREWALL_CHECK);
        loop {
            every.tick().await;
            if let Err(problem) = self.engine.guard_network().await {
                tracing::error!(%problem, "the firewall rules are not in place");
            }
        }
    }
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
    let identity = identity::load(&settings)?;
    let store = Store::open(&settings.data_dir.join("state.db")).await?;
    let engine = Arc::new(Engine::connect(settings)?);
    let node = Arc::new(Node {
        engine,
        store,
        console_changed: Arc::new(watch::Sender::new(())),
        scans: Semaphore::new(SCANS_AT_ONCE),
        shared: Mutex::default(),
    });
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    // Servers that run are picked up even if this fails; starting one checks again.
    if let Err(problem) = node.engine.prepare().await {
        tracing::error!(%problem, "servers cannot be started until this is fixed");
    }
    for stored in node.store.servers().await? {
        node.hold(stored.id, stored.spec, stored.record).await?;
    }
    tokio::spawn(node.clone().watch_disk());
    tokio::spawn(node.clone().watch_firewall());
    let panel = panel.unwrap_or_else(|| identity.panel.clone());
    tokio::select! {
        () = link::keep_connected(node, identity, panel) => {}
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
    // Leaving drops every task; containers run on without the daemon.
    tracing::info!("stopping; game servers keep running");
    Ok(())
}
