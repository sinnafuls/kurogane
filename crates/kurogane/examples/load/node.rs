//! A node as the daemon behaves towards the panel: it enrols, holds one stream over mutual TLS,
//! sends a heartbeat every ten seconds, console lines as they come, and answers commands. It
//! reconnects with the daemon's own delays. See `crates/akagane/src/link.rs`.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, anyhow};
use kurogane_proto::v1::{
    CommandOutcome, CommandResult, ConsoleBatch, ConsoleLine, ConsoleSource, EnrollRequest,
    FileOutcome, FileResponse, Heartbeat, Hello, NodeMessage, NodeSystem, PowerAction, ServerState,
    ServerStats, ServerStatus, command::Action, node_gateway_client::NodeGatewayClient,
    node_message, panel_message,
};
use rcgen::{CertificateParams, KeyPair};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint, Identity};
use uuid::Uuid;

/// As in the daemon.
const HEARTBEAT: Duration = Duration::from_secs(10);
const BATCH_LINES: u64 = 200;
const KEPT_LINES: u64 = 1000;
/// The most the daemon lets one server write, which is what a noisy one does here.
const NOISY_PER_SECOND: u64 = 1000;
/// How often a quiet server writes a line.
const QUIET_EVERY: Duration = Duration::from_secs(10);
const TICK: Duration = Duration::from_millis(100);

struct Server {
    state: ServerState,
    started_at_ms: Option<i64>,
    /// The number of the last line written.
    written: u64,
    /// The number of the last line sent on this connection.
    sent: u64,
    noisy: bool,
}

#[derive(Default)]
pub struct Counts {
    pub welcomes: AtomicU64,
    pub ended: AtomicU64,
    pub applies: AtomicU64,
    pub installs: AtomicU64,
    pub powers: AtomicU64,
    pub others: AtomicU64,
    pub lines_sent: AtomicU64,
}

pub struct Node {
    pub id: Uuid,
    address: String,
    tls: ClientTlsConfig,
    servers: Mutex<HashMap<Uuid, Server>>,
    pub connected: AtomicBool,
    pub counts: Arc<Counts>,
}

pub fn now_ms() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}

fn endpoint(address: &str, tls: ClientTlsConfig) -> anyhow::Result<Endpoint> {
    Ok(Endpoint::from_shared(format!("https://{address}"))?.tls_config(tls)?)
}

fn pem(certificate: &[u8]) -> String {
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, certificate);
    format!("-----BEGIN CERTIFICATE-----\n{encoded}\n-----END CERTIFICATE-----\n")
}

/// Swaps the token for a certificate, as `akagane enroll` does.
pub async fn enroll(
    address: &str,
    authority_pem: &str,
    token: &str,
    counts: Arc<Counts>,
) -> anyhow::Result<Arc<Node>> {
    let tls = ClientTlsConfig::new()
        .ca_certificate(Certificate::from_pem(authority_pem))
        .domain_name("panel.kurogane.internal");
    let key = KeyPair::generate()?;
    let request = CertificateParams::default().serialize_request(&key)?;
    let channel = endpoint(address, tls.clone())?.connect().await?;
    let response = NodeGatewayClient::new(channel)
        .enroll(EnrollRequest {
            token: token.to_owned(),
            certificate_request: request.der().to_vec(),
        })
        .await?
        .into_inner();
    Ok(Arc::new(Node {
        id: response.node_id.parse()?,
        address: address.to_owned(),
        tls: tls.identity(Identity::from_pem(
            pem(&response.certificate),
            key.serialize_pem(),
        )),
        servers: Mutex::default(),
        connected: AtomicBool::new(false),
        counts,
    }))
}

fn wrap(message: node_message::Message) -> NodeMessage {
    NodeMessage {
        message: Some(message),
    }
}

fn status(id: Uuid, server: &Server) -> ServerStatus {
    ServerStatus {
        server_id: id.to_string(),
        state: server.state.into(),
        changed_at_ms: now_ms(),
        started_at_ms: server.started_at_ms,
        ..Default::default()
    }
}

/// As the daemon's: 1 to 30 seconds, doubling, with jitter.
fn delay(failures: u32) -> Duration {
    let full = (1000 * (1_u64 << failures.min(5))).min(30_000);
    let mut random = [0];
    let _ = getrandom::fill(&mut random);
    let jittered = full / 2 + full / 2 * u64::from(random[0]) / 255;
    Duration::from_millis(jittered.max(1000))
}

