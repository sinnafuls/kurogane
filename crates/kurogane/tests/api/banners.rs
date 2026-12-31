//! Banners, from `docs/api/extensions.md`.

use axum::http::Method;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    extensions::{approve, manifest, package, puppet, says, upload},
    fleet::*,
    people::*,
    support::*,
};

async fn add(fleet: &Fleet, id: &str, grants: &[&str], wasm: &[u8]) {
    let zip = package(&manifest(id, grants), wasm);
    let reply = upload(fleet, &fleet.admin, zip).await;
    let inspection = assert_status(&reply, 200).json();
    approve(fleet, &inspection).await;
}

/// What the panel answered the module, asked from the admin page.
async fn ask(fleet: &Fleet, id: &str, input: &Value) -> Value {
    let path = format!("/admin/extensions/{id}/call");
    let body = json!({ "method": "run", "input": input });
    let reply = fleet.post(&fleet.admin, &path, &body).await;
    assert_status(&reply, 200).json()["result"].clone()
}

fn at(minutes: i64) -> String {
    (OffsetDateTime::now_utc() + Duration::minutes(minutes))
        .format(&Rfc3339)
        .expect("a time")
}

/// A `banner.set` that began a minute ago.
fn banner(audience: &Value, title: &str) -> Value {
    json!({
        "call": "banner.set", "audience": audience, "kind": "info", "title": title,
        "text": "**soon**", "from": at(-1), "until": at(60), "notify": false,
    })
}

async fn set(fleet: &Fleet, question: &Value) -> Uuid {
    let answer = ask(fleet, "news", question).await;
    uuid(&answer["ok"])
}

async fn seen(fleet: &Fleet, user: &User) -> Vec<String> {
    let reply = fleet.get(user, "/banners").await;
    let list = assert_status(&reply, 200).json();
    let mut titles: Vec<String> = list
        .as_array()
        .expect("a list")
        .iter()
        .map(|one| one["title"].as_str().expect("title").to_owned())
        .collect();
    titles.sort();
    titles
}

