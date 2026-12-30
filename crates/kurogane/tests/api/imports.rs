//! Replacing a server's files with those of another host, from `docs/api/more-tools.md`. The
//! node is a fake, which keeps what it was asked.

use axum::http::Method;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{ImportFiles, backup_request::Operation};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{databases::Log, filenode::*, fleet::*, people::assert_status, support::*};

const PASSWORD: &str = "correct-horse-9f3a1c-battery";

async fn stopped(pool: &PgPool) -> World {
    let world = World::new(pool).await;
    let (fleet, server) = (&world.fleet, world.server);
    assert_status(&fleet.power(&world.owner, server, "stop").await, 202);
    world.node.report(server, State::Offline).await;
    fleet.server_state(server, "offline").await;
    world
}

fn body() -> Value {
    json!({ "host": "10.0.0.7", "port": 2022, "username": "old.1", "password": PASSWORD,
            "directory": "/srv", "fingerprint": HOST_KEY, "name": "smp" })
}

async fn post(world: &World, user: &User, action: &str, body: &Value) -> Reply {
    let path = format!("/servers/{}/import{action}", world.server);
    world.fleet.post(user, &path, body).await
}

fn asked(world: &World) -> Vec<ImportFiles> {
    let seen = world.node.seen.lock().expect("seen");
    seen.backups
        .iter()
        .filter_map(|request| match &request.operation {
            Some(Operation::Import(import)) => Some(import.clone()),
            _ => None,
        })
        .collect()
}

async fn state_of(world: &World) -> (String, String) {
    sqlx::query_as("SELECT desired_state, observed_state FROM servers WHERE id = $1")
        .bind(world.server)
        .fetch_one(&world.fleet.pool)
        .await
        .expect("the server")
}

