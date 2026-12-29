//! Who may do what: every endpoint of `docs/api/servers.md` and `docs/api/templates.md` against
//! an admin, the server's owner, another user, the owner of a suspended server and nobody
//! signed in.

use axum::http::Method;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    eggs, filenode,
    fleet::*,
    servers::settle,
    support::*,
    templates::{add, change, server_of, tiny},
};

/// A server that is offline and belongs to `owner`, and a second node without servers.
struct World {
    fleet: Fleet,
    node: FakeNode,
    spare: Uuid,
    server: Uuid,
    job: Uuid,
    owner: User,
    stranger: User,
    /// The latest version of the server's template, which the server is not on yet.
    latest: Value,
    /// Custom templates without servers, one to save and one to delete.
    spare_template: Value,
    doomed_template: Value,
}

impl World {
    async fn new(pool: &PgPool) -> Self {
        let fleet = Fleet::start(pool).await;
        let node = fleet.node("london-01").await;
        let spare = uuid(&fleet.new_node("spare").await["node"]["id"]);
        let template = add(&fleet, &tiny()).await["template"]["id"].clone();
        let body = server_of(&fleet, node.id, &template, "smp").await;
        let created = fleet.offline_from(&node, &body).await;
        let mut next = tiny();
        next["description"] = json!("a later version");
        let latest = change(&fleet, &template, &next).await["template"]["id"].clone();
        let spare_template = add(&fleet, &tiny()).await["template"]["id"].clone();
        let doomed_template = add(&fleet, &tiny()).await["template"]["id"].clone();
        let owner = fleet.user("owner").await;
        let stranger = fleet.user("stranger").await;
        fleet.set_owner(created.server, &owner).await;
        Self {
            server: created.server,
            job: created.job,
            fleet,
            node,
            spare,
            owner,
            stranger,
            latest,
            spare_template,
            doomed_template,
        }
    }

    /// Everything a refused request could have changed.
    async fn snapshot(&self) -> Value {
        settle().await;
        json!({
            "nodes": self.fleet.read("/admin/nodes").await["items"]
                .as_array()
                .expect("items")
                .iter()
                .map(|node| json!([node["id"], node["state"]]))
                .collect::<Vec<_>>(),
            "enrollments": self.fleet.count("node_enrollments").await,
            "allocations": self.fleet.count("allocations").await,
            "servers": self.fleet.count("servers").await,
            "jobs": self.fleet.count("jobs").await,
            "templates": self.fleet.count("templates").await,
            "startup": self.fleet.read(&format!("/servers/{}/startup", self.server)).await,
            "commands": self.node.commands().len(),
        })
    }

