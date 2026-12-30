//! A panel with its own database, and a node that is driven through the hub.

use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{HeaderMap, Method, Request, StatusCode},
};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use kurogane_db::{PgPool, sessions};
use kurogane_proto::v1::{
    self, CommandOutcome, CommandResult, Hello, NodeMessage, PowerAction, ServerState,
    ServerStatus, command::Action, node_message, panel_message,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;
use time::OffsetDateTime;
use tokio::{net::TcpListener, sync::mpsc, time::timeout};
use uuid::Uuid;

use crate::{AppState, Config, hub::Connection, router, serve, supervisor};

pub const ORIGIN: &str = "http://localhost:8080";
pub const SOON: Duration = Duration::from_secs(20);
const GIB: i64 = 1 << 30;

pub struct Caller {
    pub id: Uuid,
    pub session_id: Uuid,
    pub token: String,
}

impl Caller {
    pub fn cookie(&self) -> String {
        format!("__Host-kurogane_session={}", self.token)
    }
}

pub struct Panel {
    pub state: AppState,
    pub db: PgPool,
    app: Router,
}

pub struct Reply {
    pub status: StatusCode,
    pub body: Value,
}

impl Reply {
    #[track_caller]
    pub fn problem(&self, status: u16, code: &str) {
        assert_eq!(self.status.as_u16(), status, "{}", self.body);
        assert_eq!(self.body["code"], code, "{}", self.body);
    }

    #[track_caller]
    pub fn fields(&self, expected: &[&str]) {
        self.problem(422, "validation_failed");
        let mut named: Vec<&str> = self.body["errors"]
            .as_array()
            .expect("errors")
            .iter()
            .filter_map(|error| error["field"].as_str())
            .collect();
        named.sort_unstable();
        let mut expected = expected.to_vec();
        expected.sort_unstable();
        assert_eq!(named, expected, "{}", self.body);
    }

    #[track_caller]
    pub fn ok(&self, status: u16) -> &Value {
        assert_eq!(self.status.as_u16(), status, "{}", self.body);
        &self.body
    }

    #[track_caller]
    pub fn id(&self, pointer: &str) -> Uuid {
        self.body
            .pointer(pointer)
            .and_then(Value::as_str)
            .and_then(|id| id.parse().ok())
            .unwrap_or_else(|| panic!("no ID at {pointer}: {}", self.body))
    }
}

impl Panel {
    pub async fn new(db: &PgPool) -> Self {
        // All of sqlx's test pools share one small limit, which tests run side by side use up.
        let db = PgPoolOptions::new()
            .max_connections(4)
            .connect_with((*db.connect_options()).clone())
            .await
            .expect("pool");
        let config = Config {
            listen: ([127, 0, 0, 1], 0).into(),
            public_url: ORIGIN.parse().expect("url"),
            trusted_proxies: Vec::new(),
            data_dir: "unused".into(),
            node_listen: ([127, 0, 0, 1], 0).into(),
            node_address: None,
            source_url: None,
        };
        Self::around(AppState::new(db, config)).await
    }

    /// The panel of a state that something else, such as the node gateway, also uses.
    pub async fn around(state: AppState) -> Self {
        supervisor::start(&state).await.expect("supervisor");
        let db = state.db.clone();
        Self {
            app: router(state.clone()),
            state,
            db,
        }
    }

    /// Serves the panel on a port of its own, as `main` does.
    pub async fn listen(&self) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let address = listener.local_addr().expect("address");
        let app = self.app.clone();
        tokio::spawn(serve::serve(listener, app, std::future::pending()));
        address
    }

    pub async fn user(&self, name: &str, admin: bool) -> Caller {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO users (id, username, email, password_hash, is_admin) \
             VALUES ($1, $2, $2 || '@example.test', 'x', $3)",
        )
        .bind(id)
        .bind(name)
        .bind(admin)
        .execute(&self.db)
        .await
        .expect("user");
        let token = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(Uuid::now_v7().as_bytes()));
        let now = OffsetDateTime::now_utc();
        let session_id = Uuid::now_v7();
        let session = sessions::NewSession {
            id: session_id,
            user_id: id,
            token_hash: &Sha256::digest(&token),
            now,
            expires_at: now + time::Duration::days(1),
            last_ip: "127.0.0.1",
            user_agent: "",
        };
        sessions::create(&self.db, &session, &[])
            .await
            .expect("session");
        Caller {
            id,
            session_id,
            token,
        }
    }

    /// Every audit entry, oldest first.
    pub async fn audit(&self) -> Vec<Value> {
        sqlx::query_scalar::<_, String>("SELECT row_to_json(a)::text FROM audit_log a ORDER BY id")
            .fetch_all(&self.db)
            .await
            .expect("entries")
            .iter()
            .map(|entry| serde_json::from_str(entry).expect("JSON"))
            .collect()
    }

    /// The actions recorded so far, oldest first.
    pub async fn actions(&self) -> Vec<String> {
        self.audit()
            .await
            .iter()
            .map(|entry| entry["action"].as_str().expect("an action").to_owned())
            .collect()
    }

    /// The reply to a GET as it is sent: status, headers and text.
    pub async fn raw(&self, path: &str, caller: &Caller) -> (u16, HeaderMap, String) {
        let (status, headers, bytes) = self.bytes(path, caller, "identity").await;
        (status, headers, String::from_utf8(bytes).expect("UTF-8"))
    }

    /// As [`Panel::raw`], asking for an encoding. The body is read to its end.
    pub async fn bytes(
        &self,
        path: &str,
        caller: &Caller,
        encoding: &str,
    ) -> (u16, HeaderMap, Vec<u8>) {
        let mut request = Request::builder()
            .uri(path)
            .header("cookie", caller.cookie())
            .header("accept-encoding", encoding)
            .body(Body::empty())
            .expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let response = tower::ServiceExt::oneshot(self.app.clone(), request)
            .await
            .expect("infallible");
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), 1 << 22).await.expect("body");
        (status, headers, bytes.to_vec())
    }

    /// A GET whose reply is read piece by piece, as a slow reader would.
    pub async fn stream(&self, path: &str, name: &str, value: &str) -> Body {
        let mut request = Request::builder()
            .uri(path)
            .header(name, value)
            .body(Body::empty())
            .expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let response = tower::ServiceExt::oneshot(self.app.clone(), request)
            .await
            .expect("infallible");
        assert_eq!(response.status(), StatusCode::OK);
        response.into_body()
    }

    /// An API key of `owner` with these permissions, as its `Authorization` header.
    pub async fn api_key(&self, owner: &Caller, permissions: &[&str], admin: bool) -> String {
        let id = Uuid::now_v7();
        let secret = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(id.as_bytes()));
        let key = format!("kg_{secret}");
        sqlx::query(
            "INSERT INTO api_keys (id, user_id, name, prefix, key_hash, permissions, admin) \
             VALUES ($1, $2, 'ci', 'kg_', $3, $4, $5)",
        )
        .bind(id)
        .bind(owner.id)
        .bind(Sha256::digest(&key).as_slice())
        .bind(permissions)
        .bind(admin)
        .execute(&self.db)
        .await
        .expect("key");
        format!("Bearer {key}")
    }

    /// A request with an API key and nothing else.
    pub async fn with_key(&self, method: Method, path: &str, key: &str, body: Value) -> Reply {
        let headers = [("authorization", key), ("content-type", "application/json")];
        self.request(method, path, None, &headers, Some(body.to_string()))
            .await
    }

    /// A node with ports 25565 to `last`.
    pub async fn node(&self, name: &str, last: i32) -> Uuid {
        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO nodes (id, name, public_address) VALUES ($1, $2, 'play.test')")
            .bind(id)
            .bind(name)
            .execute(&self.db)
            .await
            .expect("node");
        self.ports(id, last).await;
        id
    }

    /// Gives a node the ports 25565 to `last`.
    pub async fn ports(&self, id: Uuid, last: i32) {
        for port in 25565..=last {
            for protocol in ["tcp", "udp"] {
                sqlx::query(
                    "INSERT INTO allocations (id, node_id, ip, port, protocol) \
                     VALUES ($1, $2, '0.0.0.0', $3, $4)",
                )
                .bind(Uuid::now_v7())
                .bind(id)
                .bind(port)
                .bind(protocol)
                .execute(&self.db)
                .await
                .expect("allocation");
            }
        }
    }

    pub async fn template(&self) -> Uuid {
        sqlx::query_scalar(
            "SELECT id FROM templates WHERE slug = 'minecraft-paper' ORDER BY version DESC LIMIT 1",
        )
        .fetch_one(&self.db)
        .await
        .expect("template")
    }

    /// Stores a server as it would be some time after its creation.
    pub async fn server(&self, owner: &Caller, node: Uuid, state: &str, desired: &str) -> Uuid {
        let id = Uuid::now_v7();
        let template = self.template().await;
        sqlx::query(
            "INSERT INTO servers (id, name, owner_id, node_id, template_id, image, memory_bytes, \
                                  cpu_percent, disk_bytes, process_limit, desired_state, \
                                  observed_state) \
             VALUES ($1, 'world', $2, $3, $4, 'ghcr.io/pterodactyl/yolks:java_25', $5, 100, $5, \
                     512, $6, $7)",
        )
        .bind(id)
        .bind(owner.id)
        .bind(node)
        .bind(template)
        .bind(GIB)
        .bind(desired)
        .bind(state)
        .execute(&self.db)
        .await
        .expect("server");
        let port: i32 = sqlx::query_scalar(
            "SELECT min(port) FROM allocations WHERE node_id = $1 AND server_id IS NULL",
        )
        .bind(node)
        .fetch_one(&self.db)
        .await
        .expect("a free port");
        sqlx::query(
            "UPDATE allocations SET server_id = $1, is_primary = true \
             WHERE node_id = $2 AND port = $3",
        )
        .bind(id)
        .bind(node)
        .bind(port)
        .execute(&self.db)
        .await
        .expect("assigned");
        sqlx::query("INSERT INTO server_variables VALUES ($1, 'EULA', 'true')")
            .bind(id)
            .execute(&self.db)
            .await
            .expect("variable");
        self.state.hub.add_server(id, node);
        id
    }

    pub async fn job(&self, server: Uuid, kind: &str, status: &str) -> Uuid {
        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO jobs (id, kind, server_id, status) VALUES ($1, $2, $3, $4)")
            .bind(id)
            .bind(kind)
            .bind(server)
            .bind(status)
            .execute(&self.db)
            .await
            .expect("job");
        id
    }

    /// A text value of one row.
    pub async fn text(&self, query: &'static str, id: Uuid) -> String {
        sqlx::query_scalar::<_, Option<String>>(query)
            .bind(id)
            .fetch_optional(&self.db)
            .await
            .expect("query")
            .flatten()
            .unwrap_or_default()
    }

    pub async fn observed(&self, server: Uuid) -> String {
        self.text("SELECT observed_state FROM servers WHERE id = $1", server)
            .await
    }

    pub async fn desired(&self, server: Uuid) -> String {
        self.text("SELECT desired_state FROM servers WHERE id = $1", server)
            .await
    }

    pub async fn job_status(&self, job: Uuid) -> String {
        self.text("SELECT status FROM jobs WHERE id = $1", job)
            .await
    }

    pub async fn job_becomes(&self, job: Uuid, status: &str) {
        until(async || self.job_status(job).await == status).await;
    }

    pub async fn observed_becomes(&self, server: Uuid, state: &str) {
        until(async || self.observed(server).await == state).await;
    }

    pub async fn request(
        &self,
        method: Method,
        path: &str,
        caller: Option<&Caller>,
        headers: &[(&str, &str)],
        body: Option<String>,
    ) -> Reply {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(caller) = caller {
            request = request.header("cookie", caller.cookie());
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let mut request = request
            .body(body.map_or_else(Body::empty, Body::from))
            .expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let response = tower::ServiceExt::oneshot(self.app.clone(), request)
            .await
            .expect("infallible");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 22).await.expect("body");
        Reply {
            status,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    pub async fn get(&self, path: &str, caller: &Caller) -> Reply {
        self.request(Method::GET, path, Some(caller), &[], None)
            .await
    }

    /// A write as the panel's own page would send it.
    pub async fn send(&self, method: Method, path: &str, caller: &Caller, body: Value) -> Reply {
        let headers = [("origin", ORIGIN), ("content-type", "application/json")];
        self.request(method, path, Some(caller), &headers, Some(body.to_string()))
            .await
    }

    pub async fn post(&self, path: &str, caller: &Caller, body: Value) -> Reply {
        self.send(Method::POST, path, caller, body).await
    }

    pub async fn power(&self, server: Uuid, caller: &Caller, action: &str) -> Reply {
        let path = format!("/api/v1/servers/{server}/power");
        self.post(&path, caller, json!({ "action": action })).await
    }

    pub async fn reinstall(&self, server: Uuid, caller: &Caller, name: &str) -> Reply {
        let path = format!("/api/v1/servers/{server}/reinstall");
        self.post(&path, caller, json!({ "name": name })).await
    }

    pub async fn delete(&self, server: Uuid, caller: &Caller, name: &str) -> Reply {
        let path = format!("/api/v1/servers/{server}");
        self.send(Method::DELETE, &path, caller, json!({ "name": name }))
            .await
    }

    pub async fn create_body(&self, node: Uuid) -> Value {
        json!({
            "name": "world",
            "template_id": self.template().await,
            "node_id": node,
            "limits": { "memory_bytes": GIB, "cpu_percent": 100, "disk_bytes": GIB },
            "variables": { "EULA": "true" },
        })
    }
}

pub async fn until(mut done: impl AsyncFnMut() -> bool) {
    timeout(SOON, async {
        while !done().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("it happens");
}

/// What the node answers to each command. `None` is no answer.
pub type Rule = Box<dyn FnMut(&Action) -> Option<CommandOutcome> + Send>;

/// Accepts everything, and has removed a server as soon as it is asked to.
pub fn agreeable(action: &Action) -> Option<CommandOutcome> {
    Some(match action {
        Action::Delete(_) => CommandOutcome::UnknownServer,
        _ => CommandOutcome::Accepted,
    })
}

pub struct FakeNode {
    state: AppState,
    pub connection: Arc<Connection>,
    commands: mpsc::UnboundedReceiver<v1::Command>,
    rule: Arc<Mutex<Rule>>,
}

pub fn status(server: Uuid, state: ServerState) -> ServerStatus {
    ServerStatus {
        server_id: server.to_string(),
        state: state.into(),
        changed_at_ms: 1_700_000_000_000,
        ..Default::default()
    }
}

pub fn label(action: &Action) -> String {
    match action {
        Action::Apply(_) => "apply".into(),
        Action::Install(_) => "install".into(),
        Action::Delete(_) => "delete".into(),
        Action::Input(text) => format!("input {text}"),
        Action::Power(power) => match PowerAction::try_from(*power) {
            Ok(PowerAction::Start) => "start".into(),
            Ok(PowerAction::Stop) => "stop".into(),
            Ok(PowerAction::Restart) => "restart".into(),
            Ok(PowerAction::Kill) => "kill".into(),
            _ => "unspecified".into(),
        },
    }
}

impl FakeNode {
    pub async fn connect(panel: &Panel, node: Uuid, servers: Vec<ServerStatus>) -> Self {
        let hello = Hello {
            servers,
            ..Default::default()
        };
        let mut connection = panel.state.hub.connect(node, hello).await;
        let mut messages = std::mem::replace(&mut connection.messages, mpsc::channel(1).1);
        let connection = Arc::new(connection);
        let rule: Arc<Mutex<Rule>> = Arc::new(Mutex::new(Box::new(agreeable)));
        let (seen, commands) = mpsc::unbounded_channel();
        tokio::spawn({
            let hub = panel.state.hub.clone();
            let connection = connection.clone();
            let rule = rule.clone();
            async move {
                while let Some(message) = messages.recv().await {
                    let Some(panel_message::Message::Command(command)) = message.message else {
                        continue;
                    };
                    let outcome = command
                        .action
                        .as_ref()
                        .and_then(|action| (rule.lock().expect("rule"))(action));
                    let id = command.id.clone();
                    let _ = seen.send(command);
                    if let Some(outcome) = outcome {
                        let result = CommandResult {
                            command_id: id,
                            outcome: outcome.into(),
                            detail: "as told".into(),
                        };
                        let message = NodeMessage {
                            message: Some(node_message::Message::Result(result)),
                        };
                        hub.received(&connection, message).await;
                    }
                }
            }
        });
        Self {
            state: panel.state.clone(),
            connection,
            commands,
            rule,
        }
    }

    pub fn answers(&self, rule: impl FnMut(&Action) -> Option<CommandOutcome> + Send + 'static) {
        *self.rule.lock().expect("rule") = Box::new(rule);
    }

    /// Gives each of these answers once, then agrees.
    pub fn answers_in_turn(&self, outcomes: impl IntoIterator<Item = CommandOutcome>) {
        let mut queue: VecDeque<_> = outcomes.into_iter().collect();
        self.answers(move |action| queue.pop_front().or_else(|| agreeable(action)));
    }

    pub async fn command(&mut self) -> v1::Command {
        timeout(SOON, self.commands.recv())
            .await
            .expect("a command")
            .expect("connected")
    }

    pub async fn expect(&mut self, expected: &[&str]) {
        for expected in expected {
            let command = self.command().await;
            let action = command.action.as_ref().expect("an action");
            assert_eq!(label(action), *expected);
        }
    }

    pub async fn quiet(&mut self) {
        let more = timeout(Duration::from_millis(300), self.commands.recv()).await;
        assert!(more.is_err(), "{more:?}");
    }

    pub async fn send(&self, message: node_message::Message) {
        let message = NodeMessage {
            message: Some(message),
        };
        self.state.hub.received(&self.connection, message).await;
    }

    pub async fn report(&self, server: Uuid, state: ServerState) {
        self.send(node_message::Message::Status(status(server, state)))
            .await;
    }

    pub async fn lines(&self, server: Uuid, seqs: std::ops::RangeInclusive<u64>, width: usize) {
        let lines = seqs
            .map(|seq| v1::ConsoleLine {
                seq,
                text: format!("{seq:0width$}"),
                ..Default::default()
            })
            .collect();
        self.send(node_message::Message::Console(v1::ConsoleBatch {
            server_id: server.to_string(),
            lines,
        }))
        .await;
    }
}
