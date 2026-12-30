//! The file, job and SFTP endpoints, against a node that is driven through the hub.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::http::Method;
use kurogane_db::PgPool;
use kurogane_proto::v1::{
    self, FileEntry, FileJobStatus, FileKind, FileOutcome, FileResponse, Hello, NodeMessage,
    file_request::Operation, node_message, panel_message,
};
use serde_json::{Value, json};
use tokio::{sync::mpsc, time::timeout};
use uuid::Uuid;

use super::testing::{Caller, ORIGIN, Panel, SOON, until};
use crate::hub::Connection;

type Answer = Box<dyn FnMut(&Operation) -> Option<FileResponse> + Send>;

struct FileNode {
    panel_state: crate::AppState,
    connection: Arc<Connection>,
    requests: mpsc::UnboundedReceiver<v1::FileRequest>,
    answer: Arc<Mutex<Answer>>,
}

fn outcome(outcome: FileOutcome) -> FileResponse {
    FileResponse {
        outcome: outcome.into(),
        detail: "the node's own words".into(),
        ..Default::default()
    }
}

impl FileNode {
    async fn connect(panel: &Panel, node: Uuid, jobs: Vec<FileJobStatus>) -> Self {
        let hello = Hello {
            file_jobs: jobs,
            ..Default::default()
        };
        let mut connection = panel.state.hub.connect(node, hello).await;
        let mut messages = std::mem::replace(&mut connection.messages, mpsc::channel(1).1);
        let connection = Arc::new(connection);
        let answer: Arc<Mutex<Answer>> =
            Arc::new(Mutex::new(Box::new(|_| Some(outcome(FileOutcome::Ok)))));
        let (seen, requests) = mpsc::unbounded_channel();
        tokio::spawn({
            let hub = panel.state.hub.clone();
            let connection = connection.clone();
            let answer = answer.clone();
            async move {
                while let Some(message) = messages.recv().await {
                    let Some(panel_message::Message::File(request)) = message.message else {
                        continue;
                    };
                    let response = request
                        .operation
                        .as_ref()
                        .and_then(|operation| (answer.lock().expect("rule"))(operation));
                    let id = request.id.clone();
                    let _ = seen.send(request);
                    if let Some(mut response) = response {
                        response.request_id = id;
                        let message = NodeMessage {
                            message: Some(node_message::Message::File(response)),
                        };
                        hub.received(&connection, message).await;
                    }
                }
            }
        });
        Self {
            panel_state: panel.state.clone(),
            connection,
            requests,
            answer,
        }
    }

    fn answers(&self, answer: impl FnMut(&Operation) -> Option<FileResponse> + Send + 'static) {
        *self.answer.lock().expect("rule") = Box::new(answer);
    }

    fn says(&self, what: FileOutcome) {
        self.answers(move |_| Some(outcome(what)));
    }

    async fn request(&mut self) -> v1::FileRequest {
        timeout(SOON, self.requests.recv())
            .await
            .expect("a request")
            .expect("connected")
    }

    async fn operation(&mut self) -> Operation {
        self.request().await.operation.expect("an operation")
    }

    fn asked_nothing(&mut self) {
        assert!(self.requests.try_recv().is_err());
    }

    async fn job(&self, job: Uuid, server: Uuid, progress: u32, ended: bool, error: &str) {
        let status = FileJobStatus {
            job_id: job.to_string(),
            server_id: server.to_string(),
            progress,
            ended,
            error: error.into(),
            backup: None,
        };
        let message = NodeMessage {
            message: Some(node_message::Message::FileJob(status)),
        };
        self.panel_state
            .hub
            .received(&self.connection, message)
            .await;
    }
}

struct World {
    panel: Panel,
    admin: Caller,
    owner: Caller,
    node: Uuid,
    server: Uuid,
}