/// Every row of every table, as text.
async fn database(pool: &PgPool) -> String {
    sqlx::query_scalar(
        "SELECT string_agg(query_to_xml(format('SELECT * FROM %I', tablename), true, false, '')\
             ::text, '') FROM pg_tables WHERE schemaname = 'public'",
    )
    .fetch_one(pool)
    .await
    .expect("the database")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_an_admin_may_have_a_private_address_read(pool: PgPool) {
    let world = stopped(&pool).await;
    for (user, private) in [(&world.owner, false), (&world.fleet.admin, true)] {
        let check = json!({ "host": "10.0.0.7", "port": 2022 });
        let reply = post(&world, user, "/check", &check).await;
        assert_eq!(reply.status, 200, "{reply:?}");
        assert_eq!(reply.json(), json!({ "fingerprint": HOST_KEY }));
        let seen = world.node.seen.lock().expect("seen").host_keys.pop();
        assert_eq!(seen.expect("asked").private_allowed, private);

        let reply = post(&world, user, "", &body()).await;
        let job = uuid(&assert_status(&reply, 202).json()["job"]["id"]);
        let import = asked(&world).pop().expect("sent");
        assert_eq!(import.private_allowed, private);
        assert_eq!(
            (&import.host[..], import.port, &import.directory[..]),
            ("10.0.0.7", 2022, "/srv")
        );
        world.node.job(job, world.server, 100, true, "").await;
        world.fleet.job_status(job, "succeeded").await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_import_holds_the_server_and_a_failed_one_leaves_its_status(pool: PgPool) {
    let world = stopped(&pool).await;
    let (fleet, server, owner) = (&world.fleet, world.server, &world.owner);
    let cancel = async || {
        let path = format!("/servers/{server}/import/cancel");
        fleet.request(Method::POST, &path, Some(owner), None).await
    };
    assert_problem(&cancel().await, 409, "conflict");

    for cancelled in [false, true] {
        let before = state_of(&world).await;
        let reply = post(&world, owner, "", &body()).await;
        let job = uuid(&assert_status(&reply, 202).json()["job"]["id"]);
        for action in ["start", "restart"] {
            assert_problem(&fleet.power(owner, server, action).await, 409, "conflict");
        }
        assert_problem(&world.put("/a.txt", b"late").await, 409, "conflict");
        assert_problem(&post(&world, owner, "", &body()).await, 409, "conflict");
        if cancelled {
            assert_status(&cancel().await, 202);
            let sent = world.node.backup_request("cancel", 1).await;
            assert!(matches!(
                sent.operation,
                Some(Operation::Cancel(cancel)) if cancel.backup_id == job.to_string()
            ));
        }
        world.node.job(job, server, 40, true, "It stopped.").await;
        fleet.job_status(job, "failed").await;
        assert_eq!(state_of(&world).await, before);
    }

    // A running server is not imported into.
    assert_status(&fleet.power(owner, server, "start").await, 202);
    world.node.report(server, State::Running).await;
    fleet.server_state(server, "running").await;
    assert_problem(&post(&world, owner, "", &body()).await, 409, "conflict");
    assert_eq!(asked(&world).len(), 2);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_an_import_is_asked_with_is_checked_and_checks_are_limited(pool: PgPool) {
    let world = stopped(&pool).await;
    for (name, value) in [
        ("name", json!("other")),
        ("host", json!("a b")),
        ("port", json!(0)),
        ("username", json!("")),
        ("password", json!("x".repeat(1025))),
        ("directory", json!("srv")),
        ("fingerprint", json!("abc")),
    ] {
        let mut wrong = body();
        wrong[name] = value;
        let reply = post(&world, &world.owner, "", &wrong).await;
        assert_eq!(reply.status, 422, "{name}: {reply:?}");
    }
    assert!(asked(&world).is_empty());

    let check = json!({ "host": "example.com", "port": 22 });
    let mut last = None;
    for _ in 0..60 {
        let reply = post(&world, &world.owner, "/check", &check).await;
        let status = reply.status;
        last = Some(status);
        if status != 200 {
            break;
        }
    }
    assert_eq!(last.map(|status| status.as_u16()), Some(429));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_import_password_is_nowhere_but_in_what_the_node_is_sent(pool: PgPool) {
    let log = Log::default();
    let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let _logging = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(log.clone())
            .finish(),
    );
    let world = stopped(&pool).await;
    let (fleet, server, owner) = (&world.fleet, world.server, &world.owner);
    let mut answers = Vec::new();
    // Refused as input, refused by the node, and failed on the way.
    let mut wrong = body();
    wrong["port"] = json!(PASSWORD);
    answers.push(post(&world, owner, "", &wrong).await);
    let mut wrong = body();
    wrong["name"] = json!("other");
    answers.push(post(&world, owner, "", &wrong).await);
    world.node.script(|script| {
        script
            .outcomes
            .insert("import", kurogane_proto::v1::FileOutcome::Failed);
    });
    answers.push(post(&world, owner, "", &body()).await);
    world.node.script(|script| script.outcomes.clear());
    let reply = post(&world, owner, "", &body()).await;
    let job: Uuid = uuid(&assert_status(&reply, 202).json()["job"]["id"]);
    answers.push(reply);
    world
        .node
        .job(job, server, 9, true, "No such folder.")
        .await;
    fleet.job_status(job, "failed").await;
    answers.push(fleet.get(owner, &format!("/jobs/{job}")).await);

    assert!(asked(&world).iter().any(|sent| sent.password == PASSWORD));
    for answer in answers {
        let text = String::from_utf8_lossy(&answer.body).into_owned();
        assert!(!text.contains(PASSWORD), "{text}");
    }
    let stored = database(&pool).await;
    assert!(stored.contains("server.import"), "the dump holds the log");
    assert!(!stored.contains(PASSWORD));
    let logged = log.0.lock().expect("log").clone();
    assert!(!logged.is_empty(), "something was logged");
    assert!(!String::from_utf8_lossy(&logged).contains(PASSWORD));
}
