//! Members, the audit log and activity through the API.

use axum::http::Method;
use http_body_util::BodyExt;
use kurogane_db::PgPool;
use kurogane_proto::v1::{CommandOutcome, ServerState, command::Action};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tempfile::TempDir;
use uuid::Uuid;

use super::super::testing::{Caller, FakeNode, ORIGIN, Panel, Reply, agreeable, status, until};
use crate::{AppState, Config, auth::password};

struct World {
    panel: Panel,
    admin: Caller,
    owner: Caller,
    node: Uuid,
    server: Uuid,
    /// A new node's token needs the authority, which is made in the data directory.
    _data: TempDir,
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
        let panel = Panel::around(AppState::new(pool, config)).await;
        let admin = panel.user("admin", true).await;
        let owner = panel.user("owner", false).await;
        let node = panel.node("alpha", 25570).await;
        let server = panel.server(&owner, node, "offline", "offline").await;
        Self {
            panel,
            admin,
            owner,
            node,
            server,
            _data: data,
        }
    }

    fn url(&self, rest: &str) -> String {
        format!("/api/v1/servers/{}{rest}", self.server)
    }

    fn member_url(&self, member: &Caller) -> String {
        self.url(&format!("/members/{}", member.id))
    }

    async fn add(&self, by: &Caller, login: &str, permissions: &[&str]) -> (u16, Value) {
        let body = json!({ "login": login, "permissions": permissions });
        let reply = self.panel.post(&self.url("/members"), by, body).await;
        (reply.status.as_u16(), reply.body)
    }

    /// A new user whom the owner has given these permissions.
    async fn member(&self, name: &str, permissions: &[&str]) -> Caller {
        let member = self.panel.user(name, false).await;
        let (status, body) = self.add(&self.owner, name, permissions).await;
        assert_eq!(status, 201, "{body}");
        member
    }

    async fn patch(&self, by: &Caller, who: &Caller, permissions: &[&str]) -> Reply {
        let body = json!({ "permissions": permissions });
        self.panel
            .send(Method::PATCH, &self.member_url(who), by, body)
            .await
    }

    async fn remove(&self, by: &Caller, who: &Caller) -> Reply {
        self.panel
            .send(Method::DELETE, &self.member_url(who), by, Value::Null)
            .await
    }

    async fn passwords(&self, of: &Caller) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM sftp_credentials WHERE user_id = $1")
            .bind(of.id)
            .fetch_one(&self.panel.db)
            .await
            .expect("count")
    }
}

