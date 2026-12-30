//! The console: following it over the WebSocket, and sending commands.

use std::{
    io::{BufRead, IsTerminal},
    time::Duration,
};

use anyhow::{Context, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use kurogane_core::api::{BulkAction, BulkRequest, ConsoleLine, SocketCommand, SocketMessage};
use reqwest::{
    Method, StatusCode, Upgraded,
    header::{CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE},
};
use serde::Deserialize;
use tokio::{sync::mpsc, time::Instant};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::{client::generate_key, derive_accept_key},
        protocol::{Role, frame::coding::CloseCode},
    },
};
use uuid::Uuid;

use crate::{
    api::{self, Panel},
    servers, text,
};

/// The panel pings every 15 s, so a connection this quiet is gone.
const SILENCE: Duration = Duration::from_secs(45);
/// How many recent lines the panel sends on connecting.
const RECENT: usize = 500;
/// Nothing says where the recent lines end. They come at once, so a pause this long is the end,
const PAUSE: Duration = Duration::from_secs(1);
/// and a server that never pauses is not followed past this.
const RECENT_LIMIT: Duration = Duration::from_secs(10);
const LONGEST_WAIT: Duration = Duration::from_secs(15);
/// The panel takes 5 commands a second.
const BETWEEN_COMMANDS: Duration = Duration::from_millis(220);

type Socket = WebSocketStream<Upgraded>;

/// Opens the console socket, after line `after` if given.
async fn connect(panel: &Panel, server: Uuid, after: Option<u64>) -> anyhow::Result<Socket> {
    let query = after.map_or_else(String::new, |seq| format!("?after={seq}"));
    let key = generate_key();
    let request = panel
        .request(Method::GET, &format!("servers/{server}/ws{query}"))?
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "websocket")
        .header(SEC_WEBSOCKET_VERSION, "13")
        .header(SEC_WEBSOCKET_KEY, &key);
    let response = panel.send(request).await?;
    let accepted = response.headers().get(SEC_WEBSOCKET_ACCEPT);
    if response.status() != StatusCode::SWITCHING_PROTOCOLS
        || accepted.is_none_or(|accepted| accepted != derive_accept_key(key.as_bytes()).as_str())
    {
        bail!("the panel did not open a WebSocket; a proxy in front of it may not pass them on");
    }
    let upgraded = response.upgrade().await?;
    Ok(WebSocketStream::from_raw_socket(upgraded, Role::Client, None).await)
}

/// Why a line cannot be a command, by the panel's rules.
fn unfit(line: &str) -> Option<&'static str> {
    if line.chars().count() > 1024 {
        Some("a command is at most 1024 characters")
    } else if line
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        Some("a command is one line without control characters")
    } else {
        None
    }
}

/// The lines typed or piped in. A thread of its own, which does not keep the program running.
fn typed() -> mpsc::Receiver<String> {
    let (lines, typed) = mpsc::channel(1);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if lines.blocking_send(line).is_err() {
                break;
            }
        }
    });
    typed
}

struct Output {
    json: bool,
    colour: bool,
    /// The last line printed.
    seen: Option<u64>,
    printed: usize,
    state: Option<String>,
}

impl Output {
    fn lines(&mut self, lines: Vec<ConsoleLine>) -> anyhow::Result<()> {
        for line in lines {
            // Seen before, as the contract allows.
            if self.seen.is_some_and(|seen| line.seq <= seen) {
                continue;
            }
            self.seen = Some(line.seq);
            self.printed += 1;
            if self.json {
                text::print_json(&line)?;
            } else {
                text::line(&text::console(&line.text, self.colour))?;
            }
        }
        Ok(())
    }

    fn message(&mut self, message: SocketMessage) -> anyhow::Result<()> {
        match message {
            SocketMessage::Console { lines } => self.lines(lines)?,
            SocketMessage::Skipped { count } => eprintln!("-- {count} lines skipped --"),
            SocketMessage::Error { detail, .. } => {
                eprintln!("error: {}", text::clean(&detail));
            }
            SocketMessage::State(status) => {
                let state = servers::word(&status.state);
                if self.state.as_ref().is_some_and(|before| *before != state) {
                    eprintln!("-- the server is {state} --");
                }
                self.state = Some(state);
            }
            SocketMessage::Stats(_) | SocketMessage::Job { .. } | SocketMessage::Change { .. } => {}
        }
        Ok(())
    }
}

