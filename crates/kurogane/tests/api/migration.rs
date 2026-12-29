//! Copying servers from a Pterodactyl panel, from `docs/api/migration.md`. The other panel is a fake
//! that answers as the 1.x transformers do, and the node here is a fake that says what it is told.

use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{StatusCode, header},
    response::Response,
};
use kurogane_core::lifecycle::State as Lifecycle;
use kurogane_db::PgPool;
use kurogane_proto::v1::{BackupMade, BackupRequest, backup_request::Operation};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    email, filenode::*, fleet::*, gateway::*, people::assert_status, people::audited, support::*,
};

const KEY: &str = "ptlc_SECRETKEY0123456789abcdefghijklmnop";
const SOURCE_PASSWORD: &str = "SECRET-source-password-93";
const IMAGE: &str = "ghcr.io/example/game:latest";

#[derive(Default)]
struct Answers {
    by_path: HashMap<String, Value>,
    /// Method, path and query, and the `Authorization` header.
    asked: Vec<(String, String, String)>,
    redirect_to: Option<String>,
    /// Answers `429` once.
    busy: bool,
    huge: bool,
}

pub struct Ptero {
    pub url: String,
    answers: Arc<Mutex<Answers>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Ptero {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn answer(State(answers): State<Arc<Mutex<Answers>>>, request: Request) -> Response {
    let mut answers = answers.lock().expect("answers");
    let path = request.uri().path().to_owned();
    let asked = request
        .uri()
        .path_and_query()
        .map(ToString::to_string)
        .unwrap_or_default();
    let key = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    answers
        .asked
        .push((request.method().to_string(), asked, key));
    let response = Response::builder();
    let built = if let Some(to) = &answers.redirect_to {
        response
            .status(StatusCode::FOUND)
            .header(header::LOCATION, format!("{to}{path}"))
            .body(Body::empty())
    } else if std::mem::take(&mut answers.busy) {
        response
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header(header::RETRY_AFTER, "0")
            .body(Body::empty())
    } else if answers.huge {
        response.body(Body::from(vec![b' '; (16 << 20) + 1]))
    } else {
        match answers.by_path.get(&path) {
            Some(value) => response.body(Body::from(value.to_string())),
            None => response.status(StatusCode::NOT_FOUND).body(Body::empty()),
        }
    };
    built.expect("a response")
}

fn one(attributes: Value) -> Value {
    json!({ "object": "x", "attributes": attributes })
}

fn list(items: Vec<Value>) -> Value {
    let data: Vec<Value> = items.into_iter().map(one).collect();
    json!({ "object": "list", "data": data, "meta": { "pagination": { "total_pages": 1 } } })
}

/// The UUID of the source's nth server.
pub fn source_id(n: u32) -> String {
    format!("{n:08}-1111-4222-8333-444444444444")
}

fn server(n: u32, ports: &[u16]) -> Value {
    let allocations = ports
        .iter()
        .enumerate()
        .map(|(i, port)| json!({ "id": n * 10 + i as u32, "port": port, "notes": null }))
        .collect();
    let variable = |key: &str, value: &str, rules: &str| {
        json!({
            "name": key, "description": "", "env_variable": key, "default_value": "20",
            "user_viewable": true, "user_editable": true, "rules": rules, "server_value": value,
        })
    };
    json!({
        "uuid": source_id(n), "name": format!("smp-{n}"), "status": null, "suspended": false,
        "limits": { "memory": 1024, "disk": 2048, "cpu": 100, "swap": 0, "threads": null },
        "feature_limits": { "databases": 2, "allocations": 3, "backups": 1 },
        "user": 2, "node": 1, "allocation": n * 10, "nest": 1, "egg": 5,
        "container": { "startup_command": "./run --players {{PLAYERS}}", "image": IMAGE },
        "relationships": {
            "allocations": list(allocations),
            "subusers": list(vec![json!({
                "user_id": 3,
                "permissions": [
                    "websocket.connect", "control.console", "file.read", "startup.update",
                    "user.create",
                ],
            })]),
            "variables": list(vec![variable("PLAYERS", "32", "required|integer|max:100")]),
        },
    })
}

impl Ptero {
    pub async fn start(servers: &[(u32, &[u16])]) -> Self {
        let mut by_path = HashMap::from([
            (
                "/api/client/account".to_owned(),
                one(
                    json!({ "id": 1, "admin": true, "username": "boss", "email": "boss@old.test" }),
                ),
            ),
            (
                "/api/application/nodes".to_owned(),
                list(vec![json!({
                    "id": 1, "name": "old-1", "fqdn": "old.example.test", "daemon_sftp": 2022,
                    "maintenance_mode": false,
                })]),
            ),
            (
                "/api/application/users".to_owned(),
                list(vec![
                    json!({ "id": 2, "username": "ada", "email": "ada@old.test" }),
                    json!({ "id": 3, "username": "whoever", "email": "Friend@example.test" }),
                ]),
            ),
            (
                "/api/application/servers".to_owned(),
                list(servers.iter().map(|(n, ports)| server(*n, ports)).collect()),
            ),
            (
                "/api/application/nests/1/eggs/5".to_owned(),
                one(json!({
                    "name": "Some Game", "description": "A game.",
                    "docker_images": { "Game": IMAGE },
                    "startup": "./run --players {{PLAYERS}}",
                    "config": {
                        "files": {}, "startup": { "done": "Ready" }, "stop": "stop", "logs": {},
                        "file_denylist": [], "extends": null,
                    },
                    "script": {
                        "privileged": false, "install": "echo hello", "entry": "bash",
                        "container": "debian:13", "extends": null,
                    },
                    "relationships": { "variables": list(vec![json!({
                        "name": "Players", "description": "", "env_variable": "PLAYERS",
                        "default_value": "20", "user_viewable": true, "user_editable": true,
                        "rules": "required|integer|max:100",
                    })]) },
                })),
            ),
        ]);
        for (n, _) in servers {
            let under = format!("/api/client/servers/{}", source_id(*n));
            by_path.insert(under.clone(), one(json!({ "egg_features": [] })));
            by_path.insert(
                format!("{under}/resources"),
                one(json!({ "current_state": "offline" })),
            );
            by_path.insert(
                format!("{under}/schedules"),
                list(vec![json!({
                    "name": "Nightly", "only_when_online": false,
                    "cron": {
                        "minute": "0", "hour": "4", "day_of_month": "*", "month": "*",
                        "day_of_week": "*",
                    },
                    "relationships": { "tasks": list(vec![json!({
                        "sequence_id": 1, "action": "power", "payload": "restart",
                        "time_offset": 0, "continue_on_failure": false,
                    })]) },
                })]),
            );
        }
        let answers = Arc::new(Mutex::new(Answers {
            by_path,
            ..Answers::default()
        }));
        let app = Router::new().fallback(answer).with_state(answers.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let url = format!("http://{}", listener.local_addr().expect("an address"));
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("the fake panel");
        });
        Self { url, answers, task }
    }

    fn change(&self, change: impl FnOnce(&mut Answers)) {
        change(&mut self.answers.lock().expect("answers"));
    }

    fn asked(&self) -> Vec<(String, String, String)> {
        self.answers.lock().expect("answers").asked.clone()
    }
}

/// A panel with a node that has the ports 25640 to 25649.
pub struct Copying {
    pub fleet: Fleet,
    pub port: u16,
    pub node: FileNode,
}

impl Copying {
    pub async fn new(pool: &PgPool) -> Self {
        let (fleet, port) = listening(pool).await;
        let node = FileNode::join(&fleet, port, "london-01").await;
        fleet.allocate(node.id, "25640-25649").await;
        // A node asked to delete what it no longer holds.
        node.script(|script| script.deleted = true);
        Self { fleet, port, node }
    }

