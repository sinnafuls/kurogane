//! Importing Pterodactyl eggs, from `docs/api/templates.md` and the importer's rules in the spec.
//! Every egg is hostile.

use axum::http::Method;
use kurogane_db::PgPool;
use kurogane_proto::v1::{ConfigParser, StopMethod, stop_method};
use kurogane_template::{Signal, Template, Variable};
use serde_json::{Value, json};

use crate::{
    fleet::*,
    support::*,
    templates::{MIB, escaped, parse, post_yaml, raw, server_of, versions},
};

const IMPORT: &str = "/admin/templates/import-egg";

const SCRIPT: &str = "#!/bin/bash\r\ncd /mnt/server\r\necho ok > ok.txt\r\n";

fn variable(name: &str, key: &str, default: &str, rules: Value) -> Value {
    json!({
        "name": name, "description": "", "env_variable": key, "default_value": default,
        "user_viewable": true, "user_editable": true, "rules": rules, "field_type": "text"
    })
}

/// A `PTDL_v2` egg with each config parser and both styles of placeholder.
pub fn egg() -> Value {
    let files = json!({
        "server.properties": { "parser": "properties", "find": {
            "server-port": "{{server.build.default.port}}",
            "motd": "{{server.build.env.SERVER_NAME}}",
            "max-players": "{{env.MAX_PLAYERS}}",
            "server-ip": "0.0.0.0"
        } },
        "config/settings.yml": { "parser": "yaml", "find": {
            "listeners[0].port": "{{server.allocations.default.port}}",
            "listeners[0].name": "{{server.environment.SERVER_NAME}}"
        } },
        "config.json": { "parser": "json", "find": {
            "net.port": "{{server.build.default.port}}",
            "net.enabled": true
        } },
        "conf.ini": { "parser": "ini", "find": { "Server.Port": "{{server.build.default.port}}" } },
        "settings.xml": { "parser": "xml", "find": {
            "Settings.Ip": "{{server.build.default.ip}}"
        } },
        "start.cfg": { "parser": "file", "find": {
            "hostname": "hostname \"{{server.build.env.SERVER_NAME}}\""
        } }
    });
    let mut players = variable(
        "Players",
        "MAX_PLAYERS",
        "10",
        json!("required|integer|between:1,64"),
    );
    players["user_editable"] = json!(false);
    let mut secret = variable(
        "Admin password",
        "ADMIN_PASSWORD",
        "",
        json!("nullable|string|max:32"),
    );
    secret["user_viewable"] = json!(false);
    secret["user_editable"] = json!(false);
    let mut name = variable(
        "Server name",
        "SERVER_NAME",
        "My server",
        json!("required|string|max:20"),
    );
    name["description"] = json!("Shown in lists");
    json!({
        "_comment": "DO NOT EDIT: FILE GENERATED AUTOMATICALLY BY PTERODACTYL PANEL",
        "meta": { "version": "PTDL_v2", "update_url": null },
        "exported_at": "2026-01-01T00:00:00+00:00",
        "name": "Tiny Game",
        "author": "someone@example.test",
        "description": "A game for tests",
        "features": null,
        // Not in alphabetical order: the first one written is the default.
        "docker_images": {
            "Yolk 21": "example.test/yolk:21",
            "Yolk 17": "example.test/yolk:17",
            "Yolk 8": "example.test/yolk:8"
        },
        "file_denylist": [],
        "startup": "./server -port {{server.build.default.port}} -name \"{{SERVER_NAME}}\" \
                    -max {{server.build.env.MAX_PLAYERS}} -mem {{SERVER_MEMORY}}",
        "config": {
            "files": files.to_string(),
            "startup": json!({ "done": "ready to play" }).to_string(),
            "logs": "{}",
            "stop": "^C"
        },
        "scripts": { "installation": {
            "script": SCRIPT, "container": "example.test/installer:1", "entrypoint": "bash"
        } },
        "variables": [name, players, secret]
    })
}

async fn import_text(fleet: &Fleet, text: &str) -> Reply {
    fleet
        .post(&fleet.admin, IMPORT, &json!({ "egg": text }))
        .await
}

/// The images of [`egg`] in the order its text has them. A `Value` sorts them, and the first one
/// written is the default.
const IMAGES: &str = concat!(
    r#"{"Yolk 21":"example.test/yolk:21","#,
    r#""Yolk 17":"example.test/yolk:17","#,
    r#""Yolk 8":"example.test/yolk:8"}"#
);