    fn requests(&self) -> Vec<Request> {
        let node = self.node.id;
        let spare = self.spare;
        let server = self.server;
        let job = self.job;
        let new_server = json!({
            "name": "another",
            "template_id": Uuid::now_v7(),
            "node_id": node,
            "limits": { "memory_bytes": GIB, "cpu_percent": 100, "disk_bytes": GIB }
        });
        let get = |area, path: String| Request::new(area, Method::GET, path, None);
        let post =
            |area, path: String, body: Option<Value>| Request::new(area, Method::POST, path, body);
        use Area::{Admin, CreateServer, DeleteServer, Listing, Operate, See, Startup, Upgrade};
        let template =
            |id: &Value| format!("/admin/templates/{}", id.as_str().expect("a template ID"));
        let mut saved = tiny();
        saved["description"] = json!("saved");
        vec![
            get(Admin, "/admin/nodes".into()),
            post(
                Admin,
                "/admin/nodes".into(),
                Some(json!({ "name": "x", "public_address": "203.0.113.12" })),
            ),
            get(Admin, format!("/admin/nodes/{node}")),
            Request::new(Admin, Method::DELETE, format!("/admin/nodes/{spare}"), None),
            post(Admin, format!("/admin/nodes/{spare}/enrollment"), None),
            post(Admin, format!("/admin/nodes/{node}/revoke"), None),
            get(Admin, format!("/admin/nodes/{node}/allocations")),
            post(
                Admin,
                format!("/admin/nodes/{node}/allocations"),
                Some(json!({ "ip": "127.0.0.1", "ports": "25655" })),
            ),
            get(Admin, "/admin/templates".into()),
            get(Admin, template(&self.latest)),
            post(
                Admin,
                "/admin/templates".into(),
                Some(json!({ "yaml": tiny().to_string(), "source": "custom" })),
            ),
            Request::new(
                Admin,
                Method::PUT,
                template(&self.spare_template),
                Some(json!({ "yaml": saved.to_string() })),
            ),
            Request::new(Admin, Method::DELETE, template(&self.doomed_template), None),
            post(
                Admin,
                "/admin/templates/import-egg".into(),
                Some(json!({ "egg": eggs::egg().to_string() })),
            ),
            get(Startup, format!("/servers/{server}/startup")),
            Request::new(
                Startup,
                Method::PATCH,
                format!("/servers/{server}/startup"),
                Some(json!({ "variables": { "NAME": "changed" } })),
            ),
            post(
                Upgrade,
                format!("/servers/{server}/upgrade"),
                Some(json!({ "template_id": self.latest })),
            ),
            get(Listing, "/servers".into()),
            post(CreateServer, "/servers".into(), Some(new_server)),
            get(See, format!("/servers/{server}")),
            get(See, format!("/jobs/{job}")),
            Request::new(
                DeleteServer,
                Method::DELETE,
                format!("/servers/{server}"),
                Some(json!({ "name": "smp" })),
            ),
            post(
                Operate,
                format!("/servers/{server}/power"),
                Some(json!({ "action": "start" })),
            ),
            post(
                Operate,
                format!("/servers/{server}/reinstall"),
                Some(json!({ "name": "smp" })),
            ),
        ]
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
enum Area {
    Admin,
    CreateServer,
    /// The list, which everyone signed in may read.
    Listing,
    /// One server or its job.
    See,
    DeleteServer,
    /// Power and reinstall.
    Operate,
    /// Reading and changing the startup settings.
    Startup,
    /// Admins only, on a server others may see.
    Upgrade,
}

struct Request {
    area: Area,
    method: Method,
    path: String,
    body: Option<Value>,
}

impl Request {
    fn new(area: Area, method: Method, path: String, body: Option<Value>) -> Self {
        Self {
            area,
            method,
            path,
            body,
        }
    }

    async fn send(&self, fleet: &Fleet, user: Option<&User>) -> Reply {
        fleet
            .request(self.method.clone(), &self.path, user, self.body.as_ref())
            .await
    }

    fn label(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

fn expect_problem(request: &Request, reply: &Reply, status: u16) {
    let code = match status {
        401 => "unauthenticated",
        403 => "forbidden",
        _ => "not_found",
    };
    assert_eq!(
        reply.status.as_u16(),
        status,
        "{}: {reply:?}",
        request.label()
    );
    assert_problem(reply, status, code);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nobody_signed_in_gets_401_everywhere(pool: PgPool) {
    let world = World::new(&pool).await;
    let before = world.snapshot().await;

    for request in world.requests() {
        let reply = request.send(&world.fleet, None).await;
        expect_problem(&request, &reply, 401);
    }
    assert_eq!(world.snapshot().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn another_user_cannot_learn_that_anything_exists(pool: PgPool) {
    let world = World::new(&pool).await;
    let before = world.snapshot().await;

    for request in world.requests() {
        let reply = request.send(&world.fleet, Some(&world.stranger)).await;
        if request.area == Area::Listing {
            assert_eq!(reply.status, 200, "{reply:?}");
            assert_eq!(reply.json(), json!({ "items": [], "next_cursor": null }));
        } else {
            expect_problem(&request, &reply, 404);
        }
    }
    assert_eq!(world.snapshot().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_of_someone_else_looks_like_one_that_does_not_exist(pool: PgPool) {
    let world = World::new(&pool).await;
    let get = async |path: String| world.fleet.get(&world.stranger, &path).await;

    let theirs = get(format!("/servers/{}", world.server)).await;
    let nothing = get(format!("/servers/{}", Uuid::now_v7())).await;

    assert_eq!(theirs.status, 404);
    assert_eq!(theirs.body, nothing.body);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_owner_is_refused_the_admin_area_creating_and_deleting(pool: PgPool) {
    let world = World::new(&pool).await;
    let before = world.snapshot().await;

    for request in world.requests() {
        let expected = match request.area {
            Area::Admin | Area::CreateServer => 404,
            Area::DeleteServer | Area::Upgrade => 403,
            Area::Listing | Area::See | Area::Operate | Area::Startup => continue,
        };
        let reply = request.send(&world.fleet, Some(&world.owner)).await;
        expect_problem(&request, &reply, expected);
    }
    assert_eq!(world.snapshot().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_owner_sees_and_operates_their_own_server_only(pool: PgPool) {
    let world = World::new(&pool).await;
    let other = world
        .fleet
        .create(&world.fleet.server_body(world.node.id, "not theirs").await)
        .await;

    let list = world.fleet.get(&world.owner, "/servers").await.json();
    let ids: Vec<&Value> = list["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|s| &s["id"])
        .collect();
    assert_eq!(ids, [&json!(world.server)]);
    let server = world
        .fleet
        .get(&world.owner, &format!("/servers/{}", world.server))
        .await;
    assert_eq!(server.status, 200, "{server:?}");
    assert_eq!(server.json()["owner_id"], world.owner.id.to_string());
    assert_eq!(
        server.json()["permissions"].as_array().map(Vec::len),
        Some(25),
        "{server:?}"
    );
    assert_problem(
        &world
            .fleet
            .get(&world.owner, &format!("/servers/{}", other.server))
            .await,
        404,
        "not_found",
    );
    let admin = world.fleet.read("/servers").await;
    assert_eq!(admin["items"].as_array().map(Vec::len), Some(2));

    let reply = world.fleet.power(&world.owner, world.server, "start").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    world.node.wait_for(world.server, "start", 2).await;
    let reply = world
        .fleet
        .reinstall(&world.owner, world.server, "smp")
        .await;
    assert_eq!(reply.status, 202, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_suspended_owner_may_look_and_nothing_else(pool: PgPool) {
    let world = World::new(&pool).await;
    world.fleet.suspend(world.server).await;
    let before = world.snapshot().await;

    for request in world.requests() {
        let reply = request.send(&world.fleet, Some(&world.owner)).await;
        match request.area {
            Area::Listing | Area::See => {
                assert_eq!(reply.status, 200, "{}: {reply:?}", request.label());
            }
            Area::Admin | Area::CreateServer => expect_problem(&request, &reply, 404),
            Area::DeleteServer | Area::Operate | Area::Startup | Area::Upgrade => {
                expect_problem(&request, &reply, 403);
            }
        }
    }
    for action in ["stop", "restart", "kill"] {
        let reply = world.fleet.power(&world.owner, world.server, action).await;
        assert_problem(&reply, 403, "forbidden");
    }
    let server = world
        .fleet
        .get(&world.owner, &format!("/servers/{}", world.server))
        .await
        .json();
    assert_eq!(server["suspended"], true);
    assert_eq!(server["permissions"], json!([]));
    assert_eq!(world.snapshot().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_member_may_do_what_they_were_granted_and_nothing_else(pool: PgPool) {
    let world = World::new(&pool).await;
    world
        .fleet
        .create(&world.fleet.server_body(world.node.id, "not shared").await)
        .await;
    let member = world.fleet.user("member").await;
    // The last two must grant nothing: only an admin deletes, and nobody knows the other.
    let granted = [
        "power.start",
        "files.read",
        "server.delete",
        "files.everything",
    ];
    world.fleet.share(world.server, &member, &granted).await;
    let path = format!("/servers/{}", world.server);
    let before = world.snapshot().await;

    let list = world.fleet.get(&member, "/servers").await.json();
    assert_eq!(list["items"].as_array().map(Vec::len), Some(1), "{list}");
    assert_eq!(list["items"][0]["id"], json!(world.server));
    let may = json!(["power.start", "files.read"]);
    assert_eq!(list["items"][0]["permissions"], may);
    let server = world.fleet.get(&member, &path).await.json();
    assert_eq!(server["permissions"], may);

    for action in ["stop", "restart", "kill"] {
        let reply = world.fleet.power(&member, world.server, action).await;
        assert_problem(&reply, 403, "forbidden");
    }
    let reply = world.fleet.reinstall(&member, world.server, "smp").await;
    assert_problem(&reply, 403, "forbidden");
    let reply = world
        .fleet
        .delete_server(&member, world.server, "smp")
        .await;
    assert_problem(&reply, 403, "forbidden");
    for request in world.requests() {
        let expected = match request.area {
            Area::Admin | Area::CreateServer => 404,
            Area::Startup | Area::Upgrade => 403,
            _ => continue,
        };
        let reply = request.send(&world.fleet, Some(&member)).await;
        expect_problem(&request, &reply, expected);
    }
    assert_eq!(world.snapshot().await, before);

    let reply = world.fleet.power(&member, world.server, "start").await;
    assert_eq!(reply.status, 202, "{reply:?}");

    world.fleet.suspend(world.server).await;
    let server = world.fleet.get(&member, &path).await.json();
    assert_eq!(server["permissions"], json!([]));
    let reply = world.fleet.power(&member, world.server, "start").await;
    assert_problem(&reply, 403, "forbidden");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn archive_work_holds_off_a_reinstall_but_not_a_delete(pool: PgPool) {
    let world = World::new(&pool).await;
    let archive = Uuid::now_v7();
    let insert = "INSERT INTO jobs (id, kind, server_id, status) VALUES ($1, $2, $3, 'running')";
    sqlx::query(insert)
        .bind(archive)
        .bind("compress")
        .bind(world.server)
        .execute(&pool)
        .await
        .expect("one archive job");
    let second = sqlx::query(insert)
        .bind(Uuid::now_v7())
        .bind("extract")
        .bind(world.server)
        .execute(&pool)
        .await;
    assert!(second.is_err(), "a second archive job at the same time");

    let admin = &world.fleet.admin;
    let installs = |world: &World| {
        let kinds = world.node.kinds(world.server);
        kinds.iter().filter(|kind| **kind == "install").count()
    };
    let before = installs(&world);
    let reply = world.fleet.reinstall(admin, world.server, "smp").await;
    assert_problem(&reply, 409, "conflict");
    assert_eq!(installs(&world), before, "a reinstall reached the node");
    let open: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id = $1")
        .bind(archive)
        .fetch_one(&pool)
        .await
        .expect("the archive job");
    assert_eq!(open, "running");
    let reply = world.fleet.delete_server(admin, world.server, "smp").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    let job: (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM jobs WHERE id = $1")
            .bind(archive)
            .fetch_one(&pool)
            .await
            .expect("the archive job");
    assert_eq!(job.0, "failed");
    assert!(job.1.is_some());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_is_not_bound_by_suspension(pool: PgPool) {
    let world = World::new(&pool).await;
    world.fleet.suspend(world.server).await;

    let server = world
        .fleet
        .read(&format!("/servers/{}", world.server))
        .await;

    assert_eq!(server["permissions"].as_array().map(Vec::len), Some(27));
    let reply = world
        .fleet
        .power(&world.fleet.admin, world.server, "start")
        .await;
    assert_eq!(reply.status, 202, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_may_use_every_endpoint(pool: PgPool) {
    let world = World::new(&pool).await;
    let template = world.fleet.template().await["id"].clone();
    // Deleting the server and revoking the node come last: the others need them.
    let mut requests = world.requests();
    requests.sort_by_key(|request| {
        (
            request.path.ends_with("/revoke"),
            request.area == Area::DeleteServer,
            // The spare node is enrolled again before it is deleted.
            request.method == Method::DELETE,
            request.path.ends_with("/reinstall"),
        )
    });

    for mut request in requests {
        if request.area == Area::CreateServer {
            let body = request.body.as_mut().expect("a body");
            body["template_id"] = template.clone();
            body["variables"] = json!({ "EULA": "true" });
        }
        if request.path.ends_with("/reinstall") {
            // The power request before it started the server.
            world
                .node
                .report(world.server, kurogane_core::lifecycle::State::Offline)
                .await;
            world.fleet.server_state(world.server, "offline").await;
        }
        let reply = request.send(&world.fleet, Some(&world.fleet.admin)).await;
        let expected = match (&request.method, request.path.as_str()) {
            (&Method::GET | &Method::PUT | &Method::PATCH, _) => 200,
            (_, path) if path.ends_with("/import-egg") || path.ends_with("/upgrade") => 200,
            (_, "/servers") => 202,
            (_, "/admin/nodes" | "/admin/templates") => 201,
            (&Method::DELETE, path) if path.starts_with("/admin/") => 204,
            (_, path) if path.ends_with("/revoke") => 204,
            (_, path) if path.starts_with("/admin/") => 201,
            _ => 202,
        };
        assert_eq!(
            reply.status.as_u16(),
            expected,
            "{}: {reply:?}",
            request.label()
        );
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn every_write_needs_the_panels_own_origin(pool: PgPool) {
    let world = World::new(&pool).await;
    let before = world.snapshot().await;
    let writes: Vec<Request> = world
        .requests()
        .into_iter()
        .filter(|request| request.method != Method::GET)
        .collect();
    assert_eq!(writes.len(), 15, "every write of the contract");

    for request in &writes {
        for origin in [
            None,
            Some("null"),
            Some("https://evil.example.test"),
            Some("http://panel.example.test"),
            Some("https://panel.example.test.evil.test"),
        ] {
            let mut call = Call::new(request.method.clone(), &format!("/api/v1{}", request.path))
                .session(&world.fleet.admin.token);
            if let Some(origin) = origin {
                call = call.origin(origin);
            }
            if let Some(body) = &request.body {
                call = call.json(body);
            }
            let reply = world.fleet.panel.send(call).await;
            assert_eq!(reply.status, 403, "{} {origin:?}", request.label());
            assert_problem(&reply, 403, "origin_mismatch");
        }
    }
    assert_eq!(world.snapshot().await, before);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn those_who_may_not_write_learn_nothing_from_a_bad_body(pool: PgPool) {
    let world = World::new(&pool).await;

    for (path, body) in [
        ("/admin/nodes", json!({ "name": "", "public_address": "" })),
        (
            "/servers",
            json!({
                "name": "", "template_id": Uuid::now_v7(), "node_id": Uuid::now_v7(),
                "limits": { "memory_bytes": 0, "cpu_percent": 0, "disk_bytes": 0 }
            }),
        ),
        (
            "/admin/templates",
            json!({ "yaml": "", "source": "custom" }),
        ),
        ("/admin/templates/import-egg", json!({ "egg": "" })),
    ] {
        for user in [&world.owner, &world.stranger] {
            let reply = world.fleet.post(user, path, &body).await;
            assert_problem(&reply, 404, "not_found");
        }
    }
    // Nor may a bad change of startup settings tell anything.
    let startup = format!("/servers/{}/startup", world.server);
    let upgrade = format!("/servers/{}/upgrade", world.server);
    let bad = json!({ "command": "{{NOPE}}", "image": "none" });
    let wrong = json!({ "template_id": Uuid::now_v7() });
    let patch = world
        .fleet
        .request(Method::PATCH, &startup, Some(&world.stranger), Some(&bad))
        .await;
    assert_problem(&patch, 404, "not_found");
    let reply = world.fleet.post(&world.stranger, &upgrade, &wrong).await;
    assert_problem(&reply, 404, "not_found");
    let reply = world.fleet.post(&world.owner, &upgrade, &wrong).await;
    assert_problem(&reply, 403, "forbidden");
    // A wrong name must not be told apart by someone who may not delete.
    let reply = world
        .fleet
        .delete_server(&world.stranger, world.server, "wrong")
        .await;
    assert_problem(&reply, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_method_the_address_does_not_accept_is_a_problem_too(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    for (method, path) in [
        (Method::PUT, "/servers"),
        (Method::PATCH, "/admin/nodes"),
        (Method::DELETE, "/admin/templates"),
    ] {
        let reply = fleet.request(method, path, Some(&fleet.admin), None).await;
        assert_problem(&reply, 405, "method_not_allowed");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_member_with_one_startup_permission_may_do_what_it_covers(pool: PgPool) {
    let world = World::new(&pool).await;
    let path = format!("/servers/{}/startup", world.server);
    let body = json!({ "variables": { "NAME": "by-a-member" } });

    for (name, granted, read, write) in [
        ("reader", "startup.read", 200, 403),
        ("writer", "startup.write", 403, 200),
        ("files", "files.write", 403, 403),
        ("console", "console.write", 403, 403),
    ] {
        let member = world.fleet.user(name).await;
        world.fleet.share(world.server, &member, &[granted]).await;

        let got = world.fleet.get(&member, &path).await;
        assert_eq!(got.status.as_u16(), read, "{granted}: {got:?}");
        let got = world
            .fleet
            .request(Method::PATCH, &path, Some(&member), Some(&body))
            .await;
        assert_eq!(got.status.as_u16(), write, "{granted}: {got:?}");
    }
}

/// Every endpoint of `docs/api/files.md`, with the permission it needs and its success.
fn file_requests(world: &filenode::World) -> Vec<(Method, String, Option<Value>, &str, u16)> {
    let under = |rest: &str| {
        world
            .at(rest)
            .strip_prefix("/api/v1")
            .expect("an API path")
            .to_owned()
    };
    let get = |rest: &str, needs, success| (Method::GET, under(rest), None, needs, success);
    let post = |rest: &str, body: Value, needs, success| {
        (Method::POST, under(rest), Some(body), needs, success)
    };
    vec![
        get("/files?path=/", "files.read", 200),
        get("/files/content?path=/a", "files.read", 200),
        // The body is JSON here, which to this endpoint is bytes like any other.
        (
            Method::PUT,
            under("/files/content?path=/b"),
            Some(json!({})),
            "files.write",
            204,
        ),
        post(
            "/files/directories",
            json!({ "path": "/d" }),
            "files.write",
            204,
        ),
        post(
            "/files/rename",
            json!({ "from": "/c", "to": "/d" }),
            "files.write",
            204,
        ),
        post(
            "/files/delete",
            json!({ "paths": ["/c"] }),
            "files.write",
            204,
        ),
        post(
            "/files/compress",
            json!({ "paths": ["/c"], "destination": "/c.zip" }),
            "files.write",
            202,
        ),
        post(
            "/files/extract",
            json!({ "path": "/c.zip", "destination": "/e" }),
            "files.write",
            202,
        ),
        get("/sftp", "files.sftp", 200),
        (
            Method::POST,
            under("/sftp/password"),
            None,
            "files.sftp",
            201,
        ),
        (
            Method::PUT,
            under("/sftp/password"),
            Some(json!({ "password": "chosen for this server" })),
            "files.sftp",
            204,
        ),
        (
            Method::DELETE,
            under("/sftp/password"),
            None,
            "files.sftp",
            204,
        ),
    ]
}

/// Sends each file request as `user` and checks the status that `expected` names for the
/// permission it needs. What is refused must not reach the node or touch a password.
async fn check_files(
    world: &filenode::World,
    user: Option<&User>,
    expected: impl Fn(&str, u16) -> u16,
) {
    for (method, path, body, needs, success) in file_requests(world) {
        let label = format!("{method} {path}");
        let status = expected(needs, success);
        let before = (world.node.asked(), passwords(world).await);
        let reply = world
            .fleet
            .request(method, &path, user, body.as_ref())
            .await;
        assert_eq!(reply.status.as_u16(), status, "{label}: {reply:?}");
        if status >= 400 {
            let code = match status {
                401 => "unauthenticated",
                403 => "forbidden",
                _ => "not_found",
            };
            assert_problem(&reply, status, code);
            assert_eq!(
                (world.node.asked(), passwords(world).await),
                before,
                "{label}"
            );
        }
        if status == 202 {
            // The next archive job needs this one out of the way.
            let job = uuid(&reply.json()["job"]["id"]);
            world.node.job(job, world.server, 100, true, "").await;
            world.fleet.job_status(job, "succeeded").await;
        }
    }
}

async fn passwords(world: &filenode::World) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT id FROM sftp_credentials ORDER BY id")
        .fetch_all(&world.fleet.pool)
        .await
        .expect("credentials")
}

async fn files_world(pool: &PgPool) -> filenode::World {
    let world = filenode::World::new(pool).await;
    world.node.put("a", "data");
    world
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nobody_signed_in_gets_no_files(pool: PgPool) {
    let world = files_world(&pool).await;
    check_files(&world, None, |_, _| 401).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_stranger_cannot_learn_that_the_files_exist(pool: PgPool) {
    let world = files_world(&pool).await;
    let stranger = world.fleet.user("stranger").await;
    check_files(&world, Some(&stranger), |_, _| 404).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_owner_may_do_everything_with_files(pool: PgPool) {
    let world = files_world(&pool).await;
    check_files(&world, Some(&world.owner), |_, success| success).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_may_do_everything_with_files_even_when_suspended(pool: PgPool) {
    let world = files_world(&pool).await;
    world.fleet.suspend(world.server).await;
    check_files(&world, Some(&world.fleet.admin), |_, success| success).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_suspended_owner_gets_no_files(pool: PgPool) {
    let world = files_world(&pool).await;
    world.fleet.suspend(world.server).await;
    check_files(&world, Some(&world.owner), |_, _| 403).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_member_with_one_file_permission_may_do_what_it_covers(pool: PgPool) {
    let world = files_world(&pool).await;
    for (name, granted) in [
        ("reader", "files.read"),
        ("writer", "files.write"),
        ("sftp", "files.sftp"),
        ("console", "console.read"),
    ] {
        let member = world.fleet.user(name).await;
        world.fleet.share(world.server, &member, &[granted]).await;
        check_files(&world, Some(&member), |needs, success| {
            if needs == granted { success } else { 403 }
        })
        .await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn every_file_write_needs_the_panels_own_origin(pool: PgPool) {
    let world = files_world(&pool).await;
    let writes: Vec<_> = file_requests(&world)
        .into_iter()
        .filter(|(method, ..)| method != Method::GET)
        .collect();
    assert_eq!(writes.len(), 9, "every write of the contract");

    for (method, path, body, ..) in writes {
        for origin in [None, Some("null"), Some("https://evil.example.test")] {
            let mut call =
                Call::new(method.clone(), &format!("/api/v1{path}")).session(&world.owner.token);
            if let Some(origin) = origin {
                call = call.origin(origin);
            }
            if let Some(body) = &body {
                call = call.json(body);
            }
            let reply = world.fleet.panel.send(call).await;
            assert_eq!(reply.status, 403, "{method} {path} {origin:?}: {reply:?}");
            assert_problem(&reply, 403, "origin_mismatch");
        }
    }
    assert_eq!(world.node.asked(), 0);
    assert!(passwords(&world).await.is_empty());
}
