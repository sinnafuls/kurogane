use std::{collections::BTreeMap, time::Duration};

use axum::http::Method;
use kurogane_db::PgPool;
use kurogane_proto::v1::{CommandOutcome, ServerSpec, ServerState, command::Action};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    template_tests::{GAME, add, put, server_on},
    testing::{Caller, FakeNode, ORIGIN, Panel, Reply, SOON, agreeable, status},
};

struct Setup {
    panel: Panel,
    admin: Caller,
    owner: Caller,
    node: Uuid,
    template: Uuid,
    server: Uuid,
}

async fn setup(db: &PgPool) -> Setup {
    let panel = Panel::new(db).await;
    let admin = panel.user("admin", true).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("one", 25600).await;
    let template = add(&panel, &admin, GAME).await;
    let server = server_on(&panel, &owner, node, template).await;
    Setup {
        panel,
        admin,
        owner,
        node,
        template,
        server,
    }
}

impl Setup {
    async fn get(&self, caller: &Caller) -> Reply {
        let path = format!("/api/v1/servers/{}/startup", self.server);
        self.panel.get(&path, caller).await
    }

    async fn patch(&self, caller: &Caller, body: Value) -> Reply {
        let path = format!("/api/v1/servers/{}/startup", self.server);
        self.panel.send(Method::PATCH, &path, caller, body).await
    }

    async fn upgrade(&self, caller: &Caller, body: Value) -> Reply {
        let path = format!("/api/v1/servers/{}/upgrade", self.server);
        self.panel.post(&path, caller, body).await
    }

    /// Everything a change could have touched.
    async fn stored(&self) -> (Uuid, String, Option<String>, BTreeMap<String, String>) {
        let (template, image, command): (Uuid, String, Option<String>) =
            sqlx::query_as("SELECT template_id, image, startup FROM servers WHERE id = $1")
                .bind(self.server)
                .fetch_one(&self.panel.db)
                .await
                .expect("server");
        let variables: Vec<(String, String)> =
            sqlx::query_as("SELECT key, value FROM server_variables WHERE server_id = $1")
                .bind(self.server)
                .fetch_all(&self.panel.db)
                .await
                .expect("variables");
        (template, image, command, variables.into_iter().collect())
    }

    async fn connect(&self) -> (FakeNode, ServerSpec) {
        let held = vec![status(self.server, ServerState::Offline)];
        let mut fake = FakeNode::connect(&self.panel, self.node, held).await;
        let spec = applied(&mut fake).await;
        (fake, spec)
    }

    async fn publish(&self, yaml: &str) -> Uuid {
        let reply = put(&self.panel, &self.admin, self.template, yaml).await;
        reply.ok(200);
        reply.id("/template/id")
    }
}

