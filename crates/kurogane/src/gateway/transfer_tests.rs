//! Transfers and SFTP sign-ins between a browser, the panel and a node, over real TCP, TLS
//! and gRPC.

use std::{net::SocketAddr, time::Duration};

use kurogane_db::PgPool;
use kurogane_proto::v1::{
    Chunk, FileEntry, FileKind, FileOutcome, FileResponse, FileVersion, NodeMessage, OpenTransfer,
    SftpAccess, SftpLogin, SftpRenew, TransferEnd, TransferStart, chunk, node_message,
    open_transfer::Direction, panel_message,
};
use sqlx::postgres::PgPoolOptions;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
    time::{Instant, timeout},
};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Code, Streaming};
use uuid::Uuid;

use super::tests::{Daemon, Panel as Gateway, Stream, open};
use crate::api::servers::testing::{Caller, ORIGIN, Panel, until};

/// Longer than the longest of the panel's own limits.
const LONG: Duration = Duration::from_secs(90);
const CHUNK: usize = 256 * 1024;

struct World {
    gateway: Gateway,
    panel: Panel,
    web: SocketAddr,
    owner: Caller,
    server: Uuid,
    daemon: Daemon,
    node: Stream,
}

async fn connect(gateway: &Gateway, daemon: &Daemon) -> Stream {
    let mut client = gateway.client(Some(daemon)).await;
    open(&mut client, env!("CARGO_PKG_VERSION"))
        .await
        .expect("connected")
}

impl World {
    async fn new(pool: PgPool) -> Self {
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with((*pool.connect_options()).clone())
            .await
            .expect("pool");
        let gateway = Gateway::start(pool).await;
        let panel = Panel::around(gateway.state.clone()).await;
        let web = panel.listen().await;
        let owner = panel.user("owner", false).await;
        let daemon = gateway.enrolled("alpha").await;
        panel.ports(daemon.node_id, 25575).await;
        let server = panel
            .server(&owner, daemon.node_id, "offline", "offline")
            .await;
        let node = connect(&gateway, &daemon).await;
        Self {
            gateway,
            panel,
            web,
            owner,
            server,
            daemon,
            node,
        }
    }

    fn content(&self, path: &str) -> String {
        format!("/api/v1/servers/{}/files/content?path={path}", self.server)
    }

    /// The next thing the panel asks to be transferred.
    async fn asked(&mut self) -> OpenTransfer {
        loop {
            if let panel_message::Message::Transfer(transfer) = told(&mut self.node).await {
                return transfer;
            }
        }
    }

    /// Opens what was asked for, as the daemon does.
    async fn take(&mut self) -> (OpenTransfer, Transfer) {
        let asked = self.asked().await;
        let transfer = Transfer::open(&self.gateway, &self.daemon, &asked.id).await;
        (asked, transfer)
    }

    async fn download(&self, path: &str) -> Response {
        Response::get(self.web, &self.owner, &self.content(path), "").await
    }

    /// An upload whose body of `length` bytes is still to be written.
    async fn upload(&self, path: &str, length: usize, headers: &str) -> Response {
        let head = format!(
            "PUT {} HTTP/1.1\r\nHost: localhost:8080\r\nConnection: close\r\nCookie: {}\r\n\
             Origin: {ORIGIN}\r\nContent-Length: {length}\r\n{headers}\r\n",
            self.content(path),
            self.owner.cookie()
        );
        Response::send(self.web, &head).await
    }
}

/// The next message but the commands that bring a new connection up to date.
async fn told(node: &mut Stream) -> panel_message::Message {
    loop {
        let message = timeout(LONG, node.receive.message())
            .await
            .expect("in time")
            .expect("the stream")
            .expect("a message");
        match message.message {
            Some(panel_message::Message::Command(_)) | None => {}
            Some(message) => return message,
        }
    }
}

struct Transfer {
    send: mpsc::Sender<Chunk>,
    receive: Streaming<Chunk>,
}

impl Transfer {
    async fn open(gateway: &Gateway, daemon: &Daemon, id: &str) -> Self {
        let (send, chunks) = mpsc::channel(2);
        let start = TransferStart {
            transfer_id: id.to_owned(),
        };
        send.send(Chunk {
            chunk: Some(chunk::Chunk::Start(start)),
        })
        .await
        .expect("room");
        let receive = gateway
            .client(Some(daemon))
            .await
            .transfer(ReceiverStream::new(chunks))
            .await
            .expect("opened")
            .into_inner();
        Self { send, receive }
    }

    /// False when the panel no longer listens.
    async fn send(&self, chunk: chunk::Chunk) -> bool {
        self.send.send(Chunk { chunk: Some(chunk) }).await.is_ok()
    }