pub async fn run(panel: &Panel, wanted: &str, follow: bool, json: bool) -> anyhow::Result<()> {
    let server = servers::find(panel, wanted).await?.id;
    let mut output = Output {
        json,
        colour: std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
        seen: None,
        printed: 0,
        state: None,
    };
    // A first connection that fails is not tried again.
    let mut socket = Some(connect(panel, server, None).await?);
    let mut commands = follow.then(typed);
    let end = Instant::now() + RECENT_LIMIT;
    let mut wait = Duration::from_secs(1);
    let mut next_command = Instant::now();
    loop {
        let mut open = match socket.take() {
            Some(open) => open,
            None => {
                tokio::time::sleep(wait).await;
                wait = LONGEST_WAIT.min(wait * 2);
                match connect(panel, server, output.seen).await {
                    Ok(open) => {
                        eprintln!("-- connected again --");
                        open
                    }
                    Err(error) if api::is_passing(&error) && (follow || Instant::now() < end) => {
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        let mut quiet = Instant::now() + SILENCE;
        // Without following, when to stop. Only lines, or their absence, move it: the panel's
        // pings and statistics go on for ever.
        let mut done = end;
        loop {
            tokio::select! {
                received = open.next() => {
                    let message = match received {
                        Some(Ok(Message::Close(frame))) => {
                            if let Some(frame) = frame.filter(|frame| frame.code == CloseCode::Policy) {
                                bail!(
                                    "the panel ended the console: {}",
                                    text::clean(&frame.reason)
                                );
                            }
                            break;
                        }
                        Some(Ok(message)) => message,
                        Some(Err(_)) | None => break,
                    };
                    wait = Duration::from_secs(1);
                    quiet = Instant::now() + SILENCE;
                    let Message::Text(message) = message else { continue };
                    // A message from a newer panel is passed over.
                    let Ok(message) = serde_json::from_str::<SocketMessage>(&message) else { continue };
                    let lines = matches!(message, SocketMessage::Console { .. });
                    let first = matches!(message, SocketMessage::State(_));
                    output.message(message)?;
                    if !follow && (lines || first) {
                        if output.printed >= RECENT {
                            return Ok(());
                        }
                        done = end.min(Instant::now() + PAUSE);
                    }
                }
                () = tokio::time::sleep_until(done), if !follow => return Ok(()),
                () = tokio::time::sleep_until(quiet) => break,
                line = async { commands.as_mut()?.recv().await }, if commands.is_some() => {
                    let Some(line) = line else {
                        // The end of the input; the console is followed on.
                        commands = None;
                        continue;
                    };
                    if line.is_empty() {
                        continue;
                    }
                    if let Some(why) = unfit(&line) {
                        eprintln!("error: not sent: {why}");
                        continue;
                    }
                    tokio::time::sleep_until(next_command).await;
                    next_command = Instant::now() + BETWEEN_COMMANDS;
                    let command = serde_json::to_string(&SocketCommand::Command { text: line })?;
                    if open.send(Message::text(command)).await.is_err() {
                        eprintln!("error: the last command was not sent");
                        break;
                    }
                }
            }
        }
        eprintln!("-- connection lost, trying again --");
    }
}

#[derive(Deserialize)]
struct BulkResult {
    ok: bool,
    problem: Option<api::Problem>,
}

/// Sends one command. The bulk endpoint says whether it arrived, which the socket does not.
pub async fn send(panel: &Panel, wanted: &str, command: String) -> anyhow::Result<()> {
    if command.is_empty() {
        bail!("there is no command to send");
    }
    if let Some(why) = unfit(&command) {
        bail!("{why}");
    }
    let server = servers::find(panel, wanted).await?;
    let request = BulkRequest {
        server_ids: vec![server.id],
        action: BulkAction::Command,
        command: Some(command),
    };
    let results: Vec<BulkResult> = panel.post("servers/bulk", &request).await?;
    let result = results
        .into_iter()
        .next()
        .context("the panel did not say what became of the command")?;
    if result.ok {
        return Ok(());
    }
    let problem = result.problem.unwrap_or_default();
    Err(anyhow!("the command was not sent: {}", problem.message()))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::SinkExt;
    use serde_json::json;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use tokio_tungstenite::tungstenite::Message;

    use super::run;
    use crate::api::Panel;

    #[tokio::test]
    async fn the_recent_lines_end_although_the_panel_goes_on_talking() {
        let id = "00000000-0000-0000-0000-000000000001";
        let server = json!({
            "id": id, "name": "s", "owner_id": id, "node": {"id": id, "name": "n"},
            "template": {"id": id, "name": "t", "symbol": "Tt", "capabilities": []},
            "image": "i", "address": "a", "domain": null,
            "limits": {"memory_bytes": 1, "cpu_percent": 1, "disk_bytes": 1},
            "status": {"state": "offline", "changed_at": "2026-01-01T00:00:00Z", "started_at": null,
                "exit_code": null, "out_of_memory": false, "problem": null, "asleep": false},
            "asleep": false, "stats": null, "suspended": false, "tags": [], "permissions": [],
            "created_at": "2026-01-01T00:00:00Z"
        })
        .to_string();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
        let url = format!("http://{}", listener.local_addr().expect("has one"));
        let panel = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accepts");
            let _ = stream.read(&mut [0; 4096]).await.expect("reads");
            let reply = format!(
                "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{server}",
                server.len()
            );
            stream.write_all(reply.as_bytes()).await.expect("writes");
            drop(stream);
            let (stream, _) = listener.accept().await.expect("accepts");
            let mut socket = tokio_tungstenite::accept_async(stream)
                .await
                .expect("a WebSocket");
            let state = r#"{"type":"state","state":"offline","changed_at":"2026-01-01T00:00:00Z",
                "started_at":null,"exit_code":null,"out_of_memory":false,"problem":null,
                "asleep":false}"#;
            let mut message = Message::text(state);
            while socket.send(message).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(100)).await;
                message = Message::Ping(Vec::new().into());
            }
        });
        let client = Panel::new(&url, "kg_test").expect("good");
        tokio::time::timeout(Duration::from_secs(5), run(&client, id, false, false))
            .await
            .expect("ends")
            .expect("succeeds");
        panel.abort();
    }
}
