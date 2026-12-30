//! The mod sources, from `docs/api/content.md`, against fakes of all four on one port of
//! localhost. Every answer is made up, in the shape the sources give.

use std::{
    collections::BTreeSet,
    io::Write as _,
    sync::{Arc, Mutex, MutexGuard},
};

use axum::{
    Router,
    extract::State as Shared,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use kurogane_db::PgPool;
use serde_json::{Value, json};
use sha2::{Digest, Sha512};
use uuid::Uuid;

use crate::{fleet::*, people::*, support::*, templates};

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
    let answer = match *source {
        "modrinth" if path == ["files", "made-up.mrpack"] => return mrpack().into_response(),
        "modrinth" if path == ["files", "icon.png"] => return PNG.into_response(),
        "modrinth" => modrinth(&world, port, path),
        "curseforge" => {
            if let Some(to) = &world.moved {
                return (StatusCode::FOUND, [("location", to.clone())]).into_response();
            }
            if key != KEY || world.revoked {
                return StatusCode::FORBIDDEN.into_response();
            }
            curseforge(path)
        }
        "hangar" if path == ["projects"] => Some(json!({
            "pagination": { "count": 1 },
            "result": [{
                "id": 7, "name": "Chatter", "description": "From Hangar",
                "namespace": { "owner": "ann", "slug": "Chatter" },
                "stats": { "downloads": 3 }
            }]
        })),
        "ftb" => Some(json!({ "packs": [] })),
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