fn written(egg: &Value) -> String {
    let text = egg.to_string();
    match egg.get("docker_images") {
        Some(images) if *images == self::egg()["docker_images"] => {
            text.replace(&images.to_string(), IMAGES)
        }
        _ => text,
    }
}

/// Imports an egg that has to be accepted.
async fn import(fleet: &Fleet, egg: &Value) -> Value {
    let reply = import_text(fleet, &written(egg)).await;
    assert_eq!(reply.status, 200, "import: {reply:?}");
    reply.json()
}

fn template_of(import: &Value) -> Template {
    parse(import["yaml"].as_str().expect("yaml"))
}

fn report(import: &Value) -> &[Value] {
    import["report"].as_array().expect("report")
}

/// The items an admin has to look at.
fn doubts(import: &Value) -> Vec<&Value> {
    report(import)
        .iter()
        .filter(|item| item["outcome"] != "converted")
        .collect()
}

/// Whether an item says `text` in any of its sentences or names it as its field.
fn mentions(item: &Value, text: &str) -> bool {
    ["title", "detail", "field"].iter().any(|member| {
        item[*member]
            .as_str()
            .is_some_and(|value| value.to_lowercase().contains(&text.to_lowercase()))
    })
}

fn find<'a>(template: &'a Template, key: &str) -> &'a Variable {
    template
        .variables
        .iter()
        .find(|variable| variable.key == key)
        .unwrap_or_else(|| panic!("no variable {key} in {:?}", template.variables))
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_egg_becomes_a_template_and_nothing_is_stored(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let before = versions(&fleet).await;

    let got = import(&fleet, &egg()).await;

    let mut members: Vec<&str> = got
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    members.sort_unstable();
    assert_eq!(members, ["format", "name", "report", "symbol", "yaml"]);
    assert_eq!(got["name"], "Tiny Game");
    assert_eq!(got["format"], "PTDL_v2");
    assert_eq!(versions(&fleet).await, before);

    let template = template_of(&got);
    assert_eq!(template.name, "Tiny Game");
    assert_eq!(got["symbol"], template.symbol.as_str());
    assert_eq!(template.symbol.chars().count(), 2);
    assert_eq!(template.description, "A game for tests");
    assert_eq!(
        template.images.0,
        [
            ("Yolk 21".into(), "example.test/yolk:21".into()),
            ("Yolk 17".into(), "example.test/yolk:17".into()),
            ("Yolk 8".into(), "example.test/yolk:8".into()),
        ]
    );
    assert_eq!(
        template.startup,
        "./server -port {{SERVER_PORT}} -name \"{{SERVER_NAME}}\" -max {{MAX_PLAYERS}} \
         -mem {{SERVER_MEMORY}}"
    );
    assert_eq!(
        template.ready.as_ref().expect("ready").contains,
        ["ready to play"]
    );
    assert_eq!(template.stop.signal, Some(Signal::Int));
    assert_eq!(template.stop.command, None);
    assert_eq!(template.install.image, "example.test/installer:1");
    assert_eq!(template.install.entrypoint, "bash");
    // As Wings does: a shell cannot run lines that end in a carriage return.
    assert_eq!(template.install.script, SCRIPT.replace("\r\n", "\n"));
    assert!(!template.install.root);

    let name = find(&template, "SERVER_NAME");
    assert_eq!(name.label, "Server name");
    assert_eq!(name.description, "Shown in lists");
    assert_eq!(name.default, "My server");
    assert!(name.editable && !name.hidden);
    let players = find(&template, "MAX_PLAYERS");
    assert!(!players.editable && !players.hidden);
    assert_eq!(players.default, "10");
    let secret = find(&template, "ADMIN_PASSWORD");
    assert!(!secret.editable && secret.hidden);
    assert_eq!(secret.check(""), Ok(()));
    assert_eq!(template.variables.len(), 3);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn every_item_of_the_report_is_complete(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let got = import(&fleet, &egg()).await;

    assert!(!report(&got).is_empty(), "an import ends with a list");
    for item in report(&got) {
        let mut members: Vec<&str> = item
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        members.sort_unstable();
        assert_eq!(members, ["detail", "field", "outcome", "title"], "{item}");
        assert!(
            ["converted", "review", "dropped"]
                .contains(&item["outcome"].as_str().expect("outcome")),
            "{item}"
        );
        for member in ["title", "detail"] {
            assert!(
                item[member].as_str().is_some_and(|text| !text.is_empty()),
                "{item}"
            );
        }
        assert!(
            item["field"].is_null() || item["field"].is_string(),
            "{item}"
        );
    }
    assert!(
        report(&got)
            .iter()
            .any(|item| item["outcome"] == "converted"),
        "{got}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_made_from_an_imported_egg_gets_what_the_egg_said(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let got = import(&fleet, &egg()).await;
    let yaml = got["yaml"].as_str().expect("yaml");
    let made = post_yaml(&fleet, yaml, "egg", false).await;
    assert_eq!(made.status, 201, "the YAML is taken as it is: {made:?}");
    let id = made.json()["template"]["id"].clone();
    assert_eq!(made.json()["template"]["source"], "egg");
    let mut body = server_of(&fleet, node.id, &id, "tiny").await;
    // Must reach the node as text, and never be filled into the command.
    body["variables"] = json!({ "SERVER_NAME": "$(touch pwned)" });

    let server = fleet.create(&body).await.server;

    let spec = node.spec_before(server, "install", 1).await;
    assert_eq!(spec.image, "example.test/yolk:21");
    assert_eq!(
        spec.startup,
        "./server -port {{SERVER_PORT}} -name \"{{SERVER_NAME}}\" -max {{MAX_PLAYERS}} \
         -mem {{SERVER_MEMORY}}"
    );
    for (key, value) in [
        ("SERVER_NAME", "$(touch pwned)"),
        ("MAX_PLAYERS", "10"),
        ("ADMIN_PASSWORD", ""),
        ("SERVER_PORT", "25640"),
        ("SERVER_MEMORY", "2048"),
    ] {
        assert_eq!(
            spec.environment.get(key).map(String::as_str),
            Some(value),
            "{key}"
        );
    }
    assert_eq!(spec.ready_contains, ["ready to play"]);
    assert!(
        matches!(
            &spec.stop,
            Some(StopMethod { method: Some(stop_method::Method::Signal(signal)), .. })
                if signal == "SIGINT"
        ),
        "{:?}",
        spec.stop
    );
    let install = spec.install.as_ref().expect("install");
    assert_eq!(install.image, "example.test/installer:1");
    assert_eq!(install.script, SCRIPT.replace("\r\n", "\n"));
    assert!(!install.root);

    let file = |path: &str| {
        spec.config_files
            .iter()
            .find(|file| file.path == path)
            .unwrap_or_else(|| panic!("no {path} in {:?}", spec.config_files))
    };
    for (path, parser, key, value) in [
        (
            "server.properties",
            ConfigParser::Properties,
            "server-port",
            "25640",
        ),
        (
            "server.properties",
            ConfigParser::Properties,
            "motd",
            "$(touch pwned)",
        ),
        (
            "server.properties",
            ConfigParser::Properties,
            "max-players",
            "10",
        ),
        (
            "server.properties",
            ConfigParser::Properties,
            "server-ip",
            "0.0.0.0",
        ),
        (
            "config/settings.yml",
            ConfigParser::Yaml,
            "listeners[0].port",
            "25640",
        ),
        (
            "config/settings.yml",
            ConfigParser::Yaml,
            "listeners[0].name",
            "$(touch pwned)",
        ),
        ("config.json", ConfigParser::Json, "net.port", "25640"),
        ("config.json", ConfigParser::Json, "net.enabled", "true"),
        ("conf.ini", ConfigParser::Ini, "Server.Port", "25640"),
        ("settings.xml", ConfigParser::Xml, "Settings.Ip", "0.0.0.0"),
        (
            "start.cfg",
            ConfigParser::File,
            "hostname",
            "hostname \"$(touch pwned)\"",
        ),
    ] {
        let file = file(path);
        assert_eq!(file.parser(), parser, "{path}");
        assert_eq!(
            file.set.get(key).map(String::as_str),
            Some(value),
            "{path}: {key}"
        );
    }
    assert_eq!(file("config.json").booleans, ["net.enabled"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_egg_with_the_eula_feature_makes_people_accept_it(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let mut asking = egg();
    asking["features"] = json!(["eula"]);

    let got = import(&fleet, &asking).await;

    let template = template_of(&got);
    let eula = find(&template, "EULA");
    assert_eq!(eula.default, "false", "nobody accepts it for them");
    assert!(eula.editable && !eula.hidden);
    assert!(eula.check("true").is_ok());
    assert!(eula.check("false").is_err());
    let made = post_yaml(&fleet, got["yaml"].as_str().expect("yaml"), "egg", false).await;
    assert_eq!(made.status, 201, "{made:?}");
    let id = made.json()["template"]["id"].clone();
    let mut body = server_of(&fleet, node.id, &id, "tiny").await;
    for variables in [json!({}), json!({ "EULA": "false" })] {
        body["variables"] = variables;
        let reply = fleet.post(&fleet.admin, "/servers", &body).await;
        assert_invalid_fields(&reply, &["variables.EULA"]);
    }
    body["variables"] = json!({ "EULA": "true" });
    let server = fleet.create(&body).await.server;
    let spec = node.spec_before(server, "install", 1).await;
    let file = spec
        .config_files
        .iter()
        .find(|file| file.path == "eula.txt")
        .unwrap_or_else(|| panic!("no eula.txt in {:?}", spec.config_files));
    assert_eq!(file.set.get("eula").map(String::as_str), Some("true"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_older_format_is_read_too(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let mut old = egg();
    old["meta"]["version"] = json!("PTDL_v1");
    old.as_object_mut().expect("object").remove("docker_images");

    for (member, value, images) in [
        (
            "images",
            json!(["example.test/yolk:b", "example.test/yolk:a"]),
            vec!["example.test/yolk:b", "example.test/yolk:a"],
        ),
        (
            "image",
            json!("example.test/yolk:one"),
            vec!["example.test/yolk:one"],
        ),
    ] {
        let mut egg = old.clone();
        egg[member] = value;

        let got = import(&fleet, &egg).await;

        assert_eq!(got["format"], "PTDL_v1");
        let template = template_of(&got);
        let listed: Vec<&str> = template
            .images
            .0
            .iter()
            .map(|(_, image)| image.as_str())
            .collect();
        assert_eq!(listed, images, "{member}");
        assert_eq!(template.variables.len(), 3);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_stop_that_is_not_ctrl_c_is_typed_into_the_console(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    for (stop, command, signal) in [
        ("^C", None, Some(Signal::Int)),
        ("^c", None, Some(Signal::Int)),
        ("stop", Some("stop"), None),
        ("/quit", Some("/quit"), None),
        ("shutdown now", Some("shutdown now"), None),
    ] {
        let mut egg = egg();
        egg["config"]["stop"] = json!(stop);
        let template = template_of(&import(&fleet, &egg).await);
        assert_eq!(template.stop.command.as_deref(), command, "{stop}");
        assert_eq!(template.stop.signal, signal, "{stop}");
    }
    // Found in about a hundred community eggs. Never typed into a console without saying so.
    let mut egg = egg();
    egg["config"]["stop"] = json!("^^C");
    let got = import(&fleet, &egg).await;
    assert!(
        template_of(&got).stop.signal == Some(Signal::Int) || !doubts(&got).is_empty(),
        "{got}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn every_text_that_means_ready_is_kept(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let mut egg = egg();
    egg["config"]["startup"] =
        json!(json!({ "done": ["Done (", ")! For help"], "userInteraction": [] }).to_string());

    let template = template_of(&import(&fleet, &egg).await);

    assert_eq!(
        template.ready.expect("ready").contains,
        ["Done (", ")! For help"]
    );
}

/// The Laravel rules of one variable, its default, and values they allow and refuse.
type Rule = (
    Value,
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);

fn common_rules() -> Vec<Rule> {
    vec![
        (
            json!("required|string|max:5"),
            "a",
            &["abcde"],
            &["", "abcdef"],
        ),
        (json!("nullable|string|max:5"), "", &["abc"], &["abcdef"]),
        (
            json!("required|string|min:3|max:8"),
            "abc",
            &["abcdefgh"],
            &["ab", "abcdefghi"],
        ),
        (
            json!("required|string|between:2,4"),
            "ab",
            &["abcd"],
            &["a", "abcde"],
        ),
        (
            json!("required|integer"),
            "0",
            &["-3", "123456"],
            &["1.5", "x", ""],
        ),
        (
            json!("required|integer|min:5|max:10"),
            "5",
            &["10"],
            &["4", "11"],
        ),
        (
            json!("required|integer|between:1,64"),
            "1",
            &["64"],
            &["0", "65"],
        ),
        (
            json!("required|integer|max:10"),
            "3",
            &["10"],
            &["11", "abc"],
        ),
        (json!("nullable|integer"), "", &["5"], &["x"]),
        (
            json!("required|numeric|between:0,1"),
            "0.5",
            &["0", "1"],
            &["2", "x"],
        ),
        (json!("required|numeric|min:1"), "1", &["2.5"], &["0.5"]),
        (json!("required|boolean"), "1", &["0"], &["2", "yes"]),
        (
            json!("required|in:easy,normal,hard"),
            "easy",
            &["hard"],
            &["extreme", ""],
        ),
        (
            json!("required|string|in:true,false"),
            "true",
            &["false"],
            &["yes"],
        ),
        (
            json!("required|regex:/^[a-z]{3}$/"),
            "abc",
            &["xyz"],
            &["ab", "ABC"],
        ),
        (
            json!("required|string|regex:/^\\d+\\.\\d+$/"),
            "1.2",
            &["10.20"],
            &["1", "a.b"],
        ),
        (
            json!(["required", "string", "max:4"]),
            "ab",
            &["abcd"],
            &["abcde"],
        ),
        (
            json!(["required", "regex:/^(a|b)$/"]),
            "a",
            &["b"],
            &["c", "ab"],
        ),
    ]
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_common_validation_rules_allow_and_refuse_the_same_values(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let rules = common_rules();
    let mut egg = egg();
    egg["config"]["files"] = json!("{}");
    egg["startup"] = json!("./server");
    egg["variables"] = rules
        .iter()
        .enumerate()
        .map(|(index, (rules, default, ..))| {
            variable("V", &format!("V{index}"), default, rules.clone())
        })
        .collect();

    let template = template_of(&import(&fleet, &egg).await);

    let mut wrong = Vec::new();
    for (index, (rules, default, allowed, refused)) in rules.iter().enumerate() {
        let variable = find(&template, &format!("V{index}"));
        for value in allowed.iter().chain([default]) {
            if variable.check(value).is_err() {
                wrong.push(format!("{rules} refuses {value:?}: {:?}", variable.rules));
            }
        }
        for value in *refused {
            if variable.check(value).is_ok() {
                wrong.push(format!("{rules} allows {value:?}: {:?}", variable.rules));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_rule_that_is_not_understood_is_listed_for_review(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    for (rules, name) in [
        ("required|string|frobnicate:3", "frobnicate"),
        ("required|string|not_in:a,b", "not_in"),
    ] {
        let mut egg = egg();
        egg["variables"]
            .as_array_mut()
            .expect("variables")
            .push(variable("Odd", "ODD", "server.jar", json!(rules)));

        let got = import(&fleet, &egg).await;

        template_of(&got);
        assert!(
            doubts(&got)
                .iter()
                .any(|item| item["field"] == "variables.ODD.rules" && mentions(item, name)),
            "{rules}: {got}"
        );
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_rule_that_cannot_be_kept_as_it_was_is_never_dropped_silently(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    // What Laravel allows, and a value that it refuses.
    for (rules, default, allowed, refused) in [
        (
            "required|string|ends_with:.jar",
            "server.jar",
            "other.jar",
            "server.zip",
        ),
        ("required|regex:/^[a-z]+$/i", "abc", "ABC", "123"),
        ("required|alpha_num|max:8", "ab12", "cd34", "a b"),
        ("required|alpha_dash|max:16", "a-b_c", "x-1", "a b"),
        ("required|digits_between:1,5", "123", "1", "abc"),
        (
            "required|url",
            "https://example.test/x",
            "http://example.test",
            "nonsense",
        ),
        ("required|regex:/((a{1000}){1000}){1000}/", "a", "a", "b"),
    ] {
        let mut egg = egg();
        egg["variables"]
            .as_array_mut()
            .expect("variables")
            .push(variable("Odd", "ODD", default, json!(rules)));

        let got = import(&fleet, &egg).await;

        let template = template_of(&got);
        let odd = find(&template, "ODD");
        let same = odd.check(allowed).is_ok() && odd.check(refused).is_err();
        assert!(
            same || doubts(&got)
                .iter()
                .any(|item| item["field"] == "variables.ODD.rules"),
            "{rules} became {:?} and the report says nothing: {got}",
            odd.rules
        );
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_the_template_cannot_hold_is_listed(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let plain = import(&fleet, &egg()).await;
    let added = |got: &Value| -> Vec<Value> {
        report(got)
            .iter()
            .filter(|item| !report(&plain).contains(item))
            .cloned()
            .collect()
    };

    for (pointer, value) in [
        ("/file_denylist", json!(["secret.key", "*.db"])),
        ("/meta/update_url", json!("https://example.test/egg.json")),
        (
            "/config/logs",
            json!(json!({ "custom": true, "location": "logs/latest.log" }).to_string()),
        ),
        ("/features", json!(["eula", "java_version"])),
    ] {
        let mut egg = egg();
        *egg.pointer_mut(pointer).expect("a member") = value;
        let got = import(&fleet, &egg).await;
        assert!(
            !added(&got).is_empty(),
            "{pointer} is not accounted for: {got}"
        );
    }

    let mut unknown = egg();
    unknown["zz_custom_member"] = json!({ "a": 1 });
    let got = import(&fleet, &unknown).await;
    assert!(
        doubts(&got)
            .iter()
            .any(|item| mentions(item, "zz_custom_member")),
        "{got}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_the_config_files_cannot_express_is_listed(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let cases = [
        // A replacement that only applies to one old value, as proxies use.
        json!({ "config.yml": { "parser": "yaml", "find": {
            "servers.*.address": { "127.0.0.1": "{{config.docker.interface}}" }
        } } }),
        json!({ "a.properties": { "parser": "properties", "find": {
            "host": "{{config.docker.interface}}"
        } } }),
        json!({ "a.toml": { "parser": "toml", "find": { "port": "1" } } }),
        json!({ "../../etc/passwd": { "parser": "file", "find": { "root": "x" } } }),
    ];

    for files in cases {
        let mut egg = egg();
        egg["config"]["files"] = json!(files.to_string());

        let got = import(&fleet, &egg).await;

        let template = template_of(&got);
        for file in &template.config_files {
            assert!(!file.path.contains(".."), "{:?}", file.path);
        }
        assert!(!doubts(&got).is_empty(), "{files}: {got}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_config_file_path_stays_inside_the_servers_directory(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let mut egg = egg();
    // Eggs often begin a path with `/`, which Wings reads as the server's directory.
    let files = json!({ "/etc/passwd": { "parser": "file", "find": { "root": "x" } } });
    egg["config"]["files"] = json!(files.to_string());

    let template = template_of(&import(&fleet, &egg).await);

    let paths: Vec<&str> = template
        .config_files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(paths, ["etc/passwd"]);
}

/// Imports [`egg`] with one part of the wrong kind. It has to have a doubt of its own about
/// that part, naming `what`, and give YAML that is taken as it stands.
async fn odd_part(fleet: &Fleet, pointer: &str, value: Value, what: &str) -> Template {
    let mut plain = egg();
    // Nothing in these names a variable, so that leaving one out breaks nothing else.
    plain["config"]["files"] = json!("{}");
    plain["startup"] = json!("./server");
    let mut odd = plain.clone();
    *odd.pointer_mut(pointer).expect("a member") = value;
    let usual = import(fleet, &plain).await;

    let got = import(fleet, &odd).await;

    assert!(
        doubts(&got)
            .iter()
            .any(|item| !report(&usual).contains(item) && mentions(item, what)),
        "{pointer}: no doubt of its own about {what}: {got}"
    );
    let yaml = got["yaml"].as_str().expect("yaml");
    let made = post_yaml(fleet, yaml, "egg", false).await;
    assert_eq!(made.status, 201, "{pointer}: {made:?}\n{yaml}");
    template_of(&got)
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_name_that_is_not_text_is_listed_and_another_given(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let template = odd_part(&fleet, "/name", json!(5), "name").await;

    assert!(!template.name.is_empty());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn variables_that_are_not_a_list_are_listed_and_left_out(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let template = odd_part(&fleet, "/variables", json!({ "a": 1 }), "variables").await;

    assert!(template.variables.is_empty());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_variable_that_is_not_an_object_is_listed_and_the_others_kept(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let template = odd_part(
        &fleet,
        "/variables/0",
        json!("SERVER_NAME"),
        "not an object",
    )
    .await;

    let keys: Vec<&str> = template
        .variables
        .iter()
        .map(|variable| variable.key.as_str())
        .collect();
    assert_eq!(keys, ["MAX_PLAYERS", "ADMIN_PASSWORD"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn images_written_as_one_text_are_listed(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let value = json!("example.test/yolk:1");
    let template = odd_part(&fleet, "/docker_images", value, "image").await;

    assert_eq!(template.images.default_image(), "example.test/yolk:1");
    assert_eq!(template.images.0.len(), 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_variable_the_template_cannot_name_is_listed(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    for key in [
        "maxplayers",
        "SERVER_PORT",
        "SERVER_MEMORY",
        "STARTUP",
        "HOME",
        "A B",
        "X}}",
    ] {
        let mut egg = egg();
        egg["variables"]
            .as_array_mut()
            .expect("variables")
            .push(variable(
                "Odd one",
                key,
                "1",
                json!("required|string|max:8"),
            ));

        let got = import(&fleet, &egg).await;

        template_of(&got);
        assert!(
            report(&got)
                .iter()
                .any(|item| mentions(item, key) || mentions(item, "Odd one")),
            "{key}: {got}"
        );
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_script_that_needs_root_is_said_so_and_root_stays_off(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    for script in [
        "#!/bin/bash\napt-get update\napt-get install -y libstdc++6\n",
        "#!/bin/bash\napt update && apt -y install curl\n",
        "#!/bin/ash\napk add --no-cache curl\n",
    ] {
        let mut egg = egg();
        egg["scripts"]["installation"]["script"] = json!(script);

        let got = import(&fleet, &egg).await;

        assert!(!template_of(&got).install.root, "{script}");
        assert!(
            report(&got)
                .iter()
                .any(|item| item["outcome"] == "review" && mentions(item, "root")),
            "{script}: {got}"
        );
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_egg_that_asks_for_a_privileged_install_is_refused(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let before = versions(&fleet).await;

    for key in ["script_is_privileged", "privileged"] {
        for inside in ["", "/scripts/installation"] {
            let mut asking = egg();
            asking.pointer_mut(inside).expect("object")[key] = json!(true);
            let reply = import_text(&fleet, &asking.to_string()).await;
            assert_invalid_fields(&reply, &["egg"]);

            let mut not_asking = egg();
            not_asking.pointer_mut(inside).expect("object")[key] = json!(false);
            let got = import(&fleet, &not_asking).await;
            assert!(!template_of(&got).install.root, "{inside}/{key}");
        }
    }
    assert_eq!(versions(&fleet).await, before);
}

fn changed(pointer: &str, value: Value) -> String {
    let mut egg = egg();
    *egg.pointer_mut(pointer)
        .unwrap_or_else(|| panic!("no {pointer}")) = value;
    egg.to_string()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_egg_that_cannot_be_read_is_a_problem_with_egg(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let whole = egg().to_string();
    let mut no_meta = egg();
    no_meta.as_object_mut().expect("object").remove("meta");
    let mut no_images = egg();
    no_images
        .as_object_mut()
        .expect("object")
        .remove("docker_images");

    let unreadable = [
        String::new(),
        "not an egg".to_owned(),
        whole[..whole.len() / 2].to_owned(),
        format!("{whole} {whole}"),
        "[]".to_owned(),
        "42".to_owned(),
        "null".to_owned(),
        "{}".to_owned(),
        no_meta.to_string(),
        no_images.to_string(),
        changed("/meta/version", json!("PTDL_v3")),
        changed("/docker_images", json!({})),
        "[".repeat(200_000),
        format!("{}{}", "{\"a\":".repeat(50_000), "}".repeat(50_000)),
    ];
    for text in &unreadable {
        let reply = import_text(&fleet, text).await;
        assert_eq!(
            reply.status,
            422,
            "{}…: {reply:?}",
            text.chars().take(200).collect::<String>()
        );
        assert_invalid_fields(&reply, &["egg"]);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn hostile_texts_in_an_egg_change_nothing_but_the_texts(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let before = versions(&fleet).await;
    let injection = "x\"\ninstall:\n  root: true\n---\n# ";
    let script = "#!/bin/bash\n\techo '---'\n# \"quoted\" \\ é☃\nroot: true\n";
    let mut hostile = egg();
    hostile["name"] = json!(injection);
    hostile["description"] = json!(format!("<script>alert(1)</script> {injection}"));
    hostile["variables"][0]["name"] = json!(injection);
    hostile["variables"][0]["description"] = json!(injection);
    hostile["variables"][0]["default_value"] = json!("*a &b !!x: {y}");
    hostile["scripts"]["installation"]["script"] = json!(script);

    let reply = import_text(&fleet, &hostile.to_string()).await;

    // Either refused, or taken as the texts they are.
    if reply.status == 200 {
        let got = reply.json();
        let template = template_of(&got);
        assert!(!template.install.root, "{got}");
        assert_eq!(template.install.script, script);
        assert_eq!(find(&template, "SERVER_NAME").default, "*a &b !!x: {y}");
    } else {
        assert_invalid_fields(&reply, &["egg"]);
    }
    assert_eq!(versions(&fleet).await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_odd_egg_is_answered_and_never_makes_a_root_template(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let before = versions(&fleet).await;
    let many: Value = (0..3000)
        .map(|index| variable("V", &format!("V{index}"), "1", json!("required|string")))
        .collect();
    let twice = json!([egg()["variables"][0], egg()["variables"][0]]);

    let odd = [
        changed("/name", json!("")),
        changed("/name", json!("\u{0000}\u{202e}")),
        changed("/name", json!("n".repeat(100_000))),
        changed("/startup", json!("")),
        changed(
            "/startup",
            json!("run {{NOTHING}} {{server.build.env.MISSING}} {{"),
        ),
        changed("/config/files", json!("not json")),
        changed("/config/files", json!("[".repeat(100_000))),
        changed("/config/files", json!("{\"a\": 5}")),
        changed("/config/startup", json!("nonsense")),
        changed("/config/stop", json!("")),
        changed("/scripts/installation/container", json!("")),
        changed("/scripts/installation/script", json!(null)),
        changed("/variables", many),
        changed("/variables", twice),
        changed(
            "/variables/0/rules",
            json!(format!("required|{}", "in:a|".repeat(20_000))),
        ),
        changed(
            "/variables/0/rules",
            json!("max:99999999999999999999|min:-1|between:a,b"),
        ),
        changed("/variables/0/rules", json!("integer|between:64,1")),
        changed("/docker_images", json!({ "a": "has spaces\nand lines" })),
    ];
    for text in &odd {
        let start: String = text.chars().take(300).collect();
        let reply = import_text(&fleet, text).await;
        if reply.status == 200 {
            let got = reply.json();
            let yaml = got["yaml"].as_str().expect("yaml");
            match kurogane_template::Template::from_yaml(yaml, |script| Some(script.to_owned())) {
                Ok(template) => assert!(!template.install.root, "{start}"),
                // YAML that cannot be saved as it is has to say what to look at.
                Err(error) => assert!(
                    !doubts(&got).is_empty(),
                    "{start}: {error}, and the report has no doubts"
                ),
            }
        } else {
            assert_eq!(reply.status, 422, "{start}: {reply:?}");
            assert_invalid_fields(&reply, &["egg"]);
        }
    }
    assert_eq!(versions(&fleet).await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_egg_may_be_one_mib_and_not_a_byte_more(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let mut text = egg().to_string();
    text.push_str(&"\n".repeat(MIB - text.len()));

    let exact = import_text(&fleet, &text).await;

    assert_eq!(exact.status, 200, "exactly 1 MiB: {:?}", exact.status);
    // Six bytes of JSON for each byte of the egg, which is as large as it gets.
    let body = format!("{{\"egg\":{}}}", escaped(&text));
    let reply = raw(&fleet, Method::POST, IMPORT, body).await;
    assert_eq!(reply.status, 200, "1 MiB, escaped: {:?}", reply.status);
    text.push('\n');
    assert_problem(&import_text(&fleet, &text).await, 413, "payload_too_large");
    text.push_str(&" ".repeat(12 * MIB));
    assert_problem(&import_text(&fleet, &text).await, 413, "payload_too_large");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_body_without_the_eggs_text_is_a_bad_request(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    for body in [json!({}), json!({ "egg": 5 }), json!({ "egg": egg() })] {
        let reply = fleet.post(&fleet.admin, IMPORT, &body).await;
        assert_problem(&reply, 400, "bad_request");
    }
    let call = Call::new(Method::POST, &format!("/api/v1{IMPORT}"))
        .origin(ORIGIN)
        .session(&fleet.admin.token)
        .body(egg().to_string());
    assert_problem(&fleet.panel.send(call).await, 415, "unsupported_media_type");
}
