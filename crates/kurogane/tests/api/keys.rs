//! API keys, from `docs/api/accounts.md`. What each permission opens is in `matrix.rs`.

use std::time::Duration;

use axum::{body::Body, http::Method};
use futures_util::{StreamExt, stream};
use http_body_util::BodyExt;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{
    task::JoinSet,
    time::{Instant, timeout},
};
use uuid::Uuid;

use crate::{
    filenode::{Down, World},
    fleet::*,
    people::*,
    socket::{self, Web},
    support::*,
};

/// The contract allows five seconds to end what a revoked key has open.
const NOTICED_WITHIN: Duration = Duration::from_millis(5_500);
const HOME: &str = "198.51.100.20";
const ORIGIN_MISMATCH: &str = "origin_mismatch";

struct Setup {
    fleet: Fleet,
    node: FakeNode,
    server: Uuid,
    owner: User,
}

async fn setup(pool: &PgPool) -> Setup {
    let fleet = Fleet::start(pool).await;
    // The admins here have no two-factor, without which an admin key would be a plain one.
    require(&fleet, "nobody").await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    Setup {
        fleet,
        node,
        server,
        owner,
    }
}

impl Setup {
    fn path(&self, rest: &str) -> String {
        format!("/servers/{}{rest}", self.server)
    }

    async fn key(&self, permissions: &[&str]) -> Key {
        make_key(&self.fleet, &self.owner, &key_body(permissions)).await
    }

    async fn get(&self, key: &str, path: &str) -> Reply {
        self.fleet.panel.send(keyed(Method::GET, path, key)).await
    }

    async fn restart(&self, key: &str) -> Reply {
        let call =
            keyed(Method::POST, &self.path("/power"), key).json(&json!({ "action": "restart" }));
        self.fleet.panel.send(call).await
    }

    async fn revoke(&self, owner: &User, key: &Key) {
        let path = format!("/account/api-keys/{}", key.id);
        let reply = delete(&self.fleet, owner, &path).await;
        assert_eq!(reply.status, 204, "revoke: {reply:?}");
    }
}

/// A key that looks right and belongs to nobody.
fn no_key() -> String {
    format!("kg_{}", "A".repeat(43))
}

fn at(seconds_ahead: i64) -> String {
    (OffsetDateTime::now_utc() + time::Duration::seconds(seconds_ahead))
        .format(&Rfc3339)
        .expect("a date")
}

