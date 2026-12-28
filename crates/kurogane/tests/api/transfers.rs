//! File content in and out, and the `Transfer` call that carries it, from `docs/api/files.md`,
//! `docs/nodes.md` and `node.proto`.

use std::{io, net::SocketAddr, time::Duration};

use axum::{body::Body, response::Response};
use futures_util::{StreamExt, stream};
use http_body_util::BodyExt;
use kurogane_db::PgPool;
use kurogane_proto::v1::{Chunk, FileOutcome, chunk, open_transfer};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{Instant, timeout},
};
use tonic::{Status, Streaming};

use crate::{filenode::*, fleet::*, socket, support::*, surface::assert_security_headers};

/// Bytes that do not repeat in any size a transfer is cut into.
fn bytes(length: usize) -> Vec<u8> {
    (0..length).map(|n| (n % 251) as u8).collect()
}

fn header<'a>(reply: &'a Reply, name: &str) -> &'a str {
    let values: Vec<_> = reply.headers.get_all(name).iter().collect();
    assert_eq!(values.len(), 1, "one {name} header: {:?}", reply.headers);
    values[0].to_str().expect("an ASCII header")
}

fn strong_etag(reply: &Reply) -> String {
    let etag = header(reply, "etag").to_owned();
    assert!(
        etag.len() > 2 && etag.starts_with('"') && etag.ends_with('"'),
        "not a strong ETag: {etag}"
    );
    etag
}

fn percent_decode(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        out.push(if byte == b'%' {
            let hex = [rest.next().expect("hex"), rest.next().expect("hex")];
            u8::from_str_radix(std::str::from_utf8(&hex).expect("hex"), 16).expect("hex")
        } else {
            byte
        });
    }
    out
}

/// The body as far as it came, and whether it ended well.
async fn drain(response: Response) -> (Vec<u8>, bool) {
    let mut body = response.into_body();
    let mut read = Vec::new();
    loop {
        match timeout(SOON, body.frame()).await.expect("more body") {
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    read.extend_from_slice(&data);
                }
            }
            Some(Err(_)) => return (read, false),
            None => return (read, true),
        }
    }
}

