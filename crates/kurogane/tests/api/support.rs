use std::{
    io::{Read, Write},
    net::{IpAddr, SocketAddr},
    process::{Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::ConnectInfo,
    http::{HeaderMap, Method, Request, StatusCode, header},
    response::Response,
};
use http_body_util::BodyExt;
use kurogane::{AppState, Config};
use kurogane_db::PgPool;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tower::ServiceExt;
use url::Url;

pub const ORIGIN: &str = "https://panel.example.test";
pub const COOKIE: &str = "__Host-kurogane_session";
pub const PASSWORD: &str = "correct-horse-battery-9";
pub const WRONG: &str = "not-the-password-at-all";
pub const PEER: &str = "198.51.100.10";

const LOGIN: &str = "/api/v1/auth/login";
const LOGOUT: &str = "/api/v1/auth/logout";
const SESSION: &str = "/api/v1/auth/session";

pub const DAY: i64 = 24 * 60 * 60;

pub fn config(public_url: &str, trusted_proxies: &[&str]) -> Config {
    Config {
        listen: "127.0.0.1:8080".parse().expect("listen address"),
        public_url: Url::parse(public_url).expect("public URL"),
        trusted_proxies: trusted_proxies
            .iter()
            .map(|net| net.parse().expect("proxy range"))
            .collect(),
        data_dir: "unused".into(),
        node_listen: "127.0.0.1:0".parse().expect("listen address"),
        node_address: None,
        source_url: None,
    }
}

/// One running panel. Clones share it, rate limit counts included.
#[derive(Clone)]
pub struct Panel {
    router: Router,
}

impl Panel {
    pub fn new(pool: &PgPool) -> Self {
        Self::with(pool, config(ORIGIN, &[]))
    }

    pub fn with(pool: &PgPool, config: Config) -> Self {
        Self::from_state(AppState::new(pool.clone(), config))
    }

    pub fn from_state(state: AppState) -> Self {
        Self {
            router: kurogane::router(state),
        }
    }

    pub async fn send(&self, call: Call) -> Reply {
        let (parts, body) = self.open(call).await.into_parts();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: body.collect().await.expect("response body").to_bytes(),
        }
    }

    /// The response with its body still to be read, for transfers.
    pub async fn open(&self, call: Call) -> Response {
        let mut request = Request::builder().method(call.method).uri(call.path);
        for (name, value) in &call.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let request = request
            .extension(ConnectInfo(SocketAddr::new(call.peer, 50_000)))
            .body(call.stream.unwrap_or_else(|| Body::from(call.body)))
            .expect("valid request");
        self.router
            .clone()
            .oneshot(request)
            .await
            .expect("the router is infallible")
    }

    pub async fn login(&self, login: &str, password: &str) -> Reply {
        self.send(Call::login(login, password)).await
    }

    /// Signs in and returns the session cookie value, failing the test if that does not work.
    pub async fn sign_in(&self, login: &str) -> String {
        let reply = self.login(login, PASSWORD).await;
        assert_eq!(reply.status, StatusCode::OK, "sign-in failed: {reply:?}");
        reply.token()
    }

    pub async fn session(&self, token: &str) -> Reply {
        self.send(Call::get(SESSION).session(token)).await
    }

    pub async fn logout(&self, token: &str) -> Reply {
        self.send(Call::logout().session(token)).await
    }
}

/// A request under construction.
pub struct Call {
    method: Method,
    path: String,
    peer: IpAddr,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    stream: Option<Body>,
}

impl Call {
    pub fn new(method: Method, path: &str) -> Self {
        Self {
            method,
            path: path.to_owned(),
            peer: PEER.parse().expect("peer address"),
            headers: Vec::new(),
            body: Vec::new(),
            stream: None,
        }
    }

    pub fn get(path: &str) -> Self {
        Self::new(Method::GET, path)
    }

    /// A sign-in as the panel's own page would send it.
    pub fn login(login: &str, password: &str) -> Self {
        Self::new(Method::POST, LOGIN)
            .origin(ORIGIN)
            .json(&json!({ "login": login, "password": password }))
    }

    pub fn logout() -> Self {
        Self::new(Method::POST, LOGOUT).origin(ORIGIN)
    }

