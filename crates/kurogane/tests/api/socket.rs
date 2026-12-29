//! The console socket over a real TCP connection, from `docs/api/servers.md`.

use std::{net::SocketAddr, time::Duration};

use futures_util::{SinkExt, StreamExt};
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{
    CommandOutcome, ConsoleLine, ConsoleSource, ServerStats, command::Action,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{
        Bytes, Message,
        client::IntoClientRequest,
        http::{HeaderName, HeaderValue},
    },
};
use uuid::Uuid;

use crate::{fleet::*, servers::settle, support::*};

/// The contract allows five seconds to notice that a session or access is gone.
const NOTICED_WITHIN: Duration = Duration::from_millis(5_500);
const POLICY: u16 = 1008;
const SERVICE_RESTART: u16 = 1012;

/// The panel's router behind its own server, as `kurogane serve` runs it.
pub struct Web {
    pub address: SocketAddr,
    _stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Drop for Web {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn listen(fleet: &Fleet) -> Web {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let app = kurogane::router(fleet.state.clone());
    let (stop, stopped) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let stopped = async {
            let _ = stopped.await;
        };
        kurogane::serve::serve(listener, app, stopped).await;
    });
    Web {
        address,
        _stop: stop,
        task,
    }
}

impl Web {
    pub async fn try_open(&self, server: Uuid, query: &str, user: &User) -> Result<Socket, String> {
        let url = format!("ws://{}/api/v1/servers/{server}/ws{query}", self.address);
        let mut request = url.into_client_request().expect("a request");
        let headers = request.headers_mut();
        let cookie = format!("{COOKIE}={}", user.token);
        headers.insert("cookie", HeaderValue::from_str(&cookie).expect("header"));
        headers.insert("origin", HeaderValue::from_static(ORIGIN));
        let (stream, _) = timeout(SOON, connect_async(request))
            .await
            .expect("an answer")
            .map_err(|error| error.to_string())?;
        Ok(Socket { stream })
    }

    /// An upgrade with these headers and no others: a socket, or the status that refused it.
    pub async fn open_with(&self, server: Uuid, headers: &[(&str, &str)]) -> Result<Socket, u16> {
        let url = format!("ws://{}/api/v1/servers/{server}/ws", self.address);
        let mut request = url.into_client_request().expect("a request");
        for (name, value) in headers {
            request.headers_mut().append(
                HeaderName::from_bytes(name.as_bytes()).expect("header name"),
                HeaderValue::from_str(value).expect("header"),
            );
        }
        match timeout(SOON, connect_async(request))
            .await
            .expect("an answer")
        {
            Ok((stream, _)) => Ok(Socket { stream }),
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                Err(response.status().as_u16())
            }
            Err(error) => panic!("no answer to the upgrade: {error}"),
        }
    }

    pub async fn open(&self, server: Uuid, user: &User) -> Socket {
        self.try_open(server, "", user)
            .await
            .unwrap_or_else(|error| panic!("no socket: {error}"))
    }

    async fn resume(&self, server: Uuid, user: &User, after: u64) -> Socket {
        self.try_open(server, &format!("?after={after}"), user)
            .await
            .unwrap_or_else(|error| panic!("no socket: {error}"))
    }

    /// An upgrade request that is expected to be refused: the status and the body.
    pub async fn refused(&self, server: Uuid, token: Option<&str>, origin: Option<&str>) -> Reply {
        let mut request = format!(
            "GET /api/v1/servers/{server}/ws HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\n\
             Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n",
            self.address
        );
        if let Some(token) = token {
            request.push_str(&format!("Cookie: {COOKIE}={token}\r\n"));
        }
        if let Some(origin) = origin {
            request.push_str(&format!("Origin: {origin}\r\n"));
        }
        request.push_str("\r\n");
        let mut stream = TcpStream::connect(self.address).await.expect("connect");
        stream.write_all(request.as_bytes()).await.expect("write");
        let mut received = Vec::new();
        loop {
            if let Some(reply) = parse_reply(&received) {
                return reply;
            }
            let mut buffer = [0; 4096];
            let read = timeout(SOON, stream.read(&mut buffer))
                .await
                .expect("an answer")
                .expect("read");
            assert!(
                read > 0,
                "closed early: {}",
                String::from_utf8_lossy(&received)
            );
            received.extend_from_slice(&buffer[..read]);
        }
    }
}

