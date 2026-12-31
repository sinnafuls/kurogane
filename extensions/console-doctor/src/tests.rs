use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct Fake {
    storage: BTreeMap<String, Value>,
    image: String,
    powered: Vec<String>,
}

const IMAGES: [(&str, &str); 4] = [
    ("Java 25", "yolks:java_25"),
    ("Java 21", "yolks:java_21"),
    ("Java 17", "yolks:java_17"),
    ("Java 8", "yolks:java_8"),
];

impl Host for Fake {
    fn call(&mut self, request: Value) -> Result<Value, String> {
        let text = |name: &str| request[name].as_str().unwrap_or_default().to_owned();
        Ok(match request["call"].as_str().unwrap_or_default() {
            "storage.get" => self.storage.get(&text("key")).cloned().unwrap_or(Value::Null),
            "storage.set" if request["value"].is_null() => {
                self.storage.remove(&text("key"));
                Value::Null
            }
            "storage.set" => {
                self.storage.insert(text("key"), request["value"].clone());
                Value::Null
            }
            "storage.list" => self.storage.keys().cloned().collect(),
            "image.list" => IMAGES
                .iter()
                .map(|(label, image)| {
                    json!({ "label": label, "image": image, "current": *image == self.image })
                })
                .collect(),
            "image.set" => {
                self.image = text("image");
                Value::Null
            }
            "power" => {
                self.powered.push(text("action"));
                Value::Null
            }
            other => return Err(format!("unexpected call {other}")),
        })
    }
}

fn server(state: &str) -> Value {
    json!({ "id": "s1", "state": state, "capabilities": ["minecraft-java"] })
}

fn ask(host: &mut Fake, request: Value) -> Result<Value, String> {
    let answered = answer(request.to_string().as_bytes(), host);
    let answered: Value = serde_json::from_slice(&answered).expect("JSON");
    match answered.get("error") {
        Some(error) => Err(error.as_str().expect("text").to_owned()),
        None => Ok(answered["ok"].clone()),
    }
}

fn event(host: &mut Fake, event: &str, data: Value, state: &str, now: &str) {
    let request = json!({
        "kind": "event", "event": event, "data": data, "person": null,
        "server": server(state), "now": now,
    });
    ask(host, request).expect("taken");
}

const NOON: &str = "2026-12-31T12:00:00Z";

/// What the panel would tell for this line.
fn print(host: &mut Fake, line: &str) {
    for rule in rules().expect("rules") {
        let found = rule
            .phrases
            .iter()
            .position(|p| line.starts_with(&p.begins));
        if let Some(n) = found {
            let data = json!({ "phrase": format!("{}.{n}", rule.id), "line": line });
            event(host, "console.phrase", data, "starting", NOON);
        }
    }
}

const OWNER: [&str; 5] = [
    "console.read",
    "console.write",
    "startup.write",
    "power.start",
    "power.restart",
];

fn call_at(
    host: &mut Fake,
    permissions: &[&str],
    method: &str,
    id: &str,
    state: &str,
    now: &str,
) -> Result<Value, String> {
    let request = json!({
        "kind": "call", "method": method, "input": { "id": id }, "server": server(state),
        "person": { "admin": false, "permissions": permissions }, "now": now,
    });
    ask(host, request)
}

fn call(host: &mut Fake, permissions: &[&str], method: &str, id: &str) -> Result<Value, String> {
    call_at(host, permissions, method, id, "crashed", NOON)
}

fn found(host: &mut Fake, permissions: &[&str]) -> Vec<Value> {
    let listed = call(host, permissions, "findings", "").expect("listed");
    listed["findings"].as_array().expect("findings").clone()
}

fn too_old(class: u32) -> String {
    format!(
        "java.lang.UnsupportedClassVersionError: org/bukkit/craftbukkit/Main has been compiled \
         by a more recent version of the Java Runtime (class file version {class}.0), this \
         version of the Java Runtime only recognizes class file versions up to 52.0"
    )
}

