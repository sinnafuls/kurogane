//! The mod sources, from `docs/api/content.md`, against fakes of all four on one port of
//! localhost. Every answer is made up, in the shape the sources give.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write as _,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::State as Shared,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt as _;
use kurogane::AppState;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha512};
use uuid::Uuid;

use crate::{
    backups::made,
    changes::{backed_up, change, commanded, seed, started, started_again, stopped},
    filenode::{self as files, FileNode, hello, operation},
    fleet::*,
    gateway::{free_port, listening},
    people::*,
    support::*,
    templates,
};

/// A key that must show up nowhere.
pub const KEY: &str = "Cf-Key_NeverToBeShownAnywhere-7pXr2";
const WRONG: &str = "wrong-key-wrong-key";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n made up";

#[derive(Default)]
struct World {
    /// Sources that answer `502`.
    down: BTreeSet<&'static str>,
    /// Sources that answer `429`.
    busy: BTreeSet<&'static str>,
    /// CurseForge no longer accepts the key.
    revoked: bool,
    /// CurseForge sends every request on to this address.
    moved: Option<String>,
    /// Each request as `source path`, with the key header it came with.
    requests: Vec<(String, String)>,
    /// What the hash in the version of the pack says, in place of the right one.
    wrong_hash: bool,
    /// The size the version of the pack declares, in place of the right one.
    declared_size: Option<usize>,
    /// Modrinth's mods, one entry for each version.
    mods: Vec<FakeMod>,
    /// CurseForge's projects and their files.
    cf_mods: Vec<Value>,
    cf_files: Vec<Value>,
    /// What the file hosts of the sources serve, by file name.
    blobs: BTreeMap<String, Vec<u8>>,
    /// Where a file host sends a request for this name on to.
    redirects: BTreeMap<String, String>,
    /// The file list of the one FTB pack there is.
    ftb_files: Vec<Value>,
}

#[derive(Clone)]
struct FakeMod {
    project: &'static str,
    version: u32,
    environment: &'static str,
    requires: &'static [&'static str],
    refuses: &'static [&'static str],
    wrong_hash: bool,
}

impl FakeMod {
    fn new(project: &'static str, version: u32) -> Self {
        Self {
            project,
            version,
            environment: "client_and_server",
            requires: &[],
            refuses: &[],
            wrong_hash: false,
        }
    }

    fn file_name(&self) -> String {
        format!("{}-{}.jar", self.project, self.version)
    }

    fn data(&self) -> Vec<u8> {
        format!("jar of {} {}", self.project, self.version).into_bytes()
    }

