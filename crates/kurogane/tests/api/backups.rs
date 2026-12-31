//! Backups and their storage, from `docs/api/backups.md`. The node is played by the test, and
//! the storage is a small server that knows the few S3 calls the panel makes. It checks no
//! signatures: `tools/check-backup-storage.sh` tries the client against a real one.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard},
};

use axum::{
    Router,
    body::Bytes,
    extract::State as Shared,
    http::{Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{
    BackupMade, BackupPlace, FileJobStatus, FileOutcome, backup_request::Operation,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{Instant, sleep},
};
use uuid::Uuid;

use crate::{filenode::*, fleet::*, gateway::free_port, people::*, servers::settle, support::*};

const SECRET: &str = "a-secret-that-is-never-shown";

#[derive(Default)]
struct Bucket {
    objects: BTreeMap<String, Vec<u8>>,
    /// By ID: the object, and the parts by number.
    uploads: BTreeMap<String, (String, BTreeMap<u32, Vec<u8>>)>,
    begun: usize,
    /// Every call is answered with `AccessDenied`.
    refuses: bool,
}

/// Storage at `http://127.0.0.1`, with one bucket named `bucket`.
#[derive(Clone)]
pub struct FakeS3 {
    endpoint: String,
    bucket: Arc<Mutex<Bucket>>,
}

fn hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn etag(data: &[u8]) -> String {
    format!("\"{}\"", hex(data))
}

fn denied(status: u16, code: &str) -> Response {
    let status = StatusCode::from_u16(status).expect("a status");
    let body = format!("<Error><Code>{code}</Code><Message>no</Message></Error>");
    (status, body).into_response()
}

async fn s3(
    Shared(bucket): Shared<Arc<Mutex<Bucket>>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let mut bucket = bucket.lock().expect("bucket");
    if bucket.refuses {
        return denied(403, "AccessDenied");
    }
    let Some(key) = uri.path().strip_prefix("/bucket") else {
        return denied(404, "NoSuchBucket");
    };
    let key = key.trim_start_matches('/').to_owned();
    let query: BTreeMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    let upload = query.get("uploadId");
    match (method.as_str(), upload) {
        ("GET", None) if query.contains_key("uploads") => {
            let found: String = bucket
                .uploads
                .iter()
                .filter(|(_, (of, _))| of.starts_with(&query["prefix"]))
                .map(|(id, (of, _))| {
                    format!("<Upload><Key>{of}</Key><UploadId>{id}</UploadId></Upload>")
                })
                .collect();
            format!("<ListMultipartUploadsResult>{found}</ListMultipartUploadsResult>")
                .into_response()
        }
        ("POST", None) => {
            bucket.begun += 1;
            let id = format!("upload-{}", bucket.begun);
            bucket.uploads.insert(id.clone(), (key, BTreeMap::new()));
            format!(
                "<InitiateMultipartUploadResult><UploadId>{id}</UploadId>\
                 </InitiateMultipartUploadResult>"
            )
            .into_response()
        }
        ("PUT", Some(id)) => {
            let part = query["partNumber"].parse().expect("a part");
            match bucket.uploads.get_mut(id) {
                Some((of, parts)) if *of == key => {
                    parts.insert(part, body.to_vec());
                    [("etag", etag(&body))].into_response()
                }
                _ => denied(404, "NoSuchUpload"),
            }
        }
        ("POST", Some(id)) => match bucket.uploads.remove(id) {
            Some((of, parts)) if of == key => {
                let whole = parts.into_values().flatten().collect();
                bucket.objects.insert(key, whole);
                "<CompleteMultipartUploadResult/>".into_response()
            }
            _ => denied(404, "NoSuchUpload"),
        },
        ("DELETE", Some(id)) => {
            bucket.uploads.remove(id);
            StatusCode::NO_CONTENT.into_response()
        }
        ("DELETE", None) => {
            bucket.objects.remove(&key);
            StatusCode::NO_CONTENT.into_response()
        }
        ("PUT", None) => {
            bucket.objects.insert(key, body.to_vec());
            StatusCode::OK.into_response()
        }
        ("GET" | "HEAD", None) => match bucket.objects.get(&key) {
            Some(data) => data.clone().into_response(),
            None => denied(404, "NoSuchKey"),
        },
        other => panic!("the storage was asked for {other:?} {uri}"),
    }
}

impl FakeS3 {
    pub async fn start() -> Self {
        let bucket = Arc::<Mutex<Bucket>>::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let router = Router::new().fallback(s3).with_state(bucket.clone());
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self {
            endpoint: format!("http://127.0.0.1:{port}"),
            bucket,
        }
    }

    fn bucket(&self) -> MutexGuard<'_, Bucket> {
        self.bucket.lock().expect("bucket")
    }

    /// Waits until nothing is stored: no object and no upload.
    async fn empty(&self) {
        let deadline = Instant::now() + SOON;
        loop {
            {
                let bucket = self.bucket();
                if bucket.objects.is_empty() && bucket.uploads.is_empty() {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "still there: {:?} {:?}",
                    bucket.objects.keys(),
                    bucket.uploads
                );
            }
            sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    pub fn body(&self, name: &str) -> Value {
        json!({
            "name": name, "endpoint": self.endpoint, "region": "auto", "bucket": "bucket",
            "prefix": "panel", "path_style": true,
            "access_key_id": "key", "secret_access_key": SECRET
        })
    }

    /// Adds this as storage of the panel and has the world's server use it.
    async fn used_by(&self, world: &World) -> Uuid {
        let (fleet, admin) = (&world.fleet, &world.fleet.admin);
        let reply = fleet
            .post(admin, "/admin/backup-storage", &self.body("s3"))
            .await;
        let id = uuid(&assert_status(&reply, 201).json()["id"]);
        let reply = patch(fleet, admin, &settings(world), &json!({ "storage_id": id })).await;
        assert_eq!(assert_status(&reply, 200).json()["storage"]["name"], "s3");
        id
    }
}

/// Sends what whoever has a signed address can send. Returns the status, and the ETag or body.
async fn at_address(url: &str, method: &str, body: &[u8]) -> (u16, String) {
    let url = url::Url::parse(url).expect("an address");
    let host = format!("127.0.0.1:{}", url.port().expect("a port"));
    let mut stream = tokio::net::TcpStream::connect(&host)
        .await
        .expect("connect");
    let head = format!(
        "{method} {}?{} HTTP/1.1\r\nhost: {host}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        url.path(),
        url.query().unwrap_or_default(),
        body.len()
    );
    stream.write_all(head.as_bytes()).await.expect("send");
    stream.write_all(body).await.expect("send");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.expect("an answer");
    let status = answer[9..12].parse().expect("a status");
    let (head, body) = answer.split_once("\r\n\r\n").expect("a body");
    let tag = head.lines().find_map(|line| line.strip_prefix("etag: "));
    (status, tag.unwrap_or(body).to_owned())
}

/// A row as if a complete backup of 7 bytes had been made.
pub async fn insert(
    pool: &PgPool,
    server: Uuid,
    node: Uuid,
    name: &str,
    storage: Option<Uuid>,
) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO backups (id, server_id, node_id, name, storage_id, object_key, scheduled, \
                              status, size_bytes, sha256, finished_at) \
         VALUES ($1, $2, $3, $4, $5, $6, false, 'complete', 7, $7, now())",
    )
    .bind(id)
    .bind(server)
    .bind(node)
    .bind(name)
    .bind(storage)
    .bind(storage.map(|_| format!("panel/{server}/{id}.tar.gz")))
    .bind(Sha256::digest(b"archive").to_vec())
    .execute(pool)
    .await
    .expect("insert a backup");
    id
}

/// Storage nobody can reach, without a secret.
pub async fn insert_storage(pool: &PgPool, owner: Option<Uuid>, name: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO backup_storages (id, owner_id, name, endpoint, region, bucket, path_style, \
                                      access_key_id) \
         VALUES ($1, $2, $3, 'https://s3.invalid', 'auto', 'bucket', true, 'key')",
    )
    .bind(id)
    .bind(owner)
    .bind(name)
    .execute(pool)
    .await
    .expect("insert storage");
    id
}