#[test]
fn the_phrases_of_the_manifest_are_those_of_the_rules() {
    let manifest: Value =
        serde_json::from_str(include_str!("../extension.json")).expect("a manifest");
    let rules = rules().expect("rules");
    let wanted: Vec<Value> = rules
        .iter()
        .flat_map(|rule| {
            let phrases = rule.phrases.iter().enumerate();
            phrases.map(|(n, p)| {
                let mut one = json!({ "id": format!("{}.{n}", rule.id), "begins": p.begins });
                if p.source == Source::Daemon {
                    one["source"] = "daemon".into();
                }
                one
            })
        })
        .collect();
    assert_eq!(manifest["phrases"], Value::Array(wanted));
    for rule in &rules {
        for phrase in &rule.phrases {
            // Longer than a Minecraft name, so that no line that begins with one is a player's.
            assert!(phrase.begins.len() > 16, "{}", phrase.begins);
        }
    }
}

#[test]
fn the_class_file_version_names_the_java() {
    for (class, java) in [(52, 8), (61, 17), (65, 21), (69, 25)] {
        assert_eq!(java_of(&too_old(class), false), Some(java));
    }
    let old = "java.lang.UnsupportedClassVersionError: Main : Unsupported major.minor version 52.0";
    assert_eq!(java_of(old, false), Some(8));
}

#[test]
fn each_problem_of_the_spec_is_recognised() {
    for (line, rule) in [
        (too_old(65), "java-old"),
        (
            "Unsupported Java detected (65.0). Only up to Java 16 is supported.".into(),
            "java-new",
        ),
        (
            "Could not establish connection to Steam servers.  (Result = 106)".into(),
            "steam-token",
        ),
        (
            "java.io.IOException: No space left on device".into(),
            "disk-full",
        ),
        (
            "Stopping: The server uses 1025 MiB of disk, more than its limit of 1024 MiB".into(),
            "disk-limit",
        ),
        (
            "Not started: The server has more than 1000000 files and folders".into(),
            "disk-limit",
        ),
        (
            "java.lang.OutOfMemoryError: unable to create native thread: possibly out of memory"
                .into(),
            "threads",
        ),
        (
            "Failed to start thread \"Netty IO #3\" - pthread_create failed (EAGAIN) for x".into(),
            "threads",
        ),
        (
            "You need to agree to the EULA in order to run the server. Go to eula.txt.".into(),
            "eula",
        ),
        ("**** FAILED TO BIND TO PORT!".into(), "port-in-use"),
    ] {
        let mut host = Fake::default();
        print(&mut host, &line);
        let found = found(&mut host, &OWNER);
        assert_eq!(found.len(), 1, "{line}");
        assert_eq!(found[0]["id"], rule, "{line}");
    }
}

#[test]
fn a_line_that_lacks_the_rest_is_nothing() {
    let mut host = Fake::default();
    print(
        &mut host,
        "Unsupported Java detected (26-ea). Only general releases are.",
    );
    print(
        &mut host,
        "java.nio.file.FileSystemException: world: Permission denied",
    );
    assert!(host.storage.is_empty());
}

#[test]
fn a_switch_takes_a_person_who_may_change_the_startup() {
    let mut host = Fake {
        image: "yolks:java_8".into(),
        ..Fake::default()
    };
    print(&mut host, &too_old(65));
    assert!(found(&mut host, &[]).is_empty(), "no console.read");
    let reader = ["console.read", "console.write"];
    let shown = found(&mut host, &reader);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].get("switch").is_none());
    assert!(call(&mut host, &reader, "switch", "java-old").is_err());
    assert!(call(&mut host, &["startup.write"], "switch", "java-old").is_err());
    let nobody = json!({
        "kind": "call", "method": "switch", "input": { "id": "java-old" },
        "server": server("crashed"),
    });
    assert!(ask(&mut host, nobody).is_err());
    assert_eq!(host.image, "yolks:java_8");

    assert_eq!(found(&mut host, &OWNER)[0]["switch"], "Switch to Java 21");
    call(&mut host, &OWNER, "switch", "java-old").expect("switched");
    assert_eq!(host.image, "yolks:java_21");
    assert!(
        host.powered.is_empty(),
        "nothing restarts without its click"
    );
    assert_eq!(found(&mut host, &OWNER)[0]["power"], "Start now");
    assert!(call(&mut host, &reader, "restart", "java-old").is_err());
    call(&mut host, &OWNER, "restart", "java-old").expect("started");
    assert_eq!(host.powered, ["start"]);
}

