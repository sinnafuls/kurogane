//! The calls that ask something of the game at one of a server's own ports, which its node does.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use kurogane_core::{
    ErrorCode, Permission,
    account::ActivityArea,
    api::ServerState,
    extensions::{Grant, MAX_QUERY_PLAYERS, QueryProtocol, game_text},
};
use kurogane_db::{
    audit::{self, Actor, Note},
    servers::{self, ServerRow},
};
use kurogane_proto::v1::{self, port_request::Ask};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    Who,
    host::{Host, forbidden, on_node, refused},
};
use crate::{AppState, Problem, api::servers as server_api, hub::CommandError};

/// How long what a game answered is given again.
const KEPT: Duration = Duration::from_secs(5);
const MAX_TOKEN: usize = 512;
/// The most of a node's text about what went wrong.
const MAX_ERROR: usize = 300;

/// A server, one of its ports and the protocol asked there.
type Question = (Uuid, u16, QueryProtocol);

/// What games answered of late.
#[derive(Default)]
pub(crate) struct Answers(Mutex<HashMap<Question, (Instant, v1::PortAnswer)>>);

impl Answers {
    fn get(&self, key: Question) -> Option<v1::PortAnswer> {
        let kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (at, answer) = kept.get(&key)?;
        (at.elapsed() < KEPT).then(|| answer.clone())
    }

    fn keep(&self, key: Question, answer: v1::PortAnswer) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|_, (at, _)| at.elapsed() < KEPT);
        kept.insert(key, (Instant::now(), answer));
    }
}

fn invalid(message: &str) -> Problem {
    refused(ErrorCode::ValidationFailed, message)
}

/// Sends the question to the server's node, and says why when there is no answer.
async fn ask(
    state: AppState,
    server_id: Uuid,
    port: u16,
    ask: Ask,
) -> Result<v1::PortAnswer, Problem> {
    state
        .hub
        .port(server_id, port, ask)
        .await
        .map_err(|error| match error {
            CommandError::NotConnected => refused(
                ErrorCode::NodeOffline,
                "The server's node is not connected.",
            ),
            CommandError::TooMany => refused(
                ErrorCode::Conflict,
                "The node is asking too many games at once. Try again.",
            ),
            _ => refused(
                ErrorCode::Conflict,
                "The node did not answer. A node that runs an older Akagane cannot do this yet: \
                 update the node.",
            ),
        })
}

fn node_error(error: &str) -> Problem {
    let error: String = error
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_ERROR)
        .collect();
    refused(ErrorCode::Conflict, &error)
}

/// The answer as the module reads it. The node has cleaned it; it is not taken on trust.
fn status(answer: &v1::PortAnswer) -> Result<Value, Problem> {
    if !answer.error.is_empty() {
        return Err(node_error(&answer.error));
    }
    let status = answer
        .status
        .as_ref()
        .ok_or_else(|| node_error("The game's answer could not be read."))?;
    let text = |text: &Option<String>| text.as_deref().map(game_text);
    let players = status.players.as_ref().map(|list| {
        list.players
            .iter()
            .take(MAX_QUERY_PLAYERS)
            .map(|player| json!({ "name": game_text(&player.name), "seconds": player.seconds }))
            .collect::<Vec<_>>()
    });
    Ok(json!({
        "online": status.online,
        "max": status.max,
        "map": text(&status.map),
        "name": text(&status.name),
        "version": text(&status.version),
        "players": players,
    }))
}

impl Host {
    /// The server of the call, when whoever acts has `permission` on it.
    async fn asked_server(&self, permission: Permission) -> Result<(ServerRow, Actor), Problem> {
        let id = self.server()?;
        match &self.who {
            Who::Person { caller, actor } => {
                let (row, _) = server_api::load_for(&self.state, caller, id, permission).await?;
                Ok((row, actor.clone()))
            }
            Who::Schedule { .. } => Ok((self.unattended(id).await?, Actor::system())),
            Who::Nobody => Err(forbidden("Nobody is acting in an event.")),
        }
    }

    /// The port, when it is one of the server's own of this protocol and the server runs.
    async fn own_port(&self, row: &ServerRow, port: u32, udp: bool) -> Result<u16, Problem> {
        let own = servers::bindings(&self.state.db, row.id)
            .await?
            .iter()
            .any(|binding| u32::try_from(binding.port) == Ok(port) && binding.udp == udp);
        let port = u16::try_from(port).ok().filter(|_| own).ok_or_else(|| {
            invalid(if udp {
                "That is not a UDP port of this server."
            } else {
                "That is not a TCP port of this server."
            })
        })?;
        match server_api::status_of(&self.state, row).state {
            ServerState::Running => Ok(port),
            ServerState::Unknown => Err(refused(
                ErrorCode::NodeOffline,
                "The server's node is not connected.",
            )),
            _ => Err(refused(ErrorCode::Conflict, "The server is not running.")),
        }
    }

    pub(super) async fn query(
        &mut self,
        protocol: QueryProtocol,
        port: Option<u32>,
    ) -> Result<Value, Problem> {
        self.need(Grant::ServerQuery)?;
        let (row, _) = self.asked_server(Permission::ConsoleRead).await?;
        let port = port.unwrap_or_else(|| row.port.into());
        let port = self.own_port(&row, port, protocol.udp()).await?;
        let key = (row.id, port, protocol);
        let answers = &self.state.extensions.answers;
        if let Some(known) = answers.get(key) {
            return status(&known);
        }
        let wire = match protocol {
            QueryProtocol::Java => v1::GameProtocol::Java,
            QueryProtocol::Bedrock => v1::GameProtocol::Bedrock,
            QueryProtocol::Source => v1::GameProtocol::Source,
            QueryProtocol::Fivem => v1::GameProtocol::Fivem,
        };
        let query = Ask::Query(v1::GameQuery {
            protocol: wire.into(),
        });
        let state = self.state.clone();
        let answer = on_node(&mut self.waited, ask(state, row.id, port, query)).await?;
        self.state.extensions.answers.keep(key, answer.clone());
        status(&answer)
    }

    pub(super) async fn vote(
        &mut self,
        port: u32,
        token: String,
        username: String,
        service: String,
    ) -> Result<Value, Problem> {
        self.need(Grant::ServerVotifier)?;
        let (row, actor) = self.asked_server(Permission::ConsoleWrite).await?;
        if token.is_empty() || token.len() > MAX_TOKEN {
            return Err(invalid("Enter the token from NuVotifier's settings."));
        }
        let name = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if username.is_empty() || username.len() > 16 || !username.chars().all(name) {
            return Err(invalid(
                "A player name has 1 to 16 letters, digits and underscores.",
            ));
        }
        if service.is_empty()
            || service.chars().count() > 64
            || service.chars().any(char::is_control)
        {
            return Err(invalid("A service has 1 to 64 characters."));
        }
        let port = self.own_port(&row, port, false).await?;
        // A vote may give a reward, so it is recorded before it is sent. Never the token.
        let area = Some(ActivityArea::Console);
        let note = Note::server(&actor, "votifier.test", area, row.id, &row.name)
            .with("port", port)
            .with("player", username.as_str())
            .with("service", service.as_str())
            .with("extension", self.extension.as_str());
        audit::add(&self.state.db, &note).await?;
        let vote = Ask::Vote(v1::TestVote {
            token,
            username,
            service,
        });
        let state = self.state.clone();
        let answer = on_node(&mut self.waited, ask(state, row.id, port, vote)).await?;
        if answer.error.is_empty() {
            Ok(Value::Null)
        } else {
            Err(node_error(&answer.error))
        }
    }
}
