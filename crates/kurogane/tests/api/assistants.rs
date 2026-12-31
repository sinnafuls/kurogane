//! The redacted console and files, and `kurogane-mcp` with a limited key against the panel,
//! from `docs/api/assistants.md`.

use axum::http::Method;
use kurogane_db::PgPool;
use kurogane_mcp::Assistant;
use kurogane_proto::v1::{
    ConsoleBatch, ConsoleLine, ConsoleSource, PowerAction, command::Action, node_message::Message,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{databases::dead_host, filenode::*, people::*, socket, support::*, templates};

const HIDDEN_VALUE: &str = "hidden-setting-value";
const DATABASE_PASSWORD: &str = "Zq81ndPw73kf";

struct Setup {
    world: World,
    web: socket::Web,
    /// Of a template with a hidden setting, and with a database.
    server: Uuid,
    database: Uuid,
}

async fn setup(pool: &PgPool) -> Setup {
    let world = World::new(pool).await;
    world.node.script(|script| script.tree = true);
    let fleet = &world.fleet;
    let mut template = templates::tiny();
    template["capabilities"] = json!(["minecraft-java"]);
    let template = templates::add(fleet, &template).await["template"]["id"].clone();
    let mut body = templates::server_of(fleet, world.node.id, &template, "tiny").await;
    body["variables"] = json!({ "TOKEN": HIDDEN_VALUE });
    let server = world.node.server_from(fleet, &body).await;
    fleet.set_owner(server, &world.owner).await;

    let host = dead_host(fleet, "db", None).await;
    let database = Uuid::now_v7();
    let sealed = fleet
        .state
        .secret_key()
        .expect("key")
        .seal(database, DATABASE_PASSWORD.as_bytes())
        .expect("sealed");
    sqlx::query(
        "INSERT INTO databases (id, server_id, host_id, name, username, password, connect_from, \
                                status) \
         VALUES ($1, $2, $3, 'd', 'u', $4, '%', 'ready')",
    )
    .bind(database)
    .bind(server)
    .bind(host)
    .bind(sealed)
    .execute(&fleet.pool)
    .await
    .expect("insert a database");

    let web = socket::listen(fleet).await;
    Setup {
        world,
        web,
        server,
        database,
    }
}

impl Setup {
    /// The program with a new key of the owner's that has these permissions.
    async fn assistant(&self, permissions: &[&str], allow_actions: bool) -> (Assistant, String) {
        let mut body = key_body(permissions);
        body["server_ids"] = json!([self.server]);
        let key = make_key(&self.world.fleet, &self.world.owner, &body)
            .await
            .key;
        let url = format!("http://{}", self.web.address);
        let assistant = Assistant::new(&url, &key, allow_actions).expect("good");
        (assistant, key)
    }

    /// Prints console lines and waits until the panel has them.
    async fn print(&self, texts: &[&str]) {
        let lines = texts
            .iter()
            .zip(1..)
            .map(|(text, seq)| ConsoleLine {
                seq,
                at_ms: 1_800_000_000_000,
                source: ConsoleSource::Server.into(),
                text: (*text).to_owned(),
            })
            .collect();
        let batch = ConsoleBatch {
            server_id: self.server.to_string(),
            lines,
        };
        self.world.node.send(Message::Console(batch)).await;
        let hub = &self.world.fleet.state.hub;
        for _ in 0..500 {
            if hub.recent_lines(self.server, 500).len() >= texts.len() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the lines did not arrive");
    }

    async fn get(&self, rest: &str) -> Reply {
        let path = format!("/servers/{}/redacted{rest}", self.server);
        self.world.fleet.get(&self.world.owner, &path).await
    }

    fn inputs(&self) -> Vec<String> {
        let seen = self.world.node.seen.lock().expect("seen");
        seen.commands
            .iter()
            .filter_map(|command| match &command.action {
                Some(Action::Input(text)) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }
}

/// What a tool answered: whether it failed, and all its text.
async fn tool(assistant: &Assistant, name: &str, arguments: Value) -> (bool, String) {
    let line = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": arguments } });
    let answer = assistant
        .answer(line.to_string().as_bytes())
        .await
        .expect("an answer");
    let answer: Value = serde_json::from_str(&answer).expect("JSON");
    let result = &answer["result"];
    let text = result["content"]
        .as_array()
        .unwrap_or_else(|| panic!("no content: {answer}"))
        .iter()
        .map(|block| block["text"].as_str().expect("text"))
        .collect::<Vec<_>>()
        .join("\n");
    (result["isError"] == true, text)
}

fn assert_hidden(text: &str) {
    for secret in [
        HIDDEN_VALUE,
        DATABASE_PASSWORD,
        "84.1.2.3",
        "anna@example.com",
    ] {
        assert!(!text.contains(secret), "{secret} is shown: {text}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_console_and_files_have_secrets_hidden(pool: PgPool) {
    let t = setup(&pool).await;
    let secrets = format!(
        "token={HIDDEN_VALUE} db {DATABASE_PASSWORD} from 84.1.2.3 by anna@example.com \x1b[0mend"
    );
    t.print(&["first", &secrets]).await;
    let node = &t.world.node;
    node.put("logs/latest.log", format!("first\n{secrets}\n"));
    node.put("plugins/a.yml", format!("{secrets}\n"));
    node.put("world.dat", vec![0x1f, 0x8b, 0, 0xff]);
    node.put(
        "big.log",
        format!("{}{secrets}\n", "old line\n".repeat(40_000)),
    );
    node.put(
        "big.txt",
        format!("{secrets}\n{}", "new line\n".repeat(40_000)),
    );

    let reply = t.get("/console").await;
    let console = assert_status(&reply, 200).json();
    assert_eq!(console["lines"][0]["text"], "first");
    assert_eq!(console["lines"][1]["seq"], 2);
    assert_hidden(&reply.text());
    let one = t.get("/console?lines=1").await.json();
    assert_eq!(one["lines"].as_array().expect("lines").len(), 1);
    assert_eq!(one["lines"][0]["seq"], 2);
    for wrong in ["0", "501", "x", "-1"] {
        let reply = t.get(&format!("/console?lines={wrong}")).await;
        assert_invalid_fields(&reply, &["lines"]);
    }

    let file = async |path: &str| t.get(&format!("/file?path={}", encode(path))).await;
    for path in ["/logs/latest.log", "/plugins/a.yml"] {
        let reply = file(path).await;
        let found = assert_status(&reply, 200).json();
        assert_eq!(found["path"], path);
        assert_eq!(found["cut"], false);
        assert!(found["text"].as_str().expect("text").contains("end\n"));
        assert_hidden(&reply.text());
    }
    // The end of a log, the beginning of anything else, and whole lines only.
    for (path, first, last) in [
        ("/big.log", "old line\n", "end\n"),
        ("/big.txt", "token=[hidden]", "new line\n"),
    ] {
        let reply = file(path).await;
        let found = assert_status(&reply, 200).json();
        let text = found["text"].as_str().expect("text");
        assert_eq!(found["cut"], true);
        assert!(text.len() <= 256 * 1024, "{}", text.len());
        assert!(text.starts_with(first) && text.ends_with(last), "{path}");
        assert_hidden(&reply.text());
    }
    assert_invalid_fields(&file("/world.dat").await, &["path"]);
    assert_invalid_fields(&file("/../x").await, &["path"]);
    assert_problem(&file("/gone.txt").await, 404, "not_found");
    assert_problem(&file("/plugins").await, 409, "conflict");

    // A database password that was lost cannot be hidden, so nothing is shown.
    sqlx::query("UPDATE databases SET password = NULL WHERE id = $1")
        .bind(t.database)
        .execute(&t.world.fleet.pool)
        .await
        .expect("lose it");
    for rest in ["/console", "/file?path=%2Fplugins%2Fa.yml"] {
        let reply = t.get(rest).await;
        assert_problem(&reply, 503, "unavailable");
        assert!(!reply.text().contains("end"), "{reply:?}");
    }
    let (assistant, _) = t.assistant(&["console.read", "files.read"], false).await;
    let server = t.server.to_string();
    for (name, arguments) in [
        ("read_console", json!({ "server": server })),
        (
            "read_file",
            json!({ "server": server, "path": "/plugins/a.yml" }),
        ),
    ] {
        let (failed, text) = tool(&assistant, name, arguments).await;
        assert!(failed && !text.contains("end"), "{name}: {text}");
    }

    // One that cannot be opened is no better.
    sqlx::query("UPDATE databases SET password = '\\x0100'::bytea WHERE id = $1")
        .bind(t.database)
        .execute(&t.world.fleet.pool)
        .await
        .expect("spoil it");
    assert_problem(&t.get("/console").await, 503, "unavailable");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_assistants_program_can_do_only_what_its_key_can(pool: PgPool) {
    let t = setup(&pool).await;
    t.print(&[&format!("hello {HIDDEN_VALUE}")]).await;
    let node = &t.world.node;
    node.put("notes.txt", format!("password is {DATABASE_PASSWORD}\n"));
    node.put(
        "crash-reports/crash-1.txt",
        format!(
            "---- Minecraft Crash Report ----\nDescription: {HIDDEN_VALUE}\n\n\
             java.lang.NullPointerException: {DATABASE_PASSWORD}\n\tat a.B.c(B.java:1)\n"
        ),
    );
    let id = t.server.to_string();
    let other = t.world.server.to_string();
    let notes = json!({ "server": id, "path": "/notes.txt" });
    let report = json!({ "server": id, "path": "/crash-reports/crash-1.txt" });
    let power = json!({ "server": id, "action": "stop" });
    let command = json!({ "server": id, "command": "say hi" });

    // A key that may only read the console.
    let (assistant, key) = t.assistant(&["console.read"], true).await;
    let (failed, listed) = tool(&assistant, "list_servers", json!({})).await;
    assert!(!failed && listed.contains(&id), "{listed}");
    assert!(
        !listed.contains(&other) && !listed.contains(&key),
        "{listed}"
    );
    let (failed, text) = tool(&assistant, "read_console", json!({ "server": "tiny" })).await;
    assert!(!failed && text.contains("hello [hidden]"), "{text}");
    assert_hidden(&text);
    for (name, arguments) in [
        ("read_file", notes.clone()),
        ("list_files", json!({ "server": id })),
        ("list_crashes", json!({ "server": id })),
        ("get_crash", report.clone()),
        ("power", power.clone()),
        ("send_command", command.clone()),
        ("create_backup", json!({ "server": id })),
        ("get_server", json!({ "server": other })),
    ] {
        let (failed, text) = tool(&assistant, name, arguments).await;
        assert!(failed, "{name} with console.read alone: {text}");
        assert!(text.contains("not"), "{name}: {text}");
    }
    assert!(t.inputs().is_empty());

    let (assistant, _) = t
        .assistant(
            &[
                "console.read",
                "console.write",
                "files.read",
                "power.stop",
                "backups.create",
            ],
            true,
        )
        .await;
    for (name, arguments) in [
        ("get_server", json!({ "server": id })),
        ("usage_history", json!({ "server": id, "range": "week" })),
        ("list_files", json!({ "server": id })),
        ("read_file", notes),
        ("list_crashes", json!({ "server": id })),
        ("get_crash", report),
        ("create_backup", json!({ "server": id, "name": "before" })),
        ("send_command", command),
        ("power", power),
    ] {
        let (failed, text) = tool(&assistant, name, arguments).await;
        assert!(!failed, "{name}: {text}");
        assert_hidden(&text);
    }
    assert_eq!(t.inputs(), ["say hi"]);
    let stop = Action::Power(PowerAction::Stop.into());
    t.world
        .node
        .until("a stop", |seen| {
            let mut commands = seen.commands.iter();
            commands
                .any(|command| command.action.as_ref() == Some(&stop))
                .then_some(())
        })
        .await;

    // A key that was revoked is refused from then on.
    let (assistant, _) = t.assistant(&["console.read"], false).await;
    sqlx::query("DELETE FROM api_keys")
        .execute(&t.world.fleet.pool)
        .await
        .expect("revoke");
    let (failed, text) = tool(&assistant, "list_servers", json!({})).await;
    assert!(failed && text.contains("does not accept"), "{text}");
    let call = Call::new(
        Method::GET,
        &format!("/api/v1/servers/{id}/redacted/console"),
    );
    assert_problem(
        &t.world.fleet.panel.send(call).await,
        401,
        "unauthenticated",
    );
}
