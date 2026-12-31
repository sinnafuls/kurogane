//! A panel started the way `kurogane serve` starts it, its users, and a node played by the
//! test through [`kurogane::hub::Hub`], which is where the gateway hands over.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use axum::http::Method;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use kurogane::{
    AppState, Config, gateway,
    hub::{Connection, Hub},
    supervisor,
};
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{
    self, Command, CommandOutcome, CommandResult, ConsoleBatch, ConsoleLine, ConsoleSource,
    Heartbeat, Hello, NodeMessage, NodeSystem, PortAnswer, PortRequest, PowerAction, ServerSpec,
    ServerStats, ServerStatus, command::Action, node_message::Message, panel_message,
};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::{sync::watch, task::JoinHandle, time::Instant};
use uuid::Uuid;

use crate::support::*;

pub const GIB: i64 = 1024 * 1024 * 1024;

/// What every account of a test signs in with: [`PASSWORD`].
static HASH: LazyLock<String> =
    LazyLock::new(|| kurogane::auth::password::hash(PASSWORD).expect("hash"));

/// How long anything the panel does in the background may take.
pub const SOON: Duration = Duration::from_secs(15);

/// The allocations every node of a test starts with.
pub const FIRST_PORT: u16 = 25640;
pub const LAST_PORT: u16 = 25649;

#[derive(Clone, Debug)]
pub struct User {
    pub id: Uuid,
    pub token: String,
}

/// A pool for a panel. The pools `sqlx::test` hands out share twenty connections among all the
/// tests that are running, which a few panels and their background work use up.
async fn own_pool(pool: &PgPool) -> PgPool {
    PgPoolOptions::new()
        .max_connections(5)
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("connect to the test's database")
}

pub struct Fleet {
    pub pool: PgPool,
    pub state: AppState,
    pub panel: Panel,
    pub admin: User,
    pub data: TempDir,
}

impl Drop for Fleet {
    fn drop(&mut self) {
        // Or the test's database could not be dropped afterwards.
        let pool = self.pool.clone();
        tokio::spawn(async move { pool.close().await });
    }
}

pub fn fleet_config(data: &TempDir) -> Config {
    let mut config = config(ORIGIN, &[]);
    config.data_dir = data.path().to_path_buf();
    config
}

/// What `kurogane serve` does before it accepts connections.
pub async fn start_services(state: &AppState) {
    kurogane::secret_key::start(state)
        .await
        .expect("secret.key is read or made");
    supervisor::start(state)
        .await
        .expect("the supervisor starts");
    kurogane::databases::start(state)
        .await
        .expect("the databases start");
    gateway::start(state).await.expect("the gateway starts");
}

/// An account with a session, made in the database: these tests are not about signing in.
pub async fn user(pool: &PgPool, name: &str, is_admin: bool) -> User {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO users (id, username, email, password_hash, is_admin) \
         VALUES ($1, $2, $3, $5, $4)",
    )
    .bind(id)
    .bind(name)
    .bind(format!("{name}@example.test"))
    .bind(is_admin)
    .bind(HASH.as_str())
    .execute(pool)
    .await
    .expect("insert a user");
    let token = session(pool, id).await;
    User { id, token }
}

/// One more session for an account, returning the cookie value.
pub async fn session(pool: &PgPool, user_id: Uuid) -> String {
    let mut secret = [0; 32];
    getrandom::fill(&mut secret).expect("random bytes");
    let token = URL_SAFE_NO_PAD.encode(secret);
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, expires_at, last_ip, user_agent) \
         VALUES ($1, $2, $3, now() + interval '7 days', $4, 'test')",
    )
    .bind(Uuid::now_v7())
    .bind(user_id)
    .bind(token_hash(&token))
    .bind(PEER)
    .execute(pool)
    .await
    .expect("insert a session");
    token
}

impl Fleet {
    pub async fn start(pool: &PgPool) -> Self {
        let data = tempfile::tempdir().expect("a data directory");
        let config = fleet_config(&data);
        Self::with(pool, data, config).await
    }

