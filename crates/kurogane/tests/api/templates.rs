//! Making, changing and deleting templates, from `docs/api/templates.md`.

use axum::http::Method;
use futures_util::future::join_all;
use kurogane_db::PgPool;
use kurogane_template::BUNDLED;
use kurogane_template::Template;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{fleet::*, support::*};

pub const MIB: usize = 1024 * 1024;

const TEMPLATE_MEMBERS: [&str; 14] = [
    "capabilities",
    "description",
    "group_id",
    "id",
    "images",
    "install_root",
    "name",
    "outdated_servers",
    "servers",
    "slug",
    "source",
    "symbol",
    "variables",
    "version",
];

/// A template with one of everything. Its JSON is also its YAML, so a test changes a member
/// and sends the text.
pub fn tiny() -> Value {
    json!({
        "schema": "kurogane/v1",
        "name": "Tiny",
        "symbol": "Tn",
        "description": "A server for tests",
        "capabilities": ["tiny"],
        "images": { "Stable": "example.test/yolk:1", "Testing": "example.test/yolk:2" },
        "startup": "run --name {{NAME}} --port {{SERVER_PORT}}",
        "ready": { "contains": ["listening"] },
        "stop": { "command": "quit", "timeout": "30s" },
        "install": {
            "image": "example.test/installer:1",
            "entrypoint": "bash",
            "script": "#!/bin/bash\necho installed > installed.txt\n",
            "timeout": "300s"
        },
        "variables": [
            {
                "key": "NAME", "label": "Name", "default": "world", "editable": true,
                "rules": { "type": "string", "min": 1, "max": 64 }
            },
            {
                "key": "SLOTS", "label": "Slots", "default": "10",
                "rules": { "type": "integer", "min": 1, "max": 100 }
            },
            {
                "key": "TOKEN", "label": "Token", "default": "hidden-default", "editable": true,
                "hidden": true, "rules": { "type": "string", "max": 64 }
            }
        ],
        "config_files": [{
            "path": "server.properties",
            "parser": "properties",
            "set": { "name": "{{NAME}}", "server-port": "{{SERVER_PORT}}" }
        }]
    })
}

pub fn parse(yaml: &str) -> Template {
    // The script of a stored template is its text, not the path of a file.
    Template::from_yaml(yaml, |script| Some(script.to_owned()))
        .unwrap_or_else(|error| panic!("not a template ({error}):\n{yaml}"))
}

pub async fn post_yaml(fleet: &Fleet, yaml: &str, source: &str, accept_root: bool) -> Reply {
    let body = json!({ "yaml": yaml, "source": source, "accept_root": accept_root });
    fleet.post(&fleet.admin, "/admin/templates", &body).await
}

/// Adds a custom template and returns its `TemplateDetails`.
pub async fn add(fleet: &Fleet, template: &Value) -> Value {
    let root = template["install"]["root"] == true;
    let reply = post_yaml(fleet, &template.to_string(), "custom", root).await;
    assert_eq!(reply.status, 201, "add a template: {reply:?}");
    reply.json()
}

pub async fn put_yaml(fleet: &Fleet, id: &Value, yaml: &str, accept_root: bool) -> Reply {
    let body = json!({ "yaml": yaml, "accept_root": accept_root });
    let path = format!("/admin/templates/{}", id.as_str().expect("an ID"));
    fleet
        .request(Method::PUT, &path, Some(&fleet.admin), Some(&body))
        .await
}

/// Saves a new version of the template `id` and returns its `TemplateDetails`.
pub async fn change(fleet: &Fleet, id: &Value, template: &Value) -> Value {
    let root = template["install"]["root"] == true;
    let reply = put_yaml(fleet, id, &template.to_string(), root).await;
    assert_eq!(reply.status, 200, "change a template: {reply:?}");
    reply.json()
}

pub async fn delete(fleet: &Fleet, id: &Value) -> Reply {
    let path = format!("/admin/templates/{}", id.as_str().expect("an ID"));
    fleet
        .request(Method::DELETE, &path, Some(&fleet.admin), None)
        .await
}

pub async fn fetch(fleet: &Fleet, id: &Value) -> Value {
    fleet
        .read(&format!("/admin/templates/{}", id.as_str().expect("an ID")))
        .await
}

async fn listed(fleet: &Fleet) -> Vec<Value> {
    fleet.read("/admin/templates?limit=100").await["items"]
        .as_array()
        .expect("items")
        .clone()
}

/// How many versions of all templates are stored.
pub async fn versions(fleet: &Fleet) -> i64 {
    fleet.count("templates").await
}

