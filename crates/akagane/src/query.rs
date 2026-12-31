//! Questions to a running game at one of the server's own ports: who plays, and a test vote of
//! NuVotifier. The daemon connects to the container's own address and nowhere else.
//!
//! Whatever runs in a container may be hostile, so every answer is read with limits of time and
//! size, and every length in it is checked.

use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit as _, Mac as _};
use kurogane_core::extensions::{MAX_QUERY_PLAYERS, game_text};
use kurogane_proto::v1::{
    GamePlayer, GamePlayers, GameProtocol, GameStatus, PortAnswer, PortRequest, TestVote,
    node_message, port_request::Ask,
};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpStream, UdpSocket},
    sync::{Semaphore, oneshot},
    time::{Instant, timeout_at},
};
use uuid::Uuid;

use crate::{node::Node, server::Message, sleep};

/// For everything that one request does.
const TIME: Duration = Duration::from_secs(3);
/// The most read from a game for one request.
const MAX_ANSWER: usize = 256 * 1024;
/// Parts of one split answer of a Source server.
const MAX_PARTS: u8 = 32;
/// The longest greeting and answer of a vote listener.
const MAX_LINE: usize = 1024;
/// Requests worked on at once.
static ASKING: Semaphore = Semaphore::const_new(16);

const SILENT: &str = "The game did not answer.";
const UNREADABLE: &str = "The game's answer could not be read.";

/// Why nothing came of a question, in words for the person.
type Failure = String;

fn silent<T>(_: T) -> Failure {
    SILENT.into()
}

fn unreadable() -> Failure {
    UNREADABLE.into()
}

/// Answers the panel, on a task of its own.
pub fn accept(node: &Arc<Node>, request: PortRequest) {
    let node = node.clone();
    let answer = |node: &Node, request_id, found: Result<Option<GameStatus>, Failure>| {
        let (status, error) = match found {
            Ok(status) => (status, String::new()),
            Err(error) => (None, error),
        };
        node.send(node_message::Message::Port(PortAnswer {
            request_id,
            error,
            status,
        }));
    };
    let Ok(permit) = ASKING.try_acquire() else {
        let busy = Err("The node is asking too many games at once. Try again.".into());
        return answer(&node, request.id, busy);
    };
    tokio::spawn(async move {
        let _permit = permit;
        let found = handle(&node, &request.server_id, request.port, request.ask).await;
        answer(&node, request.id, found);
    });
}

async fn handle(
    node: &Node,
    server_id: &str,
    port: u32,
    ask: Option<Ask>,
) -> Result<Option<GameStatus>, Failure> {
    let until = Instant::now() + TIME;
    let ask = ask.ok_or("This node does not know that question. Update it.")?;
    let protocol = match &ask {
        Ask::Query(query) => match query.protocol() {
            GameProtocol::Unspecified => {
                return Err("This node does not know that protocol. Update it.".into());
            }
            protocol => Some(protocol),
        },
        Ask::Vote(_) => None,
    };
    let udp = matches!(protocol, Some(GameProtocol::Bedrock | GameProtocol::Source));
    let server = Uuid::parse_str(server_id).map_err(|_| "There is no such server.")?;
    let (answer, found) = oneshot::channel();
    if !node.pass(server, Message::Port { port, udp, answer }) {
        return Err("The node cannot look at this server now.".into());
    }
    let container = timeout_at(until, found)
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or("The server is busy. Try again.")??;
    let ip = timeout_at(until, sleep::address(&node.engine.docker, &container))
        .await
        .ok()
        .flatten()
        .ok_or("The server has no address of its own.")?;
    // One of the spec's ports, which `spec::check` keeps below 65536.
    let port = u16::try_from(port).map_err(|_| "That is not one of the server's ports.")?;
    let at = SocketAddr::new(ip, port);
    match (ask, protocol) {
        (Ask::Vote(vote), _) => timeout_at(until, send_vote(at, &vote))
            .await
            .map_err(silent)?
            .map(|()| None),
        (_, Some(protocol)) => query(protocol, at, until).await.map(Some),
        (_, None) => Err(unreadable()),
    }
}

