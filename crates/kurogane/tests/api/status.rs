//! The public status page, from `docs/api/status-page.md`.

use axum::http::Method;
use kurogane::status::count;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, Time, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    extensions::{approve, manifest, package, puppet, upload},
    fleet::*,
    people::*,
    support::*,
};

const PAGE: &str = "status-page";

async fn add(fleet: &Fleet, id: &str, grants: &[&str]) {
    let zip = package(&manifest(id, grants), &puppet());
    let reply = upload(fleet, &fleet.admin, zip).await;
    let inspection = assert_status(&reply, 200).json();
    approve(fleet, &inspection).await;
}

/// What the panel answered the module, asked from its admin page.
async fn ask_as(fleet: &Fleet, id: &str, input: &Value) -> Value {
    let path = format!("/admin/extensions/{id}/call");
    let body = json!({ "method": "run", "input": input });
    let reply = fleet.post(&fleet.admin, &path, &body).await;
    assert_status(&reply, 200).json()["result"].clone()
}

async fn ask(fleet: &Fleet, input: Value) -> Value {
    ask_as(fleet, PAGE, &input).await
}

async fn done(fleet: &Fleet, input: Value) -> Value {
    let answer = ask(fleet, input).await;
    assert!(answer.get("ok").is_some(), "{answer}");
    answer["ok"].clone()
}

fn code(answer: &Value) -> &str {
    answer["error"]["code"].as_str().unwrap_or("")
}

fn settings(on: bool, show_maintenance: bool) -> Value {
    json!({
        "call": "status.set", "on": on, "title": "Our servers", "text": "Hello",
        "show_maintenance": show_maintenance, "indexed": false,
    })
}

async fn switch_on(fleet: &Fleet) {
    done(fleet, settings(true, false)).await;
}

async fn choose(fleet: &Fleet, servers: &[(Uuid, &str)]) {
    let servers: Vec<Value> = servers
        .iter()
        .map(|(id, label)| json!({ "id": id, "label": label }))
        .collect();
    done(
        fleet,
        json!({ "call": "status.set_servers", "servers": servers }),
    )
    .await;
}

async fn visit(fleet: &Fleet) -> Reply {
    fleet.panel.send(Call::get("/api/v1/status")).await
}

async fn page(fleet: &Fleet) -> Value {
    assert_status(&visit(fleet).await, 200).json()
}

/// The page as it is now: saving the settings again drops the kept answer.
async fn fresh(fleet: &Fleet) -> Value {
    switch_on(fleet).await;
    page(fleet).await
}

async fn state_of(fleet: &Fleet) -> String {
    let page = fresh(fleet).await;
    page["servers"][0]["state"]
        .as_str()
        .expect("state")
        .to_owned()
}

async fn gone(fleet: &Fleet) {
    assert_problem(&visit(fleet).await, 404, "not_found");
}

async fn job(pool: &PgPool, server: Uuid, kind: &str) -> Uuid {
    let id = Uuid::now_v7();
    // A restore names the backup it restores.
    let sql = "INSERT INTO jobs (id, kind, server_id, status, backup_id) \
               VALUES ($1, $2, $3, 'running', CASE WHEN $2 = 'restore' THEN $1 END)";
    sqlx::query(sql)
        .bind(id)
        .bind(kind)
        .bind(server)
        .execute(pool)
        .await
        .expect("a job");
    id
}

/// Up and down minutes of every counted day, the oldest first.
async fn days(pool: &PgPool) -> Vec<(i32, i32)> {
    sqlx::query_as("SELECT up_minutes, down_minutes FROM status_days ORDER BY day")
        .fetch_all(pool)
        .await
        .expect("days")
}

async fn minute(fleet: &Fleet, at: OffsetDateTime) {
    count(&fleet.state, at).await.expect("counted");
}

