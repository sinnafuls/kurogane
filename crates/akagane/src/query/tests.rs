use std::sync::Mutex;

use tokio::net::TcpListener;

use super::*;

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(3)
}

fn brief() -> Instant {
    Instant::now() + Duration::from_millis(300)
}

fn names(status: &GameStatus) -> Option<Vec<(&str, Option<u32>)>> {
    let players = status.players.as_ref()?;
    Some(
        players
            .players
            .iter()
            .map(|player| (player.name.as_str(), player.seconds))
            .collect(),
    )
}

#[test]
fn texts_of_a_game_are_cleaned_and_cut() {
    assert_eq!(
        text_without("§aGreen\u{202e} \n§lbold", '§').as_deref(),
        Some("Green bold")
    );
    assert_eq!(text_without("^1Red^7 x^y", '^').as_deref(), Some("Red x^y"));
    assert_eq!(text_without("§a §", '§'), None);
    assert_eq!(
        text_without(&"é".repeat(500), '§').map(|t| t.chars().count()),
        Some(100)
    );
}

#[test]
fn a_status_of_java_is_read() {
    // As a Paper server answers, shortened.
    let status = json!({
        "version": { "name": "Paper 1.21.4", "protocol": 769 },
        "players": { "max": 20, "online": 2, "sample": [
            { "name": "Steve", "id": "8667ba71-b85a-4004-af54-457a9734eed7" },
            { "name": "§7Alex", "id": "ec561538-f3fd-461d-aff5-086b22154bce" },
        ] },
        "description": { "text": "A ", "extra": [{ "text": "Minecraft" }, " Server"] },
    });
    let read = java_status(&status).expect("read");
    assert_eq!((read.online, read.max), (2, 20));
    assert_eq!(read.name.as_deref(), Some("A Minecraft Server"));
    assert_eq!(read.version.as_deref(), Some("Paper 1.21.4"));
    assert_eq!(names(&read), Some(vec![("Steve", None), ("Alex", None)]));

    let hidden = json!({ "players": { "max": 20, "online": 3 } });
    assert_eq!(java_status(&hidden).expect("read").players, None);
    let empty = json!({ "players": { "max": 20, "online": 0 } });
    assert_eq!(names(&java_status(&empty).expect("read")), Some(vec![]));
    let many = json!({ "players": { "max": 20, "online": 900, "sample": vec![json!({"name": "a"}); 900] } });
    let many = java_status(&many).expect("read");
    assert_eq!(many.players.map(|list| list.players.len()), Some(200));

    for wrong in [
        json!(null),
        json!({ "players": { "max": 20 } }),
        json!({ "players": { "max": -1, "online": 1 } }),
        json!({ "players": { "max": 20, "online": 1e30 } }),
    ] {
        assert_eq!(java_status(&wrong), None, "{wrong}");
    }
}

fn pong(said: &str) -> Vec<u8> {
    let mut pong = vec![0x1c];
    pong.extend([0; 16]);
    pong.extend(RAKNET);
    pong.extend(u16::try_from(said.len()).expect("short").to_be_bytes());
    pong.extend(said.as_bytes());
    pong
}

const BEDROCK: &str = "MCPE;Dedicated Server;800;1.21.80;3;10;13253860892328930865;Bedrock level;Survival;1;19132;19133;0;";

#[test]
fn a_pong_of_bedrock_is_read_and_a_broken_one_is_not() {
    let read = bedrock_status(&pong(BEDROCK)).expect("read");
    assert_eq!((read.online, read.max), (3, 10));
    assert_eq!(read.name.as_deref(), Some("Dedicated Server"));
    assert_eq!(read.version.as_deref(), Some("1.21.80"));
    assert_eq!(read.map.as_deref(), Some("Bedrock level"));
    assert_eq!(read.players, None);

    let whole = pong(BEDROCK);
    for length in 0..whole.len() {
        assert_eq!(bedrock_status(&whole[..length]), None, "{length}");
    }
    let mut unmarked = whole.clone();
    unmarked[20] ^= 1;
    assert_eq!(bedrock_status(&unmarked), None);
    for said in ["", "MCPE;x", "MCPE;x;1;1;many;10", ";;;;3;-1"] {
        assert_eq!(bedrock_status(&pong(said)), None, "{said}");
    }
}