    pub fn origin(self, origin: &str) -> Self {
        self.header("origin", origin)
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    pub fn without(mut self, name: &str) -> Self {
        self.headers.retain(|(header, _)| header != name);
        self
    }

    pub fn session(self, token: &str) -> Self {
        self.header("cookie", &format!("{COOKIE}={token}"))
    }

    pub fn from(mut self, peer: &str) -> Self {
        self.peer = peer.parse().expect("peer address");
        self
    }

    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    /// A body the test feeds while the request is under way.
    pub fn stream(mut self, body: Body) -> Self {
        self.stream = Some(body);
        self
    }

    pub fn json(self, value: &Value) -> Self {
        self.header("content-type", "application/json")
            .body(value.to_string())
    }
}

#[derive(Debug)]
pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Reply {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|error| panic!("body is not JSON ({error}): {self:?}"))
    }

    pub fn media_type(&self) -> &str {
        self.headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map_or("", str::trim)
    }

    /// Every `Set-Cookie` header for the session cookie.
    pub fn session_cookies(&self) -> Vec<SetCookie> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| SetCookie::parse(value.to_str().expect("ASCII Set-Cookie")))
            .filter(|cookie| cookie.name == COOKIE)
            .collect()
    }

    pub fn session_cookie(&self) -> SetCookie {
        let mut cookies = self.session_cookies();
        assert_eq!(cookies.len(), 1, "expected one session cookie: {self:?}");
        cookies.remove(0)
    }

    pub fn token(&self) -> String {
        self.session_cookie().value
    }
}

#[derive(Debug)]
pub struct SetCookie {
    pub name: String,
    pub value: String,
    /// Attribute names lower-cased, sorted.
    pub attributes: Vec<(String, String)>,
}

impl SetCookie {
    fn parse(header: &str) -> Self {
        let mut parts = header.split(';').map(str::trim);
        let (name, value) = parts
            .next()
            .and_then(|pair| pair.split_once('='))
            .expect("Set-Cookie starts with name=value");
        let mut attributes: Vec<(String, String)> = parts
            .filter(|part| !part.is_empty())
            .map(|part| {
                let (name, value) = part.split_once('=').unwrap_or((part, ""));
                (name.to_ascii_lowercase(), value.to_owned())
            })
            .collect();
        attributes.sort();
        Self {
            name: name.to_owned(),
            value: value.to_owned(),
            attributes,
        }
    }

    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(attribute, _)| attribute == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Checks the status, content type and every member of a problem response.
pub fn assert_problem(reply: &Reply, status: u16, code: &str) {
    assert_eq!(reply.status.as_u16(), status, "{reply:?}");
    assert_eq!(reply.media_type(), "application/problem+json", "{reply:?}");
    let body = reply.json();
    let object = body.as_object().expect("a problem is an object");
    let mut members: Vec<&str> = object.keys().map(String::as_str).collect();
    members.sort_unstable();
    let expected: &[&str] = if code == "validation_failed" {
        &["code", "detail", "errors", "status", "title", "type"]
    } else if code == "unauthenticated" && object.contains_key("email") {
        // Only `GET /auth/session` says it, which `email.rs` checks.
        assert!(body["email"].is_boolean(), "{body}");
        &["code", "detail", "email", "status", "title", "type"]
    } else {
        &["code", "detail", "status", "title", "type"]
    };
    assert_eq!(members, expected, "{body}");
    assert_eq!(body["code"], code);
    assert_eq!(body["status"], status);
    assert_eq!(body["type"], format!("urn:kurogane:problem:{code}"));
    for member in ["title", "detail"] {
        assert!(
            body[member].as_str().is_some_and(|text| !text.is_empty()),
            "{member} must be a sentence: {body}"
        );
    }
}

/// Checks a `422` that names exactly `fields`, each once and with a message.
pub fn assert_invalid_fields(reply: &Reply, fields: &[&str]) {
    assert_problem(reply, 422, "validation_failed");
    let body = reply.json();
    let errors = body["errors"].as_array().expect("errors is an array");
    let mut named: Vec<&str> = errors
        .iter()
        .map(|error| {
            let members = error.as_object().expect("a field error is an object");
            assert_eq!(members.len(), 2, "{error}");
            assert!(
                error["message"].as_str().is_some_and(|m| !m.is_empty()),
                "{error}"
            );
            error["field"].as_str().expect("field name")
        })
        .collect();
    named.sort_unstable();
    let mut expected = fields.to_vec();
    expected.sort_unstable();
    assert_eq!(named, expected, "{body}");
}

/// Checks a `429` and returns its `Retry-After`.
pub fn assert_rate_limited(reply: &Reply) -> u64 {
    assert_problem(reply, 429, "rate_limited");
    assert!(reply.session_cookies().is_empty(), "{reply:?}");
    let seconds: u64 = reply
        .headers
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("Retry-After must be whole seconds: {reply:?}"));
    assert!(
        (1..=15 * 60).contains(&seconds),
        "Retry-After is within the 15 minute window: {seconds}"
    );
    seconds
}

