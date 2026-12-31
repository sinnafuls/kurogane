use super::*;

#[derive(Default)]
struct Fake {
    stored: Value,
    asked: Vec<Value>,
    /// What the game answers instead of a status.
    silent: bool,
}

impl Host for Fake {
    fn call(&mut self, request: Value) -> Result<Value, String> {
        match request["call"].as_str() {
            Some("storage.get") => Ok(self.stored.clone()),
            Some("storage.set") => {
                self.stored = request["value"].clone();
                Ok(Value::Null)
            }
            Some("server.query") if self.silent => Err("The game did not answer.".into()),
            Some("server.query") => {
                self.asked.push(request);
                Ok(json!({ "online": 1, "max": 8 }))
            }
            other => Err(format!("unexpected call {other:?}")),
        }
    }
}

fn call(fake: &mut Fake, capabilities: &[&str], may: &[&str], method: &str, input: Value) -> Value {
    let request = json!({
        "kind": "call", "method": method, "input": input,
        "person": { "admin": false, "permissions": may },
        "server": { "id": "s", "capabilities": capabilities, "ports": [
            { "port": 25565, "protocol": "tcp", "primary": true },
            { "port": 27015, "protocol": "udp", "primary": false },
        ] },
    });
    serde_json::from_slice(&answer(request.to_string().as_bytes(), fake)).expect("JSON")
}

const READ: [&str; 1] = ["console.read"];
const CHANGE: [&str; 2] = ["console.read", "startup.write"];

#[test]
fn a_capability_says_how_the_game_is_asked() {
    for (capability, protocol) in [
        ("minecraft-java", "java"),
        ("query-bedrock", "bedrock"),
        ("query-source", "source"),
        ("query-fivem", "fivem"),
    ] {
        let mut fake = Fake::default();
        let answer = call(&mut fake, &[capability], &READ, "players", json!({}));
        assert_eq!(answer["ok"]["status"]["online"], 1, "{answer}");
        assert_eq!(fake.asked[0]["protocol"], protocol);
        assert_eq!(fake.asked[0]["port"], Value::Null);
    }
}

#[test]
fn without_a_protocol_or_the_permission_nothing_is_asked_or_shown() {
    let mut fake = Fake::default();
    let none = json!({ "ok": { "status": null } });
    assert_eq!(call(&mut fake, &[], &READ, "players", json!({})), none);
    let java = ["minecraft-java"];
    assert_eq!(call(&mut fake, &java, &[], "players", json!({})), none);
    assert!(fake.asked.is_empty());
}

#[test]
fn only_who_changes_startup_settings_picks_one_of_the_right_ports() {
    let mut fake = Fake::default();
    let source = json!({ "protocol": "source", "port": 27015 });
    let refused = call(&mut fake, &[], &READ, "save", source.clone());
    assert!(refused["error"].is_string(), "{refused}");
    for wrong in [
        json!({ "protocol": "source", "port": 25565 }),
        json!({ "protocol": "java", "port": 27015 }),
        json!({ "protocol": "quake", "port": null }),
    ] {
        let refused = call(&mut fake, &[], &CHANGE, "save", wrong.clone());
        assert!(refused["error"].is_string(), "{wrong}: {refused}");
    }
    assert_eq!(fake.stored, Value::Null);

    call(&mut fake, &[], &CHANGE, "save", source.clone());
    call(&mut fake, &[], &READ, "players", json!({}));
    assert_eq!(fake.asked[0]["protocol"], "source");
    assert_eq!(fake.asked[0]["port"], 27015);

    let off = json!({ "protocol": null, "port": null });
    call(&mut fake, &[], &CHANGE, "save", off);
    assert_eq!(fake.stored, Value::Null);
}

#[test]
fn the_panels_words_reach_the_page_when_the_game_is_silent() {
    let mut fake = Fake {
        silent: true,
        ..Fake::default()
    };
    let answer = call(&mut fake, &["query-source"], &READ, "players", json!({}));
    assert_eq!(answer, json!({ "error": "The game did not answer." }));
}