/// An A2S_INFO answer after its type, as a Counter-Strike: Source server writes it.
fn info() -> Vec<u8> {
    let mut info = vec![17];
    info.extend(b"My server\0de_dust2\0cstrike\0Counter-Strike: Source\0");
    info.extend(240_u16.to_le_bytes());
    // Players, most, bots, kind, system, password, VAC.
    info.extend([2, 16, 0, b'd', b'l', 0, 1]);
    info.extend(b"9540945\0");
    info.push(0xb1);
    info.extend(27015_u16.to_le_bytes());
    info
}

/// An A2S_PLAYER answer after its type.
fn players() -> Vec<u8> {
    let mut list = vec![3];
    for (name, seconds) in [("Gordon", 61.5_f32), ("", 0.0), ("Alyx", f32::NAN)] {
        list.push(0);
        list.extend(name.as_bytes());
        list.push(0);
        list.extend(5_i32.to_le_bytes());
        list.extend(seconds.to_le_bytes());
    }
    list
}

#[test]
fn source_answers_are_read_and_broken_ones_are_not() {
    let read = source_info(&info()).expect("read");
    assert_eq!((read.online, read.max), (2, 16));
    assert_eq!(read.name.as_deref(), Some("My server"));
    assert_eq!(read.map.as_deref(), Some("de_dust2"));
    assert_eq!(read.version.as_deref(), Some("9540945"));
    let list = source_players(&players()).expect("read");
    let read = GameStatus {
        players: Some(list),
        ..GameStatus::default()
    };
    assert_eq!(
        names(&read),
        Some(vec![("Gordon", Some(61)), ("Alyx", None)])
    );

    // Cut anywhere before the end of the version, or of the list.
    for length in 0..info().len() - 3 {
        assert_eq!(source_info(&info()[..length]), None, "{length}");
    }
    for length in 0..players().len() {
        assert_eq!(source_players(&players()[..length]), None, "{length}");
    }
    assert_eq!(source_info(&[0xff; 4000]), None);
}

fn part(id: u32, total: u8, number: u8, data: &[u8]) -> Vec<u8> {
    let mut part = id.to_le_bytes().to_vec();
    part.extend([total, number]);
    part.extend(1248_u16.to_le_bytes());
    part.extend(data);
    part
}

#[test]
fn split_answers_are_put_together_within_bounds() {
    let mut parts = Parts::default();
    assert_eq!(parts.add(&part(7, 3, 2, b"c")), Some(None));
    assert_eq!(parts.add(&part(7, 3, 0, b"a")), Some(None));
    assert_eq!(parts.add(&part(7, 3, 0, b"a")), Some(None));
    assert_eq!(parts.add(&part(7, 3, 1, b"b")), Some(Some(b"abc".to_vec())));

    for wrong in [
        part(7, 0, 0, b""),
        part(7, MAX_PARTS + 1, 0, b""),
        part(7, 2, 2, b""),
        part(0x8000_0007, 2, 0, b""),
        vec![1, 2, 3],
    ] {
        assert_eq!(Parts::default().add(&wrong), None, "{wrong:?}");
    }
    let mut parts = Parts::default();
    parts.add(&part(7, 3, 0, b"a")).expect("taken");
    assert_eq!(parts.add(&part(8, 3, 1, b"b")), None);
    assert_eq!(parts.add(&part(7, 4, 1, b"b")), None);
}

/// A UDP game that answers each packet with what `answer` makes of it.
async fn udp_game(mut answer: impl FnMut(&[u8]) -> Vec<Vec<u8>> + Send + 'static) -> SocketAddr {
    let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    let at = socket.local_addr().expect("address");
    tokio::spawn(async move {
        let mut buffer = [0; 2048];
        while let Ok((length, from)) = socket.recv_from(&mut buffer).await {
            for packet in answer(&buffer[..length]) {
                socket.send_to(&packet, from).await.expect("send");
            }
        }
    });
    at
}

fn whole(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut packet = WHOLE.to_vec();
    packet.push(kind);
    packet.extend(body);
    packet
}

#[tokio::test]
async fn a_source_game_is_asked_with_its_challenge_and_answers_in_parts() {
    let at = udp_game(|request| {
        let number = [1, 2, 3, 4];
        if !request.ends_with(&number) {
            return vec![whole(b'A', &number)];
        }
        if request[4] == b'T' {
            return vec![whole(b'I', &info())];
        }
        let answer = whole(b'D', &players());
        let (first, second) = answer.split_at(9);
        [(1, second), (0, first)]
            .map(|(n, data)| [SPLIT.to_vec(), part(1, 2, n, data)].concat())
            .to_vec()
    })
    .await;
    let read = source(at, soon()).await.expect("answered");
    assert_eq!((read.online, read.max), (2, 16));
    assert_eq!(
        names(&read),
        Some(vec![("Gordon", Some(61)), ("Alyx", None)])
    );
}

