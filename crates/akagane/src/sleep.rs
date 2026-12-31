//! Sleeping when empty. While a server runs, its game is asked every half a minute how many
//! play, as a server list does. When nobody has for long enough the server is stopped, and the
//! daemon listens on the game's port in its place until someone joins.
//!
//! The server's task says what is wanted of this (`Sleeper::follow`), and decides itself
//! whether it goes to sleep and whether it wakes.

use std::{
    collections::{HashMap, VecDeque},
    io::{self, Read as _},
    net::IpAddr,
    sync::Arc,
    time::Duration,
};

use bollard::Docker;
use serde::Deserialize;
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    console::Console,
    files::{FileError, Files},
    node::Node,
    server::Message,
    sftp,
};

/// Between two questions to a running game. A shorter time to sleep is asked that often.
const PING_EVERY: u64 = 30;
/// For one whole exchange, in either direction.
const EXCHANGE: Duration = Duration::from_secs(5);
/// The longest packet read from someone who connects. A Login Start of 1.19 carries a key and
/// its signature.
const MAX_PACKET: usize = 2048;
/// The longest answer read from a game, which may carry an icon.
const MAX_ANSWER: usize = 256 * 1024;
const CONNECTIONS: usize = 64;
const PER_MINUTE: usize = 10;
/// Addresses remembered for that.
const MAX_SOURCES: usize = 4096;
const RETRY: Duration = Duration::from_secs(5);
/// The largest of the game's lists and settings that are read.
const MAX_LIST_BYTES: u64 = 1 << 20;

const ASLEEP: &str = "This server is asleep. Join it to wake it.";
const STARTING: &str = "The server was asleep and is starting now. Join again in a moment.";
const LATER: &str = "The server cannot start right now. Try again later.";
const REFUSED: &str = "You cannot wake this server.";

/// What is wanted for a server.
#[derive(Clone, PartialEq)]
pub enum Want {
    /// Watch the running game, and say when nobody has played for `after`.
    Watch {
        container: String,
        port: u16,
        after: Duration,
    },
    /// Listen in the game's place.
    Listen { ip: IpAddr, port: u16 },
}

/// What the tasks here know of their server.
#[derive(Clone)]
pub struct Context {
    pub node: Arc<Node>,
    pub server: Uuid,
    pub console: Arc<Console>,
    pub files: Files,
}

struct Task {
    want: Want,
    cancel: CancellationToken,
    handle: JoinHandle<()>,
}

/// The one task of a server, if it has one.
#[derive(Default)]
pub struct Sleeper(Option<Task>);

impl Sleeper {
    pub async fn follow(&mut self, want: Option<Want>, context: impl FnOnce() -> Context) {
        if self.0.as_ref().map(|task| &task.want) == want.as_ref() {
            return;
        }
        self.stop().await;
        let Some(want) = want else {
            return;
        };
        let cancel = CancellationToken::new();
        let (context, stop, wanted) = (context(), cancel.clone(), want.clone());
        let handle = tokio::spawn(async move {
            match wanted {
                Want::Watch {
                    container,
                    port,
                    after,
                } => {
                    let watched = watch(&context, &container, port, after);
                    tokio::select! {
                        () = stop.cancelled() => {}
                        () = watched => {}
                    }
                }
                Want::Listen { ip, port } => listen(context, ip, port, stop).await,
            }
        });
        self.0 = Some(Task {
            want,
            cancel,
            handle,
        });
    }

    /// Ends the task. After this the port is free.
    pub async fn stop(&mut self) {
        if let Some(task) = self.0.take() {
            task.cancel.cancel();
            if let Err(error) = task.handle.await {
                tracing::error!(%error, "watching over an empty server failed");
            }
        }
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.cancel.cancel();
        }
    }
}