#[test]
fn a_java_that_is_too_new_goes_down() {
    let mut host = Fake::default();
    print(
        &mut host,
        "Unsupported Java detected (65.0). Only up to Java 16 is supported.",
    );
    assert_eq!(found(&mut host, &OWNER)[0]["switch"], "Switch to Java 8");
}

#[test]
fn a_finding_goes_when_the_server_stays_running() {
    let mut host = Fake::default();
    let reader = ["console.read"];
    print(&mut host, "**** FAILED TO BIND TO PORT!");
    let to = |state: &str| json!({ "from": "x", "to": state });
    // It runs for a moment only.
    event(
        &mut host,
        "server.state",
        to("running"),
        "running",
        "2026-12-31T12:00:10Z",
    );
    event(
        &mut host,
        "server.state",
        to("crashed"),
        "crashed",
        "2026-12-31T12:00:20Z",
    );
    assert_eq!(found(&mut host, &reader).len(), 1);
    event(
        &mut host,
        "server.state",
        to("running"),
        "running",
        "2026-12-31T23:59:30Z",
    );
    let at = |host: &mut Fake, now: &str| {
        let listed = call_at(host, &reader, "findings", "", "running", now).expect("listed");
        listed["findings"].as_array().map(Vec::len)
    };
    assert_eq!(at(&mut host, "2026-12-31T23:59:59Z"), Some(1));
    // Over the turn of the year.
    assert_eq!(at(&mut host, "2027-01-01T00:00:30Z"), Some(0));
    assert!(host.storage.is_empty());
}

#[test]
fn only_those_who_may_do_more_than_read_dismiss() {
    let mut host = Fake::default();
    print(&mut host, "**** FAILED TO BIND TO PORT!");
    assert!(call(&mut host, &["console.read"], "dismiss", "port-in-use").is_err());
    assert_eq!(host.storage.len(), 1);
    call(
        &mut host,
        &["console.read", "console.write"],
        "dismiss",
        "port-in-use",
    )
    .expect("gone");
    assert!(host.storage.is_empty());
}

#[test]
fn a_name_that_looks_like_an_error_says_nothing_to_anyone() {
    let line = "java.io.IOException: No space left on device";
    let told = |state: &str, capabilities: &[&str]| {
        let mut host = Fake::default();
        let request = json!({
            "kind": "event", "event": "console.phrase", "person": null, "now": NOON,
            "data": { "phrase": "disk-full.0", "line": line },
            "server": { "id": "s1", "state": state, "capabilities": capabilities },
        });
        ask(&mut host, request).expect("taken");
        host.storage.len()
    };
    // On a Steam server that is running, a player may have this name.
    assert_eq!(told("running", &["steam"]), 0);
    assert_eq!(told("starting", &["steam"]), 1);
    assert_eq!(told("running", &["minecraft-java"]), 1);
}

#[test]
fn the_node_is_believed_while_a_steam_server_runs() {
    let mut host = Fake::default();
    let line = "Stopping: The server uses 1025 MiB of disk, more than its limit of 1024 MiB";
    let request = json!({
        "kind": "event", "event": "console.phrase", "person": null, "now": NOON,
        "data": { "phrase": "disk-limit.0", "line": line },
        "server": { "id": "s1", "state": "running", "capabilities": ["steam"] },
    });
    ask(&mut host, request).expect("taken");
    assert_eq!(host.storage.len(), 1);
}
