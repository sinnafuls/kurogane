//! Git deploy: the page of `docs/api/git.md`.
//!
//! The module holds no key and fetches nothing. It passes what a person asked on to the panel,
//! which checks who asks and does the work.

#[cfg(target_arch = "wasm32")]
mod wasm;

use serde::Deserialize;
use serde_json::{Value, json};

/// The panel, seen from the module: one `kurogane_v1.call`.
pub trait Host {
    /// The value of `ok`, or the message of `error`.
    fn call(&mut self, request: Value) -> Result<Value, String>;
}

#[derive(Deserialize)]
struct Request {
    kind: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    person: Option<Person>,
}

#[derive(Deserialize)]
struct Person {
    #[serde(default)]
    permissions: Vec<String>,
}

/// The methods of the page, what each asks the panel, and what it takes.
const CALLS: [(&str, &str, &[&str]); 6] = [
    ("save", "git.save", &["link"]),
    ("confirm_host", "git.confirm_host", &["id", "host_key"]),
    ("new_secret", "git.new_secret", &["id"]),
    ("remove", "git.remove", &["id"]),
    ("preview", "git.preview", &["id"]),
    ("deploy", "git.deploy", &["id", "digest"]),
];

fn handle_request(request: &Request, host: &mut impl Host) -> Result<Value, String> {
    if request.kind != "call" {
        return Ok(Value::Null);
    }
    if request.method == "list" {
        let links = host.call(json!({ "call": "git.list" }))?;
        return Ok(json!({ "links": links, "can": can(request) }));
    }
    let wrong = || "That cannot be asked for.".to_owned();
    let (_, call, takes) = CALLS
        .iter()
        .find(|(method, ..)| *method == request.method)
        .ok_or_else(wrong)?;
    let input = request.input.as_object().ok_or_else(wrong)?;
    if input.len() != takes.len() {
        return Err(wrong());
    }
    let mut asked = json!({ "call": call });
    for name in *takes {
        asked[name] = input.get(*name).ok_or_else(wrong)?.clone();
    }
    host.call(asked)
}

/// What the page offers. The panel checks again when something is asked of it.
fn can(request: &Request) -> Value {
    let holds = |needed: &str| {
        request
            .person
            .as_ref()
            .is_some_and(|person| person.permissions.iter().any(|own| own == needed))
    };
    let write = holds("files.write");
    json!({
        "write": write,
        "deploy": write && holds("backups.create"),
        "restart": holds("power.restart"),
        "command": holds("console.write"),
    })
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
            Ok(json!([]))
        }
    }

    fn asked(request: Value) -> (Value, Vec<Value>) {
        let mut panel = Panel::default();
        let answer = answer(request.to_string().as_bytes(), &mut panel);
        (serde_json::from_slice(&answer).unwrap_or_default(), panel.0)
    }

    #[test]
    fn a_method_asks_its_call_with_only_what_it_takes() {
        let input = json!({ "id": "a", "digest": "b" });
        let request = json!({ "kind": "call", "method": "deploy", "input": input });
        let (_, calls) = asked(request);
        assert_eq!(
            calls,
            [json!({ "call": "git.deploy", "id": "a", "digest": "b" })]
        );
        for input in [
            json!({ "id": "a" }),
            json!({ "id": "a", "digest": "b", "call": "git.remove" }),
            json!({ "id": "a", "call": "git.remove" }),
            Value::Null,
        ] {
            let request = json!({ "kind": "call", "method": "deploy", "input": input });
            let (answer, calls) = asked(request);
            assert!(answer["error"].is_string(), "{answer}");
            assert!(calls.is_empty(), "{calls:?}");
        }
    }

    #[test]
    fn the_list_says_what_the_person_may_do() {
        let person = json!({ "permissions": ["files.read", "files.write"] });
        let request = json!({ "kind": "call", "method": "list", "person": person });
        let (answer, calls) = asked(request);
        assert_eq!(calls, [json!({ "call": "git.list" })]);
        assert_eq!(answer["ok"]["can"]["write"], true);
        assert_eq!(answer["ok"]["can"]["deploy"], false);
    }

    #[test]
    fn a_schedule_or_an_event_asks_nothing() {
        let (answer, calls) = asked(json!({ "kind": "action", "action": "deploy" }));
        assert_eq!(answer, json!({ "ok": null }));
        assert!(calls.is_empty());
    }
}