fn names(permissions: &Value) -> Vec<&str> {
    permissions
        .as_array()
        .expect("a list")
        .iter()
        .filter_map(Value::as_str)
        .collect()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nobody_grants_or_takes_more_than_they_hold(db: PgPool) {
    let world = World::new(&db).await;
    let manager = world
        .member("manager", &["members.manage", "files.read", "files.sftp"])
        .await;
    let other = world.member("other", &["files.read", "files.write"]).await;
    let plain = world.member("plain", &["files.read"]).await;
    let stranger = world.panel.user("stranger", false).await;
    let fresh = world.panel.user("fresh", false).await;

    let url = world.url("/members");
    world
        .panel
        .get(&url, &stranger)
        .await
        .problem(404, "not_found");
    world
        .panel
        .get(&url, &plain)
        .await
        .problem(403, "forbidden");
    let (status, _) = world.add(&plain, "fresh", &["files.read"]).await;
    assert_eq!(status, 403);

    let before = world.panel.actions().await.len();
    for refused in [
        &["files.write"][..],
        &["files.read", "startup.command"],
        &["server.delete"],
        &[],
    ] {
        let (status, body) = world.add(&manager, "fresh", refused).await;
        assert_eq!(status, 422, "{refused:?} {body}");
        assert_eq!(body["errors"][0]["field"], "permissions", "{body}");
    }
    let (status, _) = world.add(&world.owner, "fresh", &["startup.command"]).await;
    assert_eq!(status, 422);
    let (status, _) = world.add(&world.admin, "fresh", &["server.delete"]).await;
    assert_eq!(status, 422);

    // Taking what they lack, removing someone with more, and changing themselves.
    world
        .patch(&manager, &other, &["files.read"])
        .await
        .problem(403, "forbidden");
    world
        .remove(&manager, &other)
        .await
        .problem(403, "forbidden");
    world
        .patch(&manager, &manager, &["files.read"])
        .await
        .problem(403, "forbidden");
    assert_eq!(
        world.panel.actions().await.len(),
        before,
        "refusals leave no entry"
    );

    // What the member already has may stay in the list.
    let kept = world
        .patch(
            &manager,
            &other,
            &["files.write", "files.read", "files.sftp"],
        )
        .await;
    assert_eq!(
        names(&kept.ok(200)["permissions"]),
        ["files.read", "files.write", "files.sftp"]
    );
    let (status, _) = world.add(&manager, "fresh", &["files.read"]).await;
    assert_eq!(status, 201);
    world.remove(&manager, &fresh).await.ok(204);
    // Leaving takes no permission.
    world.remove(&plain, &plain).await.ok(204);
    world.remove(&world.owner, &other).await.ok(204);
    world
        .remove(&world.owner, &other)
        .await
        .problem(404, "not_found");

    // Only admins hand on the startup command, and it can then be taken back.
    let granted = world
        .patch(&world.admin, &manager, &["startup.command"])
        .await;
    granted.ok(200);
    world
        .patch(&world.owner, &manager, &["files.read"])
        .await
        .ok(200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_owner_is_listed_once_and_only_an_admin_gives_them_the_command(db: PgPool) {
    let world = World::new(&db).await;
    let manager = world.member("manager", &["members.manage"]).await;
    let owner = &world.owner;
    for by in [owner, &manager] {
        world
            .patch(by, owner, &["startup.command"])
            .await
            .problem(403, "forbidden");
    }
    world
        .patch(&world.admin, owner, &["files.read"])
        .await
        .fields(&["permissions"]);
    let granted = world.patch(&world.admin, owner, &["startup.command"]).await;
    let granted = granted.ok(200);
    assert_eq!(granted["is_owner"], true);
    assert!(names(&granted["permissions"]).contains(&"startup.command"));
    assert!(!names(&granted["permissions"]).contains(&"server.delete"));

    let list = world.panel.get(&world.url("/members"), owner).await;
    let list = list.ok(200).as_array().expect("members").clone();
    let listed: Vec<_> = list.iter().map(|m| m["username"].clone()).collect();
    assert_eq!(listed, [json!("owner"), json!("manager")]);
    assert_eq!(list[0]["added_at"], Value::Null);
    assert!(list.iter().all(|m| m["email"] == Value::Null));
    let list = world.panel.get(&world.url("/members"), &world.admin).await;
    assert_eq!(list.ok(200)[0]["email"], "owner@example.test");
    let servers = world.panel.get("/api/v1/servers", owner).await;
    assert_eq!(
        servers.ok(200)["items"].as_array().expect("servers").len(),
        1
    );

    let without = world.patch(&world.admin, owner, &[]).await;
    assert!(!names(&without.ok(200)["permissions"]).contains(&"startup.command"));
    world
        .remove(&world.admin, owner)
        .await
        .problem(409, "conflict");
    let (status, _) = world.add(&world.admin, "owner", &["files.read"]).await;
    assert_eq!(status, 409);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_login_is_exact_and_ten_wrong_ones_end_the_guessing(db: PgPool) {
    let world = World::new(&db).await;
    world.panel.user("friend", false).await;
    let (status, body) = world
        .add(&world.owner, "FRIEND@Example.Test", &["files.read"])
        .await;
    assert_eq!(status, 201, "{body}");
    let (status, _) = world.add(&world.owner, "friend", &["files.read"]).await;
    assert_eq!(status, 409);
    for attempt in 0..10 {
        let login = ["frien", "%", "friend@", "nobody"][attempt % 4];
        let (status, body) = world.add(&world.owner, login, &["files.read"]).await;
        assert_eq!(status, 422, "{body}");
        assert_eq!(body["errors"][0]["field"], "login", "{body}");
    }
    let (status, _) = world.add(&world.owner, "friend", &["files.read"]).await;
    assert_eq!(status, 429);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn removal_takes_the_password_and_each_change_is_recorded_once(db: PgPool) {
    let world = World::new(&db).await;
    let member = world.member("member", &["files.read", "files.sftp"]).await;
    let password = world.url("/sftp/password");
    let made = world.panel.post(&password, &member, json!({})).await;
    let secret = made.ok(201)["password"]
        .as_str()
        .expect("a password")
        .to_owned();
    world
        .patch(&world.owner, &member, &["files.sftp"])
        .await
        .ok(200);
    world.remove(&world.owner, &member).await.ok(204);
    assert_eq!(world.passwords(&member).await, 0);
    world
        .panel
        .post(&password, &member, json!({}))
        .await
        .problem(404, "not_found");

    // Nothing to delete, so nothing to record.
    world
        .panel
        .send(Method::DELETE, &password, &world.owner, Value::Null)
        .await
        .ok(204);
    world
        .panel
        .post(&password, &world.owner, json!({}))
        .await
        .ok(201);
    world
        .panel
        .send(Method::DELETE, &password, &world.owner, Value::Null)
        .await
        .ok(204);

    let entries = world.panel.audit().await;
    assert_eq!(
        world.panel.actions().await,
        [
            "member.add",
            "sftp.password",
            "member.update",
            "member.remove",
            "sftp.password",
            "sftp.password_delete"
        ]
    );
    assert_eq!(entries[0]["target_kind"], "user");
    assert_eq!(entries[0]["target_name"], "member");
    assert_eq!(entries[0]["actor_name"], "owner");
    assert_eq!(
        entries[0]["details"],
        json!({"server": "world", "added": ["files.read", "files.sftp"]})
    );
    assert_eq!(entries[2]["details"]["removed"], json!(["files.read"]));
    assert_eq!(entries[1]["target_kind"], "server");
    assert!(
        !serde_json::to_string(&entries)
            .expect("JSON")
            .contains(&secret)
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_change_whose_entry_cannot_be_stored_does_not_happen(db: PgPool) {
    let world = World::new(&db).await;
    let member = world.member("member", &["files.read"]).await;
    world.panel.user("fresh", false).await;
    let _node = FakeNode::connect(
        &world.panel,
        world.node,
        vec![status(world.server, ServerState::Offline)],
    )
    .await;
    sqlx::raw_sql(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'no'; END $$; \
         CREATE TRIGGER refuse BEFORE INSERT ON audit_log FOR EACH ROW EXECUTE FUNCTION refuse()",
    )
    .execute(&world.panel.db)
    .await
    .expect("trigger");

    let (status, _) = world.add(&world.owner, "fresh", &["files.read"]).await;
    assert_eq!(status, 500);
    world
        .patch(&world.owner, &member, &["files.write"])
        .await
        .ok(500);
    world.remove(&world.owner, &member).await.ok(500);
    world
        .panel
        .power(world.server, &world.owner, "start")
        .await
        .ok(500);
    world
        .panel
        .reinstall(world.server, &world.owner, "world")
        .await
        .ok(500);
    world
        .panel
        .delete(world.server, &world.admin, "world")
        .await
        .ok(500);
    let password = world.url("/sftp/password");
    world
        .panel
        .post(&password, &world.owner, json!({}))
        .await
        .ok(500);

    let held: Vec<Vec<String>> = sqlx::query_scalar("SELECT permissions FROM server_members")
        .fetch_all(&world.panel.db)
        .await
        .expect("members");
    assert_eq!(held, [vec!["files.read".to_owned()]]);
    assert_eq!(world.panel.desired(world.server).await, "offline");
    assert_eq!(world.passwords(&world.owner).await, 0);
    let jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs")
        .fetch_one(&world.panel.db)
        .await
        .expect("count");
    assert_eq!(jobs, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_api_key_acts_with_what_the_key_may_do(db: PgPool) {
    let world = World::new(&db).await;
    let member = world.member("member", &["files.read"]).await;
    let manager = world
        .member("manager", &["members.manage", "files.read"])
        .await;
    let panel = &world.panel;
    panel.user("fresh", false).await;

    let narrow = panel.api_key(&manager, &["files.read"], false).await;
    let own = world.member_url(&manager);
    for url in [&own, &world.member_url(&member)] {
        panel
            .with_key(Method::DELETE, url, &narrow, Value::Null)
            .await
            .problem(403, "forbidden");
    }

    let managing = panel
        .api_key(&world.owner, &["members.manage"], false)
        .await;
    let body = json!({"login": "fresh", "permissions": ["files.read"]});
    panel
        .with_key(Method::POST, &world.url("/members"), &managing, body)
        .await
        .fields(&["permissions"]);
    panel
        .with_key(
            Method::DELETE,
            &world.member_url(&member),
            &managing,
            Value::Null,
        )
        .await
        .problem(403, "forbidden");
    panel
        .with_key(Method::GET, &world.url("/activity"), &managing, Value::Null)
        .await
        .problem(403, "forbidden");

    let both = panel
        .api_key(&world.owner, &["members.manage", "files.read"], false)
        .await;
    panel
        .with_key(
            Method::DELETE,
            &world.member_url(&member),
            &both,
            Value::Null,
        )
        .await
        .ok(204);
    let last = panel.audit().await.pop().expect("an entry");
    assert_eq!(last["action"], "member.remove");
    assert_eq!(last["actor_kind"], "api_key");
    assert_eq!(last["api_key_name"], "ci");
    assert_eq!(last["actor_name"], "owner");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn power_crashes_and_server_work_are_recorded(db: PgPool) {
    let world = World::new(&db).await;
    let panel = &world.panel;
    let server = world.server;
    let held = vec![status(server, ServerState::Offline)];
    let fake = FakeNode::connect(panel, world.node, held).await;
    let report = async |state: ServerState, name: &str| {
        fake.report(server, state).await;
        until(async || panel.observed(server).await == name).await;
    };

    panel
        .power(server, &world.owner, "stop")
        .await
        .problem(409, "conflict");
    panel.power(server, &world.owner, "start").await.ok(202);
    report(ServerState::Running, "running").await;
    report(ServerState::Crashed, "crashed").await;
    report(ServerState::Crashed, "crashed").await;
    // By the node itself.
    report(ServerState::Starting, "starting").await;
    report(ServerState::Running, "running").await;
    panel.power(server, &world.owner, "restart").await.ok(202);
    panel.power(server, &world.owner, "stop").await.ok(202);
    report(ServerState::Crashed, "crashed").await;
    // By a person, so the start that follows is theirs.
    panel.power(server, &world.owner, "start").await.ok(202);
    report(ServerState::Running, "running").await;
    panel.power(server, &world.owner, "kill").await.ok(202);
    report(ServerState::Offline, "offline").await;
    panel
        .reinstall(server, &world.owner, "wrong")
        .await
        .fields(&["name"]);
    panel.reinstall(server, &world.owner, "world").await.ok(202);

    assert_eq!(
        panel.actions().await,
        [
            "power.start",
            "server.crash",
            "server.crash_restart",
            "power.restart",
            "power.stop",
            "server.crash",
            "power.start",
            "power.kill",
            "server.reinstall",
        ]
    );
    let entries = panel.audit().await;
    assert_eq!(entries[1]["actor_kind"], "node");
    assert_eq!(entries[1]["actor_name"], "alpha");
    assert_eq!(entries[1]["area"], "power");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn admin_work_on_nodes_templates_and_servers_is_recorded(db: PgPool) {
    let world = World::new(&db).await;
    let panel = &world.panel;
    let admin = &world.admin;

    let body = json!({"name": "beta", "public_address": "beta.test"});
    let made = panel.post("/api/v1/admin/nodes", admin, body.clone()).await;
    made.ok(201);
    panel.post("/api/v1/admin/nodes", admin, body).await.ok(409);
    let id: Uuid = sqlx::query_scalar("SELECT id FROM nodes WHERE name = 'beta'")
        .fetch_one(&panel.db)
        .await
        .expect("node");
    let node = format!("/api/v1/admin/nodes/{id}");
    let ports = json!({"ip": "0.0.0.0", "ports": "2000-2001"});
    let allocations = format!("{node}/allocations");
    panel.post(&allocations, admin, ports.clone()).await.ok(201);
    // Nothing is added the second time.
    panel.post(&allocations, admin, ports).await.ok(201);
    let enrollment = format!("{node}/enrollment");
    let issued = panel.post(&enrollment, admin, json!({})).await;
    let token = issued.ok(201)["token"]
        .as_str()
        .expect("a token")
        .to_owned();
    sqlx::query("UPDATE nodes SET certificate_fingerprint = sha256('x') WHERE id = $1")
        .bind(id)
        .execute(&panel.db)
        .await
        .expect("enrolled");
    panel
        .post(&enrollment, admin, json!({}))
        .await
        .problem(409, "already_enrolled");
    let revoke = format!("{node}/revoke");
    panel.post(&revoke, admin, json!({})).await.ok(204);
    // Nothing is left to take away.
    panel.post(&revoke, admin, json!({})).await.ok(204);
    panel
        .send(Method::DELETE, &node, admin, Value::Null)
        .await
        .ok(204);
    panel
        .send(Method::DELETE, &node, admin, Value::Null)
        .await
        .ok(404);
    panel.post(&enrollment, admin, json!({})).await.ok(404);
    let templates = "/api/v1/admin/templates";
    let yaml = super::super::template_tests::GAME;
    panel
        .post(templates, admin, json!({"yaml": yaml, "source": "custom"}))
        .await
        .ok(201);
    let first: Uuid = sqlx::query_scalar("SELECT id FROM templates ORDER BY id DESC LIMIT 1")
        .fetch_one(&panel.db)
        .await
        .expect("template");
    let path = format!("{templates}/{first}");
    let changed = panel
        .send(
            Method::PUT,
            &path,
            admin,
            json!({"yaml": yaml.replace("echo one", "echo two")}),
        )
        .await;
    changed.ok(200);
    let second = format!("{templates}/{}", changed.id("/template/id"));
    panel
        .send(Method::DELETE, &second, admin, Value::Null)
        .await
        .ok(204);
    let _fake = FakeNode::connect(panel, world.node, Vec::new()).await;
    panel
        .post(
            "/api/v1/servers",
            admin,
            panel.create_body(world.node).await,
        )
        .await
        .ok(202);

    assert_eq!(
        panel.actions().await,
        [
            "node.create",
            "node.allocations",
            "node.token",
            "node.revoke",
            "node.delete",
            "template.create",
            "template.update",
            "template.delete",
            "server.create",
        ]
    );
    let entries = panel.audit().await;
    assert_eq!(
        entries[1]["details"],
        json!({"ip": "0.0.0.0", "ports": "2000-2001"})
    );
    assert_eq!(entries[2]["actor_name"], "admin");
    assert_eq!(entries[2]["target_kind"], "node");
    assert_eq!(entries[2]["target_name"], "beta");
    assert!(
        !serde_json::to_string(&entries)
            .expect("JSON")
            .contains(&token)
    );
    assert_eq!(entries[4]["target_name"], "beta");
    assert_eq!(entries[5]["target_name"], "Game");
    assert_eq!(entries[8]["category"], "server");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_log_and_the_activity_filter_hide_addresses_and_export_safely(db: PgPool) {
    let world = World::new(&db).await;
    let panel = &world.panel;
    sqlx::query("UPDATE servers SET name = '=1+1 100%_'")
        .execute(&panel.db)
        .await
        .expect("renamed");
    let reader = world.member("reader", &["activity.read"]).await;
    let plain = world.member("plain", &["files.read"]).await;
    let password = world.url("/sftp/password");
    panel.post(&password, &world.owner, json!({})).await.ok(201);

    let log = "/api/v1/admin/audit-log";
    for path in [log.to_owned(), format!("{log}/export")] {
        panel
            .get(&path, &world.owner)
            .await
            .problem(404, "not_found");
    }
    let activity = world.url("/activity");
    panel.get(&activity, &plain).await.problem(403, "forbidden");

    let all = panel.get(log, &world.admin).await;
    let all = all.ok(200);
    assert_eq!(all["total"], 3);
    assert_eq!(all["items"][0]["action"], "sftp.password");
    assert_eq!(all["items"][0]["ip"], "127.0.0.1");
    let first = panel.get(&format!("{log}?limit=2"), &world.admin).await;
    let cursor = first.ok(200)["next_cursor"]
        .as_str()
        .expect("more")
        .to_owned();
    let rest = panel
        .get(&format!("{log}?limit=2&cursor={cursor}"), &world.admin)
        .await;
    assert_eq!(rest.ok(200)["items"].as_array().expect("items").len(), 1);

    let total = async |query: &str, caller: &Caller| {
        let reply = panel.get(&format!("{activity}?{query}"), caller).await;
        reply.ok(200)["total"].as_i64().expect("a total")
    };
    assert_eq!(total("category=files", &world.owner).await, 1);
    assert_eq!(total("category=settings", &world.owner).await, 2);
    // As text, not as a pattern.
    assert_eq!(total("q=100%25_", &world.owner).await, 1);
    assert_eq!(total("q=%25", &world.owner).await, 1);
    assert_eq!(total("q=MEMBER.ADD", &world.owner).await, 2);
    assert_eq!(total("q=127.0", &world.owner).await, 3);
    // A search must not tell an address that is not shown.
    assert_eq!(total("q=127.0", &reader).await, 0);
    for (path, caller) in [(log, &world.admin), (activity.as_str(), &world.owner)] {
        let bad = panel.get(&format!("{path}?category=nope"), caller).await;
        bad.fields(&["category"]);
        let long = "x".repeat(101);
        let bad = panel.get(&format!("{path}?q={long}"), caller).await;
        bad.fields(&["q"]);
    }
    let seen = panel.get(&activity, &reader).await;
    let seen = seen.ok(200)["items"].as_array().expect("items").clone();
    assert!(seen.iter().all(|entry| entry["ip"] == Value::Null));

    let (status, headers, csv) = panel.raw(&format!("{activity}/export"), &reader).await;
    assert_eq!(status, 200, "{csv}");
    assert_eq!(headers["content-type"], "text/csv; charset=utf-8");
    assert_eq!(
        headers["content-disposition"],
        "attachment; filename=\"activity.csv\""
    );
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(headers["cache-control"], "no-store");
    let policy = headers["content-security-policy"].to_str().expect("text");
    assert!(policy.ends_with("; sandbox"), "{policy}");
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.len(), 4);
    assert!(lines[0].starts_with("time,category,area,action,"));
    assert!(lines[1].contains("\"'=1+1 100%_\""), "{}", lines[1]);
    assert!(!csv.contains("127.0.0.1"));
    let (status, _, csv) = panel.raw(&format!("{log}/export"), &world.admin).await;
    assert_eq!(status, 200);
    assert!(csv.contains("127.0.0.1"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_long_log_is_counted_no_further_and_exported_whole(db: PgPool) {
    let world = World::new(&db).await;
    sqlx::query(
        "INSERT INTO audit_log (id, category, action, actor_kind) \
         SELECT lpad(to_hex(i), 32, '0')::uuid, 'admin', 'node.create', 'system' \
         FROM generate_series(1, 10001) i",
    )
    .execute(&world.panel.db)
    .await
    .expect("entries");
    let log = "/api/v1/admin/audit-log";
    let page = world.panel.get(log, &world.admin).await;
    assert_eq!(page.ok(200)["total"], Value::Null);
    let (status, _, csv) = world
        .panel
        .raw(&format!("{log}/export"), &world.admin)
        .await;
    assert_eq!(status, 200);
    assert_eq!(csv.lines().count(), 10_002);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sign_ins_and_keys_are_read_from_the_same_log(db: PgPool) {
    let world = World::new(&db).await;
    let panel = &world.panel;
    sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1")
        .bind(world.owner.id)
        .bind(password::hash("correct horse battery").expect("hash"))
        .execute(&panel.db)
        .await
        .expect("password");
    let sign_in = async |password: &str| {
        let headers = [("origin", ORIGIN), ("content-type", "application/json")];
        let body = json!({"login": "owner", "password": password}).to_string();
        let path = "/api/v1/auth/login";
        panel
            .request(Method::POST, path, None, &headers, Some(body))
            .await
    };
    sign_in("wrong").await.ok(401);
    sign_in("correct horse battery").await.ok(200);
    let key = json!({
        "password": "correct horse battery",
        "name": "=ci",
        "permissions": ["files.read"],
        "server_ids": null,
        "admin": false,
        "allowed_ips": [],
        "expires_in_days": null,
    });
    panel
        .post("/api/v1/account/api-keys", &world.owner, key)
        .await
        .ok(201);

    let log = "/api/v1/admin/audit-log";
    let read = async |category: &str| {
        let path = format!("{log}?category={category}");
        let page = panel.get(&path, &world.admin).await;
        page.ok(200)["items"].as_array().expect("items").clone()
    };
    let sign_ins = read("sign_in").await;
    let actions: Vec<_> = sign_ins.iter().map(|e| e["action"].clone()).collect();
    assert_eq!(actions, [json!("auth.login"), json!("auth.login_failed")]);
    let keys = read("key").await;
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0]["target"]["kind"], "api_key");
    assert_eq!(keys[0]["target"]["name"], "=ci");
    let (status, _, csv) = panel.raw(&format!("{log}/export"), &world.admin).await;
    assert_eq!(status, 200);
    assert!(csv.contains("\"'=ci\""), "{csv}");
    assert!(
        !csv.contains("correct horse") && !csv.contains("$argon2"),
        "{csv}"
    );
    let activity = panel.get(&world.url("/activity"), &world.owner).await;
    assert_eq!(activity.ok(200)["total"], 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_report_is_stored_when_its_entry_cannot_be(db: PgPool) {
    let world = World::new(&db).await;
    let panel = &world.panel;
    let server = world.server;
    let held = vec![status(server, ServerState::Running)];
    let fake = FakeNode::connect(panel, world.node, held).await;
    until(async || panel.observed(server).await == "running").await;
    sqlx::raw_sql(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'no'; END $$; \
         CREATE TRIGGER refuse BEFORE INSERT ON audit_log FOR EACH ROW EXECUTE FUNCTION refuse()",
    )
    .execute(&panel.db)
    .await
    .expect("trigger");
    fake.report(server, ServerState::Crashed).await;
    until(async || panel.observed(server).await == "crashed").await;
    fake.report(server, ServerState::Starting).await;
    until(async || panel.observed(server).await == "starting").await;
    assert!(panel.actions().await.is_empty());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_a_start_that_was_not_refused_hides_the_nodes_own(db: PgPool) {
    let world = World::new(&db).await;
    let panel = &world.panel;
    let server = world.server;
    let held = vec![status(server, ServerState::Offline)];
    let fake = FakeNode::connect(panel, world.node, held).await;
    let report = async |state: ServerState, name: &str| {
        fake.report(server, state).await;
        until(async || panel.observed(server).await == name).await;
    };
    report(ServerState::Crashed, "crashed").await;

    fake.answers(|action| match action {
        Action::Power(_) => Some(CommandOutcome::Conflict),
        other => agreeable(other),
    });
    panel.power(server, &world.owner, "start").await.ok(409);
    report(ServerState::Starting, "starting").await;
    report(ServerState::Crashed, "crashed").await;

    fake.answers(agreeable);
    panel.power(server, &world.owner, "start").await.ok(202);
    report(ServerState::Starting, "starting").await;

    assert_eq!(
        panel.actions().await,
        [
            "server.crash",
            "power.start",
            "server.crash_restart",
            "server.crash",
            "power.start",
        ]
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn compressed_exports_end_cleanly(db: PgPool) {
    let world = World::new(&db).await;
    world.member("reader", &["files.read"]).await;
    let log = "/api/v1/admin/audit-log/export".to_owned();
    for path in [log, world.url("/activity/export")] {
        let (_, _, plain) = world.panel.raw(&path, &world.admin).await;
        for encoding in ["gzip", "br"] {
            let (status, headers, body) = world.panel.bytes(&path, &world.admin, encoding).await;
            assert_eq!(status, 200);
            assert_eq!(headers["content-encoding"], encoding);
            assert!(!body.is_empty());
            // A gzip stream ends with the length of what it holds.
            if encoding == "gzip" {
                let end: [u8; 4] = body[body.len() - 4..].try_into().expect("four bytes");
                assert_eq!(u32::from_le_bytes(end) as usize, plain.len(), "{path}");
            }
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn slow_searches_end_and_leave_the_rest_of_the_panel_working(db: PgPool) {
    let world = World::new(&db).await;
    let panel = &world.panel;
    let mut lock = db.begin().await.expect("a transaction");
    sqlx::query("LOCK TABLE audit_log IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .expect("locked");
    let search = async || {
        panel
            .get("/api/v1/admin/audit-log?q=nothing", &world.admin)
            .await
    };
    // More than the panel has connections, which are four here.
    let searches =
        async { tokio::join!(search(), search(), search(), search(), search(), search()) };
    let others = async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let listed = panel.get("/api/v1/servers", &world.owner);
        let answered = tokio::time::timeout(std::time::Duration::from_secs(2), listed).await;
        answered.expect("not held up").ok(200);
    };
    let ((a, b, c, d, e, f), ()) = tokio::join!(searches, others);
    for reply in [a, b, c, d, e, f] {
        reply.problem(503, "unavailable");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_request_that_changes_nothing_leaves_no_entry(db: PgPool) {
    let world = World::new(&db).await;
    let member = world.member("member", &["files.write", "files.read"]).await;
    let before = world.panel.actions().await;
    world
        .patch(&world.owner, &member, &["files.read", "files.write"])
        .await
        .ok(200);
    world.patch(&world.admin, &world.owner, &[]).await.ok(200);
    assert_eq!(world.panel.actions().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_export_of_the_log_stops_when_its_reader_loses_access(db: PgPool) {
    let world = World::new(&db).await;
    let panel = &world.panel;
    // Admins are otherwise asked to set two-factor up first.
    sqlx::query("UPDATE sign_in_rules SET require_two_factor = 'nobody'")
        .execute(&panel.db)
        .await
        .expect("rules");
    // More than the panel reads at once.
    sqlx::query(
        "INSERT INTO audit_log (id, category, action, actor_kind) \
         SELECT lpad(to_hex(i), 32, '0')::uuid, 'admin', 'node.create', 'system' \
         FROM generate_series(1, 2500) i",
    )
    .execute(&panel.db)
    .await
    .expect("entries");
    let path = "/api/v1/admin/audit-log/export";
    let keyed = panel.user("keyed", true).await;
    let ended = panel.user("ended", true).await;
    let demoted = panel.user("demoted", true).await;
    let key = panel.api_key(&keyed, &[], true).await;
    let cases = [
        (
            panel.stream(path, "authorization", &key).await,
            "DELETE FROM api_keys WHERE user_id = $1",
            keyed.id,
        ),
        (
            panel.stream(path, "cookie", &ended.cookie()).await,
            "DELETE FROM sessions WHERE user_id = $1",
            ended.id,
        ),
        (
            panel.stream(path, "cookie", &demoted.cookie()).await,
            "UPDATE users SET is_admin = false WHERE id = $1",
            demoted.id,
        ),
    ];
    let mut open = Vec::new();
    for (mut body, takes, user) in cases {
        // The header and the first entries, then access ends.
        for _ in 0..2 {
            body.frame().await.expect("more").expect("sent");
        }
        sqlx::query(takes)
            .bind(user)
            .execute(&panel.db)
            .await
            .expect("taken");
        open.push((body, takes));
    }
    // Past the time between two checks.
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    for (mut body, takes) in open {
        let next = body.frame().await.expect("not a clean end");
        assert!(next.is_err(), "{takes}");
    }
}