impl World {
    async fn new(db: &PgPool) -> Self {
        let panel = Panel::new(db).await;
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
        }
    }

    fn url(&self, rest: &str) -> String {
        format!("/api/v1/servers/{}/{rest}", self.server)
    }

    async fn member(&self, name: &str, permissions: &[&str]) -> Caller {
        let member = self.panel.user(name, false).await;
        sqlx::query(
            "INSERT INTO server_members (server_id, user_id, permissions) VALUES ($1, $2, $3)",
        )
        .bind(self.server)
        .bind(member.id)
        .bind(permissions)
        .execute(&self.panel.db)
        .await
        .expect("member");
        member
    }

    /// Every endpoint that changes files, with a body it accepts.
    fn writes(&self) -> Vec<(&'static str, Value)> {
        vec![
            ("files/directories", json!({"path": "/a"})),
            ("files/rename", json!({"from": "/a", "to": "/b"})),
            ("files/delete", json!({"paths": ["/a"]})),
            (
                "files/compress",
                json!({"paths": ["/a"], "destination": "/a.zip"}),
            ),
            (
                "files/extract",
                json!({"path": "/a.zip", "destination": "/"}),
            ),
        ]
    }
}

fn entry(name: &str, kind: FileKind, target: FileKind, size: u64) -> FileEntry {
    FileEntry {
        name: name.into(),
        kind: kind.into(),
        target_kind: target.into(),
        size_bytes: size,
        modified_at_ms: 1_700_000_000_000,
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_listing_shows_what_the_node_sends_and_trusts_none_of_it(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut node = FileNode::connect(&world.panel, world.node, Vec::new()).await;
    node.answers(|_| {
        let mut response = outcome(FileOutcome::Ok);
        response.entries = vec![
            entry("world", FileKind::Directory, FileKind::Unspecified, 4096),
            entry("a.txt", FileKind::File, FileKind::Directory, u64::MAX),
            entry("link", FileKind::Symlink, FileKind::File, 7),
            entry("pipe", FileKind::Unspecified, FileKind::Unspecified, 7),
            // Nothing a directory can hold.
            entry("..", FileKind::Directory, FileKind::Unspecified, 0),
            entry("a/b", FileKind::File, FileKind::Unspecified, 0),
            entry("", FileKind::File, FileKind::Unspecified, 0),
            entry(&"x".repeat(766), FileKind::File, FileKind::Unspecified, 0),
        ];
        Some(response)
    });
    let path = world.url("files?path=//config/");
    let reply = world.panel.get(&path, &world.owner).await;
    let time = "2023-11-14T22:13:20Z";
    let shown = |name, kind, target: Value, size: i64| json!({"name": name, "kind": kind, "target_kind": target, "size_bytes": size, "modified_at": time});
    assert_eq!(
        reply.ok(200),
        &json!({
            "path": "/config",
            "truncated": false,
            "entries": [
                shown("world", "directory", Value::Null, 0),
                shown("a.txt", "file", Value::Null, i64::MAX),
                shown("link", "symlink", json!("file"), 0),
                shown("pipe", "other", Value::Null, 0),
            ],
        })
    );
    let request = node.request().await;
    assert_eq!(request.server_id, world.server.to_string());
    let list = Operation::List(v1::ListDirectory {
        path: "config".into(),
    });
    assert_eq!(request.operation, Some(list));

    node.answers(|_| {
        let mut response = outcome(FileOutcome::Ok);
        let one = entry("a", FileKind::File, FileKind::Unspecified, 1);
        response.entries = vec![one; 10_001];
        Some(response)
    });
    let reply = world.panel.get(&world.url("files"), &world.owner).await;
    assert_eq!(reply.ok(200)["path"], "/");
    assert_eq!(reply.body["truncated"], true);
    assert_eq!(reply.body["entries"].as_array().map(Vec::len), Some(10_000));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn each_outcome_and_silence_have_their_own_answer(pool: PgPool) {
    let world = World::new(&pool).await;
    let path = world.url("files");
    let offline = world.panel.get(&path, &world.owner).await;
    offline.problem(503, "node_offline");

    let mut node = FileNode::connect(&world.panel, world.node, Vec::new()).await;
    for (said, status, code) in [
        (FileOutcome::NotFound, 404, "not_found"),
        (FileOutcome::Exists, 409, "file_exists"),
        (FileOutcome::Changed, 409, "file_changed"),
        (FileOutcome::WrongKind, 409, "conflict"),
        (FileOutcome::DiskFull, 507, "disk_full"),
        (FileOutcome::Busy, 409, "conflict"),
        (FileOutcome::UnknownServer, 409, "conflict"),
        (FileOutcome::Invalid, 500, "internal"),
        (FileOutcome::Failed, 503, "unavailable"),
        (FileOutcome::Unspecified, 503, "unavailable"),
    ] {
        node.says(said);
        let reply = world.panel.get(&path, &world.owner).await;
        reply.problem(status, code);
        assert!(!reply.body.to_string().contains("own words"));
        node.request().await;
    }

    node.answers(|_| None);
    let reply = world.panel.get(&path, &world.owner).await;
    reply.problem(503, "node_offline");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_with_32_requests_waiting_gets_no_more(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut node = FileNode::connect(&world.panel, world.node, Vec::new()).await;
    node.answers(|_| None);
    let held: Vec<_> = (0..32)
        .map(|_| {
            let hub = world.panel.state.hub.clone();
            let server = world.server;
            let list = Operation::List(v1::ListDirectory::default());
            tokio::spawn(async move { hub.file(server, list).await })
        })
        .collect();
    for _ in 0..32 {
        node.request().await;
    }
    let reply = world.panel.get(&world.url("files"), &world.owner).await;
    reply.problem(429, "rate_limited");
    node.asked_nothing();
    for request in held {
        request.abort();
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn changes_reach_the_node_with_relative_paths(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut node = FileNode::connect(&world.panel, world.node, Vec::new()).await;
    let owner = &world.owner;
    let post = async |rest: &str, body: Value| {
        let reply = world.panel.post(&world.url(rest), owner, body).await;
        reply.ok(204);
    };

    post("files/directories", json!({"path": "//a//b/"})).await;
    assert_eq!(
        node.operation().await,
        Operation::CreateDirectory(v1::CreateDirectory { path: "a/b".into() })
    );
    post("files/rename", json!({"from": "/a", "to": "/ab"})).await;
    assert_eq!(
        node.operation().await,
        Operation::Rename(v1::RenameFile {
            from: "a".into(),
            to: "ab".into()
        })
    );
    post("files/delete", json!({"paths": ["/a", "/b/c"]})).await;
    assert_eq!(
        node.operation().await,
        Operation::Remove(v1::RemoveFiles {
            paths: vec!["a".into(), "b/c".into()],
            trash: false,
        })
    );
    // More than fits in the usual limit on a body.
    let paths: Vec<_> = (0..1000).map(|n| format!("/{n:0200}")).collect();
    post("files/delete", json!({ "paths": paths })).await;
    node.operation().await;
    // The limit is unchanged elsewhere.
    let long = json!({"path": format!("/{}", "a".repeat(70_000))});
    let reply = world
        .panel
        .post(&world.url("files/directories"), owner, long)
        .await;
    reply.problem(413, "payload_too_large");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn bad_requests_name_their_field_and_never_reach_the_node(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut node = FileNode::connect(&world.panel, world.node, Vec::new()).await;
    let many = vec!["/a"; 1001];
    for (rest, body, field) in [
        ("files/directories", json!({"path": "/.."}), "path"),
        ("files/directories", json!({"path": "/"}), "path"),
        ("files/rename", json!({"from": "a", "to": "/b"}), "from"),
        ("files/rename", json!({"from": "/a", "to": "/"}), "to"),
        ("files/rename", json!({"from": "/a", "to": "/a/b"}), "to"),
        ("files/delete", json!({"paths": []}), "paths"),
        ("files/delete", json!({ "paths": many }), "paths"),
        ("files/delete", json!({"paths": ["/a", "/"]}), "paths"),
        (
            "files/compress",
            json!({"paths": ["/a/x", "/b/y"], "destination": "/z.zip"}),
            "paths",
        ),
        (
            "files/compress",
            json!({"paths": ["/a"], "destination": "/a.rar"}),
            "destination",
        ),
        (
            "files/compress",
            json!({"paths": ["/a"], "destination": "/a/x.zip"}),
            "destination",
        ),
        (
            "files/compress",
            json!({"paths": ["/b", "/a.zip"], "destination": "/a.zip"}),
            "destination",
        ),
        (
            "files/extract",
            json!({"path": "/a.7z", "destination": "/"}),
            "path",
        ),
        (
            "files/extract",
            json!({"path": "/a.zip", "destination": "/../x"}),
            "destination",
        ),
    ] {
        let reply = world.panel.post(&world.url(rest), &world.owner, body).await;
        reply.fields(&[field]);
    }
    let reply = world
        .panel
        .get(&world.url("files?path=/a/%2e%2e"), &world.owner)
        .await;
    reply.fields(&["path"]);
    node.asked_nothing();

    // A link can hide this from the panel, so the node says so.
    node.says(FileOutcome::Invalid);
    for (rest, body, field) in [
        ("files/rename", json!({"from": "/a", "to": "/link/b"}), "to"),
        (
            "files/compress",
            json!({"paths": ["/a"], "destination": "/link/x.zip"}),
            "destination",
        ),
    ] {
        let reply = world.panel.post(&world.url(rest), &world.owner, body).await;
        reply.fields(&[field]);
    }
    for (rest, body) in world.writes() {
        if matches!(rest, "files/rename" | "files/compress") {
            continue;
        }
        let reply = world.panel.post(&world.url(rest), &world.owner, body).await;
        reply.problem(500, "internal");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_those_who_may_and_only_while_the_server_allows_it(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut node = FileNode::connect(&world.panel, world.node, Vec::new()).await;
    let reader = world.member("reader", &["files.read"]).await;
    let stranger = world.panel.user("stranger", false).await;
    let list = world.url("files");
    let sftp = world.url("sftp");
    world.panel.get(&list, &reader).await.ok(200);
    node.request().await;
    world
        .panel
        .get(&sftp, &reader)
        .await
        .problem(403, "forbidden");
    world
        .panel
        .get(&list, &stranger)
        .await
        .problem(404, "not_found");
    for (rest, body) in world.writes() {
        let url = world.url(rest);
        let refused = world.panel.post(&url, &reader, body.clone()).await;
        refused.problem(403, "forbidden");
        let hidden = world.panel.post(&url, &stranger, body.clone()).await;
        hidden.problem(404, "not_found");
        let elsewhere = [
            ("origin", "http://evil.test"),
            ("content-type", "application/json"),
        ];
        let cross = world
            .panel
            .request(
                Method::POST,
                &url,
                Some(&world.owner),
                &elsewhere,
                Some(body.to_string()),
            )
            .await;
        cross.problem(403, "origin_mismatch");
    }

    sqlx::query("UPDATE servers SET suspended = true")
        .execute(&world.panel.db)
        .await
        .expect("suspended");
    let refused = world.panel.get(&list, &world.owner).await;
    refused.problem(403, "forbidden");
    world.panel.get(&list, &world.admin).await.ok(200);
    node.request().await;
    sqlx::query("UPDATE servers SET suspended = false, observed_state = 'installing'")
        .execute(&world.panel.db)
        .await
        .expect("installing");
    world.panel.get(&list, &world.owner).await.ok(200);
    node.request().await;
    for (rest, body) in world.writes() {
        let reply = world.panel.post(&world.url(rest), &world.owner, body).await;
        reply.problem(409, "conflict");
    }
    node.asked_nothing();
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_archive_job_follows_what_its_node_reports(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut node = FileNode::connect(&world.panel, world.node, Vec::new()).await;
    let owner = &world.owner;
    let compress = world.url("files/compress");
    let body = json!({"paths": ["/w/a", "/w/b", "/w/a"], "destination": "/x.tar.gz"});
    let reply = world.panel.post(&compress, owner, body.clone()).await;
    reply.ok(202);
    assert_eq!(reply.body["job"]["kind"], "compress");
    let job = reply.id("/job/id");
    let request = node.request().await;
    assert_eq!(request.id, job.to_string());
    assert_eq!(
        request.operation,
        Some(Operation::Compress(v1::CompressFiles {
            directory: "w".into(),
            names: vec!["a".into(), "b".into()],
            destination: "x.tar.gz".into(),
            format: v1::ArchiveFormat::TarGz.into(),
        }))
    );
    let second = world.panel.post(&compress, owner, body.clone()).await;
    second.problem(409, "conflict");
    node.asked_nothing();

    let url = format!("/api/v1/jobs/{job}");
    let progress = async || world.panel.get(&url, owner).await.body["progress"].clone();
    node.job(job, world.server, 40, false, "").await;
    until(async || progress().await == 40).await;
    assert_eq!(world.panel.job_status(job).await, "running");

    // Another node cannot end it, whatever it says.
    let beta = world.panel.node("beta", 25566).await;
    let other = FileNode::connect(&world.panel, beta, Vec::new()).await;
    other.job(job, world.server, 100, true, "").await;
    // Its own node can; the report after the foreign one shows that both were handled.
    node.job(job, world.server, 300, true, "").await;
    world.panel.job_becomes(job, "succeeded").await;
    assert_eq!(progress().await, 100);

    let extract = world.url("files/extract");
    let archive = json!({"path": "/a.TGZ", "destination": "/"});
    let reply = world.panel.post(&extract, owner, archive.clone()).await;
    reply.ok(202);
    let job = reply.id("/job/id");
    node.job(job, world.server, 10, true, "Entry\u{1b} leads outside")
        .await;
    world.panel.job_becomes(job, "failed").await;
    let shown = world.panel.get(&format!("/api/v1/jobs/{job}"), owner).await;
    assert_eq!(shown.body["kind"], "extract");
    assert_eq!(shown.body["progress"], 10);
    let error = shown.body["error"].as_str().expect("an error");
    assert!(!error.contains('\u{1b}'), "{error}");

    let failed = "SELECT count(*) FROM jobs WHERE status = 'failed'";
    let count = async || {
        sqlx::query_scalar::<_, i64>(failed)
            .fetch_one(&world.panel.db)
            .await
            .expect("count")
    };
    // Refused by the node, and never answered: neither stays open.
    node.says(FileOutcome::Exists);
    let refused = world.panel.post(&compress, owner, body.clone()).await;
    refused.problem(409, "file_exists");
    assert_eq!(count().await, 2);
    node.answers(|_| None);
    let unanswered = world.panel.post(&compress, owner, body).await;
    unanswered.problem(503, "node_offline");
    assert_eq!(count().await, 3);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_that_connects_again_says_which_jobs_are_left(pool: PgPool) {
    let world = World::new(&pool).await;
    let second = world
        .panel
        .server(&world.owner, world.node, "offline", "offline")
        .await;
    let third = world
        .panel
        .server(&world.owner, world.node, "offline", "offline")
        .await;
    let running = world.panel.job(world.server, "compress", "running").await;
    let ended = world.panel.job(second, "extract", "running").await;
    let lost = world.panel.job(third, "extract", "pending").await;
    let listed = |job: Uuid, server: Uuid, progress, done| FileJobStatus {
        job_id: job.to_string(),
        server_id: server.to_string(),
        progress,
        ended: done,
        error: String::new(),
        backup: None,
    };
    let jobs = vec![
        listed(running, world.server, 30, false),
        listed(ended, second, 100, true),
    ];
    let _node = FileNode::connect(&world.panel, world.node, jobs).await;
    world.panel.job_becomes(lost, "failed").await;
    world.panel.job_becomes(ended, "succeeded").await;
    assert_eq!(world.panel.job_status(running).await, "running");
    let progress: Option<i16> = sqlx::query_scalar("SELECT progress FROM jobs WHERE id = $1")
        .bind(running)
        .fetch_one(&world.panel.db)
        .await
        .expect("progress");
    assert_eq!(progress, Some(30));
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_sftp_password_is_shown_once_and_stored_hashed(pool: PgPool) {
    let world = World::new(&pool).await;
    let member = world.member("m.e", &["files.sftp"]).await;
    let details = world.url("sftp");
    let password_url = world.url("sftp/password");
    let id = world.server.simple().to_string();

    let reply = world.panel.get(&details, &member).await;
    assert_eq!(
        reply.ok(200),
        &json!({
            "host": "play.test",
            "port": null,
            "username": format!("m.e.{}", &id[20..]),
            "host_key_fingerprint": null,
            "password_created_at": null,
        })
    );
    sqlx::query("UPDATE nodes SET sftp_port = 2022, sftp_host_key = 'SHA256:abc'")
        .execute(&world.panel.db)
        .await
        .expect("listening");

    let origin = [("origin", ORIGIN)];
    let make = async || {
        let reply = world
            .panel
            .request(Method::POST, &password_url, Some(&member), &origin, None)
            .await;
        reply.ok(201)["password"]
            .as_str()
            .expect("a password")
            .to_owned()
    };
    let first = make().await;
    let second = make().await;
    assert_eq!(second.len(), 32);
    assert_ne!(first, second);
    let stored: Vec<String> = sqlx::query_scalar("SELECT password_hash FROM sftp_credentials")
        .fetch_all(&world.panel.db)
        .await
        .expect("stored");
    assert_eq!(stored.len(), 1);
    assert!(stored[0].starts_with("$argon2id$"), "{}", stored[0]);

    let reply = world.panel.get(&details, &member).await;
    assert_eq!(reply.ok(200)["port"], 2022);
    assert_eq!(reply.body["host_key_fingerprint"], "SHA256:abc");
    assert!(reply.body["password_created_at"].is_string());

    for _ in 0..2 {
        let reply = world
            .panel
            .request(Method::DELETE, &password_url, Some(&member), &origin, None)
            .await;
        reply.ok(204);
    }
    let reply = world.panel.get(&details, &member).await;
    assert_eq!(reply.body["password_created_at"], Value::Null);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn making_sftp_passwords_is_limited_and_apart_from_sign_in(pool: PgPool) {
    let world = World::new(&pool).await;
    let second = world
        .panel
        .server(&world.owner, world.node, "offline", "offline")
        .await;
    let urls = [world.server, second].map(|id| format!("/api/v1/servers/{id}/sftp/password"));
    let make = async |caller: &Caller, url: &str| {
        let origin = [("origin", ORIGIN)];
        world
            .panel
            .request(Method::POST, url, Some(caller), &origin, None)
            .await
    };
    // Whatever keeps the sign-in verifier busy does not matter here.
    world.panel.state.passwords.close();
    for n in 0..10 {
        make(&world.owner, &urls[n % 2]).await.ok(201);
    }
    make(&world.admin, &urls[0]).await.ok(201);
    // Past the limit nothing is hashed.
    world.panel.state.sftp_passwords.close();
    let reply = make(&world.owner, &urls[0]).await;
    reply.problem(429, "rate_limited");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_reinstall_waits_for_an_archive_job(pool: PgPool) {
    let world = World::new(&pool).await;
    let node = FileNode::connect(&world.panel, world.node, Vec::new()).await;
    let url = world.url("reinstall");
    let confirm = json!({"name": "world"});
    for (kind, body) in [
        (
            "files/compress",
            json!({"paths": ["/a"], "destination": "/a.zip"}),
        ),
        (
            "files/extract",
            json!({"path": "/a.zip", "destination": "/"}),
        ),
    ] {
        let reply = world.panel.post(&world.url(kind), &world.owner, body).await;
        reply.ok(202);
        let job = reply.id("/job/id");
        let reply = world.panel.post(&url, &world.owner, confirm.clone()).await;
        reply.problem(409, "conflict");
        node.job(job, world.server, 100, true, "").await;
        world.panel.job_becomes(job, "succeeded").await;
    }
    let reply = world.panel.post(&url, &world.owner, confirm).await;
    reply.ok(202);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_connection_forgets_the_jobs_that_are_over(pool: PgPool) {
    let world = World::new(&pool).await;
    let node = FileNode::connect(&world.panel, world.node, Vec::new()).await;
    let hub = world.panel.state.hub.clone();
    let url = world.url("files/compress");
    let body = json!({"paths": ["/a"], "destination": "/a.zip"});
    let post = async || world.panel.post(&url, &world.owner, body.clone()).await;

    node.says(FileOutcome::Exists);
    post().await.problem(409, "file_exists");
    assert_eq!(hub.jobs_begun(world.node), 0, "refused by the node");

    node.says(FileOutcome::Ok);
    let reply = post().await;
    reply.ok(202);
    let job = reply.id("/job/id");
    post().await.problem(409, "conflict");
    assert_eq!(hub.jobs_begun(world.node), 1, "one is open");
    node.job(job, world.server, 100, true, "").await;
    world.panel.job_becomes(job, "succeeded").await;
    until(async || hub.jobs_begun(world.node) == 0).await;

    post().await.ok(202);
    assert_eq!(hub.jobs_begun(world.node), 1);
    // A delete ends the archive job where it is stored.
    let headers = [("origin", ORIGIN), ("content-type", "application/json")];
    let server = format!("/api/v1/servers/{}", world.server);
    let confirm = json!({"name": "world"}).to_string();
    let reply = world
        .panel
        .request(
            Method::DELETE,
            &server,
            Some(&world.admin),
            &headers,
            Some(confirm),
        )
        .await;
    reply.ok(202);
    assert_eq!(hub.jobs_begun(world.node), 0, "the server is being deleted");

    let other = world
        .panel
        .server(&world.owner, world.node, "offline", "offline")
        .await;
    hub.add_server(other, world.node);
    hub.begin_job(other, Uuid::now_v7());
    assert_eq!(hub.jobs_begun(world.node), 1);
    hub.remove_server(other);
    assert_eq!(hub.jobs_begun(world.node), 0, "the server is gone");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_job_error_holds_nothing_that_hides_or_turns_text(pool: PgPool) {
    let world = World::new(&pool).await;
    let job = world.panel.job(world.server, "extract", "running").await;
    let listed = FileJobStatus {
        job_id: job.to_string(),
        server_id: world.server.to_string(),
        ..Default::default()
    };
    let node = FileNode::connect(&world.panel, world.node, vec![listed]).await;
    let said = "a\u{202e}b\u{200b}c\u{feff}d\u{2066}e\u{61c}f\u{ad}g\u{2028}h\u{1b}i é";
    node.job(job, world.server, 10, true, said).await;
    world.panel.job_becomes(job, "failed").await;
    let url = format!("/api/v1/jobs/{job}");
    let shown = world.panel.get(&url, &world.owner).await;
    assert_eq!(shown.ok(200)["error"], "a b c d e f g h i é");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn removing_a_server_locks_it_before_its_jobs(pool: PgPool) {
    let world = World::new(&pool).await;
    let db = world.panel.db.clone();
    let job = world.panel.job(world.server, "delete", "running").await;
    // What opening a job holds while it goes on to the server's jobs.
    let mut other = db.begin().await.expect("transaction");
    sqlx::query("SELECT 1 FROM servers WHERE id = $1 FOR NO KEY UPDATE")
        .bind(world.server)
        .execute(&mut *other)
        .await
        .expect("locked");
    let removing = tokio::spawn({
        let db = db.clone();
        let server = world.server;
        async move { kurogane_db::servers::remove(&db, server).await }
    });
    until(async || {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(&db)
        .await
        .expect("activity")
    })
    .await;
    sqlx::query("SELECT 1 FROM jobs WHERE id = $1 FOR UPDATE NOWAIT")
        .bind(job)
        .execute(&mut *other)
        .await
        .expect("a removal that waits for the server holds no job");
    other.rollback().await.expect("rolled back");
    let removed = removing.await.expect("ran").expect("removed");
    assert_eq!(removed.map(|job| job.id), Some(job));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_the_node_is_asked_to_change_is_recorded_once(pool: PgPool) {
    let world = World::new(&pool).await;
    let post = async |rest: &str, body: Value| {
        world.panel.post(&world.url(rest), &world.owner, body).await
    };
    // A node that cannot be asked gets no entry.
    for (path, body) in world.writes() {
        post(path, body).await.problem(503, "node_offline");
    }
    assert!(world.panel.actions().await.is_empty());

    let _node = FileNode::connect(&world.panel, world.node, Vec::new()).await;
    post("files/directories", json!({"path": "../up"}))
        .await
        .fields(&["path"]);
    post("files/directories", json!({"path": "/a/b"}))
        .await
        .ok(204);
    post("files/rename", json!({"from": "/a", "to": "/b"}))
        .await
        .ok(204);
    let many: Vec<String> = (0..25).map(|i| format!("/f{i}")).collect();
    post("files/delete", json!({ "paths": many })).await.ok(204);
    let archive = json!({"paths": ["/b"], "destination": "/b.zip"});
    post("files/compress", archive.clone()).await.ok(202);
    // One job at a time.
    post("files/compress", archive)
        .await
        .problem(409, "conflict");

    assert_eq!(
        world.panel.actions().await,
        [
            "files.create_directory",
            "files.rename",
            "files.delete",
            "files.compress"
        ]
    );
    let entries = world.panel.audit().await;
    assert_eq!(
        entries[0]["details"],
        json!({"paths": ["/a/b"], "count": 1})
    );
    assert_eq!(entries[1]["details"], json!({"from": "/a", "to": "/b"}));
    assert_eq!(entries[2]["details"]["count"], 25);
    let kept = entries[2]["details"]["paths"].as_array().expect("paths");
    assert_eq!(kept.len(), 20);
    assert_eq!(kept[0], "/f0");
}