fn backups(world: &World) -> String {
    format!("/servers/{}/backups", world.server)
}

fn one(world: &World, id: Uuid) -> String {
    format!("{}/{id}", backups(world))
}

fn settings(world: &World) -> String {
    format!("/servers/{}/backup-settings", world.server)
}

/// Has the owner make a backup.
async fn make(world: &World, name: &str) -> Reply {
    let body = json!({ "name": name });
    world.fleet.post(&world.owner, &backups(world), &body).await
}

async fn begun(world: &World, name: &str) -> Uuid {
    let body = assert_status(&make(world, name).await, 202).json();
    assert_eq!(body["backup"]["status"], "running", "{body}");
    assert_eq!(body["job"]["kind"], "backup", "{body}");
    assert_eq!(body["job"]["id"], body["backup"]["id"], "{body}");
    uuid(&body["backup"]["id"])
}

pub fn made(data: &[u8], etags: Vec<String>) -> BackupMade {
    BackupMade {
        size_bytes: data.len() as u64,
        sha256: Sha256::digest(data).to_vec(),
        etags,
        notes: Vec::new(),
        complete: true,
    }
}

/// Makes a backup that holds `archive` on the node's disk.
async fn complete(world: &World, name: &str) -> Uuid {
    let id = begun(world, name).await;
    world.node.put(&id.to_string(), b"archive".to_vec());
    let done = made(b"archive", Vec::new());
    world.node.made(id, world.server, done).await;
    status(world, id, "complete").await;
    id
}

/// Waits until a backup has this status, and returns it.
async fn status(world: &World, id: Uuid, wanted: &str) -> Value {
    let of = |body: &Value| {
        body["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|backup| backup["id"] == json!(id))
            .cloned()
    };
    let body = world
        .fleet
        .until(&backups(world), wanted, |body| {
            of(body).is_some_and(|backup| backup["status"] == wanted)
        })
        .await;
    of(&body).expect("the backup")
}

async fn names(world: &World) -> Vec<String> {
    let body = world.fleet.read(&backups(world)).await;
    let items = body["items"].as_array().expect("items");
    items
        .iter()
        .map(|backup| backup["name"].as_str().expect("a name").to_owned())
        .collect()
}

async fn rows(world: &World) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM backups")
        .fetch_one(&world.fleet.pool)
        .await
        .expect("count")
}

async fn no_rows(world: &World) {
    let deadline = Instant::now() + SOON;
    while rows(world).await > 0 {
        assert!(Instant::now() < deadline, "a backup is still stored");
        sleep(std::time::Duration::from_millis(20)).await;
    }
}

