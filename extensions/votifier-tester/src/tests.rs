use super::*;

#[derive(Default)]
struct Fake {
    asked: Vec<Value>,
}

impl Host for Fake {
    fn call(&mut self, request: Value) -> Result<Value, String> {
        self.asked.push(request);
        Ok(Value::Null)
    }
}

fn call(fake: &mut Fake, may: &[&str], method: &str, input: Value) -> Value {
    let request = json!({
        "kind": "call", "method": method, "input": input,
        "person": { "admin": false, "permissions": may },
        "server": { "id": "s", "ports": [
            { "port": 8192, "protocol": "tcp", "primary": false },
            { "port": 8192, "protocol": "udp", "primary": false },
        ] },
    });
    serde_json::from_slice(&answer(request.to_string().as_bytes(), fake)).expect("JSON")
}

#[test]
fn a_vote_is_passed_to_the_panel_as_it_was_typed() {
    let mut fake = Fake::default();
    let write = ["console.write"];
    assert_eq!(
        call(&mut fake, &write, "ports", json!({})),
        json!({ "ok": [8192] })
    );
    let input = json!({ "port": 8192, "token": "t", "username": "Steve", "service": "Test" });
    assert_eq!(
        call(&mut fake, &write, "send", input),
        json!({ "ok": null })
    );
    assert_eq!(
        fake.asked,
        [json!({ "call": "votifier.test", "port": 8192, "token": "t",
                    "username": "Steve", "service": "Test" })]
    );
}

#[test]
fn nobody_votes_without_the_console() {
    let mut fake = Fake::default();
    let refused = call(&mut fake, &["console.read"], "send", json!({}));
    assert!(refused["error"].is_string(), "{refused}");
    assert!(fake.asked.is_empty());
}
