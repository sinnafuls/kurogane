//! A fake panel and a real daemon against the real Docker engine.
//!
//! Every test has its own data directory, namespace and network, and removes them again.

use std::{
    collections::HashMap,
    io::Write,
    path::PathBuf,
    process::{Child, Command as Process, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use kurogane_proto::v1::{
    Chunk, Command, CommandOutcome, CommandResult, ConfigFile, ConsoleLine, ConsolePosition,
    Delete, DownloadPart, DownloadRequest, EnrollRequest, EnrollResponse, FileJobStatus,
    FileResponse, Heartbeat, Hello, HostKey, Install, InstallSpec, Limits, NodeMessage,
    PanelMessage, PortAnswer, PortBinding, PowerAction, ServerSpec, ServerState, ServerStatus,
    StopMethod, Welcome, chunk,
    command::Action,
    node_gateway_server::{NodeGateway, NodeGatewayServer},
    node_message, panel_message,
    stop_method::Method,
};
use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, ExtendedKeyUsagePurpose,
    IsCa, Issuer, KeyPair,
};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};
use tokio_stream::{
    StreamExt,
    wrappers::{ReceiverStream, TcpListenerStream, UnboundedReceiverStream},
};
use tonic::{
    Request, Response, Status, Streaming,
    transport::{Certificate, Identity, Server, ServerTlsConfig},
};
use uuid::Uuid;

pub const IMAGE: &str = "ghcr.io/pterodactyl/yolks:java_25";
pub const MIB: u64 = 1024 * 1024;

/// The install script of the test servers: it writes `run.sh`, whose first argument picks
/// how the "game" behaves.
pub const INSTALL: &str = r#"set -e
cd /mnt/server
echo "installing"
cat > run.sh <<'RUN'
trap 'exit 0' TERM
echo READY
case $1 in
  echo)
    while read -r line; do
      case $line in
        stop) echo bye; exit 0 ;;
        *) eval "$line" 2>&1 ;;
      esac
    done ;;
  crash) exit 3 ;;
  reported) mkdir -p crash-reports; echo oops > crash-reports/crash-1.txt; exit 0 ;;
  stubborn) trap '' TERM INT; while :; do sleep 1; done ;;
  oomchild) sleep 1; timeout 30 perl -e '$x = "a" x (600 * 1024 * 1024)'; exit 0 ;;
  clean) sleep 1; exit 0 ;;
  oom) sleep 2; perl -e '$x = "a" x (600 * 1024 * 1024)' ;;
  count)
    (i=0; while :; do echo "n $i"; i=$((i+1)); sleep 0.05; done) &
    while read -r line; do
      [ "$line" = stop ] && exit 0
      echo "got $line"
    done ;;
  hostile)
    printf 'bad\377\376utf\n'
    head -c 100000 /dev/zero | tr '\0' a; echo
    echo after-long
    printf 'partial'
    head -c 50000000 /dev/zero | tr '\0' b; echo
    echo after-endless
    yes spam | head -n 200000
    sleep 3
    echo after-flood
    printf 'last words'
    exit 0 ;;
esac
RUN
"#;

fn docker_required() {
    let ran = Process::new("docker").arg("info").output();
    assert!(
        ran.is_ok_and(|out| out.status.success()),
        "these tests need a running Docker engine"
    );
    let id = run("id", &["-u"]);
    assert_eq!(
        id.trim(),
        "0",
        "these tests must run as root, like the daemon"
    );
}