    pub async fn connect(&self, url: &str) -> Reply {
        let body = json!({ "url": url, "api_key": KEY, "password": SOURCE_PASSWORD });
        self.fleet
            .post(&self.fleet.admin, "/admin/migrations", &body)
            .await
    }

    pub async fn connected(&self, source: &Ptero) -> Uuid {
        uuid(&assert_status(&self.connect(&source.url).await, 201).json()["id"])
    }

    pub async fn ask(&self, id: Uuid, servers: &[u32]) -> Reply {
        let servers: Vec<Value> = servers
            .iter()
            .map(|n| json!({ "source_id": source_id(*n) }))
            .collect();
        let body = json!({
            "node_id": self.node.id, "fingerprint": HOST_KEY, "servers": servers,
            "time_zone": "Europe/London",
        });
        let path = format!("/admin/migrations/{id}/servers");
        self.fleet.post(&self.fleet.admin, &path, &body).await
    }

    /// The nth request to copy files.
    pub async fn import(&self, nth: usize) -> (Uuid, Uuid, BackupRequest) {
        let request = self.node.backup_request("import", nth).await;
        let job = Uuid::parse_str(&request.id).expect("a job");
        let server = Uuid::parse_str(&request.server_id).expect("a server");
        (job, server, request)
    }

    pub async fn item(&self, id: Uuid, name: &str, status: &str) -> Value {
        let found = |body: &Value| {
            body["servers"]
                .as_array()
                .and_then(|all| {
                    all.iter()
                        .find(|s| s["name"] == name && s["status"] == status)
                })
                .cloned()
        };
        let body = self
            .fleet
            .until(&format!("/admin/migrations/{id}"), status, |body| {
                found(body).is_some()
            })
            .await;
        found(&body).expect("the item")
    }