async fn query(
    protocol: GameProtocol,
    at: SocketAddr,
    until: Instant,
) -> Result<GameStatus, Failure> {
    match protocol {
        GameProtocol::Java => java(at, until).await,
        GameProtocol::Bedrock => bedrock(at, until).await,
        GameProtocol::Source => source(at, until).await,
        GameProtocol::Fivem => fivem(at, until).await,
        GameProtocol::Unspecified => Err(unreadable()),
    }
}

/// A text of the game, without the colour codes that begin with `mark`. None when nothing is left.
fn text_without(text: &str, mark: char) -> Option<String> {
    let mut plain = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != mark {
            plain.push(c);
        } else if let Some(code) = chars.next() {
            // `^` is a colour only before a digit; `§` takes whatever follows.
            if mark == '^' && !code.is_ascii_digit() {
                plain.push(c);
                plain.push(code);
            }
        }
    }
    let plain = game_text(plain.trim());
    (!plain.is_empty()).then_some(plain)
}

fn text(value: &Value, mark: char) -> Option<String> {
    text_without(value.as_str()?, mark)
}

/// A number, which some games write as a text.
fn number(value: &Value) -> Option<u32> {
    match value {
        Value::Number(number) => number.as_u64()?.try_into().ok(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// The names in a list of objects with `name`, as far as they are shown.
fn named(list: &[Value]) -> GamePlayers {
    let players = list
        .iter()
        .filter_map(|player| {
            Some(GamePlayer {
                name: text_without(player["name"].as_str()?, '§')?,
                seconds: None,
            })
        })
        .take(MAX_QUERY_PLAYERS)
        .collect();
    GamePlayers { players }
}

/// The words of a chat component. The JSON reader bounds how deep one goes.
fn chat(component: &Value, into: &mut String) {
    match component {
        Value::String(text) => into.push_str(text),
        Value::Array(parts) => parts.iter().for_each(|part| chat(part, into)),
        Value::Object(map) => {
            for part in [map.get("text"), map.get("extra")].into_iter().flatten() {
                chat(part, into);
            }
        }
        _ => {}
    }
}

async fn java(at: SocketAddr, until: Instant) -> Result<GameStatus, Failure> {
    let asked = timeout_at(until, sleep::server_list(at.ip(), at.port()))
        .await
        .map_err(silent)?;
    let status = asked.map_err(|error| match error.kind() {
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => unreadable(),
        _ => SILENT.into(),
    })?;
    java_status(&status).ok_or_else(unreadable)
}

fn java_status(status: &Value) -> Option<GameStatus> {
    let online = number(&status["players"]["online"])?;
    let mut name = String::new();
    chat(&status["description"], &mut name);
    let players = match status["players"]["sample"].as_array() {
        Some(sample) => Some(named(sample)),
        // Left out when nobody plays, and by servers that hide who does.
        None => (online == 0).then(GamePlayers::default),
    };
    Some(GameStatus {
        online,
        max: number(&status["players"]["max"])?,
        map: None,
        name: text_without(&name, '§'),
        version: text(&status["version"]["name"], '§'),
        players,
    })
}

/// A socket that hears only the address asked.
async fn udp(at: SocketAddr) -> io::Result<UdpSocket> {
    let any: IpAddr = match at {
        SocketAddr::V4(_) => std::net::Ipv4Addr::UNSPECIFIED.into(),
        SocketAddr::V6(_) => std::net::Ipv6Addr::UNSPECIFIED.into(),
    };
    let socket = UdpSocket::bind((any, 0)).await?;
    socket.connect(at).await?;
    Ok(socket)
}

/// The mark of RakNet's messages outside a connection.
const RAKNET: [u8; 16] = [
    0x00, 0xff, 0xff, 0x00, 0xfe, 0xfe, 0xfe, 0xfe, 0xfd, 0xfd, 0xfd, 0xfd, 0x12, 0x34, 0x56, 0x78,
];

async fn bedrock(at: SocketAddr, until: Instant) -> Result<GameStatus, Failure> {
    let asked = async {
        let socket = udp(at).await?;
        // An unconnected ping: the time, the mark and who asks.
        let mut ping = vec![0x01];
        ping.extend(1_u64.to_be_bytes());
        ping.extend(RAKNET);
        ping.extend(*b"Kurogane");
        socket.send(&ping).await?;
        let mut pong = vec![0; 4096];
        let length = socket.recv(&mut pong).await?;
        pong.truncate(length);
        io::Result::Ok(pong)
    };
    let pong = timeout_at(until, asked)
        .await
        .map_err(silent)?
        .map_err(silent)?;
    bedrock_status(&pong).ok_or_else(unreadable)
}

/// What is left of an answer.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn byte(&mut self) -> Option<u8> {
        self.array::<1>().map(|[byte]| byte)
    }

    /// A text that ends with a zero.
    fn text(&mut self) -> Option<&'a [u8]> {
        let end = self.0.iter().position(|byte| *byte == 0)?;
        let text = self.take(end)?;
        self.take(1)?;
        Some(text)
    }
}