#[tokio::test]
async fn a_source_game_that_names_nobody_still_counts_and_nonsense_is_refused() {
    let at = udp_game(|request| match request[4] {
        b'T' => vec![whole(b'I', &info())],
        _ => vec![],
    })
    .await;
    let read = source(at, brief()).await.expect("answered");
    assert_eq!((read.online, read.players), (2, None));

    for nonsense in [
        vec![1, 2],
        vec![0, 0, 0, 0, 0],
        whole(b'Z', b""),
        whole(b'A', &[1]),
        whole(b'I', b"short"),
    ] {
        let sent = nonsense.clone();
        let at = udp_game(move |_| vec![sent.clone()]).await;
        let refused = source(at, brief()).await.expect_err("refused");
        assert_eq!(refused, UNREADABLE, "{nonsense:?}");
    }
    // One that asks for a new challenge for ever, and one that repeats a part for ever.
    let at = udp_game(|_| vec![whole(b'A', &[1, 2, 3, 4])]).await;
    assert_eq!(source(at, brief()).await, Err(UNREADABLE.into()));
    let at = udp_game(|_| vec![[SPLIT.to_vec(), part(1, 2, 0, &[0; 8000])].concat(); 40]).await;
    assert!(source(at, brief()).await.is_err());
}

#[tokio::test]
async fn a_bedrock_game_is_pinged_and_only_it_is_heard() {
    let at = udp_game(|request| {
        assert_eq!(request[0], 0x01);
        assert_eq!(request[9..25], RAKNET);
        vec![pong(BEDROCK)]
    })
    .await;
    let read = query(GameProtocol::Bedrock, at, soon())
        .await
        .expect("answered");
    assert_eq!((read.online, read.max), (3, 10));

    // The answer comes from another port than the one asked.
    let other = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    let game = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    let at = game.local_addr().expect("address");
    tokio::spawn(async move {
        let mut buffer = [0; 64];
        let (_, from) = game.recv_from(&mut buffer).await.expect("asked");
        other.send_to(&pong(BEDROCK), from).await.expect("send");
    });
    assert_eq!(bedrock(at, brief()).await, Err(SILENT.into()));
}

/// An HTTP server that answers every request on a connection of its own with `answer`.
async fn web(
    answer: impl Fn(&str) -> String + Send + 'static,
) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
    let at = listener.local_addr().expect("address");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = vec![0; 2048];
            let length = stream.read(&mut request).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..length]);
            let path = request.split_whitespace().nth(1).unwrap_or("").to_owned();
            let _ = stream.write_all(answer(&path).as_bytes()).await;
            seen.lock().expect("paths").push(path);
        }
    });
    (at, asked)
}