    async fn nothing_is_left(&self) {
        let deadline = tokio::time::Instant::now() + SOON;
        while self.fleet.count("servers").await > 0 {
            assert!(tokio::time::Instant::now() < deadline, "a server is left");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let held: i64 =
            sqlx::query_scalar("SELECT count(*) FROM allocations WHERE server_id IS NOT NULL")
                .fetch_one(&self.fleet.pool)
                .await
                .expect("ports");
        assert_eq!(held, 0);
    }
}

#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logged {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

async fn everything_stored(pool: &PgPool) -> String {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables WHERE table_schema = 'public'",
    )
    .fetch_all(pool)
    .await
    .expect("the tables");
    let mut all = String::new();
    for table in tables {
        let rows: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT coalesce(string_agg(t::text, ' '), '') FROM \"{table}\" t"
        )))
        .fetch_one(pool)
        .await
        .expect("the rows");
        all.push_str(&rows);
    }
    all
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_is_copied_with_what_belongs_to_it(pool: PgPool) {
    let logged = Logged::default();
    let writer = logged.clone();
    // The test runs on one thread, so this hears every task.
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let world = Copying::new(&pool).await;
    // Holds 25640, the source's primary port.
    let taken = world.node.installing(&world.fleet, "first").await;
    let friend = world.fleet.user("friend").await;
    let ada = world.fleet.user("ada").await;
    let source = Ptero::start(&[(1, &[25640, 25645])]).await;
    source.change(|answers| answers.busy = true);
    let mut answers = String::new();

    let reply = world.connect(&source.url).await;
    let body = assert_status(&reply, 201).json();
    answers.push_str(&reply.text());
    let id = uuid(&body["id"]);
    assert_eq!(body["connected"], true);
    assert_eq!(body["nodes"][0]["sftp_port"], 2022);
    assert_eq!(body["available"][0]["template"], "Some Game");
    assert_eq!(body["available"][0]["owner_email"], "ada@old.test");
    assert_eq!(body["available"][0]["problems"], json!([]));

    let path = format!("/admin/migrations/{id}/host-key");
    let ask = json!({ "source_node_id": 1, "node_id": world.node.id });
    let reply = world.fleet.post(&world.fleet.admin, &path, &ask).await;
    assert_eq!(assert_status(&reply, 200).json()["fingerprint"], HOST_KEY);

    let reply = world.ask(id, &[1]).await;
    let body = assert_status(&reply, 202).json();
    answers.push_str(&reply.text());
    // The friend has an account by that address already, and `ada` is taken as a name.
    let links = body["links"].as_array().expect("links");
    assert_eq!(links.len(), 1, "{body}");
    assert_eq!(links[0]["username"], "ada-2");
    assert_eq!(links[0]["email"], "ada@old.test");
    let link = links[0]["url"].as_str().expect("a link");
    assert!(link.contains("/reset-password#"), "{link}");

    let (job, server, request) = world.import(1).await;
    let Some(Operation::Import(files)) = request.operation else {
        panic!("{request:?}");
    };
    assert_eq!(files.host, "old.example.test");
    assert_eq!(files.port, 2022);
    assert_eq!(files.username, "boss.00000001");
    assert_eq!(files.password, SOURCE_PASSWORD);
    assert_eq!(files.fingerprint, HOST_KEY);

    // Nothing may start or change it meanwhile.
    let admin = &world.fleet.admin;
    assert_problem(
        &world.fleet.power(admin, server, "start").await,
        409,
        "conflict",
    );
    let reply = world.fleet.reinstall(admin, server, "smp-1").await;
    assert_problem(&reply, 409, "conflict");
    let backups = format!("/servers/{server}/backups");
    let reply = world
        .fleet
        .post(admin, &backups, &json!({ "name": "no" }))
        .await;
    assert_problem(&reply, 409, "conflict");
    let files = format!("/api/v1/servers/{server}/files/content?path=%2Fa.txt");
    let upload = Call::new(axum::http::Method::PUT, &files)
        .origin(ORIGIN)
        .header("content-type", "application/octet-stream")
        .session(&admin.token)
        .body(b"late");
    assert_problem(&world.fleet.panel.send(upload).await, 409, "conflict");
    let other = FileNode::join(&world.fleet, world.port, "paris-01").await;
    world.fleet.allocate(other.id, "25700-25704").await;
    let moving = json!({ "node_id": other.id });
    let path = format!("/servers/{server}/move");
    let reply = world.fleet.post(admin, &path, &moving).await;
    assert_problem(&reply, 409, "conflict");
    let node = format!("/admin/nodes/{}", world.node.id);
    let reply = world
        .fleet
        .request(axum::http::Method::DELETE, &node, Some(admin), None)
        .await;
    assert_eq!(reply.status, 409, "{}", reply.text());

    world
        .node
        .made(
            job,
            server,
            BackupMade {
                size_bytes: 7,
                notes: vec!["One link was left out.".to_owned()],
                ..BackupMade::default()
            },
        )
        .await;
    let item = world.item(id, "smp-1", "done").await;
    assert_eq!(item["progress"], 100);
    let notes = item["notes"].to_string();
    for said in [
        "Port 25640 is taken here",
        "One link was left out.",
        "startup.update, user.create",
        "schedules are paused",
    ] {
        assert!(notes.contains(said), "{said}: {notes}");
    }
    let copied = world.fleet.server_state(server, "offline").await;
    answers.push_str(&copied.to_string());

    let pool = &world.fleet.pool;
    let row: (String, i64, i32, i64, i16, i16, i16, Option<String>) = sqlx::query_as(
        "SELECT u.username, memory_bytes, cpu_percent, disk_bytes, database_limit, backup_limit, \
                port_limit, startup FROM servers s JOIN users u ON u.id = s.owner_id \
         WHERE s.id = $1",
    )
    .bind(server)
    .fetch_one(pool)
    .await
    .expect("the server");
    assert_eq!(
        row,
        ("ada-2".to_owned(), 1 << 30, 100, 2 << 30, 2, 1, 2, None)
    );
    let ports: Vec<(i32, bool)> = sqlx::query_as(
        "SELECT DISTINCT port, is_primary FROM allocations WHERE server_id = $1 ORDER BY port",
    )
    .bind(server)
    .fetch_all(pool)
    .await
    .expect("ports");
    // 25645 keeps its number; 25640 is the other server's.
    assert_eq!(ports, [(25641, true), (25645, false)]);
    let value: String = sqlx::query_scalar(
        "SELECT value FROM server_variables WHERE server_id = $1 AND key = 'PLAYERS'",
    )
    .bind(server)
    .fetch_one(pool)
    .await
    .expect("a value");
    assert_eq!(value, "32");
    let members: Vec<(Uuid, Vec<String>)> =
        sqlx::query_as("SELECT user_id, permissions FROM server_members WHERE server_id = $1")
            .bind(server)
            .fetch_all(pool)
            .await
            .expect("members");
    // Not `startup.write` without the image, and nothing for one of the four rights on people.
    assert_eq!(
        members,
        [(
            friend.id,
            vec!["console.read".to_owned(), "console.write".to_owned()]
        )]
    );
    let enabled: Vec<bool> =
        sqlx::query_scalar("SELECT enabled FROM schedules WHERE server_id = $1")
            .bind(server)
            .fetch_all(pool)
            .await
            .expect("schedules");
    assert_eq!(enabled, [false]);
    let created = audited(pool, "server.create").await;
    let from = created
        .iter()
        .find(|row| row["target_id"] == server.to_string())
        .expect("an entry");
    assert_eq!(from["details"]["from"], "127.0.0.1", "{from}");
    assert_ne!(ada.id, taken);

    // Only `GET` reached the source, with the key and no route that it records.
    let asked = source.asked();
    assert!(asked.len() > 8, "{asked:?}");
    for (method, path, key) in &asked {
        assert_eq!(method, "GET", "{path}");
        assert_eq!(key, &format!("Bearer {KEY}"));
        for recorded in [
            "/files",
            "/download",
            "/backups",
            "/databases",
            "/websocket",
        ] {
            assert!(!path.contains(recorded), "{path}");
        }
    }

    answers.push_str(&world.fleet.read("/admin/migrations").await.to_string());
    let reply = world
        .fleet
        .request(
            axum::http::Method::DELETE,
            &format!("/admin/migrations/{id}"),
            Some(admin),
            None,
        )
        .await;
    assert_status(&reply, 204);
    let stored = everything_stored(pool).await;
    let log = String::from_utf8_lossy(&logged.0.lock().expect("log")).into_owned();
    for secret in [KEY, SOURCE_PASSWORD] {
        assert!(!answers.contains(secret), "in an answer");
        assert!(!stored.contains(secret), "in the database");
        assert!(!log.contains(secret), "in the log");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn with_email_set_up_the_link_goes_by_letter(pool: PgPool) {
    let world = Copying::new(&pool).await;
    let smtp = email::set_up(&world.fleet).await;
    let source = Ptero::start(&[(1, &[25640])]).await;
    let id = world.connected(&source).await;
    let body = assert_status(&world.ask(id, &[1]).await, 202).json();
    for link in body["links"].as_array().expect("links") {
        assert_eq!(link["url"], Value::Null, "{link}");
    }
    let letters = smtp.wait(2).await;
    let owner = letters
        .iter()
        .find(|letter| letter.to.contains("ada@old.test"))
        .expect("the owner's");
    assert!(!owner.token("reset-password").is_empty());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_source_that_cannot_be_trusted_is_refused(pool: PgPool) {
    let world = Copying::new(&pool).await;
    let elsewhere = Ptero::start(&[]).await;
    let source = Ptero::start(&[(1, &[25640])]).await;

    source.change(|answers| answers.redirect_to = Some(elsewhere.url.clone()));
    let reply = world.connect(&source.url).await;
    assert_problem(&reply, 422, "validation_failed");
    assert!(reply.text().contains("redirect"), "{}", reply.text());
    assert_eq!(elsewhere.asked(), []);

    source.change(|answers| {
        answers.redirect_to = None;
        answers.huge = true;
    });
    let reply = world.connect(&source.url).await;
    assert!(reply.text().contains("too large"), "{}", reply.text());

    source.change(|answers| {
        answers.huge = false;
        answers.by_path.insert(
            "/api/client/account".to_owned(),
            one(json!({ "admin": false, "username": "someone" })),
        );
    });
    assert_problem(&world.connect(&source.url).await, 422, "validation_failed");
    assert_problem(
        &world.connect("ftp://old.example.test").await,
        422,
        "validation_failed",
    );
    assert_eq!(world.fleet.count("migrations").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_runs_on_the_source_is_copied_only_when_asked(pool: PgPool) {
    let world = Copying::new(&pool).await;
    let source = Ptero::start(&[(1, &[25640])]).await;
    source.change(|answers| {
        answers.by_path.insert(
            format!("/api/client/servers/{}/resources", source_id(1)),
            one(json!({ "current_state": "running" })),
        );
    });
    let id = world.connected(&source).await;
    assert_problem(&world.ask(id, &[1]).await, 409, "conflict");
    assert_eq!(world.fleet.count("users").await, 1);
    assert_eq!(world.fleet.count("migration_servers").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_is_not_accepted_here_is_replaced_and_said(pool: PgPool) {
    let world = Copying::new(&pool).await;
    let source = Ptero::start(&[(1, &[25640]), (2, &[25641])]).await;
    let command = "./run --players {{PLAYERS}} --fast";
    source.change(|answers| {
        let servers = answers
            .by_path
            .get_mut("/api/application/servers")
            .expect("the servers");
        let first = &mut servers["data"][0]["attributes"];
        first["limits"]["memory"] = json!(0);
        first["limits"]["swap"] = json!(512);
        first["container"] = json!({ "startup_command": command, "image": "other/image" });
        first["relationships"]["allocations"]["data"][0]["attributes"]["notes"] = json!("game");
        first["relationships"]["variables"]["data"][0]["attributes"]["server_value"] = json!("500");
        servers["data"][1]["attributes"]["suspended"] = json!(true);
    });
    let id = world.connected(&source).await;
    let body = world.fleet.read(&format!("/admin/migrations/{id}")).await;
    assert_ne!(body["available"][1]["problems"], json!([]), "{body}");
    assert_problem(&world.ask(id, &[2]).await, 409, "conflict");
    // The source has no memory limit, so one has to be given.
    assert_problem(&world.ask(id, &[1]).await, 422, "validation_failed");
    assert_eq!(world.fleet.count("migration_servers").await, 0);

    let limits = json!({ "memory_bytes": 1 << 30, "cpu_percent": 100, "disk_bytes": 2_i64 << 30 });
    let ask = json!({
        "node_id": world.node.id, "fingerprint": HOST_KEY, "time_zone": "UTC",
        "servers": [{ "source_id": source_id(1), "limits": limits }],
    });
    let path = format!("/admin/migrations/{id}/servers");
    let reply = world.fleet.post(&world.fleet.admin, &path, &ask).await;
    let body = assert_status(&reply, 202).json();
    let notes = body["servers"][0]["notes"].to_string();
    for said in ["other/image", "value of PLAYERS", "Swap"] {
        assert!(notes.contains(said), "{said}: {notes}");
    }
    let (_, server, _) = world.import(1).await;
    let (image, startup, note): (String, Option<String>, String) = sqlx::query_as(
        "SELECT s.image, s.startup, a.note FROM servers s \
         JOIN allocations a ON a.server_id = s.id AND a.is_primary WHERE s.id = $1 LIMIT 1",
    )
    .bind(server)
    .fetch_one(&pool)
    .await
    .expect("the server");
    assert_eq!(
        (image.as_str(), startup.as_deref(), note.as_str()),
        (IMAGE, Some(command), "game")
    );
    let values: i64 = sqlx::query_scalar("SELECT count(*) FROM server_variables")
        .fetch_one(&pool)
        .await
        .expect("values");
    assert_eq!(values, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_replacement_port_is_not_one_that_another_copy_needs(pool: PgPool) {
    let world = Copying::new(&pool).await;
    // The node has neither 30000 nor 30001, and 25641 is the lowest that is free. Two are
    // copied at once, so the third, which has it, still waits when they choose.
    let source = Ptero::start(&[(1, &[25640, 30000]), (2, &[25645, 30001]), (3, &[25641])]).await;
    let id = world.connected(&source).await;
    assert_status(&world.ask(id, &[1, 2, 3]).await, 202);
    world.import(1).await;
    world.import(2).await;
    let held: Vec<i32> = sqlx::query_scalar(
        "SELECT DISTINCT port FROM allocations WHERE server_id IS NOT NULL ORDER BY port",
    )
    .fetch_all(&pool)
    .await
    .expect("ports");
    assert_eq!(held, [25640, 25642, 25643, 25645]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_copy_that_fails_or_is_cancelled_leaves_nothing_behind(pool: PgPool) {
    let world = Copying::new(&pool).await;
    let source = Ptero::start(&[(1, &[25640]), (2, &[25641]), (3, &[25642])]).await;
    let id = world.connected(&source).await;
    assert_status(&world.ask(id, &[1, 2, 3]).await, 202);
    // Two at once, so the third waits.
    let first = world.import(1).await;
    let second = world.import(2).await;
    assert_problem(&world.ask(id, &[1]).await, 409, "conflict");
    let all = world.fleet.read(&format!("/admin/migrations/{id}")).await;
    let waiting = all["servers"]
        .as_array()
        .expect("servers")
        .iter()
        .find(|s| s["status"] == "waiting")
        .expect("one waits")
        .clone();
    let name = |server: Uuid| {
        let pool = world.fleet.pool.clone();
        async move {
            sqlx::query_scalar::<_, String>("SELECT name FROM servers WHERE id = $1")
                .bind(server)
                .fetch_one(&pool)
                .await
                .expect("a name")
        }
    };
    let (failing, cancelled) = (name(first.1).await, name(second.1).await);
    let cancel = |item: &Value| {
        let path = format!(
            "/admin/migrations/{id}/servers/{}/cancel",
            uuid(&item["id"])
        );
        let world = &world;
        async move {
            world
                .fleet
                .post(&world.fleet.admin, &path, &json!({}))
                .await
        }
    };
    assert_status(&cancel(&waiting).await, 202);
    let waiting_name = waiting["name"].as_str().expect("a name");
    world.item(id, waiting_name, "cancelled").await;

    world
        .node
        .job(
            first.0,
            first.1,
            10,
            true,
            "The other panel closed the connection.",
        )
        .await;
    let item = world.item(id, &failing, "failed").await;
    assert_eq!(item["error"], "The other panel closed the connection.");

    let item = world.item(id, &cancelled, "copying").await;
    assert_status(&cancel(&item).await, 202);
    let item = world.item(id, &cancelled, "cancelled").await;
    world.node.backup_request("cancel", 1).await;
    assert_problem(&cancel(&item).await, 409, "conflict");
    world.nothing_is_left().await;
    for (name, status) in [(&failing, "failed"), (&cancelled, "cancelled")] {
        assert_eq!(world.item(id, name, status).await["server_id"], Value::Null);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_deleted_while_it_is_copied_ends_the_copy(pool: PgPool) {
    let world = Copying::new(&pool).await;
    let source = Ptero::start(&[(1, &[25640])]).await;
    let id = world.connected(&source).await;
    assert_status(&world.ask(id, &[1]).await, 202);
    let (_, server, _) = world.import(1).await;
    let reply = world
        .fleet
        .delete_server(&world.fleet.admin, server, "smp-1")
        .await;
    assert_status(&reply, 202);
    let item = world.item(id, "smp-1", "failed").await;
    assert_eq!(item["server_id"], Value::Null);
    world.nothing_is_left().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_of_the_panel_ends_a_copy_and_forgets_the_key(pool: PgPool) {
    let mut world = Copying::new(&pool).await;
    let source = Ptero::start(&[(1, &[25640])]).await;
    let id = world.connected(&source).await;
    assert_status(&world.ask(id, &[1]).await, 202);
    let (_, server, _) = world.import(1).await;
    world.node.report(server, Lifecycle::Created).await;

    world.port = free_port();
    let mut config = fleet_config(&world.fleet.data);
    config.node_listen = format!("127.0.0.1:{}", world.port)
        .parse()
        .expect("address");
    // The old panel is not told: a process that is killed says goodbye to nobody.
    world.fleet.state = kurogane::AppState::new(world.fleet.pool.clone(), config);
    start_services(&world.fleet.state).await;
    world.fleet.panel = Panel::from_state(world.fleet.state.clone());
    world.node.target = world.node.target.clone().at(world.port);
    world.node = world.node.reconnect(hello()).await;

    let item = world.item(id, "smp-1", "failed").await;
    assert_eq!(
        item["error"],
        "The panel restarted before the copy was done."
    );
    let body = world.fleet.read(&format!("/admin/migrations/{id}")).await;
    assert_eq!(body["connected"], false);
    assert_eq!(body["available"], json!([]));
    assert_problem(&world.ask(id, &[1]).await, 409, "conflict");
    world.nothing_is_left().await;
}