/// The address of this test's own database, for processes that connect by themselves.
pub fn database_url(pool: &PgPool) -> String {
    let mut url = Url::parse(&std::env::var("DATABASE_URL").expect("DATABASE_URL"))
        .expect("DATABASE_URL is a URL");
    let database = pool
        .connect_options()
        .get_database()
        .expect("test database name")
        .to_owned();
    url.set_path(&database);
    url.into()
}

pub struct Finished {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

impl std::fmt::Debug for Finished {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}\nstdout: {}\nstderr: {}",
            self.status, self.stdout, self.stderr
        )
    }
}

/// Runs the real binary with `stdin` as its standard input.
pub fn kurogane(pool: &PgPool, args: &[&str], stdin: &str) -> Finished {
    let mut child = Command::new(env!("CARGO_BIN_EXE_kurogane"))
        .args(args)
        .env("DATABASE_URL", database_url(pool))
        // What the command prints by default is what the tests are about.
        .env_remove("RUST_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start kurogane");
    // A command that refuses its arguments exits without reading this.
    let _ = child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes());
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for kurogane") {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("kurogane {args:?} did not exit within a minute");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    child
        .stdout
        .take()
        .expect("stdout")
        .read_to_string(&mut stdout)
        .expect("read stdout");
    child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .expect("read stderr");
    Finished {
        status,
        stdout,
        stderr,
    }
}

pub fn admin_create(pool: &PgPool, username: &str, email: &str, password: &str) -> Finished {
    kurogane(
        pool,
        &[
            "admin",
            "create",
            "--username",
            username,
            "--email",
            email,
            "--password-stdin",
        ],
        &format!("{password}\n"),
    )
}

/// Creates an account with the admin command and [`PASSWORD`].
pub fn create_user(pool: &PgPool, username: &str) -> String {
    let email = format!("{username}@example.test");
    let done = admin_create(pool, username, &email, PASSWORD);
    assert!(done.status.success(), "admin create failed: {done:?}");
    email
}

pub fn token_hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
pub struct SessionRow {
    pub token_hash: Vec<u8>,
    pub created_at: OffsetDateTime,
    pub last_seen_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
    pub last_ip: String,
    pub user_agent: String,
}

pub async fn sessions(pool: &PgPool) -> Vec<SessionRow> {
    sqlx::query_as(
        "SELECT token_hash, created_at, last_seen_at, expires_at, last_ip, user_agent \
         FROM sessions ORDER BY created_at",
    )
    .fetch_all(pool)
    .await
    .expect("read sessions")
}

pub async fn only_session(pool: &PgPool) -> SessionRow {
    let mut rows = sessions(pool).await;
    assert_eq!(rows.len(), 1, "expected one session row: {rows:?}");
    rows.remove(0)
}

/// Moves every session into the past, as if `seconds` had gone by since.
pub async fn age_sessions(pool: &PgPool, seconds: i64) {
    sqlx::query(
        "UPDATE sessions SET \
         created_at = created_at - $1 * interval '1 second', \
         last_seen_at = last_seen_at - $1 * interval '1 second', \
         expires_at = expires_at - $1 * interval '1 second'",
    )
    .bind(seconds)
    .execute(pool)
    .await
    .expect("age sessions");
}

/// True when the two instants are within `seconds` of each other.
pub fn close(a: OffsetDateTime, b: OffsetDateTime, seconds: i64) -> bool {
    (a - b).whole_seconds().abs() <= seconds
}

pub fn timestamp(value: &Value) -> OffsetDateTime {
    OffsetDateTime::parse(value.as_str().expect("a date-time string"), &Rfc3339)
        .expect("RFC 3339 date-time")
}
