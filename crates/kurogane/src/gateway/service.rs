//! The calls of the node protocol.

use std::{
    net::IpAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use kurogane_core::network;
use kurogane_db::{DbError, nodes};
use kurogane_proto::v1::{
    BackupUrl, BackupUrlRequest, Chunk, DownloadPart, DownloadRequest, EnrollRequest,
    EnrollResponse, Hello, NodeMessage, PanelMessage, Welcome, chunk, node_gateway_server,
    node_message, panel_message,
};
use rcgen::CertificateSigningRequestParams;
use tokio::sync::{Semaphore, mpsc};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming};
use uuid::Uuid;

use super::{
    authority::{Authority, fingerprint},
    daemons::{self, Downloads},
    listener::Peer,
    sftp, token,
    transfers::{OPEN_WITHIN, Wire},
};
use crate::{
    AppState,
    auth::limiter::{Account, RateLimiter},
    backups,
    hub::{Connection, Hub},
};

const HELLO_DEADLINE: Duration = Duration::from_secs(10);
/// A node that takes nothing for this long has stopped reading.
const SEND_DEADLINE: Duration = Duration::from_secs(10);
/// How long the reason for ending a stream gets to leave.
const FLUSH: Duration = Duration::from_millis(500);
const SEEN_EVERY: Duration = Duration::from_secs(30);
const MAX_MOUNTS: usize = 100;
const MAX_TEXT_CHARS: usize = 64;
/// Addresses signed at once for one node, which asks for one at a time for each of its jobs.
const SIGNING: usize = 16;
const PANEL_VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct Gateway {
    pub state: AppState,
    pub authority: Arc<Authority>,
    /// Failed enrolments, apart from failed sign-ins.
    pub failures: RateLimiter,
    pub sftp: Arc<sftp::Gate>,
    pub(super) downloads: Arc<Downloads>,
}

/// One text for every bad token, so that nothing can be learnt from it.
fn bad_token() -> Status {
    Status::unauthenticated("The token is not valid. It may have been used or have expired.")
}

fn bad_certificate() -> Status {
    Status::unauthenticated("This certificate does not belong to a node.")
}

fn internal(cause: &dyn std::fmt::Display) -> Status {
    tracing::error!(%cause, "a node call failed");
    Status::internal("Something went wrong on the panel. Its log has the details.")
}

fn database(error: DbError) -> Status {
    internal(&error)
}

fn peer<T>(request: &Request<T>) -> Result<Peer, Status> {
    request
        .extensions()
        .get::<Peer>()
        .cloned()
        .ok_or_else(|| internal(&"a call without its connection"))
}

#[tonic::async_trait]
impl node_gateway_server::NodeGateway for Gateway {
    async fn enroll(
        &self,
        request: Request<EnrollRequest>,
    ) -> Result<Response<EnrollResponse>, Status> {
        let address = peer(&request)?.address();
        let account = Account::unknown(&address.to_string());
        let attempt = self
            .failures
            .reserve(account, address, Instant::now())
            .map_err(|wait| {
                Status::resource_exhausted(format!(
                    "Too many failed attempts. Try again in {wait} seconds."
                ))
            })?;
        match self.redeem(request.into_inner(), address).await {
            Ok(response) => {
                self.failures.succeeded(attempt);
                tracing::info!(node_id = %response.node_id, %address, "a node enrolled");
                Ok(Response::new(response))
            }
            Err(status) => {
                if status.code() == tonic::Code::Internal {
                    self.failures.abandoned(attempt);
                }
                Err(status)
            }
        }
    }

    type TransferStream = ReceiverStream<Result<Chunk, Status>>;

    async fn transfer(
        &self,
        request: Request<Streaming<Chunk>>,
    ) -> Result<Response<Self::TransferStream>, Status> {
        let peer = peer(&request)?;
        let (node_id, certificate) = self.node_of(&peer).await?;
        let (out, receiver) = mpsc::channel(2);
        let transfers = self.state.transfers.clone();
        let mut inbound = request.into_inner();
        // The answer starts now, so a node may wait for it before it sends `start`.
        tokio::spawn(async move {
            let first = tokio::time::timeout(OPEN_WITHIN, inbound.message()).await;
            let start = match first {
                Ok(Ok(Some(Chunk {
                    chunk: Some(chunk::Chunk::Start(start)),
                }))) => Uuid::parse_str(&start.transfer_id).ok(),
                _ => None,
            };
            let Some(waiting) = start.and_then(|id| transfers.claim(id, node_id)) else {
                let refused = Status::permission_denied("This panel asked for no such transfer.");
                let _ = out.try_send(Err(refused));
                return;
            };
            // The request may have given up in this instant; then the stream just ends.
            let _ = waiting.send(Wire {
                inbound,
                out,
                certificate,
                _serving: peer.serving(),
            });
        });
        Ok(Response::new(ReceiverStream::new(receiver)))
    }

