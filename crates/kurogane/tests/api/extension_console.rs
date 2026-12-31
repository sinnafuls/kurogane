//! What an extension may do with images and be told of the console, from
//! `docs/api/extensions.md`.

use kurogane_db::PgPool;
use kurogane_proto::v1::{ConsoleLine, ConsoleSource};
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    extensions::{asked, call, install, manifest, package, puppet, recorder},
    fleet::*,
    people::*,
    support::*,
    templates::{add, tiny},
};

const FIRST: &str = "example.test/yolk:1";
const SECOND: &str = "example.test/yolk:2";

/// A running server of the tiny template, which has two images and a hidden variable.
async fn tiny_server(pool: &PgPool) -> (Fleet, FakeNode, Uuid) {
    let fleet = Fleet::start(pool).await;
    let node = fleet.node("london-01").await;
    let template = add(&fleet, &tiny()).await;
    let mut body = fleet.server_body(node.id, "smp").await;
    body["template_id"] = template["template"]["id"].clone();
    body["variables"] = json!({ "TOKEN": "s3cret-value-9" });
    let server = fleet.running_from(&node, &body).await.server;
    (fleet, node, server)
}

async fn image_of(fleet: &Fleet, server: Uuid) -> Value {
    fleet.read(&format!("/servers/{server}/startup")).await["image"].clone()
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_image_is_switched_as_the_startup_page_would(pool: PgPool) {
    let (fleet, node, server) = tiny_server(&pool).await;
    let grants = ["image.write"];
    install(&fleet, package(&manifest("tool", &grants), &puppet())).await;
    install(&fleet, package(&manifest("bare", &[]), &puppet())).await;
    let viewer = fleet.user("viewer").await;
    fleet.share(server, &viewer, &["startup.read"]).await;
    let other = fleet.running(&node, "other").await.server;
    let writer = fleet.user("writer").await;
    fleet.share(server, &writer, &["startup.read"]).await;
    // The permission on one server says nothing about another.
    fleet
        .share(other, &writer, &["startup.read", "startup.write"])
        .await;

    let ask =
        async |user: &User, question: Value| asked(&fleet, user, server, "tool", &question).await;
    let set = |image: &str| json!({ "call": "image.set", "image": image });
    let listed = ask(&viewer, json!({ "call": "image.list" })).await;
    assert_eq!(
        listed["ok"],
        json!([
            { "label": "Stable", "image": FIRST, "current": true },
            { "label": "Testing", "image": SECOND, "current": false },
        ])
    );
    for user in [&viewer, &writer] {
        assert_eq!(ask(user, set(SECOND)).await["error"]["code"], "forbidden");
    }
    let wrong = ask(&fleet.admin, set("evil.test/image:1")).await;
    assert_eq!(wrong["error"]["code"], "validation_failed");
    // A call is about one server: the module cannot name another.
    let mut named = set(SECOND);
    named["server"] = json!(other);
    assert_eq!(
        ask(&fleet.admin, named).await["error"]["code"],
        "bad_request"
    );
    let bare = asked(&fleet, &fleet.admin, server, "bare", &set(SECOND)).await;
    assert_eq!(bare["error"]["code"], "forbidden");
    assert_eq!(image_of(&fleet, server).await, FIRST);
    assert!(audited(&fleet.pool, "startup.update").await.is_empty());

    assert_eq!(ask(&fleet.admin, set(SECOND)).await, json!({ "ok": null }));
    assert_eq!(image_of(&fleet, server).await, SECOND);
    assert_eq!(
        image_of(&fleet, other).await,
        "ghcr.io/pterodactyl/yolks:java_25"
    );
    let entries = audited(&fleet.pool, "startup.update").await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["details"]["extension"], "tool");
    assert_eq!(entries[0]["details"]["image"], SECOND);

    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    fleet.suspend(server).await;
    let reply = call(&fleet, &owner, server, "tool", &set(FIRST)).await;
    if reply.status == 200 {
        assert_eq!(reply.json()["result"]["error"]["code"], "forbidden");
    } else {
        assert_problem(&reply, 403, "forbidden");
    }
    assert_eq!(image_of(&fleet, server).await, SECOND);
}

fn line(seq: u64, text: &str) -> ConsoleLine {
    let now = OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000;
    ConsoleLine {
        seq,
        at_ms: i64::try_from(now).expect("a time") + 1000,
        source: ConsoleSource::Server.into(),
        text: text.to_owned(),
    }
}

/// The last request that the recorder kept, once there is one.
async fn recorded(fleet: &Fleet) -> Value {
    let deadline = std::time::Instant::now() + SOON;
    loop {
        let found: Option<String> =
            sqlx::query_scalar("SELECT value::text FROM extension_storage WHERE key = 'last'")
                .fetch_optional(&fleet.pool)
                .await
                .expect("read");
        if let Some(found) = found {
            return serde_json::from_str(&found).expect("JSON");
        }
        assert!(std::time::Instant::now() < deadline, "nothing was told");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_phrase_is_told_of_with_its_secrets_hidden(pool: PgPool) {
    let (fleet, node, server) = tiny_server(&pool).await;
    kurogane::extensions::start(&fleet.state, None, false);
    let mut wanted = manifest("tool", &["storage", "console.read"]);
    // Installed without phrases, and given them by an update.
    install(&fleet, package(&wanted, &recorder())).await;
    wanted["version"] = json!("2.0.0");
    wanted["phrases"] = json!([{ "id": "login", "begins": "Login failed" }]);
    install(&fleet, package(&wanted, &recorder())).await;

    let long = "x".repeat(600);
    let said = "<bob> Login failed for 203.0.113.9";
    let text = format!("[12:00:00 ERROR]: Login failed for 203.0.113.9 with s3cret-value-9 {long}");
    node.console(
        server,
        vec![line(1, &format!("[12:00:00 INFO]: {said}")), line(2, &text)],
    )
    .await;

    let told = recorded(&fleet).await;
    assert_eq!(told["kind"], "event");
    assert_eq!(told["event"], "console.phrase");
    assert_eq!(told["person"], Value::Null);
    assert_eq!(told["server"], json!({ "id": server }));
    assert_eq!(told["data"]["phrase"], "login");
    assert!(told["data"]["at"].is_string(), "{told}");
    let line = told["data"]["line"].as_str().expect("line");
    assert!(
        line.starts_with("Login failed for [address] with [hidden] xxx"),
        "{line}"
    );
    assert_eq!(line.chars().count(), 500);
}

#[sqlx::test(migrations = "../../migrations")]
async fn phrases_need_their_grant_a_module_and_a_shape(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let good = json!({ "id": "a", "begins": "Disk quota exceeded" });
    let with = |grants: &[&str], phrases: Value| {
        let mut wanted = manifest("tool", grants);
        wanted["phrases"] = phrases;
        package(&wanted, &puppet())
    };
    let refused = [
        with(&["storage"], json!([good])),
        with(&["console.read"], json!([good, good])),
        with(
            &["console.read"],
            json!([{ "id": "A B", "begins": "Disk quota exceeded" }]),
        ),
        with(&["console.read"], json!([{ "id": "a", "begins": "short" }])),
        with(
            &["console.read"],
            json!([{ "id": "a", "begins": " leading space" }]),
        ),
        with(
            &["console.read"],
            json!([{ "id": "a", "begins": "x".repeat(201) }]),
        ),
    ];
    for zip in refused {
        let reply = crate::extensions::upload(&fleet, &fleet.admin, zip).await;
        assert_problem(&reply, 422, "validation_failed");
    }
    install(&fleet, with(&["console.read"], json!([good]))).await;
}