fn bedrock_status(pong: &[u8]) -> Option<GameStatus> {
    let mut pong = Bytes(pong);
    if pong.byte()? != 0x1c {
        return None;
    }
    pong.take(16)?;
    if pong.array::<16>()? != RAKNET {
        return None;
    }
    let length = u16::from_be_bytes(pong.array()?);
    let said = String::from_utf8_lossy(pong.take(length.into())?);
    // edition;name;protocol;version;online;max;id;world;mode;...
    let fields: Vec<&str> = said.split(';').collect();
    let field = |at: usize| fields.get(at).and_then(|field| text_without(field, '§'));
    Some(GameStatus {
        online: fields.get(4)?.parse().ok()?,
        max: fields.get(5)?.parse().ok()?,
        map: field(7),
        name: field(1),
        version: field(3),
        players: None,
    })
}

/// What every Source packet that is whole begins with, and what a part of one does.
const WHOLE: [u8; 4] = [0xff; 4];
const SPLIT: [u8; 4] = [0xfe, 0xff, 0xff, 0xff];

/// The parts of one split answer.
#[derive(Default)]
struct Parts {
    id: [u8; 4],
    parts: Vec<Option<Vec<u8>>>,
}

impl Parts {
    /// Takes in one packet, without its `SPLIT`. Some when the answer is whole.
    fn add(&mut self, packet: &[u8]) -> Option<Option<Vec<u8>>> {
        let mut packet = Bytes(packet);
        let id: [u8; 4] = packet.array()?;
        let total = packet.byte()?;
        let number = usize::from(packet.byte()?);
        packet.take(2)?;
        // The high bit marks an answer packed with bzip2, which only old games send.
        if id[3] & 0x80 != 0 || !(1..=MAX_PARTS).contains(&total) || number >= usize::from(total) {
            return None;
        }
        if self.parts.is_empty() {
            self.id = id;
            self.parts.resize(total.into(), None);
        } else if self.id != id || self.parts.len() != usize::from(total) {
            return None;
        }
        self.parts[number] = Some(packet.0.to_vec());
        if self.parts.iter().any(Option::is_none) {
            return Some(None);
        }
        Some(Some(self.parts.drain(..).flatten().flatten().collect()))
    }
}

/// The next whole answer, its type first. `left` is how much may still be read.
async fn receive(socket: &UdpSocket, left: &mut usize) -> Result<Vec<u8>, Failure> {
    let mut parts = Parts::default();
    let mut buffer = vec![0; 8192];
    loop {
        let length = socket.recv(&mut buffer).await.map_err(silent)?;
        // Also counts what is sent again and again.
        *left = left.checked_sub(length.max(64)).ok_or_else(unreadable)?;
        let mut packet = Bytes(&buffer[..length]);
        let kind: [u8; 4] = packet.array().ok_or_else(unreadable)?;
        if kind == WHOLE {
            return Ok(packet.0.to_vec());
        }
        if kind != SPLIT {
            return Err(unreadable());
        }
        if let Some(whole) = parts.add(packet.0).ok_or_else(unreadable)? {
            let answer = whole.strip_prefix(&WHOLE).ok_or_else(unreadable)?;
            return Ok(answer.to_vec());
        }
    }
}

