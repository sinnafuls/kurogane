//! Startup settings and upgrades, from `docs/api/templates.md`. Above all: a server keeps the
//! version of its template that it was made with until it is upgraded on purpose.

use std::collections::BTreeMap;

use axum::http::Method;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::ServerSpec;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    fleet::*,
    servers::settle,
    support::*,
    templates::{add, change, server_of, tiny},
};

const COMMAND: &str = "run --name {{NAME}} --port {{SERVER_PORT}}";

/// An offline server of [`tiny`] that belongs to `owner`.
struct World {
    fleet: Fleet,
    node: FakeNode,
    /// The version the server was made with.
    template: Value,
    server: Uuid,
    owner: User,
}

impl World {
    async fn new(pool: &PgPool) -> Self {
        let fleet = Fleet::start(pool).await;
        let node = fleet.node("london-01").await;
        let template = add(&fleet, &tiny()).await["template"]["id"].clone();
        let body = server_of(&fleet, node.id, &template, "tiny").await;
        let server = fleet.offline_from(&node, &body).await.server;
        let owner = fleet.user("owner").await;
        fleet.set_owner(server, &owner).await;
        Self {
            fleet,
            node,
            template,
            server,
            owner,
        }
    }

    fn path(&self, last: &str) -> String {
        format!("/servers/{}/{last}", self.server)
    }

    async fn startup(&self, user: &User) -> Value {
        let reply = self.fleet.get(user, &self.path("startup")).await;
        assert_eq!(reply.status, 200, "GET startup: {reply:?}");
        reply.json()
    }

    async fn patch(&self, user: &User, body: &Value) -> Reply {
        self.fleet
            .request(Method::PATCH, &self.path("startup"), Some(user), Some(body))
            .await
    }

    /// A change by the admin that has to succeed.
    async fn set(&self, body: Value) -> Value {
        let reply = self.patch(&self.fleet.admin, &body).await;
        assert_eq!(reply.status, 200, "PATCH {body}: {reply:?}");
        reply.json()
    }

    async fn upgrade(&self, body: &Value) -> Reply {
        self.fleet
            .post(&self.fleet.admin, &self.path("upgrade"), body)
            .await
    }

    /// Saves a new version of the server's template and returns its ID.
    async fn publish(&self, template: &Value) -> Value {
        change(&self.fleet, &self.template, template).await["template"]["id"].clone()
    }

    /// Everything a refused request must leave as it was.
    async fn untouched(&self) -> (Value, usize) {
        settle().await;
        (
            self.startup(&self.fleet.admin).await,
            self.node.commands().len(),
        )
    }

    /// The settings the node has been given last.
    fn spec(&self) -> ServerSpec {
        self.node.specs(self.server).pop().expect("settings")
    }

    async fn reconnect(&self, state: State) -> FakeNode {
        self.fleet.state.hub.disconnect(self.node.id).await;
        FakeNode::connect(
            self.fleet.state.hub.clone(),
            self.node.id,
            vec![(self.server, state)],
        )
        .await
    }
}

fn values(startup: &Value) -> BTreeMap<String, String> {
    startup["variables"]
        .as_array()
        .expect("variables")
        .iter()
        .map(|variable| {
            (
                variable["key"].as_str().expect("key").to_owned(),
                variable["value"].as_str().expect("value").to_owned(),
            )
        })
        .collect()
}

fn keys(startup: &Value) -> Vec<String> {
    values(startup).into_keys().collect()
}

fn env<'a>(spec: &'a ServerSpec, key: &str) -> Option<&'a str> {
    spec.environment.get(key).map(String::as_str)
}

