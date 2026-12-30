use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct Fake {
    storage: BTreeMap<(String, String), Value>,
    sent: Vec<String>,
    /// None: the list cannot be had.
    players: Option<Vec<&'static str>>,
    calls: usize,
}

impl Host for Fake {
    fn call(&mut self, request: Value) -> Result<Value, String> {
        self.calls += 1;
        let text = |name: &str| request[name].as_str().unwrap_or_default().to_owned();
        let at = (text("scope"), text("key"));
        Ok(match request["call"].as_str().unwrap_or_default() {
            "storage.get" => self.storage.get(&at).cloned().unwrap_or(Value::Null),
            "storage.set" if request["value"].is_null() => {
                self.storage.remove(&at);
                Value::Null
            }
            "storage.set" => {
                self.storage.insert(at, request["value"].clone());
                Value::Null
            }
            "storage.list" => self
                .storage
                .keys()
                .filter(|(scope, key)| *scope == at.0 && key.starts_with(&text("prefix")))
                .map(|(_, key)| key.clone())
                .collect(),
            "console.send" => {
                self.sent.push(text("line"));
                Value::Null
            }
            "players.list" => match &self.players {
                Some(names) => json!(names),
                None => return Err("The node is offline.".into()),
            },
            other => return Err(format!("unexpected call {other}")),
        })
    }
}

fn server() -> Value {
    json!({
        "id": "s1", "name": "Survival & friends", "state": "running",
        "capabilities": ["minecraft-java"], "address": "play.example.com:25565",
        "template": "minecraft-paper",
    })
}

fn owner() -> Value {
    json!({ "admin": false, "permissions": ["console.read", "console.write"] })
}
fn viewer() -> Value {
    json!({ "admin": false, "permissions": ["console.read"] })
}
fn admin() -> Value {
    json!({ "admin": true, "permissions": ["console.write"] })
}

fn ask(host: &mut Fake, request: Value) -> Result<Value, String> {
    host.calls = 0;
    let answered = answer(request.to_string().as_bytes(), host);
    assert!(host.calls <= 100, "{} host calls", host.calls);
    let answered: Value = serde_json::from_slice(&answered).expect("JSON");
    match answered.get("error") {
        Some(error) => Err(error.as_str().expect("text").to_owned()),
        None => Ok(answered["ok"].clone()),
    }
}

fn call(host: &mut Fake, person: Value, method: &str, input: Value) -> Result<Value, String> {
    let request = json!({
        "kind": "call", "method": method, "input": input, "server": server(),
        "settings": {}, "person": person, "now": "2026-12-30T12:00:00Z",
    });
    ask(host, request)
}

fn chip(id: &str, text: &str) -> Value {
    json!({ "scope": "server", "id": id, "create": true, "kind": "command", "label": id, "text": text })
}

fn link(id: &str, text: &str) -> Value {
    json!({ "scope": "server", "id": id, "create": true, "kind": "link", "label": id, "text": text })
}

fn ids(host: &mut Fake) -> Vec<String> {
    let chips = call(host, owner(), "chips", json!({ "scope": "server" })).expect("chips");
    chips["chips"]
        .as_array()
        .expect("list")
        .iter()
        .map(|chip| chip["id"].as_str().expect("id").to_owned())
        .collect()
}

fn run_chip(host: &mut Fake, id: &str, values: Value) -> Result<Value, String> {
    let input = json!({ "scope": "server", "id": id, "values": values });
    call(host, owner(), "run", input)
}

#[test]
fn placeholders_are_filled_once() {
    let mut host = Fake::default();
    call(
        &mut host,
        owner(),
        "save",
        chip("msg", "tell {player} {text} ({player})"),
    )
    .expect("saved");
    let values = json!({ "player": ".Bedrock_1", "text": " hello {player} " });
    run_chip(&mut host, "msg", values).expect("sent");
    assert_eq!(host.sent, ["tell .Bedrock_1 hello {player} (.Bedrock_1)"]);
}

#[test]
fn item_data_is_text_and_unknown_placeholders_are_refused() {
    let mut host = Fake::default();
    let data = "summon zombie ~ ~ ~ {NoAI:1b} {}";
    call(&mut host, owner(), "save", chip("z", data)).expect("saved");
    run_chip(&mut host, "z", json!({})).expect("sent");
    assert_eq!(host.sent, [data]);
    let error = call(&mut host, owner(), "save", chip("y", "kick {playr}")).unwrap_err();
    assert!(error.contains("{playr}"), "{error}");
}