    pub async fn with(pool: &PgPool, data: TempDir, config: Config) -> Self {
        let pool = &own_pool(pool).await;
        let state = AppState::new(pool.clone(), config);
        start_services(&state).await;
        let panel = Panel::from_state(state.clone());
        let admin = user(pool, "root", true).await;
        let signed_in = panel.session(&admin.token).await;
        assert_eq!(signed_in.status, 200, "the inserted session works");
        Self {
            pool: pool.clone(),
            state,
            panel,
            admin,
            data,
        }
    }

    pub async fn user(&self, name: &str) -> User {
        user(&self.pool, name, false).await
    }

    /// What a restart of the panel's process leaves: the database and the data directory.
    /// Nodes have to connect again, to the new hub.
    pub async fn restart(&mut self) {
        self.restart_with(fleet_config(&self.data)).await;
    }

    pub async fn restart_with(&mut self, config: Config) {
        // A process that ends takes its connections with it; the old panel here lives on.
        let nodes: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM nodes")
            .fetch_all(&self.pool)
            .await
            .expect("the nodes");
        for node in nodes {
            self.state.hub.disconnect(node).await;
        }
        self.state = AppState::new(self.pool.clone(), config);
        start_services(&self.state).await;
        self.panel = Panel::from_state(self.state.clone());
    }

