//! Votifier tester: sends a test vote to a server's NuVotifier and says what came of it.

#[cfg(test)]
mod tests;
#[cfg(target_arch = "wasm32")]
mod wasm;

use serde_json::{Value, json};

/// The panel, seen from the module: one `kurogane_v1.call`.
pub trait Host {
    /// The value of `ok`, or the message of `error`.
    fn call(&mut self, request: Value) -> Result<Value, String>;
}

/// Answers one request: the whole of `handle`.
pub fn answer(request: &[u8], host: &mut dyn Host) -> Vec<u8> {
    let request: Value = serde_json::from_slice(request).unwrap_or_default();
    let answer = match run(&request, host) {
        Ok(ok) => json!({ "ok": ok }),
        Err(error) => json!({ "error": error }),
    };
    answer.to_string().into_bytes()
}

fn run(request: &Value, host: &mut dyn Host) -> Result<Value, String> {
    // Anyone who sees the server can call this, whatever the tab asks for.
    let may_vote = request["person"]["permissions"]
        .as_array()
        .is_some_and(|list| list.iter().any(|one| one == "console.write"));
    if !may_vote {
        return Err("You need the permission to use the console of this server.".into());
    }
    match request["method"].as_str() {
        // The ports that a vote can be sent to.
        Some("ports") => {
            let ports: Vec<&Value> = request["server"]["ports"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|port| port["protocol"] == "tcp")
                .map(|port| &port["port"])
                .collect();
            Ok(json!(ports))
        }
        // The panel checks the port, the name and the service, and says what is wrong.
        Some("send") => {
            let input = &request["input"];
            host.call(json!({
                "call": "votifier.test",
                "port": input["port"],
                "token": input["token"],
                "username": input["username"],
                "service": input["service"],
            }))
        }
        _ => Err("Votifier tester has no such method.".into()),
    }
}
