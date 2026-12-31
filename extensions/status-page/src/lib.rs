//! Status page: where an admin sets up the public page at `/status`.
//!
//! Its only page is the admin's, and the panel refuses these calls unless an admin makes them
//! without a server. What is wrong with a field comes back under `errors`, by the field's name.

#[cfg(test)]
mod tests;
#[cfg(target_arch = "wasm32")]
mod wasm;

use serde::Deserialize;
use serde_json::{Map, Value, json};

/// The panel, seen from the module: one `kurogane_v1.call`.
pub trait Host {
    /// The value of `ok`, or the message of `error`.
    fn call(&mut self, request: Value) -> Result<Value, String>;
}

/// The panel's limits.
const TITLE_CHARS: usize = 100;
const TEXT_CHARS: usize = 1000;
const LABEL_CHARS: usize = 64;
const UPDATE_CHARS: usize = 2000;

#[derive(Deserialize)]
struct Request {
    kind: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    server: Option<Value>,
    #[serde(default)]
    person: Option<Person>,
}

#[derive(Deserialize)]
struct Person {
    #[serde(default)]
    admin: bool,
}

#[derive(Deserialize)]
struct Settings {
    on: bool,
    title: String,
    text: String,
    show_maintenance: bool,
    indexed: bool,
}

#[derive(Deserialize)]
struct Chosen {
    id: String,
    label: String,
}

#[derive(Deserialize)]
struct Choice {
    servers: Vec<Chosen>,
}

#[derive(Deserialize)]
struct Incident {
    /// Missing for a new one.
    #[serde(default)]
    id: Option<String>,
    title: String,
    state: String,
    text: String,
}

/// Answers one request: the whole of `handle`.
pub fn answer(request: &[u8], host: &mut dyn Host) -> Vec<u8> {
    let result = serde_json::from_slice::<Request>(request)
        .map_err(|_| "The request could not be read.".to_owned())
        .and_then(|request| run(&request, host));
    let answer = match result {
        Ok(ok) => json!({ "ok": ok }),
        Err(error) => json!({ "error": error }),
    };
    answer.to_string().into_bytes()
}

fn run(request: &Request, host: &mut dyn Host) -> Result<Value, String> {
    let admin = request.person.as_ref().is_some_and(|person| person.admin);
    if request.kind != "call" || !admin || request.server.is_some() {
        return Err("The status page is set up by admins, on its own page.".into());
    }
    match request.method.as_str() {
        "load" => host.call(json!({ "call": "status.get" })),
        "save" => save(input(request)?, host),
        "search" => {
            let search = request.input["search"].as_str().unwrap_or_default();
            host.call(json!({ "call": "status.servers", "search": search }))
        }
        "servers" => servers(input(request)?, host),
        "incident" => incident(input(request)?, host),
        "remove_incident" => {
            let id = request.input["id"].as_str().ok_or("Which one?")?;
            host.call(json!({ "call": "status.remove_incident", "id": id }))
        }
        _ => Err("The status page has no such method.".into()),
    }
}

fn input<'a, T: Deserialize<'a>>(request: &'a Request) -> Result<T, String> {
    T::deserialize(&request.input).map_err(|_| "The input could not be read.".into())
}

/// What is wrong with a line of text, if anything.
fn line(value: &str, most: usize, what: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        Some(format!("Write {what}."))
    } else if value.chars().count() > most || value.contains(char::is_control) {
        Some(format!("Use one line of at most {most} characters."))
    } else {
        None
    }
}

/// A line break counts as one character, as the panel counts it.
fn length(text: &str) -> usize {
    text.replace("\r\n", "\n").chars().count()
}

fn save(settings: Settings, host: &mut dyn Host) -> Result<Value, String> {
    let mut errors = Map::new();
    if let Some(wrong) = line(&settings.title, TITLE_CHARS, "a title") {
        errors.insert("title".into(), wrong.into());
    }
    if length(&settings.text) > TEXT_CHARS {
        errors.insert("text".into(), "A text has at most 1000 characters.".into());
    }
    if !errors.is_empty() {
        return Ok(json!({ "errors": errors }));
    }
    host.call(json!({
        "call": "status.set",
        "on": settings.on,
        "title": settings.title.trim(),
        "text": settings.text.trim(),
        "show_maintenance": settings.show_maintenance,
        "indexed": settings.indexed,
    }))?;
    Ok(json!({}))
}

/// Errors are by the server's ID.
fn servers(choice: Choice, host: &mut dyn Host) -> Result<Value, String> {
    let mut errors = Map::new();
    let mut taken: Vec<String> = Vec::new();
    for server in &choice.servers {
        let label = server.label.trim().to_lowercase();
        let wrong = line(&server.label, LABEL_CHARS, "what the public sees").or_else(|| {
            taken
                .contains(&label)
                .then(|| "Another server has this label.".to_owned())
        });
        if let Some(wrong) = wrong {
            errors.insert(server.id.clone(), wrong.into());
        }
        taken.push(label);
    }
    if !errors.is_empty() {
        return Ok(json!({ "errors": errors }));
    }
    let servers: Vec<Value> = choice
        .servers
        .iter()
        .map(|server| json!({ "id": server.id, "label": server.label.trim() }))
        .collect();
    host.call(json!({ "call": "status.set_servers", "servers": servers }))?;
    Ok(json!({}))
}

fn incident(incident: Incident, host: &mut dyn Host) -> Result<Value, String> {
    let mut errors = Map::new();
    if let Some(wrong) = line(&incident.title, TITLE_CHARS, "a title") {
        errors.insert("title".into(), wrong.into());
    }
    if incident.text.trim().is_empty() {
        errors.insert("text".into(), "Write what happened.".into());
    } else if length(&incident.text) > UPDATE_CHARS {
        errors.insert(
            "text".into(),
            "An update has at most 2000 characters.".into(),
        );
    }
    if !errors.is_empty() {
        return Ok(json!({ "errors": errors }));
    }
    let mut call = json!({
        "call": "status.incident",
        "title": incident.title.trim(),
        "state": incident.state,
        "text": incident.text.trim(),
    });
    if let Some(id) = incident.id {
        call["id"] = id.into();
    }
    Ok(json!({ "id": host.call(call)? }))
}
