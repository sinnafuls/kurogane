//! A real client over real TLS against the gateway.

use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use kurogane_db::{PgPool, nodes};
use kurogane_proto::v1::{
    DownloadPart, DownloadRequest, EnrollRequest, Heartbeat, Hello, NodeMessage, NodeSystem,
    PanelMessage, download_part, node_gateway_client, node_message, panel_message,
};
use rcgen::{CertificateParams, KeyPair};
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, ServerName},
};
use sha2::{Digest, Sha256};
use tokio::{io::AsyncReadExt, net::TcpStream, sync::mpsc, time::timeout};
use tokio_rustls::TlsConnector;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{
    Code, Status, Streaming,
    transport::{Certificate, Channel, ClientTlsConfig, Endpoint, Identity},
};
use uuid::Uuid;

use super::{
    authority::{Authority, SERVER_NAME, fingerprint, provider},
    daemons, listen, token,
};
use crate::{AppState, Config, api::servers::testing::ORIGIN};

const SOON: Duration = Duration::from_secs(10);
pub(super) type Client = node_gateway_client::NodeGatewayClient<Channel>;

pub(super) struct Panel {
    pub state: AppState,
    pub address: SocketAddr,
    pub authority_pem: String,
    fingerprint: [u8; 32],
    _data: tempfile::TempDir,
}

/// What a daemon holds after enrolling.
pub(super) struct Daemon {
    pub node_id: Uuid,
    certificate: CertificateDer<'static>,
    key: KeyPair,
}

fn pem(certificate: &[u8]) -> String {
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, certificate);
    format!(
        "-----BEGIN CERTIFICATE-----
{encoded}
-----END CERTIFICATE-----
"
    )
}

impl Panel {
    pub async fn start(pool: PgPool) -> Self {
        Self::start_in(pool, tempfile::tempdir().expect("directory")).await
    }

    async fn start_in(pool: PgPool, data: tempfile::TempDir) -> Self {
        let config = Config {
            listen: "127.0.0.1:0".parse().expect("address"),
            public_url: ORIGIN.parse().expect("URL"),
            trusted_proxies: Vec::new(),
            data_dir: data.path().to_owned(),
            node_listen: "127.0.0.1:0".parse().expect("address"),
            node_address: None,
            source_url: None,
        };
        let state = AppState::new(pool, config);
        let address = listen(&state).await.expect("listening");
        let authority_pem =
            std::fs::read_to_string(data.path().join("node-ca/ca.crt.pem")).expect("the authority");
        let fingerprint = Authority::load_or_create(data.path())
            .expect("authority")
            .fingerprint();
        Self {
            state,
            address,
            authority_pem,
            fingerprint,
            _data: data,
        }
    }

    async fn new_node(&self, name: &str) -> (Uuid, String) {
        let (token, hash) = token::issue(&self.fingerprint).expect("random numbers");
        let id = Uuid::now_v7();
        nodes::create(
            &self.state.db,
            id,
            name,
            "node.test",
            &hash,
            &kurogane_db::audit::Actor::system(),
        )
        .await
        .expect("node");
        (id, token)
    }

    async fn channel(
        &self,
        identity: Option<Identity>,
    ) -> Result<Channel, tonic::transport::Error> {
        let mut tls = ClientTlsConfig::new()
            .ca_certificate(Certificate::from_pem(&self.authority_pem))
            .domain_name(SERVER_NAME);
        if let Some(identity) = identity {
            tls = tls.identity(identity);
        }
        Endpoint::from_shared(format!("https://{}", self.address))
            .expect("endpoint")
            .tls_config(tls)
            .expect("TLS settings")
            .connect()
            .await
    }

    pub async fn client(&self, daemon: Option<&Daemon>) -> Client {
        let identity = daemon
            .map(|daemon| Identity::from_pem(pem(&daemon.certificate), daemon.key.serialize_pem()));
        Client::new(self.channel(identity).await.expect("connected"))
    }

    async fn enroll(&self, token: &str) -> Result<Daemon, Status> {
        let key = KeyPair::generate().expect("key");
        let mut params = CertificateParams::default();
        // What a node asks for is ignored.
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "root");
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let request = EnrollRequest {
            token: token.to_owned(),
            certificate_request: params
                .serialize_request(&key)
                .expect("request")
                .der()
                .to_vec(),
        };
        let response = self.client(None).await.enroll(request).await?.into_inner();
        Ok(Daemon {
            node_id: response.node_id.parse().expect("a UUID"),
            certificate: response.certificate.into(),
            key,
        })
    }

    pub async fn enrolled(&self, name: &str) -> Daemon {
        let (id, token) = self.new_node(name).await;
        let daemon = self.enroll(&token).await.expect("enrolled");
        assert_eq!(daemon.node_id, id);
        daemon
    }
}

