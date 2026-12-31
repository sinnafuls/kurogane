//! Console doctor: recognises errors in the console and offers the fix.
//!
//! What is recognised is `rules.json`. Its phrases are those of `extension.json`, which the
//! panel looks for. Anyone who can see a server can call this module, so every method checks
//! what the caller may do, and nothing is changed but by a call of a person.

#[cfg(test)]
mod tests;
#[cfg(target_arch = "wasm32")]
mod wasm;

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The panel, seen from the module: one `kurogane_v1.call`.
pub trait Host {
    /// The value of `ok`, or the message of `error`.
    fn call(&mut self, request: Value) -> Result<Value, String>;
}

type Problem = Cow<'static, str>;

/// A finding goes once the server has been running this long since, without the phrase. The
/// panel tells of a phrase at most once in this time.
const STAYED: i64 = 60;
const PREFIX: &str = "finding/";

#[derive(Deserialize)]
struct Rule {
    id: String,
    /// The capability a server needs for the rule. None for every server.
    capability: Option<String>,
    title: String,
    /// `{java}` stands for the Java version that the line named.
    explanation: String,
    fix: Fix,
    phrases: Vec<Phrase>,
}

#[derive(Deserialize)]
struct Phrase {
    /// What the line begins with, as in `extension.json`.
    begins: String,
    /// What it also has to have further on.
    #[serde(default)]
    contains: Option<String>,
    /// Who writes the line, as in `extension.json`: the game server, or the node.
    #[serde(default)]
    source: Source,
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Source {
    #[default]
    Server,
    Daemon,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Fix {
    /// Another image. With `newer`, the Java is too new and the version is the most it may be,
    /// else the least it has to be.
    Java {
        #[serde(default)]
        newer: bool,
        /// For a line that does not say.
        #[serde(default)]
        at_most: Option<u32>,
    },
    /// A page of the server in the panel.
    Open {
        page: String,
        label: String,
    },
    None,
}

fn rules() -> Result<Vec<Rule>, Problem> {
    serde_json::from_str(include_str!("../rules.json")).map_err(|_| "The rules are broken.".into())
}

/// What is stored under `finding/{rule}` of a server.
#[derive(Deserialize, Serialize)]
struct Finding {
    at: String,
    #[serde(default)]
    java: Option<u32>,
    /// Since when the server has been running again.
    #[serde(default)]
    running: Option<String>,
}

#[derive(Deserialize)]
struct Request {
    kind: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    event: String,
    #[serde(default)]
    data: Value,
    #[serde(default)]
    server: Option<Server>,
    #[serde(default)]
    person: Option<Person>,
    #[serde(default)]
    now: String,
}

#[derive(Default, Deserialize)]
struct Server {
    #[serde(default)]
    id: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    capabilities: Vec<String>,
}

#[derive(Deserialize)]
struct Person {
    #[serde(default)]
    permissions: Vec<String>,
}

impl Request {
    /// Whether the caller has `permission` on the server. Without a person, nobody has.
    fn may(&self, permission: &str) -> bool {
        self.server.is_some()
            && self
                .person
                .as_ref()
                .is_some_and(|person| person.permissions.iter().any(|own| own == permission))
    }

    fn need(&self, permission: &str) -> Result<(), Problem> {
        self.may(permission)
            .then_some(())
            .ok_or_else(|| "You are not allowed to do this.".into())
    }

    fn server(&self) -> Result<&Server, Problem> {
        self.server
            .as_ref()
            .ok_or_else(|| "This needs a server.".into())
    }
}

/// Seconds since a fixed day, of an RFC 3339 time in UTC.
fn seconds(time: &str) -> Option<i64> {
    let part = |from: usize, to: usize| time.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (part(0, 4)?, part(5, 7)?, part(8, 10)?);
    // Days from the civil date, counting years from March.
    let year = if month <= 2 { year - 1 } else { year };
    let month = (month + 9) % 12;
    let days = year * 365 + year / 4 - year / 100 + year / 400 + (month * 153 + 2) / 5 + day - 1;
    Some(days * 86_400 + part(11, 13)? * 3600 + part(14, 16)? * 60 + part(17, 19)?)
}

fn stayed(finding: &Finding, now: &str) -> bool {
    finding
        .running
        .as_deref()
        .and_then(seconds)
        .zip(seconds(now))
        .is_some_and(|(since, now)| now - since >= STAYED)
}

/// Whether a line of chat could begin like this: a name on Steam has up to 32 characters of
/// any kind, and is printed as `name: what was said`.
fn a_name_could_print(begins: &str) -> bool {
    begins.len() <= 32 || begins.find(": ").is_some_and(|at| at <= 32)
}

/// The number that follows `before` in `line`.
fn number(line: &str, before: &str) -> Option<u32> {
    let rest = &line[line.find(before)? + before.len()..];
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// The Java version that a line asks for. A class file version is the Java version plus 44.
fn java_of(line: &str, newer: bool) -> Option<u32> {
    if newer {
        return number(line, "Only up to Java ");
    }
    number(line, "class file version ")
        .or_else(|| number(line, "Unsupported major.minor version "))
        .and_then(|class| class.checked_sub(44))
        .or_else(|| number(line, "requires running the server with Java "))
        .filter(|java| (5..100).contains(java))
}

fn get(host: &mut dyn Host, rule: &str) -> Result<Option<Finding>, Problem> {
    let key = format!("{PREFIX}{rule}");
    let value = host.call(json!({ "call": "storage.get", "scope": "server", "key": key }))?;
    Ok(serde_json::from_value(value).ok())
}

fn set(host: &mut dyn Host, rule: &str, finding: Option<&Finding>) -> Result<(), Problem> {
    let key = format!("{PREFIX}{rule}");
    host.call(json!({ "call": "storage.set", "scope": "server", "key": key, "value": finding }))?;
    Ok(())
}

/// The findings of the server, in the order of the rules.
fn stored<'a>(host: &mut dyn Host, rules: &'a [Rule]) -> Result<Vec<(&'a Rule, Finding)>, Problem> {
    let keys = host.call(json!({ "call": "storage.list", "scope": "server", "prefix": PREFIX }))?;
    let keys: Vec<String> =
        serde_json::from_value(keys).map_err(|_| "The findings could not be read.")?;
    let mut found = Vec::new();
    for rule in rules {
        if keys
            .iter()
            .any(|key| key.strip_prefix(PREFIX) == Some(&rule.id))
            && let Some(finding) = get(host, &rule.id)?
        {
            found.push((rule, finding));
        }
    }
    Ok(found)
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
    let rules = rules()?;
    match (request.kind.as_str(), request.method.as_str()) {
        ("event", _) if request.event == "console.phrase" => told(request, host, &rules),
        ("event", _) if request.event == "server.state" => changed(request, host, &rules),
        ("call", "findings") => findings(request, host, &rules),
        ("call", "switch") => switch(request, host, &rules),
        ("call", "restart") => restart(request, host),
        ("call", "dismiss") => dismiss(request, host, &rules),
        _ => Err("Console doctor has no such method.".into()),
    }
}

/// Stores what a line says is wrong.
fn told(request: &Request, host: &mut dyn Host, rules: &[Rule]) -> Result<Value, Problem> {
    let server = request.server()?;
    let text = |name: &str| request.data[name].as_str().unwrap_or_default();
    let line = text("line");
    let found = text("phrase").rsplit_once('.').and_then(|(id, n)| {
        let rule = rules.iter().find(|rule| rule.id == id)?;
        Some((rule, rule.phrases.get(n.parse::<usize>().ok()?)?))
    });
    let Some((rule, phrase)) = found else {
        return Ok(Value::Null);
    };
    // Nobody chats before a server is running, and a name in Minecraft is too short and plain.
    // What the node writes begins with nobody's name.
    let faked = phrase.source == Source::Server
        && a_name_could_print(&phrase.begins)
        && server.state == "running"
        && !server.capabilities.iter().any(|c| c == "minecraft-java");
    let fits = !faked
        && rule
            .capability
            .as_ref()
            .is_none_or(|wanted| server.capabilities.contains(wanted))
        && line.starts_with(&phrase.begins)
        && phrase
            .contains
            .as_ref()
            .is_none_or(|more| line.contains(more.as_str()));
    let java = match rule.fix {
        Fix::Java { newer, at_most } => {
            let Some(java) = at_most.or_else(|| java_of(line, newer)) else {
                return Ok(Value::Null);
            };
            Some(java)
        }
        _ => None,
    };
    if fits {
        let finding = Finding {
            at: request.now.clone(),
            java,
            running: None,
        };
        set(host, &rule.id, Some(&finding))?;
    }
    Ok(Value::Null)
}

/// A finding goes when the server next reaches `running` and stays there.
fn changed(request: &Request, host: &mut dyn Host, rules: &[Rule]) -> Result<Value, Problem> {
    let running = request.data["to"] == "running";
    for (rule, mut finding) in stored(host, rules)? {
        if stayed(&finding, &request.now) {
            set(host, &rule.id, None)?;
        } else if running || finding.running.is_some() {
            finding.running = running.then(|| request.now.clone());
            set(host, &rule.id, Some(&finding))?;
        }
    }
    Ok(Value::Null)
}

/// An image that the template offers.
#[derive(Deserialize)]
struct Image {
    label: String,
    image: String,
    #[serde(default)]
    current: bool,
}

impl Image {
    /// From a label such as `Java 21`, or a tag such as `yolks:java_21`.
    fn java(&self) -> Option<u32> {
        let image = self.image.to_ascii_lowercase();
        number(&self.label, "Java ")
            .or_else(|| number(&image, ":java_"))
            .or_else(|| number(&image, ":java"))
    }
}

/// The offered image nearest to `java`: the oldest that is new enough, or with `newer` the
/// newest that is old enough.
fn image_for(host: &mut dyn Host, java: u32, newer: bool) -> Result<Option<Image>, Problem> {
    let images = host.call(json!({ "call": "image.list" }))?;
    let images: Vec<Image> =
        serde_json::from_value(images).map_err(|_| "The images could not be read.")?;
    let fitting = images.into_iter().filter_map(|image| {
        let own = image.java()?;
        let fits = if newer { own <= java } else { own >= java };
        fits.then_some((own, image))
    });
    let best = if newer {
        fitting.max_by_key(|(own, _)| *own)
    } else {
        fitting.min_by_key(|(own, _)| *own)
    };
    Ok(best.map(|(_, image)| image))
}

/// The permission and the action that start the server anew.
fn power_of(server: &Server) -> (&'static str, &'static str) {
    match server.state.as_str() {
        "running" | "starting" => ("power.restart", "restart"),
        _ => ("power.start", "start"),
    }
}

fn shown(
    request: &Request,
    host: &mut dyn Host,
    rule: &Rule,
    finding: &Finding,
) -> Result<Value, Problem> {
    let server = request.server()?;
    let java = finding
        .java
        .map(|java| java.to_string())
        .unwrap_or_default();
    let mut shown = json!({
        "id": rule.id,
        "title": rule.title,
        "text": rule.explanation.replace("{java}", &java),
    });
    match &rule.fix {
        Fix::Open { page, label } => {
            shown["open"] =
                json!({ "label": label, "url": format!("/servers/{}/{page}", server.id) });
        }
        Fix::None => {}
        Fix::Java { newer, .. } => {
            let Some(java) = finding.java.filter(|_| request.may("startup.write")) else {
                return Ok(shown);
            };
            // Without the right to read the startup settings, there is no button.
            match image_for(host, java, *newer) {
                Ok(Some(image)) if image.current => {
                    let (permission, action) = power_of(server);
                    shown["note"] =
                        format!("{} is set. It is used from the next start.", image.label).into();
                    if request.may(permission) {
                        let label = if action == "start" {
                            "Start now"
                        } else {
                            "Restart now"
                        };
                        shown["power"] = label.into();
                    }
                }
                Ok(Some(image)) => shown["switch"] = format!("Switch to {}", image.label).into(),
                Ok(None) => {
                    shown["note"] = "This server's template offers no image with that Java.".into();
                }
                Err(_) => {}
            }
        }
    }
    Ok(shown)
}

/// Only those who may read the console are told what it said.
fn findings(request: &Request, host: &mut dyn Host, rules: &[Rule]) -> Result<Value, Problem> {
    if !request.may("console.read") {
        return Ok(json!({ "findings": [], "can_dismiss": false }));
    }
    let server = request.server()?;
    let mut found = Vec::new();
    for (rule, finding) in stored(host, rules)? {
        if server.state == "running" && stayed(&finding, &request.now) {
            set(host, &rule.id, None)?;
            continue;
        }
        found.push(shown(request, host, rule, &finding)?);
    }
    Ok(json!({ "findings": found, "can_dismiss": may_dismiss(request) }))
}

#[derive(Deserialize)]
struct Target {
    id: String,
}

fn target<'a>(request: &Request, rules: &'a [Rule]) -> Result<&'a Rule, Problem> {
    let target = Target::deserialize(&request.input).map_err(|_| "The input could not be read.")?;
    rules
        .iter()
        .find(|rule| rule.id == target.id)
        .ok_or_else(|| "There is no such finding.".into())
}

