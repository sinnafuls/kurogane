//! The audit log and a server's activity, from `docs/api/members.md`.

use axum::http::Method;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{filenode::*, fleet::*, people::*, servers::settle, socket, support::*};

const HOME: &str = "198.51.100.20";

async fn only(pool: &PgPool, action: &str) -> Value {
    let mut rows = audited(pool, action).await;
    assert_eq!(rows.len(), 1, "{action}: {rows:?}");
    rows.remove(0)
}

fn by(row: &Value, user: &User, ip: &str) {
    assert_eq!(row["actor_kind"], "user", "{row}");
    assert_eq!(row["actor_id"], json!(user.id), "{row}");
    assert_eq!(row["ip"], ip, "{row}");
}

fn on(row: &Value, kind: &str, id: Uuid) {
    assert_eq!(row["target_kind"], kind, "{row}");
    assert_eq!(row["target_id"], json!(id), "{row}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_change_of_members_is_recorded_once_against_the_person(pool: PgPool) {
    let world = World::new(&pool).await;
    let friend = world.fleet.user("friend").await;
    let members = format!("/servers/{}/members", world.server);
    let one = format!("{members}/{}", friend.id);
    let owner = &world.owner;

    let body = json!({ "login": "friend", "permissions": ["console.read"] });
    assert_status(&world.fleet.post(owner, &members, &body).await, 201);
    let body = json!({ "permissions": ["files.read"] });
    assert_status(&patch(&world.fleet, owner, &one, &body).await, 200);
    assert_status(&delete(&world.fleet, owner, &one).await, 204);

    for action in ["member.add", "member.update", "member.remove"] {
        let row = only(&world.fleet.pool, action).await;
        by(&row, owner, PEER);
        on(&row, "user", friend.id);
        assert_eq!(row["details"]["server"], "smp", "{row}");
    }
    let row = only(&world.fleet.pool, "member.update").await;
    assert_eq!(row["details"]["added"], json!(["files.read"]), "{row}");
    assert_eq!(row["details"]["removed"], json!(["console.read"]), "{row}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_is_done_on_a_server_is_recorded_once_with_actor_and_target(pool: PgPool) {
    let world = World::new(&pool).await;
    let web = socket::listen(&world.fleet).await;
    let owner = &world.owner;

    let mut socket = web.open(world.server, owner).await;
    socket.of_type("state").await;
    socket.command("say hello").await;
    world
        .node
        .until("the command", |seen| {
            (seen.commands.len() > 2).then_some(())
        })
        .await;
    settle().await;
    let reply = world
        .change("directories", &json!({ "path": "/dir" }))
        .await;
    assert_status(&reply, 204);
    let key = make_key(&world.fleet, owner, &key_body(&["files.write"])).await;
    let path = format!("/servers/{}/files/delete", world.server);
    let call = keyed(Method::POST, &path, &key.key).json(&json!({ "paths": ["/gone"] }));
    assert_status(&world.fleet.panel.send(call).await, 204);
    let reply = world.fleet.power(owner, world.server, "restart").await;
    assert_status(&reply, 202);

    for action in ["console.command", "files.create_directory", "power.restart"] {
        let row = only(&world.fleet.pool, action).await;
        on(&row, "server", world.server);
        assert_eq!(row["actor_id"], json!(owner.id), "{row}");
    }
    let row = only(&world.fleet.pool, "console.command").await;
    assert_eq!(row["details"]["command"], "say hello", "{row}");
    let row = only(&world.fleet.pool, "files.create_directory").await;
    assert_eq!(row["details"]["paths"], json!(["/dir"]), "{row}");
    let row = only(&world.fleet.pool, "files.delete").await;
    assert_eq!(row["actor_kind"], "api_key", "{row}");
    assert_eq!(row["api_key_name"], "ci", "{row}");
    assert_eq!(row["actor_id"], json!(owner.id), "{row}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn keys_and_sign_ins_are_recorded_with_their_address(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;

    let key = make_key(&fleet, &ada, &key_body(&[])).await;
    let path = format!("/account/api-keys/{}", key.id);
    assert_status(&delete(&fleet, &ada, &path).await, 204);
    let signed_in = fleet.panel.send(sign_in("ada", PASSWORD, None, HOME)).await;
    let token = assert_status(&signed_in, 200).token();
    assert_status(&fleet.panel.logout(&token).await, 204);

    for action in ["api_key.create", "api_key.revoke"] {
        let row = only(&fleet.pool, action).await;
        by(&row, &ada, PEER);
        on(&row, "api_key", key.id);
    }
    by(&only(&fleet.pool, "auth.login").await, &ada, HOME);
    let row = only(&fleet.pool, "auth.logout").await;
    assert_eq!(row["actor_id"], json!(ada.id), "{row}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_failed_sign_in_past_the_limit_is_not_recorded(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    fleet.user("ada").await;

    for _ in 0..10 {
        let call = sign_in("ada", "not the password", None, HOME);
        assert_status(&fleet.panel.send(call).await, 401);
    }
    let call = sign_in("ada", "not the password", None, HOME);
    assert_status(&fleet.panel.send(call).await, 429);

    let rows = audited(&fleet.pool, "auth.login_failed").await;
    assert_eq!(rows.len(), 10, "{rows:?}");
    for row in rows {
        assert_eq!(row["actor_kind"], "unknown", "{row}");
        assert_eq!(row["details"]["reason"], "password", "{row}");
        assert_eq!(row["ip"], HOME, "{row}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_name_nobody_has_is_not_kept(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let call = sign_in("typed-password-here", "x", None, HOME);
    assert_status(&fleet.panel.send(call).await, 401);

    let row = only(&fleet.pool, "auth.login_failed").await;
    assert_eq!(row["details"]["reason"], "unknown_name", "{row}");
    assert!(!row.to_string().contains("typed-password-here"), "{row}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_two_factor_reset_at_the_command_line_is_recorded(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    enable_two_factor(&fleet, &ada).await;
    let before = audit_rows(&fleet.pool).await.len();

    let done = kurogane(
        &fleet.pool,
        &["admin", "reset-two-factor", "--username", "ada"],
        "",
    );
    assert!(done.status.success(), "{done:?}");

    let rows = audit_rows(&fleet.pool).await;
    let new = &rows[before..];
    assert_eq!(new.len(), 1, "{new:?}");
    assert_eq!(new[0]["action"], "user.two_factor_remove", "{new:?}");
    assert_eq!(new[0]["actor_kind"], "system", "{new:?}");
    on(&new[0], "user", ada.id);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nothing_secret_is_in_the_audit_log(pool: PgPool) {
    let world = World::new(&pool).await;
    let owner = &world.owner;
    let key = make_key(&world.fleet, owner, &key_body(&["files.write"])).await;
    let path = format!("/servers/{}/sftp/password", world.server);
    let made = world
        .fleet
        .request(Method::POST, &path, Some(owner), None)
        .await;
    let sftp = assert_status(&made, 201).json()["password"]
        .as_str()
        .expect("a password")
        .to_owned();
    assert_status(&world.put("/s", b"content-of-the-file").await, 204);
    let startup = format!("/servers/{}/startup", world.server);
    let body = json!({ "variables": { "MINECRAFT_VERSION": "value-of-variable" } });
    assert_status(&patch(&world.fleet, owner, &startup, &body).await, 200);
    let reset = format!("/admin/users/{}/password-reset", owner.id);
    let link = world
        .fleet
        .request(Method::POST, &reset, Some(&world.fleet.admin), None)
        .await;
    let url = assert_status(&link, 201).json()["url"]
        .as_str()
        .expect("a url")
        .to_owned();
    let (_, token) = url.split_once('#').expect("a token");
    let two = enable_two_factor(&world.fleet, owner).await;

    let log = Value::Array(audit_rows(&world.fleet.pool).await).to_string();
    let mut secrets = vec![
        PASSWORD.to_owned(),
        key.key.clone(),
        owner.token.clone(),
        sftp,
        "content-of-the-file".to_owned(),
        "value-of-variable".to_owned(),
        token.to_owned(),
    ];
    secrets.extend(two.recovery);
    for secret in secrets {
        assert!(!log.contains(&secret), "{secret} is in the audit log");
    }
    assert!(log.contains("MINECRAFT_VERSION"), "the name is kept: {log}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_audit_log_cannot_be_changed(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    make_key(&fleet, &ada, &key_body(&[])).await;
    let before = audit_rows(&fleet.pool).await;

    for statement in [
        "UPDATE audit_log SET action = 'other'",
        "DELETE FROM audit_log",
        "TRUNCATE audit_log",
    ] {
        let done = sqlx::query(statement).execute(&fleet.pool).await;
        assert!(done.is_err(), "{statement}");
    }

    assert_eq!(audit_rows(&fleet.pool).await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_audit_log_is_filtered_and_paged_newest_first(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    for name in ["k0", "k1", "k2"] {
        let mut body = key_body(&[]);
        body["name"] = json!(name);
        make_key(&fleet, &ada, &body).await;
    }
    let read = async |query: &str| {
        let path = format!("/admin/audit-log?{query}");
        let reply = fleet.get(&fleet.admin, &path).await;
        assert_status(&reply, 200).json()
    };
    let names = |page: &Value| -> Vec<String> {
        page["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|entry| entry["target"]["name"].as_str().unwrap_or("").to_owned())
            .collect()
    };

    let first = read("category=key&limit=2").await;
    assert_eq!(names(&first), ["k2", "k1"]);
    assert_eq!(first["total"], 3);
    let cursor = first["next_cursor"].as_str().expect("another page");
    let last = read(&format!("category=key&limit=2&cursor={cursor}")).await;
    assert_eq!(names(&last), ["k0"]);
    assert_eq!(last["next_cursor"], Value::Null);
    assert_eq!(names(&read("category=key&q=k1").await), ["k1"]);

    let long = format!("q={}", "a".repeat(101));
    for (query, field) in [
        ("category=nonsense", "category"),
        (long.as_str(), "q"),
        ("limit=0", "limit"),
        ("limit=101", "limit"),
    ] {
        let path = format!("/admin/audit-log?{query}");
        let reply = fleet.get(&fleet.admin, &path).await;
        assert_invalid_fields(&reply, &[field]);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn activity_shows_one_server_and_addresses_to_owner_and_admins(pool: PgPool) {
    let world = World::new(&pool).await;
    let other = world.node.server(&world.fleet, "other").await;
    let friend = world.fleet.user("friend").await;
    world
        .fleet
        .share(world.server, &friend, &["activity.read"])
        .await;
    for server in [world.server, other] {
        let reply = world
            .fleet
            .power(&world.fleet.admin, server, "restart")
            .await;
        assert_status(&reply, 202);
    }
    let path = format!("/servers/{}/activity", world.server);

    for (reader, ip) in [(&world.owner, json!(PEER)), (&friend, Value::Null)] {
        let reply = world
            .fleet
            .get(reader, &format!("{path}?category=power"))
            .await;
        let page = assert_status(&reply, 200).json();
        assert_eq!(page["total"], 1, "{page}");
        assert_eq!(page["items"][0]["action"], "power.restart", "{page}");
        assert_eq!(page["items"][0]["target"]["id"], json!(world.server));
        assert_eq!(page["items"][0]["ip"], ip, "{page}");

        let export = world.fleet.get(reader, &format!("{path}/export")).await;
        assert_status(&export, 200);
        assert_eq!(export.media_type(), "text/csv");
        let csv = export.text();
        assert!(csv.starts_with("time,"), "{csv}");
        assert!(csv.contains("power.restart"), "{csv}");
        assert!(!csv.contains("other"), "another server: {csv}");
        assert_eq!(csv.contains(PEER), ip != Value::Null, "{csv}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_cell_of_an_export_cannot_run_as_a_formula(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let names = ["=HYPERLINK(\"x\")", "+1", "-1", "@cell"];
    for name in names {
        let mut body = key_body(&[]);
        body["name"] = json!(name);
        make_key(&fleet, &ada, &body).await;
    }

    let reply = fleet
        .get(&fleet.admin, "/admin/audit-log/export?category=key")
        .await;
    let csv = assert_status(&reply, 200).text();

    for name in names {
        let quoted = name.replace('"', "\"\"");
        assert!(csv.contains(&format!("\"'{quoted}\"")), "{name}: {csv}");
        assert!(!csv.contains(&format!(",\"{quoted}\"")), "{name}: {csv}");
    }
}
