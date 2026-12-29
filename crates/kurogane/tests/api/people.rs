//! What the milestone 5 tests share: requests by session or API key, an authenticator app of the
//! tests' own, and what a person does to get a key or two-factor sign-in.

use axum::http::Method;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{fleet::*, support::*};

/// A request under `/api/v1` with an API key and nothing else: no cookie, no `Origin`.
pub fn keyed(method: Method, path: &str, key: &str) -> Call {
    Call::new(method, &format!("/api/v1{path}")).header("authorization", &format!("Bearer {key}"))
}

/// A request under `/api/v1` as the panel's page sends it, signed in or not.
pub fn page(method: Method, path: &str, user: Option<&User>) -> Call {
    let mut call = Call::new(method, &format!("/api/v1{path}")).origin(ORIGIN);
    if let Some(user) = user {
        call = call.session(&user.token);
    }
    call
}

pub async fn delete(fleet: &Fleet, user: &User, path: &str) -> Reply {
    fleet.request(Method::DELETE, path, Some(user), None).await
}

pub async fn patch(fleet: &Fleet, user: &User, path: &str, body: &Value) -> Reply {
    fleet
        .request(Method::PATCH, path, Some(user), Some(body))
        .await
}

pub async fn put(fleet: &Fleet, user: &User, path: &str, body: &Value) -> Reply {
    fleet
        .request(Method::PUT, path, Some(user), Some(body))
        .await
}

pub fn assert_status(reply: &Reply, status: u16) -> &Reply {
    assert_eq!(reply.status.as_u16(), status, "{reply:?}");
    reply
}

/// The body of an `POST /account/api-keys` that is valid as it stands.
pub fn key_body(permissions: &[&str]) -> Value {
    json!({
        "password": PASSWORD,
        "name": "ci",
        "permissions": permissions,
        "server_ids": null,
        "admin": false,
        "allowed_ips": [],
        "expires_at": null,
    })
}

#[derive(Debug)]
pub struct Key {
    pub id: Uuid,
    pub key: String,
}

/// Makes a key the way its owner would.
pub async fn make_key(fleet: &Fleet, owner: &User, body: &Value) -> Key {
    let reply = fleet.post(owner, "/account/api-keys", body).await;
    assert_eq!(reply.status, 201, "make a key from {body}: {reply:?}");
    let reply = reply.json();
    Key {
        id: uuid(&reply["api_key"]["id"]),
        key: reply["key"].as_str().expect("the key").to_owned(),
    }
}

/// Changes who must use two-factor, as an admin does on the settings page.
pub async fn require(fleet: &Fleet, rule: &str) {
    let body = json!({ "require_two_factor": rule, "invite_days": 3 });
    let reply = put(fleet, &fleet.admin, "/admin/sign-in-rules", &body).await;
    assert_eq!(reply.status, 200, "require {rule}: {reply:?}");
}

/// A sign-in from `peer`, with a two-factor code if there is one.
pub fn sign_in(login: &str, password: &str, code: Option<&str>, peer: &str) -> Call {
    let mut body = json!({ "login": login, "password": password });
    if let Some(code) = code {
        body["code"] = json!(code);
    }
    Call::new(Method::POST, "/api/v1/auth/login")
        .origin(ORIGIN)
        .json(&body)
        .from(peer)
}

