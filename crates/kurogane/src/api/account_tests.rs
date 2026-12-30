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

use super::servers::testing::{Caller, FakeNode, ORIGIN, Panel, Reply, agreeable, status, until};
use crate::{
    AppState, Config,
    auth::{Credential, limiter::Account as Limited, password},
    secret_key,
};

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
            source_url: None,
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
    world
        .sql("UPDATE sign_in_rules SET require_two_factor = 'nobody'")
        .await;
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
impl World {
    async fn recorded(&self, action: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = $1")
            .bind(action)
            .fetch_one(&self.db)
            .await
            .expect("count")
    }

    /// Turns two-factor on and returns the secret.
    async fn two_factor(&self, caller: &Caller) -> String {
        let body = json!({ "password": PASSWORD });
        let shown = self
            .call(Method::POST, "/account/two-factor/setup", caller, body)
            .await;
        let secret = shown.ok(200)["secret"].as_str().expect("secret").to_owned();
        let body = json!({ "code": code(&secret, 0) });
        self.call(Method::POST, "/account/two-factor/enable", caller, body)
            .await
            .ok(200);
        secret
    }
}

/// The token of a link that was just made.
fn token_of(url: &Value) -> String {
    let url = url.as_str().expect("url");
    url.split_once('#').expect("fragment").1.to_owned()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn changing_the_password_voids_a_reset_link(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let ada = world.person("ada", false).await;
    let path = format!("/admin/users/{}/password-reset", ada.id);
    let made = world.call(Method::POST, &path, &root, Value::Null).await;
    let link = json!({ "token": token_of(&made.ok(201)["url"]) });

    let refused = json!({ "password": "wrong", "new_password": "another long password" });
    world
        .call(Method::PUT, "/account/password", &ada, refused)
        .await
        .fields(&["password"]);
    world
        .anyone("/auth/password-reset", link.clone())
        .await
        .ok(200);
    let change = json!({ "password": PASSWORD, "new_password": "another long password" });
    world
        .call(Method::PUT, "/account/password", &ada, change)
        .await
        .ok(204);
    world
        .anyone("/auth/password-reset", link)
        .await
        .problem(404, "not_found");

    // Both at once: one of them sets the password, and neither fails inside.
    let made = world.call(Method::POST, &path, &root, Value::Null).await;
    let reset = json!({
        "token": token_of(&made.ok(201)["url"]), "password": "set by the link 1234",
    });
    let change = json!({
        "password": "another long password", "new_password": "set by ada herself 12",
    });
    let (changed, reset) = tokio::join!(
        world.call(Method::PUT, "/account/password", &ada, change),
        world.anyone("/auth/password-reset/accept", reset)
    );
    assert!(
        matches!(
            (changed.status.as_u16(), reset.status.as_u16()),
            (204, 404) | (422 | 401, 204)
        ),
        "{} {} / {} {}",
        changed.status,
        changed.body,
        reset.status,
        reset.body
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_password_typed_again_counts_like_a_sign_in(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    let setup = "/account/two-factor/setup";
    for _ in 0..10 {
        let wrong = json!({ "password": "wrong" });
        world
            .call(Method::POST, setup, &ada, wrong)
            .await
            .fields(&["password"]);
    }
    let right = json!({ "password": PASSWORD });
    world
        .call(Method::POST, setup, &ada, right)
        .await
        .problem(429, "rate_limited");
    let change = json!({ "password": PASSWORD, "new_password": "another long password" });
    world
        .call(Method::PUT, "/account/password", &ada, change)
        .await
        .problem(429, "rate_limited");
    world.login("ada", None).await.problem(429, "rate_limited");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn there_are_at_most_25_keys_also_with_two_requests_at_once(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    sqlx::query(
        "INSERT INTO api_keys (id, user_id, name, prefix, key_hash, permissions, admin) \
         SELECT gen_random_uuid(), $1, 'old', 'kg_', sha256(n::text::bytea), '{}', false \
         FROM generate_series(1, 24) n",
    )
    .bind(ada.id)
    .execute(&world.db)
    .await
    .expect("keys");
    let body = json!({
        "password": PASSWORD, "name": "last", "permissions": [], "server_ids": null,
        "admin": false, "expires_at": null,
    });
    let path = "/account/api-keys";
    let (a, b) = tokio::join!(
        world.call(Method::POST, path, &ada, body.clone()),
        world.call(Method::POST, path, &ada, body.clone())
    );
    let mut statuses = [a.status, b.status];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::CREATED, StatusCode::CONFLICT]);
    world
        .call(Method::POST, path, &ada, body)
        .await
        .problem(409, "conflict");
    assert_eq!(world.count("SELECT count(*) FROM api_keys").await, 25);
    assert_eq!(world.recorded("api_key.create").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_setup_is_void_after_ten_minutes(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    let body = json!({ "password": PASSWORD });
    let shown = world
        .call(Method::POST, "/account/two-factor/setup", &ada, body)
        .await;
    let secret = shown.ok(200)["secret"].as_str().expect("secret").to_owned();
    let enable = "/account/two-factor/enable";
    world
        .sql("UPDATE users SET totp_pending_at = now() - interval '10 minutes'")
        .await;
    let body = json!({ "code": code(&secret, 0) });
    world
        .call(Method::POST, enable, &ada, body.clone())
        .await
        .problem(409, "conflict");
    world
        .sql("UPDATE users SET totp_pending_at = now() - interval '9 minutes'")
        .await;
    world.call(Method::POST, enable, &ada, body).await.ok(200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_removes_two_factor_and_ends_sessions(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let ada = world.person("ada", false).await;
    world.two_factor(&ada).await;

    let path = format!("/admin/users/{}/two-factor", ada.id);
    world
        .call(Method::DELETE, &path, &root, Value::Null)
        .await
        .ok(204);
    world
        .call(Method::GET, "/account", &ada, Value::Null)
        .await
        .problem(401, "unauthenticated");
    assert_eq!(world.count("SELECT count(*) FROM recovery_codes").await, 0);
    let in_again = world.login("ada", None).await;
    in_again.ok(200);
    assert_eq!(in_again.body["two_factor_setup_required"], false);

    let path = format!("/admin/users/{}/sessions", ada.id);
    world
        .call(Method::DELETE, &path, &root, Value::Null)
        .await
        .ok(204);
    assert_eq!(world.count("SELECT count(*) FROM sessions").await, 1);
    world
        .call(Method::GET, "/account", &root, Value::Null)
        .await
        .ok(200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn invites_are_listed_replaced_and_withdrawn(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let path = "/admin/invites";
    let invite = |email: &str| json!({ "email": email, "is_admin": false });
    let first = world
        .call(Method::POST, path, &root, invite("new@example.test"))
        .await;
    let second = world
        .call(Method::POST, path, &root, invite("NEW@example.test"))
        .await;
    second.ok(201);
    world
        .call(Method::POST, path, &root, invite("late@example.test"))
        .await
        .ok(201);
    world
        .sql("UPDATE invites SET expires_at = now() - interval '1 second' WHERE email LIKE 'late%'")
        .await;
    world
        .call(Method::POST, path, &root, invite("root@example.test"))
        .await
        .problem(409, "conflict");

    let list = world.call(Method::GET, path, &root, Value::Null).await;
    let list = list.ok(200).as_array().expect("invites");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["id"], second.body["invite"]["id"]);
    let old = json!({ "token": token_of(&first.ok(201)["link"]["url"]) });
    world
        .anyone("/auth/invite", old)
        .await
        .problem(404, "not_found");

    let one = format!("{path}/{}", second.id("/invite/id"));
    world
        .call(Method::DELETE, &one, &root, Value::Null)
        .await
        .ok(204);
    world
        .call(Method::DELETE, &one, &root, Value::Null)
        .await
        .problem(404, "not_found");
    let gone = json!({ "token": token_of(&second.body["link"]["url"]) });
    world
        .anyone("/auth/invite", gone)
        .await
        .problem(404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn deleting_a_person_takes_everything_that_let_them_in(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let ada = world.person("ada", true).await;
    let node = world.node("one", 25565).await;
    let server = world.server(&root, node, "offline", "offline").await;
    world.two_factor(&ada).await;
    let (_, key) = world.key(&ada, json!({})).await;
    for query in [
        "INSERT INTO server_members (server_id, user_id, permissions) VALUES ($1, $2, '{}')",
        "INSERT INTO sftp_credentials (id, server_id, user_id, password_hash) \
         VALUES (gen_random_uuid(), $1, $2, 'x')",
    ] {
        sqlx::query(query)
            .bind(server)
            .bind(ada.id)
            .execute(&world.db)
            .await
            .expect("row");
    }
    let path = format!("/admin/users/{}", ada.id);
    let reset = format!("{path}/password-reset");
    world
        .call(Method::POST, &reset, &root, Value::Null)
        .await
        .ok(201);
    let invite = json!({ "email": "new@example.test", "is_admin": false });
    world
        .call(Method::POST, "/admin/invites", &ada, invite)
        .await
        .ok(201);

    world
        .call(Method::DELETE, &path, &root, Value::Null)
        .await
        .ok(204);
    for left in [
        "SELECT count(*) FROM users WHERE username = 'ada'",
        "SELECT count(*) FROM sessions s JOIN users u ON u.id = s.user_id WHERE u.username <> 'root'",
        "SELECT count(*) FROM api_keys",
        "SELECT count(*) FROM server_members",
        "SELECT count(*) FROM sftp_credentials",
        "SELECT count(*) FROM recovery_codes",
        "SELECT count(*) FROM password_resets",
    ] {
        assert_eq!(world.count(left).await, 0, "{left}");
    }
    world
        .bare(Method::GET, "/servers", Some(&key), Value::Null)
        .await
        .problem(401, "unauthenticated");
    // The invite and what they did stay.
    assert_eq!(world.count("SELECT count(*) FROM invites").await, 1);
    assert_eq!(
        world
            .count(
                "SELECT count(*) FROM audit_log WHERE actor_name = 'ada' AND action = 'user.invite'"
            )
            .await,
        1
    );
    world
        .call(Method::DELETE, &path, &root, Value::Null)
        .await
        .problem(404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn each_action_on_an_account_is_recorded_once_and_a_refused_one_not(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let ada = world.person("ada", false).await;
    let none = Uuid::now_v7();
    let long = "another long password";

    // Each step is a refused request, which records nothing, and then one that succeeds.
    macro_rules! step {
        ($action:literal, $refused:expr, $status:literal, $accepted:expr, $ok:literal) => {{
            let refused = $refused.await;
            assert_eq!(
                refused.status.as_u16(),
                $status,
                "{}: {}",
                $action,
                refused.body
            );
            assert_eq!(world.recorded($action).await, 0, "{}", $action);
            let accepted = $accepted.await;
            accepted.ok($ok);
            assert_eq!(world.recorded($action).await, 1, "{}", $action);
            accepted
        }};
    }
    let login = |password: &'static str| {
        world.anyone(
            "/auth/login",
            json!({ "login": "ada", "password": password }),
        )
    };
    let signed_in = step!("auth.login", login("wrong"), 401, login(PASSWORD), 200);
    assert_eq!(world.recorded("auth.login_failed").await, 1);
    signed_in.ok(200);

    // Signing out: a foreign page is refused, and nobody signed in records nothing.
    let out = |origin: &'static str, caller: Option<&'static str>| {
        let caller = caller.map(|_| &ada);
        let world = &world;
        async move {
            world
                .request(
                    Method::POST,
                    "/api/v1/auth/logout",
                    caller,
                    &[("origin", origin)],
                    None,
                )
                .await
        }
    };
    out(ORIGIN, None).await.ok(204);
    step!(
        "auth.logout",
        out("https://elsewhere.test", Some("ada")),
        403,
        out(ORIGIN, Some("ada")),
        204
    );
    let ada = world.person("eve", false).await;
    let post = |path: String, who: &'static str, body: Value| {
        let caller = if who == "root" { &root } else { &ada };
        let world = &world;
        async move { world.call(Method::POST, &path, caller, body).await }
    };
    let delete = |path: String, who: &'static str| {
        let caller = if who == "root" { &root } else { &ada };
        let world = &world;
        async move { world.call(Method::DELETE, &path, caller, Value::Null).await }
    };

    let key = |password: &str| {
        json!({
            "password": password, "name": "ci", "permissions": [], "server_ids": null,
            "admin": false, "expires_at": null,
        })
    };
    let keys = "/account/api-keys".to_owned();
    let made = step!(
        "api_key.create",
        post(keys.clone(), "eve", key("wrong")),
        422,
        post(keys.clone(), "eve", key(PASSWORD)),
        201
    );
    step!(
        "api_key.revoke",
        delete(format!("{keys}/{none}"), "eve"),
        404,
        delete(format!("{keys}/{}", made.id("/api_key/id")), "eve"),
        204
    );
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, created_at, last_seen_at, expires_at, \
                               last_ip, user_agent) \
         VALUES (gen_random_uuid(), $1, sha256('other'::bytea), now(), now(), now() + interval '1 day', '', '')",
    )
    .bind(ada.id)
    .execute(&world.db)
    .await
    .expect("session");
    step!(
        "account.sessions_end",
        delete(format!("/account/sessions/{none}"), "eve"),
        404,
        delete("/account/sessions".into(), "eve"),
        204
    );

    let setup = "/account/two-factor/setup".to_owned();
    let enable = "/account/two-factor/enable".to_owned();
    let off = "/account/two-factor/disable".to_owned();
    let codes = "/account/two-factor/recovery-codes".to_owned();
    let again = |password: &str| json!({ "password": password });
    let shown = post(setup, "eve", again(PASSWORD)).await;
    let secret = shown.ok(200)["secret"].as_str().expect("secret").to_owned();
    step!(
        "account.two_factor_on",
        post(enable.clone(), "eve", json!({ "code": "no" })),
        422,
        post(enable.clone(), "eve", json!({ "code": code(&secret, 0) })),
        200
    );
    step!(
        "account.recovery_codes",
        post(codes.clone(), "eve", again("wrong")),
        422,
        post(codes.clone(), "eve", again(PASSWORD)),
        200
    );
    step!(
        "account.two_factor_off",
        post(off.clone(), "eve", again("wrong")),
        422,
        post(off.clone(), "eve", again(PASSWORD)),
        204
    );
    let password = |old: &str| {
        world.call(
            Method::PUT,
            "/account/password",
            &ada,
            json!({ "password": old, "new_password": long }),
        )
    };
    step!(
        "account.password",
        password("wrong"),
        422,
        password(PASSWORD),
        204
    );

    let invites = "/admin/invites".to_owned();
    let invite = |email: &str| json!({ "email": email, "is_admin": false });
    let made = step!(
        "user.invite",
        post(invites.clone(), "root", invite("nonsense")),
        422,
        post(invites.clone(), "root", invite("new@example.test")),
        201
    );
    let token = token_of(&made.body["link"]["url"]);
    let join = |name: &str| {
        let body = json!({ "token": token, "username": name, "password": PASSWORD });
        world.anyone("/auth/invite/accept", body)
    };
    step!("user.join", join("root"), 409, join("new"), 200);
    let other = post(invites.clone(), "root", invite("other@example.test")).await;
    step!(
        "user.invite_withdraw",
        delete(format!("{invites}/{none}"), "root"),
        404,
        delete(format!("{invites}/{}", other.id("/invite/id")), "root"),
        204
    );

    let eve = format!("/admin/users/{}", ada.id);
    let missing = format!("/admin/users/{none}");
    let update = |path: String| {
        let world = &world;
        let root = &root;
        async move {
            world
                .call(Method::PATCH, &path, root, json!({ "is_admin": true }))
                .await
        }
    };
    step!(
        "user.update",
        update(missing.clone()),
        404,
        update(eve.clone()),
        200
    );
    // Nothing changes the second time, so nothing is recorded.
    update(eve.clone()).await.ok(200);
    assert_eq!(world.recorded("user.update").await, 1);

    let made = step!(
        "user.reset_link",
        post(format!("{missing}/password-reset"), "root", Value::Null),
        404,
        post(format!("{eve}/password-reset"), "root", Value::Null),
        201
    );
    let token = token_of(&made.body["url"]);
    let reset = |password: &str| {
        let body = json!({ "token": token, "password": password });
        world.anyone("/auth/password-reset/accept", body)
    };
    step!("auth.password_reset", reset("short"), 422, reset(long), 204);
    world
        .sql("UPDATE users SET totp_secret = 'x'::bytea WHERE username = 'eve'")
        .await;
    step!(
        "user.two_factor_remove",
        delete(format!("{missing}/two-factor"), "root"),
        404,
        delete(format!("{eve}/two-factor"), "root"),
        204
    );
    // Eve signs in again, so that there is a session to end.
    world
        .sql("UPDATE sign_in_rules SET require_two_factor = 'nobody', invite_days = 3")
        .await;
    let body = json!({ "login": "eve", "password": long });
    world.anyone("/auth/login", body).await.ok(200);
    step!(
        "user.sessions_end",
        delete(format!("{missing}/sessions"), "root"),
        404,
        delete(format!("{eve}/sessions"), "root"),
        204
    );
    let node = world.node("one", 25565).await;
    world.server(&root, node, "offline", "offline").await;
    step!(
        "user.delete",
        delete(format!("/admin/users/{}", root.id), "root"),
        409,
        delete(eve.clone(), "root"),
        204
    );

    let rules = |days: i64| {
        world.call(
            Method::PUT,
            "/admin/sign-in-rules",
            &root,
            json!({ "require_two_factor": "nobody", "invite_days": days }),
        )
    };
    step!("settings.sign_in", rules(2), 422, rules(1), 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_key_with_a_server_list_is_an_admin_on_those_servers_only(db: PgPool) {
    let world = World::new(&db).await;
    world
        .sql("UPDATE sign_in_rules SET require_two_factor = 'nobody'")
        .await;
    let root = world.person("root", true).await;
    let owner = world.person("owner", false).await;
    let node = world.node("one", 25566).await;
    let server = world.server(&owner, node, "offline", "offline").await;
    let fake = FakeNode::connect(&world, node, Vec::new()).await;
    fake.answers(agreeable);
    let permissions = [
        "power.start",
        "startup.read",
        "startup.write",
        "server.delete",
    ];
    let extra = json!({ "admin": true, "permissions": permissions, "server_ids": [server] });
    let (_, limited) = world.key(&root, extra).await;

    for (method, path) in [
        (Method::GET, "/admin/nodes"),
        (Method::POST, "/admin/nodes"),
        (Method::GET, "/admin/templates"),
        (Method::GET, "/admin/audit-log"),
        (Method::GET, "/admin/audit-log/export"),
        (Method::POST, "/servers"),
    ] {
        let reply = world.bare(method, path, Some(&limited), json!({})).await;
        reply.problem(403, "forbidden");
    }
    // Without acting as an admin there is nothing there to be seen, list or not.
    let own = world.server(&root, node, "offline", "offline").await;
    let (_, plain) = world.key(&root, json!({ "server_ids": [own] })).await;
    world
        .bare(Method::GET, "/admin/nodes", Some(&plain), Value::Null)
        .await
        .problem(404, "not_found");
    let (_, unlimited) = world.key(&root, json!({ "admin": true })).await;
    for path in ["/admin/nodes", "/admin/audit-log"] {
        world
            .bare(Method::GET, path, Some(&unlimited), Value::Null)
            .await
            .ok(200);
    }

    // On the listed server, which is someone else's, it is an admin.
    let path = format!("/servers/{server}");
    world
        .bare(Method::GET, &path, Some(&limited), Value::Null)
        .await
        .ok(200);
    let upgrade = json!({ "template_id": world.template().await, "variables": { "EULA": "true" } });
    world
        .bare(
            Method::POST,
            &format!("{path}/upgrade"),
            Some(&limited),
            upgrade,
        )
        .await
        .ok(200);
    let power = json!({ "action": "start" });
    world
        .bare(
            Method::POST,
            &format!("{path}/power"),
            Some(&limited),
            power,
        )
        .await
        .ok(202);
    world
        .bare(
            Method::DELETE,
            &path,
            Some(&limited),
            json!({ "name": "world" }),
        )
        .await
        .ok(202);
}

async fn ask_for_key(world: &World, caller: &Caller, servers: Vec<Uuid>, admin: bool) -> Reply {
    let body = json!({
        "password": PASSWORD, "name": "ci", "permissions": [], "server_ids": servers,
        "admin": admin, "expires_at": null,
    });
    world
        .call(Method::POST, "/account/api-keys", caller, body)
        .await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_names_only_servers_it_could_reach_without_the_list(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let ada = world.person("ada", false).await;
    let node = world.node("one", 25567).await;
    let own = world.server(&ada, node, "offline", "offline").await;
    let joined = world.server(&root, node, "offline", "offline").await;
    let other = world.server(&root, node, "offline", "offline").await;
    sqlx::query(
        "INSERT INTO server_members (server_id, user_id, permissions) VALUES ($1, $2, '{}')",
    )
    .bind(joined)
    .bind(ada.id)
    .execute(&world.db)
    .await
    .expect("member");
    let ask = |caller, servers, admin| ask_for_key(&world, caller, servers, admin);

    ask(&ada, Vec::new(), false).await.fields(&["server_ids"]);
    let many = (0..101).map(|_| Uuid::now_v7()).collect();
    ask(&ada, many, false).await.fields(&["server_ids"]);
    let foreign = ask(&ada, vec![own, other], false).await;
    foreign.fields(&["server_ids"]);
    let missing = ask(&ada, vec![own, Uuid::now_v7()], false).await;
    assert_eq!(missing.body, foreign.body);
    // An admin without admin access has no more than their own.
    ask(&root, vec![own], false).await.fields(&["server_ids"]);
    ask(&root, vec![own, other], true).await.ok(201);
    ask(&root, vec![Uuid::now_v7()], true)
        .await
        .fields(&["server_ids"]);

    let made = ask(&ada, vec![joined, own, joined, own], false).await;
    let stored = made.ok(201)["api_key"]["server_ids"].as_array().cloned();
    assert_eq!(stored.expect("list").len(), 2);
    // More than 100 entries are fine while they name 100 servers or fewer.
    ask(&ada, vec![own; 150], false).await.ok(201);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_changes_nothing_is_not_recorded(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let ada = world.person("ada", false).await;

    let rules = json!({ "require_two_factor": "everyone", "invite_days": 1 });
    for _ in 0..2 {
        world
            .call(Method::PUT, "/admin/sign-in-rules", &root, rules.clone())
            .await
            .ok(200);
    }
    assert_eq!(world.recorded("settings.sign_in").await, 1);

    world
        .call(Method::DELETE, "/account/sessions", &ada, Value::Null)
        .await
        .ok(204);
    assert_eq!(world.recorded("account.sessions_end").await, 0);

    // Without two-factor there is nothing to remove, and the session goes on.
    let path = format!("/admin/users/{}/two-factor", ada.id);
    world
        .call(Method::DELETE, &path, &root, Value::Null)
        .await
        .ok(204);
    world
        .call(Method::GET, "/account", &ada, Value::Null)
        .await
        .ok(200);
    // A setup under way is dropped all the same.
    world
        .sql("UPDATE users SET totp_pending_secret = 'x'::bytea, totp_pending_at = now()")
        .await;
    world
        .call(Method::DELETE, &path, &root, Value::Null)
        .await
        .ok(204);
    assert_eq!(
        world
            .count(
                "SELECT count(*) FROM users WHERE username = 'ada' AND totp_pending_secret IS NULL"
            )
            .await,
        1
    );
    assert_eq!(world.recorded("user.two_factor_remove").await, 0);

    let path = format!("/admin/users/{}/sessions", ada.id);
    for _ in 0..2 {
        world
            .call(Method::DELETE, &path, &root, Value::Null)
            .await
            .ok(204);
    }
    assert_eq!(world.recorded("user.sessions_end").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_password_is_not_hashed_before_the_current_one_is_checked(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    let change = |password: &str| {
        let body = json!({ "password": password, "new_password": "another long password" });
        world.call(Method::PUT, "/account/password", &ada, body)
    };
    for _ in 0..10 {
        change("wrong").await.fields(&["password"]);
    }
    // Any hashing fails from here on, so a refusal by the limiter means none was tried.
    world.state.passwords.close();
    change(PASSWORD).await.problem(429, "rate_limited");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_admins_deleting_each_other_leave_one(db: PgPool) {
    let world = World::new(&db).await;
    let ann = world.person("ann", true).await;
    let ben = world.person("ben", true).await;
    let ann_path = format!("/admin/users/{}", ann.id);
    let ben_path = format!("/admin/users/{}", ben.id);
    let (a, b) = tokio::join!(
        world.call(Method::DELETE, &ben_path, &ann, Value::Null),
        world.call(Method::DELETE, &ann_path, &ben, Value::Null)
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
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_spent_step_does_not_turn_two_factor_on(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    world.two_factor(&ada).await;
    let again = json!({ "password": PASSWORD });
    world
        .call(
            Method::POST,
            "/account/two-factor/disable",
            &ada,
            again.clone(),
        )
        .await
        .ok(204);
    let shown = world
        .call(Method::POST, "/account/two-factor/setup", &ada, again)
        .await;
    let secret = shown.ok(200)["secret"].as_str().expect("secret").to_owned();
    let enable = "/account/two-factor/enable";
    // The step before the one spent above: in the window, but no longer to be accepted.
    let body = json!({ "code": code(&secret, -30) });
    world
        .call(Method::POST, enable, &ada, body)
        .await
        .fields(&["code"]);
    let body = json!({ "code": code(&secret, 30) });
    world.call(Method::POST, enable, &ada, body).await.ok(200);
}

impl World {
    /// Runs `request` up to where it waits for the account, then `meanwhile` in the transaction
    /// that holds it.
    async fn while_the_account_is_held(
        &self,
        db: &PgPool,
        user_id: Uuid,
        request: impl Future<Output = Reply>,
        meanwhile: &'static str,
    ) -> Reply {
        let mut tx = db.begin().await.expect("transaction");
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .expect("lock");
        let release = async {
            until(async || {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_stat_activity \
                     WHERE datname = current_database() AND wait_event_type = 'Lock'",
                )
                .fetch_one(db)
                .await
                .expect("activity");
                waiting > 0
            })
            .await;
            sqlx::query(meanwhile)
                .bind(user_id)
                .execute(&mut *tx)
                .await
                .expect("meanwhile");
            tx.commit().await.expect("commit");
        };
        tokio::join!(request, release).0
    }

    /// As many failures as an account takes from everywhere, from addresses nobody here has.
    fn fail_from_everywhere(&self, user_id: Uuid, round: u8) {
        let now = std::time::Instant::now();
        for n in 0..100_u8 {
            let from = std::net::IpAddr::from([198, 51, round, n / 10]);
            let failed = self
                .state
                .limiter
                .reserve(Limited::User(user_id), from, now);
            assert!(failed.is_ok(), "{n}");
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn strangers_cannot_lock_someone_out_of_a_network_they_use(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    let bob = world.person("bob", false).await;
    world.login("ada", None).await.ok(200);
    world.fail_from_everywhere(ada.id, 1);
    world.fail_from_everywhere(bob.id, 1);
    // Bob never signed in from here.
    world.login("bob", None).await.problem(429, "rate_limited");
    world.login("ada", None).await.ok(200);

    // The same for a password typed again, and only for the last 20 sign-ins.
    world.fail_from_everywhere(ada.id, 2);
    let change = json!({ "password": PASSWORD, "new_password": "another long password" });
    world
        .call(Method::PUT, "/account/password", &ada, change)
        .await
        .ok(204);
    sqlx::query(
        "INSERT INTO audit_log (id, category, action, actor_kind, actor_id, ip) \
         SELECT gen_random_uuid(), 'sign_in', 'auth.login', 'user', $1, '203.0.113.9' \
         FROM generate_series(1, 20)",
    )
    .bind(ada.id)
    .execute(&world.db)
    .await
    .expect("entries");
    // A random id would sort anywhere; these must be the newest.
    sqlx::query("ALTER TABLE audit_log DISABLE TRIGGER USER")
        .execute(&world.db)
        .await
        .expect("trigger");
    world
        .sql("UPDATE audit_log SET id = ('ffffffff' || substr(id::text, 9))::uuid WHERE ip = '203.0.113.9'")
        .await;
    world.login("ada", None).await.problem(429, "rate_limited");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn of_unknown_names_one_try_is_recorded_and_of_accounts_every_one(db: PgPool) {
    let world = World::new(&db).await;
    world.person("ada", false).await;
    for name in ["nobody", "noone", "nemo"] {
        world
            .login(name, None)
            .await
            .problem(401, "invalid_credentials");
    }
    let wrong = json!({ "login": "ada", "password": "wrong" });
    for _ in 0..3 {
        world
            .anyone("/auth/login", wrong.clone())
            .await
            .problem(401, "invalid_credentials");
    }
    assert_eq!(world.recorded("auth.login_failed").await, 4);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_password_changed_during_a_sign_in_refuses_it_and_is_recorded(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    let change = "UPDATE users SET password_hash = 'changed' WHERE id = $1";
    world
        .while_the_account_is_held(&db, ada.id, world.login("ada", None), change)
        .await
        .problem(401, "invalid_credentials");
    assert_eq!(world.recorded("auth.login_failed").await, 1);
    assert_eq!(world.recorded("auth.login").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_is_not_made_by_a_session_that_ended_meanwhile(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    let body = json!({
        "password": PASSWORD, "name": "ci", "permissions": [], "server_ids": null,
        "admin": false, "expires_at": null,
    });
    let request = world.call(Method::POST, "/account/api-keys", &ada, body);
    let end = "DELETE FROM sessions WHERE user_id = $1";
    world
        .while_the_account_is_held(&db, ada.id, request, end)
        .await
        .problem(401, "unauthenticated");
    assert_eq!(world.count("SELECT count(*) FROM api_keys").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_reset_takes_keys_and_sftp_passwords_and_so_does_ending_sessions_for_keys(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let ada = world.person("ada", false).await;
    let node = world.node("one", 25565).await;
    let server = world.server(&ada, node, "offline", "offline").await;
    let sftp = "INSERT INTO sftp_credentials (id, server_id, user_id, password_hash) \
                VALUES (gen_random_uuid(), $1, $2, 'x')";
    let (_, key) = world.key(&ada, json!({})).await;
    sqlx::query(sftp)
        .bind(server)
        .bind(ada.id)
        .execute(&world.db)
        .await
        .expect("password");

    // A change of one's own leaves them alone.
    let change = json!({ "password": PASSWORD, "new_password": PASSWORD });
    world
        .call(Method::PUT, "/account/password", &ada, change)
        .await
        .ok(204);
    assert_eq!(world.count("SELECT count(*) FROM api_keys").await, 1);
    assert_eq!(
        world.count("SELECT count(*) FROM sftp_credentials").await,
        1
    );

    let path = format!("/admin/users/{}", ada.id);
    let made = world
        .call(
            Method::POST,
            &format!("{path}/password-reset"),
            &root,
            Value::Null,
        )
        .await;
    let body = json!({ "token": token_of(&made.ok(201)["url"]), "password": PASSWORD });
    world
        .anyone("/auth/password-reset/accept", body)
        .await
        .ok(204);
    assert_eq!(world.count("SELECT count(*) FROM api_keys").await, 0);
    assert_eq!(
        world.count("SELECT count(*) FROM sftp_credentials").await,
        0
    );
    world
        .bare(Method::GET, "/servers", Some(&key), Value::Null)
        .await
        .problem(401, "unauthenticated");

    // Keys alone are something to end: there is no session by now.
    sqlx::query(
        "INSERT INTO api_keys (id, user_id, name, prefix, key_hash, permissions, admin) \
         VALUES (gen_random_uuid(), $1, 'left', 'kg_', sha256('left'), '{}', false)",
    )
    .bind(ada.id)
    .execute(&world.db)
    .await
    .expect("key");
    let path = format!("{path}/sessions");
    for _ in 0..2 {
        world
            .call(Method::DELETE, &path, &root, Value::Null)
            .await
            .ok(204);
    }
    assert_eq!(world.count("SELECT count(*) FROM api_keys").await, 0);
    assert_eq!(world.recorded("user.sessions_end").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_admin_sets_two_factor_up_before_anything_else(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let ada = world.person("ada", false).await;
    let bob = world.person("bob", false).await;
    let cal = world.person("cal", false).await;
    world.two_factor(&bob).await;
    let promote = async |who: &Caller| {
        let path = format!("/admin/users/{}", who.id);
        let body = json!({ "is_admin": true });
        world.call(Method::PATCH, &path, &root, body).await.ok(200);
    };
    let session = Credential::Session(ada.session_id);
    assert!(session.current(&world.db).await.expect("asked").is_some());

    promote(&ada).await;
    world
        .call(Method::GET, "/servers", &ada, Value::Null)
        .await
        .problem(403, "two_factor_setup_required");
    // Nor does what it has open go on.
    assert!(session.current(&world.db).await.expect("asked").is_none());

    promote(&bob).await;
    world
        .call(Method::GET, "/servers", &bob, Value::Null)
        .await
        .ok(200);
    world
        .sql("UPDATE sign_in_rules SET require_two_factor = 'nobody'")
        .await;
    promote(&cal).await;
    world
        .call(Method::GET, "/servers", &cal, Value::Null)
        .await
        .ok(200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_key_is_only_that_while_its_owner_has_the_two_factor_they_need(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let (_, key) = world.key(&root, json!({ "admin": true })).await;
    let ask = async || {
        world
            .bare(Method::GET, "/admin/nodes", Some(&key), Value::Null)
            .await
    };
    ask().await.problem(404, "not_found");
    world.two_factor(&root).await;
    ask().await.ok(200);
    world.sql("UPDATE users SET totp_secret = NULL").await;
    ask().await.problem(404, "not_found");
    world
        .sql("UPDATE sign_in_rules SET require_two_factor = 'nobody'")
        .await;
    ask().await.ok(200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_code_that_the_panel_cannot_check_is_not_a_wrong_one(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    let body = json!({ "password": PASSWORD });
    let shown = world
        .call(Method::POST, "/account/two-factor/setup", &ada, body)
        .await;
    let secret = shown.ok(200)["secret"].as_str().expect("secret").to_owned();
    let enable = "/account/two-factor/enable";
    let keep = "CREATE TABLE kept AS SELECT totp_pending_secret, totp_secret FROM users";
    world.sql(keep).await;
    world
        .sql("UPDATE users SET totp_pending_secret = 'garbage'::bytea")
        .await;
    for _ in 0..12 {
        let body = json!({ "code": "123456" });
        world
            .call(Method::POST, enable, &ada, body)
            .await
            .problem(500, "internal");
    }
    world
        .sql("UPDATE users SET totp_pending_secret = (SELECT totp_pending_secret FROM kept)")
        .await;
    let body = json!({ "code": code(&secret, 0) });
    world.call(Method::POST, enable, &ada, body).await.ok(200);

    world.sql("DROP TABLE kept").await;
    world.sql(keep).await;
    world
        .sql("UPDATE users SET totp_secret = 'garbage'::bytea")
        .await;
    for _ in 0..40 {
        world
            .login("ada", Some("123456"))
            .await
            .problem(500, "internal");
    }
    world
        .sql("UPDATE users SET totp_secret = (SELECT totp_secret FROM kept)")
        .await;
    world.login("ada", Some(&code(&secret, 30))).await.ok(200);
}

/// An SFTP password on a server of their own.
async fn sftp_password(world: &World, user: Uuid, server: Uuid) {
    sqlx::query(
        "INSERT INTO sftp_credentials (id, server_id, user_id, password_hash) \
         VALUES (gen_random_uuid(), $1, $2, 'x')",
    )
    .bind(server)
    .bind(user)
    .execute(&world.db)
    .await
    .expect("password");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ending_someones_sessions_takes_their_sftp_passwords(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let ada = world.person("ada", false).await;
    let node = world.node("one", 25565).await;
    let server = world.server(&ada, node, "offline", "offline").await;
    sftp_password(&world, ada.id, server).await;
    // Only the password: there is no session left.
    world
        .sql("DELETE FROM sessions WHERE user_id IN (SELECT id FROM users WHERE username = 'ada')")
        .await;
    let path = format!("/admin/users/{}/sessions", ada.id);
    for _ in 0..2 {
        world
            .call(Method::DELETE, &path, &root, Value::Null)
            .await
            .ok(204);
    }
    assert_eq!(
        world.count("SELECT count(*) FROM sftp_credentials").await,
        0
    );
    assert_eq!(world.recorded("user.sessions_end").await, 1);
}

/// The request has hashed the password and waits for the account, which is held by what shuts
/// the person out.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn no_sftp_password_is_stored_for_a_session_that_ended_meanwhile(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    let node = world.node("one", 25565).await;
    let server = world.server(&ada, node, "offline", "offline").await;
    let path = format!("/servers/{server}/sftp/password");
    for shut_out in [
        "UPDATE sessions SET two_factor_setup_required = true WHERE user_id = $1",
        "DELETE FROM sessions WHERE user_id = $1",
    ] {
        world
            .sql("UPDATE sessions SET two_factor_setup_required = false")
            .await;
        let request = world.call(Method::POST, &path, &ada, Value::Null);
        world
            .while_the_account_is_held(&db, ada.id, request, shut_out)
            .await
            .problem(401, "unauthenticated");
    }
    assert_eq!(
        world.count("SELECT count(*) FROM sftp_credentials").await,
        0
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn someone_made_a_user_again_is_no_longer_asked_unless_everyone_is(db: PgPool) {
    let world = World::new(&db).await;
    let root = world.person("root", true).await;
    let ada = world.person("ada", false).await;
    let role = async |is_admin: bool| {
        let path = format!("/admin/users/{}", ada.id);
        let body = json!({ "is_admin": is_admin });
        world.call(Method::PATCH, &path, &root, body).await.ok(200);
    };
    let servers = async || world.call(Method::GET, "/servers", &ada, Value::Null).await;

    role(true).await;
    servers().await.problem(403, "two_factor_setup_required");
    role(false).await;
    servers().await.ok(200);

    role(true).await;
    world
        .sql("UPDATE sign_in_rules SET require_two_factor = 'everyone'")
        .await;
    role(false).await;
    servers().await.problem(403, "two_factor_setup_required");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_password_that_the_panel_cannot_check_is_not_a_wrong_one(db: PgPool) {
    let world = World::new(&db).await;
    let ada = world.person("ada", false).await;
    world.state.passwords.close();
    for _ in 0..40 {
        let body = json!({ "password": PASSWORD });
        world
            .call(Method::POST, "/account/two-factor/setup", &ada, body)
            .await
            .problem(500, "internal");
    }
}