/// An open stream, with Hello sent.
pub(super) struct Stream {
    pub send: mpsc::Sender<NodeMessage>,
    pub receive: Streaming<PanelMessage>,
}

fn hello(version: &str) -> NodeMessage {
    NodeMessage {
        message: Some(node_message::Message::Hello(Hello {
            version: version.to_owned(),
            system: Some(NodeSystem {
                os: "Debian 13".into(),
                arch: "x86_64".into(),
                cpu_cores: 8,
                memory_bytes: 1 << 34,
                disk_bytes: u64::MAX,
            }),
            servers: Vec::new(),
            ..Default::default()
        })),
    }
}

pub(super) async fn open(client: &mut Client, version: &str) -> Result<Stream, Status> {
    let (send, messages) = mpsc::channel(8);
    send.send(hello(version)).await.expect("room");
    let mut receive = client
        .connect(ReceiverStream::new(messages))
        .await?
        .into_inner();
    let first = receive.message().await?.expect("a message");
    let Some(panel_message::Message::Welcome(welcome)) = first.message else {
        panic!("not a welcome: {first:?}");
    };
    assert_eq!(welcome.version, env!("CARGO_PKG_VERSION"));
    Ok(Stream { send, receive })
}

/// Why the panel ended the stream.
async fn ended(stream: &mut Stream) -> Code {
    let next = timeout(SOON, stream.receive.message())
        .await
        .expect("the stream ends");
    match next {
        Ok(None) => Code::Ok,
        Err(status) => status.code(),
        Ok(Some(message)) => panic!("still open: {message:?}"),
    }
}