async fn dismiss(fleet: &Fleet, user: &User, banner: Uuid) -> Reply {
    let path = format!("/banners/{banner}/dismiss");
    fleet.request(Method::POST, &path, Some(user), None).await
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_banner_reaches_those_with_a_server_there(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let london = fleet.node("london-01").await;
    let paris = fleet.node("paris-01").await;
    let server = fleet.running(&london, "smp").await.server;
    let [owner, member, other] = [
        fleet.user("owner").await,
        fleet.user("member").await,
        fleet.user("other").await,
    ];
    fleet.set_owner(server, &owner).await;
    let body = json!({ "login": "member", "permissions": ["console.read"] });
    let path = format!("/servers/{server}/members");
    assert!(fleet.post(&owner, &path, &body).await.status.is_success());
    // An admin who has no server there.
    let watcher = crate::fleet::user(&pool, "watcher", true).await;
    add(&fleet, "news", &["banners"], &puppet()).await;

    let template = fleet.template().await["id"].clone();
    set(&fleet, &banner(&json!({ "to": "all" }), "all")).await;
    set(
        &fleet,
        &banner(&json!({ "to": "node", "id": london.id }), "london"),
    )
    .await;
    set(
        &fleet,
        &banner(&json!({ "to": "node", "id": paris.id }), "paris"),
    )
    .await;
    set(
        &fleet,
        &banner(&json!({ "to": "template", "id": template }), "paper"),
    )
    .await;
    let there = ["all", "london", "paper"];
    assert_eq!(seen(&fleet, &owner).await, there);
    assert_eq!(seen(&fleet, &member).await, there);
    assert_eq!(seen(&fleet, &other).await, ["all"]);
    assert_eq!(seen(&fleet, &watcher).await, ["all"]);

    // A server that moves changes who sees it at once.
    for sql in [
        "UPDATE allocations SET server_id = NULL, is_primary = false WHERE server_id = $1",
        "UPDATE servers SET node_id = (SELECT id FROM nodes WHERE name = 'paris-01') WHERE id = $1",
    ] {
        sqlx::query(sql)
            .bind(server)
            .execute(&pool)
            .await
            .expect("moved");
    }
    assert_eq!(seen(&fleet, &owner).await, ["all", "paper", "paris"]);
    assert_eq!(seen(&fleet, &member).await, ["all", "paper", "paris"]);

    // Every version of the template counts, not only the one that was named.
    let newer = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO templates (id, slug, version, source, definition) \
         SELECT $1, slug, version + 1, source, definition FROM templates WHERE id = $2",
    )
    .bind(newer)
    .bind(uuid(&template))
    .execute(&pool)
    .await
    .expect("a newer version");
    sqlx::query("UPDATE servers SET template_id = $1")
        .bind(newer)
        .execute(&pool)
        .await
        .expect("upgraded");
    assert_eq!(seen(&fleet, &owner).await, ["all", "paper", "paris"]);
    let list = ask(&fleet, "news", &json!({ "call": "banner.list" })).await;
    let paper = list["ok"]
        .as_array()
        .expect("list")
        .iter()
        .find(|one| one["title"] == "paper")
        .expect("there")
        .clone();
    assert_eq!(paper["audience"], json!({ "to": "template", "id": newer }));
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_dismissed_banner_stays_away_until_it_changes(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let [ada, ben] = [fleet.user("ada").await, fleet.user("ben").await];
    add(&fleet, "news", &["banners"], &puppet()).await;
    let mut question = banner(&json!({ "to": "all" }), "hello");
    let id = set(&fleet, &question).await;

    let reply = fleet.get(&ada, "/banners").await.json();
    assert_eq!(reply[0]["id"], json!(id));
    assert_eq!(reply[0]["kind"], "info");
    assert_eq!(reply[0]["text"], "**soon**");
    assert!(reply[0]["from"].is_string() && reply[0]["until"].is_string());

    assert_status(&dismiss(&fleet, &ada, id).await, 204);
    assert_status(&dismiss(&fleet, &ada, id).await, 204);
    assert!(seen(&fleet, &ada).await.is_empty());
    assert_eq!(seen(&fleet, &ben).await, ["hello"]);
    assert_problem(
        &dismiss(&fleet, &ada, Uuid::now_v7()).await,
        404,
        "not_found",
    );

    // Stored again as it was, it stays closed, and nothing is recorded.
    question["id"] = json!(id);
    assert_eq!(set(&fleet, &question).await, id);
    assert!(seen(&fleet, &ada).await.is_empty());
    question["title"] = json!("changed");
    assert_eq!(set(&fleet, &question).await, id);
    assert_eq!(seen(&fleet, &ada).await, ["changed"]);

    let audit = audited(&fleet.pool, "banner.set").await;
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[1]["details"]["extension"], "news", "{audit:?}");
    assert_eq!(audit[1]["details"]["banner"], "changed");

    assert_eq!(
        ask(
            &fleet,
            "news",
            &json!({ "call": "banner.remove", "id": id })
        )
        .await,
        json!({ "ok": null })
    );
    assert!(seen(&fleet, &ben).await.is_empty());
    assert_eq!(audited(&fleet.pool, "banner.remove").await.len(), 1);
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_an_admin_with_the_grant_changes_banners_and_within_limits(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    add(&fleet, "news", &["banners"], &puppet()).await;
    add(&fleet, "quiet", &[], &puppet()).await;
    let all = json!({ "to": "all" });

    let code = |answer: &Value| answer["error"]["code"].as_str().unwrap_or("").to_owned();
    assert_eq!(
        code(&ask(&fleet, "quiet", &banner(&all, "no")).await),
        "forbidden"
    );
    // With a server, even an admin only reads.
    let path = format!("/servers/{server}/extensions/news/call");
    let body = json!({ "method": "run", "input": banner(&all, "no") });
    let reply = fleet.post(&fleet.admin, &path, &body).await;
    assert_eq!(
        code(&assert_status(&reply, 200).json()["result"]),
        "forbidden"
    );

    for (field, value) in [
        ("title", json!("")),
        ("title", json!("x".repeat(101))),
        ("title", json!("two\nlines")),
        ("text", json!("x".repeat(1001))),
        ("until", json!(at(-2))),
        ("until", json!(at(367 * 24 * 60))),
        ("audience", json!({ "to": "node", "id": Uuid::now_v7() })),
        (
            "audience",
            json!({ "to": "template", "id": Uuid::now_v7() }),
        ),
    ] {
        let mut question = banner(&all, "no");
        question[field] = value;
        let answer = ask(&fleet, "news", &question).await;
        assert_eq!(code(&answer), "validation_failed", "{field}: {answer}");
    }
    let mut question = banner(&all, "no");
    question["id"] = json!(Uuid::now_v7());
    assert_eq!(code(&ask(&fleet, "news", &question).await), "not_found");

    // Planned and over are listed for the admin, and shown to no one.
    for (title, from, until) in [("planned", 10, 20), ("over", -20, -10)] {
        let mut question = banner(&all, title);
        question["from"] = json!(at(from));
        question["until"] = json!(at(until));
        set(&fleet, &question).await;
    }
    assert!(seen(&fleet, &fleet.admin).await.is_empty());
    let list = ask(&fleet, "news", &json!({ "call": "banner.list" })).await;
    assert_eq!(list["ok"].as_array().expect("list").len(), 2);
    // Another extension's banners are its own.
    add(&fleet, "other", &["banners"], &puppet()).await;
    let other = ask(&fleet, "other", &json!({ "call": "banner.list" })).await;
    assert_eq!(other, json!({ "ok": [] }));
    let theirs = list["ok"][0]["id"].clone();
    let remove = json!({ "call": "banner.remove", "id": theirs });
    assert_eq!(code(&ask(&fleet, "other", &remove).await), "not_found");

    let choices = ask(&fleet, "news", &json!({ "call": "banner.choices" })).await;
    assert_eq!(choices["ok"]["nodes"][0]["name"], "london-01");
    assert!(
        !choices["ok"]["templates"][0]["name"]
            .as_str()
            .unwrap_or("")
            .is_empty()
    );

    for n in 2..50 {
        set(&fleet, &banner(&all, &format!("{n}"))).await;
    }
    let answer = ask(&fleet, "news", &banner(&all, "one too many")).await;
    assert_eq!(code(&answer), "conflict");

    // An API key asks neither.
    let owner = fleet.user("keyed").await;
    let key = make_key(&fleet, &owner, &key_body(&["console.read"])).await;
    let dismiss = format!("/banners/{}/dismiss", Uuid::now_v7());
    for (method, path) in [(Method::GET, "/banners"), (Method::POST, dismiss.as_str())] {
        let call = Call::new(method, &format!("/api/v1{path}"))
            .header("authorization", &format!("Bearer {}", key.key));
        assert_problem(&fleet.panel.send(call).await, 403, "forbidden");
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn banners_go_with_their_extension_and_their_node(pool: PgPool) {
    let mut fleet = Fleet::start(&pool).await;
    let node = fleet.node("empty-01").await;
    add(&fleet, "news", &["banners"], &puppet()).await;
    add(&fleet, "other", &[], &says("{\"ok\":1}")).await;
    set(
        &fleet,
        &banner(&json!({ "to": "node", "id": node.id }), "node"),
    )
    .await;
    let id = set(&fleet, &banner(&json!({ "to": "all" }), "all")).await;
    let count = async |pool: &PgPool| -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM extension_banners")
            .fetch_one(pool)
            .await
            .expect("count")
    };
    sqlx::query("DELETE FROM nodes WHERE id = $1")
        .bind(node.id)
        .execute(&pool)
        .await
        .expect("node gone");
    assert_eq!(count(&pool).await, 1);

    // Switched off, nothing is shown, and it comes back as it was.
    let off = json!({ "enabled": false });
    assert_status(
        &patch(&fleet, &fleet.admin, "/admin/extensions/news", &off).await,
        200,
    );
    assert!(seen(&fleet, &fleet.admin).await.is_empty());
    assert_problem(&dismiss(&fleet, &fleet.admin, id).await, 404, "not_found");
    let on = json!({ "enabled": true });
    patch(&fleet, &fleet.admin, "/admin/extensions/news", &on).await;
    assert_eq!(seen(&fleet, &fleet.admin).await, ["all"]);

    fleet.restart().await;
    kurogane::extensions::start(&fleet.state, None, true);
    assert!(seen(&fleet, &fleet.admin).await.is_empty());
    assert_problem(&dismiss(&fleet, &fleet.admin, id).await, 404, "not_found");

    assert_status(
        &delete(&fleet, &fleet.admin, "/admin/extensions/news").await,
        204,
    );
    assert_eq!(count(&pool).await, 0);
}
