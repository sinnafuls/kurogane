use axum::http::{Method, StatusCode};
use kurogane_db::{PgPool, servers};
use kurogane_proto::v1::{ServerState, command::Action};
use kurogane_template::BUNDLED;
use serde_json::{Value, json};
use uuid::Uuid;

use super::testing::{Caller, FakeNode, ORIGIN, Panel, Reply, status};

const TEMPLATES: &str = "/api/v1/admin/templates";
const IMPORT: &str = "/api/v1/admin/templates/import-egg";
const HEADERS: [(&str, &str); 2] = [("origin", ORIGIN), ("content-type", "application/json")];

/// A template with one variable of each kind of access.
pub(super) const GAME: &str = r#"
schema: kurogane/v1
name: Game
symbol: Ga
images: { First: a:1, Second: b:1 }
startup: run {{NAME}} {{SERVER_IP}} {{SERVER_PORT}}
stop: { command: stop, timeout: 5s }
install: { image: a:1, entrypoint: sh, script: "echo one", timeout: 1m }
variables:
  - { key: NAME, label: Name, default: world, editable: true, rules: { type: string, max: 10 } }
  - { key: FIXED, label: Fixed, default: here, rules: { type: string, max: 10 } }
  - { key: SECRET, label: Secret, default: s3cret, editable: true, hidden: true, rules: { type: string, max: 10 } }
"#;

pub(super) async fn add(panel: &Panel, admin: &Caller, yaml: &str) -> Uuid {
    panel
        .post(
            TEMPLATES,
            admin,
            json!({ "yaml": yaml, "source": "custom" }),
        )
        .await
        .ok(201);
    sqlx::query_scalar("SELECT id FROM templates ORDER BY id DESC LIMIT 1")
        .fetch_one(&panel.db)
        .await
        .expect("template")
}

pub(super) async fn put(panel: &Panel, admin: &Caller, id: Uuid, yaml: &str) -> Reply {
    let path = format!("{TEMPLATES}/{id}");
    panel
        .send(Method::PUT, &path, admin, json!({ "yaml": yaml }))
        .await
}

async fn remove(panel: &Panel, caller: &Caller, id: Uuid) -> Reply {
    let path = format!("{TEMPLATES}/{id}");
    panel.send(Method::DELETE, &path, caller, Value::Null).await
}

/// A server on `template`, with the template's defaults.
pub(super) async fn server_on(panel: &Panel, owner: &Caller, node: Uuid, template: Uuid) -> Uuid {
    let server = panel.server(owner, node, "offline", "offline").await;
    sqlx::query("UPDATE servers SET template_id = $2, image = 'a:1' WHERE id = $1")
        .bind(server)
        .bind(template)
        .execute(&panel.db)
        .await
        .expect("moved");
    sqlx::query("DELETE FROM server_variables WHERE server_id = $1")
        .bind(server)
        .execute(&panel.db)
        .await
        .expect("cleared");
    server
}

fn bundled() -> i64 {
    BUNDLED.len() as i64
}

