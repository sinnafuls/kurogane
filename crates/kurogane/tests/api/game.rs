//! Players, worlds, config forms, crash reports, log sharing and the server icon, as
//! `docs/api/game-tools.md` describes them.

use std::sync::{Arc, Mutex};

use axum::{Json, Router, http::Method, routing::post};
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{command::Action, file_request::Operation, open_transfer::Direction};
use serde_json::{Value, json};

use crate::{filenode::*, support::*};

const STEVE: &str = "5627dd98-e6be-3c21-b8a8-e92344183641";
const LEVEL: &[u8] = include_bytes!("../../src/game/testdata/java1211/level.dat");
const PLAYER: &[u8] = include_bytes!("../../src/game/testdata/java1211/player.dat");
const STATS: &[u8] = include_bytes!("../../src/game/testdata/java1211/stats.json");

async fn world(pool: &PgPool) -> World {
    let world = World::new(pool).await;
    world.node.script(|script| script.tree = true);
    world
}

async fn stop(world: &World) {
    let reply = world.fleet.power(&world.owner, world.server, "stop").await;
    assert_eq!(reply.status, 202, "{reply:?}");
    world.node.report(world.server, State::Offline).await;
    world.fleet.server_state(world.server, "offline").await;
}

async fn send(world: &World, method: Method, rest: &str, body: Option<&Value>) -> Reply {
    let mut call = Call::new(method, &world.at(rest))
        .origin(ORIGIN)
        .session(&world.owner.token);
    if let Some(body) = body {
        call = call.json(body);
    }
    world.fleet.panel.send(call).await
}

async fn get(world: &World, rest: &str) -> Value {
    let reply = send(world, Method::GET, rest, None).await;
    assert_eq!(reply.status, 200, "GET {rest}: {reply:?}");
    reply.json()
}

async fn action(world: &World, body: Value) -> Reply {
    send(world, Method::POST, "/players/actions", Some(&body)).await
}

fn text(world: &World, path: &str) -> String {
    let file = world.node.file(path).unwrap_or_else(|| panic!("no {path}"));
    String::from_utf8(file.data).expect("text")
}