    type DownloadStream = ReceiverStream<Result<DownloadPart, Status>>;

    // The daemon's version is not asked for: one that is too old to connect has to be able to
    // update.
    async fn download(
        &self,
        request: Request<DownloadRequest>,
    ) -> Result<Response<Self::DownloadStream>, Status> {
        let peer = peer(&request)?;
        let (node_id, _) = self.node_of(&peer).await?;
        let arch = request.into_inner().arch;
        let build = self.state.hub.daemon(&arch).ok_or_else(|| {
            Status::not_found("This panel has no daemon build for this node's processor.")
        })?;
        let slot = self.downloads.slot(node_id).ok_or_else(|| {
            Status::resource_exhausted("Too many downloads are running. Try again shortly.")
        })?;
        let (out, receiver) = mpsc::channel(2);
        let stopping = self.state.stopping.subscribe();
        tokio::spawn(daemons::send(
            build.clone(),
            out,
            stopping,
            peer.serving(),
            slot,
        ));
        Ok(Response::new(ReceiverStream::new(receiver)))
    }

    type ConnectStream = ReceiverStream<Result<PanelMessage, Status>>;

    async fn connect(
        &self,
        request: Request<Streaming<NodeMessage>>,
    ) -> Result<Response<Self::ConnectStream>, Status> {
        let peer = peer(&request)?;
        let (node_id, certificate) = self.node_of(&peer).await?;
        let (sender, receiver) = mpsc::channel(16);
        let session = Session {
            state: self.state.clone(),
            node_id,
            certificate,
            peer,
            out: sender,
            sftp: self.sftp.clone(),
        };
        // The answer starts now, so a node may wait for it before it sends Hello.
        tokio::spawn(session.run(request.into_inner()));
        Ok(Response::new(ReceiverStream::new(receiver)))
    }
}

impl Gateway {
    /// The node whose current certificate the connection presented, and that fingerprint.
    async fn node_of(&self, peer: &Peer) -> Result<(Uuid, [u8; 32]), Status> {
        let certificate = peer.certificate().ok_or_else(bad_certificate)?;
        let node_id = nodes::find_by_fingerprint(&self.state.db, &certificate)
            .await
            .map_err(database)?
            .ok_or_else(bad_certificate)?;
        Ok((node_id, certificate))
    }

    async fn redeem(
        &self,
        request: EnrollRequest,
        address: IpAddr,
    ) -> Result<EnrollResponse, Status> {
        let hash =
            token::hash_of(&request.token, &self.authority.fingerprint()).ok_or_else(bad_token)?;
        let csr = CertificateSigningRequestParams::from_der(&request.certificate_request.into())
            .map_err(|_| Status::invalid_argument("The certificate request cannot be read."))?;
        let redemption = nodes::redeem(&self.state.db, &hash)
            .await
            .map_err(database)?
            .ok_or_else(bad_token)?;
        let node_id = redemption.node_id;
        // Nothing but the key is taken from the request.
        let certificate = self
            .authority
            .node_certificate(node_id, &csr.public_key)
            .map_err(|error| internal(&error))?;
        redemption
            .complete(&fingerprint(&certificate), address.to_string())
            .await
            .map_err(database)?;
        Ok(EnrollResponse {
            node_id: node_id.to_string(),
            certificate: certificate.to_vec(),
        })
    }
}

struct Session {
    state: AppState,
    node_id: Uuid,
    certificate: [u8; 32],
    peer: Peer,
    out: mpsc::Sender<Result<PanelMessage, Status>>,
    sftp: Arc<sftp::Gate>,
}

/// Tells the hub that the connection is gone, however it ends.
struct Open {
    hub: Arc<Hub>,
    connection: Connection,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.hub.closed(&self.connection);
    }
}

impl Session {
    async fn run(self, inbound: Streaming<NodeMessage>) {
        let node_id = self.node_id;
        if let Err(status) = self.serve(inbound).await {
            tracing::info!(%node_id, reason = status.message(), "a node's connection ended");
            // The node may no longer be reading.
            let _ = self.out.try_send(Err(status));
        }
    }