async fn watch(context: &Context, container: &str, port: u16, after: Duration) {
    let every = after.clamp(Duration::from_secs(1), Duration::from_secs(PING_EVERY));
    let mut empty_since = None;
    loop {
        sleep(every).await;
        // At the container's own address: the published port answers also when the game
        // does not, and may not be reachable from here.
        let players = match address(&context.node.engine.docker, container).await {
            Some(ip) => timeout(EXCHANGE, players(ip, port)).await.ok(),
            None => None,
        };
        if empty_for(&mut empty_since, players) >= Some(after)
            && context.node.pass(context.server, Message::Slept)
        {
            return;
        }
    }
}

/// How long the game has been empty, after one more question to it. No answer counts as in use.
fn empty_for(since: &mut Option<Instant>, players: Option<io::Result<u64>>) -> Option<Duration> {
    if let Some(Ok(0)) = players {
        Some(since.get_or_insert_with(Instant::now).elapsed())
    } else {
        *since = None;
        None
    }
}

/// The container's own address.
pub(crate) async fn address(docker: &Docker, container: &str) -> Option<IpAddr> {
    let found = docker.inspect_container(container, None).await.ok()?;
    let networks = found.network_settings?.networks?;
    networks
        .into_values()
        .find_map(|network| network.ip_address?.parse().ok())
}

/// How many the game at `ip` says are playing, asked as a server list asks.
async fn players(ip: IpAddr, port: u16) -> io::Result<u64> {
    let json = server_list(ip, port).await?;
    json["players"]["online"].as_u64().ok_or_else(bad)
}

/// What the game at `ip` answers a server list.
pub(crate) async fn server_list(ip: IpAddr, port: u16) -> io::Result<serde_json::Value> {
    let mut stream = TcpStream::connect((ip, port)).await?;
    // The handshake: no version in particular, and then the question for the status.
    let mut hello = vec![0x00];
    put_varint(&mut hello, -1);
    put_string(&mut hello, &ip.to_string());
    hello.extend(port.to_be_bytes());
    hello.push(1);
    let mut asked = framed(&hello);
    asked.extend(framed(&[0x00]));
    stream.write_all(&asked).await?;
    let answer = packet(&mut stream, MAX_ANSWER).await?;
    let mut answer = Fields(&answer);
    if answer.varint()? != 0x00 {
        return Err(bad());
    }
    Ok(serde_json::from_slice(answer.bytes()?)?)
}

/// Those who connected lately, by address.
#[derive(Default)]
struct Rate(HashMap<IpAddr, VecDeque<Instant>>);

impl Rate {
    /// Whether one more connection from `source` is answered.
    fn allow(&mut self, source: IpAddr, now: Instant) -> bool {
        let fresh = |at: &Instant| now.duration_since(*at) < Duration::from_secs(60);
        if self.0.len() >= MAX_SOURCES && !self.0.contains_key(&source) {
            self.0.retain(|_, times| times.back().is_some_and(fresh));
            if self.0.len() >= MAX_SOURCES {
                return false;
            }
        }
        let times = self.0.entry(source).or_default();
        while times.front().is_some_and(|at| !fresh(at)) {
            times.pop_front();
        }
        if times.len() >= PER_MINUTE {
            return false;
        }
        times.push_back(now);
        true
    }
}