/// SHA-1, for the authenticator app below. Checked against the RFC 6238 vectors in
/// `two_factor.rs`, and written here so that the tests do not share the panel's code.
fn sha1(message: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    let mut data = message.to_vec();
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&(message.len() as u64 * 8).to_be_bytes());
    for block in data.as_chunks::<64>().0 {
        let mut w = [0_u32; 80];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (i, word) in w.into_iter().enumerate() {
            let (f, k) = match i {
                0..20 => ((b & c) | (!b & d), 0x5a82_7999),
                20..40 => (b ^ c ^ d, 0x6ed9_eba1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        for (word, add) in state.iter_mut().zip([a, b, c, d, e]) {
            *word = word.wrapping_add(add);
        }
    }
    let mut digest = [0; 20];
    for (bytes, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *bytes = word.to_be_bytes();
    }
    digest
}

fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; 20] {
    let mut block = [0; 64];
    if key.len() > 64 {
        block[..20].copy_from_slice(&sha1(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner: Vec<u8> = block.iter().map(|byte| byte ^ 0x36).collect();
    inner.extend_from_slice(message);
    let mut outer: Vec<u8> = block.iter().map(|byte| byte ^ 0x5c).collect();
    outer.extend_from_slice(&sha1(&inner));
    sha1(&outer)
}

/// The six digits an authenticator app shows during the 30 second step `step`.
pub fn totp(secret: &[u8], step: i64) -> String {
    let mac = hmac_sha1(secret, &step.to_be_bytes());
    let at = usize::from(mac[19] & 0x0f);
    let value = u32::from_be_bytes(mac[at..at + 4].try_into().expect("four bytes")) & 0x7fff_ffff;
    format!("{:06}", value % 1_000_000)
}

pub fn base32(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    let (mut bits, mut count) = (0_u32, 0);
    for c in text.chars().filter(|c| *c != '=') {
        let value = match c.to_ascii_uppercase() {
            c @ 'A'..='Z' => u32::from(c) - u32::from('A'),
            c @ '2'..='7' => u32::from(c) - u32::from('2') + 26,
            _ => panic!("not base32: {text}"),
        };
        bits = (bits << 5) | value;
        count += 5;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    bytes
}

/// The current step, once it is well inside it, so that the codes a test makes keep their place in
/// the window while it sends them, also if the wall clock is set back or forward a few seconds.
pub async fn steady_step() -> i64 {
    loop {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        if (6..20).contains(&(now % 30)) {
            return now / 30;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// A code that is not one of the three the panel would take now.
pub fn wrong_code(secret: &[u8]) -> String {
    let step = OffsetDateTime::now_utc().unix_timestamp() / 30;
    let near: Vec<String> = (step - 2..=step + 3).map(|s| totp(secret, s)).collect();
    (0..)
        .map(|n| format!("{n:06}"))
        .find(|code| !near.contains(code))
        .expect("a wrong code")
}

pub struct TwoFactor {
    pub secret: Vec<u8>,
    pub recovery: Vec<String>,
}

pub async fn begin_two_factor(fleet: &Fleet, user: &User) -> Value {
    let body = json!({ "password": PASSWORD });
    let reply = fleet.post(user, "/account/two-factor/setup", &body).await;
    assert_eq!(reply.status, 200, "set up two-factor: {reply:?}");
    reply.json()
}

/// Turns two-factor on with the code of the step before this one, so that the codes of this step
/// and the next are still unused.
pub async fn enable_two_factor(fleet: &Fleet, user: &User) -> TwoFactor {
    let setup = begin_two_factor(fleet, user).await;
    let secret = base32(setup["secret"].as_str().expect("a secret"));
    let step = steady_step().await;
    let body = json!({ "code": totp(&secret, step - 1) });
    let reply = fleet.post(user, "/account/two-factor/enable", &body).await;
    assert_eq!(reply.status, 200, "turn two-factor on: {reply:?}");
    let recovery = reply.json()["codes"]
        .as_array()
        .expect("recovery codes")
        .iter()
        .map(|code| code.as_str().expect("a code").to_owned())
        .collect();
    TwoFactor { secret, recovery }
}

/// Every row of a table as JSON text, to search for what must not be stored.
pub async fn dump(pool: &PgPool, table: &'static str) -> String {
    let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT to_jsonb(t)::text FROM {table} t"
    )))
    .fetch_all(pool)
    .await
    .expect("read a table");
    rows.join("\n")
}

/// The whole database as text: every table the panel has.
pub async fn dump_all(pool: &PgPool) -> String {
    let tables: Vec<String> =
        sqlx::query_scalar("SELECT tablename::text FROM pg_tables WHERE schemaname = 'public'")
            .fetch_all(pool)
            .await
            .expect("tables");
    let mut all = String::new();
    for table in tables {
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT to_jsonb(t)::text FROM \"{table}\" t"
        )))
        .fetch_all(pool)
        .await
        .expect("read a table");
        all.push_str(&rows.join("\n"));
        all.push('\n');
    }
    all
}

/// The audit log as the database holds it, oldest first.
pub async fn audit_rows(pool: &PgPool) -> Vec<Value> {
    let rows: Vec<String> =
        sqlx::query_scalar("SELECT to_jsonb(a)::text FROM audit_log a ORDER BY a.id")
            .fetch_all(pool)
            .await
            .expect("read the audit log");
    rows.iter()
        .map(|row| serde_json::from_str(row).expect("JSON"))
        .collect()
}

/// The entries with this action.
pub async fn audited(pool: &PgPool, action: &str) -> Vec<Value> {
    audit_rows(pool)
        .await
        .into_iter()
        .filter(|row| row["action"] == action)
        .collect()
}

pub async fn execute(pool: &PgPool, sql: &'static str, id: Uuid) {
    sqlx::query(sql)
        .bind(id)
        .execute(pool)
        .await
        .expect("change the database");
}
