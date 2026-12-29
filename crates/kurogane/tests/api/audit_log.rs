//! The audit log and a server's activity, from `docs/api/members.md`.

use std::{collections::BTreeSet, time::Duration};

use axum::http::Method;
use http_body_util::BodyExt as _;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use tokio::{
    task::JoinSet,
    time::{Instant, timeout},
};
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

    assert_eq!(audit_rows(&fleet.pool).await.len(), before + 1);
    // Another process made it, so its ID need not sort after the panel's.
    let new = audited(&fleet.pool, "user.two_factor_remove").await;
    assert_eq!(new.len(), 1, "{new:?}");
    assert_eq!(new[0]["action"], "user.two_factor_remove", "{new:?}");
    assert_eq!(new[0]["actor_kind"], "system", "{new:?}");
    on(&new[0], "user", ada.id);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nothing_secret_is_in_the_audit_log(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let owner = &world.owner;
    let mut secrets = vec![PASSWORD.to_owned(), owner.token.clone()];
    let public =
        async |path: &str, body: Value| fleet.request(Method::POST, path, None, Some(&body)).await;
    let link = |reply: &Value| -> String {
        let url = reply["url"].as_str().expect("a url");
        url.split_once('#').expect("a token").1.to_owned()
    };

    secrets.push(
        make_key(fleet, owner, &key_body(&["files.write"]))
            .await
            .key,
    );
    let sftp = format!("/servers/{}/sftp/password", world.server);
    let made = fleet.request(Method::POST, &sftp, Some(owner), None).await;
    let made = assert_status(&made, 201).json();
    secrets.push(made["password"].as_str().expect("a password").to_owned());
    let chosen = "chosen-sftp-password-1";
    let body = json!({ "password": chosen });
    assert_status(&put(fleet, owner, &sftp, &body).await, 204);
    secrets.push(chosen.to_owned());
    assert_status(&world.put("/s", b"content-of-the-file").await, 204);
    secrets.push("content-of-the-file".to_owned());
    let startup = format!("/servers/{}/startup", world.server);
    let body = json!({ "variables": { "MINECRAFT_VERSION": "value-of-variable" } });
    assert_status(&patch(fleet, owner, &startup, &body).await, 200);
    secrets.push("value-of-variable".to_owned());

    // Two-factor: the secret, a wrong code, the codes that were taken and every recovery code.
    let setup = begin_two_factor(fleet, owner).await;
    let text = setup["secret"].as_str().expect("a secret").to_owned();
    let secret = base32(&text);
    secrets.push(text);
    secrets.push(setup["otpauth_url"].as_str().expect("a url").to_owned());
    let wrong = wrong_code(&secret);
    let enable = "/account/two-factor/enable";
    let reply = fleet.post(owner, enable, &json!({ "code": wrong })).await;
    assert_status(&reply, 422);
    let step = steady_step().await;
    let first = totp(&secret, step - 1);
    let reply = fleet.post(owner, enable, &json!({ "code": first })).await;
    let codes = assert_status(&reply, 200).json();
    let recovery = codes["codes"][0].as_str().expect("a code").to_owned();
    let then = totp(&secret, step);
    let call = sign_in("owner", PASSWORD, Some(&wrong), HOME);
    assert_status(&fleet.panel.send(call).await, 401);
    let call = sign_in("owner", PASSWORD, Some(&then), HOME);
    secrets.push(assert_status(&fleet.panel.send(call).await, 200).token());
    let call = sign_in("owner", PASSWORD, Some(&recovery), HOME);
    assert_status(&fleet.panel.send(call).await, 200);
    let path = "/account/two-factor/recovery-codes";
    let body = json!({ "password": PASSWORD });
    let again = fleet.post(owner, path, &body).await;
    let again = assert_status(&again, 200).json();
    for codes in [&codes, &again] {
        for code in codes["codes"].as_array().expect("codes") {
            secrets.push(code.as_str().expect("a code").to_owned());
        }
    }
    secrets.extend([wrong, first, then]);

    // The tokens of an invite and of a reset, both made and used.
    let body = json!({ "email": "new@example.test", "is_admin": false });
    let invited = fleet.post(&fleet.admin, "/admin/invites", &body).await;
    let invite = link(&assert_status(&invited, 201).json()["link"]);
    let body = json!({ "token": invite, "username": "new", "password": "joined-password-12" });
    let joined = public("/auth/invite/accept", body).await;
    secrets.push(assert_status(&joined, 200).token());
    let path = format!("/admin/users/{}/password-reset", owner.id);
    let admin = &fleet.admin;
    let reply = fleet.request(Method::POST, &path, Some(admin), None).await;
    let reset = link(&assert_status(&reply, 201).json());
    let body = json!({ "token": reset, "password": "reset-password-123" });
    assert_status(&public("/auth/password-reset/accept", body).await, 204);
    secrets.extend([invite, reset]);
    secrets.extend([
        "joined-password-12".to_owned(),
        "reset-password-123".to_owned(),
    ]);

    let mut rows = audit_rows(&fleet.pool).await;
    // IDs and times are full of digits, which would look like codes.
    for row in &mut rows {
        let row = row.as_object_mut().expect("a row");
        for column in [
            "id",
            "created_at",
            "actor_id",
            "api_key_id",
            "target_id",
            "server_id",
        ] {
            row.remove(column);
        }
    }
    let log = Value::Array(rows).to_string();
    for secret in secrets {
        assert!(!log.contains(&secret), "{secret} is in the audit log");
    }
    for action in [
        "account.two_factor_on",
        "user.join",
        "auth.password_reset",
        "sftp.password",
    ] {
        assert!(
            log.contains(action),
            "{action} is not there to be searched: {log}"
        );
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

/// Entries written straight into the log, since that many cannot be made through the API. Their
/// IDs and names count up, so that the highest is the newest.
async fn filler(pool: &PgPool, from: i64, to: i64) {
    sqlx::query(
        "INSERT INTO audit_log (id, category, action, actor_kind, target_kind, target_name) \
         SELECT lpad(to_hex(n), 32, '0')::uuid, 'key', 'api_key.revoke', 'system', 'api_key', \
                'row-' || n || ';' \
         FROM generate_series($1::bigint, $2::bigint) AS n",
    )
    .bind(from)
    .bind(to)
    .execute(pool)
    .await
    .expect("insert entries");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn above_10_000_there_is_no_total_and_an_export_has_the_newest_50_000(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let page = async || {
        let path = "/admin/audit-log?category=key&limit=1";
        let reply = fleet.get(&fleet.admin, path).await;
        assert_status(&reply, 200).json()
    };

    filler(&fleet.pool, 1, 10_000).await;
    assert_eq!(page().await["total"], 10_000);
    filler(&fleet.pool, 10_001, 10_001).await;
    let shown = page().await;
    assert_eq!(shown["total"], Value::Null, "{shown}");
    assert!(shown["next_cursor"].is_string(), "{shown}");
    assert_eq!(shown["items"][0]["target"]["name"], "row-10001;", "{shown}");

    filler(&fleet.pool, 10_002, 50_001).await;
    let reply = fleet
        .get(&fleet.admin, "/admin/audit-log/export?category=key")
        .await;
    let csv = assert_status(&reply, 200).text();
    assert_eq!(csv.matches("\r\n").count(), 50_001, "a header and 50,000");
    assert!(csv.contains("row-50001;"), "the newest is missing");
    assert!(csv.contains("row-2;"), "the 50,000th newest is missing");
    assert!(!csv.contains("row-1;"), "more than the newest 50,000");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_cell_that_starts_with_a_tab_or_a_return_is_quoted_as_text(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    // The API takes no name with these, so the entries are written straight into the log.
    for name in ["\tafter-a-tab", "\rafter-a-return"] {
        sqlx::query(
            "INSERT INTO audit_log (id, category, action, actor_kind, actor_name, target_kind, \
                                    target_name) \
             VALUES ($1, 'key', 'api_key.revoke', 'user', $2, 'api_key', $2)",
        )
        .bind(Uuid::now_v7())
        .bind(name)
        .execute(&fleet.pool)
        .await
        .expect("insert an entry");
    }

    let reply = fleet
        .get(&fleet.admin, "/admin/audit-log/export?category=key")
        .await;
    let csv = assert_status(&reply, 200).text();

    for name in ["\tafter-a-tab", "\rafter-a-return"] {
        assert_eq!(csv.matches(&format!("\"'{name}\"")).count(), 2, "{csv:?}");
        assert!(!csv.contains(&format!("\"{name}\"")), "{csv:?}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_unknown_name_is_recorded_once_for_an_address(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let other = "198.51.100.21";

    for (name, from) in [
        ("nobody-1", HOME),
        ("nobody-2", HOME),
        ("nobody-1", HOME),
        ("nobody-1", other),
    ] {
        let call = sign_in(name, "x", None, from);
        assert_status(&fleet.panel.send(call).await, 401);
    }

    let rows = audited(&fleet.pool, "auth.login_failed").await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    let from: BTreeSet<&str> = rows.iter().filter_map(|row| row["ip"].as_str()).collect();
    assert_eq!(from, BTreeSet::from([HOME, other]));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn at_most_1_000_unknown_names_are_recorded(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    fleet.user("ada").await;
    for batch in (0..1001).collect::<Vec<u32>>().chunks(8) {
        let mut tries = JoinSet::new();
        for &n in batch {
            let panel = fleet.panel.clone();
            // Each its own name and address, so that no rate limit is met.
            tries.spawn(async move {
                let from = format!("10.0.{}.{}", n / 256, n % 256);
                let call = sign_in(&format!("nobody-{n}"), "x", None, &from);
                assert_status(&panel.send(call).await, 401);
            });
        }
        tries.join_all().await;
    }
    let unknown = audited(&fleet.pool, "auth.login_failed").await;
    assert_eq!(unknown.len(), 1000);

    // A name that somebody has is still recorded.
    let call = sign_in("ada", "not the password", None, HOME);
    assert_status(&fleet.panel.send(call).await, 401);

    let rows = audited(&fleet.pool, "auth.login_failed").await;
    assert_eq!(rows.len(), 1001);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_search_that_takes_over_5_seconds_is_unavailable(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let activity = format!("/servers/{}/activity", world.server);
    let searches = [
        (&fleet.admin, "/admin/audit-log"),
        (&world.owner, activity.as_str()),
    ];
    // A search has to wait for the table, for as long as this is held.
    let mut held = fleet.pool.begin().await.expect("a transaction");
    sqlx::query("LOCK TABLE audit_log IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .expect("lock the log");

    for (user, path) in searches {
        let started = Instant::now();
        let reply = timeout(Duration::from_secs(20), fleet.get(user, path))
            .await
            .unwrap_or_else(|_| panic!("no answer from {path} in 20 s"));
        assert_problem(&reply, 503, "unavailable");
        assert!(started.elapsed() > Duration::from_secs(4), "{path}");
    }

    held.rollback().await.expect("release the log");
    for (user, path) in searches {
        assert_status(&fleet.get(user, path).await, 200);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_export_under_way_stops_when_its_reader_loses_the_right_to_it(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    // Admins here have no two-factor, without which an admin key would be a plain one.
    require(&fleet, "nobody").await;
    let keyed_admin = user(&fleet.pool, "keyed", true).await;
    let leaving = user(&fleet.pool, "leaving", true).await;
    let demoted = user(&fleet.pool, "demoted", true).await;
    let mut body = key_body(&[]);
    body["admin"] = json!(true);
    let key = make_key(&fleet, &keyed_admin, &body).await;
    // Far more than the panel reads at once.
    filler(&fleet.pool, 1, 2500).await;

    let path = "/admin/audit-log/export?category=key";
    let calls = [
        ("kept", page(Method::GET, path, Some(&fleet.admin))),
        ("revoked key", keyed(Method::GET, path, &key.key)),
        ("ended session", page(Method::GET, path, Some(&leaving))),
        ("demoted admin", page(Method::GET, path, Some(&demoted))),
    ];
    let mut open = Vec::new();
    for (name, call) in calls {
        let response = fleet.panel.open(call).await;
        assert_eq!(response.status(), 200, "{name}");
        let mut body = response.into_body();
        // The header and the first entries are on their way before anything changes.
        for _ in 0..2 {
            body.frame().await.expect("more").expect("sent");
        }
        open.push((name, body));
    }

    let revoke = format!("/account/api-keys/{}", key.id);
    assert_status(&delete(&fleet, &keyed_admin, &revoke).await, 204);
    assert_status(&fleet.panel.logout(&leaving.token).await, 204);
    let role = format!("/admin/users/{}", demoted.id);
    let body = json!({ "is_admin": false });
    assert_status(&patch(&fleet, &fleet.admin, &role, &body).await, 200);
    // Longer than the panel goes between two looks at its reader.
    tokio::time::sleep(Duration::from_millis(2500)).await;

    for (name, mut body) in open {
        if name == "kept" {
            let rest = body.collect().await.expect("a whole export").to_bytes();
            let rest = String::from_utf8_lossy(&rest);
            assert!(rest.contains("row-1;"), "the oldest entry is missing");
        } else {
            let next = body.frame().await;
            // An error, so that the download never looks complete.
            assert!(matches!(next, Some(Err(_))), "{name}: {next:?}");
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_export_of_a_servers_activity_stops_for_a_member_who_is_removed(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let friend = fleet.user("friend").await;
    fleet.share(world.server, &friend, &["activity.read"]).await;
    // Far more than the panel reads at once.
    sqlx::query(
        "INSERT INTO audit_log (id, category, area, action, actor_kind, target_kind, \
                                target_name, server_id) \
         SELECT lpad(to_hex(n), 32, '0')::uuid, 'server', 'power', 'power.start', 'system', \
                'server', 'row-' || n || ';', $1 \
         FROM generate_series(1, 2500) AS n",
    )
    .bind(world.server)
    .execute(&fleet.pool)
    .await
    .expect("insert entries");

    let path = format!("/servers/{}/activity/export", world.server);
    let mut open = Vec::new();
    for user in [&world.owner, &friend] {
        let call = page(Method::GET, &path, Some(user));
        let response = fleet.panel.open(call).await;
        assert_eq!(response.status(), 200);
        let mut body = response.into_body();
        for _ in 0..2 {
            body.frame().await.expect("more").expect("sent");
        }
        open.push(body);
    }

    let member = format!("/servers/{}/members/{}", world.server, friend.id);
    assert_status(&delete(fleet, &world.owner, &member).await, 204);
    tokio::time::sleep(Duration::from_millis(2500)).await;

    let mut removed = open.pop().expect("the member's export");
    let next = removed.frame().await;
    assert!(matches!(next, Some(Err(_))), "{next:?}");
    let owners = open.pop().expect("the owner's export");
    let rest = owners.collect().await.expect("a whole export").to_bytes();
    let rest = String::from_utf8_lossy(&rest);
    assert!(rest.contains("row-1;"), "the oldest entry is missing");
}