async fn listen(context: Context, ip: IpAddr, port: u16, cancel: CancellationToken) {
    let mut said = None;
    let listener = loop {
        match TcpListener::bind((ip, port)).await {
            Ok(listener) => break listener,
            Err(error) => {
                let problem = error.to_string();
                // Once for each reason, not every time.
                if said.as_ref() != Some(&problem) {
                    let line = format!(
                        "Cannot listen on {ip}:{port} while asleep, so joining does not wake \
                         the server yet: {problem}"
                    );
                    context.console.say(line).await;
                    said = Some(problem);
                }
            }
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            () = sleep(RETRY) => {}
        }
    };
    let mut connections = JoinSet::new();
    let mut rate = Rate::default();
    loop {
        let accepted = tokio::select! {
            () = cancel.cancelled() => break,
            accepted = listener.accept() => accepted,
        };
        while connections.try_join_next().is_some() {}
        match accepted {
            Ok((stream, peer)) => {
                let from = peer.ip().to_canonical();
                if connections.len() < CONNECTIONS && rate.allow(sftp::source(from), Instant::now())
                {
                    let context = context.clone();
                    connections.spawn(async move {
                        // One who sends nonsense or nothing is dropped.
                        let _ = timeout(EXCHANGE, serve(stream, from, &context)).await;
                    });
                }
            }
            // Out of descriptors, say.
            Err(error) => {
                tracing::warn!(%error, "could not accept a connection");
                sleep(Duration::from_secs(1)).await;
            }
        }
    }
    drop(listener);
    connections.shutdown().await;
}

fn bad() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

async fn read_varint(from: &mut (impl AsyncRead + Unpin)) -> io::Result<i32> {
    let mut value = 0_u32;
    for at in 0..5 {
        let byte = from.read_u8().await?;
        value |= u32::from(byte & 0x7f) << (7 * at);
        if byte & 0x80 == 0 {
            return Ok(value.cast_signed());
        }
    }
    Err(bad())
}

/// One packet: its length, then that much. A longer one than `max` is not read.
async fn packet(from: &mut (impl AsyncRead + Unpin), max: usize) -> io::Result<Vec<u8>> {
    let length = usize::try_from(read_varint(from).await?).map_err(|_| bad())?;
    if length == 0 || length > max {
        return Err(bad());
    }
    let mut packet = vec![0; length];
    from.read_exact(&mut packet).await?;
    Ok(packet)
}

/// What is left of a packet.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, count: usize) -> io::Result<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count).ok_or_else(bad)?;
        self.0 = rest;
        Ok(taken)
    }

    fn varint(&mut self) -> io::Result<i32> {
        let mut value = 0_u32;
        for at in 0..5 {
            let byte = self.take(1)?[0];
            value |= u32::from(byte & 0x7f) << (7 * at);
            if byte & 0x80 == 0 {
                return Ok(value.cast_signed());
            }
        }
        Err(bad())
    }

    fn bytes(&mut self) -> io::Result<&'a [u8]> {
        let length = usize::try_from(self.varint()?).map_err(|_| bad())?;
        self.take(length)
    }

    fn string(&mut self, max: usize) -> io::Result<&'a str> {
        let text = std::str::from_utf8(self.bytes()?).map_err(|_| bad())?;
        if text.chars().count() > max {
            return Err(bad());
        }
        Ok(text)
    }
}

fn put_varint(into: &mut Vec<u8>, value: i32) {
    let mut left = value.cast_unsigned();
    loop {
        let byte = (left & 0x7f) as u8;
        left >>= 7;
        into.push(if left == 0 { byte } else { byte | 0x80 });
        if left == 0 {
            return;
        }
    }
}

fn put_string(into: &mut Vec<u8>, text: &str) {
    put_varint(into, i32::try_from(text.len()).unwrap_or(0));
    into.extend(text.as_bytes());
}

fn framed(packet: &[u8]) -> Vec<u8> {
    let mut framed = Vec::with_capacity(packet.len() + 5);
    put_varint(&mut framed, i32::try_from(packet.len()).unwrap_or(0));
    framed.extend(packet);
    framed
}

/// A packet of ID 0 that holds one JSON text.
fn json_packet(json: &serde_json::Value) -> Vec<u8> {
    let mut packet = vec![0x00];
    put_string(&mut packet, &json.to_string());
    framed(&packet)
}

