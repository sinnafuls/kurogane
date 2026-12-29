//! The console socket, over a real connection.

use std::{net::SocketAddr, time::Duration};

use futures_util::{SinkExt, StreamExt};
use kurogane_core::{ErrorCode, api::SocketMessage};
use kurogane_db::PgPool;
use kurogane_proto::v1::{CommandOutcome, Heartbeat, ServerState, command::Action, node_message};
use serde_json::{Value, json};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    WebSocketStream, client_async,
    tungstenite::{Error, Message, client::IntoClientRequest, http::HeaderValue},
};
use uuid::Uuid;

use super::testing::{Caller, FakeNode, ORIGIN, Panel, SOON, agreeable, status, until};

type Socket = WebSocketStream<TcpStream>;

/// For waits that skip over messages, which pings would otherwise keep going for ever.
const DEADLINE: Duration = Duration::from_secs(30);

async fn in_time<T>(wait: impl Future<Output = T>) -> T {
    timeout(DEADLINE, wait).await.expect("in time")
}

/// A panel with one running server of an ordinary user.
struct Fixture {
    panel: Panel,
    owner: Caller,
    server: Uuid,
    node: FakeNode,
    address: SocketAddr,
}

impl Fixture {
    async fn new(db: &PgPool) -> Self {
        let panel = Panel::new(db).await;
        let owner = panel.user("owner", false).await;
        let node = panel.node("one", 25566).await;
        let server = panel.server(&owner, node, "running", "running").await;
        let held = vec![status(server, ServerState::Running)];
        let mut fake = FakeNode::connect(&panel, node, held).await;
        fake.expect(&["apply"]).await;
        let address = panel.listen().await;
        Self {
            panel,
            owner,
            server,
            node: fake,
            address,
        }
    }

    async fn open(
        &self,
        caller: Option<&Caller>,
        origins: &[&str],
        query: &str,
    ) -> Result<Socket, (u16, Value)> {
        let url = format!(
            "ws://{}/api/v1/servers/{}/ws{query}",
            self.address, self.server
        );
        let mut request = url.into_client_request().expect("request");
        let headers = request.headers_mut();
        for origin in origins {
            headers.append("origin", HeaderValue::from_str(origin).expect("origin"));
        }
        if let Some(caller) = caller {
            let cookie = HeaderValue::from_str(&caller.cookie()).expect("cookie");
            headers.insert("cookie", cookie);
        }
        let stream = TcpStream::connect(self.address).await.expect("connected");
        match client_async(request, stream).await {
            Ok((socket, _)) => Ok(socket),
            Err(Error::Http(response)) => {
                let body = response.body().as_deref().unwrap_or_default();
                Err((
                    response.status().as_u16(),
                    serde_json::from_slice(body).unwrap_or(Value::Null),
                ))
            }
            Err(error) => panic!("{error}"),
        }
    }

    /// The owner's socket, past the `state` that opens it.
    async fn watch(&self, query: &str) -> Socket {
        let mut socket = self
            .open(Some(&self.owner), &[ORIGIN], query)
            .await
            .expect("upgraded");
        assert_eq!(next(&mut socket).await["type"], "state");
        socket
    }
}

async fn next(socket: &mut Socket) -> Value {
    in_time(async {
        loop {
            let message = timeout(SOON, socket.next())
                .await
                .expect("a message")
                .expect("open")
                .expect("readable");
            match message {
                Message::Text(text) => return serde_json::from_str(&text).expect("JSON"),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("{other:?}"),
            }
        }
    })
    .await
}

/// Skips to the next message of this type.
async fn next_of(socket: &mut Socket, kind: &str) -> Value {
    in_time(async {
        loop {
            let message = next(socket).await;
            if message["type"] == kind {
                return message;
            }
        }
    })
    .await
}

/// The line numbers up to `last`, with each `skipped` as its count made negative.
async fn lines_to(socket: &mut Socket, last: i64) -> Vec<i64> {
    in_time(async {
        let mut seen = Vec::new();
        while seen.last() != Some(&last) {
            let message = next(socket).await;
            match message["type"].as_str() {
                Some("console") => seen.extend(
                    message["lines"]
                        .as_array()
                        .expect("lines")
                        .iter()
                        .map(|line| line["seq"].as_i64().expect("seq")),
                ),
                Some("skipped") => seen.push(-message["count"].as_i64().expect("count")),
                _ => panic!("{message}"),
            }
        }
        seen
    })
    .await
}