fn switch(request: &Request, host: &mut dyn Host, rules: &[Rule]) -> Result<Value, Problem> {
    request.need("console.read")?;
    request.need("startup.write")?;
    let rule = target(request, rules)?;
    let Fix::Java { newer, .. } = rule.fix else {
        return Err("There is nothing to switch for this.".into());
    };
    let java = get(host, &rule.id)?
        .and_then(|finding| finding.java)
        .ok_or("This finding is gone.")?;
    let image = image_for(host, java, newer)?
        .ok_or("This server's template offers no image with that Java.")?;
    host.call(json!({ "call": "image.set", "image": image.image }))?;
    Ok(json!({ "label": image.label }))
}

fn restart(request: &Request, host: &mut dyn Host) -> Result<Value, Problem> {
    let (permission, action) = power_of(request.server()?);
    request.need("console.read")?;
    request.need(permission)?;
    host.call(json!({ "call": "power", "action": action }))?;
    Ok(Value::Null)
}

/// Dismissing hides it from everyone, so it takes more than reading.
fn may_dismiss(request: &Request) -> bool {
    request.may("console.read") && (request.may("console.write") || request.may("startup.write"))
}

fn dismiss(request: &Request, host: &mut dyn Host, rules: &[Rule]) -> Result<Value, Problem> {
    if !may_dismiss(request) {
        return Err("You are not allowed to do this.".into());
    }
    set(host, &target(request, rules)?.id, None)?;
    Ok(Value::Null)
}
