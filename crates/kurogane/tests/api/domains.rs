//! Friendly addresses, from `docs/api/domains.md`, against a fake Cloudflare on localhost that
//! keeps records in memory.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::State as Shared,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use kurogane_db::PgPool;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};
use tracing_subscriber::fmt::MakeWriter;
use uuid::Uuid;

use crate::{filenode::*, fleet::*, moves::Two, people::*, support::*};

/// A token as Cloudflare makes them, which must show up nowhere.
pub const TOKEN: &str = "Test-Token_NeverToBeShownAnywhere-9zQ4";
const ZONE: &str = "zone-a";
/// The address of every node the tests make.
const NODE_IP: &str = "203.0.113.10";

#[derive(Default)]
struct Account {
    records: Vec<Value>,
    made: u32,
    /// Every request that would change something, as `(method, record ID)`.
    writes: Vec<(String, String)>,
    requests: usize,
    authorizations: BTreeSet<String>,
    down: bool,
    /// A record is made, and the answer is an error.
    loses_answers: bool,
    refuses_srv: bool,
    /// The token may also read the settings of a domain.
    powerful: bool,
    /// This many requests are told to wait a second.
    busy: u32,
}

#[derive(Clone)]
pub struct FakeCloudflare {
    port: u16,
    account: Arc<Mutex<Account>>,
}

fn answer(result: Value) -> Response {
    Json(json!({
        "success": true, "errors": [], "result": result, "result_info": { "total_pages": 1 }
    }))
    .into_response()
}

fn refusal(status: StatusCode, code: u32) -> Response {
    let body = json!({ "success": false, "errors": [{ "code": code, "message": "no" }] });
    (status, Json(body)).into_response()
}

async fn cloudflare(
    Shared(account): Shared<Arc<Mutex<Account>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut account = account.lock().expect("account");
    account.requests += 1;
    let authorization = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    account.authorizations.insert(authorization.to_owned());
    if account.down {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    if account.busy > 0 {
        account.busy -= 1;
        return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "1")]).into_response();
    }
    let path = uri.path().strip_prefix("/client/v4/").unwrap_or_default();
    let parts: Vec<&str> = path.split('/').collect();
    let query: BTreeMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    match (method.as_str(), parts.as_slice()) {
        ("GET", ["user", "tokens", "verify"]) => answer(json!({ "status": "active" })),
        ("GET", ["zones"]) => answer(json!([{ "id": ZONE, "name": "example.com" }])),
        ("GET", ["zones", _, "settings"]) if account.powerful => answer(json!([])),
        ("GET", ["zones", _, "settings"] | ["user", "tokens"]) => {
            refusal(StatusCode::FORBIDDEN, 10000)
        }
        ("GET", ["zones", _, "dns_records"]) => {
            let fits = |record: &&Value| {
                let is = |filter: &str, field: &str| {
                    query.get(filter).is_none_or(|wanted| {
                        record[field]
                            .as_str()
                            .is_some_and(|value| value.eq_ignore_ascii_case(wanted))
                    })
                };
                is("name.exact", "name") && is("comment.exact", "comment")
            };
            answer(account.records.iter().filter(fits).cloned().collect())
        }
        ("POST", ["zones", _, "dns_records"]) => {
            if account.refuses_srv && body["type"] == "SRV" {
                return refusal(StatusCode::BAD_REQUEST, 81058);
            }
            account.made += 1;
            let id = format!("record-{}", account.made);
            let mut record = body;
            record["id"] = json!(id);
            account.records.push(record.clone());
            account.writes.push(("POST".into(), id));
            if account.loses_answers {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            answer(record)
        }
        (method, ["zones", _, "dns_records", id]) => {
            let found = account
                .records
                .iter()
                .position(|record| record["id"] == *id);
            if method != "GET" {
                account.writes.push((method.to_owned(), (*id).to_owned()));
            }
            let Some(index) = found else {
                return refusal(StatusCode::NOT_FOUND, 81044);
            };
            match method {
                "PATCH" => {
                    for (key, value) in body.as_object().into_iter().flatten() {
                        account.records[index][key] = value.clone();
                    }
                }
                "DELETE" => {
                    account.records.remove(index);
                    return answer(json!({ "id": id }));
                }
                _ => {}
            }
            answer(account.records[index].clone())
        }
        _ => refusal(StatusCode::NOT_FOUND, 7003),
    }
}