/// One whole response with a `Content-Length`, or the head of a `101`.
fn parse_reply(bytes: &[u8]) -> Option<Reply> {
    let end = bytes.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&bytes[..end]).expect("headers");
    let mut lines = head.split("\r\n");
    let status: u16 = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let mut headers = axum::http::HeaderMap::new();
    for line in lines {
        let (name, value) = line.split_once(':')?;
        headers.append(
            axum::http::HeaderName::try_from(name).expect("header name"),
            value.trim().parse().expect("header value"),
        );
    }
    let length = headers
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let body = bytes.get(end + 4..end + 4 + length)?;
    Some(Reply {
        status: status.try_into().expect("status"),
        headers,
        body: body.to_vec().into(),
    })
}

pub struct Socket {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

/// What a browser learns about the console.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Item {
    Line(u64),
    Skipped(u64),
}

/// The line numbers and `skipped` counts account for every line from `first` to `last`.
fn assert_accounted(items: &[Item], first: u64, last: u64) {
    let mut seen = first - 1;
    for item in items {
        match *item {
            Item::Line(seq) => {
                assert_eq!(seq, seen + 1, "a gap or a repeat: {items:?}");
                seen = seq;
            }
            Item::Skipped(count) => {
                assert!(count > 0, "an empty skipped");
                seen += count;
            }
        }
    }
    assert_eq!(seen, last, "stops early or runs past the end");
}

impl Socket {
    /// The next message, or the close code.
    async fn receive(&mut self) -> Result<Value, Option<u16>> {
        loop {
            let next = timeout(SOON, self.stream.next())
                .await
                .expect("a message or a close");
            match next {
                Some(Ok(Message::Text(text))) => {
                    let value: Value = serde_json::from_str(&text).expect("one JSON object");
                    assert!(value["type"].is_string(), "{value}");
                    return Ok(value);
                }
                Some(Ok(Message::Close(frame))) => {
                    return Err(frame.map(|frame| frame.code.into()));
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(other)) => panic!("not a text frame: {other:?}"),
                Some(Err(_)) | None => return Err(None),
            }
        }
    }

    /// Every message of the next half second.
    pub async fn for_a_while(&mut self) -> Vec<Value> {
        let mut seen = Vec::new();
        while let Ok(Some(Ok(message))) =
            timeout(Duration::from_millis(500), self.stream.next()).await
        {
            if let Message::Text(text) = message {
                seen.push(serde_json::from_str(&text).expect("one JSON object"));
            }
        }
        seen
    }

    pub async fn next(&mut self) -> Value {
        self.receive()
            .await
            .unwrap_or_else(|code| panic!("closed with {code:?}"))
    }

    /// The next message of a type, passing over others.
    pub async fn of_type(&mut self, kind: &str) -> Value {
        let deadline = Instant::now() + SOON;
        loop {
            let message = self.next().await;
            if message["type"] == kind {
                return message;
            }
            assert!(Instant::now() < deadline, "no {kind} message");
        }
    }

    /// Console lines and `skipped` counts up to line `last`.
    async fn console(&mut self, last: u64) -> Vec<Item> {
        let mut items = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let message = self.next().await;
            if message["type"] == "skipped" {
                items.push(Item::Skipped(message["count"].as_u64().expect("count")));
            }
            if message["type"] == "console" {
                for line in message["lines"].as_array().expect("lines") {
                    let seq = line["seq"].as_u64().expect("seq");
                    items.push(Item::Line(seq));
                    if seq >= last {
                        return items;
                    }
                }
            }
            assert!(Instant::now() < deadline, "never reached line {last}");
        }
    }

    /// Reads until the panel closes, returning the close code.
    pub async fn closed(&mut self) -> Option<u16> {
        let deadline = Instant::now() + SOON;
        loop {
            if let Err(code) = self.receive().await {
                return code;
            }
            assert!(Instant::now() < deadline, "the socket stays open");
        }
    }

    async fn send(&mut self, message: Message) {
        // The panel may have closed already; the test reads the close code next.
        let _ = self.stream.send(message).await;
    }

    pub async fn command(&mut self, text: &str) {
        let frame = json!({ "type": "command", "text": text }).to_string();
        self.send(Message::text(frame)).await;
    }
}