async fn applied(fake: &mut FakeNode) -> ServerSpec {
    match fake.command().await.action {
        Some(Action::Apply(spec)) => spec,
        other => panic!("not apply: {other:?}"),
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn each_caller_may_do_only_what_was_granted(db: PgPool) {
    let s = setup(&db).await;
    let mut members = Vec::new();
    for (name, permission) in [
        ("reader", "startup.read"),
        ("writer", "startup.write"),
        ("other", "files.write"),
    ] {
        let member = s.panel.user(name, false).await;
        sqlx::query(
            "INSERT INTO server_members (server_id, user_id, permissions) VALUES ($1, $2, $3)",
        )
        .bind(s.server)
        .bind(member.id)
        .bind(vec![permission])
        .execute(&db)
        .await
        .expect("member");
        members.push(member);
    }
    let stranger = s.panel.user("stranger", false).await;
    let callers = [
        &s.admin,
        &s.owner,
        &members[0],
        &members[1],
        &members[2],
        &stranger,
    ];
    let check = async |suspended: bool, expected: [[u16; 6]; 3]| {
        sqlx::query("UPDATE servers SET suspended = $1")
            .bind(suspended)
            .execute(&db)
            .await
            .expect("suspension");
        for (column, caller) in callers.into_iter().enumerate() {
            let replies = [
                s.get(caller).await,
                s.patch(caller, json!({})).await,
                s.upgrade(caller, json!({ "template_id": s.template }))
                    .await,
            ];
            for (row, reply) in replies.iter().enumerate() {
                assert_eq!(
                    reply.status.as_u16(),
                    expected[row][column],
                    "row {row}, caller {column}: {}",
                    reply.body
                );
            }
        }
    };
    check(
        false,
        [
            [200, 200, 200, 403, 403, 404],
            [200, 200, 403, 200, 403, 404],
            [200, 403, 403, 403, 403, 404],
        ],
    )
    .await;
    check(
        true,
        [
            [200, 403, 403, 403, 403, 404],
            [200, 403, 403, 403, 403, 404],
            [200, 403, 403, 403, 403, 404],
        ],
    )
    .await;

    let path = format!("/api/v1/servers/{}/startup", s.server);
    let json_type = [("content-type", "application/json")];
    for (method, path) in [
        (Method::PATCH, path.clone()),
        (
            Method::POST,
            format!("/api/v1/servers/{}/upgrade", s.server),
        ),
    ] {
        s.panel
            .request(
                method.clone(),
                &path,
                Some(&s.admin),
                &json_type,
                Some("{}".into()),
            )
            .await
            .problem(403, "origin_mismatch");
        let headers = [("origin", ORIGIN), ("content-type", "application/json")];
        s.panel
            .request(method, &path, None, &headers, Some("{}".into()))
            .await
            .problem(401, "unauthenticated");
    }
    s.panel
        .request(Method::GET, &path, None, &[], None)
        .await
        .problem(401, "unauthenticated");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn hidden_and_fixed_variables_and_the_command_are_for_admins(db: PgPool) {
    let s = setup(&db).await;
    let seen = s.get(&s.owner).await;
    let body = seen.ok(200);
    assert_eq!(body["template_id"], json!(s.template));
    assert_eq!(body["template_version"], 1);
    assert_eq!(body["latest_template_id"], Value::Null);
    assert_eq!(body["command"], body["default_command"]);
    assert_eq!(body["image"], "a:1");
    assert_eq!(body["images"].as_array().map(Vec::len), Some(2));
    let keys: Vec<_> = body["variables"]
        .as_array()
        .expect("variables")
        .iter()
        .map(|v| {
            (
                v["key"].as_str(),
                v["value"].as_str(),
                v["editable"].as_bool(),
            )
        })
        .collect();
    assert_eq!(
        keys,
        [
            (Some("NAME"), Some("world"), Some(true)),
            (Some("FIXED"), Some("here"), Some(false)),
        ]
    );
    assert!(!seen.body.to_string().contains("SECRET"));
    assert!(!seen.body.to_string().contains("s3cret"));
    assert_eq!(
        s.get(&s.admin).await.ok(200)["variables"][2]["value"],
        "s3cret"
    );

    // Nothing tells a hidden variable from a fixed or a missing one, whatever the value.
    let mut answers = Vec::new();
    for key in ["SECRET", "FIXED", "MISSING"] {
        for value in ["ok", "far too long for the rules"] {
            let reply = s
                .patch(&s.owner, json!({ "variables": { key: value } }))
                .await;
            reply.fields(&[&format!("variables.{key}")]);
            answers.push(reply.body["errors"][0]["message"].clone());
        }
    }
    answers.dedup();
    assert_eq!(answers.len(), 1);

    let before = s.stored().await;
    for command in [json!(null), json!("run")] {
        let body = json!({ "command": command, "image": "b:1", "variables": { "NAME": "x" } });
        s.patch(&s.owner, body).await.problem(403, "forbidden");
    }
    // One wrong field stores none of them.
    s.patch(
        &s.owner,
        json!({ "image": "b:1", "variables": { "NAME": "x", "FIXED": "y" } }),
    )
    .await
    .fields(&["variables.FIXED"]);
    s.patch(
        &s.admin,
        json!({ "image": "c:1", "command": "run {{NOTHING}}", "variables": { "NAME": "far too long" } }),
    )
    .await
    .fields(&["command", "image", "variables.NAME"]);
    assert_eq!(s.stored().await, before);

    let changed = s
        .patch(
            &s.admin,
            json!({ "image": "b:1", "command": "go {{FIXED}} {{SERVER_MEMORY}}",
                    "variables": { "FIXED": "there", "SECRET": "new" } }),
        )
        .await;
    assert_eq!(changed.ok(200)["command"], "go {{FIXED}} {{SERVER_MEMORY}}");
    assert_eq!(changed.body["image"], "b:1");
    assert_eq!(changed.body["variables"][1]["value"], "there");
    // What the body leaves out stays.
    let kept = s
        .patch(&s.owner, json!({ "variables": { "NAME": "mine" } }))
        .await;
    assert_eq!(kept.ok(200)["command"], "go {{FIXED}} {{SERVER_MEMORY}}");
    assert_eq!(kept.body["image"], "b:1");
    let reset = s.patch(&s.admin, json!({ "command": null })).await;
    assert_eq!(reset.ok(200)["command"], reset.body["default_command"]);
    assert_eq!(s.stored().await.2, None);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn settings_wait_for_installs_and_deletions(db: PgPool) {
    let s = setup(&db).await;
    let before = s.stored().await;
    for kind in ["install", "reinstall", "delete"] {
        for state in ["pending", "running"] {
            let job = s.panel.job(s.server, kind, state).await;
            s.patch(&s.owner, json!({ "variables": { "NAME": "x" } }))
                .await
                .problem(409, "conflict");
            s.upgrade(&s.admin, json!({ "template_id": s.template }))
                .await
                .problem(409, "conflict");
            sqlx::query("DELETE FROM jobs WHERE id = $1")
                .bind(job)
                .execute(&db)
                .await
                .expect("gone");
        }
    }
    assert_eq!(s.stored().await, before);
    // Work on files is no reason to wait.
    s.panel.job(s.server, "compress", "running").await;
    s.patch(&s.owner, json!({ "variables": { "NAME": "x" } }))
        .await
        .ok(200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn changes_made_at_once_do_not_undo_each_other(db: PgPool) {
    let s = setup(&db).await;
    let bodies = [
        json!({ "variables": { "NAME": "a" } }),
        json!({ "variables": { "FIXED": "b" } }),
        json!({ "variables": { "SECRET": "c" } }),
        json!({ "image": "b:1" }),
    ];
    let replies = futures_util::future::join_all(bodies.map(|body| s.patch(&s.admin, body))).await;
    for reply in replies {
        reply.ok(200);
    }
    let (_, image, _, variables) = s.stored().await;
    assert_eq!(image, "b:1");
    assert_eq!(
        variables.values().map(String::as_str).collect::<Vec<_>>(),
        ["b", "a", "c"]
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_change_reaches_the_node_before_the_next_start(db: PgPool) {
    let s = setup(&db).await;
    let (mut fake, first) = s.connect().await;
    // The container is on a bridge network, whatever address the node listens on.
    sqlx::query("UPDATE allocations SET ip = '203.0.113.7'")
        .execute(&db)
        .await
        .expect("address");
    assert_eq!(first.environment["SERVER_IP"], "0.0.0.0");

    s.patch(&s.owner, json!({ "variables": { "NAME": "two" } }))
        .await
        .ok(200);
    let sent = applied(&mut fake).await;
    assert_eq!(sent.environment["NAME"], "two");
    assert_eq!(sent.environment["SERVER_IP"], "0.0.0.0");
    assert_eq!(sent.ports[0].ip, "203.0.113.7");
    assert!(sent.startup.contains("{{NAME}}"));
    // It has them, so a start is only a start.
    s.panel.power(s.server, &s.owner, "start").await.ok(202);
    fake.expect(&["start"]).await;

    // A running server is told, not restarted.
    fake.report(s.server, ServerState::Running).await;
    s.panel.observed_becomes(s.server, "running").await;
    s.patch(&s.owner, json!({ "variables": { "NAME": "three" } }))
        .await
        .ok(200);
    fake.expect(&["apply"]).await;
    fake.quiet().await;

    // A node that refuses the settings is not told to start with the old ones.
    fake.report(s.server, ServerState::Offline).await;
    s.panel.observed_becomes(s.server, "offline").await;
    fake.answers(|action| match action {
        Action::Apply(_) => Some(CommandOutcome::Failed),
        other => agreeable(other),
    });
    s.patch(&s.owner, json!({ "variables": { "NAME": "four" } }))
        .await
        .ok(200);
    fake.expect(&["apply"]).await;
    s.panel
        .power(s.server, &s.owner, "start")
        .await
        .problem(409, "conflict");
    fake.expect(&["apply"]).await;
    fake.quiet().await;
    fake.answers(agreeable);
    s.panel.power(s.server, &s.owner, "start").await.ok(202);
    assert_eq!(applied(&mut fake).await.environment["NAME"], "four");
    fake.expect(&["start"]).await;

    // While the node is away, a change is stored, and sent when it is back.
    s.panel.state.hub.disconnect(s.node).await;
    s.patch(&s.owner, json!({ "variables": { "NAME": "five" } }))
        .await
        .ok(200);
    let (_, back) = s.connect().await;
    assert_eq!(back.environment["NAME"], "five");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_edited_template_changes_no_server_until_it_is_upgraded(db: PgPool) {
    let s = setup(&db).await;
    let (_fake, before) = s.connect().await;
    let newer = GAME
        .replace("run {{NAME}}", "walk {{NAME}}")
        .replace("a:1, Second", "c:1, Second")
        .replace("default: here", "default: moved")
        .replace("echo one", "echo two")
        .replace("command: stop", "command: quit");
    let latest = s.publish(&newer).await;

    let (mut fake, reconnected) = s.connect().await;
    assert_eq!(reconnected, before);
    let restarted = Panel::new(&db).await;
    let held = vec![status(s.server, ServerState::Offline)];
    let mut after = FakeNode::connect(&restarted, s.node, held).await;
    assert_eq!(applied(&mut after).await, before);
    restarted
        .reinstall(s.server, &s.owner, "world")
        .await
        .ok(202);
    assert_eq!(applied(&mut after).await, before);
    after.expect(&["install"]).await;
    sqlx::query("DELETE FROM jobs")
        .execute(&db)
        .await
        .expect("done");
    fake.quiet().await;
    let seen = s.get(&s.owner).await;
    assert_eq!(seen.ok(200)["latest_template_id"], json!(latest));
    assert_eq!(seen.body["template_version"], 1);

    let (mut fake, _) = s.connect().await;
    s.upgrade(&s.admin, json!({ "template_id": latest }))
        .await
        .ok(200);
    let upgraded = applied(&mut fake).await;
    assert!(upgraded.startup.starts_with("walk"));
    // The image it had is gone, so it takes the new default.
    assert_eq!(upgraded.image, "c:1");
    assert_eq!(upgraded.install.expect("install").script, "echo two");
    fake.quiet().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn upgrading_keeps_what_still_fits(db: PgPool) {
    let s = setup(&db).await;
    s.patch(
        &s.admin,
        json!({ "image": "b:1", "command": "go {{FIXED}}",
                "variables": { "NAME": "longname", "SECRET": "kept" } }),
    )
    .await
    .ok(200);
    // NAME is held to fewer characters, FIXED is gone and TERMS have to be accepted.
    let newer = GAME
        .replace(
            "max: 10 } }\n  - { key: FIXED",
            "max: 5 } }\n  - { key: TERMS",
        )
        .replace(
            "default: here, rules: { type: string, max: 10 }",
            "default: 'false', rules: { type: boolean, must_be_true: true }",
        );
    let latest = s.publish(&newer).await;
    let other = add(&s.panel, &s.admin, GAME).await;
    let before = s.stored().await;

    for wrong in [s.template, other, Uuid::nil()] {
        s.upgrade(&s.admin, json!({ "template_id": wrong }))
            .await
            .fields(&["template_id"]);
    }
    s.upgrade(
        &s.admin,
        json!({ "template_id": latest, "variables": { "FIXED": "x" } }),
    )
    .await
    .fields(&["command", "variables.FIXED", "variables.TERMS"]);
    assert_eq!(s.stored().await, before);
    s.patch(&s.admin, json!({ "command": "go {{NAME}}" }))
        .await
        .ok(200);

    let done = s
        .upgrade(
            &s.admin,
            json!({ "template_id": latest, "variables": { "TERMS": "true" } }),
        )
        .await;
    assert_eq!(done.ok(200)["template_version"], 2);
    assert_eq!(done.body["latest_template_id"], Value::Null);
    let (template, image, command, variables) = s.stored().await;
    assert_eq!(template, latest);
    assert_eq!(image, "b:1");
    assert_eq!(command.as_deref(), Some("go {{NAME}}"));
    let expected = [("NAME", "world"), ("SECRET", "kept"), ("TERMS", "true")];
    assert_eq!(
        variables,
        expected.map(|(k, v)| (k.to_owned(), v.to_owned())).into()
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn access_is_decided_before_the_body_is_read(db: PgPool) {
    let s = setup(&db).await;
    let stranger = s.panel.user("stranger", false).await;
    let headers = [("origin", ORIGIN), ("content-type", "application/json")];
    for (method, action, caller, status, code) in [
        (Method::PATCH, "startup", &stranger, 404, "not_found"),
        (Method::POST, "upgrade", &stranger, 404, "not_found"),
        (Method::POST, "upgrade", &s.owner, 403, "forbidden"),
        (Method::PATCH, "startup", &s.owner, 400, "bad_request"),
        (Method::POST, "upgrade", &s.admin, 400, "bad_request"),
    ] {
        let path = format!("/api/v1/servers/{}/{action}", s.server);
        s.panel
            .request(method, &path, Some(caller), &headers, Some("{".into()))
            .await
            .problem(status, code);
    }
}

/// A template whose variables can together be more than a server may hold.
fn wide() -> String {
    let variables: String = (0..12)
        .map(|n| {
            format!("  - {{ key: V{n}, label: V, default: '', editable: true, rules: {{ type: string, max: 32768 }} }}\n")
        })
        .collect();
    format!("{GAME}{variables}")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn values_too_long_together_name_only_what_the_member_sent(db: PgPool) {
    let mut s = setup(&db).await;
    let yaml = wide().replace("key: SECRET", "key: SECRET_WITH_THE_LONGEST_NAME");
    let yaml = yaml.replace(
        "hidden: true, rules: { type: string, max: 10 }",
        "hidden: true, rules: { type: string, max: 32768 }",
    );
    let template = add(&s.panel, &s.admin, &yaml).await;
    s.server = server_on(&s.panel, &s.owner, s.node, template).await;
    let long = "x".repeat(32 * 1024);
    for key in (0..11)
        .map(|n| format!("V{n}"))
        .chain(["SECRET_WITH_THE_LONGEST_NAME".to_owned()])
    {
        sqlx::query("INSERT INTO server_variables (server_id, key, value) VALUES ($1, $2, $3)")
            .bind(s.server)
            .bind(key)
            .bind(&long)
            .execute(&db)
            .await
            .expect("stored");
    }
    let sent = s
        .patch(
            &s.owner,
            json!({ "variables": { "V11": long, "NAME": "a" } }),
        )
        .await;
    sent.fields(&["variables.V11"]);
    for body in [json!({}), json!({ "image": "b:1" })] {
        let reply = s.patch(&s.owner, body).await;
        reply.fields(&["variables"]);
        assert!(!reply.body.to_string().contains("SECRET"), "{}", reply.body);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_flood_of_values_gets_a_short_answer(db: PgPool) {
    let s = setup(&db).await;
    let many = |count: usize| {
        let values: BTreeMap<String, &str> = (0..count).map(|n| (format!("K{n}"), "")).collect();
        json!(values)
    };
    // Refused before the lock that another change holds.
    let lock = kurogane_db::startup::begin(&db, s.server, None)
        .await
        .expect("query")
        .expect("server");
    let flood = json!({ "variables": many(10_000) });
    let answered = tokio::time::timeout(SOON, s.patch(&s.owner, flood.clone())).await;
    answered.expect("not held up").fields(&["variables"]);
    let mut body = flood;
    body["template_id"] = json!(s.template);
    let answered = tokio::time::timeout(SOON, s.upgrade(&s.admin, body)).await;
    answered.expect("not held up").fields(&["variables"]);
    drop(lock);

    // More than a member is shown, though no more than the template has.
    s.patch(&s.owner, json!({ "variables": many(3) }))
        .await
        .fields(&["variables"]);
    let long = "K".repeat(129);
    for reply in [
        s.patch(&s.owner, json!({ "variables": { &long: "" } }))
            .await,
        s.upgrade(
            &s.admin,
            json!({ "template_id": s.template, "variables": { &long: "" } }),
        )
        .await,
    ] {
        reply.fields(&["variables"]);
        assert!(!reply.body.to_string().contains(&long), "{}", reply.body);
    }

    let _fake = FakeNode::connect(&s.panel, s.node, vec![]).await;
    let bad: String = (0..40)
        .map(|n| format!("  - {{ key: T{n}, label: T, default: 'false', rules: {{ type: boolean, must_be_true: true }} }}\n"))
        .collect();
    let template = add(&s.panel, &s.admin, &format!("{GAME}{bad}")).await;
    for (values, errors) in [
        (many(10_000), 1),
        (json!({ &long: "" }), 32),
        (json!({}), 32),
    ] {
        let mut body = s.panel.create_body(s.node).await;
        body["template_id"] = json!(template);
        body["variables"] = values;
        let reply = s.panel.post("/api/v1/servers", &s.admin, body).await;
        assert_eq!(reply.status.as_u16(), 422);
        assert_eq!(
            reply.body["errors"].as_array().map(Vec::len),
            Some(errors),
            "{}",
            reply.body
        );
        assert!(!reply.body.to_string().contains(&long));
    }
}

/// `NAME` fills a config value forty times over.
fn swelling() -> String {
    let repeats = "{{NAME}}".repeat(40);
    let game = GAME.replace(
        "rules: { type: string, max: 10 } }\n  - { key: FIXED",
        "rules: { type: string, max: 4000 } }\n  - { key: FIXED",
    );
    format!(
        "{game}config_files:\n  - {{ path: a.properties, parser: properties, set: {{ a: '{repeats}' }} }}\n"
    )
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn config_files_that_would_grow_too_large_are_refused(db: PgPool) {
    let mut s = setup(&db).await;
    let template = add(&s.panel, &s.admin, &swelling()).await;
    s.template = template;
    s.server = server_on(&s.panel, &s.owner, s.node, template).await;
    // The node is to hear of one server only.
    sqlx::query("DELETE FROM servers WHERE id <> $1")
        .bind(s.server)
        .execute(&db)
        .await
        .expect("alone");
    let long = json!({ "NAME": "x".repeat(2000) });
    s.patch(&s.owner, json!({ "variables": long }))
        .await
        .fields(&["variables"]);
    s.upgrade(
        &s.admin,
        json!({ "template_id": template, "variables": long }),
    )
    .await
    .fields(&["variables"]);
    let mut fake = FakeNode::connect(
        &s.panel,
        s.node,
        vec![status(s.server, ServerState::Offline)],
    )
    .await;
    applied(&mut fake).await;
    let mut body = s.panel.create_body(s.node).await;
    body["template_id"] = json!(template);
    body["variables"] = long;
    s.panel
        .post("/api/v1/servers", &s.admin, body)
        .await
        .fields(&["variables"]);

    // Stored before there was a bound: nothing is sent, and the server says why.
    sqlx::query("INSERT INTO server_variables (server_id, key, value) VALUES ($1, 'NAME', $2)")
        .bind(s.server)
        .bind("x".repeat(2000))
        .execute(&db)
        .await
        .expect("stored");
    let restarted = Panel::new(&db).await;
    let held = vec![status(s.server, ServerState::Offline)];
    let mut fake = FakeNode::connect(&restarted, s.node, held).await;
    restarted
        .power(s.server, &s.owner, "start")
        .await
        .problem(409, "conflict");
    fake.quiet().await;
    let server = restarted
        .get(&format!("/api/v1/servers/{}", s.server), &s.owner)
        .await;
    let problem = server.ok(200)["status"]["problem"]
        .as_str()
        .expect("problem");
    assert!(problem.contains("too large"), "{problem}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_refused_apply_is_shown_and_not_repeated_at_once(db: PgPool) {
    let s = setup(&db).await;
    let (mut fake, _) = s.connect().await;
    let path = format!("/api/v1/servers/{}", s.server);
    let problem = async || {
        let server = s.panel.get(&path, &s.owner).await;
        server.ok(200)["status"]["problem"]
            .as_str()
            .map(str::to_owned)
    };
    let becomes = async |wanted: &dyn Fn(Option<&str>) -> bool| {
        tokio::time::timeout(SOON, async {
            while !wanted(problem().await.as_deref()) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the problem changes");
    };
    let refused = |problem: Option<&str>| problem.is_some_and(|p| p.contains("refused"));
    fake.answers(|action| match action {
        Action::Apply(_) => Some(CommandOutcome::Failed),
        other => agreeable(other),
    });
    s.patch(&s.owner, json!({ "variables": { "NAME": "two" } }))
        .await
        .ok(200);
    fake.expect(&["apply"]).await;
    becomes(&refused).await;
    // Not due, so the sweep passes it by.
    assert!(s.panel.state.specs.stale().is_empty());
    // A person who starts it is not made to wait.
    s.panel
        .power(s.server, &s.owner, "start")
        .await
        .problem(409, "conflict");
    fake.expect(&["apply"]).await;

    // A change of the settings starts the waiting over, and so does a new connection.
    let failures = async |wanted: u32| {
        tokio::time::timeout(SOON, async {
            while s.panel.state.specs.failures(s.server) != wanted {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("counted");
    };
    failures(2).await;
    s.patch(&s.owner, json!({ "variables": { "NAME": "three" } }))
        .await
        .ok(200);
    fake.expect(&["apply"]).await;
    failures(1).await;
    s.panel
        .power(s.server, &s.owner, "start")
        .await
        .problem(409, "conflict");
    fake.expect(&["apply"]).await;
    failures(2).await;
    let held = vec![status(s.server, ServerState::Offline)];
    let mut fake = FakeNode::connect(&s.panel, s.node, held).await;
    // It agrees, so the count goes with the refusal.
    fake.expect(&["apply"]).await;
    failures(0).await;
    fake.answers(|action| match action {
        Action::Apply(_) => Some(CommandOutcome::Failed),
        other => agreeable(other),
    });
    s.patch(&s.owner, json!({ "variables": { "NAME": "four" } }))
        .await
        .ok(200);
    fake.expect(&["apply"]).await;
    becomes(&refused).await;

    // What the node says of the server comes first.
    sqlx::query("UPDATE servers SET problem = 'The disk is full.'")
        .execute(&db)
        .await
        .expect("problem");
    assert_eq!(problem().await.as_deref(), Some("The disk is full."));
    sqlx::query("UPDATE servers SET problem = NULL")
        .execute(&db)
        .await
        .expect("cleared");

    fake.answers(agreeable);
    s.panel.power(s.server, &s.owner, "start").await.ok(202);
    becomes(&|problem| problem.is_none()).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn reading_the_settings_waits_for_no_lock(db: PgPool) {
    let s = setup(&db).await;
    let lock = kurogane_db::startup::begin(&db, s.server, None)
        .await
        .expect("query")
        .expect("server");
    let read = tokio::time::timeout(SOON, s.get(&s.owner)).await;
    read.expect("not held up").ok(200);
    drop(lock);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn settings_that_cannot_be_put_together_are_not_retried_at_once(db: PgPool) {
    let s = setup(&db).await;
    let (mut fake, _) = s.connect().await;
    // A server without a port has no settings to send.
    sqlx::query("DELETE FROM allocations")
        .execute(&db)
        .await
        .expect("gone");
    s.patch(&s.owner, json!({ "variables": { "NAME": "two" } }))
        .await
        .ok(200);
    let path = format!("/api/v1/servers/{}", s.server);
    tokio::time::timeout(SOON, async {
        loop {
            let server = s.panel.get(&path, &s.owner).await;
            if server.ok(200)["status"]["problem"].is_string() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("shown");
    assert!(s.panel.state.specs.stale().is_empty());
    fake.quiet().await;

    let failures = async |wanted: u32| {
        tokio::time::timeout(SOON, async {
            while s.panel.state.specs.failures(s.server) != wanted {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("counted");
    };
    s.panel
        .power(s.server, &s.owner, "start")
        .await
        .problem(500, "internal");
    failures(2).await;
    // A new connection is tried at once, and the count starts over though it fails again.
    let held = vec![status(s.server, ServerState::Offline)];
    let _fake = FakeNode::connect(&s.panel, s.node, held).await;
    failures(1).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn entries_name_variables_but_never_values_or_hidden_names(db: PgPool) {
    let s = setup(&db).await;
    s.patch(&s.owner, json!({ "variables": { "FIXED": "no" } }))
        .await
        .ok(422);
    assert!(
        !s.panel
            .actions()
            .await
            .contains(&"startup.update".to_owned())
    );
    let change = json!({
        "image": "b:1",
        "command": "go {{NAME}}",
        "variables": { "NAME": "v-name", "SECRET": "v-secret" },
    });
    s.patch(&s.admin, change).await.ok(200);
    let latest = s.publish(&GAME.replace("echo one", "echo two")).await;
    let body = json!({ "template_id": latest, "variables": { "SECRET": "v-other" } });
    s.upgrade(&s.admin, body).await.ok(200);

    let entries: Vec<Value> = s
        .panel
        .audit()
        .await
        .into_iter()
        .filter(|entry| entry["server_id"] == json!(s.server))
        .collect();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["action"], "startup.update");
    assert_eq!(
        entries[0]["details"],
        json!({"variables": ["NAME"], "hidden": 1, "image": "b:1", "command": true})
    );
    assert_eq!(entries[1]["action"], "server.upgrade");
    assert_eq!(entries[1]["details"], json!({"hidden": 1, "version": 2}));
    let written = serde_json::to_string(&entries).expect("JSON");
    for secret in ["SECRET", "v-name", "v-secret", "v-other", "go {{"] {
        assert!(!written.contains(secret), "{secret}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_change_of_nothing_sends_and_records_nothing(db: PgPool) {
    let s = setup(&db).await;
    let (mut fake, _) = s.connect().await;
    // A server made through the API has every variable stored; this one gets them now. With
    // the node connected, so that what this sends cannot arrive later.
    s.upgrade(&s.admin, json!({ "template_id": s.template }))
        .await
        .ok(200);
    applied(&mut fake).await;
    let entries = s.panel.actions().await;
    let image = s.stored().await.1;
    s.patch(&s.owner, json!({})).await.ok(200);
    s.patch(&s.admin, json!({ "image": image, "command": null }))
        .await
        .ok(200);
    s.upgrade(&s.admin, json!({ "template_id": s.template }))
        .await
        .ok(200);
    fake.quiet().await;
    assert_eq!(s.panel.actions().await, entries);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upgrade_needs_no_second_connection(db: PgPool) {
    let s = setup(&db).await;
    let latest = s.publish(&GAME.replace("echo one", "echo two")).await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(2))
        .connect_with((*db.connect_options()).clone())
        .await
        .expect("pool");
    let config = crate::Config {
        listen: ([127, 0, 0, 1], 0).into(),
        public_url: ORIGIN.parse().expect("url"),
        trusted_proxies: Vec::new(),
        data_dir: "unused".into(),
        node_listen: ([127, 0, 0, 1], 0).into(),
        node_address: None,
        source_url: None,
    };
    let narrow = Panel::around(crate::AppState::new(pool, config)).await;
    let path = format!("/api/v1/servers/{}/upgrade", s.server);
    let body = json!({ "template_id": latest });
    narrow.post(&path, &s.admin, body).await.ok(200);
}
