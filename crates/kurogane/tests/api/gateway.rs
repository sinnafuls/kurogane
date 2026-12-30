//! The node gateway over TLS with a real gRPC client, from `docs/nodes.md` and `node.proto`.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU16, Ordering},
    },
    time::Duration,
};

use axum::http::Method;
use base64::{Engine, engine::general_purpose::STANDARD};
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{
    Command, CommandOutcome, CommandResult, ConsoleBatch, ConsoleLine, ConsoleSource,
    EnrollRequest, Heartbeat, Hello, NodeMessage, NodeSystem, ServerStats, Welcome,
    command::Action, node_gateway_client::NodeGatewayClient, node_message::Message, panel_message,
};
use rustls::{
    ClientConfig, DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use tokio::{net::TcpStream, sync::mpsc, sync::watch, task::JoinHandle, time::timeout};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{
    Code, Status,
    transport::{Certificate, Channel, ClientTlsConfig, Endpoint, Identity},
};
use uuid::Uuid;

use crate::{fleet::*, support::*};

const PANEL_NAME: &str = "panel.kurogane.internal";

/// A port that nothing listens on, never the same twice in one run. It is below the range the
/// system picks from by itself, so no other socket is given it before the panel takes it.
pub fn free_port() -> u16 {
    static TRIED: AtomicU16 = AtomicU16::new(0);
    // Each run of the tests starts elsewhere, so that two at once stay apart.
    let base = 10_000 + u16::try_from(std::process::id() % 100).expect("under 100") * 200;
    loop {
        let port = base + TRIED.fetch_add(1, Ordering::Relaxed);
        assert!(port < 32_000, "no port left");
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// A panel whose node listener is on a port the test knows.
pub async fn listening(pool: &PgPool) -> (Fleet, u16) {
    let data = tempfile::tempdir().expect("data");
    let mut config = fleet_config(&data);
    let port = free_port();
    config.node_listen = format!("127.0.0.1:{port}").parse().expect("address");
    (Fleet::with(pool, data, config).await, port)
}

// The build has no other provider, and what rustls warns of does not matter to a test.
#[expect(deprecated)]
fn ring_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Accepts any chain: the test looks at what was sent, and checks it itself.
#[derive(Debug)]
struct AnyChain;

impl ServerCertVerifier for AnyChain {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ring_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// The certificates the node listener sends, in order.
async fn chain(
    port: u16,
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> std::io::Result<Vec<CertificateDer<'static>>> {
    let mut config = ClientConfig::builder_with_provider(Arc::new(ring_provider()))
        .with_protocol_versions(versions)
        .expect("protocol versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyChain))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let tcp = TcpStream::connect(("127.0.0.1", port)).await?;
    let name = ServerName::try_from(PANEL_NAME).expect("name");
    let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await?;
    let sent = tls.get_ref().1.peer_certificates().expect("certificates");
    Ok(sent.iter().map(|der| der.clone().into_owned()).collect())
}

pub fn pem(label: &str, der: &[u8]) -> String {
    let text = STANDARD.encode(der);
    let lines: Vec<&str> = text
        .as_bytes()
        .chunks(64)
        .map(|chunk| std::str::from_utf8(chunk).expect("ASCII"))
        .collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What a node keeps after enrolling.
#[derive(Clone)]
pub struct Credentials {
    pub node_id: Uuid,
    pub certificate: Vec<u8>,
    pub key: String,
}

/// A node's view of the panel: the address, and the authority it pinned.
#[derive(Clone)]
pub struct Target {
    port: u16,
    authority: Vec<u8>,
}

impl Target {
    /// The same panel at another port.
    pub fn at(self, port: u16) -> Self {
        Self { port, ..self }
    }

    /// Accepts the panel only if its chain ends in the authority the token names.
    async fn pinned(port: u16, token: &str) -> Self {
        let sent = chain(port, rustls::ALL_VERSIONS)
            .await
            .expect("a TLS handshake");
        let authority = sent.last().expect("a certificate").to_vec();
        let named = token.rsplit('_').next().expect("fingerprint");
        assert_eq!(hex(&Sha256::digest(&authority)), named);
        Self { port, authority }
    }

    pub async fn channel(&self, identity: Option<Identity>) -> Result<Channel, Status> {
        let mut tls = ClientTlsConfig::new()
            .ca_certificate(Certificate::from_pem(pem("CERTIFICATE", &self.authority)))
            .domain_name(PANEL_NAME);
        if let Some(identity) = identity {
            tls = tls.identity(identity);
        }
        let endpoint = Endpoint::from_shared(format!("https://127.0.0.1:{}", self.port))
            .and_then(|endpoint| endpoint.tls_config(tls))
            .map_err(|error| Status::internal(format!("bad endpoint: {error}")))?;
        timeout(SOON, endpoint.connect())
            .await
            .map_err(|_| Status::deadline_exceeded("the panel did not finish the handshake"))?
            .map_err(|error| Status::unavailable(format!("{error:?}")))
    }

    async fn enroll(&self, token: &str) -> Result<Credentials, Status> {
        let key = rcgen::KeyPair::generate().expect("key");
        let request = rcgen::CertificateParams::new(Vec::<String>::new())
            .expect("parameters")
            .serialize_request(&key)
            .expect("request");
        self.send_enroll(token, request.der().to_vec(), key.serialize_pem())
            .await
    }

    async fn send_enroll(
        &self,
        token: &str,
        certificate_request: Vec<u8>,
        key: String,
    ) -> Result<Credentials, Status> {
        let mut client = NodeGatewayClient::new(self.channel(None).await?);
        let request = EnrollRequest {
            token: token.to_owned(),
            certificate_request,
        };
        let reply = timeout(SOON, client.enroll(request))
            .await
            .expect("an answer")?
            .into_inner();
        Ok(Credentials {
            node_id: Uuid::parse_str(&reply.node_id).expect("a node ID"),
            certificate: reply.certificate,
            key,
        })
    }

    /// Opens the stream, sends `hello` and waits for the `Welcome`.
    async fn connect(
        &self,
        credentials: Option<&Credentials>,
        hello: Hello,
    ) -> Result<Wire, Status> {
        let identity = credentials.map(|own| {
            Identity::from_pem(pem("CERTIFICATE", &own.certificate), own.key.as_bytes())
        });
        let mut client = NodeGatewayClient::new(self.channel(identity).await?);
        let (sender, receiver) = mpsc::channel(64);
        sender
            .try_send(wrap(Message::Hello(hello)))
            .expect("room for the hello");
        let mut inbound = timeout(SOON, client.connect(ReceiverStream::new(receiver)))
            .await
            .expect("an answer")?
            .into_inner();
        let first = timeout(SOON, inbound.message())
            .await
            .expect("a welcome or a refusal")?
            .ok_or_else(|| Status::unknown("closed before the welcome"))?;
        let welcome = match first.message {
            Some(panel_message::Message::Welcome(welcome)) => welcome,
            other => panic!("the first message is not a welcome: {other:?}"),
        };

        let (seen, commands) = watch::channel(Vec::<Command>::new());
        let task = tokio::spawn({
            let sender = sender.clone();
            async move {
                while let Ok(Some(message)) = inbound.message().await {
                    let Some(panel_message::Message::Command(command)) = message.message else {
                        continue;
                    };
                    let outcome = match command.action {
                        Some(Action::Delete(_)) => CommandOutcome::UnknownServer,
                        _ => CommandOutcome::Accepted,
                    };
                    let result = CommandResult {
                        command_id: command.id.clone(),
                        outcome: outcome.into(),
                        detail: String::new(),
                    };
                    seen.send_modify(|all| all.push(command));
                    if sender.send(wrap(Message::Result(result))).await.is_err() {
                        break;
                    }
                }
                // Dropping `seen` tells the test that the panel ended the stream.
            }
        });
        Ok(Wire {
            sender,
            welcome,
            commands,
            task,
        })
    }
}

fn wrap(message: Message) -> NodeMessage {
    NodeMessage {
        message: Some(message),
    }
}

fn hello() -> Hello {
    Hello {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        system: Some(NodeSystem {
            os: "Debian 13".to_owned(),
            arch: "x86_64".to_owned(),
            cpu_cores: 4,
            memory_bytes: 16 * GIB as u64,
            disk_bytes: 200 * GIB as u64,
        }),
        servers: Vec::new(),
        ..Default::default()
    }
}

/// One open stream.
struct Wire {
    sender: mpsc::Sender<NodeMessage>,
    welcome: Welcome,
    commands: watch::Receiver<Vec<Command>>,
    task: JoinHandle<()>,
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Wire {
    async fn send(&self, message: Message) {
        self.sender
            .send(wrap(message))
            .await
            .expect("the stream is open");
    }

    async fn report(&self, server: Uuid, state: State) {
        self.send(Message::Status(FakeNode::status(server, state)))
            .await;
    }

    async fn commanded(&self, server: Uuid, wanted: &str) {
        let mut commands = self.commands.clone();
        let server = server.to_string();
        timeout(SOON, async {
            loop {
                let found = commands
                    .borrow_and_update()
                    .iter()
                    .any(|command| command.server_id == server && kind(command) == wanted);
                if found {
                    return;
                }
                commands.changed().await.expect("the stream is open");
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {wanted} command for {server}"));
    }

    async fn ended(&self) -> bool {
        let mut commands = self.commands.clone();
        timeout(SOON, async { while commands.changed().await.is_ok() {} })
            .await
            .is_ok()
    }
}

/// Makes a node through the API and enrols it over the network.
pub async fn enrolled(fleet: &Fleet, port: u16, name: &str) -> (Target, Credentials, String) {
    let created = fleet.new_node(name).await;
    let token = created["enrollment"]["token"].as_str().expect("token");
    let target = Target::pinned(port, token).await;
    let credentials = target.enroll(token).await.expect("enrolment");
    assert_eq!(credentials.node_id, uuid(&created["node"]["id"]));
    (target, credentials, token.to_owned())
}

async fn stored_fingerprint(pool: &PgPool, node: Uuid) -> Option<Vec<u8>> {
    sqlx::query_scalar("SELECT certificate_fingerprint FROM nodes WHERE id = $1")
        .bind(node)
        .fetch_one(pool)
        .await
        .expect("node")
}

fn assert_refused<T>(result: Result<T, Status>, code: Code) -> Status {
    match result {
        Ok(_) => panic!("accepted, expected {code:?}"),
        Err(status) => {
            assert_eq!(status.code(), code, "{status:?}");
            status
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_listener_sends_its_leaf_and_then_the_authority_the_token_names(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let created = fleet.new_node("london-01").await;
    let token = created["enrollment"]["token"].as_str().expect("token");

    let sent = chain(port, rustls::ALL_VERSIONS).await.expect("handshake");

    assert_eq!(sent.len(), 2, "leaf and authority");
    assert_eq!(
        hex(&Sha256::digest(&sent[1])),
        token.rsplit('_').next().expect("fingerprint")
    );
    assert_ne!(sent[0], sent[1]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_tls_1_3_is_accepted(pool: PgPool) {
    let (_fleet, port) = listening(&pool).await;

    assert!(chain(port, &[&rustls::version::TLS13]).await.is_ok());
    let old = chain(port, &[&rustls::version::TLS12]).await;
    assert!(old.is_err(), "TLS 1.2 was accepted");
}

#[cfg(unix)]
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_the_panel_keeps_in_its_data_directory_is_private(pool: PgPool) {
    use std::os::unix::fs::PermissionsExt;

    let (fleet, _port) = listening(&pool).await;

    let mut pending = vec![fleet.data.path().to_path_buf()];
    let mut files = 0;
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory).expect("read") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            files += 1;
            let mode = std::fs::metadata(&path)
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "{} has mode {mode:o}", path.display());
        }
    }
    assert!(files > 0, "the authority is kept in KUROGANE_DATA_DIR");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_token_enrols_its_node(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;

    let (_, credentials, _) = enrolled(&fleet, port, "london-01").await;

    assert_eq!(
        stored_fingerprint(&pool, credentials.node_id).await,
        Some(Sha256::digest(&credentials.certificate).to_vec())
    );
    assert_eq!(fleet.count("node_enrollments").await, 0);
    let node = fleet
        .read(&format!("/admin/nodes/{}", credentials.node_id))
        .await;
    assert_eq!(node["state"], "offline", "enrolled but not yet connected");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn used_expired_replaced_and_invented_tokens_get_the_same_refusal(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let (target, _, used) = enrolled(&fleet, port, "used").await;
    let mut refusals = vec![assert_refused(
        target.enroll(&used).await,
        Code::Unauthenticated,
    )];

    let expired = fleet.new_node("expired").await;
    sqlx::query("UPDATE node_enrollments SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .expect("expire");
    let token = expired["enrollment"]["token"].as_str().expect("token");
    refusals.push(assert_refused(
        target.enroll(token).await,
        Code::Unauthenticated,
    ));

    let replaced = fleet.new_node("replaced").await;
    let id = uuid(&replaced["node"]["id"]);
    let reply = fleet
        .request(
            Method::POST,
            &format!("/admin/nodes/{id}/enrollment"),
            Some(&fleet.admin),
            None,
        )
        .await;
    assert_eq!(reply.status, 201, "{reply:?}");
    let old = replaced["enrollment"]["token"].as_str().expect("token");
    refusals.push(assert_refused(
        target.enroll(old).await,
        Code::Unauthenticated,
    ));

    let deleted = fleet.new_node("deleted").await;
    let reply = fleet
        .request(
            Method::DELETE,
            &format!("/admin/nodes/{}", uuid(&deleted["node"]["id"])),
            Some(&fleet.admin),
            None,
        )
        .await;
    assert_eq!(reply.status, 204, "{reply:?}");
    let gone = deleted["enrollment"]["token"].as_str().expect("token");
    refusals.push(assert_refused(
        target.enroll(gone).await,
        Code::Unauthenticated,
    ));

    let fingerprint = used.rsplit('_').next().expect("fingerprint");
    for invented in [
        format!("kgn_{}_{fingerprint}", "0".repeat(64)),
        "kgn_".to_owned(),
        String::new(),
        "a".repeat(10_000),
    ] {
        refusals.push(assert_refused(
            target.enroll(&invented).await,
            Code::Unauthenticated,
        ));
    }

    for refusal in &refusals {
        assert_eq!(refusal.message(), refusals[0].message(), "{refusal:?}");
    }
    // The token that replaced the old one still works.
    let new = reply_token(&fleet, id).await;
    assert_eq!(target.enroll(&new).await.expect("enrol").node_id, id);
}

/// A fresh token for a node that has not enrolled.
async fn reply_token(fleet: &Fleet, node: Uuid) -> String {
    let reply = fleet
        .request(
            Method::POST,
            &format!("/admin/nodes/{node}/enrollment"),
            Some(&fleet.admin),
            None,
        )
        .await;
    assert_eq!(reply.status, 201, "{reply:?}");
    reply.json()["token"].as_str().expect("token").to_owned()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn one_token_used_twice_at_once_gives_one_certificate(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    for round in 0..5 {
        let created = fleet.new_node(&format!("node-{round}")).await;
        let token = created["enrollment"]["token"].as_str().expect("token");
        let target = Target::pinned(port, token).await;

        let (first, second) = tokio::join!(target.enroll(token), target.enroll(token));

        let accepted: Vec<&Credentials> = [&first, &second]
            .into_iter()
            .filter_map(|result| result.as_ref().ok())
            .collect();
        assert_eq!(accepted.len(), 1, "round {round}");
        assert_eq!(
            stored_fingerprint(&pool, accepted[0].node_id).await,
            Some(Sha256::digest(&accepted[0].certificate).to_vec())
        );
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_request_that_is_not_a_certificate_request_enrols_nothing(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let created = fleet.new_node("london-01").await;
    let token = created["enrollment"]["token"].as_str().expect("token");
    let target = Target::pinned(port, token).await;

    let result = target
        .send_enroll(token, b"not DER".to_vec(), String::new())
        .await;

    assert!(result.is_err());
    let id = uuid(&created["node"]["id"]);
    assert_eq!(stored_fingerprint(&pool, id).await, None);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_enrolled_node_connects_and_is_welcomed(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let (target, credentials, _) = enrolled(&fleet, port, "london-01").await;

    let wire = target
        .connect(Some(&credentials), hello())
        .await
        .expect("connect");

    assert_eq!(wire.welcome.version, env!("CARGO_PKG_VERSION"));
    assert!(wire.welcome.consoles.is_empty());
    let node = fleet
        .until(
            &format!("/admin/nodes/{}", credentials.node_id),
            "online",
            |node| node["state"] == "online" && node["system"].is_object(),
        )
        .await;
    assert_eq!(
        node["system"],
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "os": "Debian 13",
            "arch": "x86_64",
            "cpu_cores": 4,
            "memory_bytes": 16 * GIB,
            "disk_bytes": 200 * GIB
        })
    );
    assert!(close(
        timestamp(&node["last_seen_at"]),
        OffsetDateTime::now_utc(),
        30
    ));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_that_falls_silent_is_offline_and_keeps_when_it_was_last_seen(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let (target, credentials, _) = enrolled(&fleet, port, "london-01").await;
    let wire = target
        .connect(Some(&credentials), hello())
        .await
        .expect("connect");
    let path = format!("/admin/nodes/{}", credentials.node_id);
    fleet
        .until(&path, "online", |node| node["state"] == "online")
        .await;
    let heard = OffsetDateTime::now_utc();
    drop(wire);

    tokio::time::sleep(Duration::from_secs(32)).await;

    let node = fleet
        .until(&path, "offline", |node| node["state"] == "offline")
        .await;
    assert!(node["usage"].is_null());
    assert!(node["system"].is_object(), "{node}");
    assert!(close(timestamp(&node["last_seen_at"]), heard, 5), "{node}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn connecting_without_a_client_certificate_is_unauthenticated(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let (target, credentials, _) = enrolled(&fleet, port, "london-01").await;

    let result = target.connect(None, hello()).await;

    assert_refused(result, Code::Unauthenticated);
    let path = format!("/admin/nodes/{}", credentials.node_id);
    assert_eq!(fleet.read(&path).await["state"], "offline");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_certificate_the_panel_did_not_sign_is_refused(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let (target, credentials, _) = enrolled(&fleet, port, "london-01").await;
    let key = rcgen::KeyPair::generate().expect("key");
    let forged = rcgen::CertificateParams::new(vec![PANEL_NAME.to_owned()])
        .expect("parameters")
        .self_signed(&key)
        .expect("certificate");
    let forged = Credentials {
        node_id: credentials.node_id,
        certificate: forged.der().to_vec(),
        key: key.serialize_pem(),
    };

    let result = target.connect(Some(&forged), hello()).await;

    assert!(result.is_err(), "a self-signed certificate was accepted");
    let path = format!("/admin/nodes/{}", credentials.node_id);
    assert_eq!(fleet.read(&path).await["state"], "offline");
    // The listener still serves the real node.
    assert!(target.connect(Some(&credentials), hello()).await.is_ok());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn revoking_closes_the_stream_and_the_old_certificate_stays_refused(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let (target, old, _) = enrolled(&fleet, port, "london-01").await;
    let wire = target.connect(Some(&old), hello()).await.expect("connect");

    let reply = fleet
        .request(
            Method::POST,
            &format!("/admin/nodes/{}/revoke", old.node_id),
            Some(&fleet.admin),
            None,
        )
        .await;

    assert_eq!(reply.status, 204, "{reply:?}");
    assert!(wire.ended().await, "the stream is still open");
    assert_eq!(stored_fingerprint(&pool, old.node_id).await, None);
    assert_refused(
        target.connect(Some(&old), hello()).await,
        Code::Unauthenticated,
    );

    let token = reply_token(&fleet, old.node_id).await;
    let new = target.enroll(&token).await.expect("enrol again");
    assert_eq!(new.node_id, old.node_id);
    assert_refused(
        target.connect(Some(&old), hello()).await,
        Code::Unauthenticated,
    );
    assert!(target.connect(Some(&new), hello()).await.is_ok());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn deleting_a_node_closes_the_stream_and_refuses_its_certificate(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let (target, credentials, _) = enrolled(&fleet, port, "london-01").await;
    let wire = target
        .connect(Some(&credentials), hello())
        .await
        .expect("connect");

    let reply = fleet
        .request(
            Method::DELETE,
            &format!("/admin/nodes/{}", credentials.node_id),
            Some(&fleet.admin),
            None,
        )
        .await;

    assert_eq!(reply.status, 204, "{reply:?}");
    assert!(wire.ended().await, "the stream is still open");
    assert_refused(
        target.connect(Some(&credentials), hello()).await,
        Code::Unauthenticated,
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_second_connection_of_a_node_replaces_the_first(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let (target, credentials, _) = enrolled(&fleet, port, "london-01").await;
    let first = target
        .connect(Some(&credentials), hello())
        .await
        .expect("first");

    let second = target
        .connect(Some(&credentials), hello())
        .await
        .expect("second");

    assert!(first.ended().await, "the first stream is still open");
    second
        .send(Message::Heartbeat(Heartbeat {
            memory_used_bytes: 12345,
            ..Heartbeat::default()
        }))
        .await;
    fleet
        .until(
            &format!("/admin/nodes/{}", credentials.node_id),
            "the second stream's heartbeat",
            |node| node["usage"]["memory_bytes"] == 12345,
        )
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn daemons_that_are_too_old_or_of_another_major_version_are_refused(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let (target, credentials, _) = enrolled(&fleet, port, "london-01").await;
    let mut parts = env!("CARGO_PKG_VERSION")
        .split('.')
        .map(|part| part.parse::<u64>().expect("a number"));
    let major = parts.next().expect("major");
    let minor = parts.next().expect("minor");
    let mut refused = vec![format!("{}.0.0", major + 1)];
    // Two minor versions behind cannot be written while the panel is below 0.2.
    if minor >= 2 {
        refused.push(format!("{major}.{}.0", minor - 2));
    }

    for version in refused {
        let result = target
            .connect(
                Some(&credentials),
                Hello {
                    version: version.clone(),
                    ..hello()
                },
            )
            .await;
        let status = assert_refused(result, Code::FailedPrecondition);
        assert!(!status.message().is_empty(), "{version}");
    }
    if let Some(behind) = minor.checked_sub(1) {
        let version = format!("{major}.{behind}.0");
        let result = target
            .connect(Some(&credentials), Hello { version, ..hello() })
            .await;
        assert!(result.is_ok(), "one minor version behind is supported");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_says_whether_its_panel_has_another_daemon(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let builds = tempfile::tempdir().expect("builds");
    std::fs::write(builds.path().join("akagane-x86_64"), "the panel's").expect("build");
    kurogane::gateway::daemons::load(&fleet.state.hub, builds.path())
        .await
        .expect("load");
    let (target, credentials, _) = enrolled(&fleet, port, "london-01").await;
    let path = format!("/admin/nodes/{}", credentials.node_id);
    assert_eq!(fleet.read(&path).await["update"], "unknown");

    let same = Sha256::digest("the panel's").to_vec();
    let other = Sha256::digest("another").to_vec();
    for (arch, build_sha256, update) in [
        ("x86_64", same.clone(), "current"),
        ("x86_64", other, "available"),
        ("aarch64", same.clone(), "unavailable"),
        ("x86_64", Vec::new(), "unknown"),
        ("x86_64", same, "current"),
    ] {
        let mut hello = Hello {
            build_sha256,
            ..hello()
        };
        hello.system.as_mut().expect("system").arch = arch.to_owned();
        let _wire = target
            .connect(Some(&credentials), hello)
            .await
            .expect("connected");
        assert_eq!(fleet.read(&path).await["update"], update, "{arch}");
    }

    fleet.state.hub.disconnect(credentials.node_id).await;
    assert_eq!(fleet.read(&path).await["update"], "unknown");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restarted_panel_keeps_its_authority_and_its_nodes(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let (target, credentials, _) = enrolled(&fleet, port, "london-01").await;

    // A second panel on the same database and data directory, on another port.
    let mut config = fleet_config(&fleet.data);
    let second_port = free_port();
    config.node_listen = format!("127.0.0.1:{second_port}").parse().expect("address");
    let state = kurogane::AppState::new(fleet.pool.clone(), config);
    start_services(&state).await;

    let again = Target {
        port: second_port,
        authority: target.authority.clone(),
    };
    let sent = chain(second_port, rustls::ALL_VERSIONS)
        .await
        .expect("handshake");
    assert_eq!(sent.last().expect("authority").to_vec(), target.authority);
    assert!(again.connect(Some(&credentials), hello()).await.is_ok());
}

/// A server on `wire`'s node, taken to running.
async fn running_on(fleet: &Fleet, wire: &Wire, node: Uuid, name: &str) -> Uuid {
    let created = fleet.create(&fleet.server_body(node, name).await).await;
    wire.commanded(created.server, "install").await;
    wire.report(created.server, State::Installing).await;
    wire.report(created.server, State::Offline).await;
    wire.commanded(created.server, "start").await;
    wire.report(created.server, State::Starting).await;
    wire.report(created.server, State::Running).await;
    fleet.server_state(created.server, "running").await;
    created.server
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_cannot_affect_the_server_of_another_node(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let (target, victim, _) = enrolled(&fleet, port, "victim").await;
    let (_, intruder, _) = enrolled(&fleet, port, "intruder").await;
    for node in [victim.node_id, intruder.node_id] {
        fleet.allocate(node, "25640-25649").await;
    }
    let honest = target
        .connect(Some(&victim), hello())
        .await
        .expect("victim");
    let server = running_on(&fleet, &honest, victim.node_id, "smp").await;

    let mut claim = hello();
    claim.servers = vec![FakeNode::status(server, State::Crashed)];
    let hostile = target
        .connect(Some(&intruder), claim)
        .await
        .expect("intruder");
    assert!(
        hostile
            .welcome
            .consoles
            .iter()
            .all(|console| console.server_id != server.to_string()),
        "told about a console that is not its own"
    );
    let own = running_on(&fleet, &hostile, intruder.node_id, "own").await;

    hostile.report(server, State::Crashed).await;
    hostile
        .send(Message::Console(ConsoleBatch {
            server_id: server.to_string(),
            lines: vec![ConsoleLine {
                seq: 1000,
                at_ms: 1_800_000_000_000,
                source: ConsoleSource::Server.into(),
                text: "forged".to_owned(),
            }],
        }))
        .await;
    hostile
        .send(Message::Heartbeat(Heartbeat {
            servers: vec![ServerStats {
                server_id: server.to_string(),
                memory_bytes: 999,
                ..ServerStats::default()
            }],
            ..Heartbeat::default()
        }))
        .await;
    // Messages are handled in order, so this one marks that the others have been.
    hostile.report(own, State::Stopping).await;
    fleet.server_state(own, "stopping").await;

    let untouched = fleet.read(&format!("/servers/{server}")).await;
    assert_eq!(untouched["status"]["state"], "running");
    assert_ne!(untouched["stats"]["memory_bytes"], json!(999));
    assert_eq!(untouched["node"]["id"], victim.node_id.to_string());
    let mut reader = fleet
        .state
        .hub
        .read_console(server, None)
        .expect("a console");
    let chunk = fleet.state.hub.next_lines(&mut reader, 500);
    assert!(
        chunk.lines.iter().all(|line| line.text != "forged"),
        "a forged line is on the console"
    );

    // A command for the server goes to its own node and no other.
    let reply = fleet.power(&fleet.admin, server, "stop").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    honest.commanded(server, "stop").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        hostile
            .commands
            .borrow()
            .iter()
            .all(|command| command.server_id != server.to_string()),
        "the intruder was sent a command for another node's server"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_welcome_says_where_each_console_ends(pool: PgPool) {
    let (fleet, port) = listening(&pool).await;
    let (target, credentials, _) = enrolled(&fleet, port, "london-01").await;
    fleet.allocate(credentials.node_id, "25640-25649").await;
    let wire = target
        .connect(Some(&credentials), hello())
        .await
        .expect("connect");
    let server = running_on(&fleet, &wire, credentials.node_id, "smp").await;
    wire.send(Message::Console(ConsoleBatch {
        server_id: server.to_string(),
        lines: (1..=7)
            .map(|seq| ConsoleLine {
                seq,
                at_ms: 1_800_000_000_000,
                source: ConsoleSource::Server.into(),
                text: format!("line {seq}"),
            })
            .collect(),
    }))
    .await;
    wire.report(server, State::Stopping).await;
    fleet.server_state(server, "stopping").await;

    let again = target
        .connect(Some(&credentials), hello())
        .await
        .expect("again");

    let positions: Vec<(String, u64)> = again
        .welcome
        .consoles
        .iter()
        .map(|console| (console.server_id.clone(), console.last_seq))
        .collect();
    assert_eq!(positions, [(server.to_string(), 7)]);
}
