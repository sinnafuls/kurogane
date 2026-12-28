//! The sizes of `docs/api/templates.md`: a startup command and each value may be 32 KiB, and all
//! values of a server together 384 KiB. And what a node would refuse is not saved in a template.

use axum::http::Method;
use kurogane_db::PgPool;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::{
    fleet::*,
    support::*,
    templates::{add, change, escaped, post_yaml, raw, server_of, tiny, versions},
};

const KIB: usize = 1024;

/// A template with `count` variables, `V00` and up, whose own rules allow any length.
fn roomy(count: usize, default: &str) -> Value {
    let mut template = tiny();
    template["startup"] = json!("run");
    template["config_files"] = json!([]);
    template["variables"] = (0..count)
        .map(|n| {
            json!({
                "key": format!("V{n:02}"), "label": "V", "default": default,
                "editable": true, "optional": true,
                "rules": { "type": "string", "max": 1_000_000 }
            })
        })
        .collect();
    template
}

/// An offline server of a template.
struct World {
    fleet: Fleet,
    node: FakeNode,
    template: Value,
    server: Uuid,
}

impl World {
    async fn new(pool: &PgPool, template: &Value) -> Self {
        let fleet = Fleet::start(pool).await;
        let node = fleet.node("london-01").await;
        let id = add(&fleet, template).await["template"]["id"].clone();
        let body = server_of(&fleet, node.id, &id, "roomy").await;
        let server = fleet.offline_from(&node, &body).await.server;
        Self {
            fleet,
            node,
            template: id,
            server,
        }
    }

    async fn startup(&self) -> Value {
        self.fleet
            .read(&format!("/servers/{}/startup", self.server))
            .await
    }

    async fn patch(&self, body: &Value) -> Reply {
        let path = format!("/servers/{}/startup", self.server);
        self.fleet
            .request(Method::PATCH, &path, Some(&self.fleet.admin), Some(body))
            .await
    }

    async fn set(&self, key: &str, value: &str) -> Reply {
        self.patch(&json!({ "variables": { key: value } })).await
    }

    async fn upgrade(&self, to: &Value) -> Reply {
        let path = format!("/servers/{}/upgrade", self.server);
        self.fleet
            .post(&self.fleet.admin, &path, &json!({ "template_id": to }))
            .await
    }