/// The code the panel closes with.
async fn closed(socket: &mut Socket) -> u16 {
    in_time(async {
        loop {
            let message = timeout(SOON, socket.next()).await.expect("a close");
            match message {
                Some(Ok(Message::Close(Some(frame)))) => return frame.code.into(),
                Some(Ok(_)) => {}
                other => panic!("{other:?}"),
            }
        }
    })
    .await
}

async fn command(socket: &mut Socket, text: &str) {
    let message = json!({ "type": "command", "text": text }).to_string();
    socket.send(Message::text(message)).await.expect("sent");
}

fn range(from: i64, to: i64) -> Vec<i64> {
    (from..=to).collect()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn replays_recent_lines_then_follows_and_resumes(db: PgPool) {
    let fixture = Fixture::new(&db).await;
    let server = fixture.server;
    fixture.node.lines(server, 1..=600, 1).await;

    let mut socket = fixture.watch("").await;
    assert_eq!(lines_to(&mut socket, 600).await, range(101, 600));
    fixture.node.lines(server, 601..=601, 1).await;
    assert_eq!(lines_to(&mut socket, 601).await, [601]);
    drop(socket);

    fixture.node.lines(server, 602..=603, 1).await;
    let mut socket = fixture.watch("?after=601").await;
    assert_eq!(lines_to(&mut socket, 603).await, [602, 603]);
    // A daemon repeats lines after it reconnects.
    fixture.node.lines(server, 603..=604, 1).await;
    assert_eq!(lines_to(&mut socket, 604).await, [604]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn says_how_many_lines_are_gone(db: PgPool) {
    let fixture = Fixture::new(&db).await;
    let server = fixture.server;
    // Only the last 1000 are kept.
    fixture.node.lines(server, 1..=1500, 1).await;
    let mut socket = fixture.watch("?after=10").await;
    let mut expected = vec![-490];
    expected.extend(range(501, 1500));
    assert_eq!(lines_to(&mut socket, 1500).await, expected);

    // A gap in the middle does not hold back what follows it, though nothing new arrives.
    fixture.node.lines(server, 1504..=1505, 1).await;
    assert_eq!(lines_to(&mut socket, 1505).await, [-3, 1504, 1505]);
    let mut late = fixture.watch("?after=1498").await;
    assert_eq!(
        lines_to(&mut late, 1505).await,
        [1499, 1500, -3, 1504, 1505]
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_slow_reader_holds_up_only_itself(db: PgPool) {
    let fixture = Fixture::new(&db).await;
    let server = fixture.server;
    fixture.node.lines(server, 1..=1, 1).await;
    let mut slow = fixture.watch("").await;
    let mut fast = fixture.watch("").await;
    assert_eq!(lines_to(&mut fast, 1).await, [1]);

    // Far more than the connection can buffer, while `slow` reads nothing.
    let mut last = 1;
    for _ in 0..20 {
        let from = last + 1;
        last += 500;
        fixture
            .node
            .lines(server, from as u64..=last as u64, 4000)
            .await;
        assert_eq!(lines_to(&mut fast, last).await, range(from, last));
    }

    let seen = lines_to(&mut slow, last).await;
    let mut expected_next = 1;
    for item in &seen {
        if *item < 0 {
            expected_next -= item;
        } else {
            assert_eq!(*item, expected_next, "a gap that was not announced");
            expected_next += 1;
        }
    }
    assert!(seen.iter().any(|item| *item < 0), "nothing was skipped");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn opens_only_for_the_panel_and_someone_who_may_watch(db: PgPool) {
    let fixture = Fixture::new(&db).await;
    let other = fixture.panel.user("other", false).await;
    let admin = fixture.panel.user("admin", true).await;
    let owner = Some(&fixture.owner);
    let refused = async |caller, origins: &[&str], query| {
        let (status, body) = fixture
            .open(caller, origins, query)
            .await
            .expect_err("refused");
        (status, body["code"].as_str().unwrap_or_default().to_owned())
    };
    let wrong = |status: u16, code: &str| (status, code.to_owned());

    for origins in [
        &[][..],
        &["null"],
        &["http://localhost:8081"],
        &["http://localhost:8080/"],
        &[ORIGIN, ORIGIN],
    ] {
        assert_eq!(
            refused(owner, origins, "").await,
            wrong(403, "origin_mismatch"),
            "{origins:?}"
        );
    }
    assert_eq!(
        refused(None, &[ORIGIN], "").await,
        wrong(401, "unauthenticated")
    );
    assert_eq!(
        refused(Some(&other), &[ORIGIN], "").await,
        wrong(404, "not_found")
    );
    assert_eq!(
        refused(owner, &[ORIGIN], "?after=-1").await,
        wrong(422, "validation_failed")
    );
    assert_eq!(
        refused(owner, &[ORIGIN], "?after=1&after=2").await,
        wrong(400, "bad_request")
    );
    // Who may not see the server learns nothing from a bad query.
    assert_eq!(
        refused(Some(&other), &[ORIGIN], "?after=1&after=2").await,
        wrong(404, "not_found")
    );

    sqlx::query("UPDATE servers SET suspended = true")
        .execute(&fixture.panel.db)
        .await
        .expect("suspended");
    assert_eq!(refused(owner, &[ORIGIN], "").await, wrong(403, "forbidden"));
    let mut open = Vec::new();
    for _ in 0..20 {
        let socket = fixture.open(Some(&admin), &[ORIGIN], "").await;
        open.push(socket.expect("an admin may watch"));
    }
    assert_eq!(
        refused(Some(&admin), &[ORIGIN], "").await,
        wrong(429, "rate_limited")
    );
    // A closed one frees its place.
    open.pop();
    until(async || fixture.open(Some(&admin), &[ORIGIN], "").await.is_ok()).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn commands_reach_the_node_or_are_answered_with_why(db: PgPool) {
    let mut fixture = Fixture::new(&db).await;
    let mut socket = fixture.watch("").await;
    command(&mut socket, "say hi").await;
    fixture.node.expect(&["input say hi"]).await;

    let long = "x".repeat(1025);
    for bad in ["", &long, "a\nstop", "a\u{0}b", "a\u{2028}b"] {
        command(&mut socket, bad).await;
        let error = next(&mut socket).await;
        assert_eq!(error["type"], "error", "{error}");
        assert_eq!(error["code"], "validation_failed", "{bad:?}");
    }
    fixture.node.quiet().await;
    let longest = "é".repeat(1024);
    command(&mut socket, &longest).await;
    fixture.node.expect(&[&format!("input {longest}")]).await;

    fixture.node.answers(|action| match action {
        Action::Input(_) => Some(CommandOutcome::Conflict),
        other => agreeable(other),
    });
    command(&mut socket, "list").await;
    assert_eq!(next(&mut socket).await["code"], "conflict");

    fixture
        .panel
        .state
        .hub
        .disconnect(fixture.node.connection.node_id)
        .await;
    command(&mut socket, "list").await;
    assert_eq!(next_of(&mut socket, "error").await["code"], "node_offline");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_command_needs_permission_to_write_when_it_is_sent(db: PgPool) {
    let mut fixture = Fixture::new(&db).await;
    let mut socket = fixture.watch("").await;
    sqlx::query("UPDATE servers SET suspended = true")
        .execute(&fixture.panel.db)
        .await
        .expect("suspended");
    // Before the next check closes the socket.
    command(&mut socket, "stop").await;
    assert_eq!(next(&mut socket).await["code"], "forbidden");
    fixture.node.quiet().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn commands_are_limited(db: PgPool) {
    let mut fixture = Fixture::new(&db).await;
    let mut socket = fixture.watch("").await;
    for number in 0..40 {
        command(&mut socket, &format!("say {number}")).await;
    }
    assert_eq!(next(&mut socket).await["code"], "rate_limited");
    fixture.node.expect(&["input say 0"]).await;
    let mut passed = 1;
    while timeout(Duration::from_millis(300), fixture.node.command())
        .await
        .is_ok()
    {
        passed += 1;
    }
    assert!((5..20).contains(&passed), "{passed}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_is_not_understood_closes_the_socket(db: PgPool) {
    let mut fixture = Fixture::new(&db).await;
    for message in [
        Message::text("stop"),
        Message::text(r#"{"type":"power","action":"kill"}"#),
        Message::text(r#"{"type":"command","text":"x","as":"root"}"#),
        Message::binary(vec![1, 2, 3]),
        Message::text(json!({ "type": "command", "text": "x".repeat(8200) }).to_string()),
    ] {
        let mut socket = fixture.watch("").await;
        socket.send(message).await.expect("sent");
        assert_eq!(closed(&mut socket).await, 1008);
    }
    fixture.node.quiet().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn losing_the_session_or_access_closes_the_socket_within_five_seconds(db: PgPool) {
    let fixture = Fixture::new(&db).await;
    let db = &fixture.panel.db;
    let change = async |query: &'static str| {
        sqlx::query(query)
            .bind(fixture.owner.session_id)
            .execute(db)
            .await
            .expect("changed");
    };
    let ends = async |socket: &mut Socket| {
        let code = timeout(Duration::from_secs(5), closed(socket)).await;
        assert_eq!(code.expect("in time"), 1008);
    };

    let mut socket = fixture.watch("").await;
    change("UPDATE sessions SET last_seen_at = now() - interval '2 days' WHERE id = $1").await;
    let used = async || {
        sqlx::query_scalar::<_, String>("SELECT last_seen_at::text FROM sessions WHERE id = $1")
            .bind(fixture.owner.session_id)
            .fetch_one(db)
            .await
            .expect("session")
    };
    let before = used().await;
    // Past a check, which must not count as using the session.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(used().await, before);
    change("UPDATE sessions SET last_seen_at = now() - interval '8 days' WHERE id = $1").await;
    ends(&mut socket).await;

    change("UPDATE sessions SET last_seen_at = now() WHERE id = $1").await;
    let mut socket = fixture.watch("").await;
    sqlx::query("UPDATE servers SET suspended = true")
        .execute(db)
        .await
        .expect("suspended");
    ends(&mut socket).await;

    sqlx::query("UPDATE servers SET suspended = false")
        .execute(db)
        .await
        .expect("restored");
    let mut socket = fixture.watch("").await;
    change("DELETE FROM sessions WHERE id = $1").await;
    ends(&mut socket).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn requests_and_sockets_end_a_session_at_the_same_age(db: PgPool) {
    let fixture = Fixture::new(&db).await;
    let mut socket = fixture.watch("").await;
    // Used just now and not expired as stored, but older than a session may get.
    sqlx::query("UPDATE sessions SET created_at = now() - interval '31 days' WHERE id = $1")
        .bind(fixture.owner.session_id)
        .execute(&fixture.panel.db)
        .await
        .expect("aged");
    let code = timeout(Duration::from_secs(5), closed(&mut socket)).await;
    assert_eq!(code.expect("in time"), 1008);
    let path = format!("/api/v1/servers/{}", fixture.server);
    let reply = fixture.panel.get(&path, &fixture.owner).await;
    reply.problem(401, "unauthenticated");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn follows_state_statistics_and_jobs_and_catches_up_after_falling_behind(db: PgPool) {
    let fixture = Fixture::new(&db).await;
    let server = fixture.server;
    let mut socket = fixture.watch("").await;

    fixture.node.report(server, ServerState::Stopping).await;
    assert_eq!(next(&mut socket).await["state"], "stopping");
    let stats = kurogane_proto::v1::ServerStats {
        server_id: server.to_string(),
        memory_bytes: 42,
        ..Default::default()
    };
    fixture
        .node
        .send(node_message::Message::Heartbeat(Heartbeat {
            servers: vec![stats],
            ..Default::default()
        }))
        .await;
    assert_eq!(next(&mut socket).await["memory_bytes"], 42);

    let job = fixture.panel.job(server, "reinstall", "running").await;
    // More than the feed holds, with no chance for the socket to read in between.
    for _ in 0..200 {
        let filler = SocketMessage::Error {
            code: ErrorCode::Internal,
            detail: String::new(),
        };
        fixture.panel.state.hub.publish(server, filler);
    }
    assert_eq!(next_of(&mut socket, "state").await["state"], "stopping");
    let seen = next_of(&mut socket, "job").await;
    assert_eq!(seen["job"]["id"], json!(job));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_deleted_server_ends_its_sockets(db: PgPool) {
    let fixture = Fixture::new(&db).await;
    let admin = fixture.panel.user("admin", true).await;
    let mut socket = fixture.watch("").await;
    let reply = fixture.panel.delete(fixture.server, &admin, "world").await;
    reply.ok(202);
    loop {
        let message = next_of(&mut socket, "job").await;
        if message["job"]["status"] == "succeeded" {
            break;
        }
    }
    assert_eq!(closed(&mut socket).await, 1008);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn stopping_the_panel_closes_with_1012(db: PgPool) {
    let fixture = Fixture::new(&db).await;
    let mut socket = fixture.watch("").await;
    let stopping = &fixture.panel.state.stopping;
    stopping.send_replace(true);
    assert_eq!(closed(&mut socket).await, 1012);
    drop(socket);
    // `main` waits for this before it leaves.
    timeout(Duration::from_secs(3), stopping.closed())
        .await
        .expect("every socket lets go");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_demoted_admin_loses_the_open_socket_and_the_session_its_powers(db: PgPool) {
    let fixture = Fixture::new(&db).await;
    let panel = &fixture.panel;
    let admin = panel.user("admin", true).await;
    let path = format!("/api/v1/servers/{}", fixture.server);
    let mut socket = fixture
        .open(Some(&admin), &[ORIGIN], "")
        .await
        .expect("an admin may watch");
    assert_eq!(next(&mut socket).await["type"], "state");
    panel.get(&path, &admin).await.ok(200);

    sqlx::query("UPDATE users SET is_admin = false WHERE id = $1")
        .bind(admin.id)
        .execute(&panel.db)
        .await
        .expect("demoted");
    let code = timeout(Duration::from_secs(5), closed(&mut socket)).await;
    assert_eq!(code.expect("in time"), 1008);
    panel.get(&path, &admin).await.problem(404, "not_found");
    panel
        .get("/api/v1/admin/templates", &admin)
        .await
        .problem(404, "not_found");
    panel
        .delete(fixture.server, &admin, "world")
        .await
        .problem(404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_socket_that_is_not_yours_reads_like_one_that_does_not_exist(db: PgPool) {
    let mut fixture = Fixture::new(&db).await;
    let other = fixture.panel.user("other", false).await;
    let theirs = fixture.open(Some(&other), &[ORIGIN], "").await;
    fixture.server = Uuid::now_v7();
    let missing = fixture.open(Some(&other), &[ORIGIN], "").await;
    let theirs = theirs.expect_err("refused");
    assert_eq!(theirs.0, 404);
    assert_eq!(theirs.1["code"], "not_found");
    assert_eq!(theirs, missing.expect_err("refused"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_removed_member_loses_the_console_and_only_sent_commands_are_recorded(db: PgPool) {
    let mut fixture = Fixture::new(&db).await;
    let member = fixture.panel.user("member", false).await;
    let url = format!("/api/v1/servers/{}/members", fixture.server);
    let body = json!({"login": "member", "permissions": ["console.read", "console.write"]});
    fixture.panel.post(&url, &fixture.owner, body).await.ok(201);
    let mut socket = fixture
        .open(Some(&member), &[ORIGIN], "")
        .await
        .expect("upgraded");
    assert_eq!(next(&mut socket).await["type"], "state");

    command(&mut socket, "say hi").await;
    fixture.node.expect(&["input say hi"]).await;
    command(&mut socket, "a\nstop").await;
    assert_eq!(next(&mut socket).await["code"], "validation_failed");

    let url = format!("{url}/{}", member.id);
    fixture
        .panel
        .send(
            axum::http::Method::DELETE,
            &url,
            &fixture.owner,
            Value::Null,
        )
        .await
        .ok(204);
    let code = timeout(Duration::from_secs(5), closed(&mut socket)).await;
    assert_eq!(code.expect("in time"), 1008);

    assert_eq!(
        fixture.panel.actions().await,
        ["member.add", "console.command", "member.remove"]
    );
    let entry = &fixture.panel.audit().await[1];
    assert_eq!(entry["actor_name"], "member");
    assert_eq!(entry["area"], "console");
    assert_eq!(entry["details"], json!({"command": "say hi"}));
}