/// Sends a request, and sends it again with the number the server wants to see first.
async fn a2s(
    socket: &UdpSocket,
    request: &[u8],
    mut challenge: Option<[u8; 4]>,
    wanted: u8,
    left: &mut usize,
) -> Result<Vec<u8>, Failure> {
    // Once without the number and once with it; a second new one means it changed just now.
    for _ in 0..3 {
        let mut packet = WHOLE.to_vec();
        packet.extend(request);
        packet.extend(challenge.iter().flatten());
        socket.send(&packet).await.map_err(silent)?;
        let mut answer = receive(socket, left).await?;
        match answer.first() {
            Some(&b'A') => {
                let number = answer.get(1..5).and_then(|n| n.try_into().ok());
                challenge = Some(number.ok_or_else(unreadable)?);
            }
            Some(&kind) if kind == wanted => {
                answer.remove(0);
                return Ok(answer);
            }
            _ => return Err(unreadable()),
        }
    }
    Err(unreadable())
}

async fn source(at: SocketAddr, until: Instant) -> Result<GameStatus, Failure> {
    let mut left = MAX_ANSWER;
    let asked = async {
        let socket = udp(at).await.map_err(silent)?;
        let request = b"TSource Engine Query\0";
        let info = a2s(&socket, request, None, b'I', &mut left).await?;
        Ok::<_, Failure>((socket, source_info(&info).ok_or_else(unreadable)?))
    };
    let (socket, mut status) = timeout_at(until, asked).await.map_err(silent)??;
    // Some games do not answer this one. Then they do not name who plays.
    let players = a2s(&socket, b"U", Some(WHOLE), b'D', &mut left);
    if let Ok(Ok(players)) = timeout_at(until, players).await {
        status.players = source_players(&players);
    }
    Ok(status)
}

fn source_info(info: &[u8]) -> Option<GameStatus> {
    let mut info = Bytes(info);
    let shown = |text: &[u8]| {
        let text = game_text(String::from_utf8_lossy(text).trim());
        (!text.is_empty()).then_some(text)
    };
    info.byte()?;
    let name = info.text()?;
    let map = info.text()?;
    info.text()?;
    info.text()?;
    let app = u16::from_le_bytes(info.array()?);
    let online = info.byte()?;
    let max = info.byte()?;
    info.take(5)?;
    // The Ship says its mode, witnesses and duration here.
    if app == 2400 {
        info.take(3)?;
    }
    let version = info.text()?;
    Some(GameStatus {
        online: online.into(),
        max: max.into(),
        map: shown(map),
        name: shown(name),
        version: shown(version),
        players: None,
    })
}

/// None when the list breaks off or cannot be read.
fn source_players(list: &[u8]) -> Option<GamePlayers> {
    let mut list = Bytes(list);
    let count = list.byte()?;
    let mut players = Vec::new();
    for _ in 0..count {
        list.byte()?;
        let name = game_text(String::from_utf8_lossy(list.text()?).trim());
        list.take(4)?;
        let played = f32::from_le_bytes(list.array()?);
        // Those still connecting have no name yet.
        if !name.is_empty() && players.len() < MAX_QUERY_PLAYERS {
            let seconds = (played.is_finite() && played >= 0.0).then_some(played as u32);
            players.push(GamePlayer { name, seconds });
        }
    }
    Some(GamePlayers { players })
}