    async fn serve(&self, mut inbound: Streaming<NodeMessage>) -> Result<(), Status> {
        let hello = self.hello(&mut inbound).await?;
        if !supported(&hello.version, PANEL_VERSION) {
            return Err(Status::failed_precondition(format!(
                "This panel is version {PANEL_VERSION} and does not support this daemon. Update \
                 the daemon."
            )));
        }
        let system = system(&hello);
        // Before the hub hears anything: the certificate may have gone while Hello was awaited.
        let current = nodes::connected(&self.state.db, self.node_id, &self.certificate, &system)
            .await
            .map_err(database)?;
        if !current {
            return Err(bad_certificate());
        }
        let serving = self.peer.serving();
        let hub = self.state.hub.clone();
        let connection = hub.connect(self.node_id, hello).await;
        let mut open = Open { hub, connection };
        // And again after registering: a revoke since the check above may have found nothing
        // to disconnect. A later one ends the registered connection.
        let current = nodes::find_by_fingerprint(&self.state.db, &self.certificate)
            .await
            .map_err(database)?;
        if current != Some(self.node_id) {
            open.hub.disconnect(self.node_id).await;
            return Err(bad_certificate());
        }
        tracing::info!(node_id = %self.node_id, version = %system.version, "a node connected");

        let welcome = Welcome {
            version: PANEL_VERSION.to_owned(),
            consoles: open.connection.consoles.clone(),
        };
        self.send(PanelMessage {
            message: Some(panel_message::Message::Welcome(welcome)),
        })
        .await?;

        let desk = sftp::Desk::new(
            self.state.clone(),
            self.sftp.clone(),
            self.node_id,
            self.out.clone(),
        );
        let signing = Arc::new(Semaphore::new(SIGNING));
        let mut heard = Instant::now();
        let mut every = tokio::time::interval(SEEN_EVERY);
        // Held until the goodbye is out, which the panel waits for when it stops.
        let mut stopping = self.state.stopping.subscribe();
        let ended = loop {
            tokio::select! {
                message = inbound.message() => match message {
                    Ok(Some(message)) => {
                        heard = Instant::now();
                        match message.message {
                            Some(node_message::Message::SftpLogin(login)) => desk.login(login),
                            Some(node_message::Message::SftpRenew(renew)) => desk.renew(renew),
                            Some(node_message::Message::BackupUrl(request)) => {
                                self.sign(&signing, request);
                            }
                            message => {
                                let message = NodeMessage { message };
                                open.hub.received(&open.connection, message).await;
                            }
                        }
                    }
                    Ok(None) => break Ok(()),
                    Err(status) => break Err(status),
                },
                message = open.connection.messages.recv() => match message {
                    Some(message) => {
                        if let Err(status) = self.send(message).await {
                            break Err(status);
                        }
                    }
                    None => break Err(Status::aborted("The panel closed this connection.")),
                },
                _ = every.tick() => match self.seen(heard).await {
                    Ok(true) => {}
                    // Revoked without the hub hearing of it.
                    Ok(false) => open.hub.disconnect(self.node_id).await,
                    Err(error) => tracing::warn!(%error, "could not record that a node is there"),
                },
                () = self.out.closed() => break Ok(()),
                () = async { let _ = stopping.wait_for(|stopping| *stopping).await; } => {
                    break Err(Status::unavailable("The panel is stopping."));
                }
            }
        };
        if let Err(error) = self.seen(heard).await {
            tracing::warn!(%error, "could not record when a node was last there");
        }
        // Why it ended is sent while the connection is still held open.
        if let Err(status) = &ended {
            let _ = self.out.try_send(Err(status.clone()));
            tracing::info!(node_id = %self.node_id, reason = status.message(), "a node's connection ended");
            let _ = tokio::time::timeout(FLUSH, self.out.closed()).await;
        }
        drop(serving);
        Ok(())
    }

    /// Answers a node that needs an address in storage, without holding up its other messages.
    fn sign(&self, signing: &Arc<Semaphore>, request: BackupUrlRequest) {
        let permit = signing.clone().try_acquire_owned();
        let (state, node_id, out) = (self.state.clone(), self.node_id, self.out.clone());
        tokio::spawn(async move {
            let answer = if permit.is_ok() {
                backups::signed_url(&state, node_id, &request).await
            } else {
                Some(BackupUrl {
                    id: request.id,
                    ..Default::default()
                })
            };
            if let Some(answer) = answer {
                let message = Some(panel_message::Message::BackupUrl(answer));
                let _ = tokio::time::timeout(SEND_DEADLINE, out.send(Ok(PanelMessage { message })))
                    .await;
            }
        });
    }