    fn json(&self) -> Value {
        let data = self.data();
        let sha1 = if self.wrong_hash {
            "0".repeat(40)
        } else {
            sha1_of(&data)
        };
        let sha512 = if self.wrong_hash {
            "0".repeat(128)
        } else {
            hex(&Sha512::digest(&data))
        };
        let of = |kind: &'static str| move |id: &&str| json!({ "project_id": id, "dependency_type": kind });
        let dependencies: Vec<Value> = self
            .requires
            .iter()
            .map(of("required"))
            .chain(self.refuses.iter().map(of("incompatible")))
            .collect();
        json!({
            "id": format!("{}-{}", self.project, self.version),
            "project_id": self.project,
            "version_number": format!("{}.0", self.version),
            "version_type": "release",
            "date_published": format!("2026-01-0{}T00:00:00Z", self.version),
            "game_versions": ["1.21.1"], "loaders": ["fabric"],
            "environment": self.environment,
            "dependencies": dependencies,
            "files": [{
                "filename": self.file_name(), "primary": true,
                "url": format!("https://cdn.modrinth.com/data/{}", self.file_name()),
                "size": data.len(),
                "hashes": { "sha1": sha1, "sha512": sha512 }
            }]
        })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha1_of(data: &[u8]) -> String {
    hex(&Sha1::digest(data))
}

fn title(project: &str) -> String {
    let (first, rest) = project.split_at(1);
    format!("{}{rest}", first.to_uppercase())
}

fn modrinth_mods(world: &World, path: &[&str]) -> Option<Value> {
    if world.mods.is_empty() {
        return None;
    }
    let of = |project: &str| {
        let mut all: Vec<&FakeMod> = world.mods.iter().filter(|m| m.project == project).collect();
        all.sort_by_key(|m| u32::MAX - m.version);
        all
    };
    let project =
        |id: &str| json!({ "id": id, "slug": id, "title": title(id), "project_type": "mod" });
    Some(match path {
        ["project", id] if !of(id).is_empty() => project(id),
        ["project", id, "version"] if !of(id).is_empty() => {
            json!(of(id).iter().map(|m| m.json()).collect::<Vec<_>>())
        }
        ["version", id] => world
            .mods
            .iter()
            .find(|m| format!("{}-{}", m.project, m.version) == *id)?
            .json(),
        ["projects"] => json!(
            world
                .mods
                .iter()
                .map(|m| project(m.project))
                .collect::<Vec<_>>()
        ),
        // Every file that is known, whatever is asked for.
        ["version_files"] => Value::Object(
            world
                .mods
                .iter()
                .flat_map(|m| {
                    [sha1_of(&m.data()), hex(&Sha512::digest(m.data()))].map(|h| (h, m.json()))
                })
                .collect(),
        ),
        ["version_files", "update"] => Value::Object(
            world
                .mods
                .iter()
                .map(|m| (hex(&Sha512::digest(m.data())), of(m.project)[0].json()))
                .collect(),
        ),
        _ => return None,
    })
}

fn curseforge_mods(world: &World, path: &[&str]) -> Option<Value> {
    let number = |value: &Value| value.as_u64().unwrap_or_default().to_string();
    let found = |id: &str| world.cf_mods.iter().find(|m| number(&m["id"]) == id);
    let files = |id: &str| -> Vec<Value> {
        world
            .cf_files
            .iter()
            .filter(|f| number(&f["modId"]) == id)
            .cloned()
            .collect()
    };
    Some(match path {
        ["mods"] => json!({ "data": world.cf_mods }),
        // The files of packs are never asked for this way.
        ["mods", "files"] => json!({ "data": world.cf_files.iter()
            .filter(|f| found(&number(&f["modId"])).is_some_and(|m| m["classId"] == 6))
            .collect::<Vec<_>>() }),
        ["mods", id] => json!({ "data": found(id)? }),
        ["mods", id, "files"] => json!({ "data": files(id),
            "pagination": { "totalCount": files(id).len() } }),
        ["mods", _, "files", file] => json!({ "data": world
            .cf_files
            .iter()
            .find(|f| number(&f["id"]) == *file)? }),
        _ => return None,
    })
}

#[derive(Clone)]
pub struct FakeSources {
    port: u16,
    world: Arc<Mutex<World>>,
}

fn mrpack() -> Vec<u8> {
    let index = json!({
        "formatVersion": 1, "game": "minecraft", "versionId": "1", "name": "Made up",
        "files": [],
        "dependencies": { "minecraft": "1.21.1", "fabric-loader": "0.16.5" }
    });
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().last_modified_time(zip::DateTime::default());
    zip.start_file("modrinth.index.json", options)
        .expect("an entry");
    zip.write_all(index.to_string().as_bytes())
        .expect("its content");
    zip.finish().expect("an archive").into_inner()
}

fn modrinth(world: &World, port: u16, path: &[&str]) -> Option<Value> {
    let version = |project: &str| {
        let pack = mrpack();
        let hash: String = Sha512::digest(&pack)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        json!({
            "id": "v1", "project_id": project, "version_number": "1.0",
            "version_type": "release", "date_published": "2026-01-01T00:00:00Z",
            "game_versions": ["1.21.1"], "loaders": ["paper"], "dependencies": [],
            "files": [{
                "filename": "made-up.mrpack", "primary": true,
                "url": format!("http://127.0.0.1:{port}/modrinth/files/made-up.mrpack"),
                "size": world.declared_size.unwrap_or(pack.len()),
                "hashes": { "sha512": if world.wrong_hash { "0".repeat(128) } else { hash } }
            }]
        })
    };
    Some(match path {
        ["search"] => json!({ "total_hits": 1, "hits": [{
            "project_id": "mr-chat", "slug": "chat", "title": "Chat", "author": "ann",
            "description": "From Modrinth", "downloads": 5,
            "icon_url": "https://cdn.modrinth.com/data/mr-chat/icon.png"
        }]}),
        ["project", "pack"] => json!({
            "id": "pack", "slug": "pack", "title": "Pack", "project_type": "modpack"
        }),
        ["project", "pack", "version"] => json!([version("pack")]),
        ["project", "chat", "version"] => json!([version("mr-chat")]),
        // The same file as CurseForge's project 11 has.
        ["version_files"] => json!({ "a".repeat(40): version("mr-chat") }),
        _ => return None,
    })
}

fn curseforge(path: &[&str]) -> Option<Value> {
    let project = |id: u64, name: &str| {
        json!({
            "id": id, "gameId": 432, "classId": 5, "name": name, "summary": "From CurseForge",
            "authors": [{ "name": "ann" }], "downloadCount": 9.0,
            "links": { "websiteUrl": format!("https://www.curseforge.com/p/{id}") },
            "latestFiles": [{
                "id": 1, "modId": id, "displayName": "1", "fileName": "a.jar",
                "hashes": [{ "value": if id == 11 { "a".repeat(40) } else { "c".repeat(40) },
                             "algo": 1 }]
            }]
        })
    };
    Some(match path {
        ["games", "432"] => json!({ "data": {} }),
        ["mods", "search"] => json!({
            "data": [project(11, "Chat"), project(12, "Other")],
            "pagination": { "totalCount": 2 }
        }),
        _ => return None,
    })
}

async fn serve(
    Shared((port, world)): Shared<(u16, Arc<Mutex<World>>)>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let mut world = world.lock().expect("world");
    let path: Vec<&str> = uri.path().trim_start_matches('/').split('/').collect();
    let (source, path) = path.split_first().expect("a source");
    let key = ["x-api-key", "authorization"]
        .iter()
        .find_map(|name| headers.get(*name))
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    world
        .requests
        .push((format!("{source} {}", path.join("/")), key.clone()));
    if world.down.contains(source) {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    if world.busy.contains(source) {
        return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "30")]).into_response();
    }
    if *source == "cdn" || (*source == "modrinth" && path.first() == Some(&"data")) {
        let name = path.last().copied().unwrap_or_default();
        if let Some(to) = world.redirects.get(name) {
            return (StatusCode::FOUND, [("location", to.clone())]).into_response();
        }
        if let Some(data) = world.blobs.get(name) {
            return data.clone().into_response();
        }
        if let Some(found) = world.mods.iter().find(|m| m.file_name() == name) {
            return found.data().into_response();
        }
    }
    let answer = match *source {
        "modrinth" if path == ["files", "made-up.mrpack"] => return mrpack().into_response(),
        "modrinth" if path == ["files", "icon.png"] => return PNG.into_response(),
        "modrinth" => modrinth_mods(&world, path).or_else(|| modrinth(&world, port, path)),
        "curseforge" => {
            if let Some(to) = &world.moved {
                return (StatusCode::FOUND, [("location", to.clone())]).into_response();
            }
            if key != KEY || world.revoked {
                return StatusCode::FORBIDDEN.into_response();
            }
            curseforge_mods(&world, path).or_else(|| curseforge(path))
        }
        "hangar" if path == ["projects"] => Some(json!({
            "pagination": { "count": 1 },
            "result": [{
                "id": 7, "name": "Chatter", "description": "From Hangar",
                "namespace": { "owner": "ann", "slug": "Chatter" },
                "stats": { "downloads": 3 }
            }]
        })),
        "ftb" => Some(match path {
            ["public", "modpack", "7"] => json!({ "id": 7, "name": "Listed", "versions": [{
                "id": 71, "name": "1.0", "type": "release", "targets": [
                    { "type": "game", "name": "minecraft", "version": "1.21.1" },
                    { "type": "modloader", "name": "fabric", "version": "0.18.4" }
                ] }] }),
            ["public", "modpack", "7", "71"] => json!({ "files": world.ftb_files }),
            _ => json!({ "packs": [] }),
        }),
        _ => None,
    };
    match answer {
        Some(answer) => axum::Json(answer).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

impl FakeSources {
    pub async fn start() -> Self {
        let world = Arc::<Mutex<World>>::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let router = Router::new()
            .fallback(serve)
            .with_state((port, world.clone()));
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self { port, world }
    }

    /// Has the panel ask these in the place of the real sources.
    pub fn serve(&self, fleet: &mut Fleet) {
        let state = fleet.state.clone().with_sources_on_localhost(self.port);
        fleet.state = state.clone();
        fleet.panel = Panel::from_state(state);
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().expect("world")
    }
}

/// A Paper server with its owner, a stranger and the fakes.
struct Setup {
    fleet: Fleet,
    node: FakeNode,
    fake: FakeSources,
    server: Uuid,
    owner: User,
}

impl Setup {
    async fn new(pool: &PgPool) -> Self {
        let mut fleet = Fleet::start(pool).await;
        let fake = FakeSources::start().await;
        fake.serve(&mut fleet);
        let node = fleet.node("london-01").await;
        let server = fleet.offline(&node, "smp").await.server;
        let owner = fleet.user("owner").await;
        fleet.set_owner(server, &owner).await;
        Self {
            fleet,
            node,
            fake,
            server,
            owner,
        }
    }

    fn url(&self, rest: &str) -> String {
        format!("/servers/{}{rest}", self.server)
    }

    async fn get(&self, rest: &str) -> Reply {
        self.fleet.get(&self.owner, &self.url(rest)).await
    }

    async fn set(&self, source: &str, body: Value) -> Reply {
        let path = format!("/admin/integrations/{source}");
        patch(&self.fleet, &self.fleet.admin, &path, &body).await
    }

    async fn integration(&self, source: &str) -> Value {
        let all = self.fleet.read("/admin/integrations").await;
        all["sources"]
            .as_array()
            .expect("sources")
            .iter()
            .find(|row| row["source"] == source)
            .expect("the source")
            .clone()
    }
}

fn titles(found: &Value) -> Vec<(String, String)> {
    found["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| {
            (
                item["source"].as_str().expect("a source").to_owned(),
                item["title"].as_str().expect("a title").to_owned(),
            )
        })
        .collect()
}

fn pair(source: &str, title: &str) -> (String, String) {
    (source.to_owned(), title.to_owned())
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_search_asks_every_source_and_one_that_fails_leaves_the_others(pool: PgPool) {
    let setup = Setup::new(&pool).await;
    let search = async || assert_status(&setup.get("/content/search?q=chat").await, 200).json();

    // CurseForge is off until it has a key.
    let found = search().await;
    assert_eq!(
        titles(&found),
        [pair("modrinth", "Chat"), pair("hangar", "Chatter")]
    );
    assert_status(
        &setup
            .set("curseforge", json!({ "key": KEY, "enabled": true }))
            .await,
        200,
    );
    let found = search().await;
    // The file with the same hash is one result; a name alone is not.
    assert_eq!(
        titles(&found),
        [
            pair("modrinth", "Chat"),
            pair("hangar", "Chatter"),
            pair("curseforge", "Other")
        ]
    );
    assert_eq!(found["items"][0]["also"][0]["project_id"], "11");
    assert_eq!(found["problems"], json!([]));

    setup.fake.world().down.insert("hangar");
    let found = search().await;
    assert_eq!(found["problems"][0]["source"], "hangar");
    assert_eq!(found["items"].as_array().expect("items").len(), 2);
    setup.fake.world().down.clear();

    // A source that asks to wait is left alone, also by the next search.
    setup.fake.world().busy.insert("hangar");
    let found = search().await;
    assert_eq!(found["problems"][0]["source"], "hangar");
    setup.fake.world().requests.clear();
    search().await;
    let asked = |source: &str| {
        let world = setup.fake.world();
        world
            .requests
            .iter()
            .any(|(path, _)| path.starts_with(source))
    };
    assert!(!asked("hangar") && asked("modrinth"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn all_sources_asking_to_wait_is_a_429(pool: PgPool) {
    let setup = Setup::new(&pool).await;
    setup.fake.world().busy.extend(["modrinth", "hangar"]);
    let reply = setup.get("/content/search").await;
    assert_problem(&reply, 429, "rate_limited");
    assert_eq!(reply.headers["retry-after"], "30");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_refused_key_is_stored_with_its_problem_and_others_go_on(pool: PgPool) {
    let setup = Setup::new(&pool).await;
    let reply = setup.set("curseforge", json!({ "enabled": true })).await;
    assert_problem(&reply, 422, "validation_failed");
    for (source, body) in [
        ("modrinth", json!({ "key": KEY })),
        ("curseforge", json!({ "key": "short" })),
        ("curseforge", json!({ "key": "two words here" })),
    ] {
        assert_problem(&setup.set(source, body).await, 422, "validation_failed");
    }

    let body = json!({ "key": WRONG, "enabled": true });
    let stored = assert_status(&setup.set("curseforge", body).await, 200).json();
    assert_eq!(stored["problem"], "CurseForge did not accept the key.");
    assert_eq!(stored["last_four"], "-key");

    // Accepted now, and refused later.
    let stored = assert_status(&setup.set("curseforge", json!({ "key": KEY })).await, 200).json();
    assert_eq!(stored["problem"], Value::Null);
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT key FROM integrations WHERE key IS NOT NULL")
        .fetch_one(&setup.fleet.pool)
        .await
        .expect("the key");
    assert!(!sealed.windows(KEY.len()).any(|part| part == KEY.as_bytes()));
    let test = "/admin/integrations/curseforge/test";
    let tested = setup.fleet.post(&setup.fleet.admin, test, &json!({})).await;
    assert_eq!(assert_status(&tested, 200).json()["problem"], Value::Null);
    setup.fake.world().down.insert("curseforge");
    let tested = setup.fleet.post(&setup.fleet.admin, test, &json!({})).await;
    assert_eq!(
        assert_status(&tested, 200).json()["problem"],
        "CurseForge could not be reached."
    );

    // Refused after it was stored: searches name the source and the admin sees why.
    setup.fake.world().down.clear();
    setup.fake.world().revoked = true;
    let found = assert_status(&setup.get("/content/search").await, 200).json();
    assert_eq!(found["problems"][0]["source"], "curseforge");
    assert_eq!(found["items"].as_array().expect("items").len(), 2);
    let row = setup.integration("curseforge").await;
    assert_eq!(row["problem"], "CurseForge did not accept the key.");
    setup.fake.world().revoked = false;

    // The key is bound to its row: copied into another, it does not open.
    sqlx::query(
        "UPDATE integrations SET key = (SELECT key FROM integrations WHERE source = 'curseforge') \
         WHERE source = 'ftb'",
    )
    .execute(&setup.fleet.pool)
    .await
    .expect("copy the key");
    let ftb = "/admin/integrations/ftb/test";
    let tested = setup.fleet.post(&setup.fleet.admin, ftb, &json!({})).await;
    assert_problem(&tested, 500, "internal");

    // Taking the key away turns it off.
    let row = assert_status(&setup.set("curseforge", json!({ "key": null })).await, 200).json();
    assert_eq!(
        (&row["enabled"], &row["last_four"], &row["problem"]),
        (&json!(false), &Value::Null, &Value::Null)
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn trying_keys_is_limited_and_so_is_searching(pool: PgPool) {
    let setup = Setup::new(&pool).await;
    let test = "/admin/integrations/modrinth/test";
    for _ in 0..10 {
        let reply = setup.fleet.post(&setup.fleet.admin, test, &json!({})).await;
        assert_status(&reply, 200);
    }
    let reply = setup.fleet.post(&setup.fleet.admin, test, &json!({})).await;
    assert_problem(&reply, 429, "rate_limited");

    // A source that is off costs a search all the same.
    let versions = "/content/projects/curseforge/1/versions";
    for _ in 0..60 {
        assert_status(&setup.get(versions).await, 404);
    }
    assert_problem(&setup.get(versions).await, 429, "rate_limited");
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Log {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_key_is_shown_nowhere_and_follows_no_redirect(pool: PgPool) {
    let log = Log::default();
    // As in `domains.rs`: so that no place is remembered as one nobody listens to.
    let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let _logging = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(log.clone())
            .finish(),
    );
    let setup = Setup::new(&pool).await;
    let elsewhere = FakeSources::start().await;
    let mut replies = vec![
        setup
            .set("curseforge", json!({ "key": KEY, "enabled": true }))
            .await,
    ];
    replies.push(setup.get("/content/search?q=chat").await);
    let to = format!("http://127.0.0.1:{}/curseforge/mods/search", elsewhere.port);
    setup.fake.world().moved = Some(to);
    let found = setup.get("/content/search?q=chat").await;
    assert_eq!(found.json()["problems"][0]["source"], "curseforge");
    assert!(
        elsewhere.world().requests.is_empty(),
        "a redirect was followed"
    );
    replies.push(found);
    replies.push(setup.get("/content/projects/curseforge/11/versions").await);
    let test = "/admin/integrations/curseforge/test";
    replies.push(setup.fleet.post(&setup.fleet.admin, test, &json!({})).await);
    replies.push(
        setup
            .fleet
            .get(&setup.fleet.admin, "/admin/integrations")
            .await,
    );

    assert!(
        setup
            .fake
            .world()
            .requests
            .iter()
            .any(|(_, key)| key == KEY),
        "the key was used"
    );
    for (path, key) in &setup.fake.world().requests {
        assert!(path.starts_with("curseforge") || key.is_empty(), "{path}");
    }
    for reply in &replies {
        assert!(!reply.text().contains(KEY), "{reply:?}");
    }
    let audit = json!(audit_rows(&setup.fleet.pool).await).to_string();
    assert!(!audit.contains(KEY));
    let log = String::from_utf8_lossy(&log.0.lock().expect("log")).into_owned();
    assert!(!log.is_empty() && !log.contains(KEY));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn tools_are_only_for_the_templates_the_admin_chose(pool: PgPool) {
    let setup = Setup::new(&pool).await;
    let admin = &setup.fleet.admin;
    let mut modded = templates::tiny();
    modded["capabilities"] = json!(["minecraft-java", "mods"]);
    let chosen = templates::add(&setup.fleet, &modded).await["template"]["id"].clone();
    let body = json!({ "templates": [Uuid::nil()] });
    let reply = patch(&setup.fleet, admin, "/admin/integrations", &body).await;
    assert_problem(&reply, 422, "validation_failed");

    let body = json!({ "templates": [chosen], "backup_first": false });
    let reply = patch(&setup.fleet, admin, "/admin/integrations", &body).await;
    let saved = assert_status(&reply, 200).json();
    assert_eq!(saved["templates"], json!([chosen]));
    assert_eq!(saved["members_may_install"], true);
    for path in ["/content/search", "/modpacks/search"] {
        assert_problem(&setup.get(path).await, 409, "conflict");
    }

    // A server of the chosen template, whose loader and version the caller has to say.
    let body = templates::server_of(&setup.fleet, setup.node.id, &chosen, "modded").await;
    let server = setup.fleet.offline_from(&setup.node, &body).await.server;
    let search = async |query: &str| {
        let path = format!("/servers/{server}/content/search{query}");
        setup.fleet.get(admin, &path).await
    };
    assert_problem(&search("").await, 422, "validation_failed");
    assert_problem(
        &search("?loader=sponge&version=1.21.1").await,
        422,
        "validation_failed",
    );
    let found = search("?loader=fabric&version=1.21.1").await;
    // Hangar has no mods.
    assert_eq!(
        titles(&assert_status(&found, 200).json()),
        [pair("modrinth", "Chat")]
    );

    let body = json!({ "templates": null });
    let reply = patch(&setup.fleet, admin, "/admin/integrations", &body).await;
    assert_eq!(assert_status(&reply, 200).json()["templates"], Value::Null);
    assert_status(&setup.get("/content/search").await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_pack_is_read_only_as_it_was_published(pool: PgPool) {
    let setup = Setup::new(&pool).await;
    let pack = "/modpacks/modrinth/pack";
    let found = assert_status(&setup.get(pack).await, 200).json();
    assert_eq!(found["versions"][0]["id"], "v1");
    assert_eq!(
        found["details"],
        json!({
            "version_id": "v1", "minecraft": "1.21.1", "loader": "fabric",
            "loader_version": "0.16.5", "java": 21, "memory_bytes": null,
            "memory_too_low": false
        })
    );
    setup.fake.world().wrong_hash = true;
    let reply = setup.get(pack).await;
    assert_problem(&reply, 503, "unavailable");
    assert!(reply.text().contains("hash"), "{reply:?}");
    setup.fake.world().wrong_hash = false;
    setup.fake.world().declared_size = Some(10);
    let reply = setup.get(pack).await;
    assert_problem(&reply, 503, "unavailable");
    assert!(reply.text().contains("larger"), "{reply:?}");
    setup.fake.world().down.insert("modrinth");
    assert_problem(&setup.get(pack).await, 503, "unavailable");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn icons_are_loaded_only_from_the_sources_and_only_images(pool: PgPool) {
    let setup = Setup::new(&pool).await;
    let icon = async |url: String| setup.get(&format!("/content/icon?url={url}")).await;
    let own = format!("http://127.0.0.1:{}", setup.fake.port);
    let found = icon(format!("{own}/modrinth/files/icon.png")).await;
    assert_eq!(assert_status(&found, 200).media_type(), "image/png");
    for url in [
        format!("{own}/modrinth/files/made-up.mrpack"),
        "https://example.com/icon.png".to_owned(),
    ] {
        assert_problem(&icon(url).await, 404, "not_found");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_lost_secret_key_takes_the_keys_of_the_sources(pool: PgPool) {
    let mut setup = Setup::new(&pool).await;
    let body = json!({ "key": KEY, "enabled": true });
    assert_status(&setup.set("curseforge", body).await, 200);
    std::fs::remove_file(setup.fleet.data.path().join("secret.key")).expect("remove the key");
    let state = kurogane::AppState::new(setup.fleet.pool.clone(), fleet_config(&setup.fleet.data));
    let refused = kurogane::secret_key::start(&state)
        .await
        .expect_err("refused");
    assert!(refused.to_string().contains("forget-secrets"), "{refused}");
    let done = kurogane(&setup.fleet.pool, &["admin", "forget-secrets", "--yes"], "");
    assert!(done.status.success(), "{done:?}");
    setup.fleet.restart().await;
    let row = setup.integration("curseforge").await;
    assert_eq!(
        (&row["enabled"], &row["last_four"]),
        (&json!(false), &Value::Null)
    );
}

/// A panel with a node that keeps files, the fake sources, and one server with its owner.
async fn installing(pool: &PgPool, template: Option<Value>) -> (files::World, FakeSources) {
    let (mut fleet, port) = listening(pool).await;
    let fake = FakeSources::start().await;
    fake.serve(&mut fleet);
    let node = FileNode::join(&fleet, port, "london-01").await;
    node.script(|script| script.tree = true);
    fleet.allocate(node.id, "25640-25649").await;
    let mut body = fleet.server_body(node.id, "smp").await;
    match template {
        Some(template) => {
            body["template_id"] = templates::add(&fleet, &template).await["template"]["id"].clone();
            body["variables"] = json!({});
        }
        None => {
            let all = fleet.read("/admin/templates").await;
            let fabric = all["items"]
                .as_array()
                .expect("templates")
                .iter()
                .find(|t| t["slug"] == "minecraft-fabric")
                .expect("Fabric");
            body["template_id"] = fabric["id"].clone();
            body["variables"] = json!({ "EULA": "true", "MINECRAFT_VERSION": "1.21.1" });
        }
    }
    let server = node.server_from(&fleet, &body).await;
    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    let world = files::World {
        fleet,
        port,
        node,
        server,
        owner,
    };
    seed(&world);
    (world, fake)
}

async fn post(world: &files::World, rest: &str, body: Value) -> Reply {
    let path = format!("/servers/{}{rest}", world.server);
    world.fleet.post(&world.owner, &path, &body).await
}

async fn read(world: &files::World, rest: &str) -> Value {
    let path = format!("/servers/{}{rest}", world.server);
    assert_status(&world.fleet.get(&world.owner, &path).await, 200).json()
}

fn item<'a>(content: &'a Value, path: &str) -> &'a Value {
    content["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["path"] == path)
        .unwrap_or_else(|| panic!("no {path} in {content}"))
}

fn wanted(project: &str) -> Value {
    json!({ "source": "modrinth", "project_id": project })
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn dependencies_conflicts_client_files_and_unknown_jars(pool: PgPool) {
    let (world, fake) = installing(&pool, None).await;
    fake.world().mods = vec![
        FakeMod {
            requires: &["library"],
            refuses: &["rival"],
            ..FakeMod::new("app", 1)
        },
        FakeMod {
            requires: &["core"],
            ..FakeMod::new("library", 1)
        },
        FakeMod::new("core", 1),
        FakeMod::new("rival", 1),
        FakeMod {
            environment: "client_only",
            ..FakeMod::new("shaders", 1)
        },
    ];
    world
        .node
        .put("mods/renamed.jar", FakeMod::new("rival", 1).data());
    world.node.put("mods/handmade.jar", *b"by hand");

    let request = json!({ "items": [wanted("app"), wanted("shaders")] });
    let plan = assert_status(&post(&world, "/content/plan", request.clone()).await, 200).json();
    let titles: Vec<(&str, bool)> = plan["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|i| {
            (
                i["title"].as_str().expect("a title"),
                i["dependency"] == true,
            )
        })
        .collect();
    assert_eq!(
        titles,
        [("App", false), ("Library", true), ("Core", true)],
        "{plan}"
    );
    assert_eq!(
        plan["conflicts"],
        json!([{ "title": "App", "with": "Rival" }])
    );
    assert_eq!(plan["client_only"][0]["title"], "Shaders");
    assert!(world.node.file("mods/app-1.jar").is_none());

    let added = assert_status(&post(&world, "/content/install", request).await, 200).json();
    assert_eq!(added.as_array().expect("items").len(), 3, "{added}");
    for name in ["app-1", "library-1", "core-1"] {
        let file = world.node.file(&format!("mods/{name}.jar")).expect("a mod");
        assert!(file.data.starts_with(b"jar of"), "{name}");
    }
    assert!(world.node.file("mods/shaders-1.jar").is_none());
    assert_eq!(read(&world, "/changes").await, json!([]));

    let content = read(&world, "/content").await;
    assert_eq!(content["kind"], "mods");
    assert_eq!(content["loader"], "fabric");
    assert_eq!(content["version"], "1.21.1");
    let app = item(&content, "mods/app-1.jar");
    assert_eq!(app["title"], "App");
    assert_eq!(app["conflicts"], json!(["Rival"]));
    assert_eq!(app["needs_restart"], true);
    assert_eq!(item(&content, "mods/renamed.jar")["project_id"], "rival");
    let unknown = item(&content, "mods/handmade.jar");
    assert_eq!(unknown["title"], "handmade.jar");
    assert_eq!(unknown["source"], Value::Null);

    // Off, pinned and gone.
    let id = app["id"].as_str().expect("an ID");
    let path = format!("/servers/{}/content/{id}", world.server);
    let body = json!({ "enabled": false, "pinned": true });
    let off = assert_status(&patch(&world.fleet, &world.owner, &path, &body).await, 200).json();
    assert_eq!(
        (&off["enabled"], &off["pinned"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(off["path"], "mods/app-1.jar");
    assert!(world.node.file("mods/app-1.jar.disabled").is_some());
    assert!(world.node.file("mods/app-1.jar").is_none());
    let reply = world
        .fleet
        .request(Method::DELETE, &path, Some(&world.owner), None)
        .await;
    assert_status(&reply, 204);
    assert!(world.node.file("mods/app-1.jar.disabled").is_none());
    assert!(world.node.file("mods/library-1.jar").is_some());

    // Members may be kept from installing, but not from looking.
    let body = json!({ "members_may_install": false });
    let admin = &world.fleet.admin;
    assert_status(
        &patch(&world.fleet, admin, "/admin/integrations", &body).await,
        200,
    );
    let request = json!({ "items": [wanted("app")] });
    assert_status(
        &post(&world, "/content/install", request.clone()).await,
        403,
    );
    assert_status(&post(&world, "/content/plan", request).await, 200);
    let app = json!({ "names": ["app-1.jar"] });
    assert_eq!(
        recorded(&world).await,
        [
            entry(
                "content.install",
                json!({ "names": ["app-1.jar", "library-1.jar", "core-1.jar"] })
            ),
            entry("content.disable", app.clone()),
            entry("content.remove", app),
        ]
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_wrong_hash_leaves_nothing(pool: PgPool) {
    let (world, fake) = installing(&pool, None).await;
    fake.world().mods = vec![
        FakeMod {
            requires: &["broken"],
            ..FakeMod::new("app", 1)
        },
        FakeMod {
            wrong_hash: true,
            ..FakeMod::new("broken", 1)
        },
    ];
    let request = json!({ "items": [wanted("app")] });
    let reply = post(&world, "/content/install", request).await;
    assert_problem(&reply, 409, "conflict");
    assert!(
        reply.json()["detail"]
            .as_str()
            .expect("why")
            .contains("hash")
    );
    assert!(world.node.file("mods/app-1.jar").is_none());
    assert!(world.node.file("mods/broken-1.jar").is_none());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_update_is_a_change_that_can_be_rolled_back(pool: PgPool) {
    let (world, fake) = installing(&pool, None).await;
    fake.world().mods = vec![FakeMod::new("app", 1), FakeMod::new("app", 2)];
    let request = json!({ "items": [
        { "source": "modrinth", "project_id": "app", "version_id": "app-1" }
    ]});
    assert_status(&post(&world, "/content/install", request).await, 200);
    let content = read(&world, "/content").await;
    let app = item(&content, "mods/app-1.jar");
    assert_eq!(app["update"]["id"], "app-2", "{content}");
    let path = format!(
        "/servers/{}/content/{}",
        world.server,
        app["id"].as_str().expect("an ID")
    );
    let pin = async |pinned: bool| {
        let body = json!({ "pinned": pinned });
        assert_status(&patch(&world.fleet, &world.owner, &path, &body).await, 200);
    };
    pin(true).await;
    let reply = post(&world, "/content/update", json!({ "ids": null })).await;
    assert_problem(&reply, 409, "conflict");
    pin(false).await;

    let reply = post(&world, "/content/update", json!({ "ids": null })).await;
    let begun = assert_status(&reply, 202).json();
    assert_eq!(begun["kind"], "update");
    assert_eq!(begun["title"], "Update 1 mod");
    let id = uuid(&begun["id"]);
    stopped(&world, id).await;
    assert!(world.node.file("mods/app-1.jar").is_some());
    backed_up(&world, id).await;
    started(&world, id, 2, State::Running).await;
    change(&world, id, "succeeded").await;
    assert!(world.node.file("mods/app-1.jar").is_none());
    assert!(world.node.file("mods/app-2.jar").is_some());
    let content = read(&world, "/content").await;
    assert_eq!(item(&content, "mods/app-2.jar")["update"], Value::Null);

    roll_back_running(&world, id, 2).await;
    started_again(&world, 3).await;
    change(&world, id, "rolled_back").await;
    let names = json!({ "names": ["app-1.jar"] });
    assert_eq!(
        recorded(&world).await,
        [
            entry("content.install", names.clone()),
            entry("content.update", names),
        ]
    );
}

/// Rolls back a change whose server runs, which is stopped first.
async fn roll_back_running(world: &files::World, id: Uuid, stop: usize) {
    let path = format!("/servers/{}/changes/{id}/rollback", world.server);
    assert_status(
        &world.fleet.post(&world.owner, &path, &json!({})).await,
        202,
    );
    commanded(&world.node, "stop", stop).await;
    world.node.report(world.server, State::Offline).await;
    let restore = world.node.backup_request("restore", 1).await;
    let job = restore.id.parse().expect("a job");
    world.node.job(job, world.server, 100, true, "").await;
}

fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().last_modified_time(zip::DateTime::default());
    for (name, data) in entries {
        zip.start_file(*name, options).expect("an entry");
        zip.write_all(data).expect("its content");
    }
    zip.finish().expect("an archive").into_inner()
}

/// A `.mrpack` with these files in its overrides.
fn uploaded_pack(version: &str, overrides: &[(&str, &[u8])]) -> Vec<u8> {
    let index = json!({
        "formatVersion": 1, "game": "minecraft", "versionId": version, "name": "Homemade",
        "files": [],
        "dependencies": { "minecraft": "1.21.1", "fabric-loader": "0.18.4" }
    })
    .to_string();
    let mut entries = vec![("modrinth.index.json", index.as_bytes())];
    entries.extend_from_slice(overrides);
    archive(&entries)
}

/// Takes a pack's change from its stop to its end.
async fn finish_pack(world: &files::World, id: Uuid, nth: usize, was_running: bool) {
    if was_running {
        stopped(world, id).await;
    }
    reinstalled(world, id, nth).await;
    let extract = world
        .node
        .until("the unpacking", |seen| {
            seen.requests
                .iter()
                .filter(|request| operation(request) == "extract")
                .nth(nth - 1)
                .cloned()
        })
        .await;
    let job = extract.id.parse().expect("a job");
    world.node.job(job, world.server, 100, true, "").await;
    came_up(world, id, nth).await;
}

/// The backup and the install of the server's software.
async fn reinstalled(world: &files::World, id: Uuid, nth: usize) {
    change(world, id, "backing_up").await;
    let request = world.node.backup_request("backup", nth).await;
    let backup = request.id.parse().expect("a backup");
    let done = made(b"archive", Vec::new());
    world.node.made(backup, world.server, done).await;
    change(world, id, "installing").await;
    commanded(&world.node, "install", nth + 1).await;
    world.node.report(world.server, State::Installing).await;
    world.fleet.server_state(world.server, "installing").await;
    world.node.report(world.server, State::Offline).await;
}

async fn came_up(world: &files::World, id: Uuid, nth: usize) {
    change(world, id, "starting").await;
    commanded(&world.node, "start", nth + 1).await;
    world.node.report(world.server, State::Starting).await;
    world.node.report(world.server, State::Running).await;
    change(world, id, "succeeded").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_pack_that_leaves_its_folder_is_refused_before_anything_is_touched(pool: PgPool) {
    let (world, _fake) = installing(&pool, None).await;
    world.node.put("mods/mine.jar", *b"mine");
    let pack = uploaded_pack("1", &[("overrides/config/../../evil.txt", b"evil")]);
    world.node.put("bad.mrpack", pack);
    let reply = post(&world, "/modpacks/upload", json!({ "path": "/bad.mrpack" })).await;
    let id = uuid(&assert_status(&reply, 202).json()["id"]);
    let failed = change(&world, id, "failed").await;
    assert_eq!(failed["can_roll_back"], false, "{failed}");
    assert!(world.node.file("mods/mine.jar").is_some());
    let touched = world
        .node
        .requests()
        .iter()
        .any(|r| matches!(operation(r), "remove" | "extract"));
    assert!(!touched);
    assert_eq!(read(&world, "/modpacks/current").await, Value::Null);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_pack_update_removes_its_old_files_and_names_changed_ones(pool: PgPool) {
    let (world, _fake) = installing(&pool, None).await;
    world.node.put("mods/mine.jar", *b"mine");
    world.node.put("world/level.dat", *b"the world");
    let first = uploaded_pack(
        "1",
        &[
            ("overrides/config/a.txt", b"a1"),
            ("overrides/config/old.txt", b"old"),
            ("overrides/mods/packed.jar", b"packed"),
            ("overrides/server.jar", b"not the pack's to write"),
            ("overrides/world/level.dat", b"another world"),
        ],
    );
    world.node.put("one.mrpack", first);
    let reply = post(&world, "/modpacks/upload", json!({ "path": "/one.mrpack" })).await;
    let begun = assert_status(&reply, 202).json();
    assert_eq!(begun["kind"], "modpack");
    let one = uuid(&begun["id"]);
    finish_pack(&world, one, 1, true).await;
    // The first pack takes the place of what was in `mods`.
    assert!(world.node.file("mods/mine.jar").is_none());
    assert!(world.node.file("server.jar").is_none());
    assert!(world.node.file(".kurogane-pack.zip").is_none());
    assert_eq!(
        world.node.file("world/level.dat").expect("kept").data,
        b"the world"
    );

    let current = read(&world, "/modpacks/current").await;
    assert_eq!(current["name"], "Homemade");
    assert_eq!(current["version_name"], "1");
    assert_eq!(current["changed_files"], json!([]), "{current}");
    world.node.put("config/a.txt", *b"changed by hand");
    world.node.put("config/mine.txt", *b"mine");
    world.node.put("mods/added.jar", *b"added later");
    let current = read(&world, "/modpacks/current").await;
    assert_eq!(current["changed_files"], json!(["config/a.txt"]));

    let second = uploaded_pack("2", &[("overrides/config/a.txt", b"a2")]);
    world.node.put("two.mrpack", second);
    let reply = post(&world, "/modpacks/upload", json!({ "path": "/two.mrpack" })).await;
    let two = uuid(&assert_status(&reply, 202).json()["id"]);
    finish_pack(&world, two, 2, true).await;
    assert!(world.node.file("config/old.txt").is_none());
    assert!(world.node.file("mods/packed.jar").is_none());
    for kept in ["config/mine.txt", "mods/added.jar", "world/level.dat"] {
        assert!(world.node.file(kept).is_some(), "{kept}");
    }
    assert_eq!(
        world.node.file("config/a.txt").expect("the config").data,
        b"a2"
    );

    roll_back_running(&world, two, 3).await;
    started_again(&world, 3).await;
    change(&world, two, "rolled_back").await;
    assert_eq!(read(&world, "/modpacks/current").await["version_name"], "1");
    let installed = |name: &str| entry("modpack.install", json!({ "name": name, "version": "" }));
    assert_eq!(
        recorded(&world).await,
        [installed("one.mrpack"), installed("two.mrpack")]
    );
}

/// The entries of installing and removing, oldest first, with their details.
async fn recorded(world: &files::World) -> Vec<(String, Value)> {
    audit_rows(&world.fleet.pool)
        .await
        .into_iter()
        .filter_map(|row| {
            let action = row["action"].as_str()?.to_owned();
            if !action.starts_with("content.") && !action.starts_with("modpack.") {
                return None;
            }
            assert_eq!(row["area"], "settings", "{row}");
            assert_eq!(row["actor_id"], json!(world.owner.id), "{row}");
            assert_eq!(row["target_kind"], "server", "{row}");
            assert_eq!(row["server_id"], json!(world.server), "{row}");
            Some((action, row["details"].clone()))
        })
        .collect()
}

fn entry(action: &str, details: Value) -> (String, Value) {
    (action.to_owned(), details)
}

/// A CurseForge pack of one mod whose author does not allow others to download it.
fn blocked_pack(fake: &FakeSources) -> (Vec<u8>, Vec<u8>) {
    let jar = b"the author's own jar".to_vec();
    let manifest = json!({
        "manifestType": "minecraftModpack", "manifestVersion": 1,
        "name": "Blocky", "version": "2",
        "minecraft": { "version": "1.21.1",
                       "modLoaders": [{ "id": "fabric-0.18.4", "primary": true }] },
        "files": [{ "projectID": 40, "fileID": 401, "required": true }],
        "overrides": "overrides"
    });
    let pack = archive(&[
        ("manifest.json", manifest.to_string().as_bytes()),
        ("overrides/config/a.txt", b"a"),
    ]);
    let project = |id: u64, class: u64, allow: bool| {
        json!({
            "id": id, "gameId": 432, "classId": class, "name": "Made up",
            "links": { "websiteUrl": format!("https://www.curseforge.com/p/{id}") },
            "allowModDistribution": allow
        })
    };
    let file = |id: u64, of: u64, name: &str, data: &[u8]| {
        json!({
            "id": id, "modId": of, "displayName": name, "fileName": name, "releaseType": 1,
            "fileDate": "2026-01-01T00:00:00Z", "fileLength": data.len(),
            "downloadUrl": format!("https://edge.forgecdn.net/files/{name}"),
            "gameVersions": ["1.21.1", "Fabric"],
            "hashes": [{ "value": sha1_of(data), "algo": 1 }]
        })
    };
    let mut world = fake.world();
    world.cf_mods = vec![project(30, 4471, true), project(40, 6, false)];
    world.cf_files = vec![
        file(301, 30, "blocky.zip", &pack),
        file(401, 40, "shy.jar", &jar),
    ];
    world.blobs.insert("blocky.zip".to_owned(), pack.clone());
    (pack, jar)
}

async fn asked_for_blocked(pool: &PgPool) -> (files::World, FakeSources, Uuid, Vec<u8>) {
    let (world, fake) = installing(&pool.clone(), None).await;
    let admin = &world.fleet.admin;
    let body = json!({ "key": KEY, "enabled": true });
    let reply = patch(&world.fleet, admin, "/admin/integrations/curseforge", &body).await;
    assert_status(&reply, 200);
    let (_, jar) = blocked_pack(&fake);
    assert_status(&world.fleet.power(admin, world.server, "stop").await, 202);
    world.node.report(world.server, State::Offline).await;
    world.fleet.server_state(world.server, "offline").await;

    let body = json!({ "source": "curseforge", "project_id": "30", "version_id": "301" });
    let reply = post(&world, "/modpacks", body).await;
    let id = uuid(&assert_status(&reply, 202).json()["id"]);
    let waiting = change(&world, id, "waiting_for_files").await;
    assert_eq!(waiting["title"], "Blocky 2");
    assert_eq!(
        waiting["blocked"],
        json!([{ "name": "shy.jar", "received": false,
                 "page_url": waiting["blocked"][0]["page_url"] }])
    );
    // Nothing was touched, and nobody else may while it waits.
    assert!(
        world
            .node
            .requests()
            .iter()
            .all(|r| { !matches!(operation(r), "remove" | "extract" | "rename") })
    );
    let upload = world.upload("/config/b.txt").body("b");
    assert_status(&world.fleet.panel.send(upload).await, 409);
    (world, fake, id, jar)
}

async fn bring(world: &files::World, id: Uuid, name: &str, data: &[u8]) -> Reply {
    let path = format!(
        "/api/v1/servers/{}/changes/{id}/files?name={name}",
        world.server
    );
    let call = Call::new(Method::PUT, &path)
        .origin(ORIGIN)
        .header("content-type", "application/octet-stream")
        .session(&world.owner.token)
        .body(data.to_vec());
    world.fleet.panel.send(call).await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_blocked_file_is_taken_once_at_a_time_and_leaves_nothing_behind(pool: PgPool) {
    let (world, _fake, id, jar) = asked_for_blocked(&pool).await;
    let folder = fleet_config(&world.fleet.data)
        .data_dir
        .join(format!("changes/{id}/blocked"));
    let files = || std::fs::read_dir(&folder).expect("the folder").count();
    let path = format!(
        "/api/v1/servers/{}/changes/{id}/files?name=shy.jar",
        world.server
    );
    // One that never ends.
    let started = Ok::<_, std::io::Error>(jar[..4].to_vec());
    let body = futures_util::stream::iter([started]).chain(futures_util::stream::pending());
    let call = Call::new(Method::PUT, &path)
        .origin(ORIGIN)
        .header("content-type", "application/octet-stream")
        .session(&world.owner.token)
        .stream(Body::from_stream(body));
    let meanwhile = async {
        while files() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_problem(&bring(&world, id, "shy.jar", &jar).await, 409, "conflict");
        assert_eq!(files(), 1);
    };
    tokio::select! {
        reply = world.fleet.panel.send(call) => panic!("it ended: {reply:?}"),
        () = meanwhile => {}
    }
    // The connection is gone.
    assert_eq!(files(), 0);
    assert_status(&bring(&world, id, "shy.jar", &jar).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_change_that_someone_else_ended_leaves_no_folder(pool: PgPool) {
    let (world, _fake) = installing(&pool, None).await;
    let pack = uploaded_pack("1", &[("overrides/config/a.txt", b"a")]);
    world.node.put("one.mrpack", pack);
    let reply = post(&world, "/modpacks/upload", json!({ "path": "/one.mrpack" })).await;
    let id = uuid(&assert_status(&reply, 202).json()["id"]);
    change(&world, id, "stopping").await;
    let folder = fleet_config(&world.fleet.data)
        .data_dir
        .join(format!("changes/{id}"));
    assert!(folder.is_dir());
    // Past the panel's own way of ending it, which removes the folder itself.
    sqlx::query("UPDATE server_changes SET status = 'failed', finished_at = now() WHERE id = $1")
        .bind(id)
        .execute(&world.fleet.pool)
        .await
        .expect("ended");
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while folder.exists() {
        assert!(
            std::time::Instant::now() < until,
            "the folder is still there"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_start_removes_the_folders_of_no_open_change(pool: PgPool) {
    let (mut world, fake, id, _jar) = asked_for_blocked(&pool).await;
    let folder = fleet_config(&world.fleet.data).data_dir.join("changes");
    let stale = folder.join(Uuid::now_v7().to_string());
    std::fs::create_dir_all(stale.join("blocked")).expect("a folder");
    std::fs::write(stale.join("pack.zip"), b"old").expect("a file");
    restart(&mut world, &fake).await;
    assert!(!stale.exists());
    assert!(folder.join(id.to_string()).is_dir());
}

/// Ends the panel's process as far as the database can tell, and starts a new one.
async fn restart(world: &mut files::World, fake: &FakeSources) {
    world.port = free_port();
    let mut config = fleet_config(&world.fleet.data);
    config.node_listen = format!("127.0.0.1:{}", world.port)
        .parse()
        .expect("address");
    let state = AppState::new(world.fleet.pool.clone(), config);
    world.fleet.state = state.with_sources_on_localhost(fake.port);
    seed(world);
    start_services(&world.fleet.state).await;
    world.fleet.panel = Panel::from_state(world.fleet.state.clone());
    world.node.target = world.node.target.clone().at(world.port);
    world.node = world.node.reconnect(hello()).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_blocked_file_is_waited_for_also_across_a_restart(pool: PgPool) {
    let (mut world, fake, id, jar) = asked_for_blocked(&pool).await;
    assert_problem(
        &bring(&world, id, "shy.jar", b"not that jar at all!").await,
        422,
        "validation_failed",
    );
    assert_problem(
        &bring(&world, id, "other.jar", &jar).await,
        422,
        "validation_failed",
    );
    restart(&mut world, &fake).await;
    assert_status(
        &world
            .fleet
            .panel
            .send(world.upload("/config/b.txt").body("b"))
            .await,
        409,
    );
    let reply = bring(&world, id, "shy.jar", &jar).await;
    assert_eq!(assert_status(&reply, 200).json()["status"], "preparing");
    finish_pack(&world, id, 1, false).await;
    assert_eq!(world.node.file("mods/shy.jar").expect("the mod").data, jar);
    assert_eq!(
        world.node.file("config/a.txt").expect("the config").data,
        b"a"
    );
    // What was received goes with the change.
    let spool = world.fleet.data.path().join("changes").join(id.to_string());
    assert!(!spool.exists());
    assert_problem(&bring(&world, id, "shy.jar", &jar).await, 409, "conflict");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_blocked_file_that_never_comes_is_given_up_after_a_week(pool: PgPool) {
    let (mut world, fake, id, _) = asked_for_blocked(&pool).await;
    sqlx::query("UPDATE server_changes SET created_at = now() - interval '8 days' WHERE id = $1")
        .bind(id)
        .execute(&world.fleet.pool)
        .await
        .expect("an older change");
    restart(&mut world, &fake).await;
    let failed = change(&world, id, "failed").await;
    assert!(failed["error"].as_str().expect("why").contains("7 days"));
    let spool = world.fleet.data.path().join("changes").join(id.to_string());
    assert!(!spool.exists());
    assert_status(
        &world
            .fleet
            .panel
            .send(world.upload("/b.txt").body("b"))
            .await,
        204,
    );
}

async fn stored_blocked(world: &files::World, id: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT blocked::text FROM server_changes WHERE id = $1")
        .bind(id)
        .fetch_one(&world.fleet.pool)
        .await
        .expect("the change")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nothing_that_curseforge_says_is_stored_for_a_waiting_change(pool: PgPool) {
    let (mut world, fake, id, jar) = asked_for_blocked(&pool).await;
    let stored = stored_blocked(&world, id).await.expect("what it waits for");
    assert_eq!(
        serde_json::from_str::<Value>(&stored).expect("JSON"),
        json!([{ "project": 40, "file": 401, "received": false }])
    );
    let shown = read(&world, "/changes").await;
    assert_eq!(
        shown[0]["blocked"][0]["page_url"],
        "https://www.curseforge.com/p/40/files/401"
    );
    // A restart forgets the names, and CurseForge is away.
    restart(&mut world, &fake).await;
    fake.world().down.insert("curseforge");
    let shown = read(&world, "/changes").await;
    assert_eq!(
        shown[0]["blocked"],
        json!([{ "name": "CurseForge file 401", "received": false,
                 "page_url": "https://www.curseforge.com/projects/40" }])
    );
    fake.world().down.clear();
    let shown = read(&world, "/changes").await;
    assert_eq!(shown[0]["blocked"][0]["name"], "shy.jar");
    assert_status(&bring(&world, id, "shy.jar", &jar).await, 200);
    finish_pack(&world, id, 1, false).await;
    assert_eq!(stored_blocked(&world, id).await, None);
}

/// An entry of an FTB file list.
fn ftb_entry(name: &str, url: &str, data: &[u8], curseforge: Option<(u64, u64)>) -> Value {
    let mut entry = json!({
        "path": "./mods", "name": name, "url": url, "sha1": sha1_of(data), "size": data.len()
    });
    if let Some((project, file)) = curseforge {
        entry["curseforge"] = json!({ "project": project.to_string(), "file": file.to_string() });
    }
    entry
}

async fn switch_off(world: &files::World) {
    let admin = &world.fleet.admin;
    assert_status(&world.fleet.power(admin, world.server, "stop").await, 202);
    world.node.report(world.server, State::Offline).await;
    world.fleet.server_state(world.server, "offline").await;
}

/// The change that installing the fake FTB pack opens.
async fn ask_ftb(world: &files::World) -> Uuid {
    let body = json!({ "source": "ftb", "project_id": "7", "version_id": "71" });
    let reply = post(world, "/modpacks", body).await;
    uuid(&assert_status(&reply, 202).json()["id"])
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_ftb_file_on_curseforges_host_is_taken_as_curseforge_says(pool: PgPool) {
    let (world, fake) = installing(&pool, None).await;
    let (_, jar) = blocked_pack(&fake);
    let url = "https://edge.forgecdn.net/files/shy.jar";
    let why = |failed: Value| failed["error"].as_str().expect("why").to_owned();
    switch_off(&world).await;

    // CurseForge is off.
    fake.world().ftb_files = vec![ftb_entry("shy.jar", url, &jar, Some((40, 401)))];
    let id = ask_ftb(&world).await;
    let failed = why(change(&world, id, "failed").await);
    assert!(failed.contains("turn CurseForge on"), "{failed}");

    let body = json!({ "key": KEY, "enabled": true });
    let admin = &world.fleet.admin;
    let path = "/admin/integrations/curseforge";
    assert_status(&patch(&world.fleet, admin, path, &body).await, 200);
    // The list does not say which file it is.
    fake.world().ftb_files = vec![ftb_entry("shy.jar", url, &jar, None)];
    let id = ask_ftb(&world).await;
    let failed = why(change(&world, id, "failed").await);
    assert!(failed.contains("does not say"), "{failed}");
    // It names a file that is not this one.
    fake.world().ftb_files = vec![ftb_entry("shy.jar", url, b"another", Some((40, 401)))];
    let id = ask_ftb(&world).await;
    let failed = why(change(&world, id, "failed").await);
    assert!(failed.contains("does not have"), "{failed}");

    // Its author does not let others download it, so a person brings it.
    fake.world().ftb_files = vec![ftb_entry("shy.jar", url, &jar, Some((40, 401)))];
    let id = ask_ftb(&world).await;
    let waiting = change(&world, id, "waiting_for_files").await;
    assert_eq!(waiting["blocked"][0]["name"], "shy.jar");
    let fetched = fake
        .world()
        .requests
        .iter()
        .any(|(path, _)| path.starts_with("cdn "));
    assert!(!fetched);
    assert_status(&bring(&world, id, "shy.jar", &jar).await, 200);
    // Such a pack has nothing to unpack.
    reinstalled(&world, id, 1).await;
    came_up(&world, id, 1).await;
    assert_eq!(world.node.file("mods/shy.jar").expect("the mod").data, jar);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_pack_file_is_not_followed_to_curseforges_host(pool: PgPool) {
    let (world, fake) = installing(&pool, None).await;
    let jar = b"a jar".to_vec();
    let index = json!({
        "formatVersion": 1, "game": "minecraft", "versionId": "1", "name": "Sent on",
        "files": [{
            "path": "mods/a.jar", "fileSize": jar.len(), "env": { "server": "required" },
            "hashes": { "sha1": sha1_of(&jar), "sha512": hex(&Sha512::digest(&jar)) },
            "downloads": ["https://github.com/a/b/releases/download/1/sent-on.jar"]
        }],
        "dependencies": { "minecraft": "1.21.1", "fabric-loader": "0.18.4" }
    })
    .to_string();
    {
        let mut fake = fake.world();
        fake.blobs.insert("a.jar".to_owned(), jar);
        fake.redirects.insert(
            "sent-on.jar".to_owned(),
            "https://edge.forgecdn.net/files/a.jar".to_owned(),
        );
    }
    let pack = archive(&[("modrinth.index.json", index.as_bytes())]);
    world.node.put("sent.mrpack", pack);
    switch_off(&world).await;
    let body = json!({ "path": "/sent.mrpack" });
    let reply = post(&world, "/modpacks/upload", body).await;
    let id = uuid(&assert_status(&reply, 202).json()["id"]);
    reinstalled(&world, id, 1).await;
    let failed = change(&world, id, "failed").await;
    let why = failed["error"].as_str().expect("why");
    assert!(why.contains("may not be downloaded from there"), "{why}");
    assert!(world.node.file("mods/a.jar").is_none());
    let requests = &fake.world().requests;
    assert!(
        requests
            .iter()
            .any(|(path, _)| path.ends_with("sent-on.jar"))
    );
    assert!(
        requests
            .iter()
            .all(|(path, _)| !path.starts_with("cdn edge."))
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn palworld_takes_paks_and_lua_mods(pool: PgPool) {
    let mut template = templates::tiny();
    template["capabilities"] = json!(["palworld"]);
    let (world, fake) = installing(&pool, Some(template)).await;
    let admin = &world.fleet.admin;
    let body = json!({ "key": KEY, "enabled": true });
    let reply = patch(&world.fleet, admin, "/admin/integrations/curseforge", &body).await;
    assert_status(&reply, 200);
    let lua = archive(&[("Fly/Scripts/main.lua", b"-- fly")]);
    let pak = b"a pak".to_vec();
    {
        let mut fake = fake.world();
        for (id, name, data) in [(50, "fly.zip", &lua), (60, "Big.pak", &pak)] {
            fake.cf_mods.push(json!({
                "id": id, "gameId": 85196, "name": name, "links": {}
            }));
            fake.cf_files.push(json!({
                "id": id + 1, "modId": id, "displayName": "1", "fileName": name,
                "releaseType": 1, "fileLength": data.len(),
                "downloadUrl": format!("https://edge.forgecdn.net/files/{name}"),
                "hashes": [{ "value": sha1_of(data), "algo": 1 }]
            }));
            fake.blobs.insert(name.to_owned(), data.clone());
        }
    }
    let wanted = |id: u64| {
        json!({ "items": [{ "source": "curseforge", "project_id": id.to_string(),
                            "version_id": (id + 1).to_string() }] })
    };
    let reply = post(&world, "/content/install", wanted(50)).await;
    assert_problem(&reply, 422, "validation_failed");
    assert!(reply.json().to_string().contains("UE4SS"));

    const MODS: &str = "Pal/Binaries/Win64/ue4ss/Mods";
    let list = format!("{MODS}/mods.txt");
    world.node.put(&list, *b"; kept\r\nKeybinds : 1\r\n");
    world
        .node
        .put(&format!("{MODS}/shared/x.lua"), *b"-- UE4SS's own");
    assert_status(&post(&world, "/content/install", wanted(50)).await, 200);
    assert_status(&post(&world, "/content/install", wanted(60)).await, 200);
    let text = |world: &files::World| {
        String::from_utf8(world.node.file(&list).expect("mods.txt").data).expect("text")
    };
    assert_eq!(text(&world), "Fly : 1\r\n; kept\r\nKeybinds : 1\r\n");
    assert!(
        world
            .node
            .file(&format!("{MODS}/Fly/Scripts/main.lua"))
            .is_some()
    );
    assert!(world.node.file("Pal/Content/Paks/~mods/Big.pak").is_some());

    let content = read(&world, "/content").await;
    assert_eq!(content["kind"], "palworld");
    assert_eq!(
        content["items"].as_array().expect("items").len(),
        2,
        "{content}"
    );
    let url = |item: &Value| {
        format!(
            "/servers/{}/content/{}",
            world.server,
            item["id"].as_str().expect("an ID")
        )
    };
    let fly = url(item(&content, &format!("{MODS}/Fly")));
    let off = json!({ "enabled": false });
    assert_status(&patch(&world.fleet, &world.owner, &fly, &off).await, 200);
    assert!(text(&world).starts_with("Fly : 0\r\n"));
    let big = url(item(&content, "Pal/Content/Paks/~mods/Big.pak"));
    assert_status(&patch(&world.fleet, &world.owner, &big, &off).await, 200);
    assert!(
        world
            .node
            .file("Pal/Content/Paks/~mods/Big.pak.disabled")
            .is_some()
    );
    let on = json!({ "enabled": true });
    assert_status(&patch(&world.fleet, &world.owner, &big, &on).await, 200);
    let names = json!({ "names": ["Big.pak"] });
    assert!(
        recorded(&world)
            .await
            .contains(&entry("content.enable", names))
    );
    for path in [&fly, &big] {
        let reply = world
            .fleet
            .request(Method::DELETE, path, Some(&world.owner), None)
            .await;
        assert_status(&reply, 204);
    }
    assert_eq!(text(&world), "; kept\r\nKeybinds : 1\r\n");
    assert!(world.node.file(&format!("{MODS}/shared/x.lua")).is_some());
    assert_eq!(read(&world, "/content").await["items"], json!([]));
}
