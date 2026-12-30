//! Quick commands: saved console lines and links, as chips under the console.
//!
//! Anyone who can see a server can call this module, so every method checks what the caller may do
//! before it reads a command or changes anything. A page sends a chip's id and the values for its
//! placeholders, never a line.

mod check;
#[cfg(test)]
mod tests;
#[cfg(target_arch = "wasm32")]
mod wasm;

use check::{Problem, Values};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The panel, seen from the module: one `kurogane_v1.call`.
pub trait Host {
    /// The value of `ok`, or the message of `error`.
    fn call(&mut self, request: Value) -> Result<Value, String>;
}

/// The most chips of a server, and of the whole panel. A run has 100 host calls and `list` reads
/// every chip of both, so together they have to stay well under that.
const SERVER_CHIPS: usize = 50;
const PANEL_CHIPS: usize = 40;
/// Two people who add at the same moment can pass a limit by one. This many more are still read.
const SPARE: usize = 3;
const PREFIX: &str = "chip/";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Command,
    Link,
}

/// One stored chip, under the key `chip/{id}`.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Chip {
    kind: Kind,
    label: String,
    /// The line of a command, or the address of a link, with its placeholders.
    text: String,
    #[serde(default)]
    ask: bool,
    /// For a panel-wide chip: the capability a server needs to show it. Empty for every server.
    #[serde(default)]
    capability: String,
    /// Where it stands: by this, then by id.
    #[serde(default)]
    pos: u64,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Scope {
    Server,
    Panel,
}

impl Scope {
    fn name(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Panel => "panel",
        }
    }

    fn limit(self) -> usize {
        match self {
            Self::Server => SERVER_CHIPS,
            Self::Panel => PANEL_CHIPS,
        }
    }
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
    settings: Map<String, Value>,
    #[serde(default)]
    person: Option<Person>,
}

#[derive(Default, Deserialize)]
struct Server {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    capabilities: Option<Vec<String>>,
    #[serde(default)]
    address: Option<String>,
}

impl Server {
    fn has(&self, capability: &str) -> bool {
        capability.is_empty()
            || self
                .capabilities
                .iter()
                .flatten()
                .any(|own| own == capability)
    }
}

#[derive(Deserialize)]
struct Person {
    #[serde(default)]
    admin: bool,
    #[serde(default)]
    permissions: Vec<String>,
}

#[derive(Deserialize)]
struct Target {
    scope: String,
    id: String,
    #[serde(default)]
    values: Values,
    #[serde(default)]
    up: bool,
}

