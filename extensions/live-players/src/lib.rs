//! Live players: how many play on a server, on which map, and who, asked from the game itself.
//!
//! A template's capabilities say how the game is asked. Where none does, someone who may change
//! the startup settings picks the protocol and the port, which are kept for the server.

#[cfg(test)]
mod tests;
#[cfg(target_arch = "wasm32")]
mod wasm;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The panel, seen from the module: one `kurogane_v1.call`.
pub trait Host {
    /// The value of `ok`, or the message of `error`.
    fn call(&mut self, request: Value) -> Result<Value, String>;
}

/// Under this key of the server's storage is what someone picked.
const KEY: &str = "query";

/// A capability of a template, and how such a game is asked.
const CAPABILITIES: [(&str, Protocol); 4] = [
    ("minecraft-java", Protocol::Java),
    ("query-bedrock", Protocol::Bedrock),
    ("query-source", Protocol::Source),
    ("query-fivem", Protocol::Fivem),
];

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Protocol {
    Java,
    Bedrock,
    Source,
    Fivem,
}

impl Protocol {
    /// The protocol of the ports it is asked at.
    fn transport(self) -> &'static str {
        match self {
            Self::Bedrock | Self::Source => "udp",
            Self::Java | Self::Fivem => "tcp",
        }
    }
}

/// How the game is asked. No port means the primary one.
#[derive(Clone, Copy, Deserialize, Serialize)]
struct Choice {
    protocol: Protocol,
    port: Option<u16>,
}

#[derive(Deserialize)]
struct Request {
    kind: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    server: Option<Server>,
    #[serde(default)]
    person: Option<Person>,
}

#[derive(Deserialize)]
struct Server {
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default)]
    ports: Vec<Port>,
}

#[derive(Deserialize, Serialize)]
struct Port {
    port: u16,
    protocol: String,
    primary: bool,
}

#[derive(Deserialize)]
struct Person {
    #[serde(default)]
    permissions: Vec<String>,
}

#[derive(Deserialize)]
struct Save {
    /// Null to stop asking.
    protocol: Option<Protocol>,
    port: Option<u16>,
}

/// Answers one request: the whole of `handle`.
pub fn answer(request: &[u8], host: &mut dyn Host) -> Vec<u8> {
    let result = serde_json::from_slice::<Request>(request)
        .map_err(|_| "The request could not be read.".into())
        .and_then(|request| run(&request, host));
    let answer = match result {
        Ok(ok) => json!({ "ok": ok }),
        Err(error) => json!({ "error": error }),
    };
    answer.to_string().into_bytes()
}

fn run(request: &Request, host: &mut dyn Host) -> Result<Value, String> {
    let server = match &request.server {
        Some(server) if request.kind == "call" => server,
        _ => return Err("Live players only answers calls about a server.".into()),
    };
    match request.method.as_str() {
        "players" => players(request, server, host),
        "setup" => setup(request, server, host),
        "save" => save(request, server, host),
        _ => Err("Live players has no such method.".into()),
    }
}

fn may(request: &Request, permission: &str) -> bool {
    request
        .person
        .as_ref()
        .is_some_and(|person| person.permissions.iter().any(|own| own == permission))
}

/// What the template says, which counts before what someone picked.
fn of_template(server: &Server) -> Option<Choice> {
    CAPABILITIES
        .iter()
        .find(|(capability, _)| server.capabilities.iter().any(|own| own == capability))
        .map(|&(_, protocol)| Choice {
            protocol,
            port: None,
        })
}

fn picked(host: &mut dyn Host) -> Result<Option<Choice>, String> {
    let value = host.call(json!({ "call": "storage.get", "scope": "server", "key": KEY }))?;
    Ok(serde_json::from_value(value).ok())
}

fn choice(server: &Server, host: &mut dyn Host) -> Result<Option<Choice>, String> {
    match of_template(server) {
        Some(choice) => Ok(Some(choice)),
        None => picked(host),
    }
}

/// `{"status": ...}`, with null when there is nothing to show this person.
fn players(request: &Request, server: &Server, host: &mut dyn Host) -> Result<Value, String> {
    let choice = if may(request, "console.read") {
        choice(server, host)?
    } else {
        None
    };
    let status = match choice {
        Some(Choice { protocol, port }) => {
            host.call(json!({ "call": "server.query", "protocol": protocol, "port": port }))?
        }
        None => Value::Null,
    };
    Ok(json!({ "status": status }))
}

/// What the page needs to say how the game is asked, and to change it.
fn setup(request: &Request, server: &Server, host: &mut dyn Host) -> Result<Value, String> {
    if !may(request, "console.read") {
        return Err("You need the permission to read the console of this server.".into());
    }
    Ok(json!({
        "choice": choice(server, host)?,
        "fixed": of_template(server).is_some(),
        "can_change": may(request, "startup.write"),
        "ports": server.ports,
    }))
}

fn save(request: &Request, server: &Server, host: &mut dyn Host) -> Result<Value, String> {
    if !may(request, "startup.write") {
        return Err(
            "You need the permission to change the startup settings of this server.".into(),
        );
    }
    let save =
        Save::deserialize(&request.input).map_err(|_| "The input could not be read.".to_owned())?;
    let choice = match save.protocol {
        Some(protocol) => {
            let own = |port: u16| {
                server
                    .ports
                    .iter()
                    .any(|own| own.port == port && own.protocol == protocol.transport())
            };
            if !save.port.is_none_or(own) {
                return Err("Choose one of the server's ports.".into());
            }
            Some(Choice {
                protocol,
                port: save.port,
            })
        }
        None => None,
    };
    host.call(json!({ "call": "storage.set", "scope": "server", "key": KEY, "value": choice }))?;
    Ok(Value::Null)
}
