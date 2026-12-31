//! Announcements: banners that an admin writes for everyone, or for those with servers on a node or
//! of a template.
//!
//! Its only page is the admin's, and the panel refuses a change that does not come from an admin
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

/// The form, as the page sends it. Times are RFC 3339, made from the admin's local time.
#[derive(Deserialize)]
struct Banner {
    /// Missing for a new one.
    #[serde(default)]
    id: Option<String>,
    audience: Value,
    kind: String,
    title: String,
    text: String,
    from: String,
    until: String,
    #[serde(default)]
    notify: bool,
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
        return Err("Announcements are for admins, on their own page.".into());
    }
    match request.method.as_str() {
        "load" => Ok(json!({
            "choices": host.call(json!({ "call": "banner.choices" }))?,
            "banners": host.call(json!({ "call": "banner.list" }))?,
        })),
        "save" => save(input(request)?, host),
        "remove" => {
            let id = request.input["id"].as_str().ok_or("Which one?")?;
            host.call(json!({ "call": "banner.remove", "id": id }))
        }
        _ => Err("Announcements has no such method.".into()),
    }
}

fn input<'a, T: Deserialize<'a>>(request: &'a Request) -> Result<T, String> {
    T::deserialize(&request.input).map_err(|_| "The input could not be read.".into())
}

/// What is wrong with the form, by field.
fn errors(banner: &Banner) -> Map<String, Value> {
    let mut errors = Map::new();
    let mut wrong = |field: &str, why: &str| errors.insert(field.into(), why.into());
    let title = banner.title.trim();
    if title.is_empty() {
        wrong("title", "Write a title.");
    } else if title.chars().count() > TITLE_CHARS || title.contains(char::is_control) {
        wrong("title", "A title is one line of at most 100 characters.");
    }
    // A line break counts as one character, as the panel counts it.
    if banner.text.replace("\r\n", "\n").chars().count() > TEXT_CHARS {
        wrong("text", "A text has at most 1000 characters.");
    }
    if banner.from.is_empty() {
        wrong("from", "Say when it starts.");
    }
    if banner.until.is_empty() {
        wrong("until", "Say when it ends.");
    }
    errors
}

fn save(banner: Banner, host: &mut dyn Host) -> Result<Value, String> {
    let errors = errors(&banner);
    if !errors.is_empty() {
        return Ok(json!({ "errors": errors }));
    }
    let mut call = json!({
        "call": "banner.set",
        "audience": banner.audience,
        "kind": banner.kind,
        "title": banner.title.trim(),
        "text": banner.text.trim(),
        "from": banner.from,
        "until": banner.until,
        "notify": banner.notify,
    });
    if let Some(id) = banner.id {
        call["id"] = id.into();
    }
    Ok(json!({ "id": host.call(call)? }))
}
