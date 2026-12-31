//! Rust wipes: a page and three schedule actions.
//!
//! The module never names a file. It asks the panel for a wipe of its manifest by id, and the
//! panel checks who asks, lists the files and does the work.

#[cfg(target_arch = "wasm32")]
mod wasm;

use serde::Deserialize;
use serde_json::{Value, json};

/// The panel, seen from the module: one `kurogane_v1.call`.
pub trait Host {
    /// The value of `ok`, or the message of `error`.
    fn call(&mut self, request: Value) -> Result<Value, String>;
}

/// What a wipe needs of a person, beyond looking at its files.
const TO_WIPE: [&str; 4] = ["files.write", "backups.create", "power.stop", "power.start"];
const WIPES: [(&str, &str, &str); 3] = [
    ("map", "Map wipe", "The map and everything built on it."),
    (
        "blueprints",
        "Map and blueprint wipe",
        "The map, and the blueprints players have learned.",
    ),
    (
        "full",
        "Full wipe",
        "The map, blueprints, player records, clans and signs. Rust+ pairings stay.",
    ),
];

#[derive(Deserialize)]
struct Request {
    kind: String,
    #[serde(default)]
    action: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    server: Value,
    #[serde(default)]
    person: Option<Person>,
}

#[derive(Deserialize)]
struct Person {
    #[serde(default)]
    permissions: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Named {
    wipe: String,
    #[serde(default)]
    digest: Option<String>,
}

fn handle_request(request: &Request, host: &mut impl Host) -> Result<Value, String> {
    match request.kind.as_str() {
        "action" => host.call(json!({ "call": "wipe.run", "wipe": request.action })),
        "call" => call(request, host),
        _ => Ok(Value::Null),
    }
}

fn call(request: &Request, host: &mut impl Host) -> Result<Value, String> {
    if request.method == "list" {
        return Ok(list(request));
    }
    let wrong = || "That cannot be asked for.".to_owned();
    let named = Named::deserialize(&request.input).map_err(|_| wrong())?;
    match request.method.as_str() {
        "preview" => host.call(json!({ "call": "wipe.preview", "wipe": named.wipe })),
        // A person confirms the list they saw.
        "run" => {
            let digest = named.digest.ok_or_else(wrong)?;
            host.call(json!({ "call": "wipe.run", "wipe": named.wipe, "digest": digest }))
        }
        _ => Err(wrong()),
    }
}

/// What the page shows. The panel checks again when something is asked of it.
fn list(request: &Request) -> Value {
    let rust = request.server["capabilities"]
        .as_array()
        .is_some_and(|all| all.iter().any(|one| one == "rust"));
    let held = request.person.as_ref();
    let may_run = held.is_some_and(|person| {
        TO_WIPE
            .iter()
            .all(|needed| person.permissions.iter().any(|own| own == needed))
    });
    let wipes: Vec<Value> = WIPES
        .iter()
        .map(|(id, title, about)| json!({ "id": id, "title": title, "about": about }))
        .collect();
    json!({ "rust": rust, "can_run": may_run, "wipes": wipes })
}

/// The answer to one request, as the panel reads it.
pub fn answer(request: &[u8], host: &mut impl Host) -> Vec<u8> {
    let done = serde_json::from_slice::<Request>(request)
        .map_err(|_| "The request could not be read.".to_owned())
        .and_then(|request| handle_request(&request, host));
    match done {
        Ok(value) => json!({ "ok": value }),
        Err(error) => json!({ "error": error }),
    }
    .to_string()
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Panel(Vec<Value>);

    impl Host for Panel {
        fn call(&mut self, request: Value) -> Result<Value, String> {
            self.0.push(request);
            Ok(Value::Null)
        }
    }

    fn asked(request: Value) -> (Value, Vec<Value>) {
        let mut panel = Panel::default();
        let answer = answer(request.to_string().as_bytes(), &mut panel);
        (serde_json::from_slice(&answer).unwrap_or_default(), panel.0)
    }

    #[test]
    fn an_action_runs_its_wipe_without_a_digest() {
        let (_, calls) = asked(json!({ "kind": "action", "action": "full", "person": null }));
        assert_eq!(calls, [json!({ "call": "wipe.run", "wipe": "full" })]);
    }

    #[test]
    fn a_person_runs_only_what_they_have_seen() {
        let run = |input| asked(json!({ "kind": "call", "method": "run", "input": input }));
        let (answer, calls) = run(json!({ "wipe": "map" }));
        assert!(answer["error"].is_string() && calls.is_empty(), "{answer}");
        let (_, calls) = run(json!({ "wipe": "map", "digest": "ab" }));
        assert_eq!(
            calls,
            [json!({ "call": "wipe.run", "wipe": "map", "digest": "ab" })]
        );
        // Files are never named by a page.
        let (_, calls) = run(json!({ "wipe": "map", "digest": "ab", "paths": ["x"] }));
        assert!(calls.is_empty());
    }

    #[test]
    fn the_page_is_told_what_the_person_and_the_server_allow() {
        let of = |capabilities: &[&str], permissions: &[&str]| {
            asked(json!({
                "kind": "call", "method": "list", "input": {},
                "server": { "id": "s", "capabilities": capabilities },
                "person": { "admin": false, "permissions": permissions },
            }))
            .0["ok"]
                .clone()
        };
        let all = of(&["rust"], &TO_WIPE);
        assert_eq!(
            (&all["rust"], &all["can_run"]),
            (&json!(true), &json!(true))
        );
        let less = of(&["minecraft-java"], &TO_WIPE[1..]);
        assert_eq!(
            (&less["rust"], &less["can_run"]),
            (&json!(false), &json!(false))
        );
    }
}