async fn count(db: &PgPool, query: &'static str) -> i64 {
    sqlx::query_scalar(query)
        .fetch_one(db)
        .await
        .expect("count")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn templates_are_made_changed_and_deleted_by_version(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;

    let body = json!({ "yaml": GAME, "source": "egg" });
    let made = panel.post(TEMPLATES, &admin, body).await;
    let template = made.ok(201)["template"].clone();
    assert_eq!(template["source"], "egg");
    assert_eq!(template["version"], 1);
    assert_eq!(template["install_root"], false);
    assert_eq!(
        template["images"][0],
        json!({ "label": "First", "image": "a:1" })
    );
    assert_eq!(template["variables"][2]["hidden"], true);
    assert!(Uuid::parse_str(template["slug"].as_str().expect("slug")).is_ok());
    let first = made.id("/template/id");
    let yaml = made.body["yaml"].as_str().expect("yaml").to_owned();
    assert!(yaml.contains("echo one"), "{yaml}");

    // The YAML that comes back says the same, so nothing is added.
    let same = put(&panel, &admin, first, &yaml).await;
    same.ok(200);
    assert_eq!(same.id("/template/id"), first);

    let changed = put(&panel, &admin, first, &GAME.replace("echo one", "echo two")).await;
    changed.ok(200);
    let second = changed.id("/template/id");
    assert_ne!(second, first);
    assert_eq!(changed.body["template"]["version"], 2);
    assert_eq!(changed.body["template"]["slug"], template["slug"]);
    assert_eq!(changed.body["template"]["source"], "egg");
    // Order of images survives a change.
    assert_eq!(changed.body["template"]["images"][1]["label"], "Second");

    put(&panel, &admin, first, GAME)
        .await
        .problem(409, "conflict");
    let old = panel.get(&format!("{TEMPLATES}/{first}"), &admin).await;
    assert!(
        old.ok(200)["yaml"]
            .as_str()
            .expect("yaml")
            .contains("echo one")
    );

    let list = panel.get(TEMPLATES, &admin).await;
    let listed: Vec<_> = list.ok(200)["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter(|item| item["slug"] == template["slug"])
        .collect();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["id"], json!(second));

    let node = panel.node("one", 25566).await;
    let server = server_on(&panel, &admin, node, first).await;
    let used = panel.get(&format!("{TEMPLATES}/{second}"), &admin).await;
    assert_eq!(used.ok(200)["template"]["servers"], 1);
    assert_eq!(used.body["template"]["outdated_servers"], 1);
    remove(&panel, &admin, second)
        .await
        .problem(409, "template_in_use");

    sqlx::query("DELETE FROM servers WHERE id = $1")
        .bind(server)
        .execute(&db)
        .await
        .expect("gone");
    remove(&panel, &admin, first).await.ok(204);
    for id in [first, second] {
        let gone = panel.get(&format!("{TEMPLATES}/{id}"), &admin).await;
        gone.problem(404, "not_found");
        remove(&panel, &admin, id).await.problem(404, "not_found");
        put(&panel, &admin, id, GAME)
            .await
            .problem(404, "not_found");
    }

    let native = panel.template().await;
    remove(&panel, &admin, native)
        .await
        .problem(409, "conflict");
    put(&panel, &admin, native, GAME)
        .await
        .problem(409, "conflict");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_template_that_is_not_one_is_refused_and_root_needs_consent(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let post = async |body: Value| panel.post(TEMPLATES, &admin, body).await;

    for yaml in [
        "nonsense".to_owned(),
        GAME.replace("{{NAME}}", "{{NOTHING}}"),
        GAME.replace("echo one", "echo \\0"),
        GAME.replace("name: Game", "name: \"a\\0b\""),
    ] {
        let reply = post(json!({ "yaml": yaml, "source": "custom" })).await;
        reply.fields(&["yaml"]);
    }
    post(json!({ "yaml": GAME, "source": "native" }))
        .await
        .problem(400, "bad_request");

    let root = GAME.replace("timeout: 1m", "timeout: 1m, root: true");
    post(json!({ "yaml": root, "source": "custom" }))
        .await
        .fields(&["accept_root"]);
    let accepted = post(json!({ "yaml": root, "source": "custom", "accept_root": true })).await;
    assert_eq!(accepted.ok(201)["template"]["install_root"], true);
    // Every change asks again.
    let id = accepted.id("/template/id");
    put(&panel, &admin, id, &root.replace("echo one", "echo two"))
        .await
        .fields(&["accept_root"]);
    assert_eq!(
        count(&db, "SELECT count(*) FROM templates").await,
        bundled() + 1
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn texts_of_one_mebibyte_are_taken_however_they_are_written(db: PgPool) {
    const MIB: usize = 1 << 20;
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let user = panel.user("user", false).await;
    let send = async |path: &str, caller: &Caller, body: String| {
        panel
            .request(Method::POST, path, Some(caller), &HEADERS, Some(body))
            .await
    };
    // A comment pads the YAML, and every character of it is written as a six byte escape.
    let body = |padding: usize| {
        let mut yaml = serde_json::to_string(&format!("{GAME}#")).expect("json");
        yaml.pop();
        format!(
            "{{\"source\":\"custom\",\"yaml\":{yaml}{}\"}}",
            "\\u0061".repeat(padding)
        )
    };
    let fill = MIB - GAME.len() - 1;
    send(TEMPLATES, &admin, body(fill)).await.ok(201);
    send(TEMPLATES, &admin, body(fill + 1))
        .await
        .problem(413, "payload_too_large");

    let huge = "x".repeat(7 * MIB);
    for path in [TEMPLATES, IMPORT] {
        send(path, &admin, huge.clone())
            .await
            .problem(413, "payload_too_large");
        // Turned away before the body is looked at.
        send(path, &user, huge.clone())
            .await
            .problem(404, "not_found");
    }
    let egg = |length: usize| json!({ "egg": "x".repeat(length) }).to_string();
    send(IMPORT, &admin, egg(MIB)).await.fields(&["egg"]);
    send(IMPORT, &admin, egg(MIB + 1))
        .await
        .problem(413, "payload_too_large");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_egg_becomes_yaml_that_can_be_added_and_nothing_is_stored(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let egg = json!({
        "meta": { "version": "PTDL_v2" },
        "name": "Little Game",
        "docker_images": { "Java": "ghcr.io/example/java:21" },
        "startup": "java -jar server.jar",
        "config": { "files": "{}", "startup": "{}", "stop": "stop", "logs": "{}" },
        "scripts": { "installation": {
            "script": "#!/bin/ash\necho hi", "container": "alpine:3", "entrypoint": "ash"
        } },
        "variables": []
    });
    let reply = panel
        .post(IMPORT, &admin, json!({ "egg": egg.to_string() }))
        .await;
    let imported = reply.ok(200);
    assert_eq!(imported["name"], "Little Game");
    assert_eq!(imported["format"], "PTDL_v2");
    assert_eq!(imported["symbol"].as_str().map(str::len), Some(2));
    assert!(imported["report"][0]["outcome"].is_string(), "{imported}");
    assert!(imported["report"][0].get("field").is_some(), "{imported}");
    assert_eq!(
        count(&db, "SELECT count(*) FROM templates").await,
        bundled()
    );
    let body = json!({ "yaml": imported["yaml"], "source": "egg" });
    panel.post(TEMPLATES, &admin, body).await.ok(201);

    panel
        .post(IMPORT, &admin, json!({ "egg": "{}" }))
        .await
        .fields(&["egg"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn templates_are_for_admins_only(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let user = panel.user("user", false).await;
    let id = add(&panel, &admin, GAME).await;
    let one = format!("{TEMPLATES}/{id}");
    let requests = [
        (Method::GET, TEMPLATES, Value::Null),
        (Method::GET, one.as_str(), Value::Null),
        (
            Method::POST,
            TEMPLATES,
            json!({ "yaml": GAME, "source": "custom" }),
        ),
        (Method::PUT, one.as_str(), json!({ "yaml": GAME })),
        (Method::DELETE, one.as_str(), Value::Null),
        (Method::POST, IMPORT, json!({ "egg": "{}" })),
    ];
    for (method, path, body) in requests {
        let body = Some(body.to_string());
        for (caller, expected) in [(Some(&user), 404), (None, 401)] {
            let reply = panel
                .request(method.clone(), path, caller, &HEADERS, body.clone())
                .await;
            assert_eq!(reply.status.as_u16(), expected, "{method} {path}");
        }
        if method != Method::GET {
            panel
                .request(method, path, Some(&admin), &HEADERS[1..], body)
                .await
                .problem(403, "origin_mismatch");
        }
    }
    assert_eq!(
        count(&db, "SELECT count(*) FROM templates").await,
        bundled() + 1
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn of_admins_saving_at_once_one_wins(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let id = add(&panel, &admin, GAME).await;
    let yamls: Vec<String> = (0..4)
        .map(|n| GAME.replace("echo one", &format!("echo {n}{n}")))
        .collect();
    let replies =
        futures_util::future::join_all(yamls.iter().map(|yaml| put(&panel, &admin, id, yaml)))
            .await;
    let won = replies
        .iter()
        .filter(|r| r.status == StatusCode::OK)
        .count();
    assert_eq!(won, 1);
    for reply in replies.iter().filter(|r| r.status != StatusCode::OK) {
        reply.problem(409, "conflict");
    }
    assert_eq!(
        count(&db, "SELECT max(version)::bigint FROM templates").await,
        2
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn deleting_a_template_while_a_server_is_made_from_it_is_safe(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25600).await;
    let _fake = FakeNode::connect(&panel, node, vec![]).await;
    for _ in 0..8 {
        let template = add(&panel, &admin, GAME).await;
        let mut body = panel.create_body(node).await;
        body["template_id"] = json!(template);
        body["variables"] = json!({});
        let (made, removed) = tokio::join!(
            panel.post("/api/v1/servers", &admin, body),
            remove(&panel, &admin, template)
        );
        if made.status == StatusCode::ACCEPTED {
            removed.problem(409, "template_in_use");
        } else {
            made.fields(&["template_id"]);
            removed.ok(204);
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_bundled_version_leaves_servers_where_they_are(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25566).await;
    let old = panel.template().await;
    let server = panel.server(&admin, node, "offline", "offline").await;
    let held = || vec![status(server, ServerState::Offline)];
    let mut fake = FakeNode::connect(&panel, node, held()).await;
    let Some(Action::Apply(before)) = fake.command().await.action else {
        panic!("not apply");
    };

    // As a release with a changed template does when it starts.
    let row = servers::find_template(&db, old)
        .await
        .expect("query")
        .expect("there");
    let mut definition: Value = serde_json::from_str(&row.definition).expect("json");
    definition["startup"] = json!("run --new");
    servers::store_template(
        &db,
        Uuid::now_v7(),
        &row.slug,
        &definition.to_string(),
        None,
    )
    .await
    .expect("stored");

    let mut again = FakeNode::connect(&panel, node, held()).await;
    let Some(Action::Apply(after)) = again.command().await.action else {
        panic!("not apply");
    };
    assert_eq!(after, before);
    let seen = panel.get(&format!("{TEMPLATES}/{old}"), &admin).await;
    assert_eq!(seen.ok(200)["template"]["outdated_servers"], 1);
    let _ = &mut fake;

    let body = panel.create_body(node).await;
    let mut stale = body.clone();
    stale["template_id"] = json!(old);
    panel
        .post("/api/v1/servers", &admin, stale)
        .await
        .fields(&["template_id"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_template_that_cannot_be_written_back_is_not_stored(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    // Fits as it is sent, and not with the fields and the layout that writing it adds.
    let script = "x".repeat((1 << 20) - GAME.len());
    let yaml = GAME.replace("echo one", &script);
    panel
        .post(
            TEMPLATES,
            &admin,
            json!({ "yaml": yaml, "source": "custom" }),
        )
        .await
        .fields(&["yaml"]);
    assert_eq!(
        count(&db, "SELECT count(*) FROM templates").await,
        bundled()
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn lists_do_not_read_what_they_do_not_show(db: PgPool) {
    let panel = Panel::new(&db).await;
    let admin = panel.user("admin", true).await;
    let node = panel.node("one", 25566).await;
    let template = add(
        &panel,
        &admin,
        &GAME.replace("name: Game", "name: Game\ncapabilities: [eula]"),
    )
    .await;
    server_on(&panel, &admin, node, template).await;
    // None of these can be read as what they should be.
    sqlx::query(
        "UPDATE templates SET definition = jsonb_set(definition, '{install,script}', '5') \
             || '{\"config_files\": 5}'",
    )
    .execute(&db)
    .await
    .expect("spoilt");
    let list = panel.get(TEMPLATES, &admin).await;
    let listed = list.ok(200)["items"].as_array().map(Vec::len);
    assert_eq!(listed, Some(BUNDLED.len() + 1));
    sqlx::query("UPDATE templates SET definition = definition || '{\"variables\": 5}'")
        .execute(&db)
        .await
        .expect("spoilt");
    let list = panel.get("/api/v1/servers", &admin).await;
    let shown = &list.ok(200)["items"][0]["template"];
    assert_eq!(shown["name"], "Game");
    assert_eq!(shown["symbol"], "Ga");
    assert_eq!(shown["capabilities"], json!(["eula"]));
}