    async fn hello(&self, inbound: &mut Streaming<NodeMessage>) -> Result<Hello, Status> {
        let first = tokio::time::timeout(HELLO_DEADLINE, inbound.message())
            .await
            .map_err(|_| Status::deadline_exceeded("No Hello arrived."))??;
        match first.and_then(|message| message.message) {
            Some(node_message::Message::Hello(hello)) => Ok(hello),
            _ => Err(Status::invalid_argument("The first message must be Hello.")),
        }
    }

    async fn send(&self, message: PanelMessage) -> Result<(), Status> {
        match tokio::time::timeout(SEND_DEADLINE, self.out.send(Ok(message))).await {
            Ok(Ok(())) => Ok(()),
            _ => Err(Status::aborted("The node stopped reading.")),
        }
    }

    async fn seen(&self, heard: Instant) -> Result<bool, DbError> {
        nodes::seen(
            &self.state.db,
            self.node_id,
            &self.certificate,
            heard.elapsed().as_secs_f64(),
        )
        .await
    }
}

/// The same major version as the panel, and at most one minor version behind it.
fn supported(daemon: &str, panel: &str) -> bool {
    fn parse(version: &str) -> Option<(u64, u64)> {
        let release = version.split(['-', '+']).next()?;
        let mut parts = release.split('.').map(|part| part.parse::<u64>().ok());
        let parsed = (parts.next()??, parts.next()??);
        parts.next()??;
        parts.next().is_none().then_some(parsed)
    }
    match (parse(daemon), parse(panel)) {
        (Some((major, minor)), Some((ours, latest))) => {
            major == ours && minor >= latest.saturating_sub(1)
        }
        _ => false,
    }
}

/// What the node says about itself, cut down to what can be stored.
fn system(hello: &Hello) -> nodes::System {
    fn text(value: &str) -> String {
        value
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_TEXT_CHARS)
            .collect()
    }
    fn number(value: u64) -> i64 {
        i64::try_from(value).unwrap_or(i64::MAX)
    }
    let system = hello.system.clone().unwrap_or_default();
    let sftp = hello.sftp.as_ref().and_then(|sftp| {
        let port = u16::try_from(sftp.port).ok().filter(|port| *port != 0)?;
        // A SHA-256 in unpadded base64 is 43 characters.
        let digest = sftp.host_key_fingerprint.strip_prefix("SHA256:")?;
        let base64 = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/';
        (digest.len() == 43 && digest.bytes().all(base64)).then(|| nodes::Sftp {
            port,
            host_key: sftp.host_key_fingerprint.clone(),
        })
    });
    nodes::System {
        sftp,
        private_networks: hello.private_networks,
        // Kept as written, as a mount's source has to match one exactly.
        mounts: hello
            .mounts
            .iter()
            .filter(|path| network::valid_source(path))
            .take(MAX_MOUNTS)
            .cloned()
            .collect(),
        version: text(&hello.version),
        os: text(&system.os),
        arch: text(&system.arch),
        cpu_cores: i32::try_from(system.cpu_cores).unwrap_or(i32::MAX),
        memory_bytes: number(system.memory_bytes),
        disk_bytes: number(system.disk_bytes),
    }
}

#[cfg(test)]
mod tests {
    use kurogane_proto::v1::{Hello, NodeSystem};

    use super::{supported, system};

    #[test]
    fn daemons_may_be_one_minor_version_behind() {
        for good in ["1.4.0", "1.3.9", "1.5.0", "1.4.1-rc.1", "1.3.0+build"] {
            assert!(supported(good, "1.4.0"), "{good}");
        }
        for bad in ["1.2.9", "0.4.0", "2.4.0", "1.4", "1.4.0.0", "v1.4.0", ""] {
            assert!(!supported(bad, "1.4.0"), "{bad}");
        }
        assert!(supported("0.0.1", "0.1.0"));
    }

    #[test]
    fn absurd_values_are_cut_to_size() {
        let stored = system(&Hello {
            version: "0.1.0".into(),
            system: Some(NodeSystem {
                os: format!("a\0\n{}", "é".repeat(1000)),
                arch: String::new(),
                cpu_cores: u32::MAX,
                memory_bytes: u64::MAX,
                disk_bytes: 5,
            }),
            servers: Vec::new(),
            ..Default::default()
        });
        assert_eq!(stored.os.chars().count(), 64);
        assert!(!stored.os.contains(['\0', '\n']));
        assert_eq!(stored.cpu_cores, i32::MAX);
        assert_eq!((stored.memory_bytes, stored.disk_bytes), (i64::MAX, 5));
    }
}