/// One JSON file of a FiveM server. Redirects are not followed.
async fn get(
    client: &reqwest::Client,
    at: SocketAddr,
    path: &str,
    left: &mut usize,
) -> Result<Value, Failure> {
    let mut response = client
        .get(format!("http://{at}{path}"))
        .send()
        .await
        .map_err(silent)?;
    if !response.status().is_success() {
        return Err(unreadable());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(silent)? {
        *left = left.checked_sub(chunk.len()).ok_or_else(unreadable)?;
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| unreadable())
}

async fn fivem(at: SocketAddr, until: Instant) -> Result<GameStatus, Failure> {
    // The client wants a provider of cryptography, though nothing here is encrypted.
    // As in `identity`, ring is the workspace's provider.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|_| "The node could not ask.")?;
    let mut left = MAX_ANSWER;
    let dynamic = timeout_at(until, get(&client, at, "/dynamic.json", &mut left))
        .await
        .map_err(silent)??;
    let mut status = fivem_status(&dynamic).ok_or_else(unreadable)?;
    // The other two only add to it.
    if let Ok(Ok(info)) = timeout_at(until, get(&client, at, "/info.json", &mut left)).await {
        status.version = text(&info["server"], '^');
    }
    if let Ok(Ok(list)) = timeout_at(until, get(&client, at, "/players.json", &mut left)).await {
        status.players = list
            .as_array()
            .filter(|list| !list.is_empty() || status.online == 0)
            .map(|list| named(list));
    }
    Ok(status)
}

fn fivem_status(dynamic: &Value) -> Option<GameStatus> {
    Some(GameStatus {
        online: number(&dynamic["clients"])?,
        max: number(&dynamic["sv_maxclients"])?,
        map: text(&dynamic["mapname"], '^'),
        name: text(&dynamic["hostname"], '^'),
        version: None,
        players: None,
    })
}

/// One line from a vote listener, or all it said before it closed.
async fn line(stream: &mut TcpStream) -> Result<String, Failure> {
    let mut line = Vec::new();
    let mut buffer = [0; 256];
    while !line.contains(&b'\n') {
        let length = stream.read(&mut buffer).await.map_err(silent)?;
        if length == 0 {
            break;
        }
        line.extend(&buffer[..length]);
        if line.len() > MAX_LINE {
            return Err(unreadable());
        }
    }
    if line.is_empty() {
        return Err("The server closed the connection without an answer.".into());
    }
    Ok(String::from_utf8_lossy(&line).trim().to_owned())
}

/// The message of version 2: the vote, and its signature with the token.
fn vote_message(vote: &TestVote, challenge: &str, now_ms: u64) -> Result<Vec<u8>, Failure> {
    let payload = json!({
        "serviceName": vote.service,
        "username": vote.username,
        "address": "127.0.0.1",
        "timestamp": now_ms,
        "challenge": challenge,
    })
    .to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(vote.token.as_bytes())
        .map_err(|_| "The token cannot be used.")?;
    mac.update(payload.as_bytes());
    let signature = STANDARD.encode(mac.finalize().into_bytes());
    let message = json!({ "payload": payload, "signature": signature }).to_string();
    let length = u16::try_from(message.len()).map_err(|_| "The vote is too long.")?;
    let mut framed = 0x733a_u16.to_be_bytes().to_vec();
    framed.extend(length.to_be_bytes());
    framed.extend(message.into_bytes());
    Ok(framed)
}

async fn send_vote(at: SocketAddr, vote: &TestVote) -> Result<(), Failure> {
    let refused = |_| "Nothing is listening on that port.".to_owned();
    let mut stream = TcpStream::connect(at).await.map_err(refused)?;
    // `VOTIFIER 2 <challenge>`
    let greeting = line(&mut stream).await?;
    let mut words = greeting.split_whitespace();
    let challenge = match (words.next(), words.next(), words.next()) {
        (Some("VOTIFIER"), Some(version), Some(challenge)) if version.starts_with('2') => challenge,
        (Some("VOTIFIER"), ..) => {
            return Err("This server does not speak version 2 of the Votifier protocol.".into());
        }
        _ => return Err("What listens on that port is not Votifier.".into()),
    };
    let message = vote_message(vote, challenge, crate::console::now_ms().max(0) as u64)?;
    stream.write_all(&message).await.map_err(silent)?;
    let answer: Value =
        serde_json::from_str(&line(&mut stream).await?).map_err(|_| unreadable())?;
    if answer["status"] == "ok" {
        return Ok(());
    }
    let why = ["error", "errorMessage", "cause"]
        .iter()
        .find_map(|key| answer[*key].as_str())
        .unwrap_or("it did not say why");
    // A server could say the token back.
    let why = game_text(&why.replace(&vote.token, "…"));
    Err(format!("The server did not accept the vote: {why}"))
}

#[cfg(test)]
mod tests;