fn members(value: &Value) -> Vec<&str> {
    let mut members: Vec<&str> = value
        .as_object()
        .unwrap_or_else(|| panic!("not an object: {value}"))
        .keys()
        .map(String::as_str)
        .collect();
    members.sort_unstable();
    members
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_bundled_template_is_listed_as_native_with_every_field(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let page = fleet.read("/admin/templates").await;

    assert_eq!(members(&page), ["items", "next_cursor"]);
    assert!(page["next_cursor"].is_null());
    let paper = fleet.template().await;
    assert_eq!(members(&paper), TEMPLATE_MEMBERS);
    assert_eq!(paper["source"], "native");
    assert_eq!(paper["version"], 1);
    assert_eq!(paper["name"], "Minecraft (Paper)");
    assert_eq!(paper["symbol"], "Mc");
    assert_eq!(paper["servers"], 0);
    assert_eq!(paper["outdated_servers"], 0);
    assert_eq!(paper["install_root"], false);
    assert_eq!(
        paper["images"],
        json!([
            { "label": "Java 25", "image": "ghcr.io/pterodactyl/yolks:java_25" },
            { "label": "Java 21", "image": "ghcr.io/pterodactyl/yolks:java_21" },
            { "label": "Java 17", "image": "ghcr.io/pterodactyl/yolks:java_17" },
            { "label": "Java 11", "image": "ghcr.io/pterodactyl/yolks:java_11" },
            { "label": "Java 8", "image": "ghcr.io/pterodactyl/yolks:java_8" }
        ])
    );
    let eula = paper["variables"]
        .as_array()
        .expect("variables")
        .iter()
        .find(|variable| variable["key"] == "EULA")
        .expect("EULA");
    assert_eq!(
        eula,
        &json!({
            "key": "EULA",
            "label": "I accept the Minecraft EULA",
            "description":
                "Read it at https://aka.ms/MinecraftEULA. The server does not start without it.",
            "default": "false",
            "editable": true,
            "hidden": false,
            "optional": false,
            "rules": { "type": "boolean", "must_be_true": true, "digits": false }
        })
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_template_is_answered_with_every_field_and_its_yaml(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let template = tiny();

    let reply = post_yaml(&fleet, &template.to_string(), "custom", false).await;

    assert_eq!(reply.status, 201, "{reply:?}");
    let details = reply.json();
    assert_eq!(members(&details), ["template", "yaml"]);
    let made = &details["template"];
    assert_eq!(members(made), TEMPLATE_MEMBERS);
    Uuid::parse_str(made["id"].as_str().expect("an ID")).expect("a UUID");
    assert!(made["slug"].as_str().is_some_and(|slug| !slug.is_empty()));
    assert_eq!(made["version"], 1);
    assert_eq!(made["source"], "custom");
    assert_eq!(made["name"], "Tiny");
    assert_eq!(made["symbol"], "Tn");
    assert_eq!(made["description"], "A server for tests");
    assert_eq!(made["capabilities"], json!(["tiny"]));
    assert_eq!(made["servers"], 0);
    assert_eq!(made["outdated_servers"], 0);
    assert_eq!(made["install_root"], false);
    assert_eq!(
        made["images"],
        json!([
            { "label": "Stable", "image": "example.test/yolk:1" },
            { "label": "Testing", "image": "example.test/yolk:2" }
        ])
    );
    let variable = |key: &str, label: &str, default: &str, editable: bool, hidden: bool| {
        json!({
            "key": key, "label": label, "description": "", "default": default,
            "editable": editable, "hidden": hidden, "optional": false
        })
    };
    let mut name = variable("NAME", "Name", "world", true, false);
    name["rules"] = json!({ "type": "string", "min": 1, "max": 64, "pattern": null });
    let mut slots = variable("SLOTS", "Slots", "10", false, false);
    slots["rules"] = json!({ "type": "integer", "min": 1, "max": 100 });
    let mut token = variable("TOKEN", "Token", "hidden-default", true, true);
    token["rules"] = json!({ "type": "string", "min": 0, "max": 64, "pattern": null });
    assert_eq!(made["variables"], json!([name, slots, token]));

    let yaml = details["yaml"].as_str().expect("yaml");
    assert_eq!(parse(yaml), parse(&template.to_string()));
    assert_eq!(fetch(&fleet, &made["id"]).await, details);
    assert!(listed(&fleet).await.contains(made));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn every_kind_of_rule_is_shown(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let rules = [
        json!({ "type": "string", "min": 2, "max": 9, "pattern": "^a+$" }),
        json!({ "type": "integer", "min": -5, "max": 5 }),
        json!({ "type": "number", "min": 0.5, "max": 2.5 }),
        json!({ "type": "boolean", "must_be_true": false, "digits": true }),
        json!({ "type": "choice", "options": ["b", "a"] }),
    ];
    let defaults = ["aa", "0", "1.5", "1", "b"];
    let mut template = tiny();
    template["variables"] = rules
        .iter()
        .zip(defaults)
        .enumerate()
        .map(|(index, (rules, default))| {
            json!({ "key": format!("V{index}"), "label": "V", "default": default,
                    "optional": index == 0, "description": "About it", "rules": rules })
        })
        .chain([json!({ "key": "NAME", "label": "Name", "default": "x",
                        "rules": { "type": "string", "max": 8 } })])
        .collect();

    let details = add(&fleet, &template).await;

    let variables = details["template"]["variables"]
        .as_array()
        .expect("variables");
    for (index, rules) in rules.iter().enumerate() {
        assert_eq!(&variables[index]["rules"], rules);
        assert_eq!(variables[index]["optional"], index == 0);
        assert_eq!(variables[index]["description"], "About it");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn images_keep_the_order_they_were_written_in(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let images =
        "images:\n  Zulu: example.test/z:1\n  Alpha: example.test/a:1\n  Mike: example.test/m:1\n";
    let yaml = format!(
        "schema: kurogane/v1\nname: Order\nsymbol: Or\n{images}startup: run\n\
         stop: {{ signal: SIGINT, timeout: 5s }}\n\
         install: {{ image: example.test/a:1, entrypoint: sh, script: 'true', timeout: 1m }}\n"
    );

    let reply = post_yaml(&fleet, &yaml, "custom", false).await;

    assert_eq!(reply.status, 201, "{reply:?}");
    let made = reply.json();
    let labels = |images: &Value| -> Vec<String> {
        images
            .as_array()
            .expect("images")
            .iter()
            .map(|image| image["label"].as_str().expect("label").to_owned())
            .collect()
    };
    assert_eq!(
        labels(&made["template"]["images"]),
        ["Zulu", "Alpha", "Mike"]
    );
    let read = fetch(&fleet, &made["template"]["id"]).await;
    assert_eq!(
        labels(&read["template"]["images"]),
        ["Zulu", "Alpha", "Mike"]
    );
    assert_eq!(
        parse(read["yaml"].as_str().expect("yaml"))
            .images
            .default_image(),
        "example.test/z:1"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_imported_template_keeps_its_source(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let reply = post_yaml(&fleet, &tiny().to_string(), "egg", false).await;

    assert_eq!(reply.status, 201, "{reply:?}");
    let id = reply.json()["template"]["id"].clone();
    assert_eq!(reply.json()["template"]["source"], "egg");
    let mut next = tiny();
    next["description"] = json!("changed");
    assert_eq!(
        change(&fleet, &id, &next).await["template"]["source"],
        "egg"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_body_that_is_not_a_new_template_is_a_bad_request(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let yaml = tiny().to_string();
    let before = versions(&fleet).await;

    for body in [
        json!({ "source": "custom" }),
        json!({ "yaml": yaml }),
        json!({ "yaml": yaml, "source": "native" }),
        json!({ "yaml": yaml, "source": "uploaded" }),
        json!({ "yaml": yaml, "source": "custom", "accept_root": "true" }),
        json!({ "yaml": 5, "source": "custom" }),
    ] {
        let reply = fleet.post(&fleet.admin, "/admin/templates", &body).await;
        assert_problem(&reply, 400, "bad_request");
    }
    assert_eq!(versions(&fleet).await, before);
    // Without `accept_root` is how a template that does not need it is added.
    let body = json!({ "yaml": yaml, "source": "custom" });
    let reply = fleet.post(&fleet.admin, "/admin/templates", &body).await;
    assert_eq!(reply.status, 201, "{reply:?}");
}

/// The message of a `422` on `yaml`.
fn yaml_message(reply: &Reply) -> String {
    assert_invalid_fields(reply, &["yaml"]);
    reply.json()["errors"][0]["message"]
        .as_str()
        .expect("message")
        .to_owned()
}

fn without(mut template: Value, member: &str) -> Value {
    template.as_object_mut().expect("object").remove(member);
    template
}

fn with(pointer: &str, value: Value) -> Value {
    let mut template = tiny();
    *template
        .pointer_mut(pointer)
        .unwrap_or_else(|| panic!("no {pointer}")) = value;
    template
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_mistake_in_the_yaml_is_named_and_nothing_is_stored(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let made = add(&fleet, &tiny()).await;
    let id = &made["template"]["id"];
    let before = versions(&fleet).await;
    let mut unknown_member = tiny();
    unknown_member["privileged"] = json!(true);
    let mut reserved = tiny();
    reserved["variables"][0]["key"] = json!("STARTUP");
    let mut lower = tiny();
    lower["variables"][1]["key"] = json!("lower_case");
    let mut twice = tiny();
    twice["variables"][1]["key"] = json!("NAME");

    // What the message has to mention, so that the admin finds the place.
    let cases: Vec<(String, &str)> = vec![
        (unknown_member.to_string(), "privileged"),
        (without(tiny(), "startup").to_string(), "startup"),
        (without(tiny(), "install").to_string(), "install"),
        (
            with("/startup", json!("run {{NOTHING}}")).to_string(),
            "NOTHING",
        ),
        (
            with("/config_files/0/set", json!({ "a": "{{NOTHING}}" })).to_string(),
            "NOTHING",
        ),
        (
            with("/config_files/0/path", json!("../outside")).to_string(),
            "outside",
        ),
        (
            with("/config_files/0/path", json!("/etc/passwd")).to_string(),
            "/etc/passwd",
        ),
        (reserved.to_string(), "STARTUP"),
        (lower.to_string(), "lower_case"),
        (twice.to_string(), "NAME"),
        (
            with(
                "/variables/1/rules",
                json!({ "type": "integer", "min": 9, "max": 1 }),
            )
            .to_string(),
            "SLOTS",
        ),
        (with("/symbol", json!("Tiny")).to_string(), "symbol"),
        (with("/images", json!({})).to_string(), "image"),
        (
            with("/stop", json!({ "timeout": "30s" })).to_string(),
            "stop",
        ),
        (
            with("/schema", json!("kurogane/v2")).to_string(),
            "kurogane/v2",
        ),
        (with("/install/timeout", json!("1h")).to_string(), "60s"),
        ("name: [unclosed".to_owned(), "1"),
        (
            "schema: kurogane/v1\nname: x\nsymbol: Xx\n  : : :\n".to_owned(),
            "4",
        ),
    ];
    for (yaml, mentions) in &cases {
        for reply in [
            post_yaml(&fleet, yaml, "custom", false).await,
            put_yaml(&fleet, id, yaml, false).await,
        ] {
            let message = yaml_message(&reply);
            assert!(
                message.contains(mentions),
                "{yaml}\nthe message does not say where ({mentions}): {message}"
            );
        }
    }
    for yaml in ["", "   \n", "just text", "[1, 2]", "42", "null"] {
        yaml_message(&post_yaml(&fleet, yaml, "custom", false).await);
    }
    assert_eq!(versions(&fleet).await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn yaml_made_to_exhaust_the_panel_is_refused(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let base = "schema: kurogane/v1\nname: Bomb\nsymbol: Bm\nimages: { A: a:1 }\nstartup: run\n\
                stop: { signal: SIGINT, timeout: 5s }\n\
                install: { image: a:1, entrypoint: sh, script: 'true', timeout: 1m }\n";
    // 64 KiB once, asked for two thousand times: 128 MB from a small text.
    let aliases = format!(
        "{base}description: &d '{}'\ncapabilities: [{}]\n",
        "d".repeat(64 * 1024),
        vec!["*d"; 2000].join(", ")
    );
    // Ten references on each of nine levels.
    let mut laughs = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
    for level in 1..9 {
        let below = vec![format!("*a{}", level - 1); 10].join(", ");
        laughs.push_str(&format!("a{level}: &a{level} [{below}]\n"));
    }
    let laughs = format!("{base}capabilities: *a8\n{laughs}");
    let deep = format!(
        "{base}capabilities: {}{}\n",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    let deep_blocks: String = (0..1400)
        .map(|depth| format!("{}a:\n", " ".repeat(depth)))
        .collect();
    let second_document = format!("{base}---\n{base}install_root: true\n");

    for (what, yaml) in [
        ("aliases", aliases),
        ("nested aliases", laughs),
        ("deep flow", deep),
        ("deep blocks", deep_blocks),
        ("two documents", second_document),
    ] {
        let reply = post_yaml(&fleet, &yaml, "custom", false).await;
        assert_eq!(reply.status, 422, "{what}: {reply:?}");
        yaml_message(&reply);
    }
    assert_eq!(
        fleet.read("/admin/templates").await["items"]
            .as_array()
            .map(Vec::len),
        Some(BUNDLED.len())
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_yaml_that_comes_back_says_the_same_as_what_was_sent(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    // Texts that a careless writer would turn into something else, or into more YAML.
    let awkward = [
        "true",
        "false",
        "null",
        "~",
        "123",
        "1e3",
        "0x1F",
        "",
        " padded ",
        "# not a comment",
        "a: b",
        "- item",
        "[x]",
        "{x}",
        "*alias",
        "&anchor",
        "!!bool true",
        "%TAG",
        "@at",
        "'single'",
        "\"double\"",
        "back\\slash",
        "$(touch pwned)",
        "`id`",
        "${HOME}",
        "é☃😀",
        "<script>alert(1)</script>",
        "x\ninstall:\n  root: true",
    ];
    let mut template = tiny();
    template["name"] = json!("yes");
    template["description"] = json!("first\n\nthird: line\n---\n...\n");
    template["capabilities"] = json!(awkward);
    template["variables"] = awkward
        .iter()
        .enumerate()
        .filter(|(_, text)| !text.contains('\n'))
        .map(|(index, text)| {
            json!({ "key": format!("V{index}"), "label": text, "description": text,
                    "default": text, "rules": { "type": "string", "max": 200 } })
        })
        .chain([json!({ "key": "NAME", "label": "Name", "default": "x",
                        "rules": { "type": "string", "max": 8 } })])
        .collect();
    template["config_files"] = json!([{
        "path": "a.json", "parser": "json",
        "set": { "yes": true, "no": false, "word": "true", "number": "25565", "a: b": "- c",
                 "cmd": "$(id)" }
    }]);
    template["install"]["script"] = json!(
        "#!/bin/bash\n\tindented with a tab\n    spaces   \n\necho \"$(touch pwned)\" '{{NAME}}'\n\n\n"
    );

    let first = add(&fleet, &template).await;
    let yaml = first["yaml"].as_str().expect("yaml");

    assert_eq!(parse(yaml), parse(&template.to_string()), "{yaml}");
    assert_eq!(first["template"]["install_root"], false);
    let again = post_yaml(&fleet, yaml, "custom", false).await;
    assert_eq!(again.status, 201, "{again:?}");
    assert_eq!(
        parse(again.json()["yaml"].as_str().expect("yaml")),
        parse(yaml)
    );
}

/// `yaml` with comment lines, full of what JSON has to escape, up to `bytes` in all.
fn padded(yaml: &str, bytes: usize) -> String {
    let mut text = format!("{yaml}\n");
    while text.len() < bytes {
        text.push_str("# \"quoted\" \\ and more \\ \"quoted\"\n");
    }
    text.truncate(bytes);
    text
}

/// A JSON string with every byte of an ASCII `text` as `\u00XX`, six times its size.
pub fn escaped(text: &str) -> String {
    assert!(text.is_ascii());
    let mut json = String::from("\"");
    for byte in text.bytes() {
        json.push_str(&format!("\\u00{byte:02x}"));
    }
    json.push('"');
    json
}

/// A write as the admin with a body of the test's own making.
pub async fn raw(fleet: &Fleet, method: Method, path: &str, body: String) -> Reply {
    let call = Call::new(method, &format!("/api/v1{path}"))
        .origin(ORIGIN)
        .session(&fleet.admin.token)
        .header("content-type", "application/json")
        .body(body);
    fleet.panel.send(call).await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn yaml_may_be_one_mib_and_not_a_byte_more(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let template = tiny().to_string();

    let exact = post_yaml(&fleet, &padded(&template, MIB), "custom", false).await;

    assert_eq!(exact.status, 201, "exactly 1 MiB: {:?}", exact.status);
    let id = exact.json()["template"]["id"].clone();
    let mut next = tiny();
    next["description"] = json!("changed");
    let full = padded(&next.to_string(), MIB);
    let changed = put_yaml(&fleet, &id, &full, false).await;
    assert_eq!(changed.status, 200, "exactly 1 MiB: {:?}", changed.status);
    let id = changed.json()["template"]["id"].clone();
    let before = versions(&fleet).await;

    let over = padded(&template, MIB + 1);
    assert_problem(
        &post_yaml(&fleet, &over, "custom", false).await,
        413,
        "payload_too_large",
    );
    assert_problem(
        &put_yaml(&fleet, &id, &over, false).await,
        413,
        "payload_too_large",
    );
    let huge = padded(&template, 12 * MIB);
    assert_problem(
        &post_yaml(&fleet, &huge, "custom", false).await,
        413,
        "payload_too_large",
    );
    assert_eq!(versions(&fleet).await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn one_mib_of_yaml_is_accepted_however_it_is_escaped(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let yaml = padded(&tiny().to_string(), MIB);
    let body = |yaml: &str| format!("{{\"source\":\"custom\",\"yaml\":{}}}", escaped(yaml));

    let reply = raw(&fleet, Method::POST, "/admin/templates", body(&yaml)).await;

    assert_eq!(reply.status, 201, "{:?}", reply.status);
    let over = padded(&tiny().to_string(), MIB + 1);
    let reply = raw(&fleet, Method::POST, "/admin/templates", body(&over)).await;
    assert_problem(&reply, 413, "payload_too_large");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn other_endpoints_still_refuse_a_large_body(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let body = json!({ "name": "x".repeat(300 * 1024), "public_address": "203.0.113.20" });

    let reply = fleet.post(&fleet.admin, "/admin/nodes", &body).await;

    assert_problem(&reply, 413, "payload_too_large");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_root_install_needs_the_admin_to_accept_it_on_every_save(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let mut rooted = tiny();
    rooted["install"]["root"] = json!(true);
    let before = versions(&fleet).await;

    let reply = post_yaml(&fleet, &rooted.to_string(), "custom", false).await;
    assert_invalid_fields(&reply, &["accept_root"]);
    let body = json!({ "yaml": rooted.to_string(), "source": "egg" });
    let reply = fleet.post(&fleet.admin, "/admin/templates", &body).await;
    assert_invalid_fields(&reply, &["accept_root"]);
    assert_eq!(versions(&fleet).await, before);

    let made = add(&fleet, &rooted).await;
    assert_eq!(made["template"]["install_root"], true);
    assert!(parse(made["yaml"].as_str().expect("yaml")).install.root);
    let id = &made["template"]["id"];
    let before = versions(&fleet).await;

    // Also for a change that leaves root as it is, and for none at all.
    let mut described = rooted.clone();
    described["description"] = json!("changed");
    for yaml in [described.to_string(), rooted.to_string()] {
        assert_invalid_fields(&put_yaml(&fleet, id, &yaml, false).await, &["accept_root"]);
    }
    assert_eq!(versions(&fleet).await, before);
    let next = change(&fleet, id, &described).await;
    assert_eq!(next["template"]["install_root"], true);

    // Turning it off needs nothing, and turning it on again does.
    let plain = put_yaml(&fleet, &next["template"]["id"], &tiny().to_string(), false).await;
    assert_eq!(plain.status, 200, "{plain:?}");
    assert_eq!(plain.json()["template"]["install_root"], false);
    let id = &plain.json()["template"]["id"];
    assert_invalid_fields(
        &put_yaml(&fleet, id, &rooted.to_string(), false).await,
        &["accept_root"],
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn no_spelling_of_root_turns_it_on_unasked(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let base = "schema: kurogane/v1\nname: Root\nsymbol: Rt\nimages: { A: a:1 }\nstartup: run\n\
                stop: { signal: SIGINT, timeout: 5s }\n";
    let install = |more: &str| {
        format!(
            "{base}install:\n  image: a:1\n  entrypoint: sh\n  script: 'true'\n  timeout: 1m\n{more}"
        )
    };
    let spellings = [
        install("  root: True\n"),
        install("  root: TRUE\n"),
        install("  root: yes\n"),
        install("  root: on\n"),
        install("  root: 'true'\n"),
        install("  root: !!bool true\n"),
        install("  \"root\": true\n"),
        install("  root: false\n  root: true\n"),
        format!(
            "{base}capabilities: []\ndescription: &t x\ninstall: {{ image: a:1, entrypoint: sh, script: 'true', timeout: 1m, <<: {{ root: true }} }}\n"
        ),
    ];

    for yaml in &spellings {
        let reply = post_yaml(&fleet, yaml, "custom", false).await;
        if reply.status == 201 {
            // Read as something other than true, which is safe.
            assert_eq!(reply.json()["template"]["install_root"], false, "{yaml}");
            let read = reply.json();
            assert!(!parse(read["yaml"].as_str().expect("yaml")).install.root);
        } else {
            assert_eq!(reply.status, 422, "{yaml}: {reply:?}");
        }
    }
    for template in listed(&fleet).await {
        assert_eq!(template["install_root"], false, "{template}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn saving_makes_a_new_version_and_keeps_the_old_one(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let first = add(&fleet, &tiny()).await;
    let mut template = tiny();
    template["name"] = json!("Tiny two");

    let second = change(&fleet, &first["template"]["id"], &template).await;

    assert_ne!(second["template"]["id"], first["template"]["id"]);
    assert_eq!(second["template"]["slug"], first["template"]["slug"]);
    assert_eq!(second["template"]["version"], 2);
    assert_eq!(second["template"]["name"], "Tiny two");
    assert_eq!(fetch(&fleet, &first["template"]["id"]).await, first);
    assert_eq!(fetch(&fleet, &second["template"]["id"]).await, second);
    let ids: Vec<Value> = listed(&fleet)
        .await
        .iter()
        .map(|template| template["id"].clone())
        .collect();
    assert_eq!(
        ids.len(),
        BUNDLED.len() + 1,
        "those bundled and this: {ids:?}"
    );
    assert!(ids.contains(&second["template"]["id"]));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn saving_what_is_there_adds_no_version(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let first = add(&fleet, &tiny()).await;
    let id = &first["template"]["id"];
    let before = versions(&fleet).await;

    for yaml in [
        first["yaml"].as_str().expect("yaml").to_owned(),
        tiny().to_string(),
        format!("# A comment changes nothing.\n{}", tiny()),
    ] {
        let reply = put_yaml(&fleet, id, &yaml, false).await;
        assert_eq!(reply.status, 200, "{reply:?}");
        assert_eq!(reply.json(), first);
    }
    assert_eq!(versions(&fleet).await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn saving_over_an_older_version_is_a_conflict(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let first = add(&fleet, &tiny()).await;
    let old = &first["template"]["id"];
    let second = change(&fleet, old, &with("/name", json!("Second"))).await;
    let before = versions(&fleet).await;

    for template in [
        with("/name", json!("Third")),
        with("/name", json!("Second")),
        tiny(),
    ] {
        let reply = put_yaml(&fleet, old, &template.to_string(), false).await;
        assert_problem(&reply, 409, "conflict");
    }
    assert_eq!(versions(&fleet).await, before);
    assert_eq!(fetch(&fleet, &second["template"]["id"]).await, second);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_admins_saving_at_once_do_not_overwrite_each_other(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let mut id = add(&fleet, &tiny()).await["template"]["id"].clone();

    for round in 0..10 {
        let ones = with("/description", json!(format!("one {round}"))).to_string();
        let others = with("/description", json!(format!("other {round}"))).to_string();
        let replies = join_all([
            put_yaml(&fleet, &id, &ones, false),
            put_yaml(&fleet, &id, &others, false),
        ])
        .await;

        let mut statuses: Vec<u16> = replies.iter().map(|reply| reply.status.as_u16()).collect();
        statuses.sort_unstable();
        assert_eq!(statuses, [200, 409], "round {round}: {replies:?}");
        let won = replies
            .iter()
            .find(|reply| reply.status == 200)
            .expect("one saved")
            .json();
        assert_eq!(won["template"]["version"], round + 2);
        id = won["template"]["id"].clone();
        assert_eq!(fetch(&fleet, &id).await, won);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_native_template_changes_only_with_the_panel(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let paper = fleet.template().await;
    let details = fetch(&fleet, &paper["id"]).await;
    let yaml = details["yaml"].as_str().expect("yaml");
    let before = versions(&fleet).await;

    let renamed = yaml.replacen("Minecraft (Paper)", "Mine", 1);
    assert_ne!(renamed, yaml);
    for text in [renamed.as_str(), yaml] {
        assert_problem(
            &put_yaml(&fleet, &paper["id"], text, false).await,
            409,
            "conflict",
        );
    }
    assert_problem(&delete(&fleet, &paper["id"]).await, 409, "conflict");
    assert_eq!(versions(&fleet).await, before);
    assert_eq!(fetch(&fleet, &paper["id"]).await, details);

    // The way to change one is to add its YAML as a new template.
    let copy = post_yaml(&fleet, yaml, "custom", false).await;
    assert_eq!(copy.status, 201, "{copy:?}");
    let copy = copy.json();
    assert_eq!(copy["template"]["source"], "custom");
    assert_eq!(copy["template"]["version"], 1);
    assert_ne!(copy["template"]["slug"], paper["slug"]);
    assert_eq!(parse(copy["yaml"].as_str().expect("yaml")), parse(yaml));
    assert_eq!(fleet.template().await["id"], paper["id"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_templates_of_the_same_name_stay_apart(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let one = add(&fleet, &tiny()).await;
    let other = add(&fleet, &tiny()).await;

    assert_ne!(one["template"]["slug"], other["template"]["slug"]);
    assert_eq!(other["template"]["version"], 1);
    assert_eq!(delete(&fleet, &one["template"]["id"]).await.status, 204);
    assert_eq!(fetch(&fleet, &other["template"]["id"]).await, other);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn deleting_removes_every_version(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let first = add(&fleet, &tiny()).await;
    let second = change(
        &fleet,
        &first["template"]["id"],
        &with("/name", json!("Two")),
    )
    .await;

    let reply = delete(&fleet, &second["template"]["id"]).await;

    assert_eq!(reply.status, 204, "{reply:?}");
    assert!(reply.body.is_empty());
    for id in [&first["template"]["id"], &second["template"]["id"]] {
        let path = format!("/admin/templates/{}", id.as_str().expect("id"));
        assert_problem(&fleet.get(&fleet.admin, &path).await, 404, "not_found");
        assert_problem(&delete(&fleet, id).await, 404, "not_found");
    }
    assert_eq!(listed(&fleet).await.len(), BUNDLED.len());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_unknown_template_is_not_found(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let yaml = tiny().to_string();

    for id in [json!(Uuid::now_v7().to_string()), json!("not-a-uuid")] {
        let path = format!("/admin/templates/{}", id.as_str().expect("id"));
        assert_problem(&fleet.get(&fleet.admin, &path).await, 404, "not_found");
        assert_problem(&put_yaml(&fleet, &id, &yaml, false).await, 404, "not_found");
        assert_problem(&delete(&fleet, &id).await, 404, "not_found");
    }
}

/// A server body for any template, with no variables of its own.
pub async fn server_of(fleet: &Fleet, node: Uuid, template: &Value, name: &str) -> Value {
    let mut body = fleet.server_body(node, name).await;
    body["template_id"] = template.clone();
    body["variables"] = json!({});
    body
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn counts_follow_the_servers_on_any_version(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let first = add(&fleet, &tiny()).await["template"]["id"].clone();
    let mut old = Vec::new();
    for name in ["one", "two"] {
        let body = server_of(&fleet, node.id, &first, name).await;
        old.push(fleet.offline_from(&node, &body).await.server);
    }
    let counts = async |id: &Value| {
        let template = fetch(&fleet, id).await["template"].clone();
        (
            template["servers"].as_i64().expect("servers"),
            template["outdated_servers"].as_i64().expect("outdated"),
        )
    };
    assert_eq!(counts(&first).await, (2, 0));

    let second =
        change(&fleet, &first, &with("/name", json!("Two"))).await["template"]["id"].clone();
    assert_eq!(counts(&second).await, (2, 2));
    let body = server_of(&fleet, node.id, &second, "three").await;
    fleet.create(&body).await;

    assert_eq!(counts(&second).await, (3, 2));
    assert_eq!(counts(&first).await, (3, 2), "counts are of the template");
    let listed = listed(&fleet).await;
    let shown = listed
        .iter()
        .find(|template| template["id"] == second)
        .expect("listed");
    assert_eq!(
        (&shown["servers"], &shown["outdated_servers"]),
        (&json!(3), &json!(2))
    );
    assert_eq!(fleet.template().await["servers"], 0);

    let upgrade = json!({ "template_id": second });
    let reply = fleet
        .post(
            &fleet.admin,
            &format!("/servers/{}/upgrade", old[0]),
            &upgrade,
        )
        .await;
    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(counts(&second).await, (3, 1));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_template_with_servers_cannot_be_deleted(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let first = add(&fleet, &tiny()).await["template"]["id"].clone();
    let body = server_of(&fleet, node.id, &first, "kept").await;
    let server = fleet.offline_from(&node, &body).await.server;

    assert_problem(&delete(&fleet, &first).await, 409, "template_in_use");
    // Also while the servers are on an older version than the one named.
    let second =
        change(&fleet, &first, &with("/name", json!("Two"))).await["template"]["id"].clone();
    let before = versions(&fleet).await;
    assert_problem(&delete(&fleet, &second).await, 409, "template_in_use");
    assert_eq!(versions(&fleet).await, before);

    node.accept_deletes(0);
    let reply = fleet.delete_server(&fleet.admin, server, "kept").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    let job = uuid(&reply.json()["job"]["id"]);
    fleet.job_status(job, "succeeded").await;
    assert_eq!(delete(&fleet, &second).await.status, 204);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn deleting_while_a_server_is_being_made_leaves_one_or_the_other(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;

    for round in 0..8 {
        let id = add(&fleet, &tiny()).await["template"]["id"].clone();
        let body = server_of(&fleet, node.id, &id, &format!("race {round}")).await;

        let (created, deleted) = tokio::join!(
            fleet.post(&fleet.admin, "/servers", &body),
            delete(&fleet, &id),
        );

        match (created.status.as_u16(), deleted.status.as_u16()) {
            (202, 409) => assert_problem(&deleted, 409, "template_in_use"),
            (422, 204) => assert_invalid_fields(&created, &["template_id"]),
            _ => panic!("round {round}: {created:?}\n{deleted:?}"),
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn templates_are_paged_newest_first_with_only_the_latest_versions(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let one = add(&fleet, &with("/name", json!("One"))).await["template"]["id"].clone();
    add(&fleet, &with("/name", json!("Two"))).await;
    add(&fleet, &with("/name", json!("Three"))).await;
    change(&fleet, &one, &with("/name", json!("One again"))).await;

    let mut names = Vec::new();
    let mut path = "/admin/templates?limit=2".to_owned();
    loop {
        let page = fleet.read(&path).await;
        let items = page["items"].as_array().expect("items");
        assert!(items.len() <= 2, "{page}");
        names.extend(
            items
                .iter()
                .map(|item| item["name"].as_str().expect("name").to_owned()),
        );
        let Some(cursor) = page["next_cursor"].as_str() else {
            break;
        };
        path = format!("/admin/templates?limit=2&cursor={cursor}");
        assert!(names.len() <= 16, "the pages do not end: {names:?}");
    }

    // The new version of One has the newest ID.
    // The bundled ones were added first, Paper before the others.
    let bundled = [
        "Vanilla", "NeoForge", "Forge", "Quilt", "Fabric", "Purpur", "Paper",
    ]
    .map(|name| format!("Minecraft ({name})"));
    let mut expected = vec!["One again".to_owned(), "Three".into(), "Two".into()];
    expected.extend(bundled);
    assert_eq!(names, expected);
    for (query, field) in [
        ("limit=0", "limit"),
        ("limit=101", "limit"),
        ("cursor=x", "cursor"),
    ] {
        let reply = fleet
            .get(&fleet.admin, &format!("/admin/templates?{query}"))
            .await;
        assert_invalid_fields(&reply, &[field]);
    }
}