impl Node {
    fn servers(&self) -> MutexGuard<'_, HashMap<Uuid, Server>> {
        self.servers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes a server's console as talkative as the daemon allows.
    pub fn make_noisy(&self, server: Uuid) {
        if let Some(server) = self.servers().get_mut(&server) {
            server.noisy = true;
        }
    }

    pub async fn keep_connected(self: Arc<Self>) {
        let mut failures = 0;
        loop {
            let started = Instant::now();
            let ended = self.session().await;
            if self.connected.swap(false, Relaxed) {
                self.counts.ended.fetch_add(1, Relaxed);
            }
            if started.elapsed() > Duration::from_secs(60) {
                failures = 0;
            }
            if let Err(error) = ended
                && std::env::var_os("LOAD_VERBOSE").is_some()
            {
                eprintln!("node {}: {error:#}", self.id);
            }
            tokio::time::sleep(delay(failures)).await;
            failures += 1;
        }
    }

    fn hello(&self) -> Hello {
        Hello {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            system: Some(NodeSystem {
                os: "Debian 13".into(),
                arch: "x86_64".into(),
                cpu_cores: 64,
                memory_bytes: 256 << 30,
                disk_bytes: 4 << 40,
            }),
            servers: self
                .servers()
                .iter()
                .map(|(id, server)| status(*id, server))
                .collect(),
            ..Default::default()
        }
    }

    async fn session(self: &Arc<Self>) -> anyhow::Result<()> {
        let channel: Channel = endpoint(&self.address, self.tls.clone())?.connect().await?;
        let (send, messages) = mpsc::channel(256);
        send.send(wrap(node_message::Message::Hello(self.hello())))
            .await?;
        let mut inbound = NodeGatewayClient::new(channel)
            .connect(ReceiverStream::new(messages))
            .await?
            .into_inner();
        let first = inbound.message().await?.context("no welcome")?;
        let Some(panel_message::Message::Welcome(welcome)) = first.message else {
            return Err(anyhow!("not a welcome: {first:?}"));
        };
        {
            let mut servers = self.servers();
            for server in servers.values_mut() {
                // Without a place in the welcome, the daemon sends all it holds.
                server.sent = server.written.saturating_sub(KEPT_LINES);
            }
            for position in &welcome.consoles {
                if let Ok(id) = position.server_id.parse()
                    && let Some(server) = servers.get_mut(&id)
                {
                    server.sent = server.sent.max(position.last_seq);
                }
            }
        }
        self.connected.store(true, Relaxed);
        self.counts.welcomes.fetch_add(1, Relaxed);

        // Dropped, and so ended, with the session.
        let mut tasks = tokio::task::JoinSet::new();
        tasks.spawn(Arc::clone(self).heartbeats(send.clone()));
        tasks.spawn(Arc::clone(self).console(send.clone()));
        while let Some(received) = inbound.message().await? {
            match received.message {
                Some(panel_message::Message::Command(command)) => {
                    let id = command.server_id.parse()?;
                    for message in self.command(command.id, id, command.action) {
                        send.send(wrap(message)).await?;
                    }
                }
                // Nothing that is measured asks for files, so it is counted and refused.
                Some(panel_message::Message::File(request)) => {
                    self.counts.others.fetch_add(1, Relaxed);
                    send.send(wrap(node_message::Message::File(FileResponse {
                        request_id: request.id,
                        outcome: FileOutcome::Failed.into(),
                        detail: "not simulated".into(),
                        ..Default::default()
                    })))
                    .await?;
                }
                _ => {
                    self.counts.others.fetch_add(1, Relaxed);
                }
            }
        }
        Ok(())
    }

