//! uMod's plugins for the game Rust, from `docs/api/rust.md`, against a fake of uMod on
//! localhost. Nothing here asks the real one.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard},
};

use axum::{
    Router,
    extract::State as Shared,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use kurogane_db::PgPool;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

use crate::{
    changes::{backed_up, change},
    filenode::{self as files, FileNode},
    fleet::*,
    gateway::listening,
    people::*,
    support::*,
    templates,
};

#[derive(Default)]
struct World {
    /// What uMod has, by name: title, version, and the file.
    plugins: BTreeMap<&'static str, (&'static str, &'static str, Vec<u8>)>,
    /// Answers every search with this in place of what there is.
    answer: Option<(StatusCode, String)>,
    /// Sends every request on to this address.
    moved: Option<String>,
    /// The checksum published in place of the right one. An empty one is none.
    checksum: Option<&'static str>,
    /// What the download serves in place of the file that was described.
    served: Option<Vec<u8>>,
    requests: Vec<String>,
}

#[derive(Clone)]
struct FakeUmod(Arc<Mutex<World>>);

impl FakeUmod {
    async fn start(fleet: &mut Fleet) -> Self {
        let fake = Self(Arc::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let router = Router::new().fallback(serve).with_state(fake.clone());
        tokio::spawn(async move { axum::serve(listener, router).await });
        let state = fleet.state.clone().with_sources_on_localhost(port);
        fleet.state = state.clone();
        fleet.panel = Panel::from_state(state);
        fake
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.0.lock().expect("world")
    }

    fn publish(&self, name: &'static str, title: &'static str, version: &'static str) {
        let data = plugin(title, version, "");
        self.world().plugins.insert(name, (title, version, data));
    }
}

fn plugin(title: &str, version: &str, more: &str) -> Vec<u8> {
    format!("[Info(\"{title}\", \"ann\", \"{version}\")]\nclass P {{}}\n{more}").into_bytes()
}

fn sha1_of(data: &[u8]) -> String {
    Sha1::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

async fn serve(Shared(fake): Shared<FakeUmod>, uri: Uri) -> Response {
    let mut world = fake.world();
    world.requests.push(uri.to_string());
    if let Some(to) = &world.moved {
        return (StatusCode::FOUND, [("location", to.clone())]).into_response();
    }
    if uri.path() == "/umod/plugins/search.json" {
        if let Some((status, body)) = &world.answer {
            return (*status, [("retry-after", "30")], body.clone()).into_response();
        }
        let text = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
            .find(|(key, _)| key == "query")
            .map(|(_, text)| text.to_lowercase())
            .unwrap_or_default();
        let data: Vec<Value> = world
            .plugins
            .iter()
            .filter(|(name, (title, ..))| {
                name.to_lowercase().contains(&text) || title.to_lowercase().contains(&text)
            })
            .map(|(name, (title, version, data))| {
                let checksum = world.checksum.map_or_else(|| sha1_of(data), str::to_owned);
                json!({
                    "name": name, "title": title, "author": "ann", "downloads": 7,
                    "description": "Made up",
                    "url": format!("https://umod.org/plugins/{name}"),
                    "download_url": "https://elsewhere.example/never.cs",
                    "latest_release_version": version,
                    "latest_release_version_checksum": checksum,
                })
            })
            .collect();
        return axum::Json(json!({ "data": data, "current_page": 1, "last_page": 1 }))
            .into_response();
    }
    let name = uri
        .path()
        .strip_prefix("/cdn/umod.org/plugins/")
        .and_then(|file| file.strip_suffix(".cs"));
    match name.and_then(|name| world.plugins.get(name)) {
        Some((.., data)) => world
            .served
            .clone()
            .unwrap_or_else(|| data.clone())
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// A running server of the game Rust, its owner and the fake, with uMod turned on.
async fn rust(pool: &PgPool) -> (files::World, FakeUmod) {
    let (mut fleet, port) = listening(pool).await;
    let fake = FakeUmod::start(&mut fleet).await;
    let node = FileNode::join(&fleet, port, "london-01").await;
    node.script(|script| script.tree = true);
    fleet.allocate(node.id, "25640-25649").await;
    let mut template = templates::tiny();
    template["capabilities"] = json!(["rust"]);
    let mut body = fleet.server_body(node.id, "island").await;
    body["template_id"] = templates::add(&fleet, &template).await["template"]["id"].clone();
    body["variables"] = json!({});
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
    let body = json!({ "enabled": true });
    let admin = &world.fleet.admin;
    let reply = patch(&world.fleet, admin, "/admin/integrations/umod", &body).await;
    assert_status(&reply, 200);
    (world, fake)
}

async fn post(world: &files::World, rest: &str, body: Value) -> Reply {
    let path = format!("/servers/{}{rest}", world.server);
    world.fleet.post(&world.owner, &path, &body).await
}

async fn get(world: &files::World, rest: &str) -> Reply {
    let path = format!("/servers/{}{rest}", world.server);
    world.fleet.get(&world.owner, &path).await
}

async fn read(world: &files::World, rest: &str) -> Value {
    assert_status(&get(world, rest).await, 200).json()
}

fn wanted(name: &str) -> Value {
    json!({ "items": [{ "source": "umod", "project_id": name }] })
}

fn only(content: &Value) -> &Value {
    let items = content["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{content}");
    &items[0]
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_plugin_goes_where_the_framework_of_the_server_looks(pool: PgPool) {
    let (world, fake) = rust(&pool).await;
    fake.publish("Vanish", "Vanish", "1.0.0");
    fake.publish("Kits", "Kits", "2.0.0");

    let reply = post(&world, "/content/install", wanted("Vanish")).await;
    assert_problem(&reply, 422, "validation_failed");
    assert!(reply.json().to_string().contains("Oxide or Carbon"));

    world.node.put("oxide/oxide.config.json", *b"{}");
    let reply = post(&world, "/content/install", wanted("Vanish")).await;
    let added = assert_status(&reply, 200).json();
    assert_eq!(added[0]["path"], "oxide/plugins/Vanish.cs", "{added}");
    let content = read(&world, "/content").await;
    assert_eq!(content["kind"], "plugins");
    let item = only(&content);
    assert_eq!(item["source"], "umod");
    assert_eq!(item["project_id"], "Vanish");
    assert_eq!(item["version"], "1.0.0");
    assert_eq!(item["needs_restart"], false);
    assert_eq!(item["edited"], false);
    assert_eq!(item["update"], Value::Null);
    assert_eq!(content["problems"], json!([]));

    // With Carbon beside Oxide, Carbon is the one that loads.
    world.node.put("carbon/config.json", *b"{}");
    let reply = post(&world, "/content/install", wanted("Kits")).await;
    let added = assert_status(&reply, 200).json();
    assert_eq!(added[0]["path"], "carbon/plugins/Kits.cs", "{added}");
    assert!(world.node.file("oxide/plugins/Kits.cs").is_none());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_download_is_held_to_the_published_checksum(pool: PgPool) {
    let (world, fake) = rust(&pool).await;
    fake.publish("Vanish", "Vanish", "1.0.0");
    world.node.put("oxide/oxide.config.json", *b"{}");

    fake.world().served = Some(b"something else".to_vec());
    let reply = post(&world, "/content/install", wanted("Vanish")).await;
    assert_problem(&reply, 409, "conflict");
    let why = reply.json()["detail"].as_str().expect("why").to_owned();
    assert!(why.contains("hash") && why.contains("try again"), "{why}");
    assert!(world.node.file("oxide/plugins/Vanish.cs").is_none());

    // A download that is sent elsewhere is not followed. The search is kept from before, so
    // only the download meets the redirect.
    read(&world, "/content/search?q=Vanish").await;
    fake.world().moved = Some("https://evil.example/Vanish.cs".to_owned());
    fake.world().requests.clear();
    let reply = post(&world, "/content/install", wanted("Vanish")).await;
    assert!(!reply.status.is_success(), "{reply:?}");
    assert_eq!(
        fake.world().requests,
        ["/cdn/umod.org/plugins/Vanish.cs"],
        "only the download was asked, once"
    );
    assert!(world.node.file("oxide/plugins/Vanish.cs").is_none());

    fake.world().moved = None;
    // A download that is not as described has the panel forget what it was told, so that the
    // next thing uMod says is heard.
    let reply = post(&world, "/content/install", wanted("Vanish")).await;
    assert_problem(&reply, 409, "conflict");
    fake.world().served = None;
    fake.world().checksum = Some("");
    let reply = post(&world, "/content/install", wanted("Vanish")).await;
    assert_problem(&reply, 422, "validation_failed");
    assert!(reply.json().to_string().contains("checksum"));
    assert!(world.node.file("oxide/plugins/Vanish.cs").is_none());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_update_leaves_the_server_running_and_a_hand_edit_alone(pool: PgPool) {
    let (world, fake) = rust(&pool).await;
    world.node.put("carbon/config.json", *b"{}");
    // One that was put there by hand, in an old version.
    let path = "carbon/plugins/AdminDecayHammer.cs";
    fake.publish("AdminDecayHammer", "Admin Decay Hammer", "2.0.0");
    let old = plugin("Admin Decay Hammer", "1.0.0", "// mine\n");
    world.node.put(path, old.clone());

    let content = read(&world, "/content").await;
    let item = only(&content);
    assert_eq!(item["source"], "umod", "{content}");
    assert_eq!(item["version"], "1.0.0");
    assert_eq!(item["update"]["name"], "2.0.0");
    assert_eq!(item["edited"], true);

    let reply = post(&world, "/content/update", json!({ "ids": null })).await;
    assert_problem(&reply, 409, "conflict");
    let plan = post(&world, "/content/plan", wanted("AdminDecayHammer")).await;
    let plan = assert_status(&plan, 200).json();
    assert_eq!(plan["items"][0]["edited"], true, "{plan}");
    assert_eq!(plan["items"][0]["replaces"], path);
    assert_eq!(world.node.file(path).expect("kept").data, old);

    let commands = world
        .node
        .until("the commands", |seen| Some(seen.commands.len()))
        .await;
    let reply = post(&world, "/content/update", json!({ "ids": [item["id"]] })).await;
    let begun = assert_status(&reply, 202).json();
    assert_eq!(begun["title"], "Update 1 plugin");
    let id = uuid(&begun["id"]);
    backed_up(&world, id).await;
    change(&world, id, "succeeded").await;
    let after = world
        .node
        .until("the commands", |seen| Some(seen.commands.len()))
        .await;
    assert_eq!(after, commands, "the server was stopped or started");
    world.fleet.server_state(world.server, "running").await;

    let content = read(&world, "/content").await;
    let item = only(&content);
    assert_eq!(item["version"], "2.0.0", "{content}");
    assert_eq!(item["edited"], false);
    assert_eq!(item["update"], Value::Null);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_failed_search_is_a_problem_and_is_asked_again(pool: PgPool) {
    let (world, fake) = rust(&pool).await;
    fake.publish("Vanish", "Vanish", "1.0.0");
    let search = "/content/search?q=van";

    let huge = format!("{{\"data\":[],\"x\":\"{}\"}}", "a".repeat(2 * 1024 * 1024));
    let odd = json!({ "data": [
        { "name": "../../server", "title": "Up" }, { "name": 4 }, "text"
    ], "current_page": 1, "last_page": 1 });
    for (status, body) in [
        (StatusCode::BAD_GATEWAY, String::new()),
        (StatusCode::OK, "<html>".to_owned()),
        (StatusCode::OK, "{\"data\":5}".to_owned()),
        (StatusCode::OK, huge),
        (StatusCode::OK, odd.to_string()),
    ] {
        fake.world().answer = Some((status, body));
        let found = read(&world, search).await;
        assert_eq!(found["items"], json!([]));
        assert_eq!(found["problems"][0]["source"], "umod", "{found}");
    }
    fake.world().answer = None;
    fake.world().moved = Some("https://evil.example/search.json".to_owned());
    let found = read(&world, search).await;
    assert_eq!(found["problems"][0]["source"], "umod", "{found}");
    fake.world().moved = None;

    let found = read(&world, search).await;
    assert_eq!(found["problems"], json!([]), "{found}");
    assert_eq!(found["items"][0]["project_id"], "Vanish");
    // A good answer is kept.
    let asked = fake.world().requests.len();
    read(&world, search).await;
    assert_eq!(fake.world().requests.len(), asked);

    // Asked to wait, the panel does, whatever is searched for.
    fake.world().answer = Some((StatusCode::TOO_MANY_REQUESTS, String::new()));
    let reply = get(&world, "/content/search?q=kits").await;
    assert_problem(&reply, 429, "rate_limited");
    fake.world().answer = None;
    let asked = fake.world().requests.len();
    let reply = get(&world, "/content/search?q=other").await;
    assert_problem(&reply, 429, "rate_limited");
    assert_eq!(fake.world().requests.len(), asked);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_panel_asks_at_most_twenty_times_a_minute_and_nothing_when_off(pool: PgPool) {
    let (world, fake) = rust(&pool).await;
    for n in 0..20 {
        read(&world, &format!("/content/search?q=a{n}")).await;
    }
    let reply = get(&world, "/content/search?q=one-more").await;
    assert_problem(&reply, 429, "rate_limited");
    assert_eq!(fake.world().requests.len(), 20);

    let admin = &world.fleet.admin;
    let body = json!({ "enabled": false });
    let reply = patch(&world.fleet, admin, "/admin/integrations/umod", &body).await;
    assert_status(&reply, 200);
    let reply = get(&world, "/content/search?q=a1").await;
    assert_problem(&reply, 409, "conflict");
    assert_eq!(fake.world().requests.len(), 20);
}