fn found(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[tokio::test]
async fn a_fivem_game_is_asked_over_http() {
    let (at, asked) = web(|path| {
        found(match path {
            "/dynamic.json" => {
                r#"{"clients":2,"gametype":"freeroam","hostname":"^1My ^7city","mapname":"Los Santos","sv_maxclients":"48"}"#
            }
            "/info.json" => r#"{"server":"FXServer-master SERVER v1.0.0.7290 linux","vars":{}}"#,
            _ => r#"[{"id":1,"name":"Franklin","ping":30},{"id":2,"name":"Lamar","ping":41}]"#,
        })
    })
    .await;
    let read = fivem(at, soon()).await.expect("answered");
    assert_eq!((read.online, read.max), (2, 48));
    assert_eq!(read.name.as_deref(), Some("My city"));
    assert_eq!(read.map.as_deref(), Some("Los Santos"));
    assert_eq!(
        read.version.as_deref(),
        Some("FXServer-master SERVER v1.0.0.7290 linux")
    );
    assert_eq!(
        names(&read),
        Some(vec![("Franklin", None), ("Lamar", None)])
    );
    assert_eq!(
        *asked.lock().expect("paths"),
        ["/dynamic.json", "/info.json", "/players.json"]
    );
}

#[tokio::test]
async fn a_fivem_game_gets_no_redirect_followed_and_no_endless_answer() {
    let (at, asked) =
        web(|_| "HTTP/1.1 302 Found\r\nlocation: /elsewhere\r\ncontent-length: 0\r\n\r\n".into())
            .await;
    assert_eq!(fivem(at, soon()).await, Err(UNREADABLE.into()));
    assert_eq!(*asked.lock().expect("paths"), ["/dynamic.json"]);

    let (at, _) = web(|_| found(&" ".repeat(MAX_ANSWER + 1))).await;
    assert_eq!(fivem(at, soon()).await, Err(UNREADABLE.into()));
    let (at, _) = web(|_| found("[]")).await;
    assert_eq!(fivem(at, soon()).await, Err(UNREADABLE.into()));
}

#[tokio::test]
async fn a_java_game_that_is_silent_or_wrong_is_told_apart() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
    let at = listener.local_addr().expect("address");
    assert_eq!(java(at, brief()).await, Err(SILENT.into()));
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("the silent one");
        let (mut wrong, _) = listener.accept().await.expect("the wrong one");
        wrong
            .write_all(&[0xff, 0xff, 0xff, 0xff, 0x7f])
            .await
            .expect("sent");
        let _ = stream.read_to_end(&mut Vec::new()).await;
    });
    assert_eq!(java(at, brief()).await, Err(UNREADABLE.into()));
}

fn vote(token: &str) -> TestVote {
    TestVote {
        token: token.into(),
        username: "Steve".into(),
        service: "Test".into(),
    }
}

/// A vote listener that greets with `greeting` and says `reply` to what it gets, which it
/// passes on.
async fn votifier(
    greeting: &'static str,
    reply: &'static str,
) -> (SocketAddr, oneshot::Receiver<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
    let at = listener.local_addr().expect("address");
    let (got, received) = oneshot::channel();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        stream.write_all(greeting.as_bytes()).await.expect("greet");
        let mut head = [0; 4];
        if stream.read_exact(&mut head).await.is_err() {
            return;
        }
        let mut body = vec![0; usize::from(u16::from_be_bytes([head[2], head[3]]))];
        stream.read_exact(&mut body).await.expect("body");
        stream.write_all(reply.as_bytes()).await.expect("reply");
        let _ = got.send([head.to_vec(), body].concat());
    });
    (at, received)
}

#[tokio::test]
async fn a_vote_is_signed_with_the_token_and_the_challenge() {
    let (at, received) = votifier("VOTIFIER 2 abc123\n", "{\"status\":\"ok\"}\r\n").await;
    send_vote(at, &vote("secret")).await.expect("accepted");
    let received = received.await.expect("received");
    assert_eq!(received[..2], [0x73, 0x3a]);
    let message: Value = serde_json::from_slice(&received[4..]).expect("JSON");
    let payload = message["payload"].as_str().expect("payload");
    let mut mac = Hmac::<Sha256>::new_from_slice(b"secret").expect("key");
    mac.update(payload.as_bytes());
    let signature = STANDARD
        .decode(message["signature"].as_str().expect("signature"))
        .expect("base64");
    mac.verify_slice(&signature).expect("signed");
    let payload: Value = serde_json::from_str(payload).expect("JSON");
    assert_eq!(payload["challenge"], "abc123");
    assert_eq!(payload["username"], "Steve");
    assert_eq!(payload["serviceName"], "Test");
    assert!(payload["timestamp"].as_u64() > Some(0), "{payload}");
}

#[tokio::test]
async fn a_vote_that_is_not_accepted_says_why_without_the_token() {
    for (greeting, reply, wanted) in [
        (
            "VOTIFIER 2 x\n",
            r#"{"status":"error","cause":"CorruptedFrameException","error":"Signature is not valid (secret)"}"#,
            "The server did not accept the vote: Signature is not valid (…)",
        ),
        ("VOTIFIER 2 x\n", "nonsense", UNREADABLE),
        (
            "VOTIFIER 1.9\n",
            "",
            "This server does not speak version 2 of the Votifier protocol.",
        ),
        (
            "SSH-2.0-OpenSSH\n",
            "",
            "What listens on that port is not Votifier.",
        ),
    ] {
        let (at, _) = votifier(greeting, reply).await;
        let refused = send_vote(at, &vote("secret")).await.expect_err("refused");
        assert_eq!(refused, wanted);
    }
}
