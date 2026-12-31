//! Every action of the table in `docs/api/members.md`: recorded once, with its category, area,
//! actor, target and details. And nothing for what is refused.

use std::collections::{BTreeSet, HashSet};

use axum::http::Method;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{PortAnswer, command::Action};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use crate::{
    backups::{FakeS3, made},
    changes,
    content::{self, FakeSources},
    databases as hosts,
    domains::{self, FakeCloudflare},
    email, extensions,
    filenode::*,
    fleet::*,
    game,
    gateway::enrolled,
    migration::{Copying, Ptero},
    people::*,
    servers::settle,
    socket, ssh_keys,
    support::*,
    templates,
};

const HOME: &str = "198.51.100.30";
const NEW_PASSWORD: &str = "another-long-password-7";

/// Reads the entries that have appeared since it last looked. By ID, not by order: the IDs of
/// two processes need not sort the way their entries were made.
struct Log {
    pool: PgPool,
    seen: HashSet<String>,
}

type By = (&'static str, Option<Uuid>);
type On = Option<(&'static str, Option<Uuid>)>;

impl Log {
    async fn new(pool: &PgPool) -> Self {
        let mut log = Self {
            pool: pool.clone(),
            seen: HashSet::new(),
        };
        log.fresh().await;
        log
    }

    async fn fresh(&mut self) -> Vec<Value> {
        audit_rows(&self.pool)
            .await
            .into_iter()
            .filter(|row| self.seen.insert(row["id"].to_string()))
            .collect()
    }

    /// Exactly one new entry, which is this.
    async fn one(
        &mut self,
        action: &str,
        category: &str,
        area: Option<&str>,
        by: By,
        on: On,
        details: Value,
    ) -> Value {
        let deadline = Instant::now() + SOON;
        let mut rows = self.fresh().await;
        while rows.is_empty() {
            assert!(Instant::now() < deadline, "{action} was not recorded");
            sleep(std::time::Duration::from_millis(20)).await;
            rows = self.fresh().await;
        }
        assert_eq!(rows.len(), 1, "{action}: {rows:?}");
        let row = rows.remove(0);
        assert_eq!(row["action"], action, "{row}");
        assert_eq!(row["category"], category, "{row}");
        assert_eq!(row["area"], json!(area), "{row}");
        assert_eq!(row["actor_kind"], by.0, "{row}");
        assert_eq!(row["actor_id"], json!(by.1), "{row}");
        assert_eq!(row["target_kind"], json!(on.map(|on| on.0)), "{row}");
        assert_eq!(row["target_id"], json!(on.and_then(|on| on.1)), "{row}");
        assert_eq!(row["details"], details, "{row}");
        match on {
            Some(("server", id)) => assert_eq!(row["server_id"], json!(id), "{row}"),
            _ if category != "server" => assert_eq!(row["server_id"], Value::Null, "{row}"),
            _ => {}
        }
        row
    }

    async fn nothing(&mut self, what: &str) {
        settle().await;
        let rows = self.fresh().await;
        assert!(rows.is_empty(), "{what} is not recorded, yet: {rows:?}");
    }
}

fn user_by(user: &User) -> By {
    ("user", Some(user.id))
}

fn person(id: Uuid) -> On {
    Some(("user", Some(id)))
}

async fn send(fleet: &Fleet, method: Method, user: &User, path: &str) -> Reply {
    fleet.request(method, path, Some(user), None).await
}

fn done_with(reply: &Reply, status: u16) {
    assert_eq!(reply.status, status, "{reply:?}");
}

fn done(reply: &Reply) -> Value {
    assert!(reply.status.is_success(), "{reply:?}");
    if reply.body.is_empty() {
        Value::Null
    } else {
        reply.json()
    }
}

fn token_of(reply: &Value) -> String {
    let url = reply["url"].as_str().expect("a url");
    url.split_once('#').expect("a token").1.to_owned()
}

#[test]
fn every_recorded_action_of_the_contract_is_tested_here() {
    let contract = include_str!("../../../../docs/api/members.md");
    let (_, table) = contract.split_once("**Recorded:**").expect("the table");
    let (table, _) = table.split_once("**Target.**").expect("the end of it");
    let here = include_str!("audit_actions.rs");
    // A set, since the text under the table names one of them again.
    let actions: BTreeSet<&str> = table
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|name| name.contains('.'))
        .collect();
    assert_eq!(actions.len(), 129, "{actions:?}");
    let missing: Vec<_> = actions
        .iter()
        .filter(|action| !here.contains(&format!("\"{action}\"")))
        .collect();
    assert!(missing.is_empty(), "not tested: {missing:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sign_ins_and_keys(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let me = person(ada.id);
    let unknown: By = ("unknown", None);
    let mut log = Log::new(&fleet.pool).await;
    let attempt = async |login: &str, password: &str, code: Option<&str>| {
        fleet.panel.send(sign_in(login, password, code, HOME)).await
    };

    assert_status(&attempt("ada", PASSWORD, None).await, 200);
    let details = json!({ "two_factor": false });
    let row = log
        .one("auth.login", "sign_in", None, user_by(&ada), me, details)
        .await;
    assert_eq!(row["ip"], HOME, "{row}");

    assert_status(&attempt("ada", "not the password", None).await, 401);
    let details = json!({ "reason": "password" });
    log.one("auth.login_failed", "sign_in", None, unknown, me, details)
        .await;
    assert_status(&attempt("nobody-by-this-name", PASSWORD, None).await, 401);
    let details = json!({ "reason": "unknown_name" });
    log.one("auth.login_failed", "sign_in", None, unknown, None, details)
        .await;

    let two = enable_two_factor(&fleet, &ada).await;
    log.fresh().await;
    assert_problem(
        &attempt("ada", PASSWORD, None).await,
        401,
        "two_factor_required",
    );
    log.nothing("a password without its code").await;
    let wrong = wrong_code(&two.secret);
    assert_problem(
        &attempt("ada", PASSWORD, Some(&wrong)).await,
        401,
        "invalid_code",
    );
    let details = json!({ "reason": "code" });
    log.one("auth.login_failed", "sign_in", None, unknown, me, details)
        .await;

    let code = totp(&two.secret, steady_step().await);
    assert_status(&attempt("ada", PASSWORD, Some(&code)).await, 200);
    let details = json!({ "two_factor": true });
    log.one("auth.login", "sign_in", None, user_by(&ada), me, details)
        .await;
    let reply = attempt("ada", PASSWORD, Some(&two.recovery[0])).await;
    let token = assert_status(&reply, 200).token();
    let details = json!({ "two_factor": true, "recovery_code": true });
    log.one("auth.login", "sign_in", None, user_by(&ada), me, details)
        .await;
    assert_status(&fleet.panel.logout(&token).await, 204);
    log.one("auth.logout", "sign_in", None, user_by(&ada), me, json!({}))
        .await;
    fleet.panel.logout(&token).await;
    log.nothing("signing out of an ended session").await;

    let key = make_key(&fleet, &ada, &key_body(&["files.read"])).await;
    let about = Some(("api_key", Some(key.id)));
    let details = json!({ "permissions": ["files.read"], "servers": null, "admin": false });
    log.one("api_key.create", "key", None, user_by(&ada), about, details)
        .await;
    let mut body = key_body(&[]);
    body["name"] = json!("");
    let reply = fleet.post(&ada, "/account/api-keys", &body).await;
    assert_status(&reply, 422);
    log.nothing("a key without a name").await;
    let path = format!("/account/api-keys/{}", key.id);
    assert_status(&delete(&fleet, &ada, &path).await, 204);
    log.one(
        "api_key.revoke",
        "key",
        None,
        user_by(&ada),
        about,
        json!({}),
    )
    .await;
    assert_status(&delete(&fleet, &ada, &path).await, 404);
    log.nothing("revoking a revoked key").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_people_do_with_their_own_account(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let by = user_by(&ada);
    let me = person(ada.id);
    let mut log = Log::new(&fleet.pool).await;
    let password = |password: &str| json!({ "password": password });

    let setup = begin_two_factor(&fleet, &ada).await;
    log.nothing("starting to set two-factor up").await;
    let secret = base32(setup["secret"].as_str().expect("a secret"));
    let body = json!({ "code": wrong_code(&secret) });
    let reply = fleet.post(&ada, "/account/two-factor/enable", &body).await;
    assert_invalid_fields(&reply, &["code"]);
    log.nothing("a wrong code").await;
    let body = json!({ "code": totp(&secret, steady_step().await) });
    done(&fleet.post(&ada, "/account/two-factor/enable", &body).await);
    log.one("account.two_factor_on", "admin", None, by, me, json!({}))
        .await;

    let codes = "/account/two-factor/recovery-codes";
    let reply = fleet.post(&ada, codes, &password("not it")).await;
    assert_invalid_fields(&reply, &["password"]);
    log.nothing("new codes with a wrong password").await;
    done(&fleet.post(&ada, codes, &password(PASSWORD)).await);
    log.one("account.recovery_codes", "admin", None, by, me, json!({}))
        .await;

    require(&fleet, "everyone").await;
    log.fresh().await;
    let off = "/account/two-factor/disable";
    let reply = fleet.post(&ada, off, &password(PASSWORD)).await;
    assert_status(&reply, 409);
    log.nothing("turning off what the rules require").await;
    require(&fleet, "nobody").await;
    log.fresh().await;
    done(&fleet.post(&ada, off, &password(PASSWORD)).await);
    log.one("account.two_factor_off", "admin", None, by, me, json!({}))
        .await;

    let picture = |method: Method, file: Vec<u8>| {
        Call::new(method, "/api/v1/account/avatar")
            .origin(ORIGIN)
            .session(&ada.token)
            .header("content-type", "image/png")
            .body(file)
    };
    let call = picture(Method::PUT, crate::game::png(2, 1));
    assert_status(&fleet.panel.send(call).await, 422);
    log.nothing("a picture that is not square").await;
    let call = picture(Method::PUT, crate::game::png(2, 2));
    done(&fleet.panel.send(call).await);
    log.one("account.avatar", "admin", None, by, me, json!({}))
        .await;
    let call = picture(Method::DELETE, Vec::new());
    done(&fleet.panel.send(call).await);
    log.one("account.avatar_remove", "admin", None, by, me, json!({}))
        .await;
    let call = picture(Method::DELETE, Vec::new());
    done(&fleet.panel.send(call).await);
    log.nothing("removing a picture that is not there").await;

    let body = json!({ "password": PASSWORD, "new_password": "short" });
    assert_status(&put(&fleet, &ada, "/account/password", &body).await, 422);
    log.nothing("a password that is too short").await;
    let body = json!({ "password": PASSWORD, "new_password": NEW_PASSWORD });
    done(&put(&fleet, &ada, "/account/password", &body).await);
    log.one("account.password", "admin", None, by, me, json!({}))
        .await;

    let reply = fleet
        .panel
        .send(sign_in("ada", NEW_PASSWORD, None, HOME))
        .await;
    assert_status(&reply, 200);
    log.fresh().await;
    let sessions = done(&send(&fleet, Method::GET, &ada, "/account/sessions").await);
    let other = sessions
        .as_array()
        .or_else(|| sessions["items"].as_array())
        .expect("sessions")
        .iter()
        .find(|session| session["current"] == false)
        .map(|session| uuid(&session["id"]))
        .expect("another session");
    let path = format!("/account/sessions/{other}");
    done(&send(&fleet, Method::DELETE, &ada, &path).await);
    log.one("account.sessions_end", "admin", None, by, me, json!({}))
        .await;
    assert_status(&send(&fleet, Method::DELETE, &ada, &path).await, 404);
    log.nothing("ending an ended session").await;
    session(&fleet.pool, ada.id).await;
    done(&send(&fleet, Method::DELETE, &ada, "/account/sessions").await);
    log.one("account.sessions_end", "admin", None, by, me, json!({}))
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_admins_do_with_people_and_the_rules(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let admin = fleet.admin.clone();
    let by = user_by(&admin);
    let ada = fleet.user("ada").await;
    let them = person(ada.id);
    let user = format!("/admin/users/{}", ada.id);
    let mut log = Log::new(&fleet.pool).await;

    let body = json!({ "email": "new@example.test", "is_admin": false });
    let invited = done(&fleet.post(&admin, "/admin/invites", &body).await);
    let id = uuid(&invited["invite"]["id"]);
    let about = Some(("invite", Some(id)));
    let details = json!({ "is_admin": false });
    let row = log
        .one("user.invite", "admin", None, by, about, details)
        .await;
    assert_eq!(row["target_name"], "new@example.test", "{row}");
    let body = json!({ "email": "ada@example.test", "is_admin": false });
    assert!(
        !fleet
            .post(&admin, "/admin/invites", &body)
            .await
            .status
            .is_success()
    );
    log.nothing("inviting someone who has an account").await;
    let path = format!("/admin/invites/{id}");
    done(&send(&fleet, Method::DELETE, &admin, &path).await);
    log.one("user.invite_withdraw", "admin", None, by, about, json!({}))
        .await;
    assert_status(&send(&fleet, Method::DELETE, &admin, &path).await, 404);
    log.nothing("withdrawing it again").await;

    let body = json!({ "email": "grace@example.test", "is_admin": false });
    let invited = done(&fleet.post(&admin, "/admin/invites", &body).await);
    log.fresh().await;
    let token = token_of(&invited["link"]);
    let accept = async |token: &str| {
        let body = json!({ "token": token, "username": "grace", "password": PASSWORD });
        fleet
            .request(Method::POST, "/auth/invite/accept", None, Some(&body))
            .await
    };
    assert_status(&accept(&"A".repeat(43)).await, 404);
    log.nothing("an invented invite").await;
    let joined = done(&accept(&token).await);
    let grace = uuid(&joined["user"]["id"]);
    let details = json!({ "is_admin": false });
    let new: By = ("user", Some(grace));
    log.one("user.join", "admin", None, new, person(grace), details)
        .await;

    let own = format!("/admin/users/{}", admin.id);
    let reply = patch(&fleet, &admin, &own, &json!({ "is_admin": false })).await;
    assert_problem(&reply, 409, "last_admin");
    log.nothing("demoting the last admin").await;
    let reply = send(&fleet, Method::DELETE, &admin, &own).await;
    assert_problem(&reply, 409, "last_admin");
    log.nothing("deleting the last admin").await;
    let body = json!({ "is_admin": true });
    done(&patch(&fleet, &admin, &user, &body).await);
    log.one("user.update", "admin", None, by, them, body).await;

    // So that there is something to remove further down.
    enable_two_factor(&fleet, &ada).await;
    log.fresh().await;
    let link = format!("{user}/password-reset");
    let reset = done(&send(&fleet, Method::POST, &admin, &link).await);
    log.one("user.reset_link", "admin", None, by, them, json!({}))
        .await;
    let token = token_of(&reset);
    let use_link = async |password: &str| {
        let body = json!({ "token": token, "password": password });
        fleet
            .request(
                Method::POST,
                "/auth/password-reset/accept",
                None,
                Some(&body),
            )
            .await
    };
    assert_status(&use_link("short").await, 422);
    log.nothing("a password that is too short").await;
    done(&use_link(NEW_PASSWORD).await);
    log.one(
        "auth.password_reset",
        "sign_in",
        None,
        user_by(&ada),
        them,
        json!({}),
    )
    .await;

    done(
        &send(
            &fleet,
            Method::DELETE,
            &admin,
            &format!("{user}/two-factor"),
        )
        .await,
    );
    log.one("user.two_factor_remove", "admin", None, by, them, json!({}))
        .await;
    session(&fleet.pool, ada.id).await;
    done(&send(&fleet, Method::DELETE, &admin, &format!("{user}/sessions")).await);
    log.one("user.sessions_end", "admin", None, by, them, json!({}))
        .await;
    done(&send(&fleet, Method::DELETE, &admin, &user).await);
    let row = log
        .one("user.delete", "admin", None, by, them, json!({}))
        .await;
    assert_eq!(row["target_name"], "ada", "{row}");

    let rules = "/admin/sign-in-rules";
    let body = json!({ "require_two_factor": "nobody", "invite_days": 2 });
    assert_status(&put(&fleet, &admin, rules, &body).await, 422);
    log.nothing("a rule that does not exist").await;
    let body = json!({ "require_two_factor": "nobody", "invite_days": 7 });
    done(&put(&fleet, &admin, rules, &body).await);
    let about = Some(("settings", None));
    log.one("settings.sign_in", "admin", None, by, about, body)
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nodes_and_templates(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let admin = fleet.admin.clone();
    let by = user_by(&admin);
    let mut log = Log::new(&fleet.pool).await;
    let node = |id: Uuid| Some(("node", Some(id)));

    let spare = uuid(&fleet.new_node("spare").await["node"]["id"]);
    log.one("node.create", "admin", None, by, node(spare), json!({}))
        .await;
    let body = json!({ "name": "spare", "public_address": "203.0.113.9" });
    assert_status(&fleet.post(&admin, "/admin/nodes", &body).await, 409);
    log.nothing("a second node of that name").await;
    let ports = format!("/admin/nodes/{spare}/allocations");
    let body = json!({ "ip": "nowhere", "ports": "25660" });
    assert_status(&fleet.post(&admin, &ports, &body).await, 422);
    log.nothing("ports on no address").await;
    let settings = format!("/admin/nodes/{spare}");
    let body = json!({ "name": "spare", "public_ip": "198.51.100.7", "disk_limit_bytes": null });
    assert_status(&patch(fleet, &admin, &settings, &body).await, 200);
    let details = json!({ "public_ip": "198.51.100.7" });
    log.one("node.update", "admin", None, by, node(spare), details)
        .await;
    assert_status(&patch(fleet, &admin, &settings, &body).await, 200);
    log.nothing("a change that changes nothing").await;
    let body = json!({ "ip": "127.0.0.1", "ports": "25660-25661" });
    done(&fleet.post(&admin, &ports, &body).await);
    log.one("node.allocations", "admin", None, by, node(spare), body)
        .await;
    done(
        &send(
            fleet,
            Method::DELETE,
            &admin,
            &format!("/admin/nodes/{spare}"),
        )
        .await,
    );
    let row = log
        .one("node.delete", "admin", None, by, node(spare), json!({}))
        .await;
    assert_eq!(row["target_name"], "spare", "{row}");
    let used = format!("/admin/nodes/{}", world.node.id);
    assert_status(&send(fleet, Method::DELETE, &admin, &used).await, 409);
    log.nothing("deleting a node with servers").await;

    let (_, credentials, token) = enrolled(fleet, world.port, "second").await;
    let id = credentials.node_id;
    let mut rows = log.fresh().await;
    rows.retain(|row| row["action"] != "node.create");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["action"], "node.enroll", "{rows:?}");
    assert_eq!(rows[0]["category"], "admin", "{rows:?}");
    assert_eq!(rows[0]["area"], Value::Null, "{rows:?}");
    assert_eq!(rows[0]["actor_kind"], "node", "{rows:?}");
    assert_eq!(rows[0]["target_id"], json!(id), "{rows:?}");
    assert_eq!(rows[0]["details"], json!({}), "{rows:?}");
    assert!(!rows[0].to_string().contains(&token), "{rows:?}");
    let revoke = format!("/admin/nodes/{id}/revoke");
    done(&send(fleet, Method::POST, &admin, &revoke).await);
    log.one("node.revoke", "admin", None, by, node(id), json!({}))
        .await;

    let template = |id: Uuid| Some(("template", Some(id)));
    let version = |reply: &Value| uuid(&reply["template"]["id"]);
    let made = version(&templates::add(fleet, &templates::tiny()).await);
    log.one(
        "template.create",
        "admin",
        None,
        by,
        template(made),
        json!({}),
    )
    .await;
    let body = json!({ "yaml": "x", "source": "custom" });
    assert_status(&fleet.post(&admin, "/admin/templates", &body).await, 422);
    log.nothing("a template that is none").await;
    let mut later = templates::tiny();
    later["description"] = json!("a later version");
    let latest = version(&templates::change(fleet, &json!(made), &later).await);
    log.one(
        "template.update",
        "admin",
        None,
        by,
        template(latest),
        json!({}),
    )
    .await;
    let groups = "/admin/template-groups";
    let body = json!({ "name": "Bots" });
    let group = uuid(&done(&fleet.post(&admin, groups, &body).await)["id"]);
    let it = Some(("settings", Some(group)));
    log.one("template_group.create", "admin", None, by, it, json!({}))
        .await;
    assert_status(&fleet.post(&admin, groups, &body).await, 422);
    log.nothing("a second group of one name").await;
    let path = format!("{groups}/{group}");
    done(&patch(fleet, &admin, &path, &json!({ "name": "Robots" })).await);
    log.one("template_group.update", "admin", None, by, it, json!({}))
        .await;
    done(&patch(fleet, &admin, &path, &json!({ "name": "Robots" })).await);
    log.nothing("a name that stays").await;
    let listed = done(&fleet.get(&admin, groups).await);
    let mut ids: Vec<Value> = listed
        .as_array()
        .expect("groups")
        .iter()
        .map(|group| group["id"].clone())
        .collect();
    ids.reverse();
    let order = format!("{groups}/order");
    let body = json!({ "ids": ids });
    done(&put(fleet, &admin, &order, &body).await);
    log.one("template_group.order", "admin", None, by, None, json!({}))
        .await;
    done(&put(fleet, &admin, &order, &body).await);
    log.nothing("the order there was").await;
    let to = format!("/admin/templates/{latest}/group");
    done(&put(fleet, &admin, &to, &json!({ "group_id": group })).await);
    log.one(
        "template.group",
        "admin",
        None,
        by,
        template(latest),
        json!({ "group": "Robots" }),
    )
    .await;
    done(&put(fleet, &admin, &to, &json!({ "group_id": group })).await);
    log.nothing("a template that is there already").await;
    done(&send(fleet, Method::DELETE, &admin, &path).await);
    log.one("template_group.delete", "admin", None, by, it, json!({}))
        .await;

    done(&templates::delete(fleet, &json!(latest)).await);
    log.one(
        "template.delete",
        "admin",
        None,
        by,
        template(latest),
        json!({}),
    )
    .await;

    let path = "/admin/catalogue/vanilla";
    let added = version(&done(&fleet.post(&admin, path, &json!({})).await));
    log.one(
        "template.create",
        "admin",
        None,
        by,
        template(added),
        json!({ "catalogue": "vanilla" }),
    )
    .await;
    assert_status(&fleet.post(&admin, path, &json!({})).await, 409);
    log.nothing("an entry that was added already").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_from_its_making_to_its_end(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let admin = fleet.admin.clone();
    let by = user_by(&admin);
    let version = |reply: &Value| uuid(&reply["template"]["id"]);
    let first = version(&templates::add(fleet, &templates::tiny()).await);
    let body = templates::server_of(fleet, world.node.id, &json!(first), "tiny").await;
    let mut log = Log::new(&fleet.pool).await;

    let server = world.node.server_from(fleet, &body).await;
    let it = Some(("server", Some(server)));
    log.one("server.create", "server", None, by, it, json!({}))
        .await;
    let mut nameless = body.clone();
    nameless["name"] = json!("");
    assert_status(&fleet.post(&admin, "/servers", &nameless).await, 422);
    log.nothing("a server without a name").await;

    let startup = format!("/servers/{server}/startup");
    let bad = json!({ "variables": { "NO_SUCH": "x" } });
    assert_status(&patch(fleet, &admin, &startup, &bad).await, 422);
    log.nothing("an unknown variable").await;
    let change = json!({
        "image": "example.test/yolk:2",
        "command": "run {{NAME}}",
        "variables": { "NAME": "value-of-name", "TOKEN": "value-of-token" }
    });
    done(&patch(fleet, &admin, &startup, &change).await);
    let details = json!({
        "variables": ["NAME"], "hidden": 1, "image": "example.test/yolk:2", "command": true
    });
    let settings = Some("settings");
    log.one("startup.update", "server", settings, by, it, details)
        .await;

    let mut later = templates::tiny();
    later["description"] = json!("a later version");
    let latest = version(&templates::change(fleet, &json!(first), &later).await);
    log.fresh().await;
    let upgrade = format!("/servers/{server}/upgrade");
    let bad = json!({ "template_id": Uuid::nil() });
    assert_status(&fleet.post(&admin, &upgrade, &bad).await, 422);
    log.nothing("an upgrade to no template").await;
    let body = json!({
        "template_id": latest,
        "variables": { "NAME": "other-name", "TOKEN": "other-token" }
    });
    done(&fleet.post(&admin, &upgrade, &body).await);
    let details = json!({ "variables": ["NAME"], "hidden": 1, "version": 2 });
    log.one("server.upgrade", "server", settings, by, it, details)
        .await;

    let reply = fleet.reinstall(&admin, server, "not its name").await;
    assert_status(&reply, 422);
    log.nothing("a reinstall under another name").await;
    let reply = fleet.reinstall(&admin, server, "tiny").await;
    assert_problem(&reply, 409, "conflict");
    log.nothing("reinstalling a server that runs").await;
    world.node.report(server, State::Offline).await;
    fleet.server_state(server, "offline").await;
    log.nothing("a server that stops").await;
    done(&fleet.reinstall(&admin, server, "tiny").await);
    log.one("server.reinstall", "server", settings, by, it, json!({}))
        .await;
    let reply = fleet.delete_server(&admin, server, "not its name").await;
    assert_status(&reply, 422);
    log.nothing("a deletion under another name").await;
    done(&fleet.delete_server(&admin, server, "tiny").await);
    let row = log
        .one("server.delete", "server", None, by, it, json!({}))
        .await;
    assert_eq!(row["target_name"], "tiny", "{row}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn power_and_crashes(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let server = world.server;
    let owner = &world.owner;
    let by = user_by(owner);
    let node: By = ("node", Some(world.node.id));
    let it = Some(("server", Some(server)));
    let power = Some("power");
    let mut log = Log::new(&fleet.pool).await;
    let state = async |state: State, name: &str| {
        world.node.report(server, state).await;
        fleet.server_state(server, name).await;
    };

    state(State::Crashed, "crashed").await;
    log.one("server.crash", "server", power, node, it, json!({}))
        .await;
    state(State::Starting, "starting").await;
    log.one("server.crash_restart", "server", power, node, it, json!({}))
        .await;
    state(State::Running, "running").await;
    log.nothing("a server that is up").await;

    state(State::Crashed, "crashed").await;
    log.one("server.crash", "server", power, node, it, json!({}))
        .await;
    done(&fleet.power(owner, server, "start").await);
    log.one("power.start", "server", power, by, it, json!({}))
        .await;
    state(State::Starting, "starting").await;
    log.nothing("a start that a person asked for, as the node's own")
        .await;
    state(State::Running, "running").await;

    assert_status(&fleet.power(owner, server, "start").await, 409);
    log.nothing("starting what runs").await;
    done(&fleet.power(owner, server, "restart").await);
    log.one("power.restart", "server", power, by, it, json!({}))
        .await;
    done(&fleet.power(owner, server, "stop").await);
    log.one("power.stop", "server", power, by, it, json!({}))
        .await;
    done(&fleet.power(owner, server, "kill").await);
    log.one("power.kill", "server", power, by, it, json!({}))
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn files_sftp_and_the_console(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let server = world.server;
    let owner = &world.owner;
    let by = user_by(owner);
    let it = Some(("server", Some(server)));
    let files = Some("files");
    world.node.put("a.txt", "a file");
    let mut log = Log::new(&fleet.pool).await;
    let one = |path: &str| json!({ "paths": [path], "count": 1 });

    done(&world.put("/written.txt", b"x").await);
    let details = one("/written.txt");
    log.one("files.write", "server", files, by, it, details)
        .await;
    assert_status(&world.put("/../escape", b"x").await, 422);
    log.nothing("a path that leaves the server").await;
    assert_status(&world.download("/a.txt").await, 200);
    log.one("files.download", "server", files, by, it, one("/a.txt"))
        .await;
    done(
        &world
            .change("directories", &json!({ "path": "/dir" }))
            .await,
    );
    log.one(
        "files.create_directory",
        "server",
        files,
        by,
        it,
        one("/dir"),
    )
    .await;
    let body = json!({ "from": "/b.txt", "to": "/c.txt" });
    done(&world.change("rename", &body).await);
    log.one("files.rename", "server", files, by, it, body).await;
    let paths: Vec<String> = (0..25).map(|n| format!("/gone-{n}")).collect();
    done(&world.change("delete", &json!({ "paths": paths })).await);
    let details = json!({ "paths": paths[..20], "count": 25 });
    log.one("files.delete", "server", files, by, it, details)
        .await;
    assert_status(&world.change("delete", &json!({ "paths": [] })).await, 422);
    log.nothing("deleting nothing").await;
    let item = "01890000-0000-7000-8000-000000000000";
    let trash = format!("/servers/{}/trash", world.server);
    let body = json!({ "ids": [item] });
    for (action, recorded) in [("restore", "trash.restore"), ("empty", "trash.empty")] {
        let path = format!("{trash}/{action}");
        done(&world.fleet.post(&world.owner, &path, &body).await);
        let count = json!({ "count": 1 });
        log.one(recorded, "server", files, by, it, count).await;
    }

    let body = json!({ "paths": ["/a.txt"], "destination": "/a.zip" });
    let started = done(&world.change("compress", &body).await);
    log.one("files.compress", "server", files, by, it, one("/a.txt"))
        .await;
    let job = started["job"]["id"]
        .as_str()
        .or_else(|| started["id"].as_str())
        .expect("a job")
        .parse()
        .expect("an ID");
    world.node.job(job, server, 100, true, "").await;
    fleet.job_status(job, "succeeded").await;
    let body = json!({ "path": "/b.zip", "destination": "/" });
    done(&world.change("extract", &body).await);
    log.one("files.extract", "server", files, by, it, one("/b.zip"))
        .await;

    let password = format!("/servers/{server}/sftp/password");
    let body = json!({ "password": "short" });
    assert_status(&put(fleet, owner, &password, &body).await, 422);
    log.nothing("a password that is too short").await;
    let made = done(&send(fleet, Method::POST, owner, &password).await);
    log.one("sftp.password", "server", files, by, it, json!({}))
        .await;
    let secret = made["password"].as_str().expect("a password");
    let info = done(
        &send(
            fleet,
            Method::GET,
            owner,
            &format!("/servers/{server}/sftp"),
        )
        .await,
    );
    let name = info["username"].as_str().expect("a username");
    let refused = world
        .node
        .login(name, "not the password", "192.0.2.5")
        .await;
    assert!(!refused.allowed, "{refused:?}");
    log.nothing("an SFTP sign-in with a wrong password").await;
    let access = world.node.login(name, secret, "192.0.2.5").await;
    assert!(access.allowed, "{access:?}");
    let row = log
        .one("sftp.login", "server", files, by, it, json!({}))
        .await;
    assert_eq!(row["ip"], "192.0.2.5", "{row}");
    done(&send(fleet, Method::DELETE, owner, &password).await);
    log.one("sftp.password_delete", "server", files, by, it, json!({}))
        .await;

    let web = socket::listen(fleet).await;
    let reader = fleet.user("reader").await;
    fleet.share(server, &reader, &["console.read"]).await;
    let mut socket = web.open(server, &reader).await;
    socket.of_type("state").await;
    socket.command("say not allowed").await;
    assert_eq!(socket.of_type("error").await["code"], "forbidden");
    log.nothing("a command without console.write").await;

    let mut socket = web.open(server, owner).await;
    socket.of_type("state").await;
    socket.command(&"x".repeat(1025)).await;
    socket.of_type("error").await;
    log.nothing("a command that is too long").await;
    let command = "x".repeat(1024);
    socket.command(&command).await;
    world
        .node
        .until("the command", |seen| {
            seen.commands
                .iter()
                .any(|c| matches!(&c.action, Some(Action::Input(text)) if *text == command))
                .then_some(())
        })
        .await;
    let details = json!({ "command": command });
    log.one(
        "console.command",
        "server",
        Some("console"),
        by,
        it,
        details,
    )
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn members(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let owner = &world.owner;
    let by = user_by(owner);
    let friend = fleet.user("friend").await;
    let them = person(friend.id);
    let members = format!("/servers/{}/members", world.server);
    let member = format!("{members}/{}", friend.id);
    let settings = Some("settings");
    let mut log = Log::new(&fleet.pool).await;
    let about_this_server = |row: &Value| {
        assert_eq!(row["server_id"], json!(world.server), "{row}");
    };

    let body = json!({ "login": "friend", "permissions": ["console.read"] });
    done(&fleet.post(owner, &members, &body).await);
    let details = json!({ "server": "smp", "added": ["console.read"] });
    let row = log
        .one("member.add", "server", settings, by, them, details)
        .await;
    about_this_server(&row);
    assert_status(&fleet.post(owner, &members, &body).await, 409);
    log.nothing("adding a member twice").await;

    let body = json!({ "permissions": ["files.read"] });
    done(&patch(fleet, owner, &member, &body).await);
    let details = json!({
        "server": "smp", "added": ["files.read"], "removed": ["console.read"]
    });
    let row = log
        .one("member.update", "server", settings, by, them, details)
        .await;
    about_this_server(&row);

    done(&send(fleet, Method::DELETE, owner, &member).await);
    let details = json!({ "server": "smp", "removed": ["files.read"] });
    let row = log
        .one("member.remove", "server", settings, by, them, details)
        .await;
    about_this_server(&row);
    assert_status(&send(fleet, Method::DELETE, owner, &member).await, 404);
    log.nothing("removing someone who is no member").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn branding(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let admin = &fleet.admin;
    let by = user_by(admin);
    let on = Some(("settings", None));
    let mut log = Log::new(&fleet.pool).await;
    let changed = |parts: &[&str]| json!({ "changed": parts });

    let body = json!({ "name": "Iron Works", "default_theme": "light" });
    done(&patch(&fleet, admin, "/admin/branding", &body).await);
    let parts = changed(&["name", "default_theme"]);
    log.one("branding.update", "admin", None, by, on, parts)
        .await;
    done(&patch(&fleet, admin, "/admin/branding", &body).await);
    log.nothing("a look that stayed").await;
    let wrong = json!({ "accent_dark": "#000000" });
    done_with(&patch(&fleet, admin, "/admin/branding", &wrong).await, 422);
    log.nothing("an accent that was refused").await;

    let logo = Call::new(Method::PUT, "/api/v1/admin/branding/logo")
        .origin(ORIGIN)
        .session(&admin.token)
        .body(game::png(4, 2));
    done(&fleet.panel.send(logo).await);
    log.one("branding.update", "admin", None, by, on, changed(&["logo"]))
        .await;
    let remove = "/admin/branding/logo";
    done(&send(&fleet, Method::DELETE, admin, remove).await);
    log.one("branding.update", "admin", None, by, on, changed(&["logo"]))
        .await;
    done(&send(&fleet, Method::DELETE, admin, remove).await);
    log.nothing("a logo that was not there").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_token_for_a_node_is_recorded_without_it(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let admin = fleet.admin.clone();
    let spare = uuid(&fleet.new_node("spare").await["node"]["id"]);
    let mut log = Log::new(&fleet.pool).await;

    let path = format!("/admin/nodes/{spare}/enrollment");
    let made = done(&send(fleet, Method::POST, &admin, &path).await);
    let token = made["token"].as_str().expect("a token");
    let about = Some(("node", Some(spare)));
    let row = log
        .one(
            "node.token",
            "admin",
            None,
            user_by(&admin),
            about,
            json!({}),
        )
        .await;
    assert!(!row.to_string().contains(token), "{row}");

    let used = format!("/admin/nodes/{}/enrollment", world.node.id);
    assert_status(&send(fleet, Method::POST, &admin, &used).await, 409);
    log.nothing("a token for a node that is enrolled").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn adding_only_ports_that_are_there_already_is_not_recorded(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let admin = fleet.admin.clone();
    let node = uuid(&fleet.new_node("spare").await["node"]["id"]);
    let path = format!("/admin/nodes/{node}/allocations");
    let body = json!({ "ip": "127.0.0.1", "ports": "25660-25661" });
    done(&fleet.post(&admin, &path, &body).await);
    let mut log = Log::new(&fleet.pool).await;

    done(&fleet.post(&admin, &path, &body).await);

    log.nothing("a request that added no port").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_report_is_stored_even_if_its_entry_cannot_be(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    // From here on the database takes no entry about a crash.
    sqlx::query(
        "ALTER TABLE audit_log ADD CONSTRAINT no_crashes \
         CHECK (action NOT IN ('server.crash', 'server.crash_restart')) NOT VALID",
    )
    .execute(&fleet.pool)
    .await
    .expect("add a constraint");

    for (state, name) in [
        (State::Crashed, "crashed"),
        (State::Starting, "starting"),
        (State::Running, "running"),
    ] {
        world.node.report(world.server, state).await;
        fleet.server_state(world.server, name).await;
    }

    for action in ["server.crash", "server.crash_restart"] {
        assert_eq!(audited(&fleet.pool, action).await, Vec::<Value>::new());
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_member_saved_with_the_same_permissions_is_not_recorded(pool: PgPool) {
    let world = World::new(&pool).await;
    let friend = world.fleet.user("friend").await;
    let held = ["console.read", "files.read"];
    world.fleet.share(world.server, &friend, &held).await;
    let path = format!("/servers/{}/members/{}", world.server, friend.id);
    let mut log = Log::new(&world.fleet.pool).await;

    let body = json!({ "permissions": ["files.read", "console.read"] });
    done(&patch(&world.fleet, &world.owner, &path, &body).await);

    log.nothing("the same permissions in another order").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sign_in_rules_saved_unchanged_are_not_recorded(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let path = "/admin/sign-in-rules";
    let rules = done(&send(&fleet, Method::GET, &fleet.admin, path).await);
    let mut log = Log::new(&fleet.pool).await;

    done(&put(&fleet, &fleet.admin, path, &rules).await);

    log.nothing("saving the rules as they are").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_empty_change_of_startup_settings_is_not_recorded(pool: PgPool) {
    let world = World::new(&pool).await;
    let path = format!("/servers/{}/startup", world.server);
    let mut log = Log::new(&world.fleet.pool).await;

    for body in [json!({}), json!({ "variables": {} })] {
        done(&patch(&world.fleet, &world.owner, &path, &body).await);
        log.nothing("an empty change").await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_variable_saved_with_the_value_it_has_is_not_recorded(pool: PgPool) {
    let world = World::new(&pool).await;
    let path = format!("/servers/{}/startup", world.server);
    let body = json!({ "variables": { "MINECRAFT_VERSION": "1.21.4" } });
    let mut log = Log::new(&world.fleet.pool).await;
    done(&patch(&world.fleet, &world.owner, &path, &body).await);
    assert_eq!(log.fresh().await.len(), 1, "the first time it changes");

    done(&patch(&world.fleet, &world.owner, &path, &body).await);

    log.nothing("the same value again").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_user_saved_unchanged_is_not_recorded(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let path = format!("/admin/users/{}", ada.id);
    let mut log = Log::new(&fleet.pool).await;

    let body = json!({ "is_admin": false });
    done(&patch(&fleet, &fleet.admin, &path, &body).await);

    log.nothing("what they already are").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ending_the_other_sessions_when_there_are_none_is_not_recorded(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let mut log = Log::new(&fleet.pool).await;

    done(&send(&fleet, Method::DELETE, &ada, "/account/sessions").await);

    log.nothing("ending no session").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_ending_the_sessions_of_someone_with_none_is_not_recorded(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let path = format!("/admin/users/{}/sessions", ada.id);
    assert_status(&fleet.panel.logout(&ada.token).await, 204);
    let mut log = Log::new(&fleet.pool).await;

    done(&send(&fleet, Method::DELETE, &fleet.admin, &path).await);

    log.nothing("ending no session").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn removing_two_factor_that_is_off_changes_and_records_nothing(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let path = format!("/admin/users/{}/two-factor", ada.id);
    let mut log = Log::new(&fleet.pool).await;

    done(&send(&fleet, Method::DELETE, &fleet.admin, &path).await);

    log.nothing("removing what is off").await;
    // Ending their sessions would be a change that the log does not show.
    assert_status(&fleet.get(&ada, "/account").await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ending_the_sessions_of_someone_with_only_a_key_is_recorded(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    make_key(&fleet, &ada, &key_body(&[])).await;
    assert_status(&fleet.panel.logout(&ada.token).await, 204);
    let path = format!("/admin/users/{}/sessions", ada.id);
    let mut log = Log::new(&fleet.pool).await;

    done(&send(&fleet, Method::DELETE, &fleet.admin, &path).await);

    let by = user_by(&fleet.admin);
    let them = person(ada.id);
    log.one("user.sessions_end", "admin", None, by, them, json!({}))
        .await;
    assert_eq!(fleet.count("api_keys").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ending_the_sessions_of_someone_with_only_an_sftp_password_is_recorded(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let ada = fleet.user("ada").await;
    fleet.share(server, &ada, &["files.sftp"]).await;
    let password = format!("/servers/{server}/sftp/password");
    done(&send(&fleet, Method::POST, &ada, &password).await);
    assert_status(&fleet.panel.logout(&ada.token).await, 204);
    let path = format!("/admin/users/{}/sessions", ada.id);
    let mut log = Log::new(&fleet.pool).await;

    done(&send(&fleet, Method::DELETE, &fleet.admin, &path).await);

    let by = user_by(&fleet.admin);
    let them = person(ada.id);
    log.one("user.sessions_end", "admin", None, by, them, json!({}))
        .await;
    assert_eq!(fleet.count("sftp_credentials").await, 0);
}

/// The entries that need a real host; the others are in the test below this one.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
#[ignore = "needs MariaDB and MySQL"]
async fn mysql_databases_and_their_hosts(pool: PgPool) {
    let world = hosts::World::new(&pool).await;
    let fleet = &world.fleet;
    let admin = fleet.admin.clone();
    let by = user_by(&admin);
    let mut log = Log::new(&fleet.pool).await;
    for engine in hosts::ENGINES {
        let server = hosts::Server::claim(engine).await;
        let body = server.host_body("db", server.port, engine.tls);
        let host = world.add_host(&body).await;
        let about = Some(("database_host", Some(host)));
        log.one("database_host.create", "admin", None, by, about, json!({}))
            .await;
        let path = format!("/admin/database-hosts/{host}");
        done(&patch(fleet, &admin, &path, &json!({ "name": "other" })).await);
        log.one("database_host.update", "admin", None, by, about, json!({}))
            .await;

        let on = Some(("server", Some(world.server)));
        let databases = world.databases();
        let reply = world.make(&databases, "shop").await;
        let made = done(&reply);
        let name = made["name"].clone();
        let details = json!({ "name": name });
        let row = log
            .one(
                "database.create",
                "server",
                Some("data"),
                by,
                on,
                details.clone(),
            )
            .await;
        let id = uuid(&made["id"]);
        let password = format!("{databases}/{id}/password");
        let shown = fleet.read(&password).await;
        let viewed = log
            .one(
                "database.password_view",
                "server",
                Some("data"),
                by,
                on,
                details.clone(),
            )
            .await;
        let renewed = done(&send(fleet, Method::POST, &admin, &password).await);
        let changed = log
            .one(
                "database.password",
                "server",
                Some("data"),
                by,
                on,
                details.clone(),
            )
            .await;
        let file = format!("/api/v1{databases}/{id}/export");
        let call = Call::get(&file).session(&admin.token);
        assert_status(&fleet.panel.send(call).await, 200);
        log.one(
            "database.export",
            "server",
            Some("data"),
            by,
            on,
            details.clone(),
        )
        .await;
        let file = format!("/api/v1{databases}/{id}/import");
        let call = Call::new(Method::POST, &file)
            .origin(ORIGIN)
            .session(&admin.token)
            .body(b"SELECT 1;".to_vec());
        assert_status(&fleet.panel.send(call).await, 200);
        log.one(
            "database.import",
            "server",
            Some("data"),
            by,
            on,
            details.clone(),
        )
        .await;
        for (row, reply) in [(row, &shown), (viewed, &shown), (changed, &renewed)] {
            let secret = reply["password"].as_str().expect("a password");
            assert!(!row.to_string().contains(secret), "{row}");
        }

        let body = json!({ "name": name });
        let database = format!("{databases}/{id}");
        let reply = fleet
            .request(Method::DELETE, &database, Some(&admin), Some(&body))
            .await;
        assert_status(&reply, 204);
        log.one("database.delete", "server", Some("data"), by, on, details)
            .await;
        world.no_rows_left().await;
        done(&send(fleet, Method::DELETE, &admin, &path).await);
        log.one("database_host.delete", "admin", None, by, about, json!({}))
            .await;
        server.release().await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn database_limits_and_what_is_done_without_a_host(pool: PgPool) {
    let world = hosts::World::new(&pool).await;
    let fleet = &world.fleet;
    let admin = fleet.admin.clone();
    let by = user_by(&admin);
    let host = hosts::dead_host(fleet, "db", None).await;
    let id = Uuid::now_v7();
    let sealed = fleet
        .state
        .secret_key()
        .expect("key")
        .seal(id, b"the-password")
        .expect("sealed");
    sqlx::query(
        "INSERT INTO databases (id, server_id, host_id, name, username, password, connect_from, \
                                status) \
         VALUES ($1, $2, $3, 'd', 'u', $4, '%', 'ready')",
    )
    .bind(id)
    .bind(world.server)
    .bind(host)
    .bind(sealed)
    .execute(&fleet.pool)
    .await
    .expect("insert a database");
    let mut log = Log::new(&fleet.pool).await;
    let on = Some(("server", Some(world.server)));
    let details = json!({ "name": "d" });

    let settings = format!("/servers/{}/database-settings", world.server);
    done(&patch(fleet, &admin, &settings, &json!({ "limit": 2 })).await);
    log.one(
        "database.settings",
        "server",
        Some("data"),
        by,
        on,
        json!({ "limit": 2 }),
    )
    .await;
    assert_status(
        &patch(fleet, &admin, &settings, &json!({ "limit": 101 })).await,
        422,
    );
    log.nothing("a limit that is refused").await;

    let database = format!("{}/{id}", world.databases());
    let password = format!("{database}/password");
    assert_eq!(fleet.read(&password).await["password"], "the-password");
    let row = log
        .one(
            "database.password_view",
            "server",
            Some("data"),
            by,
            on,
            details.clone(),
        )
        .await;
    assert!(!row.to_string().contains("the-password"), "{row}");
    // The host takes no new password, so there is nothing to record.
    assert_status(&send(fleet, Method::POST, &admin, &password).await, 503);
    log.nothing("a password that did not change").await;
    assert_status(&world.make(&world.databases(), "more").await, 503);
    log.nothing("a database that was not made").await;

    let body = json!({ "name": "d" });
    let reply = fleet
        .request(Method::DELETE, &database, Some(&admin), Some(&body))
        .await;
    assert_status(&reply, 204);
    log.one("database.delete", "server", Some("data"), by, on, details)
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn backups_of_a_server(pool: PgPool) {
    let world = World::new(&pool).await;
    let (fleet, owner) = (&world.fleet, &world.owner);
    let server = world.server;
    let by = user_by(owner);
    let it = Some(("server", Some(server)));
    let data = Some("data");
    let backups = format!("/servers/{server}/backups");
    let mut log = Log::new(&fleet.pool).await;

    let named = json!({ "name": "one" });
    let reply = done(&fleet.post(owner, &backups, &named).await);
    let id = uuid(&reply["backup"]["id"]);
    let one = format!("{backups}/{id}");
    log.one("backup.create", "server", data, by, it, named.clone())
        .await;
    assert_status(&fleet.post(owner, &backups, &named).await, 409);
    log.nothing("a backup that was refused").await;
    world.node.put(&id.to_string(), b"archive".to_vec());
    let archive = made(b"archive", Vec::new());
    world.node.made(id, server, archive).await;
    fleet.job_status(id, "succeeded").await;

    done(&patch(fleet, owner, &one, &json!({ "name": "two" })).await);
    let details = json!({ "name": "two" });
    log.one("backup.update", "server", data, by, it, details.clone())
        .await;
    done(&patch(fleet, owner, &one, &json!({ "locked": true })).await);
    let locked = json!({ "name": "two", "locked": true });
    log.one("backup.update", "server", data, by, it, locked)
        .await;
    done(
        &patch(
            fleet,
            owner,
            &one,
            &json!({ "name": "two", "locked": true }),
        )
        .await,
    );
    log.nothing("a backup saved as it was").await;
    assert_status(&delete(fleet, owner, &one).await, 409);
    log.nothing("deleting a locked backup").await;

    assert_status(&fleet.get(owner, &format!("{one}/content")).await, 200);
    log.one("backup.download", "server", data, by, it, details.clone())
        .await;

    done(&fleet.power(owner, server, "stop").await);
    world.node.report(server, State::Offline).await;
    fleet.server_state(server, "offline").await;
    log.fresh().await;
    let name = json!({ "name": "smp" });
    let restore = format!("{one}/restore");
    let job = uuid(&done(&fleet.post(owner, &restore, &name).await)["job"]["id"]);
    log.one("backup.restore", "server", data, by, it, details.clone())
        .await;
    assert_status(&fleet.post(owner, &restore, &name).await, 409);
    log.nothing("a second restore").await;
    world.node.job(job, server, 100, true, "").await;
    fleet.job_status(job, "succeeded").await;

    let three = json!({ "name": "three" });
    let reply = done(&fleet.post(owner, &backups, &three).await);
    log.one("backup.create", "server", data, by, it, three.clone())
        .await;
    let cancel = format!("{backups}/{}/cancel", uuid(&reply["backup"]["id"]));
    done(&send(fleet, Method::POST, owner, &cancel).await);
    log.one("backup.cancel", "server", data, by, it, three)
        .await;

    done(&patch(fleet, owner, &one, &json!({ "locked": false })).await);
    let unlocked = json!({ "name": "two", "locked": false });
    log.one("backup.update", "server", data, by, it, unlocked)
        .await;
    done(&delete(fleet, owner, &one).await);
    log.one("backup.delete", "server", data, by, it, details)
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn storage_for_backups_and_its_use(pool: PgPool) {
    let world = World::new(&pool).await;
    let (fleet, admin) = (&world.fleet, &world.fleet.admin);
    let s3 = FakeS3::start().await;
    let by = user_by(admin);
    let all = "/admin/backup-storage";
    let mut log = Log::new(&fleet.pool).await;

    let id = uuid(&done(&fleet.post(admin, all, &s3.body("s3")).await)["id"]);
    let it = Some(("backup_storage", Some(id)));
    log.one("backup_storage.create", "admin", None, by, it, json!({}))
        .await;
    assert_status(&fleet.post(admin, all, &s3.body("s3")).await, 409);
    log.nothing("storage of a name that is taken").await;
    let one = format!("{all}/{id}");
    done(&patch(fleet, admin, &one, &json!({ "name": "cellar" })).await);
    let row = log
        .one("backup_storage.update", "admin", None, by, it, json!({}))
        .await;
    assert_eq!(row["target_name"], "cellar", "{row}");

    let server = Some(("server", Some(world.server)));
    let settings = format!("/servers/{}/backup-settings", world.server);
    let data = Some("data");
    assert_eq!(fleet.read(&settings).await["limit"], 3, "the default");
    let both = json!({ "storage_id": id, "limit": 4 });
    done(&patch(fleet, admin, &settings, &both).await);
    let details = json!({ "storage": "cellar", "limit": 4 });
    log.one("backup.settings", "server", data, by, server, details)
        .await;
    done(&patch(fleet, admin, &settings, &both).await);
    log.nothing("settings saved unchanged").await;
    let own_disk = json!({ "storage_id": null });
    done(&patch(fleet, admin, &settings, &own_disk).await);
    let details = json!({ "storage": null });
    log.one("backup.settings", "server", data, by, server, details)
        .await;

    done(&delete(fleet, admin, &one).await);
    log.one("backup_storage.delete", "admin", None, by, it, json!({}))
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn domains_and_their_tokens(pool: PgPool) {
    let mut world = World::new(&pool).await;
    FakeCloudflare::start().await.serve(&mut world.fleet);
    let (fleet, admin, owner) = (&world.fleet, &world.fleet.admin, &world.owner);
    let mut log = Log::new(&fleet.pool).await;
    let server = Some(("server", Some(world.server)));
    let settings = Some("settings");

    for (who, list) in [
        (admin, "/admin/dns-credentials"),
        (owner, "/account/dns-credentials"),
    ] {
        let by = user_by(who);
        let id = domains::token(fleet, who, list).await;
        let it = Some(("dns_credential", Some(id)));
        log.one("dns_credential.create", "admin", None, by, it, json!({}))
            .await;
        let one = format!("{list}/{id}");
        done(&patch(fleet, who, &one, &json!({ "name": "other" })).await);
        log.one("dns_credential.update", "admin", None, by, it, json!({}))
            .await;
        done(&delete(fleet, who, &one).await);
        log.one("dns_credential.delete", "admin", None, by, it, json!({}))
            .await;
    }

    let by = user_by(admin);
    let credential = domains::token(fleet, admin, "/admin/dns-credentials").await;
    log.fresh().await;
    let body = json!({ "credential_id": credential, "zone_id": "zone-a" });
    let id = uuid(&done(&fleet.post(admin, "/admin/domains", &body).await)["id"]);
    let it = Some(("shared_domain", Some(id)));
    log.one("shared_domain.create", "admin", None, by, it, json!({}))
        .await;
    let one = format!("/admin/domains/{id}");
    done(&patch(fleet, admin, &one, &json!({ "per_server": 2 })).await);
    log.one("shared_domain.update", "admin", None, by, it, json!({}))
        .await;

    let by = user_by(owner);
    let names = format!("/servers/{}/domains", world.server);
    let body = json!({ "domain_id": id, "name": "smp", "kind": "address" });
    let made = uuid(&done(&fleet.post(owner, &names, &body).await)["id"]);
    let details = json!({ "hostname": "smp.example.com" });
    log.one(
        "domain.create",
        "server",
        settings,
        by,
        server,
        details.clone(),
    )
    .await;
    assert_status(&fleet.post(owner, &names, &body).await, 409);
    log.nothing("a name that is taken").await;
    done(&delete(fleet, owner, &format!("{names}/{made}")).await);
    log.one("domain.delete", "server", settings, by, server, details)
        .await;

    let deadline = Instant::now() + SOON;
    while fleet.count("server_domains").await > 0 {
        assert!(Instant::now() < deadline, "the row stays");
        sleep(std::time::Duration::from_millis(20)).await;
    }
    done(&delete(fleet, admin, &one).await);
    log.one(
        "shared_domain.delete",
        "admin",
        None,
        user_by(admin),
        it,
        json!({}),
    )
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn mod_sources(pool: PgPool) {
    let mut world = World::new(&pool).await;
    FakeSources::start().await.serve(&mut world.fleet);
    let (fleet, admin) = (&world.fleet, &world.fleet.admin);
    let by = user_by(admin);
    let mut log = Log::new(&fleet.pool).await;
    let row = |source: &'static str| {
        let pool = fleet.pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>("SELECT id FROM integrations WHERE source = $1")
                .bind(source)
                .fetch_one(&pool)
                .await
                .expect("the row")
        }
    };
    let curseforge = Some(("integration", Some(row("curseforge").await)));
    let one = "/admin/integrations/curseforge";
    let body = json!({ "key": content::KEY, "enabled": true });
    done(&patch(fleet, admin, one, &body).await);
    let details = json!({ "enabled": true, "key": "set" });
    log.one("integration.update", "admin", None, by, curseforge, details)
        .await;
    done(&patch(fleet, admin, one, &json!({ "key": null })).await);
    let details = json!({ "enabled": false, "key": "removed" });
    log.one("integration.update", "admin", None, by, curseforge, details)
        .await;

    // What changes nothing, and a test, are not recorded.
    done(&patch(fleet, admin, one, &json!({ "enabled": false })).await);
    let test = "/admin/integrations/modrinth/test";
    done(&fleet.post(admin, test, &json!({})).await);
    done(
        &patch(
            fleet,
            admin,
            "/admin/integrations",
            &json!({ "backup_first": true }),
        )
        .await,
    );
    log.nothing("no change").await;

    let settings = Some(("integration", Some(Uuid::nil())));
    let body = json!({ "members_may_install": false, "backup_first": false });
    done(&patch(fleet, admin, "/admin/integrations", &body).await);
    log.one("integration.update", "admin", None, by, settings, body)
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn notification_targets(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let mut log = Log::new(&fleet.pool).await;
    let people = [
        (&fleet.admin, "/admin/notifications"),
        (&world.owner, "/account/notifications"),
    ];
    for (user, all) in people {
        let by = user_by(user);
        let body = json!({
            "name": "chat",
            "channel": "discord",
            "address": "https://discord.com/api/webhooks/1/token",
            "events": ["disk.low"],
        });
        let id = uuid(&done(&fleet.post(user, all, &body).await)["id"]);
        let it = Some(("notification_target", Some(id)));
        let details = json!({ "channel": "discord" });
        log.one(
            "notification.create",
            "admin",
            None,
            by,
            it,
            details.clone(),
        )
        .await;
        let one = format!("{all}/{id}");
        done(&patch(fleet, user, &one, &json!({ "name": "room" })).await);
        let row = log
            .one(
                "notification.update",
                "admin",
                None,
                by,
                it,
                details.clone(),
            )
            .await;
        assert_eq!(row["target_name"], "room", "{row}");
        done(&delete(fleet, user, &one).await);
        log.one("notification.delete", "admin", None, by, it, details)
            .await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn schedules(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let owner = &world.owner;
    let by = user_by(owner);
    let it = Some(("server", Some(world.server)));
    let settings = Some("settings");
    let all = format!("/servers/{}/schedules", world.server);
    let mut log = Log::new(&fleet.pool).await;

    let body = json!({
        "name": "nightly", "cron": "0 4 * * *", "time_zone": "UTC", "enabled": true,
        "tasks": [{ "kind": "command", "value": "save-all", "delay_seconds": 3600 }]
    });
    let made = fleet.post(owner, &all, &body).await;
    let one = format!("{all}/{}", uuid(&assert_status(&made, 201).json()["id"]));
    let details = json!({ "name": "nightly" });
    log.one(
        "schedule.create",
        "server",
        settings,
        by,
        it,
        details.clone(),
    )
    .await;

    done(&patch(fleet, owner, &one, &json!({ "name": "nightly" })).await);
    log.nothing("changing nothing").await;
    done(&patch(fleet, owner, &one, &json!({ "enabled": false })).await);
    let paused = json!({ "name": "nightly", "enabled": false });
    log.one("schedule.update", "server", settings, by, it, paused)
        .await;

    let run = format!("{one}/run");
    done(&send(fleet, Method::POST, owner, &run).await);
    log.one("schedule.run", "server", settings, by, it, details.clone())
        .await;
    assert_status(&send(fleet, Method::POST, owner, &run).await, 409);
    log.nothing("running what is running").await;

    done(&send(fleet, Method::DELETE, owner, &one).await);
    log.one("schedule.delete", "server", settings, by, it, details)
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn addresses_are_recorded_without_the_address(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let smtp = email::set_up(&fleet).await;
    let mut log = Log::new(&fleet.pool).await;
    let (by, on) = (user_by(&ada), person(ada.id));

    let body = json!({ "email": "ada-new@example.test", "password": PASSWORD });
    assert_status(&put(&fleet, &ada, "/account/email", &body).await, 202);
    log.one("account.email", "admin", None, by, on, json!({}))
        .await;
    let token = smtp.wait(1).await.remove(0).token("confirm-email");
    let body = json!({ "token": token });
    let path = "/auth/email/confirm";
    done(&fleet.request(Method::POST, path, None, Some(&body)).await);
    log.one("auth.email_confirm", "sign_in", None, by, on, json!({}))
        .await;
    let path = format!("/admin/users/{}", ada.id);
    let body = json!({ "email": "ada-third@example.test" });
    assert_status(&patch(&fleet, &fleet.admin, &path, &body).await, 200);
    let by = user_by(&fleet.admin);
    log.one("user.email", "admin", None, by, on, json!({}))
        .await;
    assert_status(&patch(&fleet, &fleet.admin, &path, &body).await, 200);
    log.nothing("setting the address it has").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn email_ssh_keys_and_invites_to_servers_are_recorded(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let admin = &fleet.admin;
    let owner = &world.owner;
    create_user(&fleet.pool, "donor");
    sqlx::query(
        "UPDATE users SET password_hash = \
         (SELECT password_hash FROM users WHERE username = 'donor') WHERE id = $1",
    )
    .bind(owner.id)
    .execute(&fleet.pool)
    .await
    .expect("a password");
    let mut log = Log::new(&fleet.pool).await;
    let settings_of_panel = Some(("settings", None));

    let smtp = email::set_up(fleet).await;
    let (by, on) = (user_by(admin), settings_of_panel);
    log.one("settings.email", "admin", None, by, on, json!({}))
        .await;
    let body = email::settings_body(smtp.port);
    done(&put(fleet, admin, "/admin/email", &body).await);
    log.nothing("saving the same settings").await;

    let ask = |email: &str| {
        page(Method::POST, "/auth/password-reset/request", None).json(&json!({ "email": email }))
    };
    assert_status(&fleet.panel.send(ask("nobody@example.test")).await, 202);
    log.nothing("asking for an account that does not exist")
        .await;
    assert_status(&fleet.panel.send(ask("owner@example.test")).await, 202);
    let (by, on) = (("unknown", None), person(owner.id));
    log.one(
        "auth.password_reset_request",
        "sign_in",
        None,
        by,
        on,
        json!({}),
    )
    .await;

    let body = ssh_keys::key_request("laptop", &ssh_keys::line(7));
    let reply = fleet.post(owner, "/account/ssh-keys", &body).await;
    let id = uuid(&assert_status(&reply, 201).json()["id"]);
    let (by, on) = (user_by(owner), Some(("ssh_key", Some(id))));
    let row = log
        .one("ssh_key.create", "key", None, by, on, json!({}))
        .await;
    assert_eq!(row["target_name"], "laptop", "{row}");
    let path = format!("/account/ssh-keys/{id}");
    done(&send(fleet, Method::DELETE, owner, &path).await);
    log.one("ssh_key.delete", "key", None, by, on, json!({}))
        .await;

    let area = Some("settings");
    let invites = format!("/servers/{}/member-invites", world.server);
    let body = json!({ "email": "guest@example.test", "permissions": ["console.read"] });
    assert_status(&fleet.post(owner, &invites, &body).await, 202);
    let open = fleet.get(owner, &invites).await.json();
    let invite = uuid(&open[0]["id"]);
    let on = Some(("invite", Some(invite)));
    let details = json!({ "added": ["console.read"] });
    let row = log
        .one("member.invite", "server", area, by, on, details)
        .await;
    assert_eq!(row["target_name"], "guest@example.test", "{row}");
    let path = format!("{invites}/{invite}");
    done(&send(fleet, Method::DELETE, owner, &path).await);
    log.one("member.invite_withdraw", "server", area, by, on, json!({}))
        .await;

    done(&send(fleet, Method::DELETE, admin, "/admin/email").await);
    let (by, on) = (user_by(admin), settings_of_panel);
    log.one("settings.email_off", "admin", None, by, on, json!({}))
        .await;
    done(&send(fleet, Method::DELETE, admin, "/admin/email").await);
    log.nothing("turning email off twice").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ports_settings_and_mounts(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    sqlx::query("UPDATE nodes SET mounts = '{/srv/maps}' WHERE id = $1")
        .bind(node.id)
        .execute(&fleet.pool)
        .await
        .expect("the node's directories");
    let server = fleet.offline(&node, "smp").await.server;
    fleet.user("next").await;
    let next: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE username = 'next'")
        .fetch_one(&fleet.pool)
        .await
        .expect("next");
    let admin = &fleet.admin;
    let by = user_by(admin);
    let it = Some(("server", Some(server)));
    let settings = Some("settings");
    let path = format!("/servers/{server}");
    let admin_path = format!("/admin/servers/{server}");
    let mut log = Log::new(&fleet.pool).await;

    let ports = format!("{path}/ports");
    let made = done(&fleet.post(admin, &ports, &json!({})).await);
    let port = json!({ "port": made["port"] });
    log.one("network.add", "server", settings, by, it, port.clone())
        .await;
    let one = format!("{ports}/{}", uuid(&made["id"]));
    let note = json!({ "note": "voice" });
    done(&patch(&fleet, admin, &one, &note).await);
    log.one("network.update", "server", settings, by, it, port.clone())
        .await;
    done(&patch(&fleet, admin, &one, &note).await);
    log.nothing("a note that stayed").await;
    done(&send(&fleet, Method::DELETE, admin, &one).await);
    log.one("network.remove", "server", settings, by, it, port)
        .await;
    let limit = json!({ "limit": 3 });
    let network = format!("{path}/network-settings");
    done(&patch(&fleet, admin, &network, &limit).await);
    log.one(
        "network.settings",
        "server",
        settings,
        by,
        it,
        limit.clone(),
    )
    .await;
    done(&patch(&fleet, admin, &network, &limit).await);
    log.nothing("a limit that stayed").await;

    let name = json!({ "name": "renamed" });
    done(&patch(&fleet, admin, &path, &name).await);
    let from = json!({ "from": "smp" });
    log.one("server.rename", "server", settings, by, it, from)
        .await;
    done(&patch(&fleet, admin, &path, &name).await);
    log.nothing("a name that stayed").await;
    let body = json!({ "owner_id": next, "limits": { "cpu_percent": 50 }, "tags": ["eu"] });
    done(&patch(&fleet, admin, &admin_path, &body).await);
    let details = json!({ "owner": "next", "limits": { "cpu_percent": 50 }, "tags": ["eu"] });
    log.one("server.settings", "server", settings, by, it, details)
        .await;
    done(&patch(&fleet, admin, &admin_path, &body).await);
    log.nothing("settings that stayed").await;
    for (what, action) in [
        ("suspend", "server.suspend"),
        ("unsuspend", "server.unsuspend"),
    ] {
        let to = format!("{admin_path}/{what}");
        done(&send(&fleet, Method::POST, admin, &to).await);
        log.one(action, "server", settings, by, it, json!({})).await;
        done(&send(&fleet, Method::POST, admin, &to).await);
        log.nothing("a suspension that stayed").await;
    }

    let body = json!({
        "name": "maps", "source": "/srv/maps", "target": "/data", "node_ids": [node.id]
    });
    let mount = uuid(&done(&fleet.post(admin, "/admin/mounts", &body).await)["id"]);
    let on = Some(("mount", Some(mount)));
    log.one("mount.create", "admin", None, by, on, json!({}))
        .await;
    let one = format!("/admin/mounts/{mount}");
    done(&patch(&fleet, admin, &one, &json!({ "read_only": false })).await);
    log.one("mount.update", "admin", None, by, on, json!({}))
        .await;
    done(&patch(&fleet, admin, &one, &json!({ "read_only": false })).await);
    log.nothing("a mount that stayed").await;
    let of_server = format!("{admin_path}/mounts");
    let body = json!({ "mount_ids": [mount] });
    done(&put(&fleet, admin, &of_server, &body).await);
    let names = json!({ "mounts": ["maps"] });
    log.one("server.mounts", "server", settings, by, it, names)
        .await;
    done(&put(&fleet, admin, &of_server, &body).await);
    log.nothing("mounts that stayed").await;
    done(&put(&fleet, admin, &of_server, &json!({ "mount_ids": [] })).await);
    log.one(
        "server.mounts",
        "server",
        settings,
        by,
        it,
        json!({ "mounts": [] }),
    )
    .await;
    done(&send(&fleet, Method::DELETE, admin, &one).await);
    log.one("mount.delete", "admin", None, by, on, json!({}))
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sleep_settings(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("alpha").await;
    let server = fleet.offline(&node, "one").await.server;
    let mut log = Log::new(&fleet.pool).await;
    let body = json!({ "after_minutes": 30 });
    let path = format!("/servers/{server}/sleep");
    let reply = fleet
        .request(Method::PUT, &path, Some(&fleet.admin), Some(&body))
        .await;
    assert_eq!(reply.status, 200, "{reply:?}");
    let by = ("user", Some(fleet.admin.id));
    let it = Some(("server", Some(server)));
    log.one("server.sleep", "server", Some("settings"), by, it, body)
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn resource_alerts(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("alpha").await;
    let server = fleet.offline(&node, "one").await.server;
    let mut log = Log::new(&fleet.pool).await;
    let by = ("user", Some(fleet.admin.id));
    let it = Some(("server", Some(server)));
    let path = format!("/servers/{server}/alerts");
    let body = json!({ "metric": "cpu", "percent": 90, "minutes": 5, "enabled": true });
    let reply = fleet.post(&fleet.admin, &path, &body).await;
    let one = format!("{path}/{}", uuid(&assert_status(&reply, 201).json()["id"]));
    let details = json!({ "metric": "cpu", "percent": 90, "minutes": 5 });
    log.one("alert.create", "server", Some("settings"), by, it, details)
        .await;
    let change = json!({ "percent": 80 });
    for _ in 0..2 {
        let reply = fleet
            .request(Method::PATCH, &one, Some(&fleet.admin), Some(&change))
            .await;
        assert_eq!(reply.status, 200, "{reply:?}");
    }
    let details = json!({ "metric": "cpu", "percent": 80, "minutes": 5 });
    log.one(
        "alert.update",
        "server",
        Some("settings"),
        by,
        it,
        details.clone(),
    )
    .await;
    done(&send(&fleet, Method::DELETE, &fleet.admin, &one).await);
    log.one("alert.delete", "server", Some("settings"), by, it, details)
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_import_from_another_host(pool: PgPool) {
    let world = World::new(&pool).await;
    let (fleet, server, owner) = (&world.fleet, world.server, &world.owner);
    done(&fleet.power(owner, server, "stop").await);
    world.node.report(server, State::Offline).await;
    fleet.server_state(server, "offline").await;
    let mut log = Log::new(&fleet.pool).await;
    let body = json!({ "host": "files.example.com", "port": 22, "username": "a", "password": "b",
                       "fingerprint": HOST_KEY, "name": "smp" });
    let path = format!("/servers/{server}/import");
    done(&fleet.post(owner, &path, &body).await);
    let it = Some(("server", Some(server)));
    let host = json!({ "host": "files.example.com" });
    log.one(
        "server.import",
        "server",
        Some("settings"),
        user_by(owner),
        it,
        host,
    )
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_moved_to_another_node(pool: PgPool) {
    let world = World::new(&pool).await;
    let (fleet, server) = (&world.fleet, world.server);
    let admin = &fleet.admin;
    let paris = FileNode::join(fleet, world.port, "paris-01").await;
    fleet.allocate(paris.id, "25640-25649").await;
    done(&fleet.power(&world.owner, server, "stop").await);
    world.node.report(server, State::Offline).await;
    fleet.server_state(server, "offline").await;
    let it = Some(("server", Some(server)));
    let settings = Some("settings");
    let nodes = json!({ "from": "london-01", "to": "paris-01" });
    let mut log = Log::new(&fleet.pool).await;

    let path = format!("/servers/{server}/move");
    let body = json!({ "node_id": paris.id });
    done(&fleet.post(admin, &path, &body).await);
    log.one(
        "server.move",
        "server",
        settings,
        user_by(admin),
        it,
        nodes.clone(),
    )
    .await;
    assert_status(&fleet.post(admin, &path, &body).await, 409);
    log.nothing("a second move").await;
    let cancel = format!("{path}/cancel");
    done(&send(fleet, Method::POST, admin, &cancel).await);
    let system: By = ("system", None);
    log.one("server.move_failed", "server", settings, system, it, nodes)
        .await;
    assert_status(&send(fleet, Method::POST, admin, &cancel).await, 409);
    log.nothing("a cancel with nothing to stop").await;

    // A copy is recorded on the server it is of and on the new one.
    let path = format!("/servers/{server}/clone");
    let body = json!({ "name": "copy" });
    let made = done(&fleet.post(admin, &path, &body).await);
    let rows = log.fresh().await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    for id in [json!(server), made["server"]["id"].clone()] {
        let row = rows
            .iter()
            .find(|row| row["target_id"] == id)
            .expect("a row for each");
        assert_eq!(row["action"], "server.clone", "{row}");
        assert_eq!(row["area"], "settings", "{row}");
        assert_eq!(row["actor_id"], json!(admin.id), "{row}");
        assert_eq!(row["details"], json!({ "from": "smp", "to": "copy" }));
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_migration_from_another_panel(pool: PgPool) {
    let world = Copying::new(&pool).await;
    let source = Ptero::start(&[(1, &[25640])]).await;
    let mut log = Log::new(&pool).await;
    let by = user_by(&world.fleet.admin);

    let id = world.connected(&source).await;
    let on = Some(("settings", Some(id)));
    let details = json!({ "host": "127.0.0.1" });
    log.one("migration.connect", "admin", None, by, on, details)
        .await;

    assert_status(&world.ask(id, &[1]).await, 202);
    world.import(1).await;
    let rows = log.fresh().await;
    let actions: Vec<&str> = rows
        .iter()
        .filter_map(|row| row["action"].as_str())
        .collect();
    let made = |action: &str| rows.iter().filter(|row| row["action"] == action).count();
    // Its owner and its member.
    assert_eq!(made("user.migrate"), 2, "{actions:?}");
    assert_eq!(made("template.create"), 1, "{actions:?}");
    let created = rows
        .iter()
        .find(|row| row["action"] == "server.create")
        .expect("the server's");
    assert_eq!(created["area"], "settings", "{created}");
    assert_eq!(
        created["details"],
        json!({ "from": "127.0.0.1" }),
        "{created}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_the_game_tools_do(pool: PgPool) {
    let mut world = World::new(&pool).await;
    crate::game::mclogs(&mut world).await;
    world.node.script(|script| script.tree = true);
    world.node.put("logs/latest.log", "a line\n");
    world.node.put("server.properties", "motd=x\n");
    world.node.put(
        "usercache.json",
        r#"[{"name":"Steve","uuid":"00000000-0000-0000-0000-000000000001"}]"#,
    );
    world.node.put("world/level.dat", "x");
    world.node.put("up.zip", "x");
    let (server, by) = (world.server, user_by(&world.owner));
    let it = Some(("server", Some(server)));
    let (console, files) = (Some("console"), Some("files"));
    let mut log = Log::new(&world.fleet.pool).await;
    let send = async |world: &World, method: Method, rest: &str, body: Option<Value>| {
        let mut call = Call::new(method, &world.at(rest))
            .origin(ORIGIN)
            .session(&world.owner.token);
        if let Some(body) = &body {
            call = call.json(body);
        }
        done(&world.fleet.panel.send(call).await)
    };

    for (action, recorded) in [
        ("kick", "player.kick"),
        ("ban", "player.ban"),
        ("unban", "player.unban"),
        ("op", "player.op"),
        ("deop", "player.deop"),
        ("whitelist", "player.whitelist"),
        ("unwhitelist", "player.unwhitelist"),
        ("message", "player.message"),
        ("teleport", "player.teleport"),
    ] {
        let body = json!({ "action": action, "player": "Steve", "reason": "why", "to": "Alex" });
        send(&world, Method::POST, "/players/actions", Some(body)).await;
        let details = json!({ "player": "Steve" });
        log.one(recorded, "server", console, by, it, details).await;
    }
    let body = json!({ "enabled": true });
    send(
        &world,
        Method::PATCH,
        "/players/whitelist",
        Some(body.clone()),
    )
    .await;
    log.one("player.whitelist", "server", console, by, it, body)
        .await;
    let body = json!({ "path": "/logs/latest.log" });
    send(&world, Method::POST, "/logs/share", Some(body.clone())).await;
    log.one("log.share", "server", files, by, it, body).await;

    let stopped = world.fleet.power(&world.owner, server, "stop").await;
    assert_eq!(stopped.status, 202, "{stopped:?}");
    world
        .node
        .report(server, kurogane_core::lifecycle::State::Offline)
        .await;
    world.fleet.server_state(server, "offline").await;
    log.fresh().await;

    let named = json!({ "name": "world" });
    send(&world, Method::POST, "/worlds/use", Some(named.clone())).await;
    // Writing `server.properties` is part of it, not an entry of its own.
    log.one("world.use", "server", files, by, it, named).await;
    let body = json!({ "path": "/world", "name": "world", "dimension": "minecraft:overworld" });
    world.node.put("world/region/r.0.0.mca", "x");
    send(&world, Method::POST, "/worlds/reset", Some(body)).await;
    let details = json!({ "name": "world", "dimension": "minecraft:overworld" });
    log.one("world.reset", "server", files, by, it, details)
        .await;
    let rest = "/config/file?path=%2Fserver.properties";
    let call = Call::new(Method::GET, &world.at(rest)).session(&world.owner.token);
    let tag = world.fleet.panel.send(call).await.headers["etag"].clone();
    let call = Call::new(Method::PATCH, &world.at(rest))
        .origin(ORIGIN)
        .session(&world.owner.token)
        .header("if-match", tag.to_str().expect("text"))
        .json(&json!({ "changes": [{ "key": ["motd"], "value": "secret words" }] }));
    done(&world.fleet.panel.send(call).await);
    let details = json!({ "path": "/server.properties", "keys": ["motd"] });
    log.one("config.update", "server", files, by, it, details)
        .await;

    let call = Call::new(Method::PUT, &world.at("/icon"))
        .origin(ORIGIN)
        .session(&world.owner.token)
        .header("content-type", "image/png")
        .body(crate::game::png(64, 64));
    done(&world.fleet.panel.send(call).await);
    log.one("icon.update", "server", files, by, it, json!({}))
        .await;
    send(&world, Method::DELETE, "/icon", None).await;
    log.one("icon.remove", "server", files, by, it, json!({}))
        .await;
    // Last, since its job stays open here and nothing may change files meanwhile.
    let body = json!({ "path": "/up.zip", "name": "new" });
    send(&world, Method::POST, "/worlds/import", Some(body)).await;
    let details = json!({ "name": "new" });
    log.one("world.import", "server", files, by, it, details)
        .await;
}

/// The one new entry with this action, among what a change records beside it.
async fn entry(log: &mut Log, action: &str) -> Value {
    let deadline = Instant::now() + SOON;
    let mut found = Vec::new();
    while found.is_empty() {
        assert!(Instant::now() < deadline, "{action} was not recorded");
        sleep(std::time::Duration::from_millis(20)).await;
        found = log.fresh().await;
        found.retain(|row| row["action"] == action);
    }
    assert_eq!(found.len(), 1, "{action}: {found:?}");
    found.remove(0)
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn changes_of_a_server(pool: PgPool) {
    let world = changes::world(&pool).await;
    let server = world.server;
    let owner = world.owner.clone();
    let mut log = Log::new(&world.fleet.pool).await;
    let is = |row: &Value, by: (&str, Option<Uuid>), details: Value| {
        assert_eq!(row["area"], "settings", "{row}");
        assert_eq!(row["actor_kind"], by.0, "{row}");
        assert_eq!(row["actor_id"], json!(by.1), "{row}");
        assert_eq!(row["target_kind"], "server", "{row}");
        assert_eq!(row["target_id"], json!(server), "{row}");
        assert_eq!(row["server_id"], json!(server), "{row}");
        assert_eq!(row["details"], details, "{row}");
    };
    let person = ("user", Some(owner.id));

    let id = changes::begin(&world).await;
    let asked = entry(&mut log, "software.change").await;
    is(
        &asked,
        person,
        json!({ "kind": "purpur", "version": "1.20.1" }),
    );

    changes::stopped(&world, id).await;
    changes::backed_up(&world, id).await;
    changes::installed(&world, id, State::InstallFailed).await;
    changes::change(&world, id, "failed").await;
    let failed = entry(&mut log, "change.failed").await;
    is(&failed, ("system", None), json!({}));

    let path = format!("/servers/{server}/changes/{id}/rollback");
    done_with(&world.fleet.post(&owner, &path, &json!({})).await, 202);
    let rolled = entry(&mut log, "change.rollback").await;
    is(&rolled, person, json!({ "title": "Purpur 1.20.1" }));

    let restore = world.node.backup_request("restore", 1).await;
    let job = restore.id.parse().expect("a job");
    world.node.job(job, server, 100, true, "").await;
    changes::started_again(&world, 2).await;
    changes::change(&world, id, "rolled_back").await;
    world.fleet.server_state(server, "running").await;
    log.fresh().await;

    let second = changes::begin(&world).await;
    changes::change(&world, second, "stopping").await;
    let path = format!("/servers/{server}/changes/{second}/cancel");
    done_with(&world.fleet.post(&owner, &path, &json!({})).await, 204);
    let cancelled = entry(&mut log, "change.cancel").await;
    is(&cancelled, person, json!({}));
}

/// The actions of `docs/api/extensions.md`.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn extensions(pool: PgPool) {
    use crate::extensions::{approve, manifest, package, says, upload};

    let fleet = Fleet::start(&pool).await;
    let admin = &fleet.admin;
    let by = user_by(admin);
    let it = Some(("extension", None));
    let mut wanted = manifest("tool", &["storage"]);
    wanted["settings"] =
        json!([{ "key": "greeting", "label": "Greeting", "kind": "text", "default": "hi" }]);
    let zip = package(&wanted, &says("{\"ok\":1}"));
    let mut log = Log::new(&fleet.pool).await;
    let inspection = done(&upload(&fleet, admin, zip.clone()).await);
    log.nothing("reading a package").await;

    let installed = json!({ "extension": "tool", "version": "1.0.0", "grants": ["storage"] });
    approve(&fleet, &inspection).await;
    let row = log
        .one(
            "extension.install",
            "admin",
            None,
            by,
            it,
            installed.clone(),
        )
        .await;
    assert_eq!(row["target_name"], "Test tool");
    let inspection = done(&upload(&fleet, admin, zip).await);
    approve(&fleet, &inspection).await;
    log.one("extension.update", "admin", None, by, it, installed)
        .await;

    let one = "/admin/extensions/tool";
    let change = json!({ "settings": { "greeting": "secret words" }, "enabled": true });
    done(&patch(&fleet, admin, one, &change).await);
    let named = json!({ "extension": "tool", "settings": ["greeting"] });
    log.one("extension.settings", "admin", None, by, it, named)
        .await;
    done(&patch(&fleet, admin, one, &change).await);
    log.nothing("changing nothing").await;
    let of = json!({ "extension": "tool" });
    done(&patch(&fleet, admin, one, &json!({ "enabled": false })).await);
    log.one("extension.disable", "admin", None, by, it, of.clone())
        .await;
    done(&patch(&fleet, admin, one, &json!({ "enabled": true })).await);
    log.one("extension.enable", "admin", None, by, it, of.clone())
        .await;
    done(&delete(&fleet, admin, one).await);
    log.one("extension.remove", "admin", None, by, it, of).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_test_vote_is_recorded_without_its_token(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    node.answer_ports(PortAnswer::default());
    let question = json!({ "call": "votifier.test", "port": FIRST_PORT, "token": "a-token",
                           "username": "Steve", "service": "Test" });
    let manifest = extensions::manifest("voter", &["server.votifier"]);
    let zip = extensions::package(&manifest, &extensions::asks(&question));
    let inspection = extensions::upload(&fleet, &fleet.admin, zip).await;
    extensions::approve(&fleet, &assert_status(&inspection, 200).json()).await;
    let mut log = Log::new(&pool).await;

    let path = format!("/servers/{server}/extensions/voter/call");
    let body = json!({ "method": "run", "input": null });
    done(&fleet.post(&fleet.admin, &path, &body).await);
    let details = json!({ "port": FIRST_PORT, "player": "Steve", "service": "Test",
                          "extension": "voter" });
    log.one(
        "votifier.test",
        "server",
        Some("console"),
        user_by(&fleet.admin),
        Some(("server", Some(server))),
        details,
    )
    .await;
}

/// The actions of `docs/api/status-page.md`.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_public_status_page(pool: PgPool) {
    use crate::extensions::{approve, manifest, package, puppet, upload};

    let fleet = Fleet::start(&pool).await;
    let zip = package(&manifest("status-page", &["status"]), &puppet());
    let inspection = done(&upload(&fleet, &fleet.admin, zip).await);
    approve(&fleet, &inspection).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let mut log = Log::new(&fleet.pool).await;
    let path = "/admin/extensions/status-page/call";
    let ask = async |input: Value| {
        let body = json!({ "method": "run", "input": input });
        done(&fleet.post(&fleet.admin, path, &body).await)["result"]["ok"].clone()
    };
    let by = user_by(&fleet.admin);
    let it = Some(("extension", None));

    let settings = json!({ "call": "status.set", "on": true, "title": "Status", "text": "",
                           "show_maintenance": false, "indexed": false });
    ask(settings.clone()).await;
    let details = json!({ "extension": "status-page", "on": true });
    let row = log
        .one("status.settings", "admin", None, by, it, details)
        .await;
    assert_eq!(row["target_name"], "Test tool");
    ask(settings).await;
    log.nothing("changing nothing").await;

    let choice = json!({ "call": "status.set_servers",
                         "servers": [{ "id": server, "label": "Lobby" }] });
    ask(choice.clone()).await;
    let details = json!({ "extension": "status-page", "servers": 1 });
    log.one("status.servers", "admin", None, by, it, details)
        .await;
    ask(choice).await;
    log.nothing("choosing the same").await;

    let incident = ask(json!({ "call": "status.incident", "title": "Lag",
                               "state": "watching", "text": "Looking." }))
    .await;
    let details = json!({ "extension": "status-page", "incident": "Lag",
                          "state": "watching" });
    log.one("status.incident", "admin", None, by, it, details)
        .await;
    ask(json!({ "call": "status.remove_incident", "id": incident })).await;
    let details = json!({ "extension": "status-page", "incident": "Lag" });
    log.one("status.incident_remove", "admin", None, by, it, details)
        .await;
}

/// The actions of `docs/api/self-service.md`.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_budget(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let kim = fleet.user("kim").await;
    let mut log = Log::new(&fleet.pool).await;
    let path = format!("/admin/users/{}/budget", kim.id);
    let body = crate::budgets::budget(node.id, 1);
    let by = user_by(&fleet.admin);
    let them = Some(("user", Some(kim.id)));

    done(&put(&fleet, &fleet.admin, &path, &body).await);
    log.one("budget.set", "admin", None, by, them, body.clone())
        .await;
    done(&put(&fleet, &fleet.admin, &path, &body).await);
    log.nothing("the same budget").await;
    done(&send(&fleet, Method::DELETE, &fleet.admin, &path).await);
    log.one("budget.remove", "admin", None, by, them, body)
        .await;
    done(&send(&fleet, Method::DELETE, &fleet.admin, &path).await);
    log.nothing("no budget to remove").await;
}

/// The actions of `docs/api/private-networks.md`.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn private_networks(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    sqlx::query("UPDATE nodes SET private_networks = true WHERE id = $1")
        .bind(node.id)
        .execute(&fleet.pool)
        .await
        .expect("a daemon that knows them");
    let server = fleet.offline(&node, "smp").await.server;
    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    let admin = &fleet.admin;
    let by = user_by(admin);
    let it = Some(("server", Some(server)));
    let settings = Some("settings");
    let mut log = Log::new(&fleet.pool).await;

    let body = json!({ "name": "proxy", "node_id": node.id, "owner_id": owner.id });
    let network = uuid(&done(&fleet.post(admin, "/private-networks", &body).await)["id"]);
    let on = Some(("private_network", Some(network)));
    let named = json!({ "network": "proxy" });
    log.one("private_network.create", "admin", None, by, on, named)
        .await;
    let one = format!("/private-networks/{network}");
    let name = json!({ "name": "hub" });
    done(&patch(&fleet, admin, &one, &name).await);
    let named = json!({ "network": "hub" });
    log.one(
        "private_network.update",
        "admin",
        None,
        by,
        on,
        named.clone(),
    )
    .await;
    done(&patch(&fleet, admin, &one, &name).await);
    log.nothing("a name that stayed").await;

    let member = format!("{one}/servers/{server}");
    let alias = json!({ "alias": "smp" });
    done(&put(&fleet, admin, &member, &alias).await);
    let joined = json!({ "network": "hub", "alias": "smp" });
    log.one("private_network.join", "server", settings, by, it, joined)
        .await;
    done(&put(&fleet, admin, &member, &alias).await);
    log.nothing("an alias that stayed").await;
    done(&send(&fleet, Method::DELETE, admin, &member).await);
    log.one(
        "private_network.leave",
        "server",
        settings,
        by,
        it,
        named.clone(),
    )
    .await;
    done(&send(&fleet, Method::DELETE, admin, &one).await);
    log.one("private_network.delete", "admin", None, by, on, named)
        .await;
}

/// The action of `docs/api/rust.md`, Wipes.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_wipe(pool: PgPool) {
    let world = crate::wipes::wiping(&pool, &crate::extensions::puppet()).await;
    let owner = world.owner.clone();
    let mut log = Log::new(&world.fleet.pool).await;
    crate::wipes::run(&world).await;
    let row = entry(&mut log, "wipe.run").await;
    assert_eq!(row["area"], "settings", "{row}");
    assert_eq!(row["actor_id"], json!(owner.id), "{row}");
    assert_eq!(row["server_id"], json!(world.server), "{row}");
    let details = json!({ "name": "Map wipe", "files": 2, "extension": "rust-wipes" });
    assert_eq!(row["details"], details, "{row}");
}

/// The actions of `docs/api/git.md`.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn git_links(pool: PgPool) {
    use crate::git;

    let (world, server) = git::linked(&pool).await;
    let owner = world.owner.clone();
    let mut log = Log::new(&world.fleet.pool).await;
    let is = |row: &Value, details: Value| {
        assert_eq!(row["area"], "files", "{row}");
        assert_eq!(row["actor_id"], json!(owner.id), "{row}");
        assert_eq!(row["server_id"], json!(world.server), "{row}");
        assert_eq!(row["details"], details, "{row}");
    };
    let of = json!({ "host": "localhost", "folder": "addons" });

    let saved = git::save(&world, &server.ssh_url(), json!({})).await;
    is(&entry(&mut log, "git.link").await, of.clone());
    server.authorize(saved["public_key"].as_str().expect("a key"));
    let id = &saved["id"];
    let confirm = json!({ "call": "git.confirm_host", "id": id, "host_key": saved["host_key"] });
    git::ok(&world, &confirm).await;
    is(&entry(&mut log, "git.confirm_host").await, of.clone());
    git::ok(&world, &json!({ "call": "git.new_secret", "id": id })).await;
    is(&entry(&mut log, "git.secret").await, of.clone());
    let mut changed = git::link_of(&server.ssh_url(), json!({ "on_push": "check" }));
    changed["link"]["id"] = id.clone();
    git::ok(&world, &changed).await;
    is(&entry(&mut log, "git.update").await, of.clone());

    let seen = git::preview(&world, &saved).await;
    log.nothing("looking at a repository").await;
    git::deploy(&world, &saved, &seen).await;
    let mut deployed = of.clone();
    deployed["commit"] = json!(server.commit());
    is(&entry(&mut log, "git.deploy").await, deployed);

    git::ok(&world, &json!({ "call": "git.remove", "id": id })).await;
    is(&entry(&mut log, "git.unlink").await, of);
}