fn inputs(world: &World) -> Vec<String> {
    let seen = world.node.seen.lock().expect("seen");
    seen.commands
        .iter()
        .filter_map(|command| match &command.action {
            Some(Action::Input(text)) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn removals(world: &World) -> Vec<(Vec<String>, bool)> {
    world
        .node
        .requests()
        .into_iter()
        .filter_map(|request| match request.operation {
            Some(Operation::Remove(remove)) => Some((remove.paths, remove.trash)),
            _ => None,
        })
        .collect()
}

#[sqlx::test(migrations = "../../migrations")]
async fn players_of_a_server_that_runs_and_one_that_is_off(pool: PgPool) {
    let world = world(&pool).await;
    let node = &world.node;
    node.put(
        "server.properties",
        "max-players=12\r\nwhite-list=false\r\n",
    );
    let cache = format!(r#"[{{"name":"Steve","uuid":"{STEVE}","expiresOn":"x"}}]"#);
    node.put("usercache.json", cache);
    node.put(&format!("world/playerdata/{STEVE}.dat"), PLAYER);
    node.put(&format!("world/stats/{STEVE}.json"), STATS);
    node.put(
        "logs/latest.log",
        "[10:00:00] [Server thread/INFO]: Starting minecraft server version 1.21.1\n\
         [10:00:01] [Server thread/INFO]: Steve[/10.0.0.1:5] logged in with entity id 1 at (0)\n\
         [10:00:02] [Server thread/INFO]: <Steve> Steve lost connection: no\n",
    );

    let players = get(&world, "/players").await;
    assert_eq!(players["online"], 1);
    assert_eq!(players["max"], 12);
    assert_eq!(players["whitelist_enabled"], false);
    let steve = &players["items"][0];
    assert_eq!(steve["name"], "Steve");
    assert_eq!(steve["online"], true);
    assert_eq!(steve["playtime_seconds"], 11);
    assert_eq!(steve["dimension"], "minecraft:the_nether");
    let one = get(&world, &format!("/players/{STEVE}")).await;
    assert_eq!(one["inventory"][0]["item"], "minecraft:diamond_sword");
    let nobody = format!("/players/{}", uuid::Uuid::now_v7());
    let reply = send(&world, Method::GET, &nobody, None).await;
    assert_problem(&reply, 404, "not_found");

    let kick = json!({"action": "kick", "player": "Steve", "reason": "be nice"});
    assert_eq!(action(&world, kick).await.status, 204);
    let jump = json!({"action": "teleport", "player": "Steve", "to": {"x": 1, "y": 64, "z": -2}});
    assert_eq!(action(&world, jump).await.status, 204);
    let switch = json!({"enabled": true});
    let reply = send(&world, Method::PATCH, "/players/whitelist", Some(&switch)).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    assert_eq!(
        inputs(&world),
        [
            "kick Steve be nice",
            "tp Steve 1.000 64.000 -2.000",
            "whitelist on"
        ]
    );
    for (body, field) in [
        (json!({"action": "op", "player": "@a"}), "player"),
        (
            json!({"action": "kick", "player": "Steve", "reason": "a\nop Eve"}),
            "reason",
        ),
        (
            json!({"action": "teleport", "player": "Steve", "to": "Eve x"}),
            "to",
        ),
        (json!({"action": "message", "player": "Steve"}), "reason"),
    ] {
        assert_invalid_fields(&action(&world, body).await, &[field]);
    }

    stop(&world).await;
    assert_eq!(get(&world, "/players").await["online"], 0);
    node.put(
        "ops.json",
        r#"[{"uuid":"00000000-0000-0000-0000-000000000009","name":"Old","new":1}]"#,
    );
    let version = node.file("ops.json").expect("ops").version;
    let op = json!({"action": "op", "player": "steve"});
    let reply = action(&world, op).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    let ops: Value = serde_json::from_str(&text(&world, "ops.json")).expect("JSON");
    assert_eq!(ops[0]["new"], 1);
    assert_eq!(ops[1]["name"], "Steve");
    assert_eq!(ops[1]["level"], 4);
    let conditions: Vec<_> = node
        .transfers()
        .into_iter()
        .filter_map(|open| match open.direction {
            Some(Direction::Upload(upload)) => Some(upload.expected_version),
            _ => None,
        })
        .collect();
    assert_eq!(conditions, [Some(version)]);
    let ban = json!({"action": "ban", "player": "Steve"});
    assert_eq!(action(&world, ban).await.status, 204);
    assert!(text(&world, "banned-players.json").contains("\"expires\": \"forever\""));
    let unknown = json!({"action": "op", "player": "Alex"});
    assert_invalid_fields(&action(&world, unknown).await, &["player"]);
    let kick = json!({"action": "kick", "player": "Steve"});
    assert_problem(&action(&world, kick).await, 409, "conflict");
    let switch = json!({"enabled": true});
    let reply = send(&world, Method::PATCH, "/players/whitelist", Some(&switch)).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    assert_eq!(
        text(&world, "server.properties"),
        "max-players=12\r\nwhite-list=true\r\n"
    );

    sqlx::query("UPDATE templates SET definition = jsonb_set(definition, '{capabilities}', '[]')")
        .execute(&pool)
        .await
        .expect("drop the capability");
    let reply = send(&world, Method::GET, "/players", None).await;
    assert_problem(&reply, 409, "conflict");
}

#[sqlx::test(migrations = "../../migrations")]
async fn worlds_are_listed_used_reset_and_imported(pool: PgPool) {
    let world = world(&pool).await;
    let node = &world.node;
    node.put("server.properties", "motd=x\n");
    for path in [
        "world/level.dat",
        "world_nether/level.dat",
        "other/level.dat",
    ] {
        node.put(path, LEVEL);
    }
    node.put("world/region/r.0.0.mca", "abc");
    node.put("world_nether/DIM-1/region/r.0.0.mca", "defg");
    node.put("plugins/x.jar", "x");

    let worlds = get(&world, "/worlds").await;
    let names: Vec<_> = worlds
        .as_array()
        .expect("list")
        .iter()
        .map(|w| &w["name"])
        .collect();
    assert_eq!(names, ["other", "world"]);
    assert_eq!(worlds[1]["current"], true);
    assert_eq!(worlds[1]["version"], "1.21.1");
    assert_eq!(worlds[1]["dimensions"][0]["id"], "minecraft:overworld");
    assert_eq!(worlds[1]["dimensions"][1]["path"], "/world_nether/DIM-1");
    assert_eq!(worlds[1]["dimensions"][1]["size_bytes"], 4);

    let reset = |path: &str, name: &str| json!({"path": path, "name": name});
    let reply = send(
        &world,
        Method::POST,
        "/worlds/reset",
        Some(&reset("/world", "world")),
    )
    .await;
    assert_problem(&reply, 409, "conflict");
    stop(&world).await;
    for (body, field) in [
        (reset("/.", "."), "path"),
        (reset("/", ""), "path"),
        (reset("/plugins", "plugins"), "path"),
        (reset("/world_nether", "world_nether"), "path"),
        (reset("/world", "other"), "name"),
    ] {
        let reply = send(&world, Method::POST, "/worlds/reset", Some(&body)).await;
        assert_invalid_fields(&reply, &[field]);
    }
    assert_eq!(removals(&world), []);

    let used = json!({"name": "other"});
    let reply = send(&world, Method::POST, "/worlds/use", Some(&used)).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    assert_eq!(
        text(&world, "server.properties"),
        "motd=x\nlevel-name=other\n"
    );

    let nether = json!({"path": "/world", "name": "world", "dimension": "minecraft:the_nether"});
    let reply = send(&world, Method::POST, "/worlds/reset", Some(&nether)).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    assert_eq!(removals(&world), [(vec!["world_nether".to_owned()], true)]);
    let reply = send(
        &world,
        Method::POST,
        "/worlds/reset",
        Some(&reset("/world", "world")),
    )
    .await;
    assert_eq!(reply.status, 204, "{reply:?}");
    assert_eq!(removals(&world)[1], (vec!["world".to_owned()], true));

    node.put("up.zip", "zip");
    let import = |name: &str| json!({"path": "/up.zip", "name": name});
    let reply = send(
        &world,
        Method::POST,
        "/worlds/import",
        Some(&import("other")),
    )
    .await;
    assert_problem(&reply, 409, "file_exists");
    let reply = send(
        &world,
        Method::POST,
        "/worlds/import",
        Some(&import("../x")),
    )
    .await;
    assert_invalid_fields(&reply, &["name"]);

    for (name, unpacked, error) in [
        (
            "new",
            &["Some World/level.dat", "Some World_nether/level.dat"][..],
            None,
        ),
        ("two", &["a/level.dat", "b/level.dat"][..], Some("several")),
        ("none", &["a/readme.txt"][..], Some("no world")),
    ] {
        let reply = send(&world, Method::POST, "/worlds/import", Some(&import(name))).await;
        assert_eq!(reply.status, 202, "{reply:?}");
        let job =
            uuid::Uuid::parse_str(reply.json()["job"]["id"].as_str().expect("id")).expect("a UUID");
        let destination = node
            .requests()
            .into_iter()
            .rev()
            .find_map(|request| match request.operation {
                Some(Operation::Extract(extract)) => Some(extract.destination),
                _ => None,
            })
            .expect("an extract");
        assert!(destination.starts_with(".import-") && destination.ends_with(name));
        for path in unpacked {
            node.put(&format!("{destination}/{path}"), LEVEL);
        }
        node.job(job, world.server, 100, true, "").await;
        let status = if error.is_some() {
            "failed"
        } else {
            "succeeded"
        };
        let done = world.fleet.job_status(job, status).await;
        if let Some(part) = error {
            assert!(
                done["error"].as_str().expect("why").contains(part),
                "{done}"
            );
        }
        let seen = node.seen.lock().expect("seen");
        assert!(!seen.files.keys().any(|path| path.starts_with(".import-")));
    }
    assert!(node.file("new/level.dat").is_some());
    assert!(node.file("new_nether/level.dat").is_some());
    assert!(node.file("two/level.dat").is_none());
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_config_file_is_changed_where_it_was_named(pool: PgPool) {
    let world = world(&pool).await;
    let node = &world.node;
    let properties = "#Minecraft\r\nmotd=A server\r\nserver-port=25640\r\nmax-players=20\r\n";
    node.put("server.properties", properties);
    node.put("config/paper-global.yml", "a:\n  b: 'x' # keep\n");
    node.put("config/deep/er/still.toml", "a = 1\n");
    node.put("config/a/b/c/too-deep.toml", "a = 1\n");
    node.put("ops.json", "[]");
    node.put("logs/latest.log", "x");

    let listed = get(&world, "/config").await;
    let paths: Vec<_> = listed
        .as_array()
        .expect("list")
        .iter()
        .map(|f| &f["path"])
        .collect();
    assert_eq!(
        paths,
        [
            "/config/deep/er/still.toml",
            "/config/paper-global.yml",
            "/server.properties"
        ]
    );

    let rest = "/config/file?path=%2Fserver.properties";
    let reply = send(&world, Method::GET, rest, None).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    let tag = reply.headers["etag"].to_str().expect("text").to_owned();
    let entries = reply.json()["entries"].clone();
    assert_eq!(entries[0]["label"], "Message of the day");
    assert_eq!(entries[1]["managed"], true);
    assert_eq!(entries[2]["managed"], false);
    assert_eq!(entries[2]["kind"], "number");

    let patch = |tag: &str, key: &str, value: Value| {
        Call::new(Method::PATCH, &world.at(rest))
            .origin(ORIGIN)
            .session(&world.owner.token)
            .header("if-match", tag)
            .json(&json!({"changes": [{"key": [key], "value": value}]}))
    };
    let send = |call| world.fleet.panel.send(call);
    let reply = send(patch("\"old\"", "motd", json!("y"))).await;
    assert_problem(&reply, 409, "file_changed");
    let reply = send(patch(&tag, "server-port", json!(1))).await;
    assert_invalid_fields(&reply, &["changes"]);
    let reply = send(patch(&tag, "nothing", json!(1))).await;
    assert_invalid_fields(&reply, &["changes"]);
    assert_eq!(text(&world, "server.properties"), properties);
    let reply = send(patch(&tag, "max-players", json!(30))).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    assert_ne!(reply.headers["etag"].to_str().expect("text"), tag);
    assert_eq!(reply.json()["entries"][2]["value"], 30);
    assert_eq!(
        text(&world, "server.properties"),
        properties.replace("=20", "=30")
    );
    for path in ["ops.json", "logs/x.yml", "config/a/b/c/too-deep.toml"] {
        let rest = format!("/config/file?path={}", encode(&format!("/{path}")));
        let reply = self::send(&world, Method::GET, &rest, None).await;
        assert_invalid_fields(&reply, &["path"]);
    }
}

/// Stands for mclo.gs and keeps what it was sent.
pub(crate) async fn mclogs(world: &mut World) -> Arc<Mutex<Vec<Value>>> {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let kept = sent.clone();
    let app = Router::new().route(
        "/1/log",
        post(move |Json(body): Json<Value>| async move {
            kept.lock().expect("sent").push(body);
            Json(json!({"success": true, "id": "abc", "url": "https://mclo.gs/abc"}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let port = listener.local_addr().expect("address").port();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let state = world.fleet.state.clone().with_mclogs_on_localhost(port);
    world.fleet.state = state.clone();
    world.fleet.panel = Panel::from_state(state);
    sent
}

#[sqlx::test(migrations = "../../migrations")]
async fn crash_reports_and_shared_logs(pool: PgPool) {
    let mut world = world(&pool).await;
    let sent = mclogs(&mut world).await;
    let node = &world.node;
    node.put(
        "crash-reports/crash-1.txt",
        "---- Minecraft Crash Report ----\nDescription: Ticking entity\n\n\
         java.lang.NullPointerException\n\tat com.example.Main.run(Main.java:1)\n",
    );
    node.put(
        "hs_err_pid7.log",
        include_str!("../../src/game/testdata/hs_err.log"),
    );
    // A jar whose directory names the class.
    let mut jar = b"PK\x01\x02".to_vec();
    jar.resize(46, 0);
    jar[28] = 22;
    jar.extend(b"com/example/Main.class");
    node.put("plugins/Example.jar", jar);
    node.put("logs/latest.log", "from 84.1.2.3 in /home/anna/x\n");

    let crashes = get(&world, "/crashes").await;
    assert_eq!(crashes.as_array().expect("list").len(), 2);
    let report = get(
        &world,
        "/crashes/report?path=%2Fcrash-reports%2Fcrash-1.txt",
    )
    .await;
    assert_eq!(report["description"], "Ticking entity");
    assert_eq!(report["suspects"][0]["file"], "plugins/Example.jar");
    for (path, field) in [
        ("%2Flogs%2Flatest.log", "path"),
        ("%2Fserver.properties", "path"),
    ] {
        let rest = format!("/crashes/report?path={path}");
        let reply = send(&world, Method::GET, &rest, None).await;
        assert_invalid_fields(&reply, &[field]);
    }
    let missing = send(
        &world,
        Method::GET,
        "/crashes/report?path=%2Fhs_err_pid9.log",
        None,
    )
    .await;
    assert_problem(&missing, 404, "not_found");

    let logs = get(&world, "/logs").await;
    assert_eq!(logs.as_array().expect("list").len(), 2);
    let share = |path: &str| json!({"path": path});
    let reply = send(
        &world,
        Method::POST,
        "/logs/share",
        Some(&share("/logs/latest.log")),
    )
    .await;
    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(
        reply.json(),
        json!({"url": "https://mclo.gs/abc", "hidden": 2})
    );
    assert_eq!(
        sent.lock().expect("sent")[0],
        json!({"content": "from [address] in /home/[hidden]/x\n", "source": "kurogane"})
    );
    let reply = send(
        &world,
        Method::POST,
        "/logs/share",
        Some(&share("/server.properties")),
    )
    .await;
    assert_invalid_fields(&reply, &["path"]);
    for _ in 0..9 {
        let reply = send(
            &world,
            Method::POST,
            "/logs/share",
            Some(&share("/logs/latest.log")),
        )
        .await;
        assert_eq!(reply.status, 200, "{reply:?}");
    }
    let reply = send(
        &world,
        Method::POST,
        "/logs/share",
        Some(&share("/logs/latest.log")),
    )
    .await;
    assert_problem(&reply, 429, "rate_limited");
    assert!(reply.headers.contains_key("retry-after"));
}

pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("header");
    let pixels = vec![7; (width * height * 3) as usize];
    writer.write_image_data(&pixels).expect("pixels");
    writer.finish().expect("end");
    out
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_icon_is_written_anew(pool: PgPool) {
    let world = world(&pool).await;
    let put = |data: Vec<u8>| {
        let call = Call::new(Method::PUT, &world.at("/icon"))
            .origin(ORIGIN)
            .session(&world.owner.token)
            .header("content-type", "image/png")
            .body(data);
        world.fleet.panel.send(call)
    };
    let reply = send(&world, Method::GET, "/icon", None).await;
    assert_problem(&reply, 404, "not_found");
    for bad in [png(32, 64), b"GIF89a".to_vec()] {
        assert_invalid_fields(&put(bad).await, &["icon"]);
    }
    let large = put(vec![0; 300 * 1024]).await;
    assert_problem(&large, 413, "payload_too_large");
    // What follows the picture is not kept.
    let mut extra = png(64, 64);
    extra.extend(b"something else");
    let reply = put(extra).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    let stored = world.node.file("server-icon.png").expect("the icon").data;
    assert!(!stored.ends_with(b"something else"));
    let reply = send(&world, Method::GET, "/icon", None).await;
    assert_eq!(
        (reply.status.as_u16(), reply.media_type()),
        (200, "image/png")
    );
    let reply = send(&world, Method::DELETE, "/icon", None).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    assert!(world.node.file("server-icon.png").is_none());
}