#[derive(Deserialize)]
struct Save {
    scope: String,
    /// Made by the page for a new chip, so that two people who add never share a key.
    id: String,
    /// Whether the chip is new. An edit of one that was removed meanwhile does not bring it back.
    #[serde(default)]
    create: bool,
    kind: Kind,
    label: String,
    text: String,
    #[serde(default)]
    ask: bool,
    #[serde(default)]
    capability: String,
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

fn run(request: &Request, host: &mut dyn Host) -> Result<Value, Problem> {
    if request.kind != "call" {
        return Err("Quick commands only answers calls.".into());
    }
    match request.method.as_str() {
        "list" => list(request, host),
        "run" => send(request, host, input(request)?),
        "players" => players(request, host),
        "chips" => chips(request, host),
        "save" => save(request, host, input(request)?),
        "remove" => remove(request, host, input(request)?),
        "move" => shift(request, host, input(request)?),
        _ => Err("Quick commands has no such method.".into()),
    }
}

fn input<'a, T: Deserialize<'a>>(request: &'a Request) -> Result<T, Problem> {
    T::deserialize(&request.input).map_err(|_| "The input could not be read.".into())
}

/// Whether the caller may type on this server's console. Without a person, nobody may.
fn may_write(request: &Request) -> bool {
    request.server.is_some()
        && request.person.as_ref().is_some_and(|person| {
            person
                .permissions
                .iter()
                .any(|permission| permission == "console.write")
        })
}

fn need_write(request: &Request) -> Result<(), Problem> {
    may_write(request)
        .then_some(())
        .ok_or_else(|| "You need the permission to use the console of this server.".into())
}

/// The scope a method may change: a server's chips with `console.write`, the panel's for admins.
fn editable(request: &Request, scope: &str) -> Result<Scope, Problem> {
    match scope {
        "server" => need_write(request).map(|()| Scope::Server),
        "panel" => {
            if request.person.as_ref().is_some_and(|person| person.admin) {
                Ok(Scope::Panel)
            } else {
                Err("Only an admin can change the chips of the whole panel.".into())
            }
        }
        _ => Err("There is no such list of chips.".into()),
    }
}

fn key(id: &str) -> Result<String, Problem> {
    check::id(id)?;
    Ok(format!("{PREFIX}{id}"))
}

fn read(host: &mut dyn Host, scope: Scope, key: &str) -> Result<Option<Chip>, Problem> {
    let value = host.call(json!({ "call": "storage.get", "scope": scope.name(), "key": key }))?;
    // One that cannot be read is left out, so that it does not take the others with it.
    Ok(serde_json::from_value(value).ok())
}

fn write(host: &mut dyn Host, scope: Scope, key: &str, chip: Option<&Chip>) -> Result<(), Problem> {
    host.call(json!({ "call": "storage.set", "scope": scope.name(), "key": key, "value": chip }))?;
    Ok(())
}

/// The chips of a scope with their ids, in their order.
fn stored(host: &mut dyn Host, scope: Scope) -> Result<Vec<(String, Chip)>, Problem> {
    let keys =
        host.call(json!({ "call": "storage.list", "scope": scope.name(), "prefix": PREFIX }))?;
    let keys: Vec<String> =
        serde_json::from_value(keys).map_err(|_| "The list of chips could not be read.")?;
    let mut chips = Vec::new();
    for key in keys.iter().take(scope.limit() + SPARE) {
        if let (Some(id), Some(chip)) = (key.strip_prefix(PREFIX), read(host, scope, key)?) {
            chips.push((id.to_owned(), chip));
        }
    }
    chips.sort_by(|a, b| (a.1.pos, &a.0).cmp(&(b.1.pos, &b.0)));
    Ok(chips)
}

/// The starter chips of Minecraft: id, label, line.
const STARTERS: [(&str, &str, &str); 3] = [
    ("list", "Who is online", "list"),
    ("save", "Save world", "save-all"),
    ("whitelist", "Add to whitelist", "whitelist add {player}"),
];

fn starters(request: &Request) -> impl Iterator<Item = (String, Chip)> {
    let shown = request.settings.get("defaults") != Some(&Value::Bool(false))
        && request
            .server
            .as_ref()
            .is_some_and(|server| server.has("minecraft-java"));
    STARTERS
        .iter()
        .filter(move |_| shown)
        .map(|&(id, label, line)| {
            let chip = Chip {
                kind: Kind::Command,
                label: label.to_owned(),
                text: line.to_owned(),
                ask: false,
                capability: String::new(),
                pos: 0,
            };
            (id.to_owned(), chip)
        })
}

/// The row under the console: the server's chips, then the panel's, then the starters.
/// Without `console.write`, only links.
fn list(request: &Request, host: &mut dyn Host) -> Result<Value, Problem> {
    let server = request.server.as_ref().ok_or("This needs a server.")?;
    let can_send = may_write(request);
    let own = stored(host, Scope::Server)?;
    let mut panel = stored(host, Scope::Panel)?;
    panel.retain(|(_, chip)| server.has(&chip.capability));

    let chips: Vec<Value> = (own.into_iter().map(|chip| ("server", chip)))
        .chain(panel.into_iter().map(|chip| ("panel", chip)))
        .chain(starters(request).map(|chip| ("default", chip)))
        .filter(|(_, (_, chip))| can_send || chip.kind == Kind::Link)
        .map(|(scope, (id, chip))| {
            let mut shown = json!({
                "scope": scope,
                "id": id,
                "kind": chip.kind,
                "label": chip.label,
            });
            match chip.kind {
                Kind::Command => {
                    shown["ask"] = chip.ask.into();
                    shown["fields"] = check::fields(&chip.text).into();
                    shown["command"] = chip.text.into();
                }
                Kind::Link => match check::link(&chip.text, server) {
                    Ok(url) => shown["url"] = url.into(),
                    Err(problem) => shown["problem"] = problem.into(),
                },
            }
            shown
        })
        .collect();
    Ok(json!({ "chips": chips, "can_send": can_send }))
}

/// Sends the line of a command chip with its placeholders filled.
fn send(request: &Request, host: &mut dyn Host, target: Target) -> Result<Value, Problem> {
    need_write(request)?;
    let server = request.server.as_ref().ok_or("This needs a server.")?;
    let gone = "This chip was removed. Reload the page.";
    let chip = match target.scope.as_str() {
        "server" => read(host, Scope::Server, &key(&target.id)?)?,
        "panel" => {
            read(host, Scope::Panel, &key(&target.id)?)?.filter(|chip| server.has(&chip.capability))
        }
        "default" => starters(request)
            .find(|(id, _)| *id == target.id)
            .map(|(_, chip)| chip),
        _ => None,
    };
    let chip = chip.filter(|chip| chip.kind == Kind::Command).ok_or(gone)?;
    let line = check::line(&chip.text, &target.values)?;
    host.call(json!({ "call": "console.send", "line": line }))?;
    Ok(json!({ "line": line }))
}

/// The names to choose a player from, or null when they cannot be had: the page then only takes
/// typing.
fn players(request: &Request, host: &mut dyn Host) -> Result<Value, Problem> {
    need_write(request)?;
    let names = host.call(json!({ "call": "players.list" })).ok();
    Ok(json!({ "names": names }))
}

/// The chips of one list as they are stored, for editing.
fn chips(request: &Request, host: &mut dyn Host) -> Result<Value, Problem> {
    let scope = request.input["scope"].as_str().unwrap_or_default();
    let scope = editable(request, scope)?;
    let chips: Vec<Value> = stored(host, scope)?
        .into_iter()
        .map(|(id, chip)| {
            json!({
                "id": id,
                "kind": chip.kind,
                "label": chip.label,
                "text": chip.text,
                "ask": chip.ask,
                "capability": chip.capability,
            })
        })
        .collect();
    Ok(json!({ "chips": chips, "limit": scope.limit() }))
}

fn save(request: &Request, host: &mut dyn Host, save: Save) -> Result<Value, Problem> {
    let scope = editable(request, &save.scope)?;
    let key = key(&save.id)?;
    let mut chip = Chip {
        kind: save.kind,
        label: check::label(&save.label)?,
        text: match save.kind {
            Kind::Command => check::command(&save.text)?,
            Kind::Link => check::address(&save.text)?,
        },
        ask: save.kind == Kind::Command && save.ask,
        capability: match scope {
            Scope::Server => String::new(),
            Scope::Panel => check::capability(&save.capability)?,
        },
        pos: 0,
    };
    if save.create {
        let others = stored(host, scope)?;
        if others.iter().any(|(id, _)| *id == save.id) {
            return Err("This chip is already saved.".into());
        }
        if others.len() >= scope.limit() {
            return Err(format!(
                "There can be at most {} chips. Remove one first.",
                scope.limit()
            )
            .into());
        }
        // After the last. The part from the id keeps two that are added at once apart.
        let last = others.iter().map(|(_, chip)| chip.pos).max().unwrap_or(0);
        let spread = save
            .id
            .bytes()
            .fold(0u64, |sum, byte| (sum * 31 + u64::from(byte)) % 1_000_000);
        chip.pos = last.saturating_add(1 + spread);
    } else {
        chip.pos = read(host, scope, &key)?
            .ok_or("Someone removed this chip meanwhile.")?
            .pos;
    }
    write(host, scope, &key, Some(&chip))?;
    Ok(Value::Null)
}

fn remove(request: &Request, host: &mut dyn Host, target: Target) -> Result<Value, Problem> {
    let scope = editable(request, &target.scope)?;
    write(host, scope, &key(&target.id)?, None)?;
    Ok(Value::Null)
}

/// Moves a chip one place up or down. As a rule only it and the one it passes are written.
fn shift(request: &Request, host: &mut dyn Host, target: Target) -> Result<Value, Problem> {
    let scope = editable(request, &target.scope)?;
    let chips = stored(host, scope)?;
    let at = chips
        .iter()
        .position(|(id, _)| *id == target.id)
        .ok_or("Someone removed this chip meanwhile.")?;
    let other = if target.up {
        at.checked_sub(1)
    } else {
        Some(at + 1)
    };
    // Already first or last.
    let Some(other) = other.filter(|&other| other < chips.len()) else {
        return Ok(Value::Null);
    };
    let mut order: Vec<&(String, Chip)> = chips.iter().collect();
    order.swap(at, other);
    // The places stay as they are and the chips change them. Where two share one, which only
    // changes at the same moment can cause, the later ones are pushed on.
    let mut last = None;
    for ((id, chip), (_, held)) in order.into_iter().zip(&chips) {
        let pos = last.map_or(held.pos, |last: u64| held.pos.max(last + 1));
        last = Some(pos);
        if pos != chip.pos {
            let chip = Chip {
                pos,
                ..chip.clone()
            };
            write(host, scope, &key(id)?, Some(&chip))?;
        }
    }
    Ok(Value::Null)
}
