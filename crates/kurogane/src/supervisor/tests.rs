use kurogane_core::api::{Limits, ServerState as Shown, SocketMessage};
use kurogane_db::{
    PgPool,
    servers::{self, Desired, NewServer},
};
use kurogane_proto::v1::{
    CommandOutcome, PowerAction, ServerState, ServerStatus, command::Action, node_message,
};
use kurogane_template::BUNDLED;
use uuid::Uuid;

use crate::api::servers::testing::{FakeNode, Panel, agreeable, status, until};

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_second_start_knows_the_servers_and_adds_no_template_version(db: PgPool) {
    let first = Panel::new(&db).await;
    let user = first.user("admin", true).await;
    let node = first.node("one", 25565).await;
    let server = first.server(&user, node, "offline", "offline").await;
    let second = Panel::new(&db).await;
    assert!(second.state.hub.subscribe(server).is_some());
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM templates")
        .fetch_one(&db)
        .await
        .expect("count");
    // One version of each bundled template.
    assert_eq!(versions, BUNDLED.len() as i64);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn connecting_starts_and_stops_only_what_was_asked_for(db: PgPool) {
    let panel = Panel::new(&db).await;
    let user = panel.user("admin", true).await;
    // (stored, wished, reported, commands)
    let cases: [(&str, &str, Option<ServerState>, &[&str]); 12] = [
        (
            "offline",
            "running",
            Some(ServerState::Offline),
            &["apply", "start"],
        ),
        ("running", "running", None, &["apply", "start"]),
        ("crashed", "running", Some(ServerState::Offline), &["apply"]),
        ("running", "running", Some(ServerState::Crashed), &["apply"]),
        ("offline", "offline", Some(ServerState::Offline), &["apply"]),
        // A stop that was lost.
        (
            "offline",
            "offline",
            Some(ServerState::Running),
            &["apply", "stop"],
        ),
        (
            "running",
            "offline",
            Some(ServerState::Starting),
            &["apply", "stop"],
        ),
        (
            "running",
            "offline",
            Some(ServerState::Stopping),
            &["apply"],
        ),
        ("crashed", "offline", Some(ServerState::Crashed), &["apply"]),
        ("running", "running", Some(ServerState::Running), &["apply"]),
        (
            "offline",
            "running",
            Some(ServerState::Starting),
            &["apply"],
        ),
        (
            "offline",
            "deleted",
            Some(ServerState::Offline),
            &["delete"],
        ),
    ];
    for (index, (stored, wished, reported, commands)) in cases.into_iter().enumerate() {
        let node = panel.node(&format!("node{index}"), 25565).await;
        let server = panel.server(&user, node, stored, wished).await;
        let held = reported.map(|state| status(server, state));
        let mut fake = FakeNode::connect(&panel, node, held.into_iter().collect()).await;
        fake.expect(commands).await;
        fake.quiet().await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_install_always_ends_after_a_restart(db: PgPool) {
    let panel = Panel::new(&db).await;
    let user = panel.user("admin", true).await;
    let cases = [
        (Some(ServerState::InstallFailed), "failed", "install_failed"),
        (Some(ServerState::Created), "failed", "install_failed"),
        (None, "failed", "install_failed"),
        (Some(ServerState::Offline), "succeeded", "offline"),
        (Some(ServerState::Installing), "running", "installing"),
    ];
    for (index, (reported, job_ends, state_ends)) in cases.into_iter().enumerate() {
        let node = panel.node(&format!("node{index}"), 25565).await;
        let server = panel.server(&user, node, "installing", "running").await;
        let job = panel.job(server, "install", "running").await;
        let held = reported.map(|state| status(server, state));
        let mut fake = FakeNode::connect(&panel, node, held.into_iter().collect()).await;
        panel.job_becomes(job, job_ends).await;
        panel.observed_becomes(server, state_ends).await;
        match job_ends {
            "succeeded" => fake.expect(&["apply", "start"]).await,
            "failed" => fake.expect(&["apply"]).await,
            _ => {}
        }
        fake.quiet().await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_reinstall_that_was_never_sent_is_sent_on_connecting(db: PgPool) {
    let panel = Panel::new(&db).await;
    let user = panel.user("admin", true).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&user, node, "install_failed", "running").await;
    let job = panel.job(server, "reinstall", "pending").await;
    let held = vec![status(server, ServerState::InstallFailed)];
    let mut fake = FakeNode::connect(&panel, node, held).await;
    fake.expect(&["apply", "install"]).await;
    assert_eq!(panel.job_status(job).await, "pending");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_refused_install_fails_and_can_be_run_again(db: PgPool) {
    let panel = Panel::new(&db).await;
    let user = panel.user("admin", true).await;
    let node = panel.node("one", 25566).await;
    let fake = FakeNode::connect(&panel, node, vec![]).await;
    fake.answers(|action| match action {
        Action::Install(_) => Some(CommandOutcome::Failed),
        other => agreeable(other),
    });
    let reply = panel
        .post("/api/v1/servers", &user, panel.create_body(node).await)
        .await;
    reply.ok(202);
    let (server, job) = (reply.id("/server/id"), reply.id("/job/id"));
    panel.job_becomes(job, "failed").await;
    assert_eq!(panel.observed(server).await, "install_failed");
    panel.reinstall(server, &user, "world").await.ok(202);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn reports_out_of_order_or_impossible_do_no_harm(db: PgPool) {
    let panel = Panel::new(&db).await;
    let user = panel.user("admin", true).await;
    let node = panel.node("one", 25566).await;
    let server = panel.server(&user, node, "offline", "running").await;
    let job = panel.job(server, "reinstall", "pending").await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    fake.expect(&["apply", "install"]).await;
    let mut feed = panel.state.hub.subscribe(server).expect("feed");

    // How the server was before the install reached the node: no outcome yet.
    fake.report(server, ServerState::InstallFailed).await;
    fake.report(server, ServerState::Offline).await;
    fake.report(server, ServerState::Created).await;
    for state in [0, 99, -1] {
        fake.send(node_message::Message::Status(ServerStatus {
            state,
            ..status(server, ServerState::Running)
        }))
        .await;
    }
    fake.report(server, ServerState::Installing).await;
    panel.job_becomes(job, "running").await;
    assert_eq!(panel.observed(server).await, "installing");
    fake.quiet().await;

    fake.send(node_message::Message::Status(ServerStatus {
        changed_at_ms: i64::MAX,
        started_at_ms: Some(i64::MIN),
        exit_code: Some(i64::MIN),
        problem: format!("bad\0\n{}", "x".repeat(10_000)),
        ..status(server, ServerState::InstallFailed)
    }))
    .await;
    panel.job_becomes(job, "failed").await;
    let problem = panel
        .text("SELECT problem FROM servers WHERE id = $1", server)
        .await;
    assert!(problem.starts_with("bad"), "{problem}");
    assert_eq!(problem.len(), 500);
    let honest: bool =
        sqlx::query_scalar("SELECT state_changed_at <= now() AND started_at IS NULL FROM servers")
            .fetch_one(&db)
            .await
            .expect("times");
    assert!(honest);

    // A report about a server that was never there is dropped.
    fake.report(Uuid::now_v7(), ServerState::Running).await;
    let mut states = Vec::new();
    until(async || {
        while let Ok(message) = feed.try_recv() {
            if let SocketMessage::State(state) = message {
                states.push(state.state);
            }
        }
        states.last() == Some(&Shown::InstallFailed)
    })
    .await;

    panel.state.hub.disconnect(node).await;
    until(async || {
        matches!(
            feed.try_recv(),
            Ok(SocketMessage::State(state)) if state.state == Shown::Unknown
        )
    })
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_the_hub_never_heard_of_is_still_installed(db: PgPool) {
    let panel = Panel::new(&db).await;
    let user = panel.user("admin", true).await;
    let node = panel.node("one", 25565).await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    // As left by a create request that was dropped right after its transaction.
    let (server_id, job_id) = (Uuid::now_v7(), Uuid::now_v7());
    let variables = [("EULA".to_owned(), "true".to_owned())];
    let new = NewServer {
        id: server_id,
        job_id,
        name: "world",
        owner_id: user.id,
        node_id: node,
        template_id: panel.template().await,
        image: "ghcr.io/pterodactyl/yolks:java_25",
        limits: Limits {
            memory_bytes: 1 << 30,
            cpu_percent: 100,
            disk_bytes: 1 << 30,
        },
        process_limit: 512,
        port: None,
        variables: &variables,
        key: None,
        by_owner: false,
    };
    servers::create(
        &db,
        &new,
        &kurogane_db::audit::Note::server(
            &kurogane_db::audit::Actor::system(),
            "server.create",
            None,
            new.id,
            new.name,
        ),
    )
    .await
    .expect("stored");
    super::drive(&panel.state, server_id);
    fake.expect(&["apply", "install"]).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_suspended_server_is_not_started_by_itself(db: PgPool) {
    let panel = Panel::new(&db).await;
    let user = panel.user("admin", true).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&user, node, "offline", "running").await;
    sqlx::query("UPDATE servers SET suspended = true")
        .execute(&db)
        .await
        .expect("suspended");
    let held = vec![status(server, ServerState::Offline)];
    let mut fake = FakeNode::connect(&panel, node, held).await;
    fake.expect(&["apply"]).await;
    fake.quiet().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_kill_overtakes_a_start_the_panel_had_decided_on(db: PgPool) {
    let panel = Panel::new(&db).await;
    let user = panel.user("admin", true).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&user, node, "offline", "running").await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    fake.expect(&["apply", "start"]).await;

    // As `reconcile` and `start_installed` take it, before they read the wish.
    let decided = super::Ticket::take(server).await;
    let kill = super::Ticket::take(server).await;
    kill.power(
        &panel.state,
        PowerAction::Kill,
        Some(Desired::Offline),
        false,
        None,
    )
    .await
    .expect("stored");
    let sent = decided
        .power(&panel.state, PowerAction::Start, None, false, None)
        .await
        .expect("nothing to store");
    assert!(sent.is_none());
    fake.expect(&["kill"]).await;
    fake.quiet().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_accepted_install_is_sent_again_only_once_it_is_lost(db: PgPool) {
    let panel = Panel::new(&db).await;
    let user = panel.user("admin", true).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&user, node, "install_failed", "running").await;
    let job = panel.job(server, "reinstall", "pending").await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    fake.expect(&["apply", "install"]).await;
    super::drive(&panel.state, server);
    let mut again = FakeNode::connect(&panel, node, vec![]).await;
    again.quiet().await;
    super::work::age_install(job);
    super::drive(&panel.state, server);
    again.expect(&["apply", "install"]).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_late_reconcile_leaves_a_finished_job_alone(db: PgPool) {
    let panel = Panel::new(&db).await;
    let user = panel.user("admin", true).await;
    let node = panel.node("one", 25565).await;
    let server = panel.server(&user, node, "offline", "running").await;
    let job = panel.job(server, "reinstall", "pending").await;
    let mut feed = panel.state.hub.subscribe(server).expect("known");
    // Holds `reconcile` back until the job is over.
    let held = super::work::lock(server).await;
    let mut fake = FakeNode::connect(&panel, node, vec![]).await;
    feed.recv().await.expect("the connection is being handled");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    servers::finish_job(&db, job, None).await.expect("finished");
    drop(held);
    fake.quiet().await;
}