fn ids(page: &Value) -> Vec<Uuid> {
    page["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| uuid(&item["id"]))
        .collect()
}

fn sorted_texts(list: &Value) -> Vec<String> {
    let mut texts: Vec<String> = list
        .as_array()
        .expect("a list")
        .iter()
        .map(|item| item.as_str().expect("text").to_owned())
        .collect();
    texts.sort();
    texts
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_is_shown_once_and_stored_only_as_a_hash(pool: PgPool) {
    let t = setup(&pool).await;

    let reply = t
        .fleet
        .post(
            &t.owner,
            "/account/api-keys",
            &key_body(&["console.read", "power.restart"]),
        )
        .await;

    let body = assert_status(&reply, 201).json();
    let key = body["key"].as_str().expect("the key");
    let random = key.strip_prefix("kg_").expect("starts with kg_");
    assert_eq!(random.len(), 43, "32 bytes of base64url: {key}");
    assert!(
        random
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "{key}"
    );
    let prefix = body["api_key"]["prefix"].as_str().expect("a prefix");
    assert!(key.starts_with(prefix), "{prefix} of {key}");
    assert!(
        prefix.len() < 16,
        "the prefix gives too much away: {prefix}"
    );

    let listed = t.fleet.get(&t.owner, "/account/api-keys").await;
    let listed = assert_status(&listed, 200).text();
    assert!(!listed.contains(random), "shown again: {listed}");
    let database = dump_all(&t.fleet.pool).await;
    assert!(!database.contains(random), "stored in the clear");

    let second = t.key(&["console.read"]).await;
    assert_ne!(second.key, key);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_needs_neither_a_cookie_nor_an_origin(pool: PgPool) {
    let t = setup(&pool).await;
    let key = t.key(&["power.restart"]).await;

    let reply = t.restart(&key.key).await;

    assert_status(&reply, 202);
    assert!(reply.session_cookies().is_empty(), "{reply:?}");
    t.node.wait_for(t.server, "restart", 1).await;
    let foreign = keyed(Method::GET, &t.path(""), &key.key).origin("https://evil.example");
    assert_status(&t.fleet.panel.send(foreign).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn beside_a_key_the_cookie_is_ignored(pool: PgPool) {
    let t = setup(&pool).await;
    let stranger = t.fleet.user("stranger").await;
    let owners = t.key(&["power.restart"]).await;
    let strangers = make_key(&t.fleet, &stranger, &key_body(&["power.restart"])).await;

    // The stranger's cookie does not take away what the key has, nor add to it.
    let call = keyed(Method::GET, &t.path(""), &owners.key).session(&stranger.token);
    assert_status(&t.fleet.panel.send(call).await, 200);
    for cookie in [&t.owner.token, &t.fleet.admin.token] {
        let call = keyed(Method::GET, &t.path(""), &strangers.key).session(cookie);
        assert_problem(&t.fleet.panel.send(call).await, 404, "not_found");
    }
    for bad in [no_key(), "kg_short".to_owned(), "x".to_owned()] {
        let call = keyed(Method::GET, &t.path(""), &bad)
            .session(&t.fleet.admin.token)
            .origin(ORIGIN);
        assert_problem(&t.fleet.panel.send(call).await, 401, "unauthenticated");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_malformed_or_second_bearer_header_is_refused_beside_a_good_cookie(pool: PgPool) {
    let t = setup(&pool).await;
    let key = t.key(&["power.restart"]).await;
    let path = format!("/api/v1{}", t.path(""));
    let call = || Call::get(&path).session(&t.owner.token).origin(ORIGIN);

    for header in [
        "Bearer".to_owned(),
        "Bearer ".to_owned(),
        format!("Bearer {} extra", key.key),
        format!("Bearer {}x", key.key),
        format!("Bearer {}", &key.key[..key.key.len() - 1]),
        format!("Bearer {}", &key.key[3..]),
    ] {
        let reply = t
            .fleet
            .panel
            .send(call().header("authorization", &header))
            .await;
        assert_eq!(reply.status, 401, "{header:?}: {reply:?}");
    }
    for second in [
        format!("Bearer {}", key.key),
        format!("Bearer {}", no_key()),
    ] {
        let reply = t
            .fleet
            .panel
            .send(
                call()
                    .header("authorization", &format!("Bearer {}", key.key))
                    .header("authorization", &second),
            )
            .await;
        assert_problem(&reply, 401, "unauthenticated");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn another_scheme_counts_as_no_header(pool: PgPool) {
    let t = setup(&pool).await;
    let web = socket::listen(&t.fleet).await;
    let key = t.key(&["console.read", "power.restart"]).await;
    let basic = "Basic cHJveHk6c2VjcmV0";
    let power = format!("/api/v1{}", t.path("/power"));
    let write = || {
        Call::new(Method::POST, &power)
            .header("authorization", basic)
            .session(&t.owner.token)
            .json(&json!({ "action": "restart" }))
    };

    let right = t.fleet.panel.send(write().origin(ORIGIN)).await;
    assert_status(&right, 202);
    let none = t.fleet.panel.send(write()).await;
    assert_problem(&none, 403, ORIGIN_MISMATCH);
    let foreign = t
        .fleet
        .panel
        .send(write().origin("https://evil.example"))
        .await;
    assert_problem(&foreign, 403, ORIGIN_MISMATCH);

    let cookie = format!("{COOKIE}={}", t.owner.token);
    let upgrade = async |origin: Option<&str>| {
        let mut headers = vec![("authorization", basic), ("cookie", cookie.as_str())];
        if let Some(origin) = origin {
            headers.push(("origin", origin));
        }
        web.open_with(t.server, &headers).await.map(drop)
    };
    assert_eq!(upgrade(Some(ORIGIN)).await, Ok(()));
    assert_eq!(upgrade(None).await, Err(403));
    assert_eq!(upgrade(Some("https://evil.example")).await, Err(403));

    // Without a cookie there is nothing, and a key is not taken under another name.
    for header in [basic.to_owned(), format!("Token {}", key.key)] {
        let call = Call::get(&format!("/api/v1{}", t.path("")))
            .header("authorization", &header)
            .origin(ORIGIN);
        assert_problem(&t.fleet.panel.send(call).await, 401, "unauthenticated");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_opens_the_console_without_an_origin(pool: PgPool) {
    let t = setup(&pool).await;
    let web = socket::listen(&t.fleet).await;
    let key = t.key(&["console.read", "console.write"]).await;
    let bearer = format!("Bearer {}", key.key);

    let mut socket = web
        .open_with(t.server, &[("authorization", &bearer)])
        .await
        .expect("a socket");

    socket.of_type("state").await;
    socket.command("say hi").await;
    t.node.wait_for(t.server, "input", 1).await;

    // Without the header an Origin is still needed.
    let cookie = format!("{COOKIE}={}", t.owner.token);
    let refused = web.open_with(t.server, &[("cookie", &cookie)]).await;
    assert_eq!(refused.map(drop), Err(403));
    let wrong = format!("Bearer {}", no_key());
    let refused = web
        .open_with(
            t.server,
            &[
                ("authorization", &wrong),
                ("cookie", &cookie),
                ("origin", ORIGIN),
            ],
        )
        .await;
    assert_eq!(refused.map(drop), Err(401));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn wrong_keys_count_by_address_with_sign_ins(pool: PgPool) {
    let t = setup(&pool).await;
    let key = t.key(&["console.read"]).await;
    let attempt = async |key: &str, peer: &str| {
        t.fleet
            .panel
            .send(keyed(Method::GET, "/servers", key).from(peer))
            .await
    };

    for _ in 0..30 {
        assert_problem(&attempt(&no_key(), HOME).await, 401, "unauthenticated");
    }

    assert_rate_limited(&attempt(&no_key(), HOME).await);
    let sign_in = sign_in("owner", PASSWORD, None, HOME);
    assert_rate_limited(&t.fleet.panel.send(sign_in).await);
    assert_status(&attempt(&key.key, "198.51.100.21").await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn using_a_good_key_counts_against_nothing(pool: PgPool) {
    let t = setup(&pool).await;
    let key = t.key(&["console.read"]).await;

    for _ in 0..40 {
        let call = keyed(Method::GET, "/servers", &key.key).from(HOME);
        assert_status(&t.fleet.panel.send(call).await, 200);
    }

    let call = sign_in("owner", PASSWORD, None, HOME);
    assert_status(&t.fleet.panel.send(call).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_has_what_both_it_and_its_owner_have(pool: PgPool) {
    let t = setup(&pool).await;
    let asked = [
        "console.read",
        "power.restart",
        "startup.command",
        "server.delete",
    ];
    let owners = t.key(&asked).await;

    let server = assert_status(&t.get(&owners.key, &t.path("")).await, 200).json();

    // An owner was not granted the command, and only admins delete.
    assert_eq!(
        sorted_texts(&server["permissions"]),
        ["console.read", "power.restart"]
    );

    let mut body = key_body(&asked);
    body["admin"] = json!(true);
    let admins = make_key(&t.fleet, &t.fleet.admin, &body).await;
    let server = assert_status(&t.get(&admins.key, &t.path("")).await, 200).json();
    let mut all = asked.to_vec();
    all.sort_unstable();
    assert_eq!(sorted_texts(&server["permissions"]), all);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_for_some_servers_finds_no_others(pool: PgPool) {
    let t = setup(&pool).await;
    let other = t.fleet.offline(&t.node, "other").await.server;
    t.fleet.set_owner(other, &t.owner).await;
    let mut body = key_body(&["console.read", "power.start"]);
    body["server_ids"] = json!([t.server]);
    let key = make_key(&t.fleet, &t.owner, &body).await;

    let listed = assert_status(&t.get(&key.key, "/servers").await, 200).json();
    assert_eq!(ids(&listed), [t.server]);
    assert_status(&t.get(&key.key, &t.path("")).await, 200);
    let path = format!("/servers/{other}");
    assert_problem(&t.get(&key.key, &path).await, 404, "not_found");
    let call =
        keyed(Method::POST, &format!("{path}/power"), &key.key).json(&json!({ "action": "start" }));
    assert_problem(&t.fleet.panel.send(call).await, 404, "not_found");

    // Naming a server of someone else is refused.
    let stranger = t.fleet.user("stranger").await;
    let mut body = key_body(&["console.read"]);
    body["server_ids"] = json!([t.server]);
    let reply = t.fleet.post(&stranger, "/account/api-keys", &body).await;
    assert_invalid_fields(&reply, &["server_ids"]);
}

/// Copies of a server, written into the database: a hundred take too long to make through the API.
async fn copies(pool: &PgPool, of: Uuid, how_many: i64) -> Vec<Uuid> {
    sqlx::query_scalar(
        "INSERT INTO servers \
         SELECT (jsonb_populate_record(s, \
                 jsonb_build_object('id', gen_random_uuid(), 'name', 'copy-' || n))).* \
         FROM servers s, generate_series(1, $2::bigint) AS n WHERE s.id = $1 \
         RETURNING id",
    )
    .bind(of)
    .bind(how_many)
    .fetch_all(pool)
    .await
    .expect("copy a server")
}

async fn key_for(fleet: &Fleet, who: &User, servers: &[Uuid], admin: bool) -> Reply {
    let mut body = key_body(&["console.read"]);
    body["server_ids"] = json!(servers);
    body["admin"] = json!(admin);
    fleet.post(who, "/account/api-keys", &body).await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_list_of_servers_holds_1_to_100_repeats_aside(pool: PgPool) {
    let t = setup(&pool).await;
    let mut hundred = copies(&t.fleet.pool, t.server, 99).await;
    hundred.push(t.server);
    let mut one_more = hundred.clone();
    one_more.extend(copies(&t.fleet.pool, t.server, 1).await);
    let repeated = [hundred.as_slice(), &[t.server]].concat();

    for refused in [&[][..], &one_more] {
        let reply = key_for(&t.fleet, &t.owner, refused, false).await;
        assert_invalid_fields(&reply, &["server_ids"]);
    }
    assert_eq!(t.fleet.count("api_keys").await, 0);
    for taken in [&hundred[..], &repeated, &[t.server; 101]] {
        assert_status(&key_for(&t.fleet, &t.owner, taken, false).await, 201);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_list_names_only_servers_the_key_could_reach_without_it(pool: PgPool) {
    let t = setup(&pool).await;
    let fleet = &t.fleet;
    let other = fleet.offline(&t.node, "other").await.server;

    let theirs_not = key_for(fleet, &t.owner, &[other], false).await;
    assert_invalid_fields(&theirs_not, &["server_ids"]);
    let not_there = key_for(fleet, &t.owner, &[Uuid::now_v7()], false).await;
    assert_invalid_fields(&not_there, &["server_ids"]);
    // Which one it is must not be told.
    assert_eq!(theirs_not.json()["errors"], not_there.json()["errors"]);
    let reply = key_for(fleet, &t.owner, &[t.server, other], false).await;
    assert_invalid_fields(&reply, &["server_ids"]);
    // An admin's key reaches someone else's server only if it acts as an admin.
    let reply = key_for(fleet, &fleet.admin, &[t.server], false).await;
    assert_invalid_fields(&reply, &["server_ids"]);
    assert_eq!(fleet.count("api_keys").await, 0);

    let reply = key_for(fleet, &fleet.admin, &[t.server], true).await;
    assert_status(&reply, 201);
    fleet.share(other, &t.owner, &["console.read"]).await;
    let reply = key_for(fleet, &t.owner, &[t.server, other], false).await;
    assert_status(&reply, 201);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_follows_what_its_owner_may_do_now(pool: PgPool) {
    let t = setup(&pool).await;
    let member = t.fleet.user("member").await;
    t.fleet
        .share(t.server, &member, &["console.read", "power.restart"])
        .await;
    let key = make_key(
        &t.fleet,
        &member,
        &key_body(&["console.read", "power.restart"]),
    )
    .await;
    assert_status(&t.restart(&key.key).await, 202);

    execute(
        &t.fleet.pool,
        "UPDATE server_members SET permissions = '{console.read}' WHERE user_id = $1",
        member.id,
    )
    .await;
    assert_problem(&t.restart(&key.key).await, 403, "forbidden");
    assert_status(&t.get(&key.key, &t.path("")).await, 200);

    t.fleet.suspend(t.server).await;
    assert_status(&t.get(&key.key, &t.path("")).await, 200);
    execute(
        &t.fleet.pool,
        "DELETE FROM server_members WHERE user_id = $1",
        member.id,
    )
    .await;
    assert_problem(&t.get(&key.key, &t.path("")).await, 404, "not_found");

    let reply = delete(
        &t.fleet,
        &t.fleet.admin,
        &format!("/admin/users/{}", member.id),
    )
    .await;
    assert_status(&reply, 204);
    assert_problem(&t.get(&key.key, "/servers").await, 401, "unauthenticated");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admins_key_acts_as_an_admin_only_when_made_to_and_while_they_are_one(pool: PgPool) {
    let t = setup(&pool).await;
    let boss = user(&t.fleet.pool, "boss", true).await;
    let plain = make_key(&t.fleet, &boss, &key_body(&["console.read"])).await;
    let mut body = key_body(&["console.read"]);
    body["admin"] = json!(true);
    let admin = make_key(&t.fleet, &boss, &body).await;

    // Without it the key reaches only what the person owns or is a member of.
    assert_problem(&t.get(&plain.key, &t.path("")).await, 404, "not_found");
    assert_problem(&t.get(&plain.key, "/admin/nodes").await, 404, "not_found");
    let listed = assert_status(&t.get(&plain.key, "/servers").await, 200).json();
    assert_eq!(ids(&listed), Vec::<Uuid>::new());
    t.fleet.share(t.server, &boss, &["console.read"]).await;
    assert_status(&t.get(&plain.key, &t.path("")).await, 200);
    execute(
        &t.fleet.pool,
        "DELETE FROM server_members WHERE user_id = $1",
        boss.id,
    )
    .await;

    assert_status(&t.get(&admin.key, &t.path("")).await, 200);
    assert_status(&t.get(&admin.key, "/admin/nodes").await, 200);

    let path = format!("/admin/users/{}", boss.id);
    let body = json!({ "is_admin": false });
    assert_status(&patch(&t.fleet, &t.fleet.admin, &path, &body).await, 200);

    assert_problem(&t.get(&admin.key, &t.path("")).await, 404, "not_found");
    assert_problem(&t.get(&admin.key, "/admin/nodes").await, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_key_is_a_plain_one_while_its_owner_lacks_the_two_factor_they_need(pool: PgPool) {
    let t = setup(&pool).await;
    let boss = user(&t.fleet.pool, "boss", true).await;
    let mut body = key_body(&["console.read"]);
    body["admin"] = json!(true);
    let key = make_key(&t.fleet, &boss, &body).await;
    assert_status(&t.get(&key.key, "/admin/nodes").await, 200);

    require(&t.fleet, "admins").await;

    assert_problem(&t.get(&key.key, "/admin/nodes").await, 404, "not_found");
    assert_problem(&t.get(&key.key, &t.path("")).await, 404, "not_found");
    let listed = assert_status(&t.get(&key.key, "/servers").await, 200).json();
    assert_eq!(ids(&listed), Vec::<Uuid>::new());
    enable_two_factor(&t.fleet, &boss).await;
    assert_status(&t.get(&key.key, "/admin/nodes").await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ending_ones_own_other_sessions_keeps_ones_keys(pool: PgPool) {
    let t = setup(&pool).await;
    let key = t.key(&["console.read"]).await;

    let reply = delete(&t.fleet, &t.owner, "/account/sessions").await;

    assert_status(&reply, 204);
    assert_status(&t.get(&key.key, "/servers").await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_an_admin_can_make_an_admin_key(pool: PgPool) {
    let t = setup(&pool).await;
    let mut body = key_body(&["console.read"]);
    body["admin"] = json!(true);

    let reply = t.fleet.post(&t.owner, "/account/api-keys", &body).await;

    assert_invalid_fields(&reply, &["admin"]);
    assert_eq!(t.fleet.count("api_keys").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_is_good_from_its_addresses_only(pool: PgPool) {
    let t = setup(&pool).await;
    let mut body = key_body(&["console.read"]);
    body["allowed_ips"] = json!(["198.51.100.20", "203.0.113.64/26", "2001:db8:7::/48"]);
    let key = make_key(&t.fleet, &t.owner, &body).await;
    let from = async |key: &str, peer: &str| {
        t.fleet
            .panel
            .send(keyed(Method::GET, "/servers", key).from(peer))
            .await
    };

    for peer in [
        "198.51.100.20",
        "::ffff:198.51.100.20",
        "203.0.113.64",
        "203.0.113.127",
        "2001:db8:7:ffff::1",
    ] {
        assert_eq!(from(&key.key, peer).await.status, 200, "from {peer}");
    }
    let unknown = from(&no_key(), "198.51.100.21").await;
    for peer in [
        "198.51.100.21",
        "203.0.113.63",
        "203.0.113.128",
        "2001:db8:8::1",
    ] {
        let reply = from(&key.key, peer).await;
        assert_problem(&reply, 401, "unauthenticated");
        assert_eq!(reply.body, unknown.body, "from {peer}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_keys_address_is_the_client_behind_a_trusted_proxy(pool: PgPool) {
    let t = setup(&pool).await;
    let mut body = key_body(&["console.read"]);
    body["allowed_ips"] = json!(["203.0.113.5"]);
    let key = make_key(&t.fleet, &t.owner, &body).await;
    let panel = Panel::with(&t.fleet.pool, config(ORIGIN, &["10.0.0.0/8"]));
    let send = async |peer: &str, forwarded: &str| {
        let call = keyed(Method::GET, "/servers", &key.key)
            .from(peer)
            .header("x-forwarded-for", forwarded);
        panel.send(call).await.status.as_u16()
    };

    assert_eq!(send("10.0.0.1", "203.0.113.5").await, 200);
    assert_eq!(send("10.0.0.1", "203.0.113.6").await, 401);
    assert_eq!(send("10.0.0.1", "203.0.113.5, 203.0.113.6").await, 401);
    // Anyone can write that header; only the proxy is believed.
    assert_eq!(send("198.51.100.99", "203.0.113.5").await, 401);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_keys_addresses_are_checked_and_at_most_twenty(pool: PgPool) {
    let t = setup(&pool).await;
    let addresses = |count: u8| {
        (1..=count)
            .map(|n| format!("203.0.113.{n}"))
            .collect::<Vec<_>>()
    };
    let make = async |allowed: Value| {
        let mut body = key_body(&["console.read"]);
        body["allowed_ips"] = allowed;
        t.fleet.post(&t.owner, "/account/api-keys", &body).await
    };

    for bad in [
        json!(["example.test"]),
        json!(["203.0.113.0/33"]),
        json!(["203.0.113.1", ""]),
        json!(addresses(21)),
    ] {
        let reply = make(bad.clone()).await;
        assert_problem(&reply, 422, "validation_failed");
        let field = reply.json()["errors"][0]["field"].clone();
        assert!(
            field.as_str().is_some_and(|f| f.starts_with("allowed_ips")),
            "{bad}: {reply:?}"
        );
    }
    assert_status(&make(json!(addresses(20))).await, 201);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_ends_when_it_expires_and_no_later_than_a_year(pool: PgPool) {
    let t = setup(&pool).await;
    let make = async |expires_at: String| {
        let mut body = key_body(&["console.read"]);
        body["expires_at"] = json!(expires_at);
        t.fleet.post(&t.owner, "/account/api-keys", &body).await
    };

    for bad in [at(-60), at(367 * DAY)] {
        assert_invalid_fields(&make(bad).await, &["expires_at"]);
    }
    assert_status(&make(at(364 * DAY)).await, 201);
    let reply = make(at(3600)).await;
    let reply = assert_status(&reply, 201).json();
    let key = reply["key"].as_str().expect("a key").to_owned();
    assert_status(&t.get(&key, "/servers").await, 200);

    expire(&t.fleet, uuid(&reply["api_key"]["id"])).await;

    assert_problem(&t.get(&key, "/servers").await, 401, "unauthenticated");
}

/// Puts a key's expiry in the past. Sleeping up to it would depend on the wall clock, which may
/// be set back while the test waits.
async fn expire(fleet: &Fleet, key: Uuid) {
    execute(
        &fleet.pool,
        "UPDATE api_keys SET expires_at = now() - interval '1 hour' WHERE id = $1",
        key,
    )
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_needs_the_password_and_a_name(pool: PgPool) {
    let t = setup(&pool).await;
    let make = async |field: &str, value: Value| {
        let mut body = key_body(&["console.read"]);
        body[field] = value;
        t.fleet.post(&t.owner, "/account/api-keys", &body).await
    };

    assert_invalid_fields(&make("password", json!(WRONG)).await, &["password"]);
    for name in [String::new(), "n".repeat(65)] {
        assert_invalid_fields(&make("name", json!(name)).await, &["name"]);
    }
    let unknown = make("permissions", json!(["files.everything"])).await;
    assert!(
        matches!(unknown.status.as_u16(), 400 | 422),
        "an unknown permission: {unknown:?}"
    );
    assert_eq!(t.fleet.count("api_keys").await, 0);
    assert_status(&make("name", json!("n".repeat(64))).await, 201);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_person_has_at_most_25_keys_also_when_making_them_at_once(pool: PgPool) {
    let t = setup(&pool).await;
    for _ in 0..22 {
        t.key(&["console.read"]).await;
    }

    let mut attempts = JoinSet::new();
    for _ in 0..8 {
        let panel = t.fleet.panel.clone();
        let call = page(Method::POST, "/account/api-keys", Some(&t.owner))
            .json(&key_body(&["console.read"]));
        attempts.spawn(async move { panel.send(call).await });
    }
    let replies = attempts.join_all().await;

    let made = replies.iter().filter(|reply| reply.status == 201).count();
    assert_eq!(made, 3, "{replies:?}");
    for reply in replies.iter().filter(|reply| reply.status != 201) {
        assert_problem(reply, 409, "conflict");
    }
    assert_eq!(t.fleet.count("api_keys").await, 25);

    let listed = t.fleet.get(&t.owner, "/account/api-keys").await.json();
    let first = listed.as_array().expect("a list")[0]["id"].clone();
    let path = format!("/account/api-keys/{}", uuid(&first));
    assert_status(&delete(&t.fleet, &t.owner, &path).await, 204);
    t.key(&["console.read"]).await;
    // Someone else's keys are counted apart.
    make_key(&t.fleet, &t.fleet.admin, &key_body(&["console.read"])).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn no_key_is_made_for_a_session_ended_while_the_request_is_under_way(pool: PgPool) {
    let t = setup(&pool).await;
    // The request is let in and its password checked, then it has to wait for the account.
    let mut held = t.fleet.pool.begin().await.expect("a transaction");
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
        .bind(t.owner.id)
        .execute(&mut *held)
        .await
        .expect("hold the account");
    let panel = t.fleet.panel.clone();
    let call =
        page(Method::POST, "/account/api-keys", Some(&t.owner)).json(&key_body(&["console.read"]));
    let request = tokio::spawn(async move { panel.send(call).await });
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock' \
             AND query LIKE '%FOR NO KEY UPDATE%'",
        )
        .fetch_one(&t.fleet.pool)
        .await
        .expect("look for a waiting statement");
        if waiting > 0 {
            break;
        }
        assert!(Instant::now() < deadline, "the request never waited");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(t.owner.id)
        .execute(&mut *held)
        .await
        .expect("end the session");
    held.commit().await.expect("let the request go on");

    let reply = request.await.expect("the request");
    assert_problem(&reply, 401, "unauthenticated");
    assert_eq!(t.fleet.count("api_keys").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_revoked_key_is_no_key_and_only_its_owner_revokes_it(pool: PgPool) {
    let t = setup(&pool).await;
    let key = t.key(&["console.read"]).await;
    let path = format!("/account/api-keys/{}", key.id);
    let stranger = t.fleet.user("stranger").await;

    for other in [&stranger, &t.fleet.admin] {
        let reply = delete(&t.fleet, other, &path).await;
        assert_problem(&reply, 404, "not_found");
        let listed = t.fleet.get(other, "/account/api-keys").await;
        assert_eq!(listed.json(), json!([]));
    }
    assert_status(&t.get(&key.key, "/servers").await, 200);

    t.revoke(&t.owner, &key).await;

    assert_problem(&t.get(&key.key, "/servers").await, 401, "unauthenticated");
    let again = delete(&t.fleet, &t.owner, &path).await;
    assert_problem(&again, 404, "not_found");
    let listed = t.fleet.get(&t.owner, "/account/api-keys").await;
    assert_eq!(listed.json(), json!([]));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_list_shows_what_each_key_may_do_and_when_it_was_used(pool: PgPool) {
    let t = setup(&pool).await;
    let mut body = key_body(&["console.read", "power.restart"]);
    body["name"] = json!("backup script");
    body["server_ids"] = json!([t.server]);
    body["allowed_ips"] = json!(["198.51.100.0/24"]);
    let key = make_key(&t.fleet, &t.owner, &body).await;
    let entry = async || {
        let listed = t.fleet.get(&t.owner, "/account/api-keys").await.json();
        listed.as_array().expect("a list")[0].clone()
    };

    let unused = entry().await;
    assert_eq!(uuid(&unused["id"]), key.id);
    assert_eq!(unused["name"], "backup script");
    assert_eq!(
        sorted_texts(&unused["permissions"]),
        ["console.read", "power.restart"]
    );
    assert_eq!(unused["server_ids"], json!([t.server]));
    assert_eq!(unused["admin"], false);
    assert_eq!(unused["allowed_ips"], json!(["198.51.100.0/24"]));
    assert_eq!(unused["expires_at"], Value::Null);
    assert_eq!(unused["last_used_at"], Value::Null);

    assert_status(&t.get(&key.key, "/servers").await, 200);

    let used = entry().await;
    let when = timestamp(&used["last_used_at"]);
    assert!(close(when, OffsetDateTime::now_utc(), 60), "{used}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn keys_made_before_two_factor_was_required_go_on(pool: PgPool) {
    let t = setup(&pool).await;
    require(&t.fleet, "nobody").await;
    let key = t.key(&["console.read"]).await;

    require(&t.fleet, "everyone").await;
    let signed_in = t
        .fleet
        .panel
        .send(sign_in("owner", PASSWORD, None, HOME))
        .await;
    assert_eq!(signed_in.json()["two_factor_setup_required"], true);

    assert_status(&t.get(&key.key, "/servers").await, 200);
}

/// The key's console, closed by `take` within five seconds and deaf after it.
async fn closes(t: &Setup, web: &Web, key: &str, take: impl AsyncFnOnce()) {
    let bearer = format!("Bearer {key}");
    let mut socket = web
        .open_with(t.server, &[("authorization", &bearer)])
        .await
        .expect("a socket");
    socket.of_type("state").await;

    take().await;
    let taken = Instant::now();
    socket.command("too late").await;

    assert_eq!(socket.closed().await, Some(1008));
    assert!(taken.elapsed() < NOTICED_WITHIN, "{:?}", taken.elapsed());
    crate::servers::settle().await;
    assert!(
        !t.node.kinds(t.server).contains(&"input"),
        "a command sent after access was gone reached the server"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn revoking_a_key_closes_its_console(pool: PgPool) {
    let t = setup(&pool).await;
    let web = socket::listen(&t.fleet).await;
    let key = t.key(&["console.read", "console.write"]).await;

    closes(&t, &web, &key.key, async || {
        t.revoke(&t.owner, &key).await;
    })
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_owner_who_stops_being_an_admin_loses_their_keys_console(pool: PgPool) {
    let t = setup(&pool).await;
    let web = socket::listen(&t.fleet).await;
    let boss = user(&t.fleet.pool, "boss", true).await;
    let mut body = key_body(&["console.read", "console.write"]);
    body["admin"] = json!(true);
    let key = make_key(&t.fleet, &boss, &body).await;

    closes(&t, &web, &key.key, async || {
        let path = format!("/admin/users/{}", boss.id);
        let body = json!({ "is_admin": false });
        assert_status(&patch(&t.fleet, &t.fleet.admin, &path, &body).await, 200);
    })
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_keys_console_closes_once_its_owner_needs_two_factor(pool: PgPool) {
    let t = setup(&pool).await;
    let web = socket::listen(&t.fleet).await;
    let boss = user(&t.fleet.pool, "boss", true).await;
    let mut body = key_body(&["console.read", "console.write"]);
    body["admin"] = json!(true);
    let key = make_key(&t.fleet, &boss, &body).await;

    closes(&t, &web, &key.key, async || {
        require(&t.fleet, "admins").await;
    })
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_key_that_expires_loses_its_console(pool: PgPool) {
    let t = setup(&pool).await;
    let web = socket::listen(&t.fleet).await;
    let mut body = key_body(&["console.read", "console.write"]);
    body["expires_at"] = json!(at(3600));
    let key = make_key(&t.fleet, &t.owner, &body).await;

    closes(&t, &web, &key.key, async || {
        expire(&t.fleet, key.id).await;
    })
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn revoking_a_key_breaks_off_its_download(pool: PgPool) {
    let world = World::new(&pool).await;
    let key = make_key(&world.fleet, &world.owner, &key_body(&["files.read"])).await;
    world.node.put("a", vec![7; 1_000_000]);
    world
        .node
        .script(|script| script.down = Down::StallAfter(400_000));
    let call =
        Call::get(&world.content("/a")).header("authorization", &format!("Bearer {}", key.key));
    let response = timeout(SOON, world.fleet.panel.open(call))
        .await
        .expect("an answer");
    assert_eq!(response.status(), 200);
    let mut body = response.into_body();
    let first = timeout(SOON, body.frame()).await.expect("some of the file");
    assert!(first.is_some_and(|frame| frame.is_ok()));

    let path = format!("/account/api-keys/{}", key.id);
    assert_status(&delete(&world.fleet, &world.owner, &path).await, 204);
    let revoked = Instant::now();

    loop {
        let next = tokio::time::timeout_at(revoked + NOTICED_WITHIN, body.frame())
            .await
            .expect("the download was left open");
        match next {
            Some(Ok(_)) => {}
            Some(Err(_)) => break,
            None => panic!("the download ended as if it were complete"),
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn revoking_a_key_ends_its_upload(pool: PgPool) {
    let world = World::new(&pool).await;
    let key = make_key(&world.fleet, &world.owner, &key_body(&["files.write"])).await;
    world.node.put("a", "old");
    let body = Body::from_stream(
        stream::iter([Ok::<_, std::io::Error>(vec![7; 1024 * 1024])]).chain(stream::pending()),
    );
    let call = world
        .upload("/a")
        .without("cookie")
        .without("origin")
        .header("authorization", &format!("Bearer {}", key.key))
        .stream(body);
    let panel = world.fleet.panel.clone();
    let upload = tokio::spawn(async move { panel.send(call).await });
    world
        .node
        .until("the transfer", |seen| {
            (!seen.transfers.is_empty()).then_some(())
        })
        .await;

    let path = format!("/account/api-keys/{}", key.id);
    assert_status(&delete(&world.fleet, &world.owner, &path).await, 204);

    let reply = timeout(NOTICED_WITHIN, upload)
        .await
        .expect("the upload was left open")
        .expect("the request");
    assert!(!reply.status.is_success(), "{reply:?}");
    let seen = world.node.uploaded().await;
    assert_ne!(
        seen.end,
        Some(kurogane_proto::v1::FileOutcome::Ok.into()),
        "called complete"
    );
    assert_eq!(world.node.file("a").expect("a").data, b"old");
}