impl FakeCloudflare {
    pub async fn start() -> Self {
        let account = Arc::<Mutex<Account>>::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let router = Router::new()
            .fallback(cloudflare)
            .with_state(account.clone());
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self { port, account }
    }

    /// Has the panel ask this in the place of Cloudflare, and keep records from now on.
    pub fn serve(&self, fleet: &mut Fleet) {
        let state = fleet.state.clone().with_cloudflare_on_localhost(self.port);
        kurogane::domains::start(&state);
        fleet.state = state.clone();
        fleet.panel = Panel::from_state(state);
    }

    fn account(&self) -> MutexGuard<'_, Account> {
        self.account.lock().expect("account")
    }

    fn records(&self) -> Vec<Value> {
        self.account().records.clone()
    }

    /// `(type, name, content or SRV target, port)` of every record.
    fn shown(&self) -> Vec<(String, String, String, Option<i64>)> {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let mut all: Vec<_> = self
            .records()
            .iter()
            .map(|record| {
                let srv = record["type"] == "SRV";
                let content = if srv {
                    &record["data"]["target"]
                } else {
                    &record["content"]
                };
                (
                    text(&record["type"]),
                    text(&record["name"]),
                    text(content),
                    record["data"]["port"].as_i64(),
                )
            })
            .collect();
        all.sort();
        all
    }

    async fn until_shown(&self, wanted: &[(&str, &str, &str, Option<i64>)]) {
        let wanted: Vec<_> = wanted
            .iter()
            .map(|(kind, name, content, port)| {
                let owned = |text: &&str| (*text).to_owned();
                (owned(kind), owned(name), owned(content), *port)
            })
            .collect();
        let deadline = Instant::now() + SOON;
        while self.shown() != wanted {
            assert!(
                Instant::now() < deadline,
                "records are {:?}, not {wanted:?}",
                self.shown()
            );
            sleep(Duration::from_millis(20)).await;
        }
    }

    /// A record that the panel did not make.
    fn add(&self, id: &str, kind: &str, name: &str, comment: &str) -> Value {
        let record = json!({
            "id": id, "type": kind, "name": name, "content": "192.0.2.1", "comment": comment
        });
        self.account().records.push(record.clone());
        record
    }
}

async fn made(fleet: &Fleet, user: &User, path: &str, body: &Value) -> Uuid {
    let reply = fleet.post(user, path, body).await;
    uuid(&assert_status(&reply, 201).json()["id"])
}

/// A token of the panel's own, or of the person whose list this is.
pub async fn token(fleet: &Fleet, user: &User, list: &str) -> Uuid {
    made(fleet, user, list, &json!({ "name": "dns", "token": TOKEN })).await
}

/// Shares `example.com` with a token of the panel.
async fn share(fleet: &Fleet, per_server: i16, reserved: &[&str]) -> Uuid {
    let credential = token(fleet, &fleet.admin, "/admin/dns-credentials").await;
    let body = json!({
        "credential_id": credential, "zone_id": ZONE,
        "per_server": per_server, "reserved": reserved
    });
    made(fleet, &fleet.admin, "/admin/domains", &body).await
}

struct Dns {
    world: World,
    cf: FakeCloudflare,
}

impl Dns {
    async fn new(pool: &PgPool) -> Self {
        let mut world = World::new(pool).await;
        let cf = FakeCloudflare::start().await;
        cf.serve(&mut world.fleet);
        Self { world, cf }
    }

    fn path(&self) -> String {
        format!("/servers/{}/domains", self.world.server)
    }

    async fn add(&self, user: &User, body: &Value) -> Reply {
        self.world.fleet.post(user, &self.path(), body).await
    }

    async fn named(&self, shared: Uuid, name: &str, kind: &str) -> Value {
        let body = json!({ "domain_id": shared, "name": name, "kind": kind });
        assert_status(&self.add(&self.world.owner, &body).await, 201).json()
    }

