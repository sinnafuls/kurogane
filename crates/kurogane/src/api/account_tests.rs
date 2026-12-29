//! Accounts, keys, links and users through the router, as `docs/api/accounts.md` says.

use axum::http::{Method, StatusCode};
use kurogane_db::PgPool;
use kurogane_proto::v1::ServerState;
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tempfile::TempDir;
use time::OffsetDateTime;
use totp_rs::{Builder, Secret};
use uuid::Uuid;

use super::servers::testing::{Caller, FakeNode, ORIGIN, Panel, Reply, status, until};
use crate::{AppState, Config, auth::password, secret_key};

const PASSWORD: &str = "correct horse battery";

struct World {
    panel: Panel,
    _data: TempDir,
}

impl std::ops::Deref for World {
    type Target = Panel;

    fn deref(&self) -> &Panel {
        &self.panel
    }
}

impl World {
    async fn new(db: &PgPool) -> Self {
        let data = tempfile::tempdir().expect("directory");
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with((*db.connect_options()).clone())
            .await
            .expect("pool");
        let config = Config {
            listen: ([127, 0, 0, 1], 0).into(),
            public_url: ORIGIN.parse().expect("url"),
            trusted_proxies: Vec::new(),
            data_dir: data.path().to_path_buf(),
            node_listen: ([127, 0, 0, 1], 0).into(),
            node_address: None,
        };
        let state = AppState::new(pool, config);
        secret_key::start(&state).await.expect("key");
        Self {
            panel: Panel::around(state).await,
            _data: data,
        }
    }

    /// A signed-in person whose password is [`PASSWORD`].
    async fn person(&self, name: &str, admin: bool) -> Caller {
        let caller = self.user(name, admin).await;
        let hash = password::hash(PASSWORD).expect("hash");
        sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1")
            .bind(caller.id)
            .bind(hash)
            .execute(&self.db)
            .await
            .expect("password");
        caller
    }

    /// A request as a program or a stranger sends it: no cookie and no `Origin`.
    async fn bare(&self, method: Method, path: &str, key: Option<&str>, body: Value) -> Reply {
        let bearer = key.map(|key| format!("Bearer {key}"));
        let mut headers = vec![("content-type", "application/json")];
        if let Some(bearer) = &bearer {
            headers.push(("authorization", bearer));
        }
        let path = format!("/api/v1{path}");
        self.request(method, &path, None, &headers, Some(body.to_string()))
            .await
    }

    /// A stranger on the panel's own page.
    async fn anyone(&self, path: &str, body: Value) -> Reply {
        let headers = [("origin", ORIGIN), ("content-type", "application/json")];
        let path = format!("/api/v1{path}");
        self.request(Method::POST, &path, None, &headers, Some(body.to_string()))
            .await
    }

    async fn call(&self, method: Method, path: &str, caller: &Caller, body: Value) -> Reply {
        self.send(method, &format!("/api/v1{path}"), caller, body)
            .await
    }

    async fn login(&self, name: &str, code: Option<&str>) -> Reply {
        let body = json!({ "login": name, "password": PASSWORD, "code": code });
        self.anyone("/auth/login", body).await
    }

    async fn key(&self, caller: &Caller, extra: Value) -> (Uuid, String) {
        let mut body = json!({
            "password": PASSWORD, "name": "ci", "permissions": [], "server_ids": null,
            "admin": false, "expires_at": null,
        });
        for (field, value) in extra.as_object().expect("fields") {
            body[field] = value.clone();
        }
        let reply = self
            .call(Method::POST, "/account/api-keys", caller, body)
            .await;
        reply.ok(201);
        let key = reply.body["key"].as_str().expect("key").to_owned();
        (reply.id("/api_key/id"), key)
    }

    async fn sql(&self, query: &'static str) {
        sqlx::query(query).execute(&self.db).await.expect("sql");
    }

    async fn count(&self, query: &'static str) -> i64 {
        sqlx::query_scalar(query)
            .fetch_one(&self.db)
            .await
            .expect("count")
    }
}