#[test]
fn a_value_cannot_add_a_line_or_an_argument() {
    let mut host = Fake::default();
    call(
        &mut host,
        owner(),
        "save",
        chip("k", "kick {player} {text}"),
    )
    .expect("saved");
    for player in ["a b", "a\nop me", "@a", "", "seventeen_letters", "..a", "é"] {
        let values = json!({ "player": player, "text": "x" });
        assert!(run_chip(&mut host, "k", values).is_err(), "{player:?}");
    }
    let long = "x".repeat(201);
    for text in [
        "a\nop me",
        "a\r",
        "op\n",
        "a\u{2028}b",
        "a\u{0}",
        "a\u{202e}b",
        "  ",
        &long,
    ] {
        let values = json!({ "player": "Steve", "text": text });
        assert!(run_chip(&mut host, "k", values).is_err(), "{text:?}");
    }
    assert!(run_chip(&mut host, "k", json!({ "player": "Steve" })).is_err());
    assert!(host.sent.is_empty());
}

#[test]
fn what_is_saved_is_one_line_of_a_sensible_length() {
    let mut host = Fake::default();
    let long = "x".repeat(501);
    for text in ["say a\nop me", "say a\n", "", " ", &long] {
        assert!(
            call(&mut host, owner(), "save", chip("a", text)).is_err(),
            "{text:?}"
        );
    }
    let mut named = chip("a", "list");
    named["label"] = "x".repeat(41).into();
    assert!(call(&mut host, owner(), "save", named).is_err());
    for id in ["", "../x", "A", &"a".repeat(41)] {
        assert!(
            call(&mut host, owner(), "save", chip(id, "list")).is_err(),
            "{id:?}"
        );
    }
    assert!(host.storage.is_empty());
}

#[test]
fn only_web_addresses_and_paths_of_the_panel_are_saved() {
    let mut host = Fake::default();
    for bad in [
        "javascript:alert(1)",
        "JaVaScRiPt://x",
        "data:text/html,x",
        "ftp://x",
        "//evil.example",
        "/\\evil.example",
        "example.com",
        "https://",
        "https:///x",
        "http://a b",
        "https://x/\ny",
        "/a?x={player}",
        "https://{server_name}.example.com",
        "http://{address}/map",
        "{host}",
    ] {
        assert!(
            call(&mut host, owner(), "save", link("l", bad)).is_err(),
            "{bad:?}"
        );
    }
    assert!(host.storage.is_empty());
}

fn url_of(template: &str, server: Value) -> Result<String, String> {
    let mut host = Fake::default();
    call(&mut host, owner(), "save", link("l", template)).expect("saved");
    let request = json!({ "kind": "call", "method": "list", "server": server, "person": viewer() });
    let listed = ask(&mut host, request).expect("listed");
    let chip = &listed["chips"][0];
    match chip["url"].as_str() {
        Some(url) => Ok(url.to_owned()),
        None => Err(chip["problem"].as_str().expect("problem").to_owned()),
    }
}

#[test]
fn values_in_a_link_are_encoded() {
    let url = url_of(
        "https://{host}:8123/map?s={server_name}&a={address}&p={port}#{server_id}",
        server(),
    );
    assert_eq!(
        url.as_deref(),
        Ok(
            "https://play.example.com:8123/map?s=Survival%20%26%20friends&a=play.example.com%3A25565&p=25565#s1"
        )
    );
    let mut six = server();
    six["address"] = "[2001:db8::1]:25565".into();
    assert_eq!(
        url_of("http://{host}:8123/", six).as_deref(),
        Ok("http://[2001:db8::1]:8123/")
    );
}

#[test]
fn a_link_without_a_value_is_refused_not_opened_blank() {
    let mut server = server();
    server["address"] = Value::Null;
    let problem = url_of("http://{host}:8123/", server.clone()).unwrap_err();
    assert!(problem.contains("{host}"), "{problem}");
    server["name"] = "..".into();
    assert!(url_of("/files/{server_name}/x", server.clone()).is_err());
    server["name"] = "//evil.example".into();
    assert_eq!(
        url_of("/{server_name}", server).as_deref(),
        Ok("/%2F%2Fevil.example")
    );
}