    async fn items(&self) -> Vec<Value> {
        self.world.fleet.read(&self.path()).await["items"]
            .as_array()
            .expect("items")
            .clone()
    }

    async fn until_status(&self, status: &str) -> Value {
        let path = self.path();
        let body = self
            .world
            .fleet
            .until(&path, status, |body| body["items"][0]["status"] == status)
            .await;
        body["items"][0].clone()
    }

    /// Ends the pause before the next try.
    async fn now_due(&self) {
        sqlx::query("UPDATE server_domains SET next_try_at = now()")
            .execute(&self.world.fleet.pool)
            .await
            .expect("end the pause");
    }

    async fn node_address(&self, address: &str) {
        set_address(&self.world.fleet, self.world.node.id, address).await;
    }

    async fn nothing_is_stored(&self) {
        let fleet = &self.world.fleet;
        assert_eq!(fleet.count("server_domains").await, 0);
        assert_eq!(fleet.count("dns_records").await, 0);
    }
}

async fn set_address(fleet: &Fleet, node: Uuid, address: &str) {
    sqlx::query("UPDATE nodes SET public_address = $2 WHERE id = $1")
        .bind(node)
        .bind(address)
        .execute(&fleet.pool)
        .await
        .expect("set the address");
}

const PORT: Option<i64> = Some(FIRST_PORT as i64);
const HOST: &str = "smp.example.com";
const SRV: &str = "_minecraft._tcp.smp.example.com";

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_name_is_made_follows_the_server_and_is_removed(pool: PgPool) {
    let dns = Dns::new(&pool).await;
    let (fleet, owner) = (&dns.world.fleet, &dns.world.owner);
    let shared = share(fleet, 2, &[]).await;
    let other = dns.cf.add("theirs", "A", "other.example.com", "");

    let body = dns.named(shared, "SMP", "minecraft").await;
    assert_eq!(body["hostname"], HOST, "{body}");
    assert_eq!(body["address"], HOST, "{body}");
    assert_eq!(body["status"], "active", "{body}");
    assert_eq!(body["shared"], true, "{body}");
    assert_eq!(body["created_by"], "owner", "{body}");
    dns.cf
        .until_shown(&[
            ("A", "other.example.com", "192.0.2.1", None),
            ("A", HOST, NODE_IP, None),
            ("SRV", SRV, HOST, PORT),
        ])
        .await;
    for record in dns.cf.records().iter().filter(|r| r["id"] != "theirs") {
        assert_eq!(record["ttl"], 60, "{record}");
        assert!(
            record["comment"]
                .as_str()
                .expect("comment")
                .starts_with("kurogane:")
        );
        if record["type"] == "A" {
            assert_eq!(record["proxied"], false, "{record}");
        }
    }
    let listed = fleet.get(owner, &dns.path()).await.json();
    assert_eq!(listed["shared"][0]["used"], 1, "{listed}");
    assert_eq!(listed["shared"][0]["limit"], 2, "{listed}");

    // The primary port.
    let ports = format!("/servers/{}/ports", dns.world.server);
    let new = fleet.post(&fleet.admin, &ports, &json!({})).await;
    let new = assert_status(&new, 201).json();
    let one = format!("{ports}/{}", uuid(&new["id"]));
    assert_status(
        &patch(fleet, owner, &one, &json!({ "primary": true })).await,
        200,
    );
    let port = new["port"].as_i64();
    dns.cf
        .until_shown(&[
            ("A", "other.example.com", "192.0.2.1", None),
            ("A", HOST, NODE_IP, None),
            ("SRV", SRV, HOST, port),
        ])
        .await;

    // The node's address: a host name is a CNAME, which SRV may not lead to.
    dns.node_address("node.example.net").await;
    dns.cf
        .until_shown(&[
            ("A", "other.example.com", "192.0.2.1", None),
            ("CNAME", HOST, "node.example.net", None),
            ("SRV", SRV, "node.example.net", port),
        ])
        .await;
    dns.node_address("2001:db8::7").await;
    dns.cf
        .until_shown(&[
            ("A", "other.example.com", "192.0.2.1", None),
            ("AAAA", HOST, "2001:db8::7", None),
            ("SRV", SRV, HOST, port),
        ])
        .await;
    dns.until_status("active").await;

    let id = uuid(&body["id"]);
    let path = format!("{}/{id}", dns.path());
    assert_status(&delete(fleet, owner, &path).await, 204);
    assert!(dns.items().await.is_empty());
    dns.cf
        .until_shown(&[("A", "other.example.com", "192.0.2.1", None)])
        .await;
    assert_eq!(dns.cf.records(), [other]);
    assert!(dns.cf.account().writes.iter().all(|(_, id)| id != "theirs"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_nodes_new_address_moves_the_records_and_the_oldest_active_name_is_shown(pool: PgPool) {
    let dns = Dns::new(&pool).await;
    let fleet = &dns.world.fleet;
    let shared = share(fleet, 2, &[]).await;
    let server = format!("/servers/{}", dns.world.server);
    let shown = async || fleet.read(&server).await["domain"].clone();
    dns.named(shared, "smp", "minecraft").await;
    dns.until_status("active").await;
    assert_eq!(shown().await, HOST);
    dns.named(shared, "web", "address").await;
    let path = dns.path();
    fleet
        .until(&path, "both", |body| body["items"][1]["status"] == "active")
        .await;
    assert_eq!(shown().await, HOST);

    dns.cf.account().down = true;
    let node = format!("/admin/nodes/{}", dns.world.node.id);
    let body = json!({ "public_address": "198.51.100.77" });
    assert_status(&patch(fleet, &fleet.admin, &node, &body).await, 200);
    fleet
        .until(&path, "both to be behind", |body| {
            body["items"][0]["status"] == "updating" && body["items"][1]["status"] == "updating"
        })
        .await;
    // Neither works at the moment.
    assert_eq!(shown().await, Value::Null);
    sqlx::query("UPDATE server_domains SET status = 'active' WHERE hostname = 'web.example.com'")
        .execute(&fleet.pool)
        .await
        .expect("only the newer one");
    assert_eq!(shown().await, format!("web.example.com:{FIRST_PORT}"));

    dns.cf.account().down = false;
    dns.now_due().await;
    dns.cf
        .until_shown(&[
            ("A", HOST, "198.51.100.77", None),
            ("A", "web.example.com", "198.51.100.77", None),
            ("SRV", SRV, HOST, PORT),
        ])
        .await;
    dns.until_status("active").await;
    assert_eq!(shown().await, HOST);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn records_follow_a_server_to_another_node(pool: PgPool) {
    let mut two = Two::new(&pool).await;
    let cf = FakeCloudflare::start().await;
    cf.serve(&mut two.world.fleet);
    let fleet = &two.world.fleet;
    let shared = share(fleet, 1, &[]).await;
    let body = json!({ "domain_id": shared, "name": "smp", "kind": "minecraft" });
    let path = format!("/servers/{}/domains", two.world.server);
    assert_status(&fleet.post(&two.world.owner, &path, &body).await, 201);
    set_address(fleet, two.paris.id, "198.51.100.77").await;

    let job = two.begin(&two.world.node, &two.paris).await;
    two.packed(&two.world.node, job, b"archive").await;
    two.restored(&two.paris, job, b"archive").await;
    two.job(job, "succeeded").await;

    cf.until_shown(&[("A", HOST, "198.51.100.77", None), ("SRV", SRV, HOST, PORT)])
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_record_that_someone_changed_is_left_as_it_is(pool: PgPool) {
    let dns = Dns::new(&pool).await;
    let (fleet, owner) = (&dns.world.fleet, &dns.world.owner);
    let shared = share(fleet, 1, &[]).await;
    for (field, value) in [
        ("comment", "mine now"),
        ("name", "moved.example.com"),
        ("type", "TXT"),
    ] {
        dns.node_address(NODE_IP).await;
        let body = dns.named(shared, "smp", "minecraft").await;
        let theirs = {
            let mut account = dns.cf.account();
            let record = account
                .records
                .iter_mut()
                .find(|record| record["type"] == "A")
                .expect("the address record");
            record[field] = json!(value);
            let theirs = record.clone();
            account.writes.clear();
            theirs
        };

        // The panel would now change it, then remove it.
        dns.node_address("192.0.2.44").await;
        let shown = dns.until_status("failed").await;
        assert!(
            shown["problem"]
                .as_str()
                .expect("why")
                .contains("changed at Cloudflare"),
            "{field}: {shown}"
        );
        let path = format!("{}/{}", dns.path(), uuid(&body["id"]));
        assert_status(&delete(fleet, owner, &path).await, 204);
        let deadline = Instant::now() + SOON;
        while fleet.count("server_domains").await > 0 {
            assert!(Instant::now() < deadline, "{field}: the row stays");
            sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(dns.cf.records(), std::slice::from_ref(&theirs), "{field}");
        let writes = dns.cf.account().writes.clone();
        assert!(
            writes.iter().all(|(_, id)| theirs["id"] != *id),
            "{field}: {writes:?}"
        );
        dns.cf.account().records.clear();
    }

    // The same when it is noticed only on removal.
    dns.node_address(NODE_IP).await;
    let body = dns.named(shared, "smp", "address").await;
    dns.cf.account().records[0]["comment"] = json!("mine now");
    let theirs = dns.cf.records();
    let path = format!("{}/{}", dns.path(), uuid(&body["id"]));
    assert_status(&delete(fleet, owner, &path).await, 204);
    let deadline = Instant::now() + SOON;
    while fleet.count("server_domains").await > 0 {
        assert!(Instant::now() < deadline, "the row stays");
        sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(dns.cf.records(), theirs);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_clash_is_taken_and_leaves_nothing(pool: PgPool) {
    let dns = Dns::new(&pool).await;
    let (fleet, owner) = (&dns.world.fleet, &dns.world.owner);
    let shared = share(fleet, 9, &[]).await;
    for (kind, name) in [
        ("A", "a.example.com"),
        ("AAAA", "b.example.com"),
        ("CNAME", "c.example.com"),
        ("SRV", "_minecraft._tcp.d.example.com"),
    ] {
        dns.cf.add(&format!("theirs-{kind}"), kind, name, "");
    }
    let before = dns.cf.records();
    for name in ["a", "b", "c", "d"] {
        let body = json!({ "domain_id": shared, "name": name, "kind": "minecraft" });
        assert_problem(&dns.add(owner, &body).await, 409, "name_taken");
    }
    dns.nothing_is_stored().await;
    assert_eq!(dns.cf.records(), before);
    assert!(dns.cf.account().writes.is_empty());

    // What another server of the panel has is taken too.
    dns.named(shared, "smp", "address").await;
    let body = json!({ "domain_id": shared, "name": "SMP", "kind": "address" });
    assert_problem(&dns.add(owner, &body).await, 409, "name_taken");

    // One record of two that cannot be made takes the other with it.
    dns.cf.account().refuses_srv = true;
    let records = dns.cf.records();
    let body = json!({ "domain_id": shared, "name": "half", "kind": "minecraft" });
    assert_problem(&dns.add(owner, &body).await, 409, "name_taken");
    assert_eq!(dns.cf.records(), records);
    assert_eq!(fleet.count("server_domains").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_lost_answer_does_not_make_a_second_record(pool: PgPool) {
    let dns = Dns::new(&pool).await;
    let shared = share(&dns.world.fleet, 1, &[]).await;
    dns.cf.account().loses_answers = true;

    let body = dns.named(shared, "smp", "minecraft").await;
    assert_eq!(body["status"], "updating", "{body}");
    assert_eq!(dns.cf.records().len(), 1);

    dns.cf.account().loses_answers = false;
    dns.now_due().await;
    dns.until_status("active").await;
    dns.cf
        .until_shown(&[("A", HOST, NODE_IP, None), ("SRV", SRV, HOST, PORT)])
        .await;
    let posts = dns
        .cf
        .account()
        .writes
        .iter()
        .filter(|w| w.0 == "POST")
        .count();
    assert_eq!(posts, 2);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_limit_holds_for_two_requests_at_once(pool: PgPool) {
    let dns = Dns::new(&pool).await;
    let shared = share(&dns.world.fleet, 1, &[]).await;
    let body = |name: &str| json!({ "domain_id": shared, "name": name, "kind": "address" });
    let (one, two) = (body("one"), body("two"));
    let owner = &dns.world.owner;

    let (first, second) = tokio::join!(dns.add(owner, &one), dns.add(owner, &two));

    let (made, refused) = if first.status == 201 {
        (first, second)
    } else {
        (second, first)
    };
    assert_status(&made, 201);
    assert_problem(&refused, 409, "domain_limit");
    assert_eq!(dns.items().await.len(), 1);
    assert_eq!(dns.cf.records().len(), 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_shared_domain_keeps_its_names_and_its_target(pool: PgPool) {
    let dns = Dns::new(&pool).await;
    let (fleet, owner) = (&dns.world.fleet, &dns.world.owner);
    let shared = share(fleet, 5, &["shop", "a.b"]).await;
    for name in ["www", "mail", "panel", "a.mail", "shop", "x.shop", "c.a.b"] {
        for who in [owner, &fleet.admin] {
            let body = json!({ "domain_id": shared, "name": name, "kind": "address" });
            let reply = dns.add(who, &body).await;
            assert_eq!(reply.status, 422, "{name}: {reply:?}");
            assert_invalid_fields(&reply, &["name"]);
        }
    }
    for who in [owner, &fleet.admin] {
        for target in [NODE_IP, "evil.example.org"] {
            let body = json!({
                "domain_id": shared, "name": "smp", "kind": "address", "target": target
            });
            let reply = dns.add(who, &body).await;
            assert_eq!(reply.status, 422, "{target}: {reply:?}");
            assert_invalid_fields(&reply, &["target"]);
        }
    }
    for name in ["", "-a", "a..b", "a_b", "a b"] {
        let body = json!({ "domain_id": shared, "name": name, "kind": "address" });
        assert_invalid_fields(&dns.add(owner, &body).await, &["name"]);
    }
    dns.nothing_is_stored().await;
    assert!(dns.cf.account().writes.is_empty());

    // One that takes no new names keeps what it has up to date.
    let body = dns.named(shared, "b", "address").await;
    assert_eq!(
        body["address"],
        format!("b.example.com:{FIRST_PORT}"),
        "{body}"
    );
    let path = format!("/admin/domains/{shared}");
    let off = patch(fleet, &fleet.admin, &path, &json!({ "enabled": false })).await;
    assert_eq!(assert_status(&off, 200).json()["used"], 1);
    let new = json!({ "domain_id": shared, "name": "c", "kind": "address" });
    assert_problem(&dns.add(owner, &new).await, 409, "conflict");
    dns.node_address("192.0.2.44").await;
    dns.cf
        .until_shown(&[("A", "b.example.com", "192.0.2.44", None)])
        .await;
    assert_problem(&delete(fleet, &fleet.admin, &path).await, 409, "conflict");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_token_is_its_owners_alone(pool: PgPool) {
    let dns = Dns::new(&pool).await;
    let (fleet, owner, admin) = (&dns.world.fleet, &dns.world.owner, &dns.world.fleet.admin);
    let member = fleet.user("member").await;
    fleet
        .share(
            dns.world.server,
            &member,
            &["network.read", "network.write"],
        )
        .await;
    let own = token(fleet, owner, "/account/dns-credentials").await;
    let body = json!({
        "credential_id": own, "zone_id": ZONE, "name": "", "kind": "address",
        "target": "Elsewhere.Example.ORG."
    });
    for who in [admin, &member] {
        let reply = dns.add(who, &body).await;
        assert_eq!(reply.status, 422, "{reply:?}");
        assert_invalid_fields(&reply, &["credential_id"]);
        let listed = fleet.get(who, &dns.path()).await.json();
        assert_eq!(listed["own"], json!([]), "{listed}");
    }
    let one = format!("/account/dns-credentials/{own}");
    assert_problem(&delete(fleet, admin, &one).await, 404, "not_found");
    let zones = fleet.get(admin, &format!("{one}/zones")).await;
    assert_problem(&zones, 404, "not_found");
    let as_the_panels = format!("/admin/dns-credentials/{own}/test");
    let reply = fleet.post(admin, &as_the_panels, &json!({})).await;
    assert_problem(&reply, 404, "not_found");
    let shared = json!({ "credential_id": own, "zone_id": ZONE });
    let reply = fleet.post(admin, "/admin/domains", &shared).await;
    assert_invalid_fields(&reply, &["credential_id"]);
    dns.nothing_is_stored().await;

    // On an own domain the name may be the domain itself, and lead anywhere.
    let made = assert_status(&dns.add(owner, &body).await, 201).json();
    assert_eq!(made["hostname"], "example.com", "{made}");
    assert_eq!(made["target"], "elsewhere.example.org", "{made}");
    assert_eq!(made["shared"], false, "{made}");
    dns.cf
        .until_shown(&[("CNAME", "example.com", "elsewhere.example.org", None)])
        .await;
    // Its own target stays when the node's address changes.
    dns.node_address("192.0.2.44").await;
    assert_problem(&delete(fleet, owner, &one).await, 409, "conflict");

    // Whoever made it can remove it, also without the server.
    sqlx::query("UPDATE servers SET owner_id = $2 WHERE id = $1")
        .bind(dns.world.server)
        .bind(admin.id)
        .execute(&fleet.pool)
        .await
        .expect("another owner");
    let path = format!("{}/{}", dns.path(), uuid(&made["id"]));
    let stranger = fleet.user("stranger").await;
    assert_problem(&delete(fleet, &stranger, &path).await, 404, "not_found");
    assert_eq!(dns.cf.records().len(), 1);
    assert_status(&delete(fleet, owner, &path).await, 204);
    dns.cf.until_shown(&[]).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_deleted_servers_records_go_once_cloudflare_is_back(pool: PgPool) {
    let dns = Dns::new(&pool).await;
    let (fleet, admin) = (&dns.world.fleet, &dns.world.fleet.admin);
    let shared = share(fleet, 1, &[]).await;
    dns.named(shared, "smp", "minecraft").await;
    dns.cf.account().down = true;
    dns.world.node.script(|script| script.deleted = true);

    let reply = fleet.delete_server(admin, dns.world.server, "smp").await;
    assert_status(&reply, 202);
    let deadline = Instant::now() + SOON;
    loop {
        let tried: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM server_domains WHERE status = 'deleting' AND attempts > 0",
        )
        .fetch_one(&fleet.pool)
        .await
        .expect("the rows");
        if tried == 1 {
            break;
        }
        assert!(Instant::now() < deadline, "the removal was not tried");
        sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(fleet.count("servers").await, 0);
    assert_eq!(dns.cf.records().len(), 2);
    // The name stays taken, and its token needed.
    let credentials = fleet.read("/admin/dns-credentials").await;
    let one = format!("/admin/dns-credentials/{}", uuid(&credentials[0]["id"]));
    assert_problem(&delete(fleet, admin, &one).await, 409, "conflict");

    dns.cf.account().down = false;
    dns.now_due().await;
    dns.cf.until_shown(&[]).await;
    let deadline = Instant::now() + SOON;
    while fleet.count("server_domains").await > 0 {
        assert!(Instant::now() < deadline, "the row stays");
        sleep(Duration::from_millis(20)).await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_a_limited_token_is_taken(pool: PgPool) {
    let dns = Dns::new(&pool).await;
    let (fleet, owner) = (&dns.world.fleet, &dns.world.owner);
    let list = "/account/dns-credentials";
    for global in [
        "cfk_abcdefghijklmnopqrstuvwxyz0123456789",
        "0123456789abcdef0123456789abcdef01234",
    ] {
        let body = json!({ "name": "no", "token": global });
        let reply = fleet.post(owner, list, &body).await;
        assert_eq!(reply.status, 422, "{reply:?}");
        assert_invalid_fields(&reply, &["token"]);
        assert!(!reply.text().contains(global), "{reply:?}");
    }
    assert_eq!(dns.cf.account().requests, 0, "it is not sent anywhere");

    dns.cf.account().powerful = true;
    let body = json!({ "name": "no", "token": TOKEN });
    let reply = fleet.post(owner, list, &body).await;
    assert_invalid_fields(&reply, &["token"]);
    assert!(reply.text().contains("more than edit DNS"), "{reply:?}");
    assert_eq!(fleet.count("dns_credentials").await, 0);

    // A wait that Cloudflare asks for is kept.
    dns.cf.account().powerful = false;
    dns.cf.account().busy = 1;
    let started = Instant::now();
    let reply = fleet.post(owner, list, &body).await;
    let made = assert_status(&reply, 201).json();
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(made["last_four"], "9zQ4", "{made}");
    assert_eq!(made["problem"], Value::Null, "{made}");

    // Ten in a quarter of an hour, stored or tested.
    let test = format!("{list}/{}/test", uuid(&made["id"]));
    for _ in 0..8 {
        assert_status(&fleet.post(owner, &test, &json!({})).await, 200);
    }
    let reply = fleet.post(owner, &test, &json!({})).await;
    assert_problem(&reply, 429, "rate_limited");
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Log {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_token_is_shown_nowhere(pool: PgPool) {
    let log = Log::default();
    // Or a test without a subscriber could be first at a place that logs, and have it remembered
    // that nobody listens there.
    let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    // The test's runtime has one thread, so this takes in all that the panel logs.
    let _logging = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(log.clone())
            .finish(),
    );
    let dns = Dns::new(&pool).await;
    let (fleet, owner, admin) = (&dns.world.fleet, &dns.world.owner, &dns.world.fleet.admin);
    let mut replies = Vec::new();
    let shared = share(fleet, 2, &[]).await;
    let own = token(fleet, owner, "/account/dns-credentials").await;
    let body = json!({ "domain_id": shared, "name": "smp", "kind": "minecraft" });
    replies.push(dns.add(owner, &body).await);
    let body = json!({ "credential_id": own, "zone_id": ZONE, "name": "own", "kind": "address" });
    replies.push(dns.add(owner, &body).await);
    // Failures are where things get written down.
    dns.cf.account().down = true;
    dns.node_address("192.0.2.44").await;
    dns.until_status("updating").await;
    let one = format!("/account/dns-credentials/{own}");
    replies.push(fleet.post(owner, &format!("{one}/test"), &json!({})).await);
    dns.cf.account().down = false;
    let change = json!({ "token": TOKEN });
    let changed = patch(fleet, owner, &one, &change).await;
    assert_status(&changed, 200);
    replies.push(changed);
    let body = json!({ "name": "no", "token": TOKEN });
    replies.push(fleet.post(owner, "/account/dns-credentials", &body).await);
    for path in ["/account/dns-credentials".to_owned(), dns.path()] {
        replies.push(fleet.get(owner, &path).await);
    }
    for path in ["/admin/dns-credentials", "/admin/domains"] {
        replies.push(fleet.get(admin, path).await);
    }

    assert!(
        dns.cf
            .account()
            .authorizations
            .iter()
            .eq([&format!("Bearer {TOKEN}")])
    );
    for reply in &replies {
        assert!(!reply.text().contains(TOKEN), "{reply:?}");
    }
    let audit = format!("{:?}", audit_rows(&fleet.pool).await);
    assert!(audit.contains("dns_credential.update"), "{audit}");
    assert!(!audit.contains(TOKEN));
    let seen = {
        let seen = dns.world.node.seen.lock().expect("seen");
        format!("{:?}{:?}{:?}", seen.commands, seen.requests, seen.backups)
    };
    assert!(!seen.contains(TOKEN));
    let logged = String::from_utf8_lossy(&log.0.lock().expect("log")).into_owned();
    assert!(
        logged.contains("DNS records are behind"),
        "nothing was logged"
    );
    assert!(!logged.contains(TOKEN));
    let stored: Vec<Vec<u8>> = sqlx::query_scalar("SELECT token FROM dns_credentials")
        .fetch_all(&fleet.pool)
        .await
        .expect("the tokens");
    for sealed in stored {
        assert!(!sealed.windows(TOKEN.len()).any(|w| w == TOKEN.as_bytes()));
    }
}