fn inputs(node: &FakeNode, server: Uuid) -> Vec<String> {
    node.commands()
        .into_iter()
        .filter(|command| command.server_id == server.to_string())
        .filter_map(|command| match command.action {
            Some(Action::Input(text)) => Some(text),
            _ => None,
        })
        .collect()
}

struct Setup {
    fleet: Fleet,
    node: FakeNode,
    web: Web,
    server: Uuid,
}

/// A running server of the admin's.
async fn setup(pool: &PgPool) -> Setup {
    let fleet = Fleet::start(pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let web = listen(&fleet).await;
    Setup {
        fleet,
        node,
        web,
        server,
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_socket_gets_the_state_and_then_the_lines(pool: PgPool) {
    let t = setup(&pool).await;
    t.node
        .console(
            t.server,
            [
                (ConsoleSource::Install, "Downloading"),
                (ConsoleSource::Daemon, "Starting"),
                (ConsoleSource::Server, "<script>\u{1b}[31m\u{0}"),
            ]
            .into_iter()
            .zip(1..)
            .map(|((source, text), seq)| ConsoleLine {
                seq,
                at_ms: 1_800_000_000_000,
                source: source.into(),
                text: text.to_owned(),
            })
            .collect(),
        )
        .await;

    let mut socket = t.web.open(t.server, &t.fleet.admin).await;

    let state = socket.next().await;
    assert_eq!(state["type"], "state", "{state}");
    assert_eq!(state["state"], "running");
    assert_eq!(state["exit_code"], Value::Null);
    assert_eq!(state["out_of_memory"], false);
    assert_eq!(state["problem"], Value::Null);
    timestamp(&state["changed_at"]);
    timestamp(&state["started_at"]);
    let job = socket.next().await;
    assert_eq!(job["type"], "job", "{job}");
    assert_eq!(job["job"]["kind"], "install", "{job}");
    let console = socket.next().await;
    assert_eq!(console["type"], "console", "{console}");
    let lines = console["lines"].as_array().expect("lines");
    let got: Vec<Value> = lines
        .iter()
        .map(|line| json!([line["seq"], line["source"], line["text"]]))
        .collect();
    assert_eq!(
        got,
        [
            json!([1, "install", "Downloading"]),
            json!([2, "daemon", "Starting"]),
            json!([3, "server", "<script>\u{1b}[31m\u{0}"]),
        ]
    );
    assert_eq!(timestamp(&lines[0]["at"]).unix_timestamp(), 1_800_000_000);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_socket_gets_the_last_500_lines_and_then_live_ones(pool: PgPool) {
    let t = setup(&pool).await;
    t.node.lines(t.server, 1..=600).await;

    let mut socket = t.web.open(t.server, &t.fleet.admin).await;

    let replay = socket.console(600).await;
    assert_eq!(replay.first(), Some(&Item::Line(101)));
    assert_accounted(&replay, 101, 600);
    // A daemon that reconnects repeats lines.
    t.node.lines(t.server, 599..=602).await;
    assert_accounted(&socket.console(602).await, 601, 602);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn after_resumes_behind_the_line_named(pool: PgPool) {
    let t = setup(&pool).await;
    t.node.lines(t.server, 1..=800).await;

    let mut socket = t.web.resume(t.server, &t.fleet.admin, 100).await;
    let replay = socket.console(800).await;
    assert_accounted(&replay, 101, 800);
    assert!(
        !replay.iter().any(|item| matches!(item, Item::Skipped(_))),
        "every line is still held"
    );

    let mut socket = t.web.resume(t.server, &t.fleet.admin, 800).await;
    assert_eq!(socket.next().await["type"], "state");
    t.node.lines(t.server, [801]).await;
    assert_eq!(socket.console(801).await, [Item::Line(801)]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_resume_from_before_what_is_held_says_how_much_was_lost(pool: PgPool) {
    let t = setup(&pool).await;
    t.node.lines(t.server, 1..=1200).await;

    let mut socket = t.web.resume(t.server, &t.fleet.admin, 10).await;

    assert_eq!(socket.next().await["type"], "state");
    assert_eq!(socket.next().await["type"], "job");
    // The panel keeps 1000 lines, so 11 to 200 are gone.
    let skipped = socket.next().await;
    assert_eq!(skipped, json!({ "type": "skipped", "count": 190 }));
    assert_accounted(&socket.console(1200).await, 201, 1200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn lines_the_daemon_dropped_are_marked_as_skipped(pool: PgPool) {
    let t = setup(&pool).await;
    let mut socket = t.web.open(t.server, &t.fleet.admin).await;
    socket.of_type("state").await;

    t.node.lines(t.server, 1..=3).await;
    t.node.lines(t.server, 10..=11).await;

    let items = socket.console(11).await;
    assert_accounted(&items, 1, 11);
    assert!(items.contains(&Item::Skipped(6)), "{items:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_slow_browser_loses_lines_and_holds_up_nobody(pool: PgPool) {
    const TOTAL: u64 = 16_000;
    let t = setup(&pool).await;
    let slow_user = t.fleet.admin.clone();
    let mut slow = t.web.open(t.server, &slow_user).await;
    slow.of_type("state").await;
    let mut fast = t.web.open(t.server, &t.fleet.admin).await;
    fast.of_type("state").await;
    let reading = tokio::spawn(async move { fast.console(TOTAL).await });

    // Far more than the connection buffers, while the slow browser reads nothing.
    let text = "x".repeat(4000);
    let flood = async {
        for batch in 0..TOTAL / 100 {
            let lines = (batch * 100 + 1..=batch * 100 + 100)
                .map(|seq| ConsoleLine {
                    seq,
                    at_ms: 1_800_000_000_000,
                    source: ConsoleSource::Server.into(),
                    text: text.clone(),
                })
                .collect();
            t.node.console(t.server, lines).await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(Duration::from_secs(60), flood)
        .await
        .expect("the node is never held up");
    let fast_items = timeout(Duration::from_secs(60), reading)
        .await
        .expect("the other browser is never held up")
        .expect("reads");
    assert_accounted(&fast_items, 1, TOTAL);

    let slow_items = slow.console(TOTAL).await;
    assert_accounted(&slow_items, 1, TOTAL);
    assert!(
        slow_items
            .iter()
            .any(|item| matches!(item, Item::Skipped(_))),
        "64 MB were queued for a browser that did not read"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn stats_and_changes_of_state_arrive_as_they_happen(pool: PgPool) {
    let t = setup(&pool).await;
    let mut socket = t.web.open(t.server, &t.fleet.admin).await;
    socket.of_type("state").await;

    t.node
        .heartbeat(vec![ServerStats {
            server_id: t.server.to_string(),
            cpu_percent: 12.5,
            memory_bytes: 1024,
            network_received_bytes: 0,
            network_sent_bytes: 0,
            disk_bytes: 2048,
        }])
        .await;
    let stats = socket.of_type("stats").await;
    timestamp(&stats["at"]);
    assert_eq!(stats["cpu_percent"], 12.5);
    assert_eq!(stats["memory_bytes"], 1024);
    assert_eq!(stats["disk_bytes"], 2048);
    assert_eq!(stats["network_bytes_per_second"], 0.0);

    let mut crashed = FakeNode::status(t.server, State::Crashed);
    crashed.exit_code = Some(137);
    crashed.out_of_memory = true;
    t.node
        .report_status(t.server, State::Crashed, crashed)
        .await;
    let state = socket.of_type("state").await;
    assert_eq!(state["state"], "crashed");
    assert_eq!(state["exit_code"], 137);
    assert_eq!(state["out_of_memory"], true);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_that_goes_away_shows_as_unknown(pool: PgPool) {
    let t = setup(&pool).await;
    t.node.lines(t.server, 1..=2).await;
    let mut socket = t.web.open(t.server, &t.fleet.admin).await;
    assert_eq!(socket.of_type("state").await["state"], "running");

    t.fleet.state.hub.disconnect(t.node.id).await;

    assert_eq!(socket.of_type("state").await["state"], "unknown");
    let mut late = t.web.open(t.server, &t.fleet.admin).await;
    assert_eq!(late.next().await["state"], "unknown");
    assert_accounted(&late.console(2).await, 1, 2);
    late.command("list").await;
    assert_eq!(late.of_type("error").await["code"], "node_offline");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_progress_of_a_job_arrives(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let created = fleet.installing(&node, "smp").await;
    let web = listen(&fleet).await;
    let mut socket = web.open(created.server, &fleet.admin).await;
    assert_eq!(socket.of_type("state").await["state"], "installing");

    node.report(created.server, State::Offline).await;
    node.wait_for(created.server, "start", 1).await;
    node.report(created.server, State::Starting).await;
    node.report(created.server, State::Running).await;

    loop {
        let message = socket.of_type("job").await;
        let job = &message["job"];
        assert_eq!(job["id"], created.job.to_string());
        assert_eq!(job["kind"], "install");
        assert_eq!(job["server_id"], created.server.to_string());
        if job["status"] == "succeeded" {
            break;
        }
        assert_eq!(job["status"], "running", "{job}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn commands_reach_the_server_in_order(pool: PgPool) {
    let t = setup(&pool).await;
    let owner = t.fleet.user("owner").await;
    t.fleet.set_owner(t.server, &owner).await;
    let mut socket = t.web.open(t.server, &owner).await;

    let longest = "é".repeat(1024);
    let texts = ["say hi", "  /op someone; rm -rf /  ", "x", &longest];
    for text in texts {
        socket.command(text).await;
    }

    t.node.wait_for(t.server, "input", texts.len()).await;
    assert_eq!(inputs(&t.node, t.server), texts);
    // Nothing was refused: the next message after these is the line we send now.
    t.node.lines(t.server, [1]).await;
    loop {
        let message = socket.next().await;
        assert_ne!(message["type"], "error", "{message}");
        if message["type"] == "console" {
            break;
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_bad_command_text_is_answered_and_never_sent(pool: PgPool) {
    let t = setup(&pool).await;
    let mut socket = t.web.open(t.server, &t.fleet.admin).await;

    let too_long = "a".repeat(1025);
    let bad = [
        "",
        &too_long,
        "say hi\nstop",
        "say hi\rstop",
        "say\thi",
        "a\u{0}b",
        "\u{1b}[2J",
        "bell\u{7}",
        "delete\u{7f}",
        "next\u{85}line",
    ];
    for text in bad {
        socket.command(text).await;
        let error = socket.of_type("error").await;
        assert_eq!(error["code"], "validation_failed", "{text:?}");
        assert!(
            error["detail"].as_str().is_some_and(|d| !d.is_empty()),
            "{error}"
        );
    }

    // Refused texts count towards the rate limit, so let the allowance come back.
    tokio::time::sleep(Duration::from_secs(2)).await;
    socket.command("still open").await;
    t.node.wait_for(t.server, "input", 1).await;
    assert_eq!(inputs(&t.node, t.server), ["still open"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_flood_of_commands_is_cut_off_without_closing_the_socket(pool: PgPool) {
    const SENT: usize = 100;
    let t = setup(&pool).await;
    let mut socket = t.web.open(t.server, &t.fleet.admin).await;

    for index in 0..SENT {
        socket.command(&format!("say {index}")).await;
    }

    assert_eq!(socket.of_type("error").await["code"], "rate_limited");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let taken = inputs(&t.node, t.server).len();
    assert!(
        taken > 0 && taken < SENT / 2,
        "{taken} of {SENT} reached the server"
    );
    socket.command("later").await;
    t.node.wait_for(t.server, "input", taken + 1).await;
    assert_eq!(
        inputs(&t.node, t.server).last().map(String::as_str),
        Some("later")
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_command_the_node_refuses_is_answered_with_an_error(pool: PgPool) {
    let t = setup(&pool).await;
    let mut socket = t.web.open(t.server, &t.fleet.admin).await;
    t.node.answer_with("input", CommandOutcome::Conflict);

    socket.command("list").await;

    assert_eq!(socket.of_type("error").await["code"], "conflict");
    t.node.answer_normally("input");
    socket.command("again").await;
    t.node.wait_for(t.server, "input", 2).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_message_that_is_not_understood_closes_with_1008(pool: PgPool) {
    let t = setup(&pool).await;
    let messages = [
        Message::text("say hi"),
        Message::text("{}"),
        Message::text("[]"),
        Message::text(r#"{"type":"command"}"#),
        Message::text(r#"{"type":"command","text":5}"#),
        Message::text(r#"{"type":"command","text":"x","also":1}"#),
        Message::text(r#"{"type":"stop"}"#),
        Message::Binary(Bytes::from_static(br#"{"type":"command","text":"x"}"#)),
    ];

    for message in messages {
        let mut socket = t.web.open(t.server, &t.fleet.admin).await;
        socket.send(message.clone()).await;
        assert_eq!(socket.closed().await, Some(POLICY), "{message:?}");
    }
    settle().await;
    assert!(inputs(&t.node, t.server).is_empty());
}

/// A valid command of this many bytes, padded with the spaces that JSON allows.
fn padded(length: usize) -> Message {
    let frame = json!({ "type": "command", "text": "x" }).to_string();
    let spaces = " ".repeat(length - frame.len());
    Message::text(format!("{frame}{spaces}"))
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_message_over_8_kib_closes_with_1008(pool: PgPool) {
    let t = setup(&pool).await;
    let mut socket = t.web.open(t.server, &t.fleet.admin).await;
    socket.send(padded(8 * 1024)).await;
    t.node.wait_for(t.server, "input", 1).await;

    socket.send(padded(8 * 1024 + 1)).await;
    assert_eq!(socket.closed().await, Some(POLICY));
    settle().await;
    assert_eq!(inputs(&t.node, t.server).len(), 1);
}

/// Far more than one read takes in, so most of it is still on its way when the panel refuses it.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_message_far_over_the_limit_is_told_1008_too(pool: PgPool) {
    let t = setup(&pool).await;
    let mut codes = Vec::new();

    // Ten times: a connection dropped with data unread loses the close only some of the time.
    for _ in 0..10 {
        let mut socket = t.web.open(t.server, &t.fleet.admin).await;
        socket.send(padded(1 << 20)).await;
        codes.push(socket.closed().await);
    }

    settle().await;
    assert!(inputs(&t.node, t.server).is_empty());
    assert_eq!(codes, [Some(POLICY); 10]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upgrade_needs_the_panels_own_origin(pool: PgPool) {
    let t = setup(&pool).await;
    let token = t.fleet.admin.token.as_str();

    for origin in [
        None,
        Some("null"),
        Some("https://evil.example.test"),
        Some("http://panel.example.test"),
        Some("https://panel.example.test.evil.test"),
    ] {
        let reply = t.web.refused(t.server, Some(token), origin).await;
        assert_eq!(reply.status, 403, "{origin:?}: {reply:?}");
        assert_problem(&reply, 403, "origin_mismatch");
    }
    let reply = t.web.refused(t.server, Some(token), Some(ORIGIN)).await;
    assert_eq!(reply.status, 101, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_those_who_may_read_the_console_get_a_socket(pool: PgPool) {
    let t = setup(&pool).await;
    let owner = t.fleet.user("owner").await;
    let stranger = t.fleet.user("stranger").await;
    t.fleet.set_owner(t.server, &owner).await;
    let status =
        async |token: Option<&str>, server: Uuid| t.web.refused(server, token, Some(ORIGIN)).await;

    assert_problem(&status(None, t.server).await, 401, "unauthenticated");
    assert_problem(
        &status(Some(&stranger.token), t.server).await,
        404,
        "not_found",
    );
    assert_problem(
        &status(Some(&t.fleet.admin.token), Uuid::now_v7()).await,
        404,
        "not_found",
    );
    assert_eq!(status(Some(&owner.token), t.server).await.status, 101);

    t.fleet.suspend(t.server).await;
    assert_problem(
        &status(Some(&owner.token), t.server).await,
        403,
        "forbidden",
    );
    assert_eq!(
        status(Some(&t.fleet.admin.token), t.server).await.status,
        101,
        "admins are not bound by suspension"
    );
}

/// Opens an owner's socket, takes something away and expects 1008 within five seconds.
async fn loses(pool: PgPool, take: impl AsyncFnOnce(&Setup, &User)) {
    let t = setup(&pool).await;
    let owner = t.fleet.user("owner").await;
    t.fleet.set_owner(t.server, &owner).await;
    let mut socket = t.web.open(t.server, &owner).await;
    socket.of_type("state").await;

    take(&t, &owner).await;
    let taken = Instant::now();
    socket.command("too late").await;

    assert_eq!(socket.closed().await, Some(POLICY));
    assert!(taken.elapsed() < NOTICED_WITHIN, "{:?}", taken.elapsed());
    settle().await;
    assert!(
        inputs(&t.node, t.server).is_empty(),
        "a command sent after access was gone reached the server"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn signing_out_closes_the_socket(pool: PgPool) {
    loses(pool, async |t, owner| {
        let reply = t.fleet.panel.logout(&owner.token).await;
        assert_eq!(reply.status, 204, "{reply:?}");
    })
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_expired_session_closes_the_socket(pool: PgPool) {
    loses(pool, async |t, owner| {
        sqlx::query(
            "UPDATE sessions SET expires_at = now() - interval '1 second' WHERE user_id = $1",
        )
        .bind(owner.id)
        .execute(&t.fleet.pool)
        .await
        .expect("expire");
    })
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn suspension_closes_the_owners_socket(pool: PgPool) {
    loses(pool, async |t, _| t.fleet.suspend(t.server).await).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn losing_the_server_closes_the_socket(pool: PgPool) {
    loses(pool, async |t, _| {
        t.fleet.set_owner(t.server, &t.fleet.admin).await;
    })
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_idle_socket_notices_on_its_own_that_the_session_ended(pool: PgPool) {
    let t = setup(&pool).await;
    let session = User {
        id: t.fleet.admin.id,
        token: session(&pool, t.fleet.admin.id).await,
    };
    let mut socket = t.web.open(t.server, &session).await;
    socket.of_type("state").await;

    let reply = t.fleet.panel.logout(&session.token).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    let gone = Instant::now();

    assert_eq!(socket.closed().await, Some(POLICY));
    assert!(gone.elapsed() < NOTICED_WITHIN, "{:?}", gone.elapsed());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn stopping_the_panel_closes_with_1012(pool: PgPool) {
    let t = setup(&pool).await;
    let mut socket = t.web.open(t.server, &t.fleet.admin).await;
    socket.of_type("state").await;

    t.fleet.state.stopping.send_replace(true);

    assert_eq!(socket.closed().await, Some(SERVICE_RESTART));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_deleted_servers_socket_ends(pool: PgPool) {
    let t = setup(&pool).await;
    let mut socket = t.web.open(t.server, &t.fleet.admin).await;
    socket.of_type("state").await;

    let reply = t.fleet.delete_server(&t.fleet.admin, t.server, "smp").await;
    assert_eq!(reply.status, 202, "{reply:?}");

    // The contract names no code for this.
    socket.closed().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_user_may_have_20_sockets_open(pool: PgPool) {
    let t = setup(&pool).await;
    let owner = t.fleet.user("owner").await;
    t.fleet.set_owner(t.server, &owner).await;
    let other_session = User {
        id: owner.id,
        token: session(&pool, owner.id).await,
    };
    let mut open = Vec::new();
    for index in 0..20 {
        let who = if index % 2 == 0 {
            &owner
        } else {
            &other_session
        };
        let mut socket = t.web.open(t.server, who).await;
        socket.of_type("state").await;
        open.push(socket);
    }

    let reply = t
        .web
        .refused(t.server, Some(&owner.token), Some(ORIGIN))
        .await;
    assert_problem(&reply, 429, "rate_limited");
    // Someone else has their own count.
    let _admins = t.web.open(t.server, &t.fleet.admin).await;

    let mut leaving = open.pop().expect("a socket");
    leaving.stream.close(None).await.expect("close");
    drop(leaving);
    let deadline = Instant::now() + SOON;
    loop {
        match t.web.try_open(t.server, "", &owner).await {
            Ok(_) => break,
            Err(error) => {
                assert!(Instant::now() < deadline, "the place is not freed: {error}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}
