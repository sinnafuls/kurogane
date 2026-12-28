use std::collections::BTreeMap;

use axum::http::Method;
use kurogane_db::PgPool;
use kurogane_proto::v1::{CommandOutcome, ServerSpec, ServerState, command::Action};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    template_tests::{GAME, add, put, server_on},
    testing::{Caller, FakeNode, ORIGIN, Panel, Reply, agreeable, status},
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