#[test]
fn a_member_without_console_write_changes_and_sends_nothing() {
    let mut host = Fake::default();
    call(&mut host, owner(), "save", chip("a", "list")).expect("saved");
    call(&mut host, owner(), "save", chip("b", "save-all")).expect("saved");
    call(&mut host, owner(), "save", link("map", "/map")).expect("saved");
    let before = host.storage.clone();

    let mut edit = chip("a", "op me");
    edit["create"] = false.into();
    let attempts = [
        ("save", chip("c", "op me")),
        ("save", edit),
        ("remove", json!({ "scope": "server", "id": "a" })),
        ("move", json!({ "scope": "server", "id": "b", "up": true })),
        ("run", json!({ "scope": "server", "id": "a" })),
        ("run", json!({ "scope": "default", "id": "save" })),
        ("chips", json!({ "scope": "server" })),
        ("players", Value::Null),
    ];
    // Also with nobody acting, or with no `person` at all.
    for person in [viewer(), Value::Null, json!({})] {
        for (method, input) in &attempts {
            let refused = call(&mut host, person.clone(), method, input.clone());
            assert!(refused.is_err(), "{method} by {person}");
        }
    }
    let no_person = json!({ "kind": "call", "method": "save", "input": chip("c", "op me"), "server": server() });
    assert!(ask(&mut host, no_person).is_err());
    assert_eq!(host.storage, before);
    assert!(host.sent.is_empty());

    // Links only, and not one command chip, saved or starter.
    let listed = call(&mut host, viewer(), "list", Value::Null).expect("listed");
    assert_eq!(listed["can_send"], false);
    assert_eq!(listed["chips"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["chips"][0]["kind"], "link");
}

#[test]
fn only_admins_change_the_chips_of_the_panel() {
    let mut host = Fake::default();
    let mut shared = chip("all", "list");
    shared["scope"] = "panel".into();
    shared["capability"] = "minecraft-java".into();
    // As the panel calls from the admin page: no server and no permissions.
    let from_admin_page = json!({
        "kind": "call", "method": "save", "input": shared, "server": null,
        "person": { "admin": true, "permissions": [] },
    });
    ask(&mut host, from_admin_page).expect("saved");
    let before = host.storage.clone();

    let mut edit = shared.clone();
    edit["create"] = false.into();
    edit["text"] = "op me".into();
    for (method, input) in [
        ("save", edit),
        ("remove", json!({ "scope": "panel", "id": "all" })),
        ("move", json!({ "scope": "panel", "id": "all", "up": true })),
        ("chips", json!({ "scope": "panel" })),
    ] {
        assert!(call(&mut host, owner(), method, input).is_err(), "{method}");
    }
    assert_eq!(host.storage, before);
    // An admin call without a server gives no server's chips.
    let server_chips = json!({
        "kind": "call", "method": "save", "input": chip("a", "list"), "server": null,
        "person": { "admin": true, "permissions": [] },
    });
    assert!(ask(&mut host, server_chips).is_err());

    // Anyone with console.write runs it, on a server that has the capability.
    let target = json!({ "scope": "panel", "id": "all" });
    call(&mut host, owner(), "run", target.clone()).expect("sent");
    let mut other = server();
    other["capabilities"] = json!(["palworld"]);
    let request = json!({ "kind": "call", "method": "run", "input": target, "server": other, "person": admin() });
    assert!(ask(&mut host, request).is_err());
    let request = json!({ "kind": "call", "method": "list", "server": other, "person": admin() });
    assert_eq!(ask(&mut host, request).expect("listed")["chips"], json!([]));
}

#[test]
fn starters_are_for_minecraft_and_can_be_switched_off() {
    let mut host = Fake::default();
    let listed = call(&mut host, owner(), "list", Value::Null).expect("listed");
    let chips = listed["chips"].as_array().expect("chips");
    assert_eq!(chips.len(), 3);
    assert_eq!(chips[2]["fields"], json!(["player"]));
    let input = json!({ "scope": "default", "id": "whitelist", "values": { "player": "Alex" } });
    call(&mut host, owner(), "run", input.clone()).expect("sent");
    assert_eq!(host.sent, ["whitelist add Alex"]);

    let off = json!({
        "kind": "call", "method": "list", "server": server(), "person": owner(),
        "settings": { "defaults": false },
    });
    assert_eq!(ask(&mut host, off).expect("listed")["chips"], json!([]));
    let off = json!({
        "kind": "call", "method": "run", "input": input, "server": server(), "person": owner(),
        "settings": { "defaults": false },
    });
    assert!(ask(&mut host, off).is_err());
}

#[test]
fn fifty_chips_for_a_server_and_listing_stays_within_the_host_calls() {
    let mut host = Fake::default();
    for n in 0..SERVER_CHIPS {
        call(&mut host, owner(), "save", chip(&format!("c{n}"), "list")).expect("saved");
    }
    assert!(call(&mut host, owner(), "save", chip("one-more", "list")).is_err());
    for n in 0..PANEL_CHIPS {
        let mut shared = chip(&format!("p{n}"), "list");
        shared["scope"] = "panel".into();
        call(&mut host, admin(), "save", shared).expect("saved");
    }
    // Over the limit by as many as are still read, which `ask` counts.
    for n in 0..SPARE + 2 {
        for scope in ["server", "panel"] {
            let extra = json!({ "kind": "command", "label": "x", "text": "list" });
            host.storage
                .insert((scope.into(), format!("chip/z{n}")), extra);
        }
    }
    call(&mut host, owner(), "list", Value::Null).expect("listed");
    call(
        &mut host,
        owner(),
        "move",
        json!({ "scope": "server", "id": "c3" }),
    )
    .expect("moved");
}

#[test]
fn two_editors_do_not_lose_each_others_chips() {
    let mut host = Fake::default();
    // Both pages were loaded when the list was empty. Each adds under an id of its own.
    call(&mut host, owner(), "save", chip("anna", "list")).expect("saved");
    call(&mut host, admin(), "save", chip("ben", "save-all")).expect("saved");
    assert_eq!(ids(&mut host), ["anna", "ben"]);
    assert!(call(&mut host, owner(), "save", chip("ben", "stop")).is_err());

    // Anna edits one while Ben moves another: neither undoes the other.
    let mut edit = chip("anna", "list uuids");
    edit["create"] = false.into();
    call(&mut host, owner(), "save", edit.clone()).expect("saved");
    call(
        &mut host,
        admin(),
        "move",
        json!({ "scope": "server", "id": "ben", "up": true }),
    )
    .expect("moved");
    assert_eq!(ids(&mut host), ["ben", "anna"]);
    run_chip(&mut host, "anna", json!({})).expect("sent");
    assert_eq!(host.sent, ["list uuids"]);

    // An edit of a chip that the other removed does not bring it back.
    call(
        &mut host,
        admin(),
        "remove",
        json!({ "scope": "server", "id": "anna" }),
    )
    .expect("removed");
    assert!(call(&mut host, owner(), "save", edit).is_err());
    assert_eq!(ids(&mut host), ["ben"]);
}

#[test]
fn chips_that_share_a_place_can_still_be_ordered() {
    let mut host = Fake::default();
    for id in ["a", "b", "c"] {
        let stored = json!({ "kind": "command", "label": id, "text": "list", "pos": 7 });
        host.storage
            .insert(("server".into(), format!("chip/{id}")), stored);
    }
    call(
        &mut host,
        owner(),
        "move",
        json!({ "scope": "server", "id": "c", "up": true }),
    )
    .expect("moved");
    assert_eq!(ids(&mut host), ["a", "c", "b"]);
    call(
        &mut host,
        owner(),
        "move",
        json!({ "scope": "server", "id": "a" }),
    )
    .expect("moved");
    assert_eq!(ids(&mut host), ["c", "a", "b"]);

    // All three at one place, and the middle one goes up: only the two change over.
    for (id, pos) in [("a", 7), ("b", 7), ("c", 7)] {
        let stored = json!({ "kind": "command", "label": id, "text": "list", "pos": pos });
        host.storage
            .insert(("server".into(), format!("chip/{id}")), stored);
    }
    call(
        &mut host,
        owner(),
        "move",
        json!({ "scope": "server", "id": "b", "up": true }),
    )
    .expect("moved");
    assert_eq!(ids(&mut host), ["b", "a", "c"]);
}

#[test]
fn players_are_null_when_they_cannot_be_had() {
    let mut host = Fake::default();
    let none = call(&mut host, owner(), "players", Value::Null).expect("answered");
    assert_eq!(none, json!({ "names": null }));
    host.players = Some(vec!["Steve"]);
    let some = call(&mut host, owner(), "players", Value::Null).expect("answered");
    assert_eq!(some, json!({ "names": ["Steve"] }));
}