    /// The answer to a command, and what the server then does.
    fn command(
        &self,
        command_id: String,
        id: Uuid,
        action: Option<Action>,
    ) -> Vec<node_message::Message> {
        let mut servers = self.servers();
        let mut outcome = CommandOutcome::Accepted;
        let mut states = Vec::new();
        match action {
            Some(Action::Apply(_)) => {
                self.counts.applies.fetch_add(1, Relaxed);
                servers.entry(id).or_insert(Server {
                    state: ServerState::Created,
                    started_at_ms: None,
                    written: 0,
                    sent: 0,
                    noisy: false,
                });
            }
            Some(Action::Install(_)) => {
                self.counts.installs.fetch_add(1, Relaxed);
                states = vec![ServerState::Installing, ServerState::Offline];
            }
            Some(Action::Power(power)) => {
                self.counts.powers.fetch_add(1, Relaxed);
                states = match PowerAction::try_from(power) {
                    Ok(PowerAction::Start | PowerAction::Restart) => {
                        vec![ServerState::Starting, ServerState::Running]
                    }
                    _ => vec![ServerState::Stopping, ServerState::Offline],
                };
            }
            _ => {
                self.counts.others.fetch_add(1, Relaxed);
            }
        }
        let mut reports = Vec::new();
        match servers.get_mut(&id) {
            Some(server) => {
                for state in states {
                    server.state = state;
                    if state == ServerState::Running {
                        server.started_at_ms = Some(now_ms());
                        // A server that has run for a while holds a full console.
                        server.written = server.written.max(KEPT_LINES);
                    } else if state == ServerState::Offline {
                        server.started_at_ms = None;
                    }
                    reports.push(node_message::Message::Status(status(id, server)));
                }
            }
            None => outcome = CommandOutcome::UnknownServer,
        }
        let mut answer = vec![node_message::Message::Result(CommandResult {
            command_id,
            outcome: outcome.into(),
            detail: String::new(),
        })];
        answer.append(&mut reports);
        answer
    }

    async fn heartbeats(self: Arc<Self>, send: mpsc::Sender<NodeMessage>) {
        let mut every = tokio::time::interval(HEARTBEAT);
        let mut traffic = 0_u64;
        loop {
            every.tick().await;
            traffic += 100_000;
            let servers: Vec<ServerStats> = self
                .servers()
                .iter()
                .filter(|(_, server)| server.state == ServerState::Running)
                .map(|(id, _)| ServerStats {
                    server_id: id.to_string(),
                    cpu_percent: 12.5,
                    memory_bytes: 700 << 20,
                    network_received_bytes: traffic,
                    network_sent_bytes: traffic * 3,
                    disk_bytes: 2 << 30,
                })
                .collect();
            let beat = Heartbeat {
                cpu_percent: 250.0,
                memory_used_bytes: 24 << 30,
                disk_used_bytes: 200 << 30,
                servers,
            };
            if send
                .send(wrap(node_message::Message::Heartbeat(beat)))
                .await
                .is_err()
            {
                return;
            }
        }
    }

    async fn console(self: Arc<Self>, send: mpsc::Sender<NodeMessage>) {
        let mut every = tokio::time::interval(TICK);
        let quiet_ticks = u64::try_from(QUIET_EVERY.as_millis() / TICK.as_millis()).unwrap_or(1);
        let mut tick = 0_u64;
        loop {
            every.tick().await;
            tick += 1;
            let batches: Vec<ConsoleBatch> = self
                .servers()
                .iter_mut()
                .filter(|(_, server)| server.state == ServerState::Running)
                .filter_map(|(id, server)| {
                    if server.noisy {
                        server.written += NOISY_PER_SECOND / 10;
                    } else if (tick + u64::from(id.as_bytes()[15])).is_multiple_of(quiet_ticks) {
                        server.written += 1;
                    }
                    let first = server.sent.max(server.written.saturating_sub(KEPT_LINES)) + 1;
                    let last = server.written.min(first + BATCH_LINES - 1);
                    if first > server.written {
                        return None;
                    }
                    server.sent = last;
                    Some(ConsoleBatch {
                        server_id: id.to_string(),
                        lines: (first..=last)
                            .map(|seq| ConsoleLine {
                                seq,
                                at_ms: now_ms(),
                                source: ConsoleSource::Server.into(),
                                text: format!(
                                    "[12:00:00] [Server thread/INFO]: line {seq}: a player moved \
                                     too quickly, and the server says so at some length"
                                ),
                            })
                            .collect(),
                    })
                })
                .collect();
            for batch in batches {
                let lines = batch.lines.len() as u64;
                if send
                    .send(wrap(node_message::Message::Console(batch)))
                    .await
                    .is_err()
                {
                    return;
                }
                self.counts.lines_sent.fetch_add(lines, Relaxed);
            }
        }
    }
}