/// One connection to a sleeping server.
async fn serve(mut stream: TcpStream, from: IpAddr, context: &Context) -> io::Result<()> {
    let mut first = [0];
    stream.peek(&mut first).await?;
    if first[0] == 0xfe {
        return old_ping(stream, context).await;
    }
    let hello = packet(&mut stream, MAX_PACKET).await?;
    let mut hello = Fields(&hello);
    if hello.varint()? != 0x00 {
        return Err(bad());
    }
    let protocol = hello.varint()?;
    hello.string(255)?;
    hello.take(2)?;
    match hello.varint()? {
        1 => status(stream, protocol, context).await,
        // Also one that another server sent here.
        2 | 3 => login(stream, from, context).await,
        _ => Err(bad()),
    }
}

async fn status(mut stream: TcpStream, protocol: i32, context: &Context) -> io::Result<()> {
    if *packet(&mut stream, MAX_PACKET).await? != [0x00] {
        return Err(bad());
    }
    let max = max_players(&context.files).await;
    let answer = serde_json::json!({
        "version": { "name": "Asleep", "protocol": protocol },
        "players": { "max": max, "online": 0 },
        "description": { "text": ASLEEP },
    });
    stream.write_all(&json_packet(&answer)).await?;
    // Sent back as it came, to measure the delay.
    let ping = packet(&mut stream, MAX_PACKET).await?;
    if ping.len() != 9 || ping[0] != 0x01 {
        return Err(bad());
    }
    stream.write_all(&framed(&ping)).await?;
    close(stream).await
}

/// What servers before 1.7 were asked, which some lists still send.
async fn old_ping(mut stream: TcpStream, context: &Context) -> io::Result<()> {
    let mut asked = [0; 256];
    let mut length = stream.read(&mut asked).await?;
    if length == 1 {
        // The second byte may still be on its way.
        let more = timeout(Duration::from_millis(200), stream.read(&mut asked[1..])).await;
        length += more.unwrap_or(Ok(0))?;
    }
    let max = max_players(&context.files).await;
    let text = if length > 1 && asked[1] == 0x01 {
        format!("\u{a7}1\x00127\x00Asleep\x00{ASLEEP}\x000\x00{max}")
    } else {
        format!("{ASLEEP}\u{a7}0\u{a7}{max}")
    };
    let text: Vec<u16> = text.encode_utf16().collect();
    let mut answer = vec![0xff];
    answer.extend(u16::try_from(text.len()).unwrap_or(0).to_be_bytes());
    answer.extend(text.iter().flat_map(|unit| unit.to_be_bytes()));
    stream.write_all(&answer).await?;
    close(stream).await
}

async fn login(mut stream: TcpStream, from: IpAddr, context: &Context) -> io::Result<()> {
    let start = packet(&mut stream, MAX_PACKET).await?;
    let mut start = Fields(&start);
    if start.varint()? != 0x00 {
        return Err(bad());
    }
    let name = start.string(18)?.to_owned();
    let files = context.files.clone();
    let asked = name.clone();
    let allowed = valid(&name)
        && tokio::task::spawn_blocking(move || may_wake(&|path| read(&files, path), &asked, from))
            .await
            .unwrap_or(false);
    let mut waking = None;
    let text = if allowed {
        let (reply, free) = oneshot::channel();
        if context.node.pass(context.server, Message::Join(reply)) && free.await == Ok(true) {
            tracing::info!(server = %context.server, name, %from, "joining woke the server");
            waking = Some(Waking(context));
            STARTING
        } else {
            LATER
        }
    } else {
        REFUSED
    };
    let answer = serde_json::json!({ "text": text });
    stream.write_all(&json_packet(&answer)).await?;
    // Only once the answer is out: waking closes this listener and what it serves.
    let closed = close(stream).await;
    drop(waking);
    closed
}

/// Wakes the server when it is let go of, so that one who was told it starts is not let down
/// by a connection that ran out of time.
struct Waking<'a>(&'a Context);

impl Drop for Waking<'_> {
    fn drop(&mut self) {
        self.0.node.pass(self.0.server, Message::Wake);
    }
}