    async fn file(&self, size: u64) {
        let version = FileVersion {
            version: "v1".into(),
            size_bytes: size,
        };
        self.send(chunk::Chunk::File(version)).await;
    }

    async fn data(&self, data: &[u8]) -> bool {
        self.send(chunk::Chunk::Data(data.to_vec())).await
    }

    async fn end(&self, outcome: FileOutcome, version: Option<&str>) {
        let end = TransferEnd {
            outcome: outcome.into(),
            detail: "the node's own words".into(),
            file: version.map(|version| FileVersion {
                version: version.into(),
                size_bytes: 0,
            }),
        };
        self.send(chunk::Chunk::End(end)).await;
    }

    /// What the panel sends of an upload, and whether it ended it.
    async fn upload(&mut self) -> (Vec<u8>, bool) {
        let mut data = Vec::new();
        loop {
            let next = timeout(LONG, self.receive.message())
                .await
                .expect("in time");
            match next {
                Ok(Some(Chunk {
                    chunk: Some(chunk::Chunk::Data(piece)),
                })) => {
                    assert!(piece.len() <= CHUNK);
                    data.extend_from_slice(&piece);
                }
                Ok(Some(Chunk {
                    chunk: Some(chunk::Chunk::End(_)),
                })) => return (data, true),
                Ok(None) | Err(_) => return (data, false),
                Ok(Some(other)) => panic!("unexpected: {other:?}"),
            }
        }
    }

    /// Why the panel closed the stream.
    async fn closed(&mut self) -> Code {
        match timeout(LONG, self.receive.message())
            .await
            .expect("in time")
        {
            Ok(None) => Code::Ok,
            Ok(Some(chunk)) => panic!("still open: {chunk:?}"),
            Err(status) => status.code(),
        }
    }
}

/// An HTTP/1.1 exchange, read byte for byte.
struct Response {
    stream: TcpStream,
    read: Vec<u8>,
}

struct Reply {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }

    /// Whether everything that was promised arrived.
    fn complete(&self) -> bool {
        self.header("content-length")
            .and_then(|length| length.parse().ok())
            == Some(self.body.len())
    }

    #[track_caller]
    fn problem(&self, status: u16, code: &str) {
        let body = String::from_utf8_lossy(&self.body);
        assert_eq!(self.status, status, "{body}");
        assert!(body.contains(&format!("\"code\":\"{code}\"")), "{body}");
    }
}

impl Response {
    async fn send(address: SocketAddr, head: &str) -> Self {
        let mut stream = TcpStream::connect(address).await.expect("connect");
        stream.write_all(head.as_bytes()).await.expect("sent");
        Self {
            stream,
            read: Vec::new(),
        }
    }

    async fn get(address: SocketAddr, caller: &Caller, path: &str, headers: &str) -> Self {
        let head = format!(
            "GET {path} HTTP/1.1\r\nHost: localhost:8080\r\nConnection: close\r\n\
             Cookie: {}\r\n{headers}\r\n",
            caller.cookie()
        );
        Self::send(address, &head).await
    }

    async fn write(&mut self, data: &[u8]) {
        self.stream.write_all(data).await.expect("sent");
    }

    /// Waits until the answer has begun.
    async fn begun(&mut self) {
        let mut piece = [0; 1024];
        while !self.read.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
            let count = timeout(LONG, self.stream.read(&mut piece))
                .await
                .expect("in time")
                .expect("headers");
            assert!(count > 0, "closed before the headers");
            self.read.extend_from_slice(&piece[..count]);
        }
    }

    /// Reads until the panel closes the connection, however it does.
    async fn reply(mut self) -> Reply {
        let mut all = std::mem::take(&mut self.read);
        let mut piece = vec![0; CHUNK];
        timeout(LONG, async {
            loop {
                match self.stream.read(&mut piece).await {
                    Ok(0) | Err(_) => break,
                    Ok(count) => all.extend_from_slice(&piece[..count]),
                }
            }
        })
        .await
        .expect("the panel ends the response");
        let end = all
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .expect("headers");
        let head = String::from_utf8(all[..end].to_vec()).expect("headers are text");
        let status = head
            .split(' ')
            .nth(1)
            .and_then(|status| status.parse().ok())
            .expect("a status");
        Reply {
            status,
            body: all.split_off(end + 4),
            head,
        }
    }
}

fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|n| (n % 251) as u8).collect()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_download_arrives_whole_with_safe_headers(pool: PgPool) {
    let mut world = World::new(pool).await;
    let data = pattern(3 * CHUNK + 5);
    // A name that tries to end the header and start another.
    let path = "/dir/a%22%0d%0aX-Evil:%201%C3%A9.html";
    let url = world.content(path);
    let response = Response::get(
        world.web,
        &world.owner,
        &url,
        "Accept-Encoding: gzip, br\r\n",
    )
    .await;
    let (asked, transfer) = world.take().await;
    assert_eq!(asked.path, "dir/a\"\r\nX-Evil: 1é.html");
    assert_eq!(asked.server_id, world.server.to_string());
    assert!(matches!(asked.direction, Some(Direction::Download(_))));
    transfer.file(data.len() as u64).await;
    for piece in data.chunks(CHUNK) {
        transfer.data(piece).await;
    }
    transfer.end(FileOutcome::Ok, None).await;
    let reply = response.reply().await;
    assert_eq!(reply.status, 200);
    assert!(reply.complete(), "{}", reply.head);
    assert_eq!(reply.body, data);
    assert_eq!(
        reply.header("content-type"),
        Some("application/octet-stream")
    );
    assert_eq!(reply.header("etag"), Some("\"v1\""));
    assert_eq!(reply.header("content-encoding"), None);
    assert_eq!(reply.header("x-evil"), None);
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    let policy = reply.header("content-security-policy").expect("a policy");
    assert!(policy.contains("default-src 'self'") && policy.ends_with("; sandbox"));
    assert_eq!(
        reply.header("content-disposition"),
        Some(
            "attachment; filename=\"a___X-Evil: 1_.html\"; \
             filename*=UTF-8''a%22__X-Evil%3A%201%C3%A9.html"
        )
    );

    let response = world.download("/empty").await;
    let (_, transfer) = world.take().await;
    transfer.file(0).await;
    transfer.end(FileOutcome::Ok, None).await;
    let reply = response.reply().await;
    assert!(reply.status == 200 && reply.complete() && reply.body.is_empty());

    for (said, status, code) in [
        (FileOutcome::NotFound, 404, "not_found"),
        (FileOutcome::WrongKind, 409, "conflict"),
        (FileOutcome::Failed, 503, "unavailable"),
    ] {
        let response = world.download("/a").await;
        let (_, transfer) = world.take().await;
        transfer.end(said, None).await;
        response.reply().await.problem(status, code);
    }
    world
        .download("/")
        .await
        .reply()
        .await
        .problem(409, "conflict");
    world
        .download("/a/../b")
        .await
        .reply()
        .await
        .problem(422, "validation_failed");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_download_that_goes_wrong_never_looks_complete(pool: PgPool) {
    let mut world = World::new(pool).await;
    let data = pattern(2 * CHUNK);
    for case in 0..5 {
        let mut response = world.download("/a").await;
        let (_, transfer) = world.take().await;
        transfer.file(data.len() as u64).await;
        transfer.data(&data[..CHUNK]).await;
        response.begun().await;
        match case {
            // The node's stream breaks off.
            0 => drop(transfer),
            // It says all is well after half the file.
            1 => transfer.end(FileOutcome::Ok, None).await,
            // It cannot read the rest.
            2 => transfer.end(FileOutcome::Failed, None).await,
            // It sends more than the file holds.
            3 => {
                transfer.data(&data).await;
            }
            // Everything is there, but the node never says that all went well.
            _ => {
                transfer.data(&data[CHUNK..]).await;
                drop(transfer);
            }
        }
        let reply = response.reply().await;
        assert_eq!(reply.status, 200, "case {case}");
        assert!(!reply.complete(), "case {case}");
        assert!(reply.body.len() < data.len(), "case {case}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upload_is_passed_on_and_answered(pool: PgPool) {
    let mut world = World::new(pool).await;
    // Far past the limit on other bodies, in pieces larger than a chunk.
    let data = pattern(3 * 1024 * 1024);
    let mut response = world
        .upload("/a/b", data.len(), "If-Match: \"v1\"\r\n")
        .await;
    let (asked, mut transfer) = world.take().await;
    assert_eq!(asked.path, "a/b");
    let Some(Direction::Upload(upload)) = asked.direction else {
        panic!("not an upload");
    };
    assert_eq!(upload.expected_version.as_deref(), Some("v1"));
    assert!(!upload.create_only);
    assert_eq!(upload.size_bytes, Some(data.len() as u64));
    let body = data.clone();
    let writing = tokio::spawn(async move {
        response.write(&body).await;
        response
    });
    let (received, ended) = transfer.upload().await;
    assert!(ended);
    assert_eq!(received, data);
    transfer.end(FileOutcome::Ok, Some("v2")).await;
    let reply = writing.await.expect("written").reply().await;
    assert_eq!(reply.status, 204);
    assert_eq!(reply.header("etag"), Some("\"v2\""));

    // Refused early, before the browser has sent everything.
    for (said, status, code) in [
        (FileOutcome::Exists, 409, "file_exists"),
        (FileOutcome::Changed, 409, "file_changed"),
        (FileOutcome::DiskFull, 507, "disk_full"),
        (FileOutcome::WrongKind, 409, "conflict"),
        // Success before the whole file has been sent cannot be.
        (FileOutcome::Ok, 503, "unavailable"),
    ] {
        let mut response = world.upload("/a", 8, "If-None-Match: *\r\n").await;
        let (asked, transfer) = world.take().await;
        let Some(Direction::Upload(upload)) = asked.direction else {
            panic!("not an upload");
        };
        assert!(upload.create_only);
        response.write(b"half").await;
        transfer.end(said, Some("v2")).await;
        if said != FileOutcome::Ok {
            response.write(b"rest").await;
        }
        response.reply().await.problem(status, code);
    }

    for headers in [
        "If-Match: v1\r\n",
        "If-Match: *\r\n",
        "If-Match: \"a\", \"b\"\r\n",
        "If-None-Match: \"v1\"\r\n",
    ] {
        let response = world.upload("/a", 0, headers).await;
        response.reply().await.problem(400, "bad_request");
    }
    let response = world.upload("/", 0, "").await;
    response.reply().await.problem(422, "validation_failed");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upload_that_is_cut_short_is_never_ended(pool: PgPool) {
    let mut world = World::new(pool).await;
    // The browser goes away.
    let mut response = world.upload("/a", 100, "").await;
    let (_, mut transfer) = world.take().await;
    response.write(b"some").await;
    drop(response);
    let (_, ended) = transfer.upload().await;
    assert!(!ended);

    // The node goes away.
    let mut response = world.upload("/a", 100, "").await;
    let (_, transfer) = world.take().await;
    response.write(b"some").await;
    drop(transfer);
    response.reply().await.problem(503, "node_offline");

    // The browser stops sending just before the end.
    let mut response = world.upload("/a", 5, "").await;
    let (_, mut transfer) = world.take().await;
    response.write(b"four").await;
    let since = Instant::now();
    let (received, ended) = transfer.upload().await;
    assert_eq!((received.as_slice(), ended), (b"four".as_slice(), false));
    assert!(since.elapsed() >= Duration::from_secs(29));
    response.reply().await.problem(408, "request_timeout");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_silent_node_ends_an_upload(pool: PgPool) {
    let mut world = World::new(pool).await;
    let mut response = world.upload("/a", 4, "").await;
    let (_, mut transfer) = world.take().await;
    response.write(b"data").await;
    assert!(transfer.upload().await.1);
    let since = Instant::now();
    response.reply().await.problem(503, "node_offline");
    assert!(since.elapsed() >= Duration::from_secs(59));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_transfer_id_works_once_in_time_and_for_the_node_asked(pool: PgPool) {
    let mut world = World::new(pool).await;
    let other = world.gateway.enrolled("beta").await;
    let response = world.download("/a").await;
    let asked = world.asked().await;

    let mut foreign = Transfer::open(&world.gateway, &other, &asked.id).await;
    assert_eq!(foreign.closed().await, Code::PermissionDenied);
    let unknown = Uuid::now_v7().to_string();
    let mut invented = Transfer::open(&world.gateway, &world.daemon, &unknown).await;
    assert_eq!(invented.closed().await, Code::PermissionDenied);

    // The right node still can, once.
    let transfer = Transfer::open(&world.gateway, &world.daemon, &asked.id).await;
    let mut again = Transfer::open(&world.gateway, &world.daemon, &asked.id).await;
    assert_eq!(again.closed().await, Code::PermissionDenied);
    transfer.file(0).await;
    transfer.end(FileOutcome::Ok, None).await;
    assert_eq!(response.reply().await.status, 200);

    // Not opened in time.
    let response = world.download("/a").await;
    let asked = world.asked().await;
    response.reply().await.problem(503, "node_offline");
    let mut late = Transfer::open(&world.gateway, &world.daemon, &asked.id).await;
    assert_eq!(late.closed().await, Code::PermissionDenied);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn lost_access_ends_a_transfer_within_5_seconds(pool: PgPool) {
    let mut world = World::new(pool).await;
    let download = world.download("/a").await;
    let (_, down) = world.take().await;
    down.file(2 * CHUNK as u64).await;
    down.data(&pattern(CHUNK)).await;
    let mut upload = world.upload("/a", 100, "").await;
    let (_, mut up) = world.take().await;
    upload.write(b"some").await;

    sqlx::query("UPDATE servers SET suspended = true")
        .execute(&world.panel.db)
        .await
        .expect("suspended");
    let since = Instant::now();
    let (reply, (_, ended)) = tokio::join!(download.reply(), up.upload());
    assert!(
        since.elapsed() < Duration::from_secs(5),
        "{:?}",
        since.elapsed()
    );
    assert!(!reply.complete());
    assert!(!ended);
    upload.reply().await.problem(403, "forbidden");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_revoked_node_loses_its_transfers_within_5_seconds(pool: PgPool) {
    let mut world = World::new(pool).await;
    let mut download = world.download("/a").await;
    let (_, transfer) = world.take().await;
    transfer.file(2 * CHUNK as u64).await;
    transfer.data(&pattern(CHUNK)).await;
    download.begun().await;
    kurogane_db::nodes::revoke(
        &world.panel.db,
        world.daemon.node_id,
        &kurogane_db::audit::Actor::system(),
    )
    .await
    .expect("revoked");
    let since = Instant::now();
    let reply = download.reply().await;
    assert!(since.elapsed() < Duration::from_secs(5));
    assert!(!reply.complete());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn transfers_are_limited_and_the_places_come_back(pool: PgPool) {
    let mut world = World::new(pool).await;
    let mut held = Vec::new();
    for n in 0..8 {
        if n % 2 == 0 {
            let response = world.download("/a").await;
            let (_, transfer) = world.take().await;
            transfer.file(10).await;
            held.push((response, transfer));
        } else {
            let response = world.upload("/a", 10, "").await;
            held.push((response, world.take().await.1));
        }
    }
    let refused = world.download("/a").await.reply().await;
    refused.problem(429, "rate_limited");
    assert!(refused.header("retry-after").is_some());
    world
        .upload("/a", 0, "")
        .await
        .reply()
        .await
        .problem(429, "rate_limited");

    // The browsers go away, without anything having ended.
    drop(held);
    let node = world.daemon.node_id;
    let transfers = world.gateway.state.transfers.clone();
    let owner = world.owner.id;
    until(async || {
        let all: Vec<_> = (0..8).map_while(|_| transfers.slot(owner, node)).collect();
        all.len() == 8
    })
    .await;
}

fn login(username: &str, password: &str, ip: &str) -> node_message::Message {
    node_message::Message::SftpLogin(SftpLogin {
        id: Uuid::now_v7().to_string(),
        username: username.into(),
        password: password.into(),
        client_ip: ip.into(),
        ..Default::default()
    })
}

async fn access(node: &mut Stream, question: node_message::Message) -> SftpAccess {
    node.send
        .send(NodeMessage {
            message: Some(question),
        })
        .await
        .expect("sent");
    match told(node).await {
        panel_message::Message::SftpAccess(access) => access,
        other => panic!("not an answer: {other:?}"),
    }
}

impl World {
    /// Makes a password through the API and gives the SFTP username with it.
    async fn password(&self, caller: &Caller, name: &str) -> (String, String) {
        let url = format!("/api/v1/servers/{}/sftp/password", self.server);
        let headers = [("origin", ORIGIN)];
        let reply = self
            .panel
            .request(axum::http::Method::POST, &url, Some(caller), &headers, None)
            .await;
        let password = reply.ok(201)["password"].as_str().expect("a password");
        let id = self.server.simple().to_string();
        (format!("{name}.{}", &id[20..]), password.to_owned())
    }

    async fn sql(&self, query: &'static str) {
        sqlx::query(query)
            .execute(&self.panel.db)
            .await
            .expect("query");
    }
}

fn renew(access: &SftpAccess) -> node_message::Message {
    node_message::Message::SftpRenew(SftpRenew {
        id: Uuid::now_v7().to_string(),
        credential_id: access.credential_id.clone(),
        server_id: access.server_id.clone(),
    })
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sftp_lets_in_who_the_api_would_let_at_the_files(pool: PgPool) {
    let mut world = World::new(pool).await;
    let admin = world.panel.user("admin", true).await;
    let member = world.panel.user("mem.ber", false).await;
    let stranger = world.panel.user("stranger", false).await;
    sqlx::query(
        "INSERT INTO server_members (server_id, user_id, permissions) \
         VALUES ($1, $2, '{files.sftp,files.read,made.up}')",
    )
    .bind(world.server)
    .bind(member.id)
    .execute(&world.panel.db)
    .await
    .expect("member");
    let owner = world.password(&world.owner, "OWNER").await;
    let admins = world.password(&admin, "admin").await;
    let members = world.password(&member, "mem.ber").await;
    // A stranger cannot make a password, so one is left over from when they could.
    let stored: String = sqlx::query_scalar("SELECT password_hash FROM sftp_credentials LIMIT 1")
        .fetch_one(&world.panel.db)
        .await
        .expect("a hash");
    assert!(stored.starts_with("$argon2id$"));
    sqlx::query(
        "INSERT INTO sftp_credentials (id, user_id, server_id, password_hash) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(stranger.id)
    .bind(world.server)
    .bind(&stored)
    .execute(&world.panel.db)
    .await
    .expect("left over");

    let ip = "203.0.113.7";
    let ask = |who: &(String, String)| login(&who.0, &who.1, ip);
    let in_as_owner = access(&mut world.node, ask(&owner)).await;
    assert!(in_as_owner.allowed);
    assert_eq!(in_as_owner.server_id, world.server.to_string());
    assert!(in_as_owner.permissions.contains(&"files.write".to_owned()));
    world
        .sql("UPDATE users SET totp_secret = 'x'::bytea WHERE username = 'admin'")
        .await;
    assert!(access(&mut world.node, ask(&admins)).await.allowed);
    let in_as_member = access(&mut world.node, ask(&members)).await;
    assert_eq!(in_as_member.permissions, ["files.read", "files.sftp"]);
    let used: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sftp_credentials WHERE last_used_at IS NOT NULL")
            .fetch_one(&world.panel.db)
            .await
            .expect("count");
    assert_eq!(used, 3);

    // The admin must use two-factor, as admins must by default, and has none: over SFTP they
    // are a user like any other, at sign-in and at renewal.
    let two_factor = "UPDATE users SET totp_secret = 'x'::bytea WHERE username = 'admin'";
    let none = "UPDATE users SET totp_secret = NULL WHERE username = 'admin'";
    world.sql(two_factor).await;
    let in_as_admin = access(&mut world.node, ask(&admins)).await;
    assert!(in_as_admin.allowed);
    world.sql(none).await;
    assert!(!access(&mut world.node, ask(&admins)).await.allowed);
    assert!(!access(&mut world.node, renew(&in_as_admin)).await.allowed);
    // What they have as a member stays.
    sqlx::query(
        "INSERT INTO server_members (server_id, user_id, permissions) \
         VALUES ($1, $2, '{files.sftp,files.read}')",
    )
    .bind(world.server)
    .bind(admin.id)
    .execute(&world.panel.db)
    .await
    .expect("member");
    let renewed = access(&mut world.node, renew(&in_as_admin)).await;
    assert_eq!(renewed.permissions, ["files.read", "files.sftp"]);
    let as_member = access(&mut world.node, ask(&admins)).await;
    assert_eq!(as_member.permissions, ["files.read", "files.sftp"]);
    sqlx::query("DELETE FROM server_members WHERE user_id = $1")
        .bind(admin.id)
        .execute(&world.panel.db)
        .await
        .expect("gone");
    world.sql(two_factor).await;

    let as_stranger = format!("stranger.{}", owner.0.rsplit('.').next().expect("suffix"));
    for question in [
        login(&as_stranger, &owner.1, ip),
        login(&owner.0, "wrong", ip),
        login("nobody.000000000000", &owner.1, ip),
        login("nonsense", &owner.1, ip),
        login("a\0.000000000000", &owner.1, ip),
    ] {
        let refused = access(&mut world.node, question).await;
        assert!(!refused.allowed);
        assert!(refused.permissions.is_empty() && refused.server_id.is_empty());
    }

    // Another node learns nothing of this one's servers.
    let beta = world.gateway.enrolled("beta").await;
    let mut elsewhere = connect(&world.gateway, &beta).await;
    assert!(!access(&mut elsewhere, ask(&owner)).await.allowed);
    assert!(!access(&mut elsewhere, renew(&in_as_owner)).await.allowed);

    let renewed = access(&mut world.node, renew(&in_as_member)).await;
    assert_eq!(renewed.permissions, ["files.read", "files.sftp"]);
    world
        .sql("UPDATE server_members SET permissions = '{files.sftp,files.write}'")
        .await;
    let renewed = access(&mut world.node, renew(&in_as_member)).await;
    assert_eq!(renewed.permissions, ["files.write", "files.sftp"]);
    world.sql("DELETE FROM server_members").await;
    assert!(!access(&mut world.node, renew(&in_as_member)).await.allowed);
    assert!(!access(&mut world.node, ask(&members)).await.allowed);

    world.sql("UPDATE servers SET suspended = true").await;
    assert!(!access(&mut world.node, renew(&in_as_owner)).await.allowed);
    assert!(!access(&mut world.node, ask(&owner)).await.allowed);
    assert!(access(&mut world.node, ask(&admins)).await.allowed);
    world.sql("UPDATE servers SET suspended = false").await;

    // A new password ends what the old one opened.
    let newer = world.password(&world.owner, "owner").await;
    assert!(!access(&mut world.node, renew(&in_as_owner)).await.allowed);
    assert!(!access(&mut world.node, ask(&owner)).await.allowed);
    assert!(access(&mut world.node, ask(&newer)).await.allowed);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sftp_guessing_is_limited_by_name_and_by_address_for_each_node(pool: PgPool) {
    let mut world = World::new(pool).await;
    let owner = world.password(&world.owner, "owner").await;
    for _ in 0..10 {
        let guess = login(&owner.0, "wrong", "203.0.113.1");
        assert!(!access(&mut world.node, guess).await.allowed);
    }
    // At the limit the right password is refused, from any address.
    let right = login(&owner.0, &owner.1, "203.0.113.2");
    assert!(!access(&mut world.node, right).await.allowed);
    // Connecting again changes nothing.
    world.node = connect(&world.gateway, &world.daemon).await;
    let right = login(&owner.0, &owner.1, "203.0.113.2");
    assert!(!access(&mut world.node, right).await.allowed);

    let admin = world.panel.user("admin", true).await;
    world
        .sql("UPDATE users SET totp_secret = 'x'::bytea WHERE username = 'admin'")
        .await;
    let admins = world.password(&admin, "admin").await;
    let guesser = "198.51.100.9";
    for n in 0..30 {
        let guess = login(&format!("guess{n}.000000000000"), "wrong", guesser);
        assert!(!access(&mut world.node, guess).await.allowed);
    }
    let right = login(&admins.0, &admins.1, guesser);
    assert!(!access(&mut world.node, right).await.allowed);
    let right = login(&admins.0, &admins.1, "198.51.100.10");
    assert!(access(&mut world.node, right).await.allowed);
}

/// The most memory this process has held, in MiB.
fn peak_memory() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
            line.split_whitespace().nth(1)?.parse::<u64>().ok()
        })
        .map_or(0, |kib| kib / 1024)
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
#[ignore = "moves 10 GiB; run it alone, on Linux"]
async fn five_gib_each_way_stays_in_constant_memory(pool: PgPool) {
    const PIECES: usize = 5 * 1024 * 4;
    const SIZE: usize = PIECES * CHUNK;
    let mut world = World::new(pool).await;
    let piece = pattern(CHUNK);
    let before = peak_memory();

    let mut response = world.download("/big").await;
    let (_, transfer) = world.take().await;
    let data = piece.clone();
    let node = tokio::spawn(async move {
        transfer.file(SIZE as u64).await;
        for _ in 0..PIECES {
            assert!(transfer.data(&data).await);
        }
        transfer.end(FileOutcome::Ok, None).await;
        transfer
    });
    let mut buffer = vec![0; CHUNK];
    let mut head = Vec::new();
    while !head.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
        let count = response.stream.read(&mut buffer).await.expect("headers");
        assert!(count > 0);
        head.extend_from_slice(&buffer[..count]);
    }
    let start = head.windows(4).position(|bytes| bytes == b"\r\n\r\n");
    let mut received = head.len() - start.expect("headers") - 4;
    let started = Instant::now();
    loop {
        match response.stream.read(&mut buffer).await.expect("body") {
            0 => break,
            count => received += count,
        }
    }
    assert_eq!(received, SIZE);
    drop(node.await.expect("sent"));
    let down = (peak_memory(), started.elapsed());

    let mut response = world.upload("/big", SIZE, "").await;
    let (_, mut transfer) = world.take().await;
    let data = piece.clone();
    let started = Instant::now();
    let browser = tokio::spawn(async move {
        for _ in 0..PIECES {
            response.write(&data).await;
        }
        response
    });
    let mut received = 0;
    loop {
        let next = transfer.receive.message().await.expect("the stream");
        match next.and_then(|chunk| chunk.chunk) {
            Some(chunk::Chunk::Data(data)) => received += data.len(),
            Some(chunk::Chunk::End(_)) => break,
            other => panic!("unexpected: {other:?}"),
        }
    }
    assert_eq!(received, SIZE);
    transfer.end(FileOutcome::Ok, Some("v2")).await;
    assert_eq!(browser.await.expect("sent").reply().await.status, 204);
    let up = (peak_memory(), started.elapsed());
    println!(
        "peak memory: {before} MiB before, {} MiB after 5 GiB down in {:?}, {} MiB after 5 GiB \
         up in {:?}",
        down.0, down.1, up.0, up.1
    );
    assert!(up.0.saturating_sub(before) < 100);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_largest_listing_a_node_can_send_arrives(pool: PgPool) {
    let mut world = World::new(pool).await;
    // A name of 255 bytes, none of them UTF-8, is sent as 255 replacement characters. The
    // numbers are those that take the most room on the wire.
    let entry = FileEntry {
        name: "\u{fffd}".repeat(255),
        kind: FileKind::Symlink.into(),
        target_kind: FileKind::Directory.into(),
        size_bytes: u64::MAX,
        modified_at_ms: -1,
    };
    let url = format!("/api/v1/servers/{}/files", world.server);
    // Twice, so that the second shows that the stream survived the first.
    for _ in 0..2 {
        let node = &mut world.node;
        let answer = async {
            let request = loop {
                if let panel_message::Message::File(request) = told(node).await {
                    break request;
                }
            };
            let response = FileResponse {
                request_id: request.id,
                outcome: FileOutcome::Ok.into(),
                entries: vec![entry.clone(); 10_000],
                truncated: true,
                ..Default::default()
            };
            node.send
                .send(NodeMessage {
                    message: Some(node_message::Message::File(response)),
                })
                .await
                .expect("sent");
        };
        let listing = async {
            let response = Response::get(world.web, &world.owner, &url, "").await;
            response.reply().await
        };
        let (reply, ()) = tokio::join!(listing, answer);
        assert_eq!(reply.status, 200);
        assert!(reply.complete(), "{}", reply.head);
        let listed: serde_json::Value = serde_json::from_slice(&reply.body).expect("JSON");
        assert_eq!(listed["entries"].as_array().map(Vec::len), Some(10_000));
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn transfers_and_sftp_sign_ins_are_recorded_and_removal_ends_sftp(pool: PgPool) {
    let mut world = World::new(pool).await;
    let member = world.panel.user("member", false).await;
    let url = format!("/api/v1/servers/{}/members", world.server);
    let body = serde_json::json!({
        "login": "member",
        "permissions": ["files.read", "files.sftp"],
    });
    world.panel.post(&url, &world.owner, body).await.ok(201);
    let members = world.password(&member, "member").await;

    let response = world.download("/a").await;
    let (_, transfer) = world.take().await;
    transfer.file(2).await;
    transfer.data(b"hi").await;
    transfer.end(FileOutcome::Ok, None).await;
    assert_eq!(response.reply().await.status, 200);
    let mut response = world.upload("/b", 4, "").await;
    let (_, mut transfer) = world.take().await;
    response.write(b"text").await;
    assert!(transfer.upload().await.1);
    transfer.end(FileOutcome::Ok, Some("v1")).await;
    assert_eq!(response.reply().await.status, 204);

    let ip = "203.0.113.7";
    let wrong = login(&members.0, "wrong", ip);
    assert!(!access(&mut world.node, wrong).await.allowed);
    let signed_in = access(&mut world.node, login(&members.0, &members.1, ip)).await;
    assert!(signed_in.allowed);
    assert!(access(&mut world.node, renew(&signed_in)).await.allowed);
    let url = format!("{url}/{}", member.id);
    world
        .panel
        .send(
            axum::http::Method::DELETE,
            &url,
            &world.owner,
            serde_json::Value::Null,
        )
        .await
        .ok(204);
    assert!(!access(&mut world.node, renew(&signed_in)).await.allowed);

    let entries = world.panel.audit().await;
    let seen: Vec<_> = entries
        .iter()
        .filter(|entry| {
            !entry["action"]
                .as_str()
                .is_some_and(|a| a.starts_with("node."))
        })
        .map(|entry| entry["action"].as_str().expect("action"))
        .collect();
    assert_eq!(
        seen,
        [
            "member.add",
            "sftp.password",
            "files.download",
            "files.write",
            "sftp.login",
            "member.remove"
        ]
    );
    let enrolled = entries
        .iter()
        .find(|entry| entry["action"] == "node.enroll")
        .expect("enrolled");
    assert_eq!(enrolled["actor_kind"], "node");
    assert_eq!(enrolled["actor_name"], "alpha");
    let signed = entries
        .iter()
        .find(|entry| entry["action"] == "sftp.login")
        .expect("signed in");
    assert_eq!(signed["actor_kind"], "user");
    assert_eq!(signed["actor_name"], "member");
    assert_eq!(signed["ip"], ip);
    let written = serde_json::to_string(&entries).expect("JSON");
    assert!(!written.contains(&members.1) && !written.contains("$argon2"));
}