async fn open_download(world: &World, user: &User, path: &str) -> Response {
    let call = Call::get(&world.content(path)).session(&user.token);
    timeout(SOON, world.fleet.panel.open(call))
        .await
        .expect("an answer")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_download_is_the_files_bytes_as_a_sandboxed_attachment(pool: PgPool) {
    let world = World::new(&pool).await;
    let data = bytes(3 * 1024 * 1024 + 7);
    world.node.put("world/region/r.0.0.mca", data.clone());

    let reply = world.download("//world/region//r.0.0.mca").await;

    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_eq!(reply.body.len(), data.len());
    assert!(reply.body == data, "other bytes");
    assert_eq!(header(&reply, "content-type"), "application/octet-stream");
    assert_eq!(header(&reply, "content-length"), data.len().to_string());
    let disposition = header(&reply, "content-disposition");
    assert!(disposition.starts_with("attachment"), "{disposition}");
    assert!(disposition.contains("r.0.0.mca"), "{disposition}");
    assert!(!disposition.contains("region"), "{disposition}");
    assert_security_headers("download", &reply);
    let policy = header(&reply, "content-security-policy");
    assert!(
        policy
            .split(';')
            .any(|directive| directive.trim() == "sandbox"),
        "no bare sandbox in {policy}"
    );
    strong_etag(&reply);

    let transfers = world.node.transfers();
    assert_eq!(transfers.len(), 1, "{transfers:?}");
    assert_eq!(transfers[0].server_id, world.server.to_string());
    assert_eq!(transfers[0].path, "world/region/r.0.0.mca");
    assert!(
        matches!(
            transfers[0].direction,
            Some(open_transfer::Direction::Download(_))
        ),
        "{transfers:?}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_etag_follows_the_files_version(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.put("a", "one");
    world.node.put("empty", "");

    let empty = world.download("/empty").await;
    assert_eq!(empty.status, 200, "{empty:?}");
    assert_eq!(header(&empty, "content-length"), "0");
    assert!(empty.body.is_empty());

    let first = strong_etag(&world.download("/a").await);
    assert_eq!(strong_etag(&world.download("/a").await), first);
    world.node.put("a", "two");
    assert_ne!(strong_etag(&world.download("/a").await), first);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_hostile_file_name_stays_inside_the_content_disposition(pool: PgPool) {
    let world = World::new(&pool).await;

    for name in [
        "a\"; filename=\"evil.exe",
        "a\r\nx-evil: 1",
        "back\\slash;semi",
        "ünïcode 鉄.txt",
        "<script>.html",
    ] {
        world.node.put(name, "x");
        let reply = world.download(&format!("/{name}")).await;
        assert_eq!(reply.status, 200, "{name:?}: {reply:?}");
        assert!(reply.headers.get("x-evil").is_none(), "{:?}", reply.headers);
        assert_eq!(header(&reply, "content-type"), "application/octet-stream");
        let disposition = header(&reply, "content-disposition");
        assert!(disposition.starts_with("attachment"), "{disposition}");
        if !name.is_ascii() {
            let encoded = disposition
                .split(';')
                .find_map(|part| part.trim().strip_prefix("filename*=UTF-8''"))
                .unwrap_or_else(|| panic!("no filename* in {disposition}"));
            assert_eq!(percent_decode(encoded), name.as_bytes(), "{disposition}");
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn control_and_direction_characters_in_a_download_name_become_underscores(pool: PgPool) {
    let world = World::new(&pool).await;
    let replaced = ('\u{202a}'..='\u{202e}')
        .chain('\u{2066}'..='\u{2069}')
        .chain([
            '\u{061c}', '\u{200e}', '\u{200f}', '\t', '\n', '\u{7f}', '\u{85}',
        ]);

    for character in replaced {
        let name = format!("evil{character}gpj.exe");
        world.node.put(&name, "x");
        let reply = world.download(&format!("/{}", name)).await;
        assert_eq!(reply.status, 200, "{name:?}: {reply:?}");
        let disposition = header(&reply, "content-disposition");
        let parts: Vec<_> = disposition.split(';').map(str::trim).collect();
        assert!(
            parts.contains(&"filename=\"evil_gpj.exe\""),
            "{name:?}: {disposition}"
        );
        assert!(
            parts.contains(&"filename*=UTF-8''evil_gpj.exe"),
            "{name:?}: {disposition}"
        );
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_download_the_node_refuses_is_a_problem(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.put("a", "x");

    assert_problem(&world.download("/missing").await, 404, "not_found");
    for (outcome, status, code) in [
        (FileOutcome::NotFound, 404, "not_found"),
        (FileOutcome::WrongKind, 409, "conflict"),
        (FileOutcome::UnknownServer, 409, "conflict"),
        (FileOutcome::Failed, 503, "unavailable"),
    ] {
        world
            .node
            .script(|script| script.down = Down::Refuse(outcome));
        let reply = world.download("/a").await;
        assert_eq!(reply.status.as_u16(), status, "{outcome:?}: {reply:?}");
        assert_problem(&reply, status, code);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_that_opens_no_transfer_within_ten_seconds_is_offline(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.put("a", "x");
    world.node.script(|script| {
        script.down = Down::Ignore;
        script.up = Up::Ignore;
    });
    let start = std::time::Instant::now();

    let (down, up) = timeout(Duration::from_secs(30), async {
        tokio::join!(world.download("/a"), world.put("/b", b"x"))
    })
    .await
    .expect("both answered");

    assert_problem(&down, 503, "node_offline");
    assert_problem(&up, 503, "node_offline");
    let waited = start.elapsed().as_secs();
    assert!((9..=13).contains(&waited), "answered after {waited} s");
}

/// A download over a real connection: the status, the announced length, and how many bytes of
/// the body came before the panel closed the connection.
async fn broken_download(world: &World, address: SocketAddr, within: Duration) -> (u16, u64, u64) {
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {address}\r\nCookie: {COOKIE}={}\r\n\r\n",
        world.content("/a"),
        world.owner.token
    );
    let mut stream = TcpStream::connect(address).await.expect("connect");
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut received = Vec::new();
    let deadline = Instant::now() + within;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = tokio::time::timeout_at(deadline, stream.read(&mut buffer))
            .await
            .expect("the connection was left open");
        match read {
            Ok(0) | Err(_) => break,
            Ok(read) => received.extend_from_slice(&buffer[..read]),
        }
        // A body that is all there would leave the connection open.
        assert!(received.len() < 2 * 1024 * 1024, "more than was asked for");
    }
    let end = received
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response headers");
    let head = String::from_utf8_lossy(&received[..end]).to_ascii_lowercase();
    let status = head.split(' ').nth(1).and_then(|s| s.parse().ok());
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse().ok())
        .expect("Content-Length");
    (
        status.expect("a status"),
        length,
        (received.len() - end - 4) as u64,
    )
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_download_that_cannot_be_finished_breaks_off(pool: PgPool) {
    let world = World::new(&pool).await;
    let web = socket::listen(&world.fleet).await;
    world.node.put("a", bytes(1_000_000));

    for (what, down) in [
        ("the stream closes", Down::CutAfter(400_000)),
        ("the node fails", Down::FailAfter(400_000)),
        ("fewer bytes than announced", Down::Declare(1_500_000)),
    ] {
        world.node.script(|script| script.down = down);
        let (status, length, read) = broken_download(&world, web.address, SOON).await;
        assert_eq!(status, 200, "{what}");
        assert!(read < length, "{what}: looks complete, {read} of {length}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_download_on_which_the_node_falls_silent_breaks_off(pool: PgPool) {
    let world = World::new(&pool).await;
    let web = socket::listen(&world.fleet).await;
    world.node.put("a", bytes(1_000_000));
    world
        .node
        .script(|script| script.down = Down::StallAfter(400_000));
    let start = std::time::Instant::now();

    let (status, length, read) =
        broken_download(&world, web.address, Duration::from_secs(80)).await;

    assert_eq!(status, 200);
    assert!(read < length, "{read} of {length}");
    let waited = start.elapsed().as_secs();
    assert!((55..=70).contains(&waited), "broke off after {waited} s");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upload_reaches_the_node_in_pieces_and_answers_with_the_new_etag(pool: PgPool) {
    let world = World::new(&pool).await;
    let data = bytes(3 * 1024 * 1024 + 7);

    let reply = world.put("//new/dir//file.bin", &data).await;

    assert_eq!(reply.status, 204, "{reply:?}");
    assert!(reply.body.is_empty(), "{reply:?}");
    let etag = strong_etag(&reply);
    let upload = world.node.uploaded().await;
    assert_eq!(upload.path, "new/dir/file.bin");
    assert_eq!(upload.data.len(), data.len());
    assert!(upload.data == data, "other bytes");
    assert!(
        upload.largest_chunk <= 256 * 1024,
        "{}",
        upload.largest_chunk
    );
    assert_eq!(upload.end, Some(FileOutcome::Ok.into()));
    match &world.node.transfers()[0].direction {
        Some(open_transfer::Direction::Upload(upload)) => {
            assert!(!upload.create_only);
            assert_eq!(upload.expected_version, None);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        strong_etag(&world.download("/new/dir/file.bin").await),
        etag
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upload_takes_raw_bytes_of_any_kind_and_size(pool: PgPool) {
    let world = World::new(&pool).await;
    // More than the limit on any JSON body.
    let large = bytes(32 * 1024 * 1024);

    let reply = world.put("/large", &large).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    let reply = world.put("/empty", b"").await;
    assert_eq!(reply.status, 204, "{reply:?}");

    assert!(world.node.file("large").expect("large").data == large);
    assert!(world.node.file("empty").expect("empty").data.is_empty());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_length_the_browser_names_is_told_to_the_node(pool: PgPool) {
    let world = World::new(&pool).await;
    let call = world.upload("/a").header("content-length", "3").body("abc");

    let reply = world.fleet.panel.send(call).await;

    assert_eq!(reply.status, 204, "{reply:?}");
    match &world.node.transfers()[0].direction {
        Some(open_transfer::Direction::Upload(upload)) => assert_eq!(upload.size_bytes, Some(3)),
        other => panic!("{other:?}"),
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn preconditions_are_passed_to_the_node(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.put("a", "old");
    let version = world.node.file("a").expect("a").version;
    let etag = strong_etag(&world.download("/a").await);

    let call = world.upload("/a").header("if-match", &etag).body("new");
    let reply = world.fleet.panel.send(call).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    let call = world.upload("/b").header("if-none-match", "*").body("new");
    let reply = world.fleet.panel.send(call).await;
    assert_eq!(reply.status, 204, "{reply:?}");

    let sent: Vec<_> = world
        .node
        .transfers()
        .into_iter()
        .filter_map(|open| match open.direction {
            Some(open_transfer::Direction::Upload(upload)) => {
                Some((open.path, upload.create_only, upload.expected_version))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        sent,
        [
            ("a".to_owned(), false, Some(version)),
            ("b".to_owned(), true, None)
        ]
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn any_other_precondition_is_a_bad_request(pool: PgPool) {
    let world = World::new(&pool).await;

    for (name, value) in [
        ("if-match", "*"),
        ("if-match", "v1"),
        ("if-match", "W/\"v1\""),
        ("if-match", "\"a\", \"b\""),
        ("if-match", ""),
        ("if-none-match", "\"v1\""),
        ("if-none-match", ""),
    ] {
        let call = world.upload("/a").header(name, value).body("x");
        let reply = world.fleet.panel.send(call).await;
        assert_eq!(reply.status, 400, "{name}: {value}: {reply:?}");
        assert_problem(&reply, 400, "bad_request");
    }
    assert_eq!(world.node.asked(), 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upload_the_node_refuses_is_a_problem_and_changes_nothing(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.put("a", "old");

    for (outcome, status, code) in [
        (FileOutcome::NotFound, 404, "not_found"),
        (FileOutcome::Exists, 409, "file_exists"),
        (FileOutcome::Changed, 409, "file_changed"),
        (FileOutcome::WrongKind, 409, "conflict"),
        (FileOutcome::Busy, 409, "conflict"),
        (FileOutcome::UnknownServer, 409, "conflict"),
        (FileOutcome::Failed, 503, "unavailable"),
        (FileOutcome::DiskFull, 507, "disk_full"),
    ] {
        for up in [Up::RefuseAtStart(outcome), Up::RefuseAtEnd(outcome)] {
            world.node.script(|script| script.up = up);
            let reply = world.put("/a", &bytes(1_000_000)).await;
            assert_eq!(reply.status.as_u16(), status, "{outcome:?}: {reply:?}");
            assert_problem(&reply, status, code);
        }
    }
    assert_eq!(world.node.file("a").expect("a").data, b"old");
}

/// A body that sends `first` and then does what `then` does.
fn partial(first: &[u8], then: Option<io::Error>) -> Body {
    let first = stream::iter([Ok::<_, io::Error>(first.to_vec())]);
    match then {
        Some(error) => Body::from_stream(first.chain(stream::iter([Err(error)]))),
        None => Body::from_stream(first.chain(stream::pending())),
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_early_refusal_does_not_wait_for_the_rest_of_the_body(pool: PgPool) {
    let world = World::new(&pool).await;
    world
        .node
        .script(|script| script.up = Up::RefuseAtStart(FileOutcome::DiskFull));
    let call = world.upload("/a").stream(partial(b"some", None));

    let reply = timeout(SOON, world.fleet.panel.send(call))
        .await
        .expect("an answer");

    assert_problem(&reply, 507, "disk_full");
}

/// The node was not told that the file is complete, and still has what it had.
async fn assert_cut_off(world: &World) {
    let upload = world.node.uploaded().await;
    assert_ne!(upload.end, Some(FileOutcome::Ok.into()), "called complete");
    assert_eq!(world.node.file("a").expect("a").data, b"old");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upload_whose_body_fails_is_never_called_complete(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.put("a", "old");
    let error = io::Error::new(io::ErrorKind::ConnectionReset, "gone");
    let call = world
        .upload("/a")
        .stream(partial(b"half of it", Some(error)));

    let reply = timeout(SOON, world.fleet.panel.send(call))
        .await
        .expect("an answer");

    assert!(!reply.status.is_success(), "{reply:?}");
    assert_cut_off(&world).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upload_whose_connection_drops_is_never_called_complete(pool: PgPool) {
    let world = World::new(&pool).await;
    let web = socket::listen(&world.fleet).await;
    world.node.put("a", "old");
    let request = format!(
        "PUT {} HTTP/1.1\r\nHost: {}\r\nOrigin: {ORIGIN}\r\nCookie: {COOKIE}={}\r\n\
         Content-Type: application/octet-stream\r\nContent-Length: 1000000\r\n\r\nhalf of it",
        world.content("/a"),
        web.address,
        world.owner.token
    );
    let mut stream = TcpStream::connect(web.address).await.expect("connect");
    stream.write_all(request.as_bytes()).await.expect("write");
    world
        .node
        .until("the first bytes", |seen| {
            seen.uploads
                .iter()
                .any(|u| !u.data.is_empty())
                .then_some(())
        })
        .await;

    drop(stream);

    assert_cut_off(&world).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upload_of_which_nothing_comes_for_thirty_seconds_is_408(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.put("a", "old");
    let call = world.upload("/a").stream(partial(b"half of it", None));
    let start = std::time::Instant::now();

    let reply = timeout(Duration::from_secs(50), world.fleet.panel.send(call))
        .await
        .expect("an answer");

    assert_eq!(reply.status, 408, "{reply:?}");
    assert_eq!(reply.media_type(), "application/problem+json");
    let waited = start.elapsed().as_secs();
    assert!((29..=35).contains(&waited), "answered after {waited} s");
    assert_cut_off(&world).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upload_on_which_the_node_is_silent_for_a_minute_is_offline(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.script(|script| script.up = Up::Stall);
    let start = std::time::Instant::now();

    let reply = timeout(Duration::from_secs(80), world.put("/a", b"x"))
        .await
        .expect("an answer");

    assert_problem(&reply, 503, "node_offline");
    let waited = start.elapsed().as_secs();
    assert!((59..=68).contains(&waited), "answered after {waited} s");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upload_the_node_never_confirms_is_not_a_success(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.script(|script| script.up = Up::Cut);

    let reply = timeout(SOON, world.put("/a", b"x"))
        .await
        .expect("an answer");

    // The contract does not say whether this is the node failing or being gone.
    assert_eq!(reply.status, 503, "{reply:?}");
}

/// Opens `count` downloads as `user` that stay open until the node is released.
async fn hold(world: &World, user: &User, count: usize) -> Vec<Response> {
    let mut held = Vec::new();
    for n in 0..count {
        let response = open_download(world, user, "/a").await;
        assert_eq!(response.status(), 200, "download {n}");
        held.push(response);
    }
    held
}

/// Lets every held download finish.
async fn finish(world: &World, held: Vec<Response>) {
    for _ in &held {
        world.node.release();
    }
    for response in held {
        let (read, whole) = drain(response).await;
        assert!(whole && read == b"data", "{read:?}");
    }
}

async fn status_of_one_more(world: &World, user: &User) -> u16 {
    let response = open_download(world, user, "/a").await;
    let status = response.status().as_u16();
    if status == 200 {
        world.node.release();
        drain(response).await;
    }
    status
}

/// Freeing a place may take a moment.
async fn accepted_again(world: &World, user: &User) {
    let deadline = Instant::now() + SOON;
    while status_of_one_more(world, user).await != 200 {
        assert!(Instant::now() < deadline, "the place was never freed");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn one_person_has_eight_transfers_open_at_once(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.put("a", "data");
    world.node.script(|script| script.down = Down::GateAfter(0));

    let held = hold(&world, &world.owner, 8).await;

    let ninth = world.download("/a").await;
    assert_problem(&ninth, 429, "rate_limited");
    assert_problem(&world.put("/b", b"x").await, 429, "rate_limited");
    // Someone else is not held up.
    let other = open_download(&world, &world.fleet.admin, "/a").await;
    assert_eq!(other.status(), 200);

    let mut held = held;
    held.push(other);
    finish(&world, held).await;
    accepted_again(&world, &world.owner).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn uploads_count_as_transfers(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.put("a", "data");
    let uploads: Vec<_> = (0..8)
        .map(|n| {
            let call = world
                .upload(&format!("/u{n}"))
                .stream(partial(b"some", None));
            let panel = world.fleet.panel.clone();
            tokio::spawn(async move { panel.send(call).await })
        })
        .collect();
    world
        .node
        .until("eight uploads", |seen| {
            (seen.uploads.len() == 8).then_some(())
        })
        .await;

    assert_problem(&world.download("/a").await, 429, "rate_limited");

    // Abandoned transfers give their places back.
    for upload in uploads {
        upload.abort();
    }
    accepted_again(&world, &world.owner).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn failed_and_abandoned_downloads_free_their_places(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.put("a", "data");

    for down in [Down::Refuse(FileOutcome::Failed), Down::CutAfter(1)] {
        world.node.script(|script| script.down = down);
        for _ in 0..10 {
            let response = open_download(&world, &world.owner, "/a").await;
            assert_ne!(response.status(), 429);
            drain(response).await;
        }
    }
    world.node.script(|script| script.down = Down::GateAfter(0));
    drop(hold(&world, &world.owner, 8).await);
    for _ in 0..8 {
        world.node.release();
    }
    accepted_again(&world, &world.owner).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn one_node_has_thirty_two_transfers_open_at_once(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.put("a", "data");
    world.node.script(|script| script.down = Down::GateAfter(0));
    let mut users = vec![world.owner.clone(), world.fleet.admin.clone()];
    for name in ["m1", "m2", "m3"] {
        let user = world.fleet.user(name).await;
        world
            .fleet
            .share(world.server, &user, &["files.read"])
            .await;
        users.push(user);
    }
    let fifth = users.pop().expect("a fifth");

    let mut held = Vec::new();
    for user in &users {
        held.extend(hold(&world, user, 8).await);
    }

    assert_problem(
        &timeout(SOON, async {
            let call = Call::get(&world.content("/a")).session(&fifth.token);
            world.fleet.panel.send(call).await
        })
        .await
        .expect("an answer"),
        429,
        "rate_limited",
    );
    finish(&world, held).await;
    accepted_again(&world, &fifth).await;
}

/// The panel gave this `Transfer` call nothing: it failed, or ended without a word.
async fn assert_no_transfer(
    result: Result<(tokio::sync::mpsc::Sender<Chunk>, Streaming<Chunk>), Status>,
) {
    let Ok((sender, mut inbound)) = result else {
        return;
    };
    // Bytes a download would take, had the call been accepted.
    let _ = sender
        .send(Chunk {
            chunk: Some(chunk::Chunk::Data(b"forged".to_vec())),
        })
        .await;
    match timeout(Duration::from_secs(5), inbound.message()).await {
        Ok(Err(_) | Ok(None)) => {}
        other => panic!("the call was accepted: {other:?}"),
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_transfer_id_is_good_once_and_only_for_the_node_that_was_asked(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.put("a", "data");
    world.node.script(|script| script.down = Down::Ignore);
    let intruder = FileNode::join(&world.fleet, world.port, "intruder").await;
    let (target, own) = (&world.node.target, &world.node.credentials);

    let answer = world.download("/a");
    let node = async {
        let id = world
            .node
            .until("a transfer", |seen| {
                Some(seen.transfers.first()?.id.clone())
            })
            .await;
        assert!(uuid::Uuid::parse_str(&id).is_ok(), "{id}");
        assert_no_transfer(transfer(target, &intruder.credentials, &id).await).await;
        assert_no_transfer(transfer(target, own, &uuid::Uuid::now_v7().to_string()).await).await;
        assert_no_transfer(transfer(target, own, "not an id").await).await;

        // The one that was asked can still do it.
        let (sender, mut inbound) = transfer(target, own, &id).await.expect("accepted");
        for chunk in [
            chunk::Chunk::File(kurogane_proto::v1::FileVersion {
                version: "v1".to_owned(),
                size_bytes: 4,
            }),
            chunk::Chunk::Data(b"data".to_vec()),
            chunk::Chunk::End(kurogane_proto::v1::TransferEnd {
                outcome: FileOutcome::Ok.into(),
                ..Default::default()
            }),
        ] {
            sender
                .send(Chunk { chunk: Some(chunk) })
                .await
                .expect("the panel listens");
        }
        drop(sender);
        assert_no_transfer(transfer(target, own, &id).await).await;
        while let Ok(Some(_)) = inbound.message().await {}
    };
    let (reply, ()) = tokio::join!(answer, node);

    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(&reply.body[..], b"data");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_transfer_that_comes_too_late_is_refused(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.script(|script| script.up = Up::Ignore);

    let reply = world.put("/a", b"secret bytes").await;
    assert_problem(&reply, 503, "node_offline");

    let id = world.node.transfers()[0].id.clone();
    assert_no_transfer(transfer(&world.node.target, &world.node.credentials, &id).await).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upload_of_json_is_stored_as_it_came(pool: PgPool) {
    let world = World::new(&pool).await;
    let body = json!([{ "name": "op" }]);
    let call = world
        .upload("/ops.json")
        .without("content-type")
        .json(&body);

    let reply = world.fleet.panel.send(call).await;

    // Bodies are raw bytes, never JSON: whatever the type says, it is the file.
    assert_eq!(reply.status, 204, "{reply:?}");
    let stored = world.node.file("ops.json").expect("stored").data;
    assert_eq!(stored, body.to_string().as_bytes());
}