async fn refused(panel: &Panel, daemon: &Daemon) -> Code {
    let mut client = panel.client(Some(daemon)).await;
    open(&mut client, env!("CARGO_PKG_VERSION"))
        .await
        .err()
        .expect("refused")
        .code()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_token_enrols_one_node_once(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let (id, token) = panel.new_node("alpha").await;
    let wrong = token::issue(&panel.fingerprint).expect("token").0;
    let other_panel = token::issue(&[0; 32]).expect("token").0;
    let mut texts = Vec::new();
    for bad in [&wrong, &other_panel, &"kgn_nonsense".to_owned()] {
        let status = panel.enroll(bad).await.err().expect("refused");
        assert_eq!(status.code(), Code::Unauthenticated);
        texts.push(status.message().to_owned());
    }

    let daemon = panel.enroll(&token).await.expect("enrolled");
    assert_eq!(daemon.node_id, id);
    let stored = nodes::find_by_fingerprint(&panel.state.db, &fingerprint(&daemon.certificate))
        .await
        .expect("query");
    assert_eq!(stored, Some(id));
    let used = panel.enroll(&token).await.err().expect("refused");
    assert_eq!(used.code(), Code::Unauthenticated);
    texts.push(used.message().to_owned());

    let (_, late) = panel.new_node("beta").await;
    sqlx::query("UPDATE node_enrollments SET expires_at = now() - interval '1 second'")
        .execute(&panel.state.db)
        .await
        .expect("expired");
    let expired = panel.enroll(&late).await.err().expect("refused");
    assert_eq!(expired.code(), Code::Unauthenticated);
    texts.push(expired.message().to_owned());
    texts.dedup();
    assert_eq!(texts.len(), 1, "every bad token reads the same: {texts:?}");

    for n in 0..5 {
        let (_, token) = panel.new_node(&format!("race{n}")).await;
        let (first, second) = tokio::join!(panel.enroll(&token), panel.enroll(&token));
        let lost: Vec<Status> = [first, second]
            .into_iter()
            .filter_map(Result::err)
            .collect();
        assert_eq!(lost.len(), 1, "exactly one of two wins");
        assert_eq!(lost[0].code(), Code::Unauthenticated);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn failed_enrolments_are_limited_and_requests_are_small(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let (_, token) = panel.new_node("alpha").await;

    let huge = EnrollRequest {
        token: token.clone(),
        certificate_request: vec![0; 200_000],
    };
    assert!(panel.client(None).await.enroll(huge).await.is_err());

    for _ in 0..10 {
        let status = panel.enroll("kgn_no").await.err().expect("refused");
        assert_eq!(status.code(), Code::Unauthenticated);
    }
    let limited = panel.enroll(&token).await.err().expect("refused");
    assert_eq!(limited.code(), Code::ResourceExhausted);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_a_current_certificate_of_this_authority_connects(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let daemon = panel.enrolled("alpha").await;
    let version = env!("CARGO_PKG_VERSION");

    let mut anonymous = panel.client(None).await;
    let status = open(&mut anonymous, version).await.err().expect("refused");
    assert_eq!(status.code(), Code::Unauthenticated);

    // Signed by itself, and by another authority with the same names.
    let key = KeyPair::generate().expect("key");
    let own = CertificateParams::new(["x".into()])
        .and_then(|mut params| {
            params.insert_extended_key_usage(rcgen::ExtendedKeyUsagePurpose::ClientAuth);
            params.self_signed(&key)
        })
        .expect("certificate");
    let elsewhere = tempfile::tempdir().expect("directory");
    let other = Authority::load_or_create(elsewhere.path()).expect("authority");
    let other_key = KeyPair::generate().expect("key");
    let foreign = other
        .node_certificate(daemon.node_id, &other_key)
        .expect("certificate");
    for (certificate, key) in [(own.der().clone(), key), (foreign, other_key)] {
        let impostor = Daemon {
            node_id: daemon.node_id,
            certificate,
            key,
        };
        let identity = Identity::from_pem(pem(&impostor.certificate), impostor.key.serialize_pem());
        // TLS 1.3 lets the client finish first, so the refusal shows at the first call.
        let outcome = match panel.channel(Some(identity)).await {
            Ok(channel) => open(&mut Client::new(channel), version).await.map(drop),
            Err(error) => Err(Status::from_error(Box::new(error))),
        };
        let status = outcome.expect_err("refused");
        assert_ne!(
            status.code(),
            Code::Unauthenticated,
            "refused by TLS itself"
        );
    }

    let mut client = panel.client(Some(&daemon)).await;
    drop(open(&mut client, version).await.expect("its own"));
    assert!(
        nodes::revoke(
            &panel.state.db,
            daemon.node_id,
            &kurogane_db::audit::Actor::system()
        )
        .await
        .expect("revoked")
    );
    assert_eq!(refused(&panel, &daemon).await, Code::Unauthenticated);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_connected_node_feeds_the_hub_until_it_is_revoked(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let daemon = panel.enrolled("alpha").await;
    let mut events = panel.state.hub.take_events().expect("events");
    let version = env!("CARGO_PKG_VERSION");

    let mut client = panel.client(Some(&daemon)).await;
    let mut first = open(&mut client, version).await.expect("connected");
    assert!(panel.state.hub.is_online(daemon.node_id));
    let node = nodes::get(&panel.state.db, daemon.node_id)
        .await
        .expect("query")
        .expect("there");
    assert_eq!(node.os.as_deref(), Some("Debian 13"));
    assert_eq!(node.cpu_cores, Some(8));
    assert_eq!(node.disk_bytes, Some(i64::MAX));
    assert!(node.last_seen_at.is_some());
    assert!(events.recv().await.is_some());

    let mut other = panel.client(Some(&daemon)).await;
    let mut second = open(&mut other, version).await.expect("replaces");
    assert_eq!(ended(&mut first).await, Code::Aborted);
    assert!(panel.state.hub.is_online(daemon.node_id));

    let beat = Heartbeat {
        memory_used_bytes: 42,
        ..Default::default()
    };
    let beat = NodeMessage {
        message: Some(node_message::Message::Heartbeat(beat)),
    };
    second.send.send(beat).await.expect("open");
    timeout(SOON, async {
        while panel.state.hub.usage(daemon.node_id).is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the heartbeat reaches the hub");

    let address: IpAddr = "127.0.0.1".parse().expect("address");
    let app = crate::router(panel.state.clone());
    let response = revoke(&panel.state, app, daemon.node_id, address).await;
    assert_eq!(response, 204);
    assert_eq!(ended(&mut second).await, Code::Aborted);
    assert!(!panel.state.hub.is_online(daemon.node_id));
    assert_eq!(refused(&panel, &daemon).await, Code::Unauthenticated);
}

async fn revoke(state: &AppState, app: axum::Router, node: Uuid, peer: IpAddr) -> u16 {
    use axum::{body::Body, extract::ConnectInfo, http::Request};
    use tower::ServiceExt;

    let admin = Uuid::now_v7();
    let user = kurogane_db::users::NewUser {
        id: admin,
        username: "ada",
        email: "ada@example.test",
        password_hash: "unused",
        is_admin: true,
    };
    kurogane_db::users::create(&state.db, &user)
        .await
        .expect("admin");
    let started = crate::auth::session::start(&state.db, admin, "127.0.0.1", &Default::default())
        .await
        .expect("session");
    let request = Request::post(format!("/api/v1/admin/nodes/{node}/revoke"))
        .header("origin", ORIGIN)
        .header("cookie", started.cookie)
        .extension(ConnectInfo(SocketAddr::new(peer, 1)))
        .body(Body::empty())
        .expect("request");
    app.oneshot(request)
        .await
        .expect("infallible")
        .status()
        .as_u16()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_unsupported_daemon_is_told_to_update(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let daemon = panel.enrolled("alpha").await;
    let part = |text: &str| text.parse::<u64>().expect("a number");
    let major = part(env!("CARGO_PKG_VERSION_MAJOR"));
    let minor = part(env!("CARGO_PKG_VERSION_MINOR"));
    let mut versions = vec![
        (format!("{major}.{minor}.0"), true),
        (format!("{}.{minor}.0", major + 1), false),
        ("nonsense".to_owned(), false),
    ];
    // One minor version behind the panel is welcome, two are not.
    for (behind, welcome) in [(1, true), (2, false)] {
        if let Some(older) = minor.checked_sub(behind) {
            versions.push((format!("{major}.{older}.9"), welcome));
        }
    }
    for (version, welcome) in versions {
        let mut client = panel.client(Some(&daemon)).await;
        let outcome = open(&mut client, &version).await;
        if welcome {
            drop(outcome.unwrap_or_else(|status| panic!("{version}: {status:?}")));
        } else {
            let status = outcome.err().expect("refused");
            assert_eq!(status.code(), Code::FailedPrecondition, "{version}");
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_tls_1_3_is_spoken_and_the_chain_ends_in_the_token_authority(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let (_, token) = panel.new_node("alpha").await;
    let connect = async |version: &'static rustls::SupportedProtocolVersion| {
        let mut roots = RootCertStore::empty();
        let authority =
            rustls::pki_types::pem::PemObject::from_pem_slice(panel.authority_pem.as_bytes())
                .expect("certificate");
        roots.add(authority).expect("root");
        let mut config = ClientConfig::builder_with_provider(Arc::new(provider()))
            .with_protocol_versions(&[version])
            .expect("version")
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec()];
        let stream = TcpStream::connect(panel.address).await.expect("TCP");
        TlsConnector::from(Arc::new(config))
            .connect(ServerName::try_from(SERVER_NAME).expect("name"), stream)
            .await
    };
    assert!(connect(&rustls::version::TLS12).await.is_err());
    let stream = connect(&rustls::version::TLS13).await.expect("TLS 1.3");
    assert_eq!(stream.get_ref().1.alpn_protocol(), Some(b"h2".as_slice()));
    let chain = stream.get_ref().1.peer_certificates().expect("chain");
    // The panel's own certificate, then the authority that signed it.
    assert_eq!(chain.len(), 2);
    assert_ne!(chain[0], chain[1]);
    let authority = &chain[1];
    assert_eq!(fingerprint(authority), panel.fingerprint);
    let named = token.rsplit('_').next().expect("fingerprint");
    let actual: String = fingerprint(authority)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(named, actual);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_stopping_panel_says_goodbye_and_lets_go_at_once(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let daemon = panel.enrolled("alpha").await;
    let mut client = panel.client(Some(&daemon)).await;
    let mut stream = open(&mut client, env!("CARGO_PKG_VERSION"))
        .await
        .expect("connected");

    panel.state.stopping.send_replace(true);
    assert_eq!(ended(&mut stream).await, Code::Unavailable);
    timeout(Duration::from_secs(1), panel.state.stopping.closed())
        .await
        .expect("nothing holds on");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_still_connects_after_the_panel_restarts(pool: PgPool) {
    let before = Panel::start(pool.clone()).await;
    let daemon = before.enrolled("alpha").await;
    let after = Panel::start_in(pool, before._data).await;
    // The daemon still trusts the authority it enrolled with.
    assert_eq!(after.authority_pem, before.authority_pem);
    let mut client = after.client(Some(&daemon)).await;
    open(&mut client, env!("CARGO_PKG_VERSION"))
        .await
        .expect("connected");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_connection_racing_a_revoke_does_not_survive(pool: PgPool) {
    let panel = Panel::start(pool).await;
    for delay in 0..12 {
        let daemon = panel.enrolled(&format!("node{delay}")).await;
        let mut client = panel.client(Some(&daemon)).await;
        let revoke = async {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            // As the endpoint does it: the database first.
            nodes::revoke(
                &panel.state.db,
                daemon.node_id,
                &kurogane_db::audit::Actor::system(),
            )
            .await
            .expect("revoked");
            panel.state.hub.disconnect(daemon.node_id).await;
        };
        let (outcome, ()) = tokio::join!(open(&mut client, env!("CARGO_PKG_VERSION")), revoke);
        if let Ok(mut stream) = outcome {
            ended(&mut stream).await;
        }
        assert!(!panel.state.hub.is_online(daemon.node_id), "{delay} ms");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_revoked_certificate_may_send_no_more_than_a_stranger(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let daemon = panel.enrolled("alpha").await;
    let huge = EnrollRequest {
        token: "kgn_no".into(),
        certificate_request: vec![0; 200_000],
    };

    let mut current = panel.client(Some(&daemon)).await;
    let read = current.enroll(huge.clone()).await.expect_err("bad token");
    assert_eq!(read.code(), Code::Unauthenticated);

    nodes::revoke(
        &panel.state.db,
        daemon.node_id,
        &kurogane_db::audit::Actor::system(),
    )
    .await
    .expect("revoked");
    let mut revoked = panel.client(Some(&daemon)).await;
    let cut = revoked.enroll(huge).await.expect_err("cut off");
    assert_ne!(cut.code(), Code::Unauthenticated);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_connection_that_serves_no_node_is_dropped(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let mut roots = RootCertStore::empty();
    let authority =
        rustls::pki_types::pem::PemObject::from_pem_slice(panel.authority_pem.as_bytes())
            .expect("certificate");
    roots.add(authority).expect("root");
    let mut config = ClientConfig::builder_with_provider(Arc::new(provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("version")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let stream = TcpStream::connect(panel.address).await.expect("TCP");
    let mut stream = TlsConnector::from(Arc::new(config))
        .connect(ServerName::try_from(SERVER_NAME).expect("name"), stream)
        .await
        .expect("TLS");
    // Long enough for the server to finish its side of the handshake.
    tokio::time::sleep(Duration::from_millis(200)).await;

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::resume();
    // Closed with or without a goodbye: either way the read ends.
    let mut rest = Vec::new();
    let _ = timeout(SOON, stream.read_to_end(&mut rest))
        .await
        .expect("closed");
}

/// Gives the panel a build for x86_64 of this size.
async fn with_build(panel: &Panel, size: usize) -> (tempfile::TempDir, Vec<u8>) {
    let dir = tempfile::tempdir().expect("directory");
    let program: Vec<u8> = (0..size).map(|n| (n % 251) as u8).collect();
    std::fs::write(dir.path().join("akagane-x86_64"), &program).expect("written");
    // Not a processor the panel knows, so it is never handed out.
    std::fs::write(dir.path().join("akagane-mips"), "other").expect("written");
    daemons::load(&panel.state.hub, dir.path())
        .await
        .expect("read");
    (dir, program)
}

async fn download(client: &mut Client, arch: &str) -> Result<Streaming<DownloadPart>, Status> {
    let arch = arch.to_owned();
    let response = client.download(DownloadRequest { arch }).await?;
    Ok(response.into_inner())
}

/// Reads a whole download, checking the order and size of its parts.
async fn collect(mut parts: Streaming<DownloadPart>) -> (u64, Vec<u8>, Vec<u8>) {
    let first = parts.message().await.expect("a part").expect("a part");
    let Some(download_part::Part::Build(build)) = first.part else {
        panic!("the build does not come first: {first:?}");
    };
    let mut data = Vec::new();
    while let Some(part) = parts.message().await.expect("a part") {
        let Some(download_part::Part::Data(chunk)) = part.part else {
            panic!("not data: {part:?}");
        };
        assert!(chunk.len() <= 256 * 1024);
        data.extend(chunk);
    }
    (build.size, build.sha256, data)
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_downloads_the_build_for_its_processor(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let daemon = panel.enrolled("alpha").await;
    let mut client = panel.client(Some(&daemon)).await;
    let none = download(&mut client, "x86_64").await.expect_err("none");
    assert_eq!(none.code(), Code::NotFound);

    let (_dir, program) = with_build(&panel, 600_000).await;
    let sha256: [u8; 32] = Sha256::digest(&program).into();
    let parts = download(&mut client, "x86_64").await.expect("a build");
    let (size, announced, data) = collect(parts).await;
    assert_eq!(size, 600_000);
    assert_eq!(announced, sha256);
    assert!(data == program);
    assert_eq!(panel.state.hub.panel_build("x86_64"), Some(sha256));

    for arch in ["aarch64", "mips", "", "../akagane-x86_64", "X86_64"] {
        let refused = download(&mut client, arch).await.expect_err("refused");
        assert_eq!(refused.code(), Code::NotFound, "{arch}");
        assert_eq!(panel.state.hub.panel_build(arch), None, "{arch}");
    }

    // What a node says it runs is kept while it is connected.
    assert_eq!(panel.state.hub.node_build(daemon.node_id), None);
    let (send, messages) = mpsc::channel(8);
    let mut said = hello(env!("CARGO_PKG_VERSION"));
    if let Some(node_message::Message::Hello(hello)) = &mut said.message {
        hello.build_sha256 = vec![7; 32];
    }
    send.send(said).await.expect("room");
    let mut inbound = client
        .connect(ReceiverStream::new(messages))
        .await
        .expect("connected")
        .into_inner();
    inbound.message().await.expect("a welcome");
    assert_eq!(panel.state.hub.node_build(daemon.node_id), Some([7; 32]));
    panel.state.hub.disconnect(daemon.node_id).await;
    assert_eq!(panel.state.hub.node_build(daemon.node_id), None);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_download_needs_a_current_certificate(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let daemon = panel.enrolled("alpha").await;
    let _build = with_build(&panel, 1000).await;

    let mut anonymous = panel.client(None).await;
    let refused = download(&mut anonymous, "x86_64").await.expect_err("no");
    assert_eq!(refused.code(), Code::Unauthenticated);

    nodes::revoke(
        &panel.state.db,
        daemon.node_id,
        &kurogane_db::audit::Actor::system(),
    )
    .await
    .expect("revoked");
    let mut revoked = panel.client(Some(&daemon)).await;
    let refused = download(&mut revoked, "x86_64").await.expect_err("no");
    assert_eq!(refused.code(), Code::Unauthenticated);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_daemon_too_old_to_connect_can_still_download(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let daemon = panel.enrolled("alpha").await;
    let (_dir, program) = with_build(&panel, 1000).await;

    let mut client = panel.client(Some(&daemon)).await;
    let old = open(&mut client, "nonsense").await.err().expect("too old");
    assert_eq!(old.code(), Code::FailedPrecondition);
    let parts = download(&mut client, "x86_64").await.expect("a build");
    assert!(collect(parts).await.2 == program);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn downloads_are_few_and_end_with_the_panel(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let daemon = panel.enrolled("alpha").await;
    // Larger than what can be on the way at once, so an unread download stays open.
    let _build = with_build(&panel, 32 * 1024 * 1024).await;

    let mut client = panel.client(Some(&daemon)).await;
    let mut first = download(&mut client, "x86_64").await.expect("first");
    let second = download(&mut client, "x86_64").await.expect("second");
    let third = download(&mut client, "x86_64").await.expect_err("third");
    assert_eq!(third.code(), Code::ResourceExhausted);

    // One given up makes room.
    drop(second);
    timeout(SOON, async {
        while download(&mut client, "x86_64").await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("room again");

    panel.state.stopping.send_replace(true);
    timeout(SOON, panel.state.stopping.closed())
        .await
        .expect("nothing holds on");
    let received = timeout(SOON, async {
        let mut received = 0;
        while let Ok(Some(part)) = first.message().await {
            if let Some(download_part::Part::Data(data)) = part.part {
                received += data.len();
            }
        }
        received
    })
    .await
    .expect("the stream ends");
    assert!(received < 32 * 1024 * 1024);
}
