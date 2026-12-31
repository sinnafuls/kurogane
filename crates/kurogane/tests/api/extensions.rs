//! Extensions, from `docs/api/extensions.md`. The modules are written here as WebAssembly text.

use std::io::{Cursor, Write};

use axum::http::Method;
use kurogane::schedules::tick;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{
    GamePlayer, GamePlayers, GameProtocol, GameStatus, PortAnswer, command::Action,
    port_request::Ask,
};
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::{filenode::World, fleet::*, people::*, servers::settle, support::*};

const ALL: [&str; 5] = [
    "storage",
    "server.read",
    "console.write",
    "power",
    "players.read",
];

fn data(text: &str) -> String {
    text.bytes().map(|b| format!("\\{b:02x}")).collect()
}

/// A module whose `handle` is `body`. `$ask` puts a text in memory at 16, `alloc` gives room
/// from 65536 on, and `$wrap` returns `before`, the bytes given and `}`.
fn module_with(body: &str, fixed: &str, extra: &str) -> Vec<u8> {
    let text = format!(
        r#"(module
          (import "kurogane_v1" "call" (func $call (param i32 i32) (result i64)))
          (memory (export "memory") 2)
          (data (i32.const 16) "{fixed}")
          (data (i32.const 8000) "{ok}")
          (global $next (mut i32) (i32.const 65536))
          (func $alloc (export "alloc") (param $len i32) (result i32)
            (local $at i32)
            (local.set $at (global.get $next))
            (global.set $next (i32.add (local.get $at) (local.get $len)))
            (block $fits
              (br_if $fits (i32.le_u (global.get $next)
                                     (i32.mul (memory.size) (i32.const 65536))))
              (drop (memory.grow (i32.const 32))))
            (local.get $at))
          (func $pack (param $ptr i32) (param $len i32) (result i64)
            (i64.or (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
                    (i64.extend_i32_u (local.get $len))))
          (func $wrap (param $ptr i32) (param $len i32) (result i64)
            (local $at i32)
            (local.set $at (call $alloc (i32.add (local.get $len) (i32.const 7))))
            (memory.copy (local.get $at) (i32.const 8000) (i32.const 6))
            (memory.copy (i32.add (local.get $at) (i32.const 6)) (local.get $ptr) (local.get $len))
            (i32.store8 (i32.add (local.get $at) (i32.add (local.get $len) (i32.const 6)))
                        (i32.const 125))
            (call $pack (local.get $at) (i32.add (local.get $len) (i32.const 7))))
          (func $wrapped (param $packed i64) (result i64)
            (call $wrap (i32.wrap_i64 (i64.shr_u (local.get $packed) (i64.const 32)))
                        (i32.wrap_i64 (local.get $packed))))
          {extra}
          (func (export "handle") (param $ptr i32) (param $len i32) (result i64)
            {body}))"#,
        fixed = data(fixed),
        ok = data("{\"ok\":"),
    );
    wat::parse_str(&text).unwrap_or_else(|error| panic!("{error}"))
}

pub(crate) fn module(body: &str) -> Vec<u8> {
    module_with(body, "", "")
}

/// Answers a call by asking the panel what its input says.
pub(crate) fn puppet() -> Vec<u8> {
    // The request begins `{"input":`, and `,"kind":` follows the input.
    let marker = ",\"kind\":\"call\"";
    let body = format!(
        r#"(local $end i32)
           (local.set $end (i32.sub (local.get $len) (i32.const {size})))
           (block $found
             (loop $seek
               (br_if $found (call $same (i32.add (local.get $ptr) (local.get $end))))
               (local.set $end (i32.sub (local.get $end) (i32.const 1)))
               (br $seek)))
           (call $wrapped (call $call (i32.add (local.get $ptr) (i32.const 9))
                                      (i32.sub (local.get $end) (i32.const 9))))"#,
        size = marker.len(),
    );
    let same = format!(
        r#"(func $same (param $at i32) (result i32)
             (local $n i32)
             (loop $next
               (if (i32.ne (i32.load8_u (i32.add (local.get $at) (local.get $n)))
                           (i32.load8_u (i32.add (i32.const 16) (local.get $n))))
                 (then (return (i32.const 0))))
               (local.set $n (i32.add (local.get $n) (i32.const 1)))
               (br_if $next (i32.lt_u (local.get $n) (i32.const {size}))))
             (i32.const 1))"#,
        size = marker.len(),
    );
    module_with(&body, marker, &same)
}

/// Answers with the request it was given.
fn mirror() -> Vec<u8> {
    module("(call $wrap (local.get $ptr) (local.get $len))")
}

/// Asks the panel this whatever it is given, and answers with what came back.
pub(crate) fn asks(question: &Value) -> Vec<u8> {
    let question = question.to_string();
    let body = format!(
        "(call $wrapped (call $call (i32.const 16) (i32.const {})))",
        question.len()
    );
    module_with(&body, &question, "")
}

/// Stores a text of `bytes` characters, and answers with what came of it.
fn sets(bytes: usize) -> Vec<u8> {
    let start = r#"{"call":"storage.set","scope":"server","key":"big","value":""#;
    let body = format!(
        r#"(drop (memory.grow (i32.const 8)))
           (memory.copy (i32.const 262144) (i32.const 16) (i32.const {n}))
           (memory.fill (i32.const {at}) (i32.const 97) (i32.const {bytes}))
           (i32.store16 (i32.const {end}) (i32.const 0x7d22))
           (call $wrapped (call $call (i32.const 262144) (i32.const {len})))"#,
        n = start.len(),
        at = 262_144 + start.len(),
        end = 262_144 + start.len() + bytes,
        len = start.len() + bytes + 2,
    );
    module_with(&body, start, "")
}

/// Answers with this text.
pub(crate) fn says(answer: &str) -> Vec<u8> {
    let body = format!("(call $pack (i32.const 16) (i32.const {}))", answer.len());
    module_with(&body, answer, "")
}