#[sqlx::test(migrations = "../../migrations")]
async fn nothing_about_a_server_is_public_but_its_label(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("secretnode-77").await;
    let server = fleet.running(&node, "Quokka-Vault").await.server;
    let other = fleet.running(&node, "Unchosen-Numbat").await.server;
    let owner = fleet.user("owner-wombat").await;
    fleet.set_owner(server, &owner).await;
    sqlx::query("UPDATE servers SET tags = '{hushtag}' WHERE id = $1")
        .bind(server)
        .execute(&pool)
        .await
        .expect("tagged");
    let template = fleet.template().await;
    let mut secrets = vec![
        "Quokka-Vault".to_owned(),
        "Unchosen-Numbat".to_owned(),
        server.to_string(),
        other.to_string(),
        "secretnode-77".to_owned(),
        node.id.to_string(),
        "203.0.113.10".to_owned(),
        "127.0.0.1".to_owned(),
        FIRST_PORT.to_string(),
        owner.id.to_string(),
        "owner-wombat".to_owned(),
        "hushtag".to_owned(),
    ];
    for key in ["id", "slug", "name"] {
        secrets.extend(template[key].as_str().map(str::to_owned));
    }
    let clean = |reply: &Reply| {
        let mut body = reply.json();
        // A time may hold any digits.
        if let Some(body) = body.as_object_mut() {
            body.remove("updated_at");
        }
        let said = format!("{body} {:?}", reply.headers);
        for secret in &secrets {
            assert!(!said.contains(secret.as_str()), "{secret} in {said}");
        }
        assert!(!reply.headers.contains_key("set-cookie"));
    };

    clean(&visit(&fleet).await);
    add(&fleet, PAGE, &["status"]).await;
    switch_on(&fleet).await;
    let reply = visit(&fleet).await;
    clean(&reply);
    assert_eq!(reply.json()["servers"], json!([]));
    assert_eq!(reply.headers["cache-control"], "public, max-age=15");

    choose(&fleet, &[(server, "Lobby")]).await;
    minute(&fleet, OffsetDateTime::now_utc()).await;
    let reply = visit(&fleet).await;
    clean(&reply);
    let body = reply.json();
    let keys = |value: &Value| {
        let mut keys: Vec<String> = value
            .as_object()
            .expect("an object")
            .keys()
            .cloned()
            .collect();
        keys.sort();
        keys
    };
    assert_eq!(
        keys(&body),
        [
            "incidents",
            "maintenance",
            "servers",
            "text",
            "title",
            "updated_at"
        ]
    );
    let shown = body["servers"].as_array().expect("servers");
    assert_eq!(shown.len(), 1);
    assert_eq!(keys(&shown[0]), ["days", "label", "state", "uptime"]);
    assert_eq!(shown[0]["label"], "Lobby");
    assert_eq!(shown[0]["days"].as_array().map(Vec::len), Some(90));

    // A cookie, good or bad, changes nothing and is not answered with one.
    let with = Call::get("/api/v1/status").session(&owner.token);
    let reply = fleet.panel.send(with).await;
    assert_eq!(assert_status(&reply, 200).json(), body);
    clean(&reply);
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_page_is_there_only_while_everything_says_so(pool: PgPool) {
    let mut fleet = Fleet::start(&pool).await;
    gone(&fleet).await;
    add(&fleet, PAGE, &["status"]).await;
    // Not switched on yet, with the answer of a moment ago dropped by the install.
    gone(&fleet).await;
    let answer = done(&fleet, json!({ "call": "status.get" })).await;
    assert_eq!(answer["on"], false);
    assert_eq!(answer["servers"], json!([]));

    switch_on(&fleet).await;
    assert_eq!(page(&fleet).await["title"], "Our servers");
    // What is changed past the panel is not seen until the kept answer is old.
    sqlx::query("UPDATE status_page SET title = 'Behind its back'")
        .execute(&pool)
        .await
        .expect("changed");
    assert_eq!(page(&fleet).await["title"], "Our servers");
    let mut renamed = settings(true, false);
    renamed["title"] = json!("Renamed");
    done(&fleet, renamed).await;
    assert_eq!(page(&fleet).await["title"], "Renamed");

    done(&fleet, settings(false, false)).await;
    gone(&fleet).await;
    switch_on(&fleet).await;
    page(&fleet).await;

    let extension = "/admin/extensions/status-page";
    patch(
        &fleet,
        &fleet.admin,
        extension,
        &json!({ "enabled": false }),
    )
    .await;
    gone(&fleet).await;
    minute(&fleet, OffsetDateTime::now_utc()).await;
    patch(&fleet, &fleet.admin, extension, &json!({ "enabled": true })).await;
    page(&fleet).await;

    fleet.restart().await;
    kurogane::extensions::start(&fleet.state, None, true);
    gone(&fleet).await;
    fleet.restart().await;
    page(&fleet).await;

    assert_status(&delete(&fleet, &fleet.admin, extension).await, 204);
    gone(&fleet).await;
    for table in ["status_page", "status_servers", "status_incidents"] {
        assert_eq!(fleet.count(table).await, 0, "{table}");
    }
    add(&fleet, PAGE, &["status"]).await;
    gone(&fleet).await;
}

#[sqlx::test(migrations = "../../migrations")]
async fn every_state_of_a_server_has_its_public_word(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let created = fleet.installing(&node, "smp").await;
    let server = created.server;
    add(&fleet, PAGE, &["status"]).await;
    choose(&fleet, &[(server, "Lobby")]).await;
    assert_eq!(state_of(&fleet).await, "stopped", "installing");

    node.report(server, State::Offline).await;
    node.wait_for(server, "start", 1).await;
    node.report(server, State::Starting).await;
    node.report(server, State::Running).await;
    fleet.server_state(server, "running").await;
    fleet.job_status(created.job, "succeeded").await;
    assert_eq!(state_of(&fleet).await, "up");

    for (kind, held) in [("restore", "restoring"), ("move", "moving")] {
        let id = job(&pool, server, kind).await;
        node.report(server, State::Offline).await;
        fleet.server_state(server, "offline").await;
        assert_eq!(state_of(&fleet).await, "stopped", "{held}");
        sqlx::query("DELETE FROM jobs WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .expect("over");
    }
    // Still wanted, and not running.
    assert_eq!(state_of(&fleet).await, "down");
    node.fall_asleep(server).await;
    fleet
        .until(&format!("/servers/{server}"), "asleep", |body| {
            body["asleep"] == true
        })
        .await;
    assert_eq!(state_of(&fleet).await, "up", "asleep");

    fleet.suspend(server).await;
    assert_eq!(state_of(&fleet).await, "stopped", "suspended");
    sqlx::query("UPDATE servers SET suspended = false, asleep = false")
        .execute(&pool)
        .await
        .expect("back");

    fleet.state.hub.disconnect(node.id).await;
    assert_eq!(state_of(&fleet).await, "unknown", "node away");
    sqlx::query("UPDATE servers SET desired_state = 'offline'")
        .execute(&pool)
        .await
        .expect("turned off");
    assert_eq!(state_of(&fleet).await, "stopped", "turned off");
}

#[sqlx::test(migrations = "../../migrations")]
async fn each_minute_is_counted_once_by_utc_days(pool: PgPool) {
    let mut fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    add(&fleet, PAGE, &["status"]).await;
    switch_on(&fleet).await;
    let today = OffsetDateTime::now_utc().replace_time(Time::MIDNIGHT);
    let at = |seconds: i64| today + Duration::seconds(seconds);

    // Counted long ago, and dropped once 90 days have passed.
    choose(&fleet, &[(server, "Lobby")]).await;
    minute(&fleet, at(-100 * DAY)).await;
    assert_eq!(days(&pool).await, [(1, 0)]);
    minute(&fleet, at(-60)).await;
    minute(&fleet, at(-1)).await;
    assert_eq!(days(&pool).await, [(1, 0)]);
    minute(&fleet, at(5)).await;
    assert_eq!(days(&pool).await, [(1, 0), (1, 0)]);

    fleet.restart().await;
    // The same minute again, and one before it.
    minute(&fleet, at(30)).await;
    minute(&fleet, at(-1)).await;
    assert_eq!(days(&pool).await, [(1, 0), (1, 0)]);
    // Its node has not connected to the new panel.
    minute(&fleet, at(60)).await;
    assert_eq!(days(&pool).await, [(1, 0), (1, 1)]);

    let body = fresh(&fleet).await;
    let shown = &body["servers"][0];
    assert_eq!(shown["uptime"], json!(66.66));
    assert_eq!(shown["days"][89]["date"], json!(today.date().to_string()));
    assert_eq!(shown["days"][89]["uptime"], json!(50.0));
    assert_eq!(shown["days"][88]["uptime"], json!(100.0));
    assert_eq!(shown["days"][87]["uptime"], Value::Null);

    // Turned off, and held by a job: neither.
    sqlx::query("UPDATE servers SET desired_state = 'offline'")
        .execute(&pool)
        .await
        .expect("turned off");
    minute(&fleet, at(120)).await;
    sqlx::query("UPDATE servers SET desired_state = 'running'")
        .execute(&pool)
        .await
        .expect("wanted again");
    job(&pool, server, "restore").await;
    minute(&fleet, at(180)).await;
    assert_eq!(days(&pool).await, [(1, 0), (1, 1)]);

    // Taken off and chosen again, it begins anew.
    choose(&fleet, &[]).await;
    assert_eq!(fleet.count("status_days").await, 0);
    choose(&fleet, &[(server, "Lobby")]).await;
    assert_eq!(fresh(&fleet).await["servers"][0]["uptime"], Value::Null);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_deleted_server_leaves_the_page(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    add(&fleet, PAGE, &["status"]).await;
    choose(&fleet, &[(server, "Lobby")]).await;
    minute(&fleet, OffsetDateTime::now_utc()).await;
    let reply = fleet.delete_server(&fleet.admin, server, "smp").await;
    assert_status(&reply, 202);
    assert_eq!(fresh(&fleet).await["servers"], json!([]));
    fleet
        .until("/servers", "the server to be gone", |list| {
            !list.to_string().contains(&server.to_string())
        })
        .await;
    assert_eq!(fleet.count("status_servers").await, 0);
    assert_eq!(fleet.count("status_days").await, 0);
}

#[sqlx::test(migrations = "../../migrations")]
async fn maintenance_for_everyone_is_shown_when_asked_and_not_counted(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    add(&fleet, PAGE, &["status"]).await;
    add(&fleet, "news", &["banners"]).await;
    switch_on(&fleet).await;
    choose(&fleet, &[(server, "Lobby")]).await;
    let at = |minutes: i64| {
        (OffsetDateTime::now_utc() + Duration::minutes(minutes))
            .format(&Rfc3339)
            .expect("a time")
    };
    let template = fleet.template().await["id"].clone();
    for (audience, kind, title) in [
        (json!({ "to": "all" }), "maintenance", "Everyone"),
        (json!({ "to": "all" }), "info", "Only news"),
        (
            json!({ "to": "node", "id": node.id }),
            "maintenance",
            "Node",
        ),
        (
            json!({ "to": "template", "id": template }),
            "maintenance",
            "Template",
        ),
    ] {
        let banner = json!({
            "call": "banner.set", "audience": audience, "kind": kind, "title": title,
            "text": "**work**", "from": at(-1), "until": at(60), "notify": false,
        });
        let answer = ask_as(&fleet, "news", &banner).await;
        assert!(answer.get("ok").is_some(), "{answer}");
    }

    assert_eq!(page(&fleet).await["maintenance"], json!([]));
    minute(&fleet, OffsetDateTime::now_utc()).await;
    assert_eq!(days(&pool).await, [(1, 0)]);

    done(&fleet, settings(true, true)).await;
    let shown = page(&fleet).await["maintenance"].clone();
    assert_eq!(shown.as_array().map(Vec::len), Some(1), "{shown}");
    assert_eq!(shown[0]["title"], "Everyone");
    assert_eq!(shown[0]["text"], "**work**");
    minute(&fleet, OffsetDateTime::now_utc() + Duration::minutes(1)).await;
    assert_eq!(days(&pool).await, [(1, 0)]);

    // Switched off, its banners are gone at once.
    let news = "/admin/extensions/news";
    patch(&fleet, &fleet.admin, news, &json!({ "enabled": false })).await;
    assert_eq!(page(&fleet).await["maintenance"], json!([]));
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_incident_is_opened_updated_and_removed(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    add(&fleet, PAGE, &["status"]).await;
    switch_on(&fleet).await;
    let post = |id: &Value, state: &str, text: &str| json!({ "call": "status.incident", "id": id, "title": "Lag", "state": state, "text": text });
    let id = done(&fleet, post(&Value::Null, "investigating", "Looking.")).await;
    done(&fleet, post(&id, "resolved", "Fixed.")).await;
    let shown = page(&fleet).await["incidents"][0].clone();
    assert_eq!(shown["state"], "resolved");
    assert!(shown["ended_at"].is_string());
    assert_eq!(shown["updates"][0]["text"], "Fixed.");
    assert_eq!(shown["updates"][1]["text"], "Looking.");
    assert_eq!(shown.get("id"), None);

    done(&fleet, post(&id, "watching", "Back again.")).await;
    let shown = page(&fleet).await["incidents"][0].clone();
    assert_eq!(shown["ended_at"], Value::Null);
    assert_eq!(
        done(&fleet, json!({ "call": "status.get" })).await["incidents"][0]["id"],
        id
    );

    // Over for more than 90 days, it is left out.
    done(&fleet, post(&id, "resolved", "Done.")).await;
    sqlx::query("UPDATE status_incidents SET ended_at = now() - interval '91 days'")
        .execute(&pool)
        .await
        .expect("long ago");
    assert_eq!(fresh(&fleet).await["incidents"], json!([]));

    for _ in 0..96 {
        done(&fleet, post(&id, "resolved", "More.")).await;
    }
    let one_too_many = ask(&fleet, post(&id, "resolved", "More.")).await;
    assert_eq!(code(&one_too_many), "conflict");
    done(
        &fleet,
        json!({ "call": "status.remove_incident", "id": id }),
    )
    .await;
    assert_eq!(fleet.count("status_updates").await, 0);
    for gone in [
        json!({ "call": "status.remove_incident", "id": id }),
        post(&id, "resolved", "Too late."),
    ] {
        assert_eq!(code(&ask(&fleet, gone).await), "not_found");
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn every_field_has_its_limits(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let other = fleet.running(&node, "other").await.server;
    add(&fleet, PAGE, &["status"]).await;

    let refused = async |input: Value| {
        let answer = ask(&fleet, input.clone()).await;
        assert_eq!(code(&answer), "validation_failed", "{input}: {answer}");
    };
    let set = |title: &str, text: &str| {
        let mut set = settings(true, false);
        set["title"] = json!(title);
        set["text"] = json!(text);
        set
    };
    refused(set("", "")).await;
    refused(set("  ", "")).await;
    refused(set(&"a".repeat(101), "")).await;
    refused(set("two\nlines", "")).await;
    refused(set("t", &"a".repeat(1001))).await;
    done(&fleet, set(&"é".repeat(100), &"é".repeat(1000))).await;

    let choice = |servers: Value| json!({ "call": "status.set_servers", "servers": servers });
    let one = |label: &str| json!([{ "id": server, "label": label }]);
    for label in ["", "   ", "two\nlines", "\u{200b}", &"a".repeat(65)] {
        refused(choice(one(label))).await;
    }
    refused(choice(json!([
        { "id": server, "label": "Lobby" }, { "id": other, "label": "lobby" }
    ])))
    .await;
    refused(choice(json!([
        { "id": server, "label": "a" }, { "id": server, "label": "b" }
    ])))
    .await;
    refused(choice(json!([{ "id": Uuid::now_v7(), "label": "a" }]))).await;
    let many: Vec<Value> = (0..51)
        .map(|n| json!({ "id": Uuid::now_v7(), "label": n.to_string() }))
        .collect();
    refused(choice(json!(many))).await;
    assert_eq!(fleet.count("status_servers").await, 0);
    done(&fleet, choice(one(&"é".repeat(64)))).await;

    // In the order given.
    choose(&fleet, &[(other, "B"), (server, "A")]).await;
    let shown = fresh(&fleet).await["servers"].clone();
    assert_eq!([&shown[0]["label"], &shown[1]["label"]], ["B", "A"]);

    let post = |title: &str, text: &str| json!({ "call": "status.incident", "title": title, "state": "identified", "text": text });
    refused(post("", "x")).await;
    refused(post(&"a".repeat(101), "x")).await;
    refused(post("t", " ")).await;
    refused(post("t", &"a".repeat(2001))).await;
    done(&fleet, post("t", &"a".repeat(2000))).await;

    let found = done(&fleet, json!({ "call": "status.servers", "search": "OTH" })).await;
    assert_eq!(found, json!([{ "id": other, "name": "other" }]));
    let all = done(&fleet, json!({ "call": "status.servers", "search": "" })).await;
    assert_eq!(all.as_array().map(Vec::len), Some(2));
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_an_admin_without_a_server_may_set_it_up(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    add(&fleet, PAGE, &["status"]).await;
    add(&fleet, "another", &["status"]).await;
    add(&fleet, "bare", &[]).await;
    let calls = [
        json!({ "call": "status.get" }),
        settings(true, true),
        json!({ "call": "status.servers", "search": "" }),
        json!({ "call": "status.set_servers", "servers": [] }),
        json!({ "call": "status.incident", "title": "t", "state": "watching", "text": "x" }),
        json!({ "call": "status.remove_incident", "id": Uuid::nil() }),
    ];
    let user = fleet.user("ada").await;
    let mut key = key_body(&["console.read"]);
    key["admin"] = json!(true);
    let key = make_key(&fleet, &fleet.admin, &key).await.key;
    for input in &calls {
        let body = json!({ "method": "run", "input": input });
        let admin_page = format!("/admin/extensions/{PAGE}/call");
        let reply = fleet.post(&user, &admin_page, &body).await;
        assert!(reply.status.is_client_error(), "{reply:?}");

        let on_server = format!("/servers/{server}/extensions/{PAGE}/call");
        let reply = fleet.post(&fleet.admin, &on_server, &body).await;
        let answer = assert_status(&reply, 200).json()["result"].clone();
        assert_eq!(code(&answer), "forbidden", "{input}: {answer}");

        let sent = keyed(Method::POST, &admin_page, &key).json(&body);
        let reply = fleet.panel.send(sent).await;
        if reply.status.is_success() {
            let answer = reply.json()["result"].clone();
            assert_eq!(code(&answer), "forbidden", "{input}: {answer}");
        } else {
            // A key does not reach the admin page at all.
            assert!(reply.status.is_client_error(), "{reply:?}");
        }

        for id in ["another", "bare"] {
            let answer = ask_as(&fleet, id, input).await;
            assert_eq!(code(&answer), "forbidden", "{id} {input}: {answer}");
        }
    }
    assert_eq!(fleet.count("status_page").await, 0);
    gone(&fleet).await;
}