/// The code of an authenticator app, `ahead` seconds from now.
fn code(secret: &str, ahead: i64) -> String {
    let totp = Builder::new()
        .with_secret(Secret::try_from_base32(secret).expect("base32"))
        .with_account_name("test")
        .build()
        .expect("totp");
    let at = OffsetDateTime::now_utc().unix_timestamp() + ahead;
    totp.generate(u64::try_from(at).expect("time")).to_string()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_factor_from_setup_to_off_and_no_code_works_twice(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    let again = json!({ "password": PASSWORD });
    let wrong = json!({ "password": "not it at all" });
    let setup = "/account/two-factor/setup";
    world
        .call(Method::POST, setup, &ada, wrong)
        .await
        .fields(&["password"]);
    let shown = world.call(Method::POST, setup, &ada, again.clone()).await;
    let secret = shown.ok(200)["secret"].as_str().expect("secret").to_owned();

    let enable = "/account/two-factor/enable";
    let bad = json!({ "code": "not a code" });
    world
        .call(Method::POST, enable, &ada, bad)
        .await
        .fields(&["code"]);
    let first = code(&secret, 0);
    let reply = world
        .call(Method::POST, enable, &ada, json!({ "code": first }))
        .await;
    let recovery: Vec<String> =
        serde_json::from_value(reply.ok(200)["codes"].clone()).expect("codes");
    assert_eq!(recovery.len(), 10);
    world
        .call(Method::POST, setup, &ada, again.clone())
        .await
        .problem(409, "conflict");

    world
        .login("ada", None)
        .await
        .problem(401, "two_factor_required");
    // The code that turned it on is spent.
    world
        .login("ada", Some(&first))
        .await
        .problem(401, "invalid_code");

    // Two sign-ins at once with one code: one gets in.
    for one in [code(&secret, 30), recovery[0].to_uppercase()] {
        let (a, b) = tokio::join!(
            world.login("ada", Some(&one)),
            world.login("ada", Some(&one))
        );
        let mut statuses = [a.status, b.status];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::UNAUTHORIZED]);
    }
    let account = world.call(Method::GET, "/account", &ada, Value::Null).await;
    assert_eq!(account.ok(200)["recovery_codes_left"], 9);
    assert_eq!(account.body["two_factor"], true);

    let off = "/account/two-factor/disable";
    world
        .sql("UPDATE sign_in_rules SET require_two_factor = 'everyone'")
        .await;
    world
        .call(Method::POST, off, &ada, again.clone())
        .await
        .problem(409, "conflict");
    world
        .sql("UPDATE sign_in_rules SET require_two_factor = 'admins'")
        .await;
    world.call(Method::POST, off, &ada, again).await.ok(204);
    world.login("ada", None).await.ok(200);
    assert_eq!(world.count("SELECT count(*) FROM recovery_codes").await, 0);
    assert_eq!(
        world
            .count("SELECT count(*) FROM audit_log WHERE action = 'auth.login_failed'")
            .await,
        3
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn wrong_codes_stop_at_ten_and_asking_for_one_counts_nothing(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    let body = json!({ "password": PASSWORD });
    let shown = world
        .call(Method::POST, "/account/two-factor/setup", &ada, body)
        .await;
    let secret = shown.ok(200)["secret"].as_str().expect("secret").to_owned();
    let body = json!({ "code": code(&secret, 0) });
    world
        .call(Method::POST, "/account/two-factor/enable", &ada, body)
        .await
        .ok(200);
    for _ in 0..12 {
        world
            .login("ada", None)
            .await
            .problem(401, "two_factor_required");
    }
    for _ in 0..10 {
        world
            .login("ada", Some("aaaa-bbbb"))
            .await
            .problem(401, "invalid_code");
    }
    world
        .login("ada", Some(&code(&secret, 30)))
        .await
        .problem(429, "rate_limited");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn who_must_set_two_factor_up_can_do_nothing_else(db: PgPool) {
    let world = World::new(&db).await;
    world.person("root", true).await;
    let other = world.login("root", None).await;
    let reply = world.login("root", None).await;
    assert_eq!(reply.ok(200)["two_factor_setup_required"], true);
    assert_eq!(other.ok(200)["two_factor_setup_required"], true);
    assert_eq!(
        world
            .count("SELECT count(*) FROM sessions WHERE two_factor_setup_required")
            .await,
        2
    );

    let root = world.person("second", true).await;
    world
        .sql("UPDATE sessions SET two_factor_setup_required = true")
        .await;
    for path in ["/account", "/servers", "/admin/users", "/account/api-keys"] {
        let reply = world.call(Method::GET, path, &root, Value::Null).await;
        reply.problem(403, "two_factor_setup_required");
    }
    let session = world
        .call(Method::GET, "/auth/session", &root, Value::Null)
        .await;
    assert_eq!(session.ok(200)["two_factor_setup_required"], true);

    let body = json!({ "password": PASSWORD });
    let shown = world
        .call(Method::POST, "/account/two-factor/setup", &root, body)
        .await;
    let body = json!({ "code": code(shown.ok(200)["secret"].as_str().expect("secret"), 0) });
    world
        .call(Method::POST, "/account/two-factor/enable", &root, body)
        .await
        .ok(200);
    world
        .call(Method::GET, "/account", &root, Value::Null)
        .await
        .ok(200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_does_what_its_owner_can_do_now_and_only_what_it_was_made_for(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let owner = world.person("owner", false).await;
    let node = world.node("one", 25567).await;
    let mine = world.server(&owner, node, "offline", "offline").await;
    let other = world.server(&owner, node, "offline", "offline").await;

    let refused = json!({
        "password": PASSWORD, "name": "x", "permissions": [], "server_ids": null,
        "admin": true, "expires_at": null,
    });
    world
        .call(Method::POST, "/account/api-keys", &owner, refused)
        .await
        .fields(&["admin"]);

    let (limited_id, limited) = world
        .key(
            &owner,
            json!({ "permissions": ["files.sftp"], "server_ids": [mine] }),
        )
        .await;
    let get = async |path: String, key: &str| {
        world.bare(Method::GET, &path, Some(key), Value::Null).await
    };
    let list = get("/servers".into(), &limited).await;
    assert_eq!(list.ok(200)["items"].as_array().expect("items").len(), 1);
    get(format!("/servers/{other}"), &limited)
        .await
        .problem(404, "not_found");
    get(format!("/servers/{mine}/sftp"), &limited).await.ok(200);
    let power = json!({ "action": "start" });
    world
        .bare(
            Method::POST,
            &format!("/servers/{mine}/power"),
            Some(&limited),
            power,
        )
        .await
        .problem(403, "forbidden");
    world
        .bare(
            Method::POST,
            &format!("/servers/{mine}/sftp/password"),
            Some(&limited),
            json!({}),
        )
        .await
        .problem(403, "forbidden");
    for path in ["/account", "/auth/session", "/account/api-keys"] {
        get(path.into(), &limited).await.problem(403, "forbidden");
    }
    get("/admin/users".into(), &limited)
        .await
        .problem(403, "forbidden");

    // An admin's key acts as an admin only when made to, and then only within its permissions.
    let (_, plain) = world.key(&root, json!({})).await;
    get(format!("/servers/{mine}"), &plain)
        .await
        .problem(404, "not_found");
    let (_, without) = world.key(&root, json!({ "admin": true })).await;
    let delete = json!({ "name": "world" });
    let path = format!("/servers/{mine}");
    get(path.clone(), &without).await.ok(200);
    world
        .bare(Method::DELETE, &path, Some(&without), delete.clone())
        .await
        .problem(403, "forbidden");
    let (_, full) = world
        .key(
            &root,
            json!({ "admin": true, "permissions": ["server.delete"] }),
        )
        .await;
    for path in ["/admin/users", "/admin/invites", "/admin/sign-in-rules"] {
        get(path.into(), &full).await.problem(403, "forbidden");
    }
    // The person lost the role, so their key did too.
    world
        .sql("UPDATE users SET is_admin = false WHERE username = 'root'")
        .await;
    world
        .bare(Method::DELETE, &path, Some(&full), delete)
        .await
        .problem(404, "not_found");

    // The owner lost the server.
    sqlx::query("UPDATE servers SET owner_id = $1 WHERE id = $2")
        .bind(root.id)
        .bind(mine)
        .execute(&world.db)
        .await
        .expect("moved");
    get(format!("/servers/{mine}"), &limited)
        .await
        .problem(404, "not_found");

    world
        .call(
            Method::DELETE,
            &format!("/account/api-keys/{limited_id}"),
            &owner,
            Value::Null,
        )
        .await
        .ok(204);
    get("/servers".into(), &limited)
        .await
        .problem(401, "unauthenticated");

    let (_, away) = world
        .key(&owner, json!({ "allowed_ips": ["192.0.2.0/24"] }))
        .await;
    get("/servers".into(), &away)
        .await
        .problem(401, "unauthenticated");
    let (_, short) = world.key(&owner, json!({})).await;
    get("/servers".into(), &short).await.ok(200);
    world
        .sql("UPDATE api_keys SET expires_at = now() - interval '1 second'")
        .await;
    get("/servers".into(), &short)
        .await
        .problem(401, "unauthenticated");
    assert_eq!(
        world
            .count("SELECT count(*) FROM audit_log WHERE action = 'api_key.revoke'")
            .await,
        1
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn revoking_a_key_closes_its_console(db: PgPool) {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest, http::HeaderValue};

    let world = World::new(&db).await;
    let owner = world.person("owner", false).await;
    let node = world.node("one", 25565).await;
    let server = world.server(&owner, node, "running", "running").await;
    let held = vec![status(server, ServerState::Running)];
    let mut fake = FakeNode::connect(&world, node, held).await;
    fake.expect(&["apply"]).await;
    let address = world.listen().await;
    let (id, key) = world
        .key(&owner, json!({ "permissions": ["console.read"] }))
        .await;

    // No cookie and no `Origin`.
    let mut request = format!("ws://{address}/api/v1/servers/{server}/ws")
        .into_client_request()
        .expect("request");
    let bearer = HeaderValue::from_str(&format!("Bearer {key}")).expect("header");
    request.headers_mut().insert("authorization", bearer);
    let stream = tokio::net::TcpStream::connect(address)
        .await
        .expect("connected");
    let (mut socket, _) = tokio_tungstenite::client_async(request, stream)
        .await
        .expect("upgraded");
    socket.next().await.expect("state").expect("readable");

    world
        .call(
            Method::DELETE,
            &format!("/account/api-keys/{id}"),
            &owner,
            Value::Null,
        )
        .await
        .ok(204);
    let started = std::time::Instant::now();
    let mut closed = false;
    until(async || {
        match socket.next().await {
            Some(Ok(Message::Close(_))) | None => closed = true,
            Some(Ok(_)) => {}
            Some(Err(error)) => panic!("{error}"),
        }
        closed
    })
    .await;
    assert!(started.elapsed() <= std::time::Duration::from_secs(6));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_invite_and_a_reset_link_work_once(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let invite = json!({ "email": "new@example.test", "is_admin": false });
    let made = world
        .call(Method::POST, "/admin/invites", &root, invite)
        .await;
    let url = made.ok(201)["link"]["url"].as_str().expect("url");
    let token = url
        .strip_prefix(&format!("{ORIGIN}/invite#"))
        .expect("link");

    let shown = world
        .anyone("/auth/invite", json!({ "token": token }))
        .await;
    assert_eq!(shown.ok(200)["email"], "new@example.test");
    let accept = |name: &str| json!({ "token": token, "username": name, "password": PASSWORD });
    world
        .anyone("/auth/invite/accept", accept("root"))
        .await
        .problem(409, "name_taken");
    let (a, b) = tokio::join!(
        world.anyone("/auth/invite/accept", accept("one")),
        world.anyone("/auth/invite/accept", accept("two"))
    );
    let mut statuses = [a.status, b.status];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::NOT_FOUND]);
    assert_eq!(world.count("SELECT count(*) FROM users").await, 2);

    let path = format!("/admin/users/{}/password-reset", root.id);
    let first = world.call(Method::POST, &path, &root, Value::Null).await;
    let second = world.call(Method::POST, &path, &root, Value::Null).await;
    let token = |reply: &Reply| {
        let url = reply.ok(201)["url"].as_str().expect("url");
        url.split_once('#').expect("fragment").1.to_owned()
    };
    let reset = |token: &str| json!({ "token": token, "password": "another long password" });
    world
        .anyone("/auth/password-reset/accept", reset(&token(&first)))
        .await
        .problem(404, "not_found");
    let second = token(&second);
    let (a, b) = tokio::join!(
        world.anyone("/auth/password-reset/accept", reset(&second)),
        world.anyone("/auth/password-reset/accept", reset(&second))
    );
    let mut statuses = [a.status, b.status];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND]);
    world
        .call(Method::GET, "/account", &root, Value::Null)
        .await
        .problem(401, "unauthenticated");
    let entries: String = sqlx::query_scalar("SELECT string_agg(a::text, ' ') FROM audit_log a")
        .fetch_one(&world.db)
        .await
        .expect("entries");
    for secret in [PASSWORD, "another long password", second.as_str()] {
        assert!(!entries.contains(secret));
    }
    for action in [
        "user.invite",
        "user.join",
        "user.reset_link",
        "auth.password_reset",
    ] {
        assert!(entries.contains(action), "{action}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_last_admin_stays_and_so_does_who_owns_servers(db: PgPool) {
    let world = World::new(&db).await;
    let ann = world.person("ann", true).await;
    let ben = world.person("ben", true).await;
    let demote = json!({ "is_admin": false });
    let ann_path = format!("/admin/users/{}", ann.id);
    let ben_path = format!("/admin/users/{}", ben.id);
    let (a, b) = tokio::join!(
        world.call(Method::PATCH, &ben_path, &ann, demote.clone()),
        world.call(Method::PATCH, &ann_path, &ben, demote.clone())
    );
    assert_ne!(
        a.status.is_success(),
        b.status.is_success(),
        "{} {}",
        a.body,
        b.body
    );
    assert_eq!(
        world
            .count("SELECT count(*) FROM users WHERE is_admin")
            .await,
        1
    );

    let (admin, path) = if a.status.is_success() {
        (&ann, &ann_path)
    } else {
        (&ben, &ben_path)
    };
    world
        .call(Method::PATCH, path, admin, demote)
        .await
        .problem(409, "last_admin");
    world
        .call(Method::DELETE, path, admin, Value::Null)
        .await
        .problem(409, "last_admin");

    let owner = world.person("owner", false).await;
    world
        .call(Method::GET, "/admin/users", &owner, Value::Null)
        .await
        .problem(404, "not_found");
    let node = world.node("one", 25565).await;
    world.server(&owner, node, "offline", "offline").await;
    let path = format!("/admin/users/{}", owner.id);
    world
        .call(Method::DELETE, &path, admin, Value::Null)
        .await
        .problem(409, "user_in_use");
    let found = world
        .call(
            Method::GET,
            "/admin/users?q=OWN&role=user",
            admin,
            Value::Null,
        )
        .await;
    assert_eq!(found.ok(200)["total"], 1);
    assert_eq!(found.body["items"][0]["server_count"], 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_password_and_ending_sessions_leave_only_this_one(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    let other = world.login("ada", None).await;
    other.ok(200);
    let body = json!({ "password": PASSWORD, "new_password": "short" });
    world
        .call(Method::PUT, "/account/password", &ada, body)
        .await
        .fields(&["new_password"]);
    let list = world
        .call(Method::GET, "/account/sessions", &ada, Value::Null)
        .await;
    assert_eq!(list.ok(200).as_array().expect("sessions").len(), 2);
    let body = json!({ "password": PASSWORD, "new_password": "another long password" });
    world
        .call(Method::PUT, "/account/password", &ada, body)
        .await
        .ok(204);
    assert_eq!(world.count("SELECT count(*) FROM sessions").await, 1);
    let path = format!("/account/sessions/{}", ada.session_id);
    world
        .call(Method::DELETE, "/account/sessions", &ada, Value::Null)
        .await
        .ok(204);
    world
        .call(Method::DELETE, &path, &ada, Value::Null)
        .await
        .ok(204);
    world
        .call(Method::GET, "/account", &ada, Value::Null)
        .await
        .problem(401, "unauthenticated");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn wrong_keys_and_links_count_against_the_address(db: PgPool) {
    let world = World::new(&db).await;
    let key = format!("kg_{}", "a".repeat(43));
    for _ in 0..15 {
        world
            .bare(Method::GET, "/servers", Some(&key), Value::Null)
            .await
            .problem(401, "unauthenticated");
        world
            .anyone("/auth/invite", json!({ "token": "nothing" }))
            .await
            .problem(404, "not_found");
    }
    world
        .bare(Method::GET, "/servers", Some(&key), Value::Null)
        .await
        .problem(429, "rate_limited");
    world
        .anyone("/auth/password-reset", json!({ "token": "nothing" }))
        .await
        .problem(429, "rate_limited");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_sign_in_rules_take_only_the_choices_there_are(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let path = "/admin/sign-in-rules";
    let bad = json!({ "require_two_factor": "some", "invite_days": 2 });
    world
        .call(Method::PUT, path, &root, bad)
        .await
        .fields(&["require_two_factor", "invite_days"]);
    let new = json!({ "require_two_factor": "nobody", "invite_days": 7 });
    world
        .call(Method::PUT, path, &root, new.clone())
        .await
        .ok(200);
    let read = world.call(Method::GET, path, &root, Value::Null).await;
    assert_eq!(read.ok(200), &new);
}