fn members(value: &Value) -> Vec<&str> {
    let mut members: Vec<&str> = value
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    members.sort_unstable();
    members
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn startup_shows_the_command_image_and_variables_of_the_server(pool: PgPool) {
    let world = World::new(&pool).await;

    let shown = world.startup(&world.fleet.admin).await;

    assert_eq!(
        members(&shown),
        [
            "command",
            "default_command",
            "image",
            "images",
            "latest_template_id",
            "template_id",
            "template_version",
            "variables"
        ]
    );
    assert_eq!(shown["template_id"], world.template);
    assert_eq!(shown["template_version"], 1);
    assert!(shown["latest_template_id"].is_null());
    assert_eq!(shown["command"], COMMAND);
    assert_eq!(shown["default_command"], COMMAND);
    assert_eq!(shown["image"], "example.test/yolk:1");
    assert_eq!(
        shown["images"],
        json!([
            { "label": "Stable", "image": "example.test/yolk:1" },
            { "label": "Testing", "image": "example.test/yolk:2" }
        ])
    );
    assert_eq!(
        shown["variables"][0],
        json!({
            "key": "NAME", "label": "Name", "description": "", "default": "world",
            "editable": true, "hidden": false, "optional": false, "value": "world",
            "rules": { "type": "string", "min": 1, "max": 64, "pattern": null }
        })
    );
    assert_eq!(keys(&shown), ["NAME", "SLOTS", "TOKEN"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn hidden_variables_are_shown_to_admins_only(pool: PgPool) {
    let world = World::new(&pool).await;
    let member = world.fleet.user("member").await;
    world
        .fleet
        .share(world.server, &member, &["startup.read", "startup.write"])
        .await;

    for user in [&world.owner, &member] {
        assert_eq!(keys(&world.startup(user).await), ["NAME", "SLOTS"]);
        let reply = world.patch(user, &json!({ "variables": {} })).await;
        assert_eq!(reply.status, 200, "{reply:?}");
        assert_eq!(keys(&reply.json()), ["NAME", "SLOTS"]);
        assert!(!reply.text().contains("hidden-default"), "{reply:?}");
    }
    assert_eq!(
        keys(&world.startup(&world.fleet.admin).await),
        ["NAME", "SLOTS", "TOKEN"]
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_change_is_returned_stored_and_sent_to_the_node_at_once(pool: PgPool) {
    let world = World::new(&pool).await;
    let kinds = world.node.kinds(world.server);
    let body = json!({ "image": "example.test/yolk:2", "variables": { "NAME": "Survival" } });

    let reply = world.patch(&world.owner, &body).await;

    assert_eq!(reply.status, 200, "{reply:?}");
    let changed = reply.json();
    assert_eq!(changed["image"], "example.test/yolk:2");
    assert_eq!(values(&changed)["NAME"], "Survival");
    assert_eq!(values(&changed)["SLOTS"], "10");
    assert_eq!(world.startup(&world.owner).await, changed);
    let spec = world
        .node
        .wait_for_spec(world.server, "NAME=Survival", |spec| {
            env(spec, "NAME") == Some("Survival")
        })
        .await;
    assert_eq!(spec.image, "example.test/yolk:2");
    assert_eq!(spec.startup, COMMAND);
    assert_eq!(spec.config_files[0].set["name"], "Survival");
    assert_eq!(env(&spec, "TOKEN"), Some("hidden-default"));
    let server = world
        .fleet
        .read(&format!("/servers/{}", world.server))
        .await;
    assert_eq!(server["image"], "example.test/yolk:2");
    settle().await;
    let after = world.node.kinds(world.server);
    assert!(
        after[kinds.len()..].iter().all(|kind| *kind == "apply"),
        "only settings are sent: {after:?}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_the_body_leaves_out_stays(pool: PgPool) {
    let world = World::new(&pool).await;
    let set = world
        .set(json!({
            "image": "example.test/yolk:2",
            "variables": { "NAME": "kept", "SLOTS": "20", "TOKEN": "s3cret" },
            "command": "other {{SLOTS}}"
        }))
        .await;

    assert_eq!(world.set(json!({})).await, set);
    let one = world.set(json!({ "variables": { "SLOTS": "30" } })).await;

    assert_eq!(one["image"], "example.test/yolk:2");
    assert_eq!(one["command"], "other {{SLOTS}}");
    assert_eq!(
        values(&one),
        BTreeMap::from([
            ("NAME".to_owned(), "kept".to_owned()),
            ("SLOTS".to_owned(), "30".to_owned()),
            ("TOKEN".to_owned(), "s3cret".to_owned()),
        ])
    );
    let back = world.set(json!({ "image": "example.test/yolk:1" })).await;
    assert_eq!(back["command"], "other {{SLOTS}}");
    assert_eq!(values(&back), values(&one));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn others_than_admins_change_only_what_the_template_allows(pool: PgPool) {
    let world = World::new(&pool).await;
    let member = world.fleet.user("member").await;
    world
        .fleet
        .share(world.server, &member, &["startup.write"])
        .await;
    let before = world.untouched().await;

    for user in [&world.owner, &member] {
        for (key, value) in [
            // Only admins may change it.
            ("SLOTS", "11"),
            // Hidden, although the template says editable.
            ("TOKEN", "mine"),
            ("NOPE", "x"),
            ("SERVER_PORT", "1"),
            ("STARTUP", "sh"),
        ] {
            let body = json!({ "variables": { "NAME": "also", key: value } });
            let reply = world.patch(user, &body).await;
            assert_invalid_fields(&reply, &[&format!("variables.{key}")]);
        }
    }
    assert_eq!(world.untouched().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn every_bad_value_is_named_and_nothing_is_changed(pool: PgPool) {
    let world = World::new(&pool).await;
    let before = world.untouched().await;

    let reply = world
        .patch(
            &world.fleet.admin,
            &json!({
                "image": "example.test/yolk:3",
                "variables": { "NAME": "", "SLOTS": "101", "NOPE": "x" }
            }),
        )
        .await;
    assert_invalid_fields(
        &reply,
        &[
            "image",
            "variables.NAME",
            "variables.SLOTS",
            "variables.NOPE",
        ],
    );
    for value in ["a\nb", "a\u{0000}b", "a\rb", &"n".repeat(65)] {
        let body = json!({ "variables": { "NAME": value } });
        let reply = world.patch(&world.fleet.admin, &body).await;
        assert_invalid_fields(&reply, &["variables.NAME"]);
    }
    for body in [
        json!({ "variables": { "NAME": 5 } }),
        json!({ "variables": [] }),
        json!({ "image": 1 }),
        json!({ "command": ["sh"] }),
    ] {
        let reply = world.patch(&world.fleet.admin, &body).await;
        assert_problem(&reply, 400, "bad_request");
    }
    assert_eq!(world.untouched().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_value_stays_text_all_the_way_to_the_node(pool: PgPool) {
    let world = World::new(&pool).await;

    for value in [
        "$(touch pwned)",
        "`id`",
        "; rm -rf / #",
        "${HOME}",
        "{{SERVER_PORT}}",
        "a \"b\" 'c' \\",
    ] {
        let body = json!({ "variables": { "NAME": value } });
        let reply = world.patch(&world.owner, &body).await;
        assert_eq!(reply.status, 200, "{value}: {reply:?}");

        let spec = world
            .node
            .wait_for_spec(world.server, value, |spec| env(spec, "NAME") == Some(value))
            .await;
        assert_eq!(spec.startup, COMMAND, "never filled in: {value}");
        assert_eq!(spec.config_files[0].set["name"], value);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_admins_edit_the_command(pool: PgPool) {
    let world = World::new(&pool).await;
    let member = world.fleet.user("member").await;
    let all = [
        "console.read",
        "console.write",
        "files.write",
        "startup.read",
        "startup.write",
        "server.reinstall",
    ];
    world.fleet.share(world.server, &member, &all).await;
    let before = world.untouched().await;

    for user in [&world.owner, &member] {
        for body in [
            json!({ "command": "sh -c id" }),
            json!({ "command": null }),
            json!({ "command": COMMAND }),
            json!({ "command": "sh", "variables": { "NAME": "also" } }),
            json!({ "command": "sh", "image": "example.test/yolk:2" }),
            // Whatever else the body holds.
            json!({ "command": "{{NOPE}}", "image": "none", "variables": { "SLOTS": "0" } }),
        ] {
            let reply = world.patch(user, &body).await;
            assert_problem(&reply, 403, "forbidden");
        }
    }
    assert_eq!(world.untouched().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_owner_or_member_who_was_granted_it_edits_the_command(pool: PgPool) {
    let world = World::new(&pool).await;
    let member = world.fleet.user("member").await;
    let only_command = world.fleet.user("only-command").await;
    let granted = ["startup.read", "startup.write", "startup.command"];
    world.fleet.share(world.server, &member, &granted).await;
    world
        .fleet
        .share(world.server, &world.owner, &["startup.command"])
        .await;
    world
        .fleet
        .share(world.server, &only_command, &["startup.command"])
        .await;
    let path = format!("/servers/{}", world.server);

    for user in [&world.owner, &member] {
        let server = world.fleet.get(user, &path).await.json();
        let held = server["permissions"].as_array().expect("permissions");
        assert!(held.contains(&json!("startup.command")), "{server}");
        assert!(!held.contains(&json!("server.delete")), "{server}");

        let reply = world
            .patch(user, &json!({ "command": "own {{NAME}}" }))
            .await;
        assert_eq!(reply.status, 200);
        assert_eq!(reply.json()["command"], "own {{NAME}}");
        let reply = world.patch(user, &json!({ "command": null })).await;
        assert_eq!(reply.json()["command"], COMMAND);
        // It opens nothing else that is for admins.
        let shown = world.startup(user).await;
        let all = world.startup(&world.fleet.admin).await;
        let count = |startup: &Value| startup["variables"].as_array().map(Vec::len);
        assert!(count(&shown) < count(&all), "hidden settings stay hidden");
    }

    // The owner's row adds to what they may do, and shows the server once.
    let list = world.fleet.get(&world.owner, "/servers").await.json();
    assert_eq!(list["items"].as_array().map(Vec::len), Some(1), "{list}");

    let before = world.untouched().await;
    let reply = world.patch(&only_command, &json!({ "command": "x" })).await;
    assert_problem(&reply, 403, "forbidden");
    world.fleet.suspend(world.server).await;
    for user in [&world.owner, &member] {
        let reply = world.patch(user, &json!({ "command": "x" })).await;
        assert_problem(&reply, 403, "forbidden");
    }
    assert_eq!(world.untouched().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admins_command_may_use_the_templates_variables_and_the_built_ins(pool: PgPool) {
    let world = World::new(&pool).await;
    let command =
        "run {{NAME}} {{SLOTS}} {{TOKEN}} {{SERVER_MEMORY}} {{SERVER_IP}} {{SERVER_PORT}} $(x)";

    let changed = world.set(json!({ "command": command })).await;

    assert_eq!(changed["command"], command);
    assert_eq!(changed["default_command"], COMMAND);
    assert_eq!(world.startup(&world.owner).await["command"], command);
    let spec = world
        .node
        .wait_for_spec(world.server, "the command", |spec| spec.startup == command)
        .await;
    assert_eq!(spec.image, "example.test/yolk:1");
    // Other changes keep it.
    let changed = world.set(json!({ "variables": { "NAME": "x" } })).await;
    assert_eq!(changed["command"], command);

    let back = world.set(json!({ "command": null })).await;

    assert_eq!(back["command"], COMMAND);
    world
        .node
        .wait_for_spec(world.server, "the template's command", |spec| {
            spec.startup == COMMAND
        })
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_command_that_cannot_start_a_server_is_refused(pool: PgPool) {
    let world = World::new(&pool).await;
    let before = world.untouched().await;

    for command in [
        "run {{NOPE}}",
        "run {{name}}",
        "run {{server.build.default.port}}",
        "",
        "   ",
        "run\u{0000}",
    ] {
        let body = json!({ "command": command, "variables": { "NAME": "also" } });
        let reply = world.patch(&world.fleet.admin, &body).await;
        assert_invalid_fields(&reply, &["command"]);
    }
    assert_eq!(world.untouched().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn changes_made_while_the_node_is_away_reach_it_before_the_next_start(pool: PgPool) {
    let world = World::new(&pool).await;
    world.fleet.state.hub.disconnect(world.node.id).await;

    let reply = world
        .patch(&world.owner, &json!({ "variables": { "NAME": "later" } }))
        .await;
    assert_eq!(reply.status, 200, "{reply:?}");
    world.set(json!({ "command": "later {{NAME}}" })).await;
    assert_eq!(values(&world.startup(&world.owner).await)["NAME"], "later");

    let again = world.reconnect(State::Offline).await;

    again
        .wait_for_spec(world.server, "the changes", |spec| {
            env(spec, "NAME") == Some("later") && spec.startup == "later {{NAME}}"
        })
        .await;
    world.fleet.server_state(world.server, "offline").await;
    let reply = world.fleet.power(&world.owner, world.server, "start").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    let spec = again.spec_before(world.server, "start", 1).await;
    assert_eq!(env(&spec, "NAME"), Some("later"));
    assert_eq!(spec.startup, "later {{NAME}}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_running_server_is_told_and_not_restarted(pool: PgPool) {
    let world = World::new(&pool).await;
    let reply = world.fleet.power(&world.owner, world.server, "start").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    world.node.report(world.server, State::Running).await;
    world.fleet.server_state(world.server, "running").await;
    let kinds = world.node.kinds(world.server).len();

    let reply = world
        .patch(&world.owner, &json!({ "variables": { "NAME": "next" } }))
        .await;

    assert_eq!(reply.status, 200, "{reply:?}");
    world
        .node
        .wait_for_spec(world.server, "NAME=next", |spec| {
            env(spec, "NAME") == Some("next")
        })
        .await;
    settle().await;
    let after = world.node.kinds(world.server);
    assert!(
        after[kinds..].iter().all(|kind| *kind == "apply"),
        "{after:?}"
    );
    let server = world
        .fleet
        .read(&format!("/servers/{}", world.server))
        .await;
    assert_eq!(server["status"]["state"], "running");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_reinstall_installs_with_the_new_values(pool: PgPool) {
    let world = World::new(&pool).await;
    world.set(json!({ "variables": { "SLOTS": "64" } })).await;

    let reply = world
        .fleet
        .reinstall(&world.owner, world.server, "tiny")
        .await;

    assert_eq!(reply.status, 202, "{reply:?}");
    let spec = world.node.spec_before(world.server, "install", 2).await;
    assert_eq!(env(&spec, "SLOTS"), Some("64"));
}

/// Both kinds of change, each of which must be refused.
async fn assert_both_conflict(world: &World) {
    let before = world.untouched().await;
    for body in [
        json!({ "variables": { "NAME": "now" } }),
        json!({ "command": "now" }),
        json!({ "image": "example.test/yolk:2" }),
    ] {
        let reply = world.patch(&world.fleet.admin, &body).await;
        assert_problem(&reply, 409, "conflict");
    }
    let reply = world
        .upgrade(&json!({ "template_id": world.template }))
        .await;
    assert_problem(&reply, 409, "conflict");
    assert_eq!(world.untouched().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nothing_is_changed_during_an_install_or_reinstall(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let template = add(&fleet, &tiny()).await["template"]["id"].clone();
    let body = server_of(&fleet, node.id, &template, "tiny").await;
    let server = fleet.installing_from(&node, &body).await.server;
    node.report(server, State::Installing).await;
    fleet.server_state(server, "installing").await;
    let owner = fleet.user("owner").await;
    let world = World {
        fleet,
        node,
        template,
        server,
        owner,
    };
    assert_both_conflict(&world).await;

    world.node.report(server, State::Offline).await;
    world.node.wait_for(server, "start", 1).await;
    world.node.report(server, State::Offline).await;
    world.fleet.server_state(server, "offline").await;
    let reply = world
        .fleet
        .reinstall(&world.fleet.admin, server, "tiny")
        .await;
    assert_eq!(reply.status, 202, "{reply:?}");
    world.node.wait_for(server, "install", 2).await;
    assert_both_conflict(&world).await;
    world.node.report(server, State::Installing).await;
    world.fleet.server_state(server, "installing").await;
    assert_both_conflict(&world).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nothing_is_changed_while_a_server_is_being_deleted(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.accept_deletes(1000);
    let reply = world
        .fleet
        .delete_server(&world.fleet.admin, world.server, "tiny")
        .await;
    assert_eq!(reply.status, 202, "{reply:?}");
    world.node.wait_for(world.server, "delete", 1).await;
    let count = world.node.specs(world.server).len();

    let reply = world
        .patch(&world.fleet.admin, &json!({ "variables": { "NAME": "x" } }))
        .await;
    assert_problem(&reply, 409, "conflict");
    let reply = world
        .upgrade(&json!({ "template_id": world.template }))
        .await;
    assert_problem(&reply, 409, "conflict");
    settle().await;
    assert_eq!(world.node.specs(world.server).len(), count);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_value_can_be_fixed_after_a_failed_install(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let template = add(&fleet, &tiny()).await["template"]["id"].clone();
    let body = server_of(&fleet, node.id, &template, "tiny").await;
    let created = fleet.installing_from(&node, &body).await;
    let server = created.server;
    node.report(server, State::InstallFailed).await;
    fleet.server_state(server, "install_failed").await;
    // The state is stored before the job is closed, and until then a change is refused.
    fleet.job_status(created.job, "failed").await;

    let reply = fleet
        .request(
            Method::PATCH,
            &format!("/servers/{server}/startup"),
            Some(&fleet.admin),
            Some(&json!({ "variables": { "NAME": "fixed" } })),
        )
        .await;

    assert_eq!(reply.status, 200, "{reply:?}");
    let reply = fleet.reinstall(&fleet.admin, server, "tiny").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    let spec = node.spec_before(server, "install", 2).await;
    assert_eq!(env(&spec, "NAME"), Some("fixed"));
}

/// A new version that differs from [`tiny`] in every part of the settings a node gets.
fn replaced() -> Value {
    json!({
        "schema": "kurogane/v1",
        "name": "Replaced",
        "symbol": "Rp",
        "capabilities": ["other"],
        "images": { "New": "example.test/new:9" },
        "startup": "new-command {{NAME}} {{EXTRA}}",
        "ready": { "contains": ["different"] },
        "stop": { "signal": "SIGQUIT", "timeout": "5s" },
        "install": {
            "image": "example.test/new-installer:9",
            "entrypoint": "sh",
            "script": "#!/bin/sh\nrm -rf /mnt/server/*\n",
            "timeout": "90s",
            "root": true
        },
        "variables": [
            {
                "key": "NAME", "label": "Name", "default": "replaced", "editable": false,
                "rules": { "type": "choice", "options": ["replaced"] }
            },
            {
                "key": "EXTRA", "label": "Extra", "default": "more",
                "rules": { "type": "string", "max": 8 }
            }
        ],
        "config_files": [{
            "path": "other.yml", "parser": "yaml", "set": { "name": "{{NAME}}" }
        }]
    })
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn editing_a_template_changes_nothing_for_a_server_it_made(pool: PgPool) {
    let mut world = World::new(&pool).await;
    let server = world.server;
    world.set(json!({ "variables": { "NAME": "mine" } })).await;
    world
        .node
        .wait_for_spec(server, "NAME=mine", |spec| {
            env(spec, "NAME") == Some("mine")
        })
        .await;
    let spec = world.spec();
    let shown = world.startup(&world.fleet.admin).await;
    let listed = world.fleet.read(&format!("/servers/{server}")).await;
    let sent = world.node.commands().len();

    let latest = world.publish(&replaced()).await;

    settle().await;
    assert_eq!(world.node.commands().len(), sent, "saving sends nothing");
    let mut expected = shown.clone();
    expected["latest_template_id"] = latest.clone();
    assert_eq!(world.startup(&world.fleet.admin).await, expected);
    let now = world.fleet.read(&format!("/servers/{server}")).await;
    assert_eq!(now["template"], listed["template"]);
    assert_eq!(now["image"], listed["image"]);

    // A start.
    let reply = world.fleet.power(&world.owner, server, "start").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    assert_eq!(world.node.spec_before(server, "start", 2).await, spec);
    world.node.report(server, State::Offline).await;

    // A node that connects again.
    let node = world.reconnect(State::Offline).await;
    world.fleet.server_state(server, "offline").await;
    let reply = world.fleet.power(&world.owner, server, "start").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    node.wait_for(server, "start", 1).await;
    assert!(
        node.specs(server).iter().all(|sent| *sent == spec),
        "{:#?}",
        node.specs(server)
    );

    // A panel that starts again.
    world.fleet.restart().await;
    let node = FakeNode::connect(
        world.fleet.state.hub.clone(),
        world.node.id,
        vec![(server, State::Offline)],
    )
    .await;
    world.fleet.server_state(server, "offline").await;
    let reply = world.fleet.power(&world.owner, server, "start").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    node.wait_for(server, "start", 1).await;
    node.report(server, State::Offline).await;
    world.fleet.server_state(server, "offline").await;

    // A reinstall, which runs the old script.
    let reply = world.fleet.reinstall(&world.owner, server, "tiny").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    node.wait_for(server, "install", 1).await;
    let sent = node.specs(server);
    assert!(!sent.is_empty(), "settings go with an install");
    assert!(sent.iter().all(|sent| *sent == spec), "{sent:#?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_on_an_older_version_is_changed_by_that_versions_rules(pool: PgPool) {
    let world = World::new(&pool).await;
    world.publish(&replaced()).await;
    let spec = world.spec();

    // Allowed by the server's version and refused by the latest one.
    let reply = world
        .patch(
            &world.owner,
            &json!({ "variables": { "NAME": "anything" }, "image": "example.test/yolk:2" }),
        )
        .await;

    assert_eq!(reply.status, 200, "{reply:?}");
    let changed = world
        .node
        .wait_for_spec(world.server, "NAME=anything", |spec| {
            env(spec, "NAME") == Some("anything")
        })
        .await;
    assert_eq!(changed.image, "example.test/yolk:2");
    assert_eq!(changed.startup, spec.startup);
    assert_eq!(changed.install, spec.install);
    assert_eq!(changed.stop, spec.stop);
    assert_eq!(changed.ready_contains, spec.ready_contains);
    assert_eq!(env(&changed, "EXTRA"), None);
    let reply = world
        .patch(
            &world.fleet.admin,
            &json!({ "image": "example.test/new:9" }),
        )
        .await;
    assert_invalid_fields(&reply, &["image"]);
    let reply = world
        .patch(
            &world.fleet.admin,
            &json!({ "variables": { "EXTRA": "x" } }),
        )
        .await;
    assert_invalid_fields(&reply, &["variables.EXTRA"]);
    let reply = world
        .patch(&world.fleet.admin, &json!({ "command": "x {{EXTRA}}" }))
        .await;
    assert_invalid_fields(&reply, &["command"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_is_upgraded_only_to_the_latest_version_of_its_own_template(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut template = tiny();
    template["description"] = json!("two");
    let second = world.publish(&template).await;
    template["description"] = json!("three");
    let third = change(&world.fleet, &second, &template).await["template"]["id"].clone();
    let other = add(&world.fleet, &tiny()).await["template"]["id"].clone();
    let paper = world.fleet.template().await["id"].clone();
    let before = world.untouched().await;
    assert_eq!(before.0["latest_template_id"], third);

    for id in [
        &second,
        &world.template,
        &other,
        &paper,
        &json!(Uuid::now_v7()),
    ] {
        let reply = world.upgrade(&json!({ "template_id": id })).await;
        assert_invalid_fields(&reply, &["template_id"]);
    }
    for body in [json!({}), json!({ "template_id": "latest" })] {
        assert_problem(&world.upgrade(&body).await, 400, "bad_request");
    }
    assert_eq!(world.untouched().await, before);

    let reply = world.upgrade(&json!({ "template_id": third })).await;

    assert_eq!(reply.status, 200, "{reply:?}");
    let now = reply.json();
    assert_eq!(now["template_id"], third);
    assert_eq!(now["template_version"], 3);
    assert!(now["latest_template_id"].is_null());
    assert_eq!(world.startup(&world.fleet.admin).await, now);
    let server = world
        .fleet
        .read(&format!("/servers/{}", world.server))
        .await;
    assert_eq!(server["template"]["id"], third);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upgrade_keeps_the_values_the_new_version_allows(pool: PgPool) {
    let world = World::new(&pool).await;
    world
        .set(json!({ "variables": { "NAME": "kept", "SLOTS": "50", "TOKEN": "s3cret" } }))
        .await;
    let mut template = tiny();
    // NAME and TOKEN still allow their values, SLOTS does not, and one variable is new.
    template["variables"][0]["default"] = json!("new-default");
    template["variables"][1]["rules"]["max"] = json!(20);
    template["variables"][1]["default"] = json!("12");
    template["variables"]
        .as_array_mut()
        .expect("variables")
        .push(json!({
            "key": "MOTD", "label": "Motd", "default": "hello",
            "rules": { "type": "string", "max": 20 }
        }));
    let latest = world.publish(&template).await;

    let reply = world.upgrade(&json!({ "template_id": latest })).await;

    assert_eq!(reply.status, 200, "{reply:?}");
    let expected = BTreeMap::from(
        [
            ("NAME", "kept"),
            ("SLOTS", "12"),
            ("TOKEN", "s3cret"),
            ("MOTD", "hello"),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned())),
    );
    assert_eq!(values(&reply.json()), expected);
    let spec = world
        .node
        .wait_for_spec(world.server, "MOTD", |spec| env(spec, "MOTD").is_some())
        .await;
    for (key, value) in &expected {
        assert_eq!(env(&spec, key), Some(value.as_str()), "{key}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_variable_that_is_gone_is_gone_after_the_upgrade(pool: PgPool) {
    let world = World::new(&pool).await;
    world
        .set(json!({ "variables": { "TOKEN": "s3cret" } }))
        .await;
    let mut template = tiny();
    template["variables"]
        .as_array_mut()
        .expect("variables")
        .remove(2);
    let latest = world.publish(&template).await;

    let reply = world
        .upgrade(&json!({ "template_id": latest, "variables": { "TOKEN": "x" } }))
        .await;
    assert_invalid_fields(&reply, &["variables.TOKEN"]);
    let reply = world.upgrade(&json!({ "template_id": latest })).await;

    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(keys(&reply.json()), ["NAME", "SLOTS"]);
    let spec = world
        .node
        .wait_for_spec(world.server, "no TOKEN", |spec| {
            env(spec, "TOKEN").is_none()
        })
        .await;
    assert!(!format!("{spec:?}").contains("s3cret"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upgrade_can_set_values_also_ones_only_admins_change(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut template = tiny();
    template["variables"][0]["default"] = json!("new-default");
    let latest = world.publish(&template).await;
    let before = world.untouched().await;

    let reply = world
        .upgrade(&json!({ "template_id": latest, "variables": { "SLOTS": "0", "NOPE": "1" } }))
        .await;
    assert_invalid_fields(&reply, &["variables.SLOTS", "variables.NOPE"]);
    assert_eq!(world.untouched().await, before);
    let reply = world
        .upgrade(&json!({
            "template_id": latest,
            "variables": { "NAME": "set", "SLOTS": "99", "TOKEN": "t" }
        }))
        .await;

    assert_eq!(reply.status, 200, "{reply:?}");
    let now = values(&reply.json());
    assert_eq!(
        (&now["NAME"][..], &now["SLOTS"][..], &now["TOKEN"][..]),
        ("set", "99", "t")
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upgrade_that_needs_a_value_changes_nothing_until_it_is_given(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut template = tiny();
    template["variables"]
        .as_array_mut()
        .expect("variables")
        .push(json!({
            "key": "TERMS", "label": "I accept the terms", "default": "false",
            "editable": true, "rules": { "type": "boolean", "must_be_true": true }
        }));
    let latest = world.publish(&template).await;
    let before = world.untouched().await;

    for variables in [
        json!({}),
        json!({ "TERMS": "false" }),
        json!({ "TERMS": "yes" }),
    ] {
        let reply = world
            .upgrade(&json!({ "template_id": latest, "variables": variables }))
            .await;
        assert_invalid_fields(&reply, &["variables.TERMS"]);
    }
    assert_eq!(world.untouched().await, before);
    let reply = world
        .upgrade(&json!({ "template_id": latest, "variables": { "TERMS": "true" } }))
        .await;

    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(values(&reply.json())["TERMS"], "true");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upgrade_keeps_the_image_only_if_the_new_version_lists_it(pool: PgPool) {
    let world = World::new(&pool).await;
    world.set(json!({ "image": "example.test/yolk:2" })).await;
    let mut template = tiny();
    template["images"] = json!({ "Old": "example.test/yolk:0", "Testing": "example.test/yolk:2" });
    let second = world.publish(&template).await;

    let reply = world.upgrade(&json!({ "template_id": second })).await;

    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(reply.json()["image"], "example.test/yolk:2");
    template["images"] = json!({ "Newer": "example.test/yolk:5", "Old": "example.test/yolk:0" });
    let third = change(&world.fleet, &second, &template).await["template"]["id"].clone();
    let reply = world.upgrade(&json!({ "template_id": third })).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(reply.json()["image"], "example.test/yolk:5");
    world
        .node
        .wait_for_spec(world.server, "the new default image", |spec| {
            spec.image == "example.test/yolk:5"
        })
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upgrade_takes_the_new_command_unless_the_server_has_its_own(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut template = tiny();
    template["startup"] = json!("second {{NAME}}");
    let second = world.publish(&template).await;

    let reply = world.upgrade(&json!({ "template_id": second })).await;

    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(reply.json()["command"], "second {{NAME}}");
    assert_eq!(reply.json()["default_command"], "second {{NAME}}");
    world
        .node
        .wait_for_spec(world.server, "the second command", |spec| {
            spec.startup == "second {{NAME}}"
        })
        .await;

    world.set(json!({ "command": "mine {{NAME}}" })).await;
    template["startup"] = json!("third {{NAME}}");
    let third = change(&world.fleet, &second, &template).await["template"]["id"].clone();
    let reply = world.upgrade(&json!({ "template_id": third })).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(reply.json()["command"], "mine {{NAME}}");
    assert_eq!(reply.json()["default_command"], "third {{NAME}}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_command_that_uses_a_variable_that_is_gone_holds_off_the_upgrade(pool: PgPool) {
    let world = World::new(&pool).await;
    world.set(json!({ "command": "run {{TOKEN}}" })).await;
    let mut template = tiny();
    template["variables"]
        .as_array_mut()
        .expect("variables")
        .remove(2);
    let latest = world.publish(&template).await;
    let before = world.untouched().await;

    let reply = world.upgrade(&json!({ "template_id": latest })).await;

    assert_invalid_fields(&reply, &["command"]);
    assert_eq!(world.untouched().await, before);
    world.set(json!({ "command": null })).await;
    let reply = world.upgrade(&json!({ "template_id": latest })).await;
    assert_eq!(reply.status, 200, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upgrade_installs_nothing_until_the_next_reinstall(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut template = tiny();
    template["install"]["script"] = json!("#!/bin/bash\necho second\n");
    template["stop"] = json!({ "signal": "SIGTERM", "timeout": "10s" });
    let latest = world.publish(&template).await;
    let kinds = world.node.kinds(world.server).len();

    let reply = world.upgrade(&json!({ "template_id": latest })).await;

    assert_eq!(reply.status, 200, "{reply:?}");
    world
        .node
        .wait_for_spec(world.server, "the second script", |spec| {
            spec.install
                .as_ref()
                .is_some_and(|install| install.script.ends_with("echo second\n"))
        })
        .await;
    settle().await;
    let after = world.node.kinds(world.server);
    assert!(
        after[kinds..].iter().all(|kind| *kind == "apply"),
        "{after:?}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upgrade_made_while_the_node_is_away_reaches_it_later(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut template = tiny();
    template["startup"] = json!("second {{NAME}}");
    let latest = world.publish(&template).await;
    world.fleet.state.hub.disconnect(world.node.id).await;

    let reply = world.upgrade(&json!({ "template_id": latest })).await;

    assert_eq!(reply.status, 200, "{reply:?}");
    let again = world.reconnect(State::Offline).await;
    again
        .wait_for_spec(world.server, "the second command", |spec| {
            spec.startup == "second {{NAME}}"
        })
        .await;
    assert!(!again.kinds(world.server).contains(&"install"));
}