async fn stop(world: &World) {
    let reply = world.fleet.power(&world.owner, world.server, "stop").await;
    assert_status(&reply, 202);
    world.node.report(world.server, State::Stopping).await;
    world.node.report(world.server, State::Offline).await;
    world.fleet.server_state(world.server, "offline").await;
}

async fn download(world: &World, id: Uuid) -> Reply {
    world
        .fleet
        .get(&world.owner, &format!("{}/content", one(world, id)))
        .await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_backup_on_the_nodes_own_disk(pool: PgPool) {
    let world = World::new(&pool).await;
    assert_invalid_fields(&make(&world, "  ").await, &["name"]);
    assert_invalid_fields(&make(&world, &"x".repeat(65)).await, &["name"]);

    let id = begun(&world, " before the update ").await;
    let request = world.node.backup_request("backup", 1).await;
    assert_eq!(request.id, id.to_string());
    assert_eq!(request.server_id, world.server.to_string());
    assert!(
        matches!(&request.operation, Some(Operation::Create(create))
            if create.place == i32::from(BackupPlace::Node)),
        "{request:?}"
    );
    world.node.job(id, world.server, 40, false, "").await;
    let path = backups(&world);
    world
        .fleet
        .until(&path, "progress", |body| body["items"][0]["progress"] == 40)
        .await;
    assert_problem(&download(&world, id).await, 409, "conflict");
    // One piece of work with files at a time.
    assert_problem(&make(&world, "second").await, 409, "conflict");

    world.node.put(&id.to_string(), b"archive".to_vec());
    let mut done = made(b"archive", Vec::new());
    done.notes = vec!["/world/level.dat changed".to_owned(); 101];
    world.node.made(id, world.server, done).await;
    let backup = status(&world, id, "complete").await;
    assert_eq!(backup["name"], "before the update");
    assert_eq!(backup["size_bytes"], 7);
    assert_eq!(backup["sha256"], hex(b"archive"));
    assert_eq!(backup["storage"], Value::Null);
    assert_eq!(backup["scheduled"], false);
    assert_eq!(backup["created_by"], "owner");
    assert_eq!(backup["log"].as_str().expect("a log").lines().count(), 100);
    world.fleet.job_status(id, "succeeded").await;

    let reply = download(&world, id).await;
    assert_eq!(assert_status(&reply, 200).body, b"archive"[..]);
    let disposition = reply.headers["content-disposition"].to_str();
    assert!(
        disposition
            .expect("ASCII")
            .contains("before the update.tar.gz"),
        "{reply:?}"
    );
    // Not the size the panel has stored.
    world.node.put(&id.to_string(), b"something else".to_vec());
    assert_problem(&download(&world, id).await, 503, "unavailable");

    // Of another server it is not there.
    let other = world.node.server(&world.fleet, "other").await;
    let path = format!("/servers/{other}/backups/{id}");
    let reply = patch(&world.fleet, &world.fleet.admin, &path, &json!({})).await;
    assert_status(&reply, 404);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_a_node_refuses_or_fails_leaves_a_failed_backup(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.script(|script| {
        script.outcomes.insert("backup", FileOutcome::DiskFull);
    });
    let id = begun(&world, "refused").await;
    let backup = status(&world, id, "failed").await;
    assert_eq!(backup["log"], "The node's disk does not have enough room.");
    world.node.script(|script| script.outcomes.clear());

    // An address that was signed is never repeated.
    let id = begun(&world, "failed").await;
    world.node.backup_request("backup", 2).await;
    let error = "PUT https://s3.example.test/x?X-Amz-Signature=abc: 500";
    world.node.job(id, world.server, 10, true, error).await;
    let backup = status(&world, id, "failed").await;
    assert_eq!(backup["log"], "The transfer to or from the storage failed.");
    let removed = world.node.backup_request("remove_backup", 2).await;
    assert!(
        matches!(&removed.operation, Some(Operation::Remove(remove))
            if remove.backup_id == id.to_string()),
        "{removed:?}"
    );
    // It stays to be read, cannot be locked, and can be deleted.
    let reply = patch(
        &world.fleet,
        &world.owner,
        &one(&world, id),
        &json!({ "locked": true }),
    )
    .await;
    assert_problem(&reply, 409, "conflict");
    assert_status(
        &delete(&world.fleet, &world.owner, &one(&world, id)).await,
        204,
    );
    assert_eq!(names(&world).await, ["refused"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_the_latest_ten_failed_ones_are_kept(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.script(|script| {
        script.outcomes.insert("backup", FileOutcome::Failed);
    });
    for n in 0..12 {
        let id = begun(&world, &format!("failed {n}")).await;
        status(&world, id, "failed").await;
    }
    let listed = names(&world).await;
    assert_eq!(listed.len(), 10, "{listed:?}");
    assert_eq!(listed[0], "failed 11");
    let deadline = Instant::now() + SOON;
    while rows(&world).await > 10 {
        assert!(Instant::now() < deadline, "the oldest rows stay");
        sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_backup_in_storage(pool: PgPool) {
    let world = World::new(&pool).await;
    let s3 = FakeS3::start().await;
    let storage = s3.used_by(&world).await;
    // What tried the storage out has been deleted.
    s3.empty().await;

    let id = begun(&world, "stored").await;
    let request = world.node.backup_request("backup", 1).await;
    assert!(
        matches!(&request.operation, Some(Operation::Create(create))
            if create.place == i32::from(BackupPlace::Storage)),
        "{request:?}"
    );
    let key = format!("panel/{}/{id}.tar.gz", world.server);
    let first = world.node.url(id, 1).await;
    assert!(first.private_allowed);
    assert!(first.url.contains(&key), "{first:?}");
    assert!(first.url.contains("X-Amz-Expires=3600"), "{first:?}");
    assert!(first.url.contains("partNumber=1&"), "{first:?}");
    let last = world.node.url(id, 10_000).await;
    assert!(last.url.contains("partNumber=10000"), "{last:?}");

    // Only what this job needs, and only for the node that has the server.
    let stranger = FileNode::join(&world.fleet, world.port, "paris-01").await;
    for (what, answer) in [
        ("a part too many", world.node.url(id, 10_001).await),
        ("a download", world.node.url(id, 0).await),
        ("another job", world.node.url(Uuid::now_v7(), 1).await),
        ("another node", stranger.url(id, 1).await),
    ] {
        assert_eq!(answer.url, "", "{what}");
    }

    let (code, tag_a) = at_address(&first.url, "PUT", b"arch").await;
    assert_eq!(code, 200);
    let second = world.node.url(id, 2).await;
    let (_, tag_b) = at_address(&second.url, "PUT", b"ive").await;
    let done = made(b"archive", vec![tag_a, tag_b]);
    world.node.made(id, world.server, done.clone()).await;
    // A node may say it twice.
    world.node.made(id, world.server, done).await;
    let backup = status(&world, id, "complete").await;
    assert_eq!(backup["storage"], json!({ "id": storage, "name": "s3" }));
    {
        let bucket = s3.bucket();
        assert_eq!(bucket.objects[&key], b"archive");
        assert!(bucket.uploads.is_empty());
    }
    assert_eq!(world.node.url(id, 1).await.url, "", "the job has ended");

    let reply = download(&world, id).await;
    assert_eq!(assert_status(&reply, 200).body, b"archive"[..]);

    // A restore may read the object, and nothing else.
    stop(&world).await;
    let path = format!("{}/restore", one(&world, id));
    let reply = world
        .fleet
        .post(&world.owner, &path, &json!({ "name": "smp" }))
        .await;
    let job = uuid(&assert_status(&reply, 202).json()["job"]["id"]);
    let url = world.node.url(job, 0).await.url;
    assert_eq!(
        at_address(&url, "GET", b"").await,
        (200, "archive".to_owned())
    );
    assert_eq!(world.node.url(job, 1).await.url, "");
    assert_eq!(stranger.url(job, 0).await.url, "");
    world.node.job(job, world.server, 100, true, "").await;
    world.fleet.job_status(job, "succeeded").await;
    assert_eq!(world.node.url(job, 0).await.url, "");

    // Storage with backups in it stays where it is.
    let (fleet, admin) = (&world.fleet, &world.fleet.admin);
    let path = format!("/admin/backup-storage/{storage}");
    let moved = json!({ "bucket": "elsewhere" });
    assert_problem(
        &patch(fleet, admin, &path, &moved).await,
        409,
        "storage_in_use",
    );
    assert_problem(&delete(fleet, admin, &path).await, 409, "storage_in_use");
    assert_status(&delete(fleet, &world.owner, &one(&world, id)).await, 204);
    s3.empty().await;
    no_rows(&world).await;
    // The server is still set to use it.
    assert_problem(&delete(fleet, admin, &path).await, 409, "storage_in_use");
    let own_disk = json!({ "storage_id": null });
    assert_status(
        &patch(fleet, admin, &settings(&world), &own_disk).await,
        200,
    );
    assert_status(&delete(fleet, admin, &path).await, 204);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_object_of_another_size_is_no_backup(pool: PgPool) {
    let world = World::new(&pool).await;
    let s3 = FakeS3::start().await;
    s3.used_by(&world).await;
    let id = begun(&world, "short").await;
    world.node.backup_request("backup", 1).await;
    let url = world.node.url(id, 1).await.url;
    let (_, tag) = at_address(&url, "PUT", b"arch").await;
    let done = made(b"archive", vec![tag]);
    world.node.made(id, world.server, done).await;
    status(&world, id, "failed").await;
    s3.empty().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_oldest_unlocked_make_room(pool: PgPool) {
    let world = World::new(&pool).await;
    let (fleet, admin, owner) = (&world.fleet, &world.fleet.admin, &world.owner);
    let limit = async |limit: i16| {
        let reply = patch(fleet, admin, &settings(&world), &json!({ "limit": limit })).await;
        assert_status(&reply, 200);
    };
    limit(2).await;
    let a = complete(&world, "a").await;
    complete(&world, "b").await;
    let lock = json!({ "locked": true });
    let reply = patch(fleet, owner, &one(&world, a), &lock).await;
    assert_eq!(assert_status(&reply, 200).json()["locked"], true);
    assert_problem(
        &delete(fleet, owner, &one(&world, a)).await,
        409,
        "conflict",
    );

    // Nothing goes before the new one is complete.
    let c = begun(&world, "c").await;
    world.node.backup_request("backup", 3).await;
    assert_eq!(names(&world).await, ["c", "b", "a"]);
    world
        .node
        .made(c, world.server, made(b"archive", Vec::new()))
        .await;
    status(&world, c, "complete").await;
    assert_eq!(names(&world).await, ["c", "a"]);

    // Those that are locked cannot make room.
    assert_status(&patch(fleet, owner, &one(&world, c), &lock).await, 200);
    assert_problem(&make(&world, "d").await, 409, "backup_limit");
    limit(0).await;
    assert_problem(&make(&world, "d").await, 409, "backup_limit");
    let body = fleet.read(&settings(&world)).await;
    assert_eq!((&body["limit"], &body["used"]), (&json!(0), &json!(2)));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_repeated_request_makes_one_backup(pool: PgPool) {
    let world = World::new(&pool).await;
    let send = async |name: &str| {
        let call = Call::new(Method::POST, &world.at("/backups"))
            .origin(ORIGIN)
            .session(&world.owner.token)
            .header("idempotency-key", "once")
            .json(&json!({ "name": name }));
        world.fleet.panel.send(call).await
    };
    let (a, b) = tokio::join!(send("one"), send("one"));
    let id = |reply: &Reply| assert_status(reply, 202).json()["backup"]["id"].clone();
    assert_eq!(id(&a), id(&b));
    assert_eq!(id(&send("one").await), id(&a));
    assert_problem(&send("two").await, 409, "idempotency_mismatch");
    assert_eq!(rows(&world).await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn of_two_at_once_one_is_made(pool: PgPool) {
    let world = World::new(&pool).await;
    let (a, b) = tokio::join!(make(&world, "a"), make(&world, "b"));
    let mut statuses = [a.status.as_u16(), b.status.as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [202, 409]);
    assert_eq!(rows(&world).await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn cancelling_leaves_nothing_stored(pool: PgPool) {
    let world = World::new(&pool).await;
    let s3 = FakeS3::start().await;
    s3.used_by(&world).await;
    let id = begun(&world, "never mind").await;
    world.node.backup_request("backup", 1).await;
    let url = world.node.url(id, 1).await.url;
    at_address(&url, "PUT", b"arch").await;

    let path = format!("{}/cancel", one(&world, id));
    let cancel = async || {
        let owner = Some(&world.owner);
        world.fleet.request(Method::POST, &path, owner, None).await
    };
    assert_status(&cancel().await, 204);
    assert_problem(&cancel().await, 409, "conflict");
    status(&world, id, "failed").await;
    let request = world.node.backup_request("cancel", 1).await;
    assert!(
        matches!(&request.operation, Some(Operation::Cancel(cancel))
            if cancel.backup_id == id.to_string()),
        "{request:?}"
    );
    s3.empty().await;
    // What the node says of it later changes nothing.
    let done = made(b"arch", vec!["\"x\"".to_owned()]);
    world.node.made(id, world.server, done).await;
    settle().await;
    status(&world, id, "failed").await;
    s3.empty().await;
    begun(&world, "again").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_that_restarts_cuts_a_backup_short(pool: PgPool) {
    let mut world = World::new(&pool).await;
    let s3 = FakeS3::start().await;
    s3.used_by(&world).await;
    let id = begun(&world, "cut short").await;
    world.node.backup_request("backup", 1).await;
    assert_eq!(s3.bucket().uploads.len(), 1);
    world.node = world.node.reconnect(hello()).await;
    let backup = status(&world, id, "failed").await;
    assert_eq!(backup["log"], "The node stopped before the job was done.");
    s3.empty().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_backup_that_cannot_be_closed_holds_up_no_other_node(pool: PgPool) {
    let mut world = World::new(&pool).await;
    let s3 = FakeS3::start().await;
    s3.used_by(&world).await;
    let id = begun(&world, "cut short").await;
    world.node.backup_request("backup", 1).await;
    for statement in [
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'not now'; END $$",
        "CREATE TRIGGER refuse BEFORE UPDATE ON backups \
             FOR EACH ROW WHEN (NEW.status = 'failed') EXECUTE FUNCTION refuse()",
    ] {
        sqlx::query(statement)
            .execute(&pool)
            .await
            .expect("refused from now on");
    }
    world.node = world.node.reconnect(hello()).await;
    settle().await;

    // This takes several reports of another node.
    let other = world.fleet.node("paris-01").await;
    world.fleet.running(&other, "elsewhere").await;
    status(&world, id, "running").await;

    sqlx::query("DROP TRIGGER refuse ON backups")
        .execute(&pool)
        .await
        .expect("taken again");
    status(&world, id, "failed").await;
    s3.empty().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_backup_outlives_a_restart_of_the_panel(pool: PgPool) {
    let mut world = World::new(&pool).await;
    let s3 = FakeS3::start().await;
    s3.used_by(&world).await;
    let id = begun(&world, "long").await;
    world.node.backup_request("backup", 1).await;
    let url = world.node.url(id, 1).await.url;
    let (_, tag) = at_address(&url, "PUT", b"archive").await;

    // It ended while the panel was away.
    let mut ended = hello();
    ended.file_jobs = vec![FileJobStatus {
        job_id: id.to_string(),
        server_id: world.server.to_string(),
        progress: 100,
        ended: true,
        error: String::new(),
        backup: Some(made(b"archive", vec![tag])),
    }];
    rejoin(&mut world, ended).await;
    status(&world, id, "complete").await;

    // One that the node no longer knows of, with an upload the panel had no time to note.
    let lost = begun(&world, "lost").await;
    world.node.backup_request("backup", 2).await;
    sqlx::query("UPDATE backups SET upload_id = NULL WHERE id = $1")
        .bind(lost)
        .execute(&world.fleet.pool)
        .await
        .expect("forget the upload");
    rejoin(&mut world, hello()).await;
    status(&world, lost, "failed").await;
    let deadline = Instant::now() + SOON;
    while !s3.bucket().uploads.is_empty() {
        assert!(Instant::now() < deadline, "the upload stays");
        sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(s3.bucket().objects.len(), 1, "the complete one stays");
}

/// Restarts the panel, and has the node connect to the new one with `hello`.
async fn rejoin(world: &mut World, hello: kurogane_proto::v1::Hello) {
    // The old panel of a test goes on listening, so the new one gets another port.
    world.port = free_port();
    let mut config = fleet_config(&world.fleet.data);
    config.node_listen = format!("127.0.0.1:{}", world.port)
        .parse()
        .expect("address");
    world.fleet.restart_with(config).await;
    world.node.target = world.node.target.clone().at(world.port);
    world.node = world.node.reconnect(hello).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn deleting_is_tried_until_it_works(pool: PgPool) {
    let mut world = World::new(&pool).await;
    let s3 = FakeS3::start().await;
    let storage = s3.used_by(&world).await;
    let (server, node) = (world.server, world.node.id);
    let insert = async |name| insert(&pool, server, node, name, Some(storage)).await;
    let id = insert("in storage").await;
    let key = format!("panel/{server}/{id}.tar.gz");
    s3.bucket().objects.insert(key, b"archive".to_vec());

    // The key does not work, and then it is gone altogether.
    s3.bucket().refuses = true;
    assert_status(
        &delete(&world.fleet, &world.owner, &one(&world, id)).await,
        204,
    );
    assert!(names(&world).await.is_empty(), "it is gone from the list");
    settle().await;
    assert_eq!(rows(&world).await, 1, "yet not forgotten");
    sqlx::query("UPDATE backup_storages SET secret_key = NULL")
        .execute(&pool)
        .await
        .expect("forget the secret");
    s3.bucket().refuses = false;

    let path = format!("/admin/backup-storage/{storage}");
    let (fleet, admin) = (&world.fleet, &world.fleet.admin);
    let listed = fleet.read("/admin/backup-storage").await;
    assert_eq!(listed[0]["secret_set"], false, "{listed}");
    let tested = fleet
        .request(Method::POST, &format!("{path}/test"), Some(admin), None)
        .await;
    let tested = assert_status(&tested, 200).json();
    assert_eq!(tested["ok"], false);
    let problem = tested["problem"].as_str().expect("a problem");
    assert!(problem.contains("has to be entered again"), "{problem}");
    // As a backup says too.
    let refused = begun(&world, "no key").await;
    let log = status(&world, refused, "failed").await["log"].to_string();
    assert!(log.contains("has to be entered again"), "{log}");

    let body = json!({ "secret_access_key": SECRET });
    assert_status(&patch(fleet, admin, &path, &body).await, 200);
    s3.empty().await;

    // On a node that is away it waits for the node.
    let own_disk = json!({ "storage_id": null });
    assert_status(
        &patch(fleet, admin, &settings(&world), &own_disk).await,
        200,
    );
    let id = complete(&world, "on the node").await;
    world.fleet.state.hub.disconnect(node).await;
    assert_status(
        &delete(&world.fleet, &world.owner, &one(&world, id)).await,
        204,
    );
    settle().await;
    let deleting: i64 =
        sqlx::query_scalar("SELECT count(*) FROM backups WHERE status = 'deleting'")
            .fetch_one(&pool)
            .await
            .expect("count");
    assert_eq!(deleting, 1);
    world.node = world.node.reconnect(hello()).await;
    world
        .node
        .until("its removal", |seen| {
            seen.backups
                .iter()
                .any(|request| {
                    matches!(&request.operation, Some(Operation::Remove(remove))
                        if remove.backup_id == id.to_string())
                })
                .then_some(())
        })
        .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn storage_that_never_answers_holds_up_no_other(pool: PgPool) {
    let world = World::new(&pool).await;
    let s3 = FakeS3::start().await;
    let good = s3.used_by(&world).await;
    // Takes connections and says nothing.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("listen");
    let stuck = insert_storage(&pool, None, "stuck").await;
    let key = world.fleet.state.secret_key().expect("key");
    sqlx::query("UPDATE backup_storages SET endpoint = $2, secret_key = $3 WHERE id = $1")
        .bind(stuck)
        .bind(format!("http://{}", silent.local_addr().expect("address")))
        .bind(key.seal(stuck, b"secret").expect("sealed"))
        .execute(&pool)
        .await
        .expect("update");
    let (server, node) = (world.server, world.node.id);
    for name in ["a", "b"] {
        let id = insert(&pool, server, node, name, Some(stuck)).await;
        assert_status(
            &delete(&world.fleet, &world.owner, &one(&world, id)).await,
            204,
        );
    }
    silent.accept().expect("the clean-up is waiting for it");

    let id = insert(&pool, server, node, "c", Some(good)).await;
    let key = format!("panel/{server}/{id}.tar.gz");
    s3.bucket().objects.insert(key, b"archive".to_vec());
    assert_status(
        &delete(&world.fleet, &world.owner, &one(&world, id)).await,
        204,
    );
    s3.empty().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nobody_tries_storage_out_endlessly(pool: PgPool) {
    let world = World::new(&pool).await;
    let mut body = FakeS3::start().await.body("mine");
    body["endpoint"] = json!("https://s3.invalid");
    let mut limited = None;
    for _ in 0..100 {
        let path = "/account/backup-storage";
        let reply = world.fleet.post(&world.owner, path, &body).await;
        if reply.status == 429 {
            limited = Some(reply);
            break;
        }
        assert_invalid_fields(&reply, &["endpoint"]);
    }
    assert_rate_limited(&limited.expect("tries are limited"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_deleted_server_takes_its_backups_along(pool: PgPool) {
    let world = World::new(&pool).await;
    let id = complete(&world, "locked").await;
    let lock = json!({ "locked": true });
    assert_status(
        &patch(&world.fleet, &world.owner, &one(&world, id), &lock).await,
        200,
    );
    let running = begun(&world, "under way").await;
    world.node.script(|script| script.deleted = true);
    let admin = &world.fleet.admin;
    let reply = world.fleet.delete_server(admin, world.server, "smp").await;
    assert_status(&reply, 202);
    world.fleet.job_status(running, "failed").await;
    no_rows(&world).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restore_has_the_server_to_itself(pool: PgPool) {
    let world = World::new(&pool).await;
    let (fleet, owner) = (&world.fleet, &world.owner);
    let id = complete(&world, "good").await;
    let path = format!("{}/restore", one(&world, id));
    let restore = async |name: &str| fleet.post(owner, &path, &json!({ "name": name })).await;
    assert_invalid_fields(&restore("another").await, &["name"]);
    assert_problem(&restore("smp").await, 409, "conflict");
    stop(&world).await;

    let body = assert_status(&restore("smp").await, 202).json();
    assert_eq!(body["job"]["kind"], "restore");
    let job = uuid(&body["job"]["id"]);
    let request = world.node.backup_request("restore", 1).await;
    assert_eq!(request.id, job.to_string());
    let Some(Operation::Restore(asked)) = request.operation else {
        panic!("not a restore");
    };
    assert_eq!(asked.backup_id, id.to_string());
    assert_eq!(asked.size_bytes, 7);
    assert_eq!(asked.sha256, Sha256::digest(b"archive").to_vec());

    // Nothing else may touch the server or the backup.
    let conflict = |reply: Reply| assert_problem(&reply, 409, "conflict");
    conflict(fleet.power(owner, world.server, "start").await);
    conflict(restore("smp").await);
    conflict(make(&world, "meanwhile").await);
    conflict(delete(fleet, owner, &one(&world, id)).await);
    conflict(fleet.reinstall(owner, world.server, "smp").await);
    conflict(world.change("delete", &json!({ "paths": ["/x"] })).await);

    world.node.job(job, world.server, 100, true, "").await;
    fleet.job_status(job, "succeeded").await;
    fleet.server_state(world.server, "offline").await;
    assert_status(&fleet.power(owner, world.server, "start").await, 202);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restore_that_fails_leaves_the_server_as_it_was(pool: PgPool) {
    let mut world = World::new(&pool).await;
    let id = complete(&world, "good").await;
    stop(&world).await;
    let path = format!("{}/restore", one(&world, id));
    let body = json!({ "name": "smp" });
    world.node.script(|script| {
        script.outcomes.insert("restore", FileOutcome::Busy);
    });
    let reply = world.fleet.post(&world.owner, &path, &body).await;
    assert_problem(&reply, 409, "conflict");
    world.node.script(|script| script.outcomes.clear());

    let reply = world.fleet.post(&world.owner, &path, &body).await;
    let job = uuid(&assert_status(&reply, 202).json()["job"]["id"]);
    world.node = world.node.reconnect(hello()).await;
    let job = world.fleet.job_status(job, "failed").await;
    assert_eq!(job["error"], "The node stopped before the job was done.");
    let reply = world.fleet.post(&world.owner, &path, &body).await;
    assert_status(&reply, 202);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_persons_storage_is_theirs_alone(pool: PgPool) {
    let world = World::new(&pool).await;
    let (fleet, admin, owner) = (&world.fleet, &world.fleet.admin, &world.owner);
    let mine = insert_storage(&pool, Some(owner.id), "mine").await;
    let friend = fleet.user("friend").await;
    fleet
        .share(world.server, &friend, &["backups.read", "backups.settings"])
        .await;

    let own = format!("/account/backup-storage/{mine}");
    let name = json!({ "name": "taken over" });
    for stranger in [admin, &friend] {
        assert_status(&patch(fleet, stranger, &own, &name).await, 404);
        assert_status(&delete(fleet, stranger, &own).await, 404);
        let reply = fleet.get(stranger, "/account/backup-storage").await;
        assert_eq!(assert_status(&reply, 200).json(), json!([]));
        // Not even that it is there can be told from the answer.
        for id in [mine, Uuid::now_v7()] {
            let body = json!({ "storage_id": id });
            let reply = patch(fleet, stranger, &settings(&world), &body).await;
            assert_invalid_fields(&reply, &["storage_id"]);
            assert!(!reply.text().contains("mine"), "{reply:?}");
        }
        let reply = fleet.get(stranger, &settings(&world)).await;
        assert_eq!(assert_status(&reply, 200).json()["choices"], json!([]));
    }
    let theirs = format!("/admin/backup-storage/{mine}");
    assert_status(&patch(fleet, admin, &theirs, &name).await, 404);
    assert_status(&delete(fleet, admin, &theirs).await, 404);

    // The owner may choose it, and it counts only while they own the server.
    let body = json!({ "storage_id": mine });
    let reply = patch(fleet, owner, &settings(&world), &body).await;
    let chosen = assert_status(&reply, 200).json();
    assert_eq!(chosen["storage"]["name"], "mine", "{chosen}");
    assert_eq!(chosen["choices"][0]["name"], "mine", "{chosen}");
    assert_problem(&delete(fleet, owner, &own).await, 409, "storage_in_use");
    let limit = json!({ "limit": 50 });
    let reply = patch(fleet, owner, &settings(&world), &limit).await;
    assert_problem(&reply, 403, "forbidden");
    fleet.set_owner(world.server, &friend).await;
    let now = fleet.read(&settings(&world)).await;
    assert_eq!(now["storage"], Value::Null);
    let person = format!("/admin/users/{}", owner.id);
    assert_problem(&delete(fleet, admin, &person).await, 409, "user_in_use");
    assert_status(&delete(fleet, owner, &own).await, 204);
    assert_status(&delete(fleet, admin, &person).await, 204);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_person_may_not_lead_the_panel_to_a_private_address(pool: PgPool) {
    let world = World::new(&pool).await;
    let s3 = FakeS3::start().await;
    let (fleet, owner) = (&world.fleet, &world.owner);
    let port = s3.endpoint.rsplit(':').next().expect("a port").to_owned();
    for endpoint in [
        s3.endpoint.clone(),
        format!("https://127.0.0.1:{port}"),
        format!("https://[::ffff:127.0.0.1]:{port}"),
        // Found out only when the name has been looked up.
        format!("https://localhost:{port}"),
        "https://169.254.169.254".to_owned(),
    ] {
        let mut body = s3.body("mine");
        body["endpoint"] = json!(endpoint);
        let reply = fleet.post(owner, "/account/backup-storage", &body).await;
        assert_invalid_fields(&reply, &["endpoint"]);
    }
    assert_eq!(rows_of_storage(&pool).await, 0);
    for n in 0..10 {
        insert_storage(&pool, Some(owner.id), &format!("mine {n}")).await;
    }
    let mut body = s3.body("one more");
    body["endpoint"] = json!("https://s3.invalid");
    let reply = fleet.post(owner, "/account/backup-storage", &body).await;
    assert_problem(&reply, 409, "conflict");
}

async fn rows_of_storage(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM backup_storages")
        .fetch_one(pool)
        .await
        .expect("count")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn storage_is_tried_out_and_its_secret_kept(pool: PgPool) {
    let world = World::new(&pool).await;
    let s3 = FakeS3::start().await;
    let (fleet, admin) = (&world.fleet, &world.fleet.admin);
    let all = "/admin/backup-storage";

    let mut body = s3.body("s3");
    body["bucket"] = json!("elsewhere");
    assert_invalid_fields(&fleet.post(admin, all, &body).await, &["bucket"]);
    s3.bucket().refuses = true;
    let refused = fleet.post(admin, all, &s3.body("s3")).await;
    assert_invalid_fields(&refused, &["access_key_id"]);
    s3.bucket().refuses = false;
    let nonsense = json!({
        "name": "", "endpoint": "nowhere", "region": "a b", "bucket": "../x", "prefix": "a//b",
        "access_key_id": "", "secret_access_key": ""
    });
    let every = [
        "name",
        "endpoint",
        "region",
        "bucket",
        "prefix",
        "access_key_id",
        "secret_access_key",
    ];
    assert_invalid_fields(&fleet.post(admin, all, &nonsense).await, &every);
    assert_eq!(rows_of_storage(&pool).await, 0, "nothing was stored");

    let reply = fleet.post(admin, all, &s3.body("s3")).await;
    let made = assert_status(&reply, 201).json();
    assert_eq!(made["prefix"], "panel/");
    assert_eq!(made["secret_set"], true);
    let again = fleet.post(admin, all, &s3.body("S3")).await;
    assert_problem(&again, 409, "name_taken");

    let path = format!("{all}/{}", uuid(&made["id"]));
    let elsewhere = FakeS3::start().await;
    let moved = json!({ "endpoint": elsewhere.endpoint });
    let reply = patch(fleet, admin, &path, &moved).await;
    assert_invalid_fields(&reply, &["secret_access_key"]);
    let moved = json!({ "endpoint": elsewhere.endpoint, "secret_access_key": SECRET });
    let changed = patch(fleet, admin, &path, &moved).await;
    assert_status(&changed, 200);

    let mut answers = vec![refused, reply, changed, fleet.get(admin, all).await];
    let mut limited = None;
    for _ in 0..100 {
        let test = format!("{path}/test");
        let reply = fleet.request(Method::POST, &test, Some(admin), None).await;
        if reply.status == 429 {
            limited = Some(reply);
            break;
        }
        assert_eq!(assert_status(&reply, 200).json()["ok"], true);
        answers.push(reply);
    }
    assert_rate_limited(&limited.expect("tests are limited"));
    for answer in &answers {
        assert!(!answer.text().contains(SECRET), "{answer:?}");
    }
    let log = json!(audit_rows(&pool).await).to_string();
    assert!(!log.contains(SECRET));
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT secret_key FROM backup_storages")
        .fetch_one(&pool)
        .await
        .expect("the secret");
    assert!(
        !sealed
            .windows(SECRET.len())
            .any(|part| part == SECRET.as_bytes())
    );
}