/// Waits briefly for the other side to close, so that what was sent is not lost with what it
/// sent and was not read.
async fn close(mut stream: TcpStream) -> io::Result<()> {
    stream.shutdown().await?;
    let mut rest = [0; 256];
    let drain = async { while matches!(stream.read(&mut rest).await, Ok(1..)) {} };
    let _ = timeout(Duration::from_secs(1), drain).await;
    Ok(())
}

/// A name a player can have, with the mark in front that a bridge to another edition puts.
fn valid(name: &str) -> bool {
    let name = name.strip_prefix(['.', '*']).unwrap_or(name);
    (1..=16).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Reads one of the server's files, as `read` does.
type Read<'a> = dyn Fn(&str) -> Result<Option<Vec<u8>>, ()> + 'a;

/// A file of the server's that is small enough to read; None when there is none.
fn read(files: &Files, path: &str) -> Result<Option<Vec<u8>>, ()> {
    let file = match files.open_read(path) {
        Ok(file) => file,
        Err(FileError::NotFound) => return Ok(None),
        Err(_) => return Err(()),
    };
    let mut content = Vec::new();
    let mut limited = file.take(MAX_LIST_BYTES + 1);
    limited.read_to_end(&mut content).map_err(|_| ())?;
    if content.len() as u64 > MAX_LIST_BYTES {
        return Err(());
    }
    Ok(Some(content))
}

/// The value of a key in `server.properties`.
fn property<'a>(properties: &'a str, key: &str) -> Option<&'a str> {
    let of_key = |line: &'a str| {
        let rest = line.trim_start().strip_prefix(key)?.trim_start();
        Some(rest.strip_prefix(['=', ':'])?.trim())
    };
    properties.lines().filter_map(of_key).next_back()
}

async fn max_players(files: &Files) -> u32 {
    let files = files.clone();
    let found = tokio::task::spawn_blocking(move || {
        let content = read(&files, "server.properties").ok()??;
        let properties = String::from_utf8_lossy(&content);
        property(&properties, "max-players")?.parse().ok()
    });
    found.await.ok().flatten().unwrap_or(20)
}

#[derive(Deserialize)]
struct Listed {
    name: Option<String>,
    ip: Option<String>,
}

/// The entries of one of the game's lists; none when there is no such file.
fn list(read: &Read, path: &str) -> Result<Vec<Listed>, ()> {
    match read(path)? {
        Some(content) => serde_json::from_slice(&content).map_err(|_| ()),
        None => Ok(Vec::new()),
    }
}

/// Whether the game's own lists let `name` at `from` wake it. One that cannot be read lets
/// nobody do so while the whitelist is on.
fn may_wake(read: &Read, name: &str, from: IpAddr) -> bool {
    // Whether it is on is not known when this cannot be read, so it counts as on and unread.
    let Ok(properties) = read("server.properties") else {
        return false;
    };
    let whitelisted = properties.is_some_and(|content| {
        let properties = String::from_utf8_lossy(&content);
        property(&properties, "white-list").is_some_and(|v| v.eq_ignore_ascii_case("true"))
    });
    let named = |entries: &[Listed]| {
        entries
            .iter()
            .filter_map(|entry| entry.name.as_deref())
            .any(|listed| listed.eq_ignore_ascii_case(name))
    };
    let banned = list(read, "banned-players.json");
    let addresses = list(read, "banned-ips.json");
    if banned.as_deref().is_ok_and(named) {
        return false;
    }
    let from_banned = |entry: &Listed| {
        let ip = entry.ip.as_deref().and_then(|ip| ip.parse::<IpAddr>().ok());
        ip.is_some_and(|ip| ip.to_canonical() == from)
    };
    if addresses
        .as_ref()
        .is_ok_and(|entries| entries.iter().any(from_banned))
    {
        return false;
    }
    !whitelisted
        || (banned.is_ok()
            && addresses.is_ok()
            && list(read, "whitelist.json").is_ok_and(|entries| named(&entries)))
}

#[cfg(test)]
mod tests;