/// Runs a command that has to succeed.
pub fn run(program: &str, args: &[&str]) -> String {
    let out = Process::new(program)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("{program} {args:?}: {e}"));
    assert!(
        out.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct Connection {
    to_node: mpsc::UnboundedSender<Result<PanelMessage, Status>>,
}

/// Answers a message of the daemon's, on the connection it came on.
pub type Responder = Box<dyn Fn(&NodeMessage) -> Option<PanelMessage> + Send>;

#[derive(Clone)]
struct Gateway {
    token: String,
    issuer_key: Arc<KeyPair>,
    issuer_params: CertificateParams,
    from_node: mpsc::UnboundedSender<NodeMessage>,
    connection: Arc<Mutex<Option<Connection>>>,
    consoles: Arc<Mutex<HashMap<String, u64>>>,
    responder: Arc<Mutex<Option<Responder>>>,
    /// No connection is taken while this is set.
    away: Arc<AtomicBool>,
    /// Where the transfers the daemon opens go.
    transfers: mpsc::UnboundedSender<Transfer>,
    /// While true, nothing more is read from the daemon.
    deaf: Arc<watch::Sender<bool>>,
}

/// One `Transfer` call, as the panel holds it.
pub struct Transfer {
    pub id: String,
    pub inbound: Streaming<Chunk>,
    pub out: mpsc::Sender<Result<Chunk, Status>>,
}

#[tonic::async_trait]
impl NodeGateway for Gateway {
    async fn enroll(
        &self,
        request: Request<EnrollRequest>,
    ) -> Result<Response<EnrollResponse>, Status> {
        let request = request.into_inner();
        if request.token != self.token {
            return Err(Status::unauthenticated("bad token"));
        }
        let der = request.certificate_request.into();
        let mut csr = CertificateSigningRequestParams::from_der(&der)
            .map_err(|e| Status::invalid_argument(e.to_string()))?;
        csr.params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let issuer = Issuer::from_params(&self.issuer_params, &*self.issuer_key);
        let certificate = csr
            .signed_by(&issuer)
            .map_err(|e| Status::internal(e.to_string()))?;
        Ok(Response::new(EnrollResponse {
            node_id: new_id().to_string(),
            certificate: certificate.der().to_vec(),
        }))
    }

    type TransferStream = ReceiverStream<Result<Chunk, Status>>;

    async fn transfer(
        &self,
        request: Request<Streaming<Chunk>>,
    ) -> Result<Response<Self::TransferStream>, Status> {
        if request.peer_certs().is_none_or(|certs| certs.is_empty()) {
            return Err(Status::unauthenticated("no certificate"));
        }
        let mut inbound = request.into_inner();
        let (out, receiver) = mpsc::channel(2);
        let transfers = self.transfers.clone();
        tokio::spawn(async move {
            if let Ok(Some(Chunk {
                chunk: Some(chunk::Chunk::Start(start)),
            })) = inbound.message().await
            {
                let id = start.transfer_id;
                let _ = transfers.send(Transfer { id, inbound, out });
            }
        });
        Ok(Response::new(ReceiverStream::new(receiver)))
    }

    type DownloadStream = ReceiverStream<Result<DownloadPart, Status>>;

    async fn download(
        &self,
        _: Request<DownloadRequest>,
    ) -> Result<Response<Self::DownloadStream>, Status> {
        Err(Status::unimplemented("this panel has no builds"))
    }

    type ConnectStream = UnboundedReceiverStream<Result<PanelMessage, Status>>;

    async fn connect(
        &self,
        request: Request<Streaming<NodeMessage>>,
    ) -> Result<Response<Self::ConnectStream>, Status> {
        if request.peer_certs().is_none_or(|certs| certs.is_empty()) {
            return Err(Status::unauthenticated("no certificate"));
        }
        if self.away.load(Ordering::SeqCst) {
            return Err(Status::unavailable("the panel is away"));
        }
        let mut inbound = request.into_inner();
        let (to_node, outbound) = mpsc::unbounded_channel();
        let gateway = self.clone();
        tokio::spawn(async move {
            let mut deaf = gateway.deaf.subscribe();
            while deaf.wait_for(|deaf| !deaf).await.is_ok()
                && let Some(Ok(message)) = inbound.next().await
            {
                if let Some(node_message::Message::Hello(_)) = &message.message {
                    let consoles = gateway
                        .consoles
                        .lock()
                        .expect("lock")
                        .iter()
                        .map(|(server_id, last_seq)| ConsolePosition {
                            server_id: server_id.clone(),
                            last_seq: *last_seq,
                        })
                        .collect();
                    let welcome = Welcome {
                        version: "0.2.0".into(),
                        consoles,
                    };
                    let _ = to_node.send(Ok(PanelMessage {
                        message: Some(panel_message::Message::Welcome(welcome)),
                    }));
                    *gateway.connection.lock().expect("lock") = Some(Connection {
                        to_node: to_node.clone(),
                    });
                }
                let answer = gateway
                    .responder
                    .lock()
                    .expect("lock")
                    .as_ref()
                    .and_then(|respond| respond(&message));
                if let Some(answer) = answer {
                    let _ = to_node.send(Ok(answer));
                }
                let _ = gateway.from_node.send(message);
            }
        });
        Ok(Response::new(UnboundedReceiverStream::new(outbound)))
    }
}

pub struct Rig {
    pub namespace: String,
    /// Where the daemon listens for SFTP from its next start on. Nowhere unless set.
    pub sftp_listen: String,
    /// More of the daemon's environment, from its next start on.
    pub env: Vec<(&'static str, &'static str)>,
    /// The daemon's game network from its next start on.
    pub network: String,
    pub data: PathBuf,
    pub token: String,
    address: String,
    _temp: tempfile::TempDir,
    daemon: Option<Child>,
    gateway: Gateway,
    inbox: mpsc::UnboundedReceiver<NodeMessage>,
    pub hellos: Vec<Hello>,
    pub heartbeats: Vec<Heartbeat>,
    pub results: HashMap<String, CommandResult>,
    pub statuses: Vec<ServerStatus>,
    pub consoles: HashMap<String, Vec<ConsoleLine>>,
    pub responses: HashMap<String, FileResponse>,
    pub jobs: Vec<FileJobStatus>,
    pub host_keys: HashMap<String, HostKey>,
    pub port_answers: HashMap<String, PortAnswer>,
    pub transfers: mpsc::UnboundedReceiver<Transfer>,
}

impl Rig {
    /// A fake panel with an enrolled, running daemon.
    pub async fn new(name: &str) -> Self {
        docker_required();
        // A name that is a Docker name of its own is not put under the common prefix.
        let prefix = if name.starts_with("kg-") {
            ""
        } else {
            "kg-m2-daemon-"
        };
        let namespace = format!("{prefix}{name}-{}", &new_id().to_string()[..6]);
        let temp = tempfile::tempdir().expect("data dir");
        let data = temp.path().join("data");

        let ca_key = KeyPair::generate().expect("key");
        let mut ca = CertificateParams::default();
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_certificate = ca.self_signed(&ca_key).expect("ca");
        let leaf_key = KeyPair::generate().expect("key");
        let mut leaf =
            CertificateParams::new(vec!["panel.kurogane.internal".into()]).expect("name");
        leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let leaf = leaf
            .signed_by(&leaf_key, &Issuer::from_params(&ca, &ca_key))
            .expect("leaf");
        let fingerprint: String = Sha256::digest(ca_certificate.der())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let token = format!("kgn_{}_{fingerprint}", "5".repeat(64));

        let tls = ServerTlsConfig::new()
            .identity(Identity::from_pem(
                leaf.pem() + &ca_certificate.pem(),
                leaf_key.serialize_pem(),
            ))
            .client_ca_root(Certificate::from_pem(ca_certificate.pem()))
            .client_auth_optional(true);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listen");
        let address = listener.local_addr().expect("address").to_string();
        let (from_node, inbox) = mpsc::unbounded_channel();
        let (opened, transfers) = mpsc::unbounded_channel();
        let gateway = Gateway {
            token: token.clone(),
            issuer_key: Arc::new(ca_key),
            issuer_params: ca,
            from_node,
            connection: Arc::default(),
            consoles: Arc::default(),
            responder: Arc::default(),
            away: Arc::default(),
            transfers: opened,
            deaf: Arc::default(),
        };
        let service = NodeGatewayServer::new(gateway.clone());
        let mut server = Server::builder().tls_config(tls).expect("tls");
        tokio::spawn(
            server
                .add_service(service)
                .serve_with_incoming(TcpListenerStream::new(listener)),
        );

        let mut rig = Self {
            sftp_listen: String::new(),
            env: Vec::new(),
            network: namespace.clone(),
            namespace,
            data,
            token,
            address,
            _temp: temp,
            daemon: None,
            gateway,
            inbox,
            hellos: Vec::new(),
            heartbeats: Vec::new(),
            results: HashMap::new(),
            statuses: Vec::new(),
            consoles: HashMap::new(),
            responses: HashMap::new(),
            jobs: Vec::new(),
            host_keys: HashMap::new(),
            port_answers: HashMap::new(),
            transfers,
        };
        let token = rig.token.clone();
        let (ok, log) = rig.enroll(&token).await;
        assert!(ok, "enrolment failed: {log}");
        rig.start_daemon().await;
        rig
    }

    // Not every test binary that shares this file talks SFTP.
    #[allow(dead_code)]
    pub fn respond_with(&self, responder: Responder) {
        *self.gateway.responder.lock().expect("lock") = Some(responder);
    }

    /// Ends the daemon's connection, and takes no other until `come_back`.
    // Not every test binary that shares this file talks SFTP.
    #[allow(dead_code)]
    pub fn hang_up(&self) {
        self.gateway.away.store(true, Ordering::SeqCst);
        if let Some(connection) = self.gateway.connection.lock().expect("lock").take() {
            let gone = Status::unavailable("the panel is away");
            let _ = connection.to_node.send(Err(gone));
        }
    }

    // Not every test binary that shares this file talks SFTP.
    #[allow(dead_code)]
    pub fn come_back(&self) {
        self.gateway.away.store(false, Ordering::SeqCst);
    }

    fn command_line(&self) -> Process {
        let mut command = Process::new(env!("CARGO_BIN_EXE_akagane"));
        command
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("AKAGANE_DATA_DIR", &self.data)
            .env("AKAGANE_NAMESPACE", &self.namespace)
            .env("AKAGANE_DOCKER_NETWORK", &self.network)
            // Daemons of tests that run at once must not fight over the usual port.
            .env("AKAGANE_SFTP_LISTEN", &self.sftp_listen)
            .envs(self.env.iter().copied());
        command
    }

    /// Returns whether it worked, and what was logged.
    pub async fn enroll(&self, token: &str) -> (bool, String) {
        let mut command = self.command_line();
        command
            .args(["enroll", "--panel", &self.address, "--token-stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let token = format!("  {token}\n");
        // The fake panel runs on this runtime, so the wait must not block it.
        let out = tokio::task::spawn_blocking(move || {
            let mut child = command.spawn().expect("akagane");
            let mut input = child.stdin.take().expect("stdin");
            input.write_all(token.as_bytes()).expect("token");
            drop(input);
            child.wait_with_output().expect("akagane")
        })
        .await
        .expect("join");
        let log = [out.stdout, out.stderr].concat();
        (
            out.status.success(),
            String::from_utf8_lossy(&log).into_owned(),
        )
    }

    pub async fn start_daemon(&mut self) {
        let hellos = self.hellos.len();
        let log = std::fs::File::options()
            .create(true)
            .append(true)
            .open(self.data.join("daemon.log"))
            .expect("log");
        let child = self
            .command_line()
            .arg("run")
            .stderr(log)
            .spawn()
            .expect("akagane");
        self.daemon = Some(child);
        self.wait("Hello", 30, |rig| rig.hellos.len() > hellos)
            .await;
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.data.join("daemon.log")).unwrap_or_default()
    }

    /// SIGTERM, as systemd stops it. Returns how long it took.
    pub fn stop_daemon(&mut self) -> Duration {
        let mut child = self.daemon.take().expect("running");
        let started = std::time::Instant::now();
        run("kill", &["-TERM", &child.id().to_string()]);
        assert!(child.wait().expect("wait").success());
        *self.gateway.connection.lock().expect("lock") = None;
        started.elapsed()
    }

    fn take(&mut self, message: NodeMessage) {
        match message.message {
            Some(node_message::Message::Hello(hello)) => {
                self.statuses.extend(hello.servers.clone());
                self.hellos.push(hello);
            }
            Some(node_message::Message::Heartbeat(beat)) => self.heartbeats.push(beat),
            Some(node_message::Message::Result(result)) => {
                self.results.insert(result.command_id.clone(), result);
            }
            Some(node_message::Message::Status(status)) => self.statuses.push(status),
            Some(node_message::Message::Console(batch)) => {
                let lines = self.consoles.entry(batch.server_id.clone()).or_default();
                if let Some(last) = batch.lines.last() {
                    self.gateway
                        .consoles
                        .lock()
                        .expect("lock")
                        .insert(batch.server_id, last.seq);
                }
                lines.extend(batch.lines);
            }
            Some(node_message::Message::File(response)) => {
                self.responses.insert(response.request_id.clone(), response);
            }
            Some(node_message::Message::FileJob(status)) => self.jobs.push(status),
            Some(node_message::Message::Port(answer)) => {
                self.port_answers.insert(answer.request_id.clone(), answer);
            }
            Some(node_message::Message::HostKey(key)) => {
                self.host_keys.insert(key.request_id.clone(), key);
            }
            Some(_) | None => {}
        }
    }

    /// Reads messages until `done`, or fails after `seconds`.
    pub async fn wait(&mut self, what: &str, seconds: u64, done: impl Fn(&Self) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
        while !done(self) {
            // What is waited for need not come with a message, so it is also looked at
            // every 200 ms.
            let next = tokio::time::timeout(Duration::from_millis(200), self.inbox.recv()).await;
            match next {
                Ok(Some(message)) => self.take(message),
                Err(_) if tokio::time::Instant::now() < deadline => {}
                _ => panic!(
                    "no {what} within {seconds} s\nstates: {:?}\nconsole tail: {:#?}\nlog:\n{}",
                    self.statuses
                        .iter()
                        .map(|s| (s.state(), s.problem.clone()))
                        .collect::<Vec<_>>(),
                    self.consoles
                        .values()
                        .flat_map(|lines| lines.iter().rev().take(15))
                        .map(|line| line.text.chars().take(200).collect::<String>())
                        .collect::<Vec<_>>(),
                    self.log()
                ),
            }
        }
    }

    pub async fn pause(&mut self, time: Duration) {
        let deadline = tokio::time::Instant::now() + time;
        while let Ok(Some(message)) = tokio::time::timeout_at(deadline, self.inbox.recv()).await {
            self.take(message);
        }
    }

    pub fn send(&self, message: panel_message::Message) {
        let connection = self.gateway.connection.lock().expect("lock");
        connection
            .as_ref()
            .expect("connected")
            .to_node
            .send(Ok(PanelMessage {
                message: Some(message),
            }))
            .expect("send");
    }

    /// Stops or goes on reading what the daemon sends.
    pub fn deafen(&self, deaf: bool) {
        self.gateway.deaf.send_replace(deaf);
    }

    pub fn daemon_pid(&self) -> u32 {
        self.daemon.as_ref().expect("running").id()
    }

    /// SIGKILL, as a crash or a power cut.
    pub fn kill_daemon(&mut self) {
        let mut child = self.daemon.take().expect("running");
        child.kill().expect("kill");
        child.wait().expect("wait");
        *self.gateway.connection.lock().expect("lock") = None;
    }

    pub fn send_command(&self, id: &str, server: Uuid, action: Action) {
        let command = Command {
            id: id.to_owned(),
            server_id: server.to_string(),
            action: Some(action),
        };
        let connection = self.gateway.connection.lock().expect("lock");
        connection
            .as_ref()
            .expect("connected")
            .to_node
            .send(Ok(PanelMessage {
                message: Some(panel_message::Message::Command(command)),
            }))
            .expect("send");
    }

    pub async fn result_of(&mut self, id: &str) -> CommandResult {
        let key = id.to_owned();
        self.wait("command result", 30, |rig| rig.results.contains_key(&key))
            .await;
        self.results.remove(id).expect("result")
    }

    pub async fn command(&mut self, server: Uuid, action: Action) -> CommandOutcome {
        let id = new_id().to_string();
        self.send_command(&id, server, action);
        self.result_of(&id).await.outcome()
    }

    pub async fn accept(&mut self, server: Uuid, action: Action) {
        let id = new_id().to_string();
        self.send_command(&id, server, action);
        let result = self.result_of(&id).await;
        assert_eq!(result.outcome(), CommandOutcome::Accepted, "{result:?}");
    }

    pub async fn power(&mut self, server: Uuid, action: PowerAction) -> CommandOutcome {
        self.command(server, Action::Power(action.into())).await
    }

    pub async fn input(&mut self, server: Uuid, line: &str) {
        self.accept(server, Action::Input(line.into())).await;
    }

    pub async fn apply(&mut self, spec: &ServerSpec) -> Uuid {
        let server = new_id();
        self.accept(server, Action::Apply(spec.clone())).await;
        server
    }

    /// Adds a server and installs it.
    pub async fn installed(&mut self, spec: &ServerSpec) -> Uuid {
        let server = self.apply(spec).await;
        self.accept(server, Action::Install(Install {})).await;
        self.state(server, ServerState::Offline, 120).await;
        server
    }

    pub async fn running(&mut self, spec: &ServerSpec) -> Uuid {
        let server = self.installed(spec).await;
        self.accept(server, Action::Power(PowerAction::Start.into()))
            .await;
        self.state(server, ServerState::Running, 60).await;
        server
    }

    pub fn status(&self, server: Uuid) -> Option<&ServerStatus> {
        let id = server.to_string();
        self.statuses.iter().rev().find(|s| s.server_id == id)
    }

    pub fn states(&self, server: Uuid) -> Vec<ServerState> {
        let id = server.to_string();
        let mut states: Vec<_> = self
            .statuses
            .iter()
            .filter(|s| s.server_id == id)
            .map(ServerStatus::state)
            .collect();
        states.dedup();
        states
    }

    pub async fn state(&mut self, server: Uuid, state: ServerState, seconds: u64) -> ServerStatus {
        self.wait(&format!("{state:?}"), seconds, |rig| {
            rig.status(server).is_some_and(|s| s.state() == state)
        })
        .await;
        self.status(server).cloned().expect("status")
    }

    pub fn lines(&self, server: Uuid) -> &[ConsoleLine] {
        self.consoles
            .get(&server.to_string())
            .map_or(&[], Vec::as_slice)
    }

    pub async fn line(&mut self, server: Uuid, wanted: &str, seconds: u64) {
        self.wait(&format!("line {wanted:?}"), seconds, |rig| {
            rig.lines(server).iter().any(|l| l.text.contains(wanted))
        })
        .await;
    }

    /// Deletes, asking until the daemon says nothing is left.
    pub async fn delete(&mut self, server: Uuid) {
        let mut outcome = self.command(server, Action::Delete(Delete {})).await;
        for _ in 0..300 {
            match outcome {
                CommandOutcome::UnknownServer => return,
                CommandOutcome::Accepted => {}
                other => panic!("delete answered {other:?}"),
            }
            self.pause(Duration::from_millis(100)).await;
            outcome = self.command(server, Action::Delete(Delete {})).await;
        }
        panic!("the server was never deleted");
    }

    pub fn container(&self, server: Uuid) -> String {
        format!("{}-{server}", self.namespace)
    }

    pub fn server_dir(&self, server: Uuid) -> PathBuf {
        self.data.join("servers").join(server.to_string())
    }

    pub fn inspect(&self, container: &str) -> serde_json::Value {
        let out = run("docker", &["inspect", container]);
        serde_json::from_str::<serde_json::Value>(&out).expect("json")[0].take()
    }

    pub fn containers(&self) -> Vec<String> {
        let filter = format!("label={}.server", self.namespace);
        run("docker", &["ps", "-aq", "--no-trunc", "--filter", &filter])
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(mut daemon) = self.daemon.take() {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
        // Only what carries this test's own namespace, or a server it made.
        for server in std::fs::read_dir(self.data.join("servers"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let id = server.file_name().to_string_lossy().replace('-', "");
            let _ = Process::new("systemctl")
                .args(["stop", &format!("akagane-{id}.slice")])
                .output();
        }
        for container in self.containers() {
            let _ = Process::new("docker")
                .args(["rm", "-f", "-v", &container])
                .output();
        }
        let private = format!("label={}.network=private", self.namespace);
        let private = Process::new("docker")
            .args(["network", "ls", "-q", "--filter", &private])
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap_or_default();
        for network in private
            .lines()
            .chain([self.namespace.as_str(), self.network.as_str()])
        {
            let _ = Process::new("docker")
                .args(["network", "rm", network])
                .output();
        }
        let comment = format!("akagane:{}", self.namespace);
        for chain in ["DOCKER-USER", "INPUT"] {
            let rules = Process::new("iptables")
                .args(["-w", "-S", chain])
                .output()
                .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
                .unwrap_or_default();
            for rule in rules.lines().filter(|r| r.contains(&comment)) {
                let mut args = vec!["-w"];
                args.extend(rule.split_whitespace().map(|a| a.trim_matches('"')));
                args[1] = "-D";
                let _ = Process::new("iptables").args(&args).output();
            }
        }
    }
}

pub fn spec(mode: &str) -> ServerSpec {
    ServerSpec {
        image: IMAGE.into(),
        mounts: Vec::new(),
        sleep: None,
        private_network: None,
        startup: format!("bash run.sh {mode}"),
        environment: [("GREETING".to_owned(), "hello".to_owned())].into(),
        ports: Vec::new(),
        limits: Some(Limits {
            memory_bytes: 256 * MIB,
            cpu_percent: 100,
            disk_bytes: 100 * MIB,
            processes: 128,
        }),
        ready_contains: vec!["not this".into(), "READY".into()],
        stop: Some(StopMethod {
            method: Some(Method::Command("stop".into())),
            timeout_seconds: 10,
        }),
        install: Some(InstallSpec {
            image: IMAGE.into(),
            entrypoint: "bash".into(),
            script: INSTALL.into(),
            timeout_seconds: 60,
            root: false,
        }),
        config_files: Vec::new(),
    }
}

pub fn port(port: u32) -> PortBinding {
    PortBinding {
        ip: "127.0.0.1".into(),
        port,
        udp: false,
    }
}

pub fn properties(path: &str, pairs: &[(&str, &str)]) -> ConfigFile {
    ConfigFile {
        path: path.into(),
        parser: 1,
        set: pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        booleans: Vec::new(),
    }
}

pub fn new_id() -> Uuid {
    let mut random = [0; 16];
    getrandom::fill(&mut random).expect("randomness");
    uuid::Builder::from_random_bytes(random).into_uuid()
}