    /// Sends a request under `/api/v1` as the panel's own page would.
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        user: Option<&User>,
        body: Option<&Value>,
    ) -> Reply {
        let mut call = Call::new(method.clone(), &format!("/api/v1{path}"));
        if method != Method::GET {
            call = call.origin(ORIGIN);
        }
        if let Some(user) = user {
            call = call.session(&user.token);
        }
        if let Some(body) = body {
            call = call.json(body);
        }
        self.panel.send(call).await
    }

    pub async fn get(&self, user: &User, path: &str) -> Reply {
        self.request(Method::GET, path, Some(user), None).await
    }

    pub async fn post(&self, user: &User, path: &str, body: &Value) -> Reply {
        self.request(Method::POST, path, Some(user), Some(body))
            .await
    }

    /// A GET as the admin that has to succeed.
    pub async fn read(&self, path: &str) -> Value {
        let reply = self.get(&self.admin, path).await;
        assert_eq!(reply.status, 200, "GET {path}: {reply:?}");
        reply.json()
    }

    /// Reads `path` as the admin until `done` accepts the answer.
    pub async fn until(&self, path: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + SOON;
        loop {
            let reply = self.get(&self.admin, path).await;
            if reply.status == 200 && done(&reply.json()) {
                return reply.json();
            }
            assert!(
                Instant::now() < deadline,
                "waited for {what} at {path}, last answer: {reply:?}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub async fn server_state(&self, server: Uuid, state: &str) -> Value {
        self.until(&format!("/servers/{server}"), state, |body| {
            body["status"]["state"] == state
        })
        .await
    }

    pub async fn job_status(&self, job: Uuid, status: &str) -> Value {
        self.until(&format!("/jobs/{job}"), status, |body| {
            body["status"] == status
        })
        .await
    }

    /// Creates a node through the API.
    pub async fn new_node(&self, name: &str) -> Value {
        let body = json!({ "name": name, "public_address": "203.0.113.10" });
        let reply = self.post(&self.admin, "/admin/nodes", &body).await;
        assert_eq!(reply.status, 201, "create node {name}: {reply:?}");
        reply.json()
    }

    pub async fn allocate(&self, node: Uuid, ports: &str) {
        let body = json!({ "ip": "127.0.0.1", "ports": ports });
        let reply = self
            .post(
                &self.admin,
                &format!("/admin/nodes/{node}/allocations"),
                &body,
            )
            .await;
        assert_eq!(reply.status, 201, "allocate {ports}: {reply:?}");
    }

    /// Marks a node as enrolled, for tests that do not go through the gateway.
    pub async fn mark_enrolled(&self, node: Uuid) {
        let mut fingerprint = [0; 32];
        getrandom::fill(&mut fingerprint).expect("random bytes");
        sqlx::query("UPDATE nodes SET certificate_fingerprint = $2 WHERE id = $1")
            .bind(node)
            .bind(fingerprint.as_slice())
            .execute(&self.pool)
            .await
            .expect("set a fingerprint");
        sqlx::query("DELETE FROM node_enrollments WHERE node_id = $1")
            .bind(node)
            .execute(&self.pool)
            .await
            .expect("delete the token");
    }

    /// An enrolled node with ports, connected.
    pub async fn node(&self, name: &str) -> FakeNode {
        let created = self.new_node(name).await;
        let id = uuid(&created["node"]["id"]);
        self.mark_enrolled(id).await;
        self.allocate(id, &format!("{FIRST_PORT}-{LAST_PORT}"))
            .await;
        FakeNode::connect(self.state.hub.clone(), id, Vec::new()).await
    }

    pub async fn template(&self) -> Value {
        let templates = self.read("/admin/templates").await;
        templates["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|template| template["slug"] == "minecraft-paper")
            .unwrap_or_else(|| panic!("no Minecraft template in {templates}"))
            .clone()
    }

    /// A body for `POST /servers` that is valid as it stands.
    pub async fn server_body(&self, node: Uuid, name: &str) -> Value {
        json!({
            "name": name,
            "template_id": self.template().await["id"],
            "node_id": node,
            "limits": { "memory_bytes": 2 * GIB, "cpu_percent": 200, "disk_bytes": 10 * GIB },
            "variables": { "EULA": "true" }
        })
    }

    pub async fn create(&self, body: &Value) -> Created {
        let reply = self.post(&self.admin, "/servers", body).await;
        assert_eq!(reply.status, 202, "create {body}: {reply:?}");
        let body = reply.json();
        Created {
            server: uuid(&body["server"]["id"]),
            job: uuid(&body["job"]["id"]),
            body,
        }
    }

    /// A server whose install has not finished.
    pub async fn installing(&self, node: &FakeNode, name: &str) -> Created {
        let body = self.server_body(node.id, name).await;
        self.installing_from(node, &body).await
    }

    /// The same, made from a body of the test's own.
    pub async fn installing_from(&self, node: &FakeNode, body: &Value) -> Created {
        let created = self.create(body).await;
        node.wait_for(created.server, "install", 1).await;
        node.report(created.server, State::Installing).await;
        self.server_state(created.server, "installing").await;
        created
    }

    /// A server that was installed, started by the panel and became ready.
    pub async fn running(&self, node: &FakeNode, name: &str) -> Created {
        let body = self.server_body(node.id, name).await;
        self.running_from(node, &body).await
    }

    pub async fn running_from(&self, node: &FakeNode, body: &Value) -> Created {
        let created = self.installing_from(node, body).await;
        node.report(created.server, State::Offline).await;
        node.wait_for(created.server, "start", 1).await;
        node.report(created.server, State::Starting).await;
        node.report(created.server, State::Running).await;
        self.server_state(created.server, "running").await;
        self.job_status(created.job, "succeeded").await;
        created
    }

    /// A server that was running and that its admin stopped.
    pub async fn offline(&self, node: &FakeNode, name: &str) -> Created {
        let body = self.server_body(node.id, name).await;
        self.offline_from(node, &body).await
    }

    pub async fn offline_from(&self, node: &FakeNode, body: &Value) -> Created {
        let created = self.running_from(node, body).await;
        let reply = self.power(&self.admin, created.server, "stop").await;
        assert_eq!(reply.status, 202, "stop: {reply:?}");
        node.report(created.server, State::Stopping).await;
        node.report(created.server, State::Offline).await;
        self.server_state(created.server, "offline").await;
        created
    }

    pub async fn power(&self, user: &User, server: Uuid, action: &str) -> Reply {
        self.post(
            user,
            &format!("/servers/{server}/power"),
            &json!({ "action": action }),
        )
        .await
    }

    pub async fn delete_server(&self, user: &User, server: Uuid, name: &str) -> Reply {
        let body = json!({ "name": name });
        self.request(
            Method::DELETE,
            &format!("/servers/{server}"),
            Some(user),
            Some(&body),
        )
        .await
    }

    pub async fn reinstall(&self, user: &User, server: Uuid, name: &str) -> Reply {
        self.post(
            user,
            &format!("/servers/{server}/reinstall"),
            &json!({ "name": name }),
        )
        .await
    }

    pub async fn set_owner(&self, server: Uuid, owner: &User) {
        sqlx::query("UPDATE servers SET owner_id = $2 WHERE id = $1")
            .bind(server)
            .bind(owner.id)
            .execute(&self.pool)
            .await
            .expect("set the owner");
    }

    pub async fn share(&self, server: Uuid, user: &User, permissions: &[&str]) {
        sqlx::query(
            "INSERT INTO server_members (server_id, user_id, permissions) VALUES ($1, $2, $3)",
        )
        .bind(server)
        .bind(user.id)
        .bind(permissions)
        .execute(&self.pool)
        .await
        .expect("shares the server");
    }

    pub async fn suspend(&self, server: Uuid) {
        sqlx::query("UPDATE servers SET suspended = true WHERE id = $1")
            .bind(server)
            .execute(&self.pool)
            .await
            .expect("suspend");
    }

    pub async fn count(&self, table: &'static str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
            .fetch_one(&self.pool)
            .await
            .expect("count")
    }

    /// The ports a server holds, as (port, protocol), in order.
    pub async fn ports_of(&self, node: Uuid, server: Uuid) -> Vec<(i64, String)> {
        let page = self
            .read(&format!("/admin/nodes/{node}/allocations?limit=100"))
            .await;
        let mut ports: Vec<(i64, String)> = page["items"]
            .as_array()
            .expect("items")
            .iter()
            .filter(|item| item["server_id"] == server.to_string())
            .map(|item| {
                (
                    item["port"].as_i64().expect("port"),
                    item["protocol"].as_str().expect("protocol").to_owned(),
                )
            })
            .collect();
        ports.sort();
        ports
    }
}

pub struct Created {
    pub server: Uuid,
    pub job: Uuid,
    pub body: Value,
}

pub fn uuid(value: &Value) -> Uuid {
    value
        .as_str()
        .and_then(|text| Uuid::parse_str(text).ok())
        .unwrap_or_else(|| panic!("not a UUID: {value}"))
}

/// How the fake node answers commands.
#[derive(Default)]
struct Behaviour {
    /// Overrides the answer to every command of this kind.
    answers: HashMap<&'static str, CommandOutcome>,
    /// Commands of this kind get no answer.
    silent: Vec<&'static str>,
    /// How many times a delete is answered `ACCEPTED` before the server is gone.
    deletes_left: usize,
    /// What the node holds, which decides whether a power action is allowed.
    states: HashMap<Uuid, State>,
    /// Crashed servers that wait for their automatic restart.
    restart_pending: Vec<Uuid>,
    /// Stopped servers that sleep, which a stop or a kill also takes.
    asleep: Vec<Uuid>,
    /// What is answered to a question to a game, its ID aside. Nothing is, as by a daemon
    /// older than the question, while this is None.
    port_answer: Option<PortAnswer>,
    /// Every such question received.
    port_requests: Vec<PortRequest>,
}

pub struct FakeNode {
    pub id: Uuid,
    hub: Arc<Hub>,
    connection: Arc<Connection>,
    behaviour: Arc<Mutex<Behaviour>>,
    commands: watch::Receiver<Vec<Command>>,
    task: JoinHandle<()>,
}

impl Drop for FakeNode {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// `apply`, `install`, `input`, `delete`, or the power action's name.
pub fn kind(command: &Command) -> &'static str {
    match &command.action {
        Some(Action::Apply(_)) => "apply",
        Some(Action::Install(_)) => "install",
        Some(Action::Input(_)) => "input",
        Some(Action::Delete(_)) => "delete",
        Some(Action::Power(action)) => match PowerAction::try_from(*action) {
            Ok(PowerAction::Start) => "start",
            Ok(PowerAction::Stop) => "stop",
            Ok(PowerAction::Restart) => "restart",
            Ok(PowerAction::Kill) => "kill",
            _ => "unspecified",
        },
        None => "none",
    }
}

fn specs_in(commands: &[Command], server: Uuid) -> Vec<ServerSpec> {
    let server = server.to_string();
    commands
        .iter()
        .filter(|command| command.server_id == server)
        .filter_map(|command| match &command.action {
            Some(Action::Apply(spec)) => Some(spec.clone()),
            _ => None,
        })
        .collect()
}

fn state_name(state: i32) -> &'static str {
    match v1::ServerState::try_from(state).expect("a state") {
        v1::ServerState::Unspecified => "",
        v1::ServerState::Created => "created",
        v1::ServerState::Installing => "installing",
        v1::ServerState::InstallFailed => "install_failed",
        v1::ServerState::Offline => "offline",
        v1::ServerState::Starting => "starting",
        v1::ServerState::Running => "running",
        v1::ServerState::Stopping => "stopping",
        v1::ServerState::Crashed => "crashed",
    }
}

fn status(server: Uuid, state: State) -> ServerStatus {
    let now = (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64;
    ServerStatus {
        server_id: server.to_string(),
        state: v1::ServerState::from(state).into(),
        changed_at_ms: now,
        started_at_ms: state.is_live().then_some(now),
        exit_code: None,
        out_of_memory: false,
        problem: String::new(),
        asleep: false,
        private_network: None,
    }
}

impl Behaviour {
    fn answer(&mut self, command: &Command) -> Option<CommandOutcome> {
        let kind = kind(command);
        if self.silent.contains(&kind) {
            return None;
        }
        if let Some(outcome) = self.answers.get(kind) {
            return Some(*outcome);
        }
        let server = Uuid::parse_str(&command.server_id).expect("a server ID");
        let state = self.states.get(&server).copied();
        let live = matches!(state, Some(State::Starting | State::Running));
        let pending = self.restart_pending.contains(&server);
        let asleep = self.asleep.contains(&server);
        let allowed = match kind {
            "start" => matches!(state, Some(State::Offline | State::Crashed)),
            "stop" => live || pending || asleep,
            "restart" | "input" => live,
            "kill" => live || pending || asleep || state == Some(State::Stopping),
            "delete" => {
                if self.deletes_left == 0 {
                    return Some(CommandOutcome::UnknownServer);
                }
                self.deletes_left -= 1;
                true
            }
            _ => true,
        };
        Some(if allowed {
            CommandOutcome::Accepted
        } else {
            CommandOutcome::Conflict
        })
    }
}

impl FakeNode {
    /// Connects a node that holds `servers`.
    pub async fn connect(hub: Arc<Hub>, id: Uuid, servers: Vec<(Uuid, State)>) -> Self {
        let servers = servers
            .iter()
            .map(|(server, state)| status(*server, *state))
            .collect();
        Self::connect_reporting(hub, id, servers).await
    }

    /// Connects a node that says this of the servers it holds.
    pub async fn connect_reporting(hub: Arc<Hub>, id: Uuid, servers: Vec<ServerStatus>) -> Self {
        let mut behaviour = Behaviour {
            deletes_left: 1,
            ..Behaviour::default()
        };
        for held in &servers {
            let server = Uuid::parse_str(&held.server_id).expect("a server ID");
            let state = State::parse(state_name(held.state)).expect("a state");
            behaviour.states.insert(server, state);
            if held.asleep {
                behaviour.asleep.push(server);
            }
        }
        let hello = Hello {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            system: Some(NodeSystem {
                os: "Debian 13".to_owned(),
                arch: "x86_64".to_owned(),
                cpu_cores: 8,
                memory_bytes: 32 * GIB as u64,
                disk_bytes: 500 * GIB as u64,
            }),
            servers,
            ..Default::default()
        };
        let mut connection = hub.connect(id, hello).await;
        let mut messages =
            std::mem::replace(&mut connection.messages, tokio::sync::mpsc::channel(1).1);
        let connection = Arc::new(connection);
        let behaviour = Arc::new(Mutex::new(behaviour));
        let (seen, commands) = watch::channel(Vec::new());
        let task = tokio::spawn({
            let (hub, connection, behaviour) = (hub.clone(), connection.clone(), behaviour.clone());
            async move {
                while let Some(message) = messages.recv().await {
                    let command = match message.message {
                        Some(panel_message::Message::Command(command)) => command,
                        Some(panel_message::Message::Port(request)) => {
                            let answer = {
                                let mut behaviour = behaviour.lock().expect("behaviour");
                                behaviour.port_requests.push(request.clone());
                                behaviour.port_answer.clone()
                            };
                            if let Some(mut answer) = answer {
                                answer.request_id = request.id;
                                let message = NodeMessage {
                                    message: Some(Message::Port(answer)),
                                };
                                hub.received(&connection, message).await;
                            }
                            continue;
                        }
                        _ => continue,
                    };
                    let outcome = behaviour.lock().expect("behaviour").answer(&command);
                    let command_id = command.id.clone();
                    seen.send_modify(|all| all.push(command));
                    if let Some(outcome) = outcome {
                        let result = CommandResult {
                            command_id,
                            outcome: outcome.into(),
                            detail: match outcome {
                                CommandOutcome::Accepted => String::new(),
                                _ => "the test node refused".to_owned(),
                            },
                        };
                        let message = NodeMessage {
                            message: Some(Message::Result(result)),
                        };
                        hub.received(&connection, message).await;
                    }
                }
                // Dropping the sender tells the test that the panel closed the connection.
            }
        });
        Self {
            id,
            hub,
            connection,
            behaviour,
            commands,
            task,
        }
    }

    fn behaviour(&self) -> std::sync::MutexGuard<'_, Behaviour> {
        self.behaviour.lock().expect("behaviour")
    }

    pub fn answer_with(&self, kind: &'static str, outcome: CommandOutcome) {
        self.behaviour().answers.insert(kind, outcome);
    }

    pub fn answer_normally(&self, kind: &'static str) {
        let mut behaviour = self.behaviour();
        behaviour.answers.remove(kind);
        behaviour.silent.retain(|silent| *silent != kind);
    }

    pub fn stay_silent(&self, kind: &'static str) {
        self.behaviour().silent.push(kind);
    }

    /// Answers every question to a game from now on with this.
    pub fn answer_ports(&self, answer: PortAnswer) {
        self.behaviour().port_answer = Some(answer);
    }

    /// Every question to a game received so far.
    pub fn port_requests(&self) -> Vec<PortRequest> {
        self.behaviour().port_requests.clone()
    }

    pub fn accept_deletes(&self, times: usize) {
        self.behaviour().deletes_left = times;
    }

    /// Every command received so far.
    pub fn commands(&self) -> Vec<Command> {
        self.commands.borrow().clone()
    }

    /// The kinds of the commands about one server, in order.
    pub fn kinds(&self, server: Uuid) -> Vec<&'static str> {
        self.commands()
            .iter()
            .filter(|command| command.server_id == server.to_string())
            .map(kind)
            .collect()
    }

    /// Waits for the `nth` command of a kind about a server.
    pub async fn wait_for(&self, server: Uuid, wanted: &str, nth: usize) -> Command {
        let mut commands = self.commands.clone();
        let server = server.to_string();
        let found = tokio::time::timeout(SOON, async {
            loop {
                let found = commands
                    .borrow_and_update()
                    .iter()
                    .filter(|command| command.server_id == server && kind(command) == wanted)
                    .nth(nth - 1)
                    .cloned();
                if let Some(command) = found {
                    return command;
                }
                commands
                    .changed()
                    .await
                    .expect("the node is still connected");
            }
        })
        .await;
        found.unwrap_or_else(|_| {
            let seen: Vec<_> = self.commands().iter().map(kind).collect();
            panic!("the panel sent no {wanted} number {nth} for {server}, only {seen:?}")
        })
    }

    /// Every set of settings sent for a server, oldest first.
    pub fn specs(&self, server: Uuid) -> Vec<ServerSpec> {
        specs_in(&self.commands(), server)
    }

    /// Waits until the settings sent last for a server pass `done`, and returns them.
    pub async fn wait_for_spec(
        &self,
        server: Uuid,
        what: &str,
        done: impl Fn(&ServerSpec) -> bool,
    ) -> ServerSpec {
        let mut commands = self.commands.clone();
        let found = tokio::time::timeout(SOON, async {
            loop {
                let last = specs_in(&commands.borrow_and_update(), server).pop();
                if let Some(spec) = last.filter(&done) {
                    return spec;
                }
                commands
                    .changed()
                    .await
                    .expect("the node is still connected");
            }
        })
        .await;
        found.unwrap_or_else(|_| {
            panic!(
                "no settings with {what} for {server}; sent: {:#?}",
                self.specs(server)
            )
        })
    }

    /// The settings in force when the `nth` command of a kind about a server arrived.
    pub async fn spec_before(&self, server: Uuid, wanted: &str, nth: usize) -> ServerSpec {
        let target = self.wait_for(server, wanted, nth).await;
        let commands = self.commands();
        let at = commands
            .iter()
            .position(|command| command.id == target.id)
            .expect("the command was received");
        specs_in(&commands[..at], server)
            .pop()
            .unwrap_or_else(|| panic!("no settings were sent before {wanted} number {nth}"))
    }

    /// True once the panel has closed this connection.
    pub async fn closed_by_panel(&self) -> bool {
        let mut commands = self.commands.clone();
        tokio::time::timeout(SOON, async { while commands.changed().await.is_ok() {} })
            .await
            .is_ok()
    }

    async fn send(&self, message: Message) {
        let message = NodeMessage {
            message: Some(message),
        };
        self.hub.received(&self.connection, message).await;
    }

    pub async fn report(&self, server: Uuid, state: State) {
        self.report_status(server, state, status(server, state))
            .await;
    }

    pub async fn report_status(&self, server: Uuid, state: State, status: ServerStatus) {
        {
            let mut behaviour = self.behaviour();
            behaviour.states.insert(server, state);
            behaviour.asleep.retain(|asleep| *asleep != server);
            if status.asleep {
                behaviour.asleep.push(server);
            }
        }
        self.send(Message::Status(status)).await;
    }

    pub fn status(server: Uuid, state: State) -> ServerStatus {
        status(server, state)
    }

    /// Stopped because nobody played.
    pub fn asleep(server: Uuid) -> ServerStatus {
        ServerStatus {
            asleep: true,
            ..status(server, State::Offline)
        }
    }

    /// Reports that the server has gone to sleep.
    pub async fn fall_asleep(&self, server: Uuid) {
        self.report_status(server, State::Offline, Self::asleep(server))
            .await;
    }

    /// A crash after which the node is going to start the server again.
    pub async fn crash_and_wait_to_restart(&self, server: Uuid) {
        self.behaviour().restart_pending.push(server);
        let mut crashed = status(server, State::Crashed);
        crashed.exit_code = Some(1);
        self.report_status(server, State::Crashed, crashed).await;
    }

    pub async fn lines(&self, server: Uuid, seqs: impl IntoIterator<Item = u64>) {
        let lines = seqs
            .into_iter()
            .map(|seq| ConsoleLine {
                seq,
                at_ms: 1_800_000_000_000 + seq as i64,
                source: ConsoleSource::Server.into(),
                text: format!("line {seq}"),
            })
            .collect();
        self.console(server, lines).await;
    }

    pub async fn console(&self, server: Uuid, lines: Vec<ConsoleLine>) {
        self.send(Message::Console(ConsoleBatch {
            server_id: server.to_string(),
            lines,
        }))
        .await;
    }

    pub async fn heartbeat(&self, servers: Vec<ServerStats>) {
        self.send(Message::Heartbeat(Heartbeat {
            cpu_percent: 150.0,
            memory_used_bytes: 4 * GIB as u64,
            disk_used_bytes: 20 * GIB as u64,
            servers,
        }))
        .await;
    }
}