/// Keeps every request under the key `last` of its server.
pub(crate) fn recorder() -> Vec<u8> {
    let start = r#"{"call":"storage.set","scope":"server","key":"last","value":"#;
    let body = format!(
        r#"(local $at i32)
           (local.set $at (call $alloc (i32.add (local.get $len) (i32.const {extra}))))
           (memory.copy (local.get $at) (i32.const 16) (i32.const {n}))
           (memory.copy (i32.add (local.get $at) (i32.const {n})) (local.get $ptr) (local.get $len))
           (i32.store8 (i32.add (local.get $at) (i32.add (local.get $len) (i32.const {n})))
                       (i32.const 125))
           (drop (call $call (local.get $at) (i32.add (local.get $len) (i32.const {extra}))))
           (call $pack (i32.const 9000) (i32.const 11))"#,
        n = start.len(),
        extra = start.len() + 1,
    );
    let answer = format!(r#"(data (i32.const 9000) "{}")"#, data(r#"{"ok":null}"#));
    module_with(&body, start, &answer)
}

pub(crate) fn manifest(id: &str, grants: &[&str]) -> Value {
    json!({
        "api": 1,
        "id": id,
        "name": "Test tool",
        "version": "1.0.0",
        "description": "For the tests.",
        "author": "Kurogane",
        "licence": "AGPL-3.0-only",
        "grants": grants,
    })
}

pub(crate) fn zipped(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in files {
        zip.start_file(*name, options).expect("a file");
        zip.write_all(data).expect("written");
    }
    zip.finish().expect("a zip").into_inner()
}

pub(crate) fn package(manifest: &Value, wasm: &[u8]) -> Vec<u8> {
    let manifest = manifest.to_string();
    zipped(&[
        ("extension.json", manifest.as_bytes()),
        ("server.wasm", wasm),
    ])
}

pub(crate) async fn upload(fleet: &Fleet, user: &User, zip: Vec<u8>) -> Reply {
    let call = page(Method::POST, "/admin/extensions/inspect", Some(user))
        .header("content-type", "application/octet-stream")
        .body(zip);
    fleet.panel.send(call).await
}

pub(crate) async fn approve(fleet: &Fleet, inspection: &Value) -> Value {
    let body =
        json!({ "inspection": inspection["id"], "grants": inspection["manifest"]["grants"] });
    let reply = fleet.post(&fleet.admin, "/admin/extensions", &body).await;
    assert_status(&reply, 201).json()
}

pub(crate) async fn install(fleet: &Fleet, zip: Vec<u8>) -> Value {
    let reply = upload(fleet, &fleet.admin, zip).await;
    let inspection = assert_status(&reply, 200).json();
    approve(fleet, &inspection).await
}

async fn add(fleet: &Fleet, id: &str, grants: &[&str], wasm: &[u8]) -> Value {
    install(fleet, package(&manifest(id, grants), wasm)).await
}

pub(crate) async fn call(
    fleet: &Fleet,
    user: &User,
    server: Uuid,
    id: &str,
    input: &Value,
) -> Reply {
    let path = format!("/servers/{server}/extensions/{id}/call");
    let body = json!({ "method": "run", "input": input });
    fleet.post(user, &path, &body).await
}

/// What the panel answered the module, through a puppet or an asking module.
pub(crate) async fn asked(
    fleet: &Fleet,
    user: &User,
    server: Uuid,
    id: &str,
    input: &Value,
) -> Value {
    let reply = call(fleet, user, server, id, input).await;
    assert_status(&reply, 200).json()["result"].clone()
}

async fn listed(fleet: &Fleet, id: &str) -> Value {
    let list = fleet.read("/admin/extensions").await;
    list["installed"]
        .as_array()
        .expect("installed")
        .iter()
        .find(|one| one["id"] == id)
        .cloned()
        .unwrap_or(Value::Null)
}

/// What a node has been asked to type or to do, apart from making the server.
fn sent(node: &FakeNode, server: Uuid) -> Vec<String> {
    node.commands()
        .into_iter()
        .filter(|command| command.server_id == server.to_string())
        .filter_map(|command| match (kind(&command), command.action) {
            (_, Some(Action::Input(text))) => Some(text),
            ("stop", _) => Some("(stop)".to_owned()),
            _ => None,
        })
        .collect()
}

async fn world(pool: &PgPool) -> (Fleet, FakeNode, Uuid) {
    let fleet = Fleet::start(pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    (fleet, node, server)
}

fn code(answer: &Value) -> &str {
    answer["error"]["code"].as_str().unwrap_or("")
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_admin_installs_updates_and_removes_one(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let mut wanted = manifest("tool", &["storage"]);
    wanted["settings"] =
        json!([{ "key": "greeting", "label": "Greeting", "kind": "text", "default": "hi" }]);
    let zip = package(&wanted, &mirror());
    let inspection = assert_status(&upload(&fleet, &fleet.admin, zip).await, 200).json();
    assert_eq!(inspection["replaces"], Value::Null);
    assert_eq!(inspection["new_grants"], json!(["storage"]));

    // Grants that were not approved.
    for grants in [json!([]), json!(["storage", "power"])] {
        let body = json!({ "inspection": inspection["id"], "grants": grants });
        let reply = fleet.post(&fleet.admin, "/admin/extensions", &body).await;
        assert_problem(&reply, 409, "grants_changed");
    }
    assert_eq!(fleet.count("extensions").await, 0);
    let made = approve(&fleet, &inspection).await;
    assert_eq!(made["enabled"], true);
    assert_eq!(made["settings"], json!({ "greeting": "hi" }));
    // Once installed, the inspection is gone.
    let body = json!({ "inspection": inspection["id"], "grants": ["storage"] });
    let reply = fleet.post(&fleet.admin, "/admin/extensions", &body).await;
    assert_problem(&reply, 404, "not_found");

    let one = "/admin/extensions/tool";
    let change = json!({ "settings": { "greeting": "hello" } });
    let reply = patch(&fleet, &fleet.admin, one, &change).await;
    assert_eq!(
        assert_status(&reply, 200).json()["settings"]["greeting"],
        "hello"
    );
    for bad in [
        json!({ "greeting": 4 }),
        json!({ "greeting": "a".repeat(1001) }),
        json!({ "other": "x" }),
    ] {
        let reply = patch(&fleet, &fleet.admin, one, &json!({ "settings": bad })).await;
        assert_problem(&reply, 422, "validation_failed");
    }

    wanted["version"] = json!("1.1.0");
    wanted["grants"] = json!(["storage", "power"]);
    let zip = package(&wanted, &mirror());
    let inspection = assert_status(&upload(&fleet, &fleet.admin, zip).await, 200).json();
    assert_eq!(inspection["replaces"], "1.0.0");
    assert_eq!(inspection["new_grants"], json!(["power"]));
    let updated = approve(&fleet, &inspection).await;
    assert_eq!(updated["version"], "1.1.0");
    assert_eq!(updated["settings"]["greeting"], "hello");

    assert_status(&delete(&fleet, &fleet.admin, one).await, 204);
    assert_eq!(listed(&fleet, "tool").await, Value::Null);
    let install = audited(&fleet.pool, "extension.install").await;
    assert_eq!(install[0]["target_kind"], "extension");
    assert_eq!(install[0]["details"]["version"], "1.0.0");
}

#[sqlx::test(migrations = "../../migrations")]
async fn packages_that_are_wrong_are_refused(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let good = manifest("tool", &[]).to_string();
    let good = good.as_bytes();
    let with = |key: &str, value: Value| {
        let mut wrong = manifest("tool", &[]);
        wrong[key] = value;
        zipped(&[("extension.json", wrong.to_string().as_bytes())])
    };
    let link = {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("extension.json", SimpleFileOptions::default())
            .expect("a file");
        zip.write_all(good).expect("written");
        zip.add_symlink("ui/a.js", "/etc/passwd", SimpleFileOptions::default())
            .expect("a link");
        zip.finish().expect("a zip").into_inner()
    };
    let twice = {
        let mut zip = zipped(&[
            ("extension.json", good),
            ("ui/a.js", b"1"),
            ("ui/b.js", b"2"),
        ]);
        while let Some(at) = zip.windows(7).position(|w| w == b"ui/b.js") {
            zip[at..at + 7].copy_from_slice(b"ui/a.js");
        }
        zip
    };
    let many: Vec<String> = (0..201).map(|n| format!("ui/{n}.js")).collect();
    let many: Vec<(&str, &[u8])> = many.iter().map(|n| (n.as_str(), &b""[..])).collect();
    let zeros = vec![0_u8; 17 * 1024 * 1024];
    let bomb = zipped(&[
        ("extension.json", good),
        ("ui/a.js", &zeros),
        ("ui/b.js", &zeros),
    ]);
    let other = |import: &str| {
        wat::parse_str(format!(
            "(module {import} (memory (export \"memory\") 1) \
             (func (export \"alloc\") (param i32) (result i32) i32.const 0) \
             (func (export \"handle\") (param i32 i32) (result i64) i64.const 0))"
        ))
        .expect("wat")
    };
    let wasi = other("(import \"wasi_snapshot_preview1\" \"clock_time_get\" (func))");
    let wrong_shape = other("(import \"kurogane_v1\" \"call\" (func (param i32)))");

    let cases: Vec<(Vec<u8>, &str)> = vec![
        (b"not a zip".to_vec(), "zip"),
        (zipped(&[("ui/a.js", b"1")]), "extension.json"),
        (
            zipped(&[("extension.json", good), ("../x.js", b"1")]),
            "../x.js",
        ),
        (
            zipped(&[("extension.json", good), ("/ui/x.js", b"1")]),
            "/ui/x.js",
        ),
        (
            zipped(&[("extension.json", good), ("ui/x.exe", b"1")]),
            "ui/x.exe",
        ),
        (link, "link"),
        (twice, "twice"),
        (zipped(&many), "200 files"),
        (bomb, "32 MiB"),
        (with("surprise", json!(1)), "surprise"),
        (with("grants", json!(["files.write"])), "files.write"),
        (with("events", json!(["server.deleted"])), "server.deleted"),
        (with("api", json!(2)), "api 2"),
        (with("id", json!("No Spaces")), "id"),
        (with("name", json!("a\u{202e}b")), "name"),
        (
            with("actions", json!([{ "id": "go", "title": "Go" }])),
            "server.wasm",
        ),
        (package(&manifest("tool", &[]), &wasi), "clock_time_get"),
        (
            package(&manifest("tool", &[]), &wrong_shape),
            "kurogane_v1.call",
        ),
        (package(&manifest("tool", &[]), b"(module)"), "WebAssembly"),
    ];
    for (zip, named) in cases {
        let reply = upload(&fleet, &fleet.admin, zip).await;
        assert_problem(&reply, 422, "validation_failed");
        let error = reply.json()["errors"][0].clone();
        assert_eq!(error["field"], "package", "{named}");
        let message = error["message"].as_str().expect("a message");
        assert!(message.contains(named), "{named}: {message}");
    }

    let reply = upload(&fleet, &fleet.admin, vec![0; 8 * 1024 * 1024 + 1]).await;
    assert_problem(&reply, 413, "payload_too_large");
    // Larger than the usual limit of a body, and still taken.
    let large = vec![1_u8; 1024 * 1024];
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("extension.json", stored).expect("a file");
    zip.write_all(good).expect("written");
    zip.start_file("ui/a.png", stored).expect("a file");
    zip.write_all(&large).expect("written");
    let zip = zip.finish().expect("a zip").into_inner();
    assert_status(&upload(&fleet, &fleet.admin, zip).await, 200);
    let json = fleet
        .post(&fleet.admin, "/admin/extensions/inspect", &json!({}))
        .await;
    assert_problem(&json, 415, "unsupported_media_type");
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_run_that_goes_wrong_ends_and_touches_nothing_else(pool: PgPool) {
    let (fleet, _node, server) = world(&pool).await;
    let start_loop = wat::parse_str(
        "(module (memory (export \"memory\") 1) (func $s (loop $l (br $l))) (start $s) \
         (func (export \"alloc\") (param i32) (result i32) i32.const 0) \
         (func (export \"handle\") (param i32 i32) (result i64) i64.const 0))",
    )
    .expect("wat");
    let get = r#"{"call":"storage.get","scope":"server","key":"a"}"#;
    let calls = |times: u32| {
        let body = format!(
            r#"(local $n i32)
               (loop $l
                 (drop (call $call (i32.const 16) (i32.const {len})))
                 (local.set $n (i32.add (local.get $n) (i32.const 1)))
                 (br_if $l (i32.lt_u (local.get $n) (i32.const {times}))))
               (call $pack (i32.const 9000) (i32.const 11))"#,
            len = get.len(),
        );
        let answer = format!(r#"(data (i32.const 9000) "{}")"#, data(r#"{"ok":null}"#));
        module_with(&body, get, &answer)
    };
    let deep = format!("{{\"ok\":{}{}}}", "[".repeat(2000), "]".repeat(2000));
    // An `alloc` that asks, so that the answer to its question asks again.
    let nests = wat::parse_str(format!(
        r#"(module
          (import "kurogane_v1" "call" (func $call (param i32 i32) (result i64)))
          (memory (export "memory") 1)
          (data (i32.const 16) "{}")
          (func (export "alloc") (param i32) (result i32)
            (drop (call $call (i32.const 16) (i32.const {})))
            i32.const 1024)
          (func (export "handle") (param i32 i32) (result i64) i64.const 0))"#,
        data(get),
        get.len(),
    ))
    .expect("wat");
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        ("nests", nests, "too much"),
        (
            "grows-a-table",
            module_with(
                "(drop (table.grow $t (ref.null func) (i32.const 30000))) (i64.const 0)",
                "",
                "(table $t 1 funcref)",
            ),
            "memory",
        ),
        (
            "loops",
            module("(loop $l (br $l)) (i64.const 0)"),
            "computing",
        ),
        ("starts", start_loop, "computing"),
        (
            "grows",
            module("(drop (memory.grow (i32.const 2000))) (i64.const 0)"),
            "memory",
        ),
        ("traps", module("unreachable"), "crashed"),
        (
            "recurses",
            module_with(
                "(call $down) (i64.const 0)",
                "",
                "(func $down (call $down))",
            ),
            "crashed",
        ),
        (
            "asks-outside",
            module("(call $call (i32.const -1) (i32.const 100))"),
            "crashed",
        ),
        (
            "answers-outside",
            module("(call $pack (i32.const -10) (i32.const 100))"),
            "understood",
        ),
        (
            "answers-huge",
            module("(call $pack (i32.const 0) (i32.const 2000000))"),
            "too large",
        ),
        ("answers-deep", says(&deep), "understood"),
        ("answers-other", says("{\"maybe\":1}"), "understood"),
        ("asks-too-much", calls(101), "too much"),
    ];
    for (id, wasm, why) in cases {
        add(&fleet, id, &["storage"], &wasm).await;
        let reply = call(&fleet, &fleet.admin, server, id, &Value::Null).await;
        assert_problem(&reply, 502, "extension_failed");
        let detail = reply.json()["detail"].as_str().expect("detail").to_owned();
        assert!(detail.contains(why), "{id}: {detail}");
        let one = listed(&fleet, id).await;
        assert_eq!(one["enabled"], true, "{id}: one failure");
        assert_eq!(one["last_error"], detail, "{id}");
    }
    // As many calls as there may be are answered.
    add(&fleet, "asks-enough", &["storage"], &calls(100)).await;
    asked(&fleet, &fleet.admin, server, "asks-enough", &Value::Null).await;

    add(
        &fleet,
        "refuses",
        &[],
        &says("{\"error\":\"No\\u0007 such thing\"}"),
    )
    .await;
    for _ in 0..5 {
        let reply = call(&fleet, &fleet.admin, server, "refuses", &Value::Null).await;
        assert_problem(&reply, 422, "extension_refused");
        assert_eq!(reply.json()["detail"], "No  such thing");
    }
    assert_eq!(listed(&fleet, "refuses").await["enabled"], true);
    assert_eq!(listed(&fleet, "refuses").await["last_error"], Value::Null);
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_third_failure_switches_it_off_and_only_it(pool: PgPool) {
    let (fleet, _node, server) = world(&pool).await;
    add(&fleet, "bad", &[], &module("unreachable")).await;
    add(&fleet, "good", &[], &says("{\"ok\":1}")).await;
    for _ in 0..3 {
        let reply = call(&fleet, &fleet.admin, server, "bad", &Value::Null).await;
        assert_problem(&reply, 502, "extension_failed");
    }
    let reply = call(&fleet, &fleet.admin, server, "bad", &Value::Null).await;
    assert_problem(&reply, 404, "not_found");
    let bad = listed(&fleet, "bad").await;
    assert_eq!(bad["enabled"], false);
    assert!(bad["failed_at"].is_string());
    let off = audited(&fleet.pool, "extension.disable").await;
    assert_eq!(off.len(), 1);
    assert_eq!(off[0]["actor_kind"], "system");
    assert_eq!(
        asked(&fleet, &fleet.admin, server, "good", &Value::Null).await,
        1
    );
    fleet.read(&format!("/servers/{server}")).await;

    // Switched on again, it starts from nothing.
    let on = json!({ "enabled": true });
    assert_status(
        &patch(&fleet, &fleet.admin, "/admin/extensions/bad", &on).await,
        200,
    );
    assert_eq!(listed(&fleet, "bad").await["last_error"], Value::Null);
    let reply = call(&fleet, &fleet.admin, server, "bad", &Value::Null).await;
    assert_problem(&reply, 502, "extension_failed");
    assert_eq!(listed(&fleet, "bad").await["enabled"], true);

    // One that cannot be loaded is off at once.
    add(&fleet, "gone", &[], &says("{\"ok\":1}")).await;
    sqlx::query("UPDATE extensions SET package = '\\x00' WHERE id = 'gone'")
        .execute(&fleet.pool)
        .await
        .expect("breaks it");
    let reply = call(&fleet, &fleet.admin, server, "gone", &Value::Null).await;
    assert_problem(&reply, 502, "extension_failed");
    assert_eq!(listed(&fleet, "gone").await["enabled"], false);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_grant_and_the_persons_permission_are_both_needed(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    let reader = fleet.user("reader").await;
    fleet.share(server, &reader, &["console.read"]).await;
    let stranger = fleet.user("stranger").await;
    add(&fleet, "bare", &[], &puppet()).await;
    add(&fleet, "full", &ALL, &puppet()).await;

    let calls = [
        json!({ "call": "storage.get", "scope": "server", "key": "a" }),
        json!({ "call": "storage.set", "scope": "server", "key": "a", "value": 1 }),
        json!({ "call": "storage.list", "scope": "server", "prefix": "" }),
        json!({ "call": "console.send", "line": "say hi" }),
        json!({ "call": "power", "action": "stop" }),
        json!({ "call": "players.list" }),
    ];
    for input in &calls {
        let answer = asked(&fleet, &owner, server, "bare", input).await;
        assert_eq!(code(&answer), "forbidden", "{input}: {answer}");
        let message = answer["error"]["message"].as_str().expect("message");
        assert!(message.contains("grant"), "{message}");
    }
    for input in &calls[3..] {
        let answer = asked(&fleet, &reader, server, "full", input).await;
        assert_eq!(code(&answer), "forbidden", "{input}: {answer}");
    }
    assert!(sent(&node, server).is_empty());
    for input in &calls {
        let reply = call(&fleet, &stranger, server, "full", input).await;
        assert_problem(&reply, 404, "not_found");
    }

    // No way to say which server.
    let other = json!({ "call": "console.send", "line": "x", "server_id": Uuid::now_v7() });
    let answer = asked(&fleet, &owner, server, "full", &other).await;
    assert_eq!(code(&answer), "bad_request");
    for line in ["a\nb".to_owned(), "a".repeat(1025)] {
        let input = json!({ "call": "console.send", "line": line });
        let answer = asked(&fleet, &owner, server, "full", &input).await;
        assert_eq!(code(&answer), "validation_failed");
    }
    // This is not a Minecraft server, which is said only to who may ask.
    let answer = asked(&fleet, &owner, server, "full", &calls[5]).await;
    assert_eq!(code(&answer), "conflict", "{answer}");

    for input in [&calls[3], &calls[4]] {
        let answer = asked(&fleet, &owner, server, "full", input).await;
        assert_eq!(answer, json!({ "ok": null }), "{input}");
    }
    assert_eq!(sent(&node, server), ["say hi", "(stop)"]);
    for action in ["console.command", "power.stop"] {
        let entry = audited(&fleet.pool, action).await;
        assert_eq!(entry.len(), 1, "{action}: {entry:?}");
        assert_eq!(entry[0]["actor_id"], json!(owner.id));
        assert_eq!(entry[0]["details"]["extension"], "full");
    }

    fleet.suspend(server).await;
    for input in &calls[3..] {
        let answer = asked(&fleet, &owner, server, "full", input).await;
        assert!(!code(&answer).is_empty(), "{input}: {answer}");
    }
    assert_eq!(sent(&node, server), ["say hi", "(stop)"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn one_person_cannot_call_without_end(pool: PgPool) {
    let (fleet, _node, server) = world(&pool).await;
    install(&fleet, package(&manifest("tool", &[]), &puppet())).await;
    let user = fleet.user("busy").await;
    fleet.share(server, &user, &["console.read"]).await;
    let ask = json!({ "call": "server.get" });
    for _ in 0..120 {
        assert_status(&call(&fleet, &user, server, "tool", &ask).await, 200);
    }
    let refused = call(&fleet, &user, server, "tool", &ask).await;
    assert!((1..=60).contains(&assert_rate_limited(&refused)));
    // It is the person's own limit.
    let reply = call(&fleet, &fleet.admin, server, "tool", &ask).await;
    assert_status(&reply, 200);
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_module_is_told_what_the_person_may_do(pool: PgPool) {
    let (fleet, _node, server) = world(&pool).await;
    let reader = fleet.user("reader").await;
    fleet.share(server, &reader, &["console.read"]).await;
    add(&fleet, "mirror", &[], &mirror()).await;
    add(&fleet, "sees", &["server.read"], &mirror()).await;

    let request = asked(&fleet, &reader, server, "mirror", &json!({ "a": 1 })).await;
    assert_eq!(request["kind"], "call");
    assert_eq!(request["method"], "run");
    assert_eq!(request["input"], json!({ "a": 1 }));
    assert_eq!(
        request["person"],
        json!({ "admin": false, "permissions": ["console.read"] })
    );
    assert_eq!(request["server"], json!({ "id": server }));
    timestamp(&request["now"]);

    let request = asked(&fleet, &fleet.admin, server, "sees", &Value::Null).await;
    assert_eq!(request["person"]["admin"], true);
    let permissions = request["person"]["permissions"].as_array().expect("list");
    assert!(permissions.contains(&json!("console.write")));
    let shown = fleet.read(&format!("/servers/{server}")).await;
    for field in ["name", "address"] {
        assert_eq!(request["server"][field], shown[field], "{field}");
    }
    assert_eq!(request["server"]["state"], "running");
    assert!(request["server"]["capabilities"].is_array());
    assert!(request["server"]["template"]["name"].is_string());

    let reply = fleet
        .post(
            &fleet.admin,
            "/admin/extensions/mirror/call",
            &json!({ "method": "x" }),
        )
        .await;
    let request = assert_status(&reply, 200).json()["result"].clone();
    assert_eq!(
        request["person"],
        json!({ "admin": true, "permissions": [] })
    );
    assert_eq!(request["server"], Value::Null);
}

#[sqlx::test(migrations = "../../migrations")]
async fn what_is_stored_stays_with_its_extension_and_server(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let second = fleet.running(&node, "other").await.server;
    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    add(&fleet, "one", &["storage"], &puppet()).await;
    add(&fleet, "two", &["storage"], &puppet()).await;
    let set = |scope: &str, key: &str, value: Value| json!({ "call": "storage.set", "scope": scope, "key": key, "value": value });
    let get = |scope: &str| json!({ "call": "storage.get", "scope": scope, "key": "k" });
    let ok = json!({ "ok": null });

    let input = set("server", "k", json!({ "n": 1 }));
    assert_eq!(asked(&fleet, &owner, server, "one", &input).await, ok);
    let found = asked(&fleet, &owner, server, "one", &get("server")).await;
    assert_eq!(found, json!({ "ok": { "n": 1 } }));
    for (at, id) in [(second, "one"), (server, "two")] {
        let found = asked(&fleet, &fleet.admin, at, id, &get("server")).await;
        assert_eq!(found, ok, "{id}");
    }
    assert_eq!(
        asked(&fleet, &owner, server, "one", &get("panel")).await,
        ok
    );

    let answer = asked(&fleet, &owner, server, "one", &set("panel", "k", json!(2))).await;
    assert_eq!(code(&answer), "forbidden");
    let input = set("panel", "k", json!(2));
    assert_eq!(asked(&fleet, &fleet.admin, server, "one", &input).await, ok);
    let found = asked(&fleet, &owner, server, "one", &get("panel")).await;
    assert_eq!(found, json!({ "ok": 2 }));

    for (key, value) in [
        ("".to_owned(), json!(1)),
        ("k".repeat(201), json!(1)),
        ("nul".to_owned(), json!("a\0b")),
    ] {
        let input = set("server", &key, value);
        let answer = asked(&fleet, &owner, server, "one", &input).await;
        assert_eq!(code(&answer), "validation_failed", "{key}");
    }
    // More than a request can carry, so the module makes it up itself.
    for (id, bytes, stored) in [
        ("fits", 64 * 1024 - 2, true),
        ("large", 64 * 1024 - 1, false),
    ] {
        add(&fleet, id, &["storage"], &sets(bytes)).await;
        let answer = asked(&fleet, &owner, server, id, &Value::Null).await;
        assert_eq!(answer == ok, stored, "{id}: {answer}");
    }
    sqlx::query(
        "INSERT INTO extension_storage (extension_id, server_id, key, value) \
         SELECT 'one', $1, 'n' || n, '1' FROM generate_series(1, 999) AS n",
    )
    .bind(server)
    .execute(&fleet.pool)
    .await
    .expect("fills it");
    let answer = asked(
        &fleet,
        &owner,
        server,
        "one",
        &set("server", "new", json!(1)),
    )
    .await;
    assert_eq!(code(&answer), "conflict");
    // What is there can still be changed and removed.
    let input = set("server", "k", Value::Null);
    assert_eq!(asked(&fleet, &owner, server, "one", &input).await, ok);
    let list = json!({ "call": "storage.list", "scope": "server", "prefix": "n99" });
    let keys = asked(&fleet, &owner, server, "one", &list).await;
    assert_eq!(keys["ok"].as_array().expect("keys").len(), 11);

    assert_status(
        &delete(&fleet, &fleet.admin, "/admin/extensions/one").await,
        204,
    );
    let kept: i64 =
        sqlx::query_scalar("SELECT count(*) FROM extension_storage WHERE extension_id = 'one'")
            .fetch_one(&fleet.pool)
            .await
            .expect("count");
    assert_eq!(kept, 0);
}

#[sqlx::test(migrations = "../../migrations")]
async fn api_keys_change_nothing_and_keep_their_limits(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let second = fleet.running(&node, "other").await.server;
    add(&fleet, "full", &ALL, &puppet()).await;
    let mut body = key_body(&["console.read"]);
    body["admin"] = json!(true);
    let admin_key = make_key(&fleet, &fleet.admin, &body).await.key;
    let changes = [
        (Method::POST, "/admin/extensions/inspect"),
        (Method::POST, "/admin/extensions/bundled/full/inspect"),
        (Method::POST, "/admin/extensions"),
        (Method::PATCH, "/admin/extensions/full"),
        (Method::DELETE, "/admin/extensions/full"),
    ];
    for (method, path) in changes {
        let sent = keyed(method, path, &admin_key).json(&json!({}));
        assert_problem(&fleet.panel.send(sent).await, 403, "forbidden");
    }

    // An admin's key for one server is no admin of the panel.
    add(&fleet, "mirror", &[], &mirror()).await;
    body["server_ids"] = json!([server]);
    let limited = make_key(&fleet, &fleet.admin, &body).await.key;
    let path = format!("/servers/{server}/extensions/mirror/call");
    let sent_call = keyed(Method::POST, &path, &limited).json(&json!({ "method": "x" }));
    let reply = fleet.panel.send(sent_call).await;
    let request = assert_status(&reply, 200).json()["result"].clone();
    assert_eq!(request["person"]["admin"], false);

    body["admin"] = json!(false);
    let key = make_key(&fleet, &fleet.admin, &body).await.key;
    let input = json!({ "method": "run", "input": { "call": "console.send", "line": "x" } });
    let path = format!("/servers/{server}/extensions/full/call");
    let reply = fleet
        .panel
        .send(keyed(Method::POST, &path, &key).json(&input))
        .await;
    let answer = assert_status(&reply, 200).json()["result"].clone();
    assert_eq!(code(&answer), "forbidden", "{answer}");
    let path = format!("/servers/{second}/extensions/full/call");
    let reply = fleet
        .panel
        .send(keyed(Method::POST, &path, &key).json(&input))
        .await;
    assert_problem(&reply, 404, "not_found");
    assert!(sent(&node, server).is_empty());
}

/// A page as a frame of the panel asks for it.
fn framed(path: &str) -> Call {
    Call::get(path).header("sec-fetch-dest", "iframe")
}

#[sqlx::test(migrations = "../../migrations")]
async fn changes_to_a_schedule_never_wait_for_a_second_connection(pool: PgPool) {
    let (fleet, _node, server) = world(&pool).await;
    let path = format!("/servers/{server}/schedules");
    let made = json!({
        "name": "clean", "cron": "0 4 * * *", "time_zone": "UTC", "enabled": true,
        "tasks": [{ "kind": "command", "value": "say hi", "delay_seconds": 0 }]
    });
    let reply = fleet.post(&fleet.admin, &path, &made).await;
    let id = uuid(&assert_status(&reply, 201).json()["id"]);
    let one = format!("{path}/{id}");
    let step = json!({
        "tasks": [{ "kind": "extension", "value": "none/go", "delay_seconds": 0 }]
    });
    // More at once than the panel has connections.
    let tries = (0..12).map(|_| patch(&fleet, &fleet.admin, &one, &step));
    let all = futures_util::future::join_all(tries);
    let replies = tokio::time::timeout(std::time::Duration::from_secs(15), all)
        .await
        .expect("none waits for another");
    for reply in replies {
        assert_invalid_fields(&reply, &["tasks.0.value"]);
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_files_of_the_frames(pool: PgPool) {
    let (fleet, _node, server) = world(&pool).await;
    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    let reader = fleet.user("reader").await;
    fleet.share(server, &reader, &["console.read"]).await;
    let mut wanted = manifest("tool", &[]);
    wanted["slots"] = json!([
        { "slot": "console.below", "page": "ui/a.html" },
        { "slot": "server.tab", "page": "ui/a.html", "title": "Tool", "permission": "console.write" },
        { "slot": "admin.page", "page": "ui/a.html", "title": "Tool" }
    ]);
    wanted["actions"] = json!([{ "id": "go", "title": "Go" }]);
    let text = wanted.to_string();
    let wasm = mirror();
    let zip = zipped(&[
        ("extension.json", text.as_bytes()),
        ("server.wasm", &wasm),
        ("ui/a.html", b"<!doctype html>"),
        ("ui/a.js", b"1"),
    ]);
    let made = install(&fleet, zip).await;
    let hash = made["hash"].as_str().expect("hash").to_owned();

    let of = format!("/servers/{server}/extensions");
    let shown = assert_status(&fleet.get(&owner, &of).await, 200).json();
    assert_eq!(shown["items"].as_array().expect("items").len(), 2);
    let page = shown["items"][0]["page"].as_str().expect("page").to_owned();
    assert_eq!(page, format!("/extension-files/{hash}/ui/a.html"));
    assert_eq!(shown["actions"][0]["value"], "tool/go");
    let shown = assert_status(&fleet.get(&reader, &of).await, 200).json();
    assert_eq!(shown["items"].as_array().expect("items").len(), 1);

    let reply = fleet.panel.send(framed(&page)).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.media_type(), "text/html");
    assert_eq!(reply.text(), "<!doctype html>");
    let folder = format!("{ORIGIN}/extension-files/{hash}/");
    let policy = reply.headers["content-security-policy"]
        .to_str()
        .expect("text");
    assert_eq!(
        policy,
        format!(
            "sandbox allow-scripts; default-src 'none'; script-src {folder}; \
             style-src {folder} 'unsafe-inline'; img-src {folder}; font-src {folder}; \
             connect-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'"
        )
    );
    assert_eq!(
        reply
            .headers
            .get_all("content-security-policy")
            .iter()
            .count(),
        1
    );
    assert_eq!(reply.headers["x-content-type-options"], "nosniff");
    assert_eq!(reply.headers["access-control-allow-origin"], "*");
    assert!(!reply.headers.contains_key("x-frame-options"));
    assert!(!reply.headers.contains_key("cross-origin-resource-policy"));
    assert!(!reply.headers.contains_key("set-cookie"));
    // Not in a tab of its own, and nothing for the panel's own pages.
    let script = format!("/extension-files/{hash}/ui/a.js");
    for (path, name, value) in [
        (&page, "sec-fetch-dest", "document"),
        (&page, "accept", "text/html"),
        (&script, "sec-fetch-dest", "document"),
        (&script, "sec-fetch-site", "same-origin"),
    ] {
        let reply = fleet.panel.send(Call::get(path).header(name, value)).await;
        assert_problem(&reply, 404, "not_found");
    }
    let loaded = Call::get(&script).header("sec-fetch-site", "cross-site");
    assert_eq!(fleet.panel.send(loaded).await.status, 200);
    // The rest of the panel may still not be framed.
    let shell = fleet.panel.send(Call::get("/")).await;
    let policy = shell.headers["content-security-policy"]
        .to_str()
        .expect("text");
    assert!(policy.contains("frame-ancestors 'none'"), "{policy}");
    assert!(!shell.headers.contains_key("access-control-allow-origin"));

    for path in [
        format!("/extension-files/{hash}/server.wasm"),
        format!("/extension-files/{hash}/extension.json"),
        format!("/extension-files/{hash}/ui/../extension.json"),
        format!("/extension-files/{}/ui/a.js", "0".repeat(64)),
    ] {
        let reply = fleet.panel.send(Call::get(&path)).await;
        assert_problem(&reply, 404, "not_found");
    }
    let off = json!({ "enabled": false });
    assert_status(
        &patch(&fleet, &fleet.admin, "/admin/extensions/tool", &off).await,
        200,
    );
    assert_problem(&fleet.panel.send(framed(&page)).await, 404, "not_found");
    let shown = assert_status(&fleet.get(&owner, &of).await, 200).json();
    assert_eq!(shown, json!({ "items": [], "actions": [] }));
}

#[sqlx::test(migrations = "../../migrations")]
async fn bundled_packages_and_safe_mode(pool: PgPool) {
    let (mut fleet, _node, server) = world(&pool).await;
    let dir = tempfile::tempdir().expect("a folder");
    let good = package(&manifest("tool", &[]), &says("{\"ok\":1}"));
    std::fs::write(dir.path().join("tool.zip"), &good).expect("written");
    std::fs::write(dir.path().join("broken.zip"), b"nonsense").expect("written");
    std::fs::write(dir.path().join("misnamed.zip"), &good).expect("written");
    kurogane::extensions::start(&fleet.state, Some(dir.path().to_path_buf()), false);
    let list = fleet.read("/admin/extensions").await;
    assert_eq!(list["safe_mode"], false);
    assert_eq!(list["bundled"].as_array().expect("bundled").len(), 1);
    assert_eq!(list["bundled"][0]["installed_version"], Value::Null);
    let inspect = "/admin/extensions/bundled/tool/inspect";
    let reply = fleet
        .request(Method::POST, inspect, Some(&fleet.admin), None)
        .await;
    let inspection = assert_status(&reply, 200).json();
    approve(&fleet, &inspection).await;
    let list = fleet.read("/admin/extensions").await;
    assert_eq!(list["bundled"][0]["installed_version"], "1.0.0");
    let page_hash = list["installed"][0]["hash"]
        .as_str()
        .expect("hash")
        .to_owned();
    asked(&fleet, &fleet.admin, server, "tool", &Value::Null).await;

    fleet.restart().await;
    kurogane::extensions::start(&fleet.state, None, true);
    let list = fleet.read("/admin/extensions").await;
    assert_eq!(list["safe_mode"], true);
    assert_eq!(list["installed"][0]["id"], "tool");
    let of = fleet.read(&format!("/servers/{server}/extensions")).await;
    assert_eq!(of, json!({ "items": [], "actions": [] }));
    let reply = call(&fleet, &fleet.admin, server, "tool", &Value::Null).await;
    assert_problem(&reply, 404, "not_found");
    let file = format!("/extension-files/{page_hash}/ui/a.html");
    assert_problem(&fleet.panel.send(framed(&file)).await, 404, "not_found");
    assert_status(
        &delete(&fleet, &fleet.admin, "/admin/extensions/tool").await,
        204,
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_schedule_runs_an_action_while_it_may_do_no_more(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let planner = fleet.user("planner").await;
    fleet
        .share(server, &planner, &["schedules.read", "schedules.write"])
        .await;
    let wasm = asks(&json!({ "call": "console.send", "line": "say clean" }));
    let with = |grants: &[&str], version: &str| {
        let mut wanted = manifest("tool", grants);
        wanted["version"] = json!(version);
        wanted["actions"] = json!([{ "id": "go", "title": "Go" }]);
        package(&wanted, &wasm)
    };
    install(&fleet, with(&["console.write"], "1.0.0")).await;
    let path = format!("/servers/{server}/schedules");
    let body = |value: &str| {
        json!({
            "name": "clean", "cron": "0 4 * * *", "time_zone": "UTC", "enabled": true,
            "tasks": [{ "kind": "extension", "value": value, "delay_seconds": 0 }]
        })
    };
    for unknown in ["tool/no", "none/go", "tool"] {
        let reply = fleet.post(&fleet.admin, &path, &body(unknown)).await;
        assert_invalid_fields(&reply, &["tasks.0.value"]);
    }
    let reply = fleet.post(&planner, &path, &body("tool/go")).await;
    assert_problem(&reply, 403, "forbidden");
    let reply = fleet.post(&fleet.admin, &path, &body("tool/go")).await;
    let id = uuid(&assert_status(&reply, 201).json()["id"]);
    let one = format!("{path}/{id}");
    let run = format!("{one}/run");
    let reply = fleet.post(&planner, &run, &json!({})).await;
    assert_problem(&reply, 403, "forbidden");

    let run_once = async || {
        let reply = fleet
            .request(Method::POST, &run, Some(&fleet.admin), None)
            .await;
        assert!(reply.status.is_success(), "{reply:?}");
        for task in tick(&fleet.state, OffsetDateTime::now_utc()).await {
            task.await.expect("the step");
        }
        let runs = fleet.read(&format!("{one}/runs")).await;
        runs[0].clone()
    };
    assert_eq!(run_once().await["status"], "succeeded");
    assert_eq!(sent(&node, server), ["say clean"]);
    let entry = audited(&fleet.pool, "console.command").await;
    assert_eq!(entry[0]["actor_kind"], "system");
    assert_eq!(entry[0]["details"]["extension"], "tool");
    assert_eq!(entry[0]["details"]["schedule"], "clean");

    // An update that adds a grant.
    install(&fleet, with(&["console.write", "power"], "2.0.0")).await;
    let failed = run_once().await;
    assert_eq!(failed["status"], "failed");
    let why = failed["error"].as_str().expect("why");
    assert!(why.contains("Save the schedule again"), "{why}");
    // Pausing is not saving it again.
    let paused = json!({ "enabled": false });
    assert_status(&patch(&fleet, &fleet.admin, &one, &paused).await, 200);
    assert_eq!(run_once().await["status"], "failed");
    let again = json!({ "enabled": true });
    assert_status(&patch(&fleet, &fleet.admin, &one, &again).await, 200);
    assert_eq!(run_once().await["status"], "succeeded");

    let off = json!({ "enabled": false });
    assert_status(
        &patch(&fleet, &fleet.admin, "/admin/extensions/tool", &off).await,
        200,
    );
    // What it may do still counts while it is off.
    let renamed = json!({ "name": "theirs" });
    let reply = patch(&fleet, &planner, &one, &renamed).await;
    assert_problem(&reply, 403, "forbidden");
    let failed = run_once().await;
    let why = failed["error"].as_str().expect("why");
    assert!(why.contains("not installed, or it is off"), "{why}");

    // Removed and installed again, it waits to be saved again.
    let gone = "/admin/extensions/tool";
    assert_status(&delete(&fleet, &fleet.admin, gone).await, 204);
    install(&fleet, with(&["console.write"], "3.0.0")).await;
    let why = run_once().await["error"].clone();
    let why = why.as_str().expect("why");
    assert!(why.contains("Save the schedule again"), "{why}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn events_are_handed_over_in_order(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    for statement in [
        "CREATE TABLE written (n bigserial PRIMARY KEY, extension text, value jsonb)",
        "CREATE FUNCTION note_written() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
         INSERT INTO written (extension, value) VALUES (NEW.extension_id, NEW.value); \
         RETURN NEW; END $$",
        "CREATE TRIGGER written AFTER INSERT OR UPDATE ON extension_storage \
         FOR EACH ROW EXECUTE FUNCTION note_written()",
    ] {
        sqlx::query(statement)
            .execute(&fleet.pool)
            .await
            .expect("the log of writes");
    }
    let mut wanted = manifest("tool", &["storage", "console.write"]);
    wanted["events"] = json!(["server.state", "server.crashed", "backup.finished"]);
    install(&fleet, package(&wanted, &recorder())).await;
    // A failing one does not hold the others up.
    let mut failing = manifest("bad", &[]);
    failing["events"] = json!(["server.state"]);
    install(
        &fleet,
        package(&failing, &module("(loop $l (br $l)) (i64.const 0)")),
    )
    .await;
    kurogane::extensions::start(&fleet.state, None, false);

    node.report(server, State::Offline).await;
    node.report(server, State::Starting).await;
    node.report(server, State::Running).await;
    let mut crashed = FakeNode::status(server, State::Crashed);
    crashed.exit_code = Some(137);
    crashed.out_of_memory = true;
    node.report_status(server, State::Crashed, crashed).await;
    fleet.server_state(server, "crashed").await;

    let written = async |count: usize| {
        let deadline = std::time::Instant::now() + SOON;
        loop {
            let rows: Vec<String> =
                sqlx::query_scalar("SELECT value::text FROM written ORDER BY n")
                    .fetch_all(&fleet.pool)
                    .await
                    .expect("read");
            if rows.len() >= count {
                return rows
                    .iter()
                    .map(|row| serde_json::from_str::<Value>(row).expect("JSON"))
                    .collect::<Vec<_>>();
            }
            assert!(std::time::Instant::now() < deadline, "{rows:?}");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let events = written(5).await;
    let seen: Vec<(&str, &Value)> = events
        .iter()
        .map(|event| (event["event"].as_str().expect("event"), &event["data"]))
        .collect();
    let change = |from: &str, to: &str| json!({ "from": from, "to": to });
    assert_eq!(
        seen,
        [
            ("server.state", &change("running", "offline")),
            ("server.state", &change("offline", "starting")),
            ("server.state", &change("starting", "running")),
            ("server.state", &change("running", "crashed")),
            (
                "server.crashed",
                &json!({ "exit_code": 137, "out_of_memory": true })
            ),
        ]
    );
    assert_eq!(events[0]["kind"], "event");
    assert_eq!(events[0]["person"], Value::Null);
    assert_eq!(events[0]["server"], json!({ "id": server }));
    settle().await;
}

#[sqlx::test(migrations = "../../migrations")]
async fn nobody_acts_in_an_event(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    // Sends a line, then keeps what it was told.
    let ask = json!({ "call": "console.send", "line": "from an event" }).to_string();
    let keep = r#"{"call":"storage.set","scope":"server","key":"told","value":"#;
    let body = format!(
        r#"(local $answer i64) (local $at i32) (local $size i32)
           (local.set $answer (call $call (i32.const 16) (i32.const {ask})))
           (local.set $size (i32.wrap_i64 (local.get $answer)))
           (local.set $at (call $alloc (i32.add (local.get $size) (i32.const {extra}))))
           (memory.copy (local.get $at) (i32.const 9000) (i32.const {keep}))
           (memory.copy (i32.add (local.get $at) (i32.const {keep}))
             (i32.wrap_i64 (i64.shr_u (local.get $answer) (i64.const 32))) (local.get $size))
           (i32.store8 (i32.add (local.get $at) (i32.add (local.get $size) (i32.const {keep})))
                       (i32.const 125))
           (drop (call $call (local.get $at) (i32.add (local.get $size) (i32.const {extra}))))
           (call $pack (i32.const 9500) (i32.const 11))"#,
        ask = ask.len(),
        keep = keep.len(),
        extra = keep.len() + 1,
    );
    let extra = format!(
        r#"(data (i32.const 9000) "{}") (data (i32.const 9500) "{}")"#,
        data(keep),
        data(r#"{"ok":null}"#)
    );
    let mut wanted = manifest("tool", &["storage", "console.write"]);
    wanted["events"] = json!(["server.state"]);
    install(&fleet, package(&wanted, &module_with(&body, &ask, &extra))).await;
    kurogane::extensions::start(&fleet.state, None, false);
    node.report(server, State::Offline).await;

    let deadline = std::time::Instant::now() + SOON;
    let told = loop {
        let found: Option<String> =
            sqlx::query_scalar("SELECT value::text FROM extension_storage WHERE key = 'told'")
                .fetch_optional(&fleet.pool)
                .await
                .expect("read");
        if let Some(found) = found {
            break serde_json::from_str::<Value>(&found).expect("JSON");
        }
        assert!(std::time::Instant::now() < deadline, "no event");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert_eq!(code(&told), "forbidden", "{told}");
    assert!(sent(&node, server).is_empty());
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_players_who_are_online(pool: PgPool) {
    let world = World::new(&pool).await;
    world.node.script(|script| script.tree = true);
    world.node.put(
        "logs/latest.log",
        "[10:00:00] [Server thread/INFO]: Starting minecraft server version 1.21.1\n\
         [10:00:01] [Server thread/INFO]: Steve[/10.0.0.1:5] logged in with entity id 1 at (0)\n",
    );
    add(&world.fleet, "tool", &["players.read"], &puppet()).await;
    let input = json!({ "call": "players.list" });
    let answer = asked(&world.fleet, &world.owner, world.server, "tool", &input).await;
    assert_eq!(answer, json!({ "ok": ["Steve"] }));
    let reader = world.fleet.user("reader").await;
    world
        .fleet
        .share(world.server, &reader, &["console.read"])
        .await;
    let answer = asked(&world.fleet, &reader, world.server, "tool", &input).await;
    assert_eq!(code(&answer), "forbidden");
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_finished_backup_is_an_event(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let mut wanted = manifest("tool", &["storage"]);
    wanted["events"] = json!(["backup.finished"]);
    install(fleet, package(&wanted, &recorder())).await;
    kurogane::extensions::start(&fleet.state, None, false);
    let path = format!("/servers/{}/backups", world.server);
    let told = async |name: &str| {
        let deadline = std::time::Instant::now() + SOON;
        loop {
            let found: Option<String> =
                sqlx::query_scalar("SELECT value::text FROM extension_storage WHERE key = 'last'")
                    .fetch_optional(&fleet.pool)
                    .await
                    .expect("read");
            if let Some(found) = found {
                let found: Value = serde_json::from_str(&found).expect("JSON");
                if found["data"]["name"] == name {
                    return found;
                }
            }
            assert!(std::time::Instant::now() < deadline, "no event for {name}");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    for (name, ok) in [("good", true), ("bad", false)] {
        let body = json!({ "name": name });
        let reply = fleet.post(&world.owner, &path, &body).await;
        let id = uuid(&assert_status(&reply, 202).json()["backup"]["id"]);
        if ok {
            world.node.put(&id.to_string(), b"archive".to_vec());
            let done = crate::backups::made(b"archive", Vec::new());
            world.node.made(id, world.server, done).await;
        } else {
            world
                .node
                .job(id, world.server, 0, true, "The disk is full.")
                .await;
        }
        let event = told(name).await;
        assert_eq!(event["event"], "backup.finished");
        assert_eq!(event["data"], json!({ "name": name, "ok": ok }));
    }
}

const ASKING: [&str; 3] = ["server.read", "server.query", "server.votifier"];

fn vote(port: u16) -> Value {
    json!({ "call": "votifier.test", "port": port, "token": "very-secret-token",
            "username": "Steve", "service": "Test" })
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_game_is_asked_only_at_the_servers_own_ports(pool: PgPool) {
    let (fleet, node, server) = world(&pool).await;
    let owner = fleet.user("owner").await;
    fleet.set_owner(server, &owner).await;
    let other = fleet.running(&node, "other").await.server;
    fleet.set_owner(other, &owner).await;
    let reader = fleet.user("reader").await;
    fleet.share(server, &reader, &["console.read"]).await;
    let starter = fleet.user("starter").await;
    fleet.share(server, &starter, &["power.start"]).await;
    add(&fleet, "bare", &[], &puppet()).await;
    add(&fleet, "asking", &ASKING, &puppet()).await;
    add(&fleet, "mirror", &ASKING, &mirror()).await;
    let ports_of = |seen: Value| seen["server"]["ports"].clone();
    let ports = ports_of(asked(&fleet, &owner, server, "mirror", &Value::Null).await);
    let others = ports_of(asked(&fleet, &owner, other, "mirror", &Value::Null).await);
    let port = |ports: &Value| {
        let port = ports[0]["port"].as_u64().expect("a port");
        u16::try_from(port).expect("a port")
    };
    let (own, foreign) = (port(&ports), port(&others));
    assert_eq!(
        ports,
        json!([
            { "port": own, "protocol": "tcp", "primary": true },
            { "port": own, "protocol": "udp", "primary": true },
        ])
    );

    let query = |protocol: &str, port: Value| json!({ "call": "server.query", "protocol": protocol, "port": port });
    let both = [query("java", Value::Null), vote(own)];
    for input in &both {
        let answer = asked(&fleet, &owner, server, "bare", input).await;
        assert_eq!(code(&answer), "forbidden", "{input}: {answer}");
    }
    // Reading the console is enough to ask who plays, and not to vote.
    let answer = asked(&fleet, &reader, server, "asking", &vote(own)).await;
    assert_eq!(code(&answer), "forbidden", "{answer}");
    for input in &both {
        let answer = asked(&fleet, &starter, server, "asking", input).await;
        assert_eq!(code(&answer), "forbidden", "{input}: {answer}");
    }
    for input in [
        query("java", json!(foreign)),
        query("source", json!(1)),
        query("java", json!(70_000)),
        vote(foreign),
        json!({ "call": "votifier.test", "port": own, "token": "t",
                "username": "Steve Jobs", "service": "Test" }),
        json!({ "call": "votifier.test", "port": own, "token": "",
                "username": "Steve", "service": "Test" }),
    ] {
        let answer = asked(&fleet, &owner, server, "asking", &input).await;
        assert_eq!(code(&answer), "validation_failed", "{input}: {answer}");
    }
    let answer = asked(
        &fleet,
        &owner,
        server,
        "asking",
        &query("quake", Value::Null),
    )
    .await;
    assert_eq!(code(&answer), "bad_request", "{answer}");
    assert!(node.port_requests().is_empty());
    assert!(audited(&fleet.pool, "votifier.test").await.is_empty());

    // A node that says nothing, as one with an older daemon.
    let answer = asked(&fleet, &owner, server, "asking", &both[0]).await;
    assert_eq!(code(&answer), "conflict", "{answer}");
    let message = answer["error"]["message"].as_str().expect("message");
    assert!(message.contains("update the node"), "{message}");

    node.answer_ports(PortAnswer {
        status: Some(GameStatus {
            online: 2,
            max: 64,
            map: Some("de_\u{202e}dust2".into()),
            players: Some(GamePlayers {
                players: vec![GamePlayer {
                    name: "x".repeat(150),
                    seconds: Some(9),
                }],
            }),
            ..GameStatus::default()
        }),
        ..PortAnswer::default()
    });
    let before = node.port_requests().len();
    let answer = asked(&fleet, &reader, server, "asking", &both[0]).await;
    let wanted = json!({ "ok": {
        "online": 2, "max": 64, "map": "de_dust2", "name": null, "version": null,
        "players": [{ "name": "x".repeat(100), "seconds": 9 }],
    } });
    assert_eq!(answer, wanted);
    let request = node.port_requests().pop().expect("asked");
    assert_eq!(request.server_id, server.to_string());
    assert_eq!(request.port, u32::from(own));
    assert!(matches!(
        &request.ask,
        Some(Ask::Query(query)) if query.protocol() == GameProtocol::Java
    ));
    // Kept for a few seconds, for each protocol of its own.
    assert_eq!(
        asked(&fleet, &owner, server, "asking", &both[0]).await,
        wanted
    );
    assert_eq!(node.port_requests().len(), before + 1);
    asked(
        &fleet,
        &owner,
        server,
        "asking",
        &query("source", json!(own)),
    )
    .await;
    assert_eq!(node.port_requests().len(), before + 2);

    node.answer_ports(PortAnswer {
        error: "Nothing is listening on that port.".into(),
        ..PortAnswer::default()
    });
    let answer = asked(&fleet, &owner, server, "asking", &vote(own)).await;
    assert_eq!(code(&answer), "conflict", "{answer}");
    assert_eq!(
        answer["error"]["message"],
        "Nothing is listening on that port."
    );
    node.answer_ports(PortAnswer::default());
    let answer = asked(&fleet, &owner, server, "asking", &vote(own)).await;
    assert_eq!(answer, json!({ "ok": null }));
    let request = node.port_requests().pop().expect("asked");
    assert!(matches!(&request.ask, Some(Ask::Vote(vote)) if vote.token == "very-secret-token"));
    let log = audited(&fleet.pool, "votifier.test").await;
    assert_eq!(log.len(), 2, "{log:?}");
    assert_eq!(log[0]["actor_id"], json!(owner.id));
    assert_eq!(log[0]["details"]["extension"], "asking");
    assert!(!json!(log).to_string().contains("very-secret-token"));

    // Ports are TCP and UDP together; a protocol asks for its own.
    sqlx::query("DELETE FROM allocations WHERE server_id = $1 AND protocol = 'udp'")
        .bind(server)
        .execute(&fleet.pool)
        .await
        .expect("deleted");
    let answer = asked(
        &fleet,
        &owner,
        server,
        "asking",
        &query("bedrock", Value::Null),
    )
    .await;
    assert_eq!(code(&answer), "validation_failed", "{answer}");

    node.report(server, State::Offline).await;
    settle().await;
    for input in &both {
        let answer = asked(&fleet, &owner, server, "asking", input).await;
        assert_eq!(code(&answer), "conflict", "{input}: {answer}");
        assert_eq!(answer["error"]["message"], "The server is not running.");
    }
}