    /// Fills `V00` with 32 KiB and `V01` to `V11` with a little less: 392,468 bytes of values,
    /// 748 short of 384 KiB.
    async fn fill(&self) {
        for n in 0..12 {
            let length = if n == 0 { 32 * KIB } else { 32_700 };
            let reply = self.set(&format!("V{n:02}"), &"x".repeat(length)).await;
            assert_eq!(reply.status, 200, "V{n:02}: {:?}", reply.status);
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_value_may_be_32_kib_and_not_a_byte_more(pool: PgPool) {
    let world = World::new(&pool, &roomy(1, "")).await;
    // Bytes, not characters.
    for (longest, over) in [
        ("x".repeat(32 * KIB), "x".repeat(32 * KIB + 1)),
        ("é".repeat(16 * KIB), "é".repeat(16 * KIB) + "x"),
    ] {
        let reply = world.set("V00", &longest).await;
        assert_eq!(reply.status, 200, "{:?}", reply.status);
        world
            .node
            .wait_for_spec(world.server, "the long value", |spec| {
                spec.environment.get("V00") == Some(&longest)
            })
            .await;
        let before = world.startup().await;

        let reply = world.set("V00", &over).await;

        assert_invalid_fields(&reply, &["variables.V00"]);
        assert_eq!(world.startup().await, before);
    }
    let mut body = server_of(&world.fleet, world.node.id, &world.template, "another").await;
    body["variables"] = json!({ "V00": "x".repeat(32 * KIB + 1) });
    let reply = world
        .fleet
        .post(&world.fleet.admin, "/servers", &body)
        .await;
    assert_invalid_fields(&reply, &["variables.V00"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_startup_command_may_be_32_kib_and_not_a_byte_more(pool: PgPool) {
    let world = World::new(&pool, &roomy(1, "")).await;
    let longest = format!("run {}", "x".repeat(32 * KIB - 4));

    let reply = world.patch(&json!({ "command": longest })).await;

    assert_eq!(reply.status, 200, "{:?}", reply.status);
    world
        .node
        .wait_for_spec(world.server, "the long command", |spec| {
            spec.startup == longest
        })
        .await;
    let reply = world
        .patch(&json!({ "command": format!("{longest}x") }))
        .await;
    assert_invalid_fields(&reply, &["command"]);
    assert_eq!(world.startup().await["command"], json!(longest));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn all_values_together_may_be_384_kib_and_the_longest_is_named(pool: PgPool) {
    let world = World::new(&pool, &roomy(13, "")).await;
    world.fill().await;
    let before = world.startup().await;

    // Past 384 KiB of values alone. The change is to `V12`, and the longest is `V00`.
    let reply = world.set("V12", &"x".repeat(1000)).await;

    assert_invalid_fields(&reply, &["variables.V00"]);
    assert_eq!(world.startup().await, before);
    let reply = world.set("V12", &"x".repeat(100)).await;
    assert_eq!(reply.status, 200, "{:?}", reply.status);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_whose_defaults_are_too_much_together_is_not_made(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let template = roomy(13, &"x".repeat(31 * KIB));
    let id = add(&fleet, &template).await["template"]["id"].clone();
    let body = server_of(&fleet, node.id, &id, "too much").await;

    let reply = fleet.post(&fleet.admin, "/servers", &body).await;

    assert_eq!(reply.status, 422, "{:?}", reply.status);
    let field = reply.json()["errors"][0]["field"].clone();
    assert!(
        field.as_str().is_some_and(|f| f.starts_with("variables.V")),
        "{field}"
    );
    assert_eq!(fleet.count("servers").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upgrade_that_would_be_too_much_together_changes_nothing(pool: PgPool) {
    let world = World::new(&pool, &roomy(12, "")).await;
    world.fill().await;
    let mut next = roomy(12, "");
    next["variables"]
        .as_array_mut()
        .expect("variables")
        .push(json!({
            "key": "MORE", "label": "More", "default": "x".repeat(1000),
            "rules": { "type": "string", "max": 2000 }
        }));
    let latest = change(&world.fleet, &world.template, &next).await["template"]["id"].clone();
    let before = world.startup().await;

    let reply = world.upgrade(&latest).await;

    assert_invalid_fields(&reply, &["variables.V00"]);
    assert_eq!(world.startup().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_value_of_32_kib_is_accepted_however_it_is_escaped(pool: PgPool) {
    let world = World::new(&pool, &roomy(1, "")).await;
    // Twice the size as JSON.
    let value = "\"".repeat(32 * KIB);

    let reply = world.set("V00", &value).await;

    assert_eq!(reply.status, 200, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_can_be_made_with_three_values_of_32_kib(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let id = add(&fleet, &roomy(3, "")).await["template"]["id"].clone();
    let mut body = server_of(&fleet, node.id, &id, "large").await;
    body["variables"] = (0..3)
        .map(|n| (format!("V{n:02}"), json!("x".repeat(32 * KIB))))
        .collect::<Map<String, Value>>()
        .into();

    let reply = fleet.post(&fleet.admin, "/servers", &body).await;

    assert_eq!(reply.status, 202, "{reply:?}");
}

/// A body of `POST /upgrade` that fills `V00` to `V11` with 392,468 bytes of values, every one of
/// them written as `\u00XX`.
fn escaped_upgrade(to: &Value) -> String {
    let variables: Vec<String> = (0..12)
        .map(|n| {
            let length = if n == 0 { 32 * KIB } else { 32_700 };
            format!("\"V{n:02}\":{}", escaped(&"x".repeat(length)))
        })
        .collect();
    format!(
        "{{\"template_id\":{to},\"variables\":{{{}}}}}",
        variables.join(",")
    )
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_upgrade_may_set_all_values_however_they_are_escaped(pool: PgPool) {
    let world = World::new(&pool, &roomy(12, "")).await;
    let mut next = roomy(12, "");
    next["description"] = json!("a later version");
    let latest = change(&world.fleet, &world.template, &next).await["template"]["id"].clone();
    let body = escaped_upgrade(&latest);
    assert!(body.len() > 2_300_000, "{}", body.len());
    let path = format!("/servers/{}/upgrade", world.server);

    let reply = raw(&world.fleet, Method::POST, &path, body).await;

    assert_eq!(reply.status, 200, "{:?}", reply.status);
    assert_eq!(reply.json()["template_id"], latest);
    world
        .node
        .wait_for_spec(world.server, "the long values", |spec| {
            spec.environment.get("V11").map(String::len) == Some(32_700)
        })
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_body_of_settings_past_what_they_can_take_is_413(pool: PgPool) {
    let world = World::new(&pool, &roomy(1, "")).await;
    let before = world.startup().await;
    let huge = "x".repeat(4 * KIB * KIB);

    for (method, path, body) in [
        (Method::POST, "/servers".to_owned(), json!({ "name": huge })),
        (
            Method::PATCH,
            format!("/servers/{}/startup", world.server),
            json!({ "command": huge }),
        ),
        (
            Method::POST,
            format!("/servers/{}/upgrade", world.server),
            json!({ "template_id": world.template, "variables": { "V00": huge } }),
        ),
    ] {
        let reply = raw(&world.fleet, method, &path, body.to_string()).await;
        assert_problem(&reply, 413, "payload_too_large");
    }
    assert_eq!(world.startup().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn those_who_may_not_change_settings_are_told_before_the_body_is_read(pool: PgPool) {
    let world = World::new(&pool, &roomy(1, "")).await;
    let owner = world.fleet.user("owner").await;
    world.fleet.set_owner(world.server, &owner).await;
    let reader = world.fleet.user("reader").await;
    world
        .fleet
        .share(world.server, &reader, &["startup.read"])
        .await;
    let stranger = world.fleet.user("stranger").await;
    let startup = format!("/servers/{}/startup", world.server);
    let upgrade = format!("/servers/{}/upgrade", world.server);

    // Neither is JSON, so reading it would be a 400 or, for the large one, a 413.
    for body in ["not json".to_owned(), "x".repeat(4 * KIB * KIB)] {
        for (user, method, path, status, code) in [
            (&stranger, Method::PATCH, &startup, 404, "not_found"),
            (&stranger, Method::POST, &upgrade, 404, "not_found"),
            (&reader, Method::PATCH, &startup, 403, "forbidden"),
            (&reader, Method::POST, &upgrade, 403, "forbidden"),
            (&owner, Method::POST, &upgrade, 403, "forbidden"),
        ] {
            let call = Call::new(method, &format!("/api/v1{path}"))
                .origin(ORIGIN)
                .session(&user.token)
                .header("content-type", "application/json")
                .body(body.clone());
            let reply = world.fleet.panel.send(call).await;
            assert_problem(&reply, status, code);
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_template_that_a_node_would_refuse_is_not_saved(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let before = versions(&fleet).await;
    let with = |pointer: &str, value: Value| {
        let mut template = tiny();
        *template.pointer_mut(pointer).expect("a member") = value;
        template
    };
    let mut no_key = tiny();
    no_key["variables"][1]["key"] = json!("K".repeat(129));

    for (what, template, mentions) in [
        (
            "an image with a space",
            with("/images/Stable", json!("example.test/a b")),
            "image",
        ),
        (
            "an image that is an option",
            with("/images/Stable", json!("--privileged")),
            "image",
        ),
        (
            "an install image with a line break",
            with("/install/image", json!("example.test/a\nb")),
            "image",
        ),
        (
            "no entrypoint",
            with("/install/entrypoint", json!("")),
            "entrypoint",
        ),
        (
            "a stop command of two lines",
            with("/stop/command", json!("quit\nop me")),
            "stop",
        ),
        ("a key of 129 characters", no_key, "key"),
        (
            "a startup command over 32 KiB",
            with("/startup", json!("x".repeat(32 * KIB + 1))),
            "startup",
        ),
    ] {
        let reply = post_yaml(&fleet, &template.to_string(), "custom", false).await;

        assert_invalid_fields(&reply, &["yaml"]);
        let message = reply.json()["errors"][0]["message"].clone();
        assert!(
            message.as_str().is_some_and(|m| m.contains(mentions)),
            "{what}: {message}"
        );
    }
    assert_eq!(versions(&fleet).await, before);
}
