//! Moving a server between two nodes, from `docs/api/moves.md` and `docs/nodes.md`. Both nodes are
//! fakes: they keep archives in memory and say what the test tells them to.

use std::time::Duration;

use kurogane::{AppState, hub::CommandError};
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{
    BackupMade, BackupPlace, FileOutcome, PowerAction, backup_request::Operation, command::Action,
    file_request,
};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use crate::{
    backups::*, filenode::*, fleet::*, gateway::*, people::assert_status, servers::settle,
    support::*,
};

/// The primary port of the only server in a [`World`].
const PORT: u16 = FIRST_PORT;

/// A stopped server on `world.node`, and a second node with the same ports.
pub struct Two {
    pub world: World,
    pub paris: FileNode,
}

impl Two {
    pub async fn new(pool: &PgPool) -> Self {
        let world = World::new(pool).await;
        let paris = FileNode::join(&world.fleet, world.port, "paris-01").await;
        world.fleet.allocate(paris.id, "25640-25649").await;
        // A node asked to delete what it does not hold, or no longer holds.
        paris.script(|script| script.deleted = true);
        let two = Self { world, paris };
        two.stop().await;
        two
    }

    pub fn server(&self) -> Uuid {
        self.world.server
    }

    pub fn london(&self) -> &FileNode {
        &self.world.node
    }

    async fn stop(&self) {
        let world = &self.world;
        let reply = world.fleet.power(&world.owner, world.server, "stop").await;
        assert_status(&reply, 202);
        world.node.report(world.server, State::Stopping).await;
        world.node.report(world.server, State::Offline).await;
        world.fleet.server_state(world.server, "offline").await;
    }

    async fn ask(&self, node: Uuid, port: Option<u16>) -> Reply {
        let fleet = &self.world.fleet;
        let path = format!("/servers/{}/move", self.server());
        let mut body = json!({ "node_id": node });
        if let Some(port) = port {
            body["port"] = json!(port);
        }
        fleet.post(&fleet.admin, &path, &body).await
    }

    /// Waits until a reader that has seen `after` gets exactly these lines.
    async fn console_after(&self, after: u64, wanted: &[u64]) {
        let hub = &self.world.fleet.state.hub;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let mut reader = hub
                .read_console(self.server(), Some(after))
                .expect("a console");
            let chunk = hub.next_lines(&mut reader, 100);
            let seqs: Vec<u64> = chunk.lines.iter().map(|line| line.seq).collect();
            if seqs == wanted && chunk.skipped == 0 {
                return;
            }
            assert!(Instant::now() < deadline, "{seqs:?} after {after}");
            sleep(Duration::from_millis(20)).await;
        }
    }

    async fn cancel(&self) -> Reply {
        let fleet = &self.world.fleet;
        let path = format!("/servers/{}/move/cancel", self.server());
        fleet.post(&fleet.admin, &path, &json!({})).await
    }

    /// Asks for a move to `to`, and waits for `from` to be asked to pack.
    pub async fn begin(&self, from: &FileNode, to: &FileNode) -> Uuid {
        let body = assert_status(&self.ask(to.id, None).await, 202).json();
        assert_eq!(body["job"]["kind"], "move", "{body}");
        let job = uuid(&body["job"]["id"]);
        let request = from
            .until("the archive to be asked for", |seen| {
                seen.backups
                    .iter()
                    .find(|request| request.id == job.to_string())
                    .cloned()
            })
            .await;
        match request.operation {
            Some(Operation::Create(create)) => {
                assert!(create.moving, "the node has to fence the files");
                assert_eq!(create.place(), BackupPlace::Node);
            }
            other => panic!("{other:?}"),
        }
        job
    }

    pub async fn packed(&self, from: &FileNode, job: Uuid, data: &[u8]) {
        from.put(&job.to_string(), data.to_vec());
        from.made(job, self.server(), made(data, Vec::new())).await;
    }

    /// Waits for `to` to be asked to unpack the archive, and says that it did.
    pub async fn restored(&self, to: &FileNode, job: Uuid, data: &[u8]) {
        let request = restore_asked(to, job).await;
        match request {
            Operation::Restore(restore) => {
                assert_eq!(restore.backup_id, job.to_string());
                assert_eq!(restore.size_bytes, data.len() as u64);
                assert_eq!(restore.sha256, made(data, Vec::new()).sha256);
            }
            other => panic!("{other:?}"),
        }
        to.job(job, self.server(), 100, true, "").await;
    }

    pub async fn job(&self, job: Uuid, status: &str) -> Value {
        self.world.fleet.job_status(job, status).await
    }

    pub async fn node_of(&self) -> Uuid {
        sqlx::query_scalar("SELECT node_id FROM servers WHERE id = $1")
            .bind(self.server())
            .fetch_one(&self.world.fleet.pool)
            .await
            .expect("the server's node")
    }

    /// Every allocation that is the server's or held for a move.
    pub async fn ports(&self) -> Vec<(Uuid, i32, String, bool, bool, String)> {
        sqlx::query_as(
            "SELECT node_id, port, protocol, is_primary, move_id IS NOT NULL, note FROM allocations \
             WHERE server_id = $1 OR move_id IS NOT NULL ORDER BY node_id, port, protocol",
        )
        .bind(self.server())
        .fetch_all(&self.world.fleet.pool)
        .await
        .expect("the ports")
    }

    pub async fn leftovers(&self) -> i64 {
        self.world.fleet.count("node_leftovers").await
    }

    pub async fn until_nothing_is_left(&self) {
        let deadline = Instant::now() + 3 * SOON;
        while self.leftovers().await > 0 {
            assert!(Instant::now() < deadline, "leftovers stay");
            sleep(Duration::from_millis(20)).await;
        }
    }

    /// After a move that did not happen: the server is as before, and starts at once.
    pub async fn untouched(&self, ports: &[(Uuid, i32, String, bool, bool, String)]) {
        let fleet = &self.world.fleet;
        assert_eq!(self.node_of().await, self.london().id);
        assert_eq!(self.ports().await, ports);
        let before = count(self.london(), "start");
        let reply = fleet.power(&self.world.owner, self.server(), "start").await;
        assert_status(&reply, 202);
        assert_eq!(count(self.london(), "start"), before + 1);
        assert_eq!(count(self.london(), "delete"), 0, "nothing was deleted");
        assert_eq!(count(&self.paris, "start"), 0);
        self.london().report(self.server(), State::Running).await;
        fleet.server_state(self.server(), "running").await;
        self.stop().await;
    }
}

pub async fn restore_asked(node: &FileNode, job: Uuid) -> Operation {
    node.until("the archive to be unpacked", |seen| {
        seen.backups
            .iter()
            .filter(|request| request.id == job.to_string())
            .find_map(|request| match &request.operation {
                Some(restore @ Operation::Restore(_)) => Some(restore.clone()),
                _ => None,
            })
    })
    .await
}

pub fn count(node: &FileNode, wanted: &str) -> usize {
    let seen = node.seen.lock().expect("seen");
    seen.commands
        .iter()
        .filter(|command| kind(command) == wanted)
        .count()
}

/// What `node` was told to remove of its backups, by ID.
fn removed(node: &FileNode) -> Vec<String> {
    let seen = node.seen.lock().expect("seen");
    seen.backups
        .iter()
        .filter_map(|request| match &request.operation {
            Some(Operation::Remove(remove)) => Some(remove.backup_id.clone()),
            _ => None,
        })
        .collect()
}

fn memory_of(node: &FileNode) -> Option<u64> {
    let seen = node.seen.lock().expect("seen");
    let spec = seen
        .commands
        .iter()
        .rev()
        .find_map(|command| match &command.action {
            Some(Action::Apply(spec)) => Some(spec.clone()),
            _ => None,
        });
    spec.and_then(|spec| spec.limits)
        .map(|limits| limits.memory_bytes)
}

/// What a request that looked for open jobs just before a move began would still send.
async fn nothing_gets_through(two: &Two) {
    let hub = &two.world.fleet.state.hub;
    let refused = |result: Result<(), CommandError>| {
        assert!(
            matches!(result, Err(CommandError::Refused { .. })),
            "{result:?}"
        );
    };
    for action in [PowerAction::Start, PowerAction::Restart] {
        refused(
            hub.command(two.server(), Action::Power(action.into()))
                .await,
        );
    }
    let write = file_request::Operation::Remove(Default::default());
    refused(hub.file(two.server(), write).await.map(|_| ()));
    refused(hub.open_transfer(kurogane_proto::v1::OpenTransfer {
        id: Uuid::now_v7().to_string(),
        server_id: two.server().to_string(),
        path: "/a.txt".into(),
        direction: Some(kurogane_proto::v1::open_transfer::Direction::Upload(
            Default::default(),
        )),
    }));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_moves_with_its_ports_and_backups(pool: PgPool) {
    let two = Two::new(&pool).await;
    let (world, london, paris) = (&two.world, two.london(), &two.paris);
    let (fleet, server) = (&world.fleet, two.server());
    let backup = insert(&pool, server, london.id, "old world", None).await;
    london.put(&backup.to_string(), b"archive".to_vec());
    sqlx::query("UPDATE allocations SET note = 'game' WHERE server_id = $1")
        .bind(server)
        .execute(&pool)
        .await
        .expect("a note");
    let path = format!("/servers/{server}/sftp/password");
    let reply = fleet
        .request(axum::http::Method::POST, &path, Some(&world.owner), None)
        .await;
    let password = assert_status(&reply, 201).json()["password"]
        .as_str()
        .expect("a password")
        .to_owned();
    let username = format!("owner.{}", &server.simple().to_string()[20..]);
    let access = london.login(&username, &password, "192.0.2.7").await;
    assert!(access.permissions.contains(&"files.write".to_owned()));

    let job = two.begin(london, paris).await;
    // Both nodes' ports are the server's or held while it moves.
    let ports = two.ports().await;
    assert_eq!(ports.len(), 4, "{ports:?}");
    assert!(
        ports
            .iter()
            .all(|port| port.1 == i32::from(PORT) && port.3 && port.5 == "game"),
        "{ports:?}"
    );

    // Nothing else may be done to the server meanwhile.
    for action in ["start", "restart"] {
        let reply = fleet.power(&world.owner, server, action).await;
        assert_problem(&reply, 409, "conflict");
    }
    assert_problem(&world.put("/a.txt", b"late").await, 409, "conflict");
    let reply = fleet.delete_server(&fleet.admin, server, "smp").await;
    assert_problem(&reply, 409, "conflict");
    let reply = fleet.reinstall(&fleet.admin, server, "smp").await;
    assert_problem(&reply, 409, "conflict");
    let backups = format!("/servers/{server}/backups");
    let reply = fleet
        .post(&world.owner, &backups, &json!({ "name": "no" }))
        .await;
    assert_problem(&reply, 409, "conflict");
    let reply = fleet
        .request(
            axum::http::Method::DELETE,
            &format!("{backups}/{backup}"),
            Some(&world.owner),
            None,
        )
        .await;
    assert_problem(&reply, 409, "conflict");
    assert_problem(&two.ask(paris.id, None).await, 409, "conflict");
    nothing_gets_through(&two).await;
    // What can be written now would be left behind.
    let access = london.renew(&access.credential_id, &access.server_id).await;
    assert!(access.allowed, "{access:?}");
    assert!(!access.permissions.contains(&"files.write".to_owned()));
    // The new node has no say about the server.
    paris.report(server, State::Running).await;
    // A change of the limits reaches the node that the server ends up on.
    let reply = fleet
        .request(
            axum::http::Method::PATCH,
            &format!("/admin/servers/{server}"),
            Some(&fleet.admin),
            Some(&json!({ "limits": { "memory_bytes": 3 * GIB } })),
        )
        .await;
    assert_status(&reply, 200);

    // Larger than any buffer on the way.
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    two.packed(london, job, &data).await;
    restore_asked(paris, job).await;
    assert_eq!(
        paris.file(&job.to_string()).expect("the archive").data,
        data
    );
    let copy = paris.file(&backup.to_string()).expect("the backup").data;
    assert_eq!(copy, b"archive");
    let largest = paris.seen.lock().expect("seen").uploads[0].largest_chunk;
    assert!(largest <= 256 * 1024, "{largest}");
    // The old node cannot say for the new one that it is done.
    london.job(job, server, 100, true, "").await;
    settle().await;
    assert_eq!(two.node_of().await, london.id);
    let body = fleet.read(&format!("/servers/{server}")).await;
    assert_eq!(body["status"]["state"], "offline", "{body}");
    let progress = fleet.read(&format!("/jobs/{job}")).await["progress"].as_u64();
    assert!(
        progress.is_some_and(|p| (30..100).contains(&p)),
        "{progress:?}"
    );
    // Nothing on the old node has been touched.
    assert_eq!(count(london, "delete"), 0);
    assert!(removed(london).is_empty());
    assert!(two.leftovers().await >= 3);

    two.restored(paris, job, &data).await;
    let done = two.job(job, "succeeded").await;
    assert_eq!(done["progress"], 100, "{done}");
    assert_eq!(two.node_of().await, paris.id);
    let ports = two.ports().await;
    assert_eq!(ports.len(), 2, "{ports:?}");
    assert!(
        ports
            .iter()
            .all(|port| port.0 == paris.id && port.3 && !port.4 && port.5 == "game"),
        "{ports:?}"
    );
    let moved: Uuid = sqlx::query_scalar("SELECT node_id FROM backups WHERE id = $1")
        .bind(backup)
        .fetch_one(&pool)
        .await
        .expect("the backup");
    assert_eq!(moved, paris.id);
    let deadline = Instant::now() + SOON;
    while memory_of(paris) != Some(3 * GIB as u64) {
        assert!(Instant::now() < deadline, "the new limit never arrived");
        sleep(Duration::from_millis(20)).await;
    }

    // The old node is asked to delete until it has nothing left, and cannot be removed before.
    london
        .until("a delete", |seen| {
            seen.commands
                .iter()
                .any(|c| kind(c) == "delete")
                .then_some(())
        })
        .await;
    let reply = fleet
        .request(
            axum::http::Method::DELETE,
            &format!("/admin/nodes/{}", london.id),
            Some(&fleet.admin),
            None,
        )
        .await;
    assert_problem(&reply, 409, "node_in_use");
    // Nor can the server come back while that delete could hit it.
    assert_problem(&two.ask(london.id, None).await, 409, "conflict");
    london.script(|script| script.deleted = true);
    two.until_nothing_is_left().await;
    assert!(removed(london).contains(&job.to_string()));
    assert!(removed(london).contains(&backup.to_string()));
    assert_eq!(removed(paris), [job.to_string()], "only the archive");
    assert_eq!(count(paris, "delete"), 0);

    // The password now works at the new node.
    let access = paris.login(&username, &password, "192.0.2.7").await;
    assert!(
        access.permissions.contains(&"files.write".to_owned()),
        "{access:?}"
    );
    assert!(
        !london
            .login(&username, &password, "192.0.2.7")
            .await
            .allowed
    );

    // And back again.
    london.script(|script| script.deleted = true);
    paris.script(|script| script.deleted = true);
    let job = two.begin(paris, london).await;
    two.packed(paris, job, b"archive").await;
    two.restored(london, job, b"archive").await;
    two.job(job, "succeeded").await;
    assert_eq!(two.node_of().await, london.id);
    two.until_nothing_is_left().await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn any_failure_leaves_the_server_on_its_old_node(pool: PgPool) {
    let two = Two::new(&pool).await;
    let (london, paris, server) = (two.london(), &two.paris, two.server());
    let ports = two.ports().await;
    let failed = async |job: Uuid, said: &str| {
        let body = two.job(job, "failed").await;
        let error = body["error"].as_str().expect("an error");
        assert!(error.contains(said), "{error}");
        two.until_nothing_is_left().await;
        two.untouched(&ports).await;
    };

    // Something was left out of the archive, with not a word about what.
    let job = two.begin(london, paris).await;
    let made_but = BackupMade {
        complete: false,
        ..made(b"archive", Vec::new())
    };
    london.put(&job.to_string(), b"archive".to_vec());
    london.made(job, server, made_but).await;
    failed(job, "Not everything could be packed").await;
    assert!(paris.transfers().is_empty(), "nothing went to the new node");
    assert!(removed(london).contains(&job.to_string()));

    // The old node cannot pack.
    let job = two.begin(london, paris).await;
    london.job(job, server, 3, true, "The disk broke").await;
    failed(job, "The disk broke").await;

    // What is relayed is not what was packed.
    let job = two.begin(london, paris).await;
    london.put(&job.to_string(), b"arXhive".to_vec());
    london.made(job, server, made(b"archive", Vec::new())).await;
    failed(job, "damaged").await;

    // The connection to the old node breaks in the middle.
    london.script(|script| script.down = Down::CutAfter(3));
    let job = two.begin(london, paris).await;
    two.packed(london, job, b"archive").await;
    failed(job, "old node").await;
    london.script(|script| script.down = Down::Serve);

    // The new node does not take the archive.
    paris.script(|script| script.up = Up::RefuseAtEnd(FileOutcome::DiskFull));
    let job = two.begin(london, paris).await;
    two.packed(london, job, b"archive").await;
    failed(job, "new node").await;
    paris.script(|script| script.up = Up::Accept);

    // Or cannot unpack it.
    let job = two.begin(london, paris).await;
    two.packed(london, job, b"archive").await;
    restore_asked(paris, job).await;
    paris.job(job, server, 50, true, "No room to unpack").await;
    failed(job, "No room to unpack").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_move_can_be_cancelled(pool: PgPool) {
    let two = Two::new(&pool).await;
    let (london, paris, server) = (two.london(), &two.paris, two.server());
    let ports = two.ports().await;
    assert_problem(&two.cancel().await, 409, "conflict");

    let job = two.begin(london, paris).await;
    assert_status(&two.cancel().await, 202);
    let body = two.job(job, "failed").await;
    assert_eq!(body["error"], "The move was cancelled.");
    assert_problem(&two.cancel().await, 409, "conflict");
    london.backup_request("cancel", 1).await;
    two.untouched(&ports).await;
    // A node that finishes all the same changes nothing.
    two.packed(london, job, b"archive").await;
    two.until_nothing_is_left().await;
    assert_eq!(two.node_of().await, london.id);

    // While the new node unpacks.
    let job = two.begin(london, paris).await;
    two.packed(london, job, b"archive").await;
    restore_asked(paris, job).await;
    assert_status(&two.cancel().await, 202);
    two.job(job, "failed").await;
    paris.job(job, server, 100, true, "").await;
    two.until_nothing_is_left().await;
    assert!(count(paris, "delete") > 0, "the copy is removed");
    two.untouched(&ports).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_silent_node_fails_the_move_and_holds_up_nothing(pool: PgPool) {
    let two = Two::new(&pool).await;
    let (world, london, paris) = (&two.world, two.london(), &two.paris);
    let ports = two.ports().await;
    let other = london.server(&world.fleet, "other").await;
    london.script(|script| script.down = Down::StallAfter(3));
    let job = two.begin(london, paris).await;
    two.packed(london, job, b"archive").await;
    paris
        .until("the relay to begin", |seen| {
            (!seen.uploads.is_empty()).then_some(())
        })
        .await;

    let path = format!("/servers/{other}/files?path=%2F");
    let reply = world.fleet.get(&world.fleet.admin, &path).await;
    assert_status(&reply, 200);

    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let body = world.fleet.read(&format!("/jobs/{job}")).await;
        if body["status"] == "failed" {
            break;
        }
        assert!(Instant::now() < deadline, "the move still waits: {body}");
        sleep(Duration::from_millis(200)).await;
    }
    london.script(|script| script.down = Down::Serve);
    two.until_nothing_is_left().await;
    two.untouched(&ports).await;
}

/// Ends the panel's process as far as the database can tell, and connects both nodes to a new one.
pub async fn restart(two: &mut Two) {
    let world = &mut two.world;
    world.port = free_port();
    let mut config = fleet_config(&world.fleet.data);
    config.node_listen = format!("127.0.0.1:{}", world.port)
        .parse()
        .expect("address");
    // The old panel is not told: a process that is killed says goodbye to nobody.
    world.fleet.state = AppState::new(world.fleet.pool.clone(), config);
    start_services(&world.fleet.state).await;
    world.fleet.panel = Panel::from_state(world.fleet.state.clone());
    for node in [&mut world.node, &mut two.paris] {
        node.target = node.target.clone().at(world.port);
        *node = node.reconnect(hello()).await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_of_the_panel_fails_the_move_or_finishes_the_clean_up(pool: PgPool) {
    let mut two = Two::new(&pool).await;
    let ports = two.ports().await;
    let job = two.begin(two.london(), &two.paris).await;
    two.packed(two.london(), job, b"archive").await;
    restore_asked(&two.paris, job).await;

    restart(&mut two).await;
    let body = two.job(job, "failed").await;
    assert_eq!(body["error"], "The panel was restarted during the move.");
    two.until_nothing_is_left().await;
    two.untouched(&ports).await;

    let server = two.server();
    two.london().lines(server, 1..=3).await;
    two.console_after(0, &[1, 2, 3]).await;

    // After the switch only the old node's copy is left to remove, also by the next process.
    let job = two.begin(two.london(), &two.paris).await;
    two.packed(two.london(), job, b"archive").await;
    two.restored(&two.paris, job, b"archive").await;
    two.job(job, "succeeded").await;
    restart(&mut two).await;
    assert!(two.leftovers().await > 0);
    two.london().script(|script| script.deleted = true);
    two.until_nothing_is_left().await;
    assert_eq!(two.node_of().await, two.paris.id);

    // The new node counts from 1. A browser that saw the first three lines misses none.
    two.paris.lines(server, 1..=2).await;
    two.console_after(3, &[4, 5]).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nothing_is_removed_from_where_it_is(pool: PgPool) {
    let two = Two::new(&pool).await;
    let (london, server) = (two.london(), two.server());
    let backup = insert(&pool, server, london.id, "kept", None).await;
    // Rows that no move would store.
    for backup in [None, Some(backup)] {
        sqlx::query(
            "INSERT INTO node_leftovers (id, node_id, server_id, backup_id) VALUES ($1, $2, $3, $4)",
        )
        .bind(Uuid::now_v7())
        .bind(london.id)
        .bind(server)
        .bind(backup)
        .execute(&pool)
        .await
        .expect("a row");
    }
    // Connecting anew makes the panel look.
    let _london = london.reconnect(hello()).await;
    sleep(Duration::from_secs(1)).await;
    assert_eq!(count(london, "delete"), 0);
    assert!(removed(london).is_empty());
    assert_eq!(two.leftovers().await, 2);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_cannot_be_moved_and_which_ports_it_gets(pool: PgPool) {
    let two = Two::new(&pool).await;
    let (world, london, paris, server) = (&two.world, two.london(), &two.paris, two.server());
    let fleet = &world.fleet;
    let path = format!("/servers/{server}/move");
    let body = json!({ "node_id": paris.id });
    assert_problem(
        &fleet.post(&world.owner, &path, &body).await,
        403,
        "forbidden",
    );
    assert_invalid_fields(&two.ask(london.id, None).await, &["node_id"]);
    assert_invalid_fields(&two.ask(Uuid::now_v7(), None).await, &["node_id"]);
    let away = uuid(&fleet.new_node("rome-01").await["node"]["id"]);
    assert_problem(&two.ask(away, None).await, 503, "node_offline");
    assert_invalid_fields(&two.ask(paris.id, Some(30000)).await, &["port"]);

    let taken = async |ports: &str| {
        let sql = format!(
            "UPDATE allocations SET move_id = (SELECT id FROM jobs LIMIT 1) WHERE node_id = $1 AND port {ports}"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(paris.id)
            .execute(&pool)
            .await
            .expect("take ports");
    };
    taken("= 25640").await;
    let reply = two.ask(paris.id, Some(PORT)).await;
    assert_problem(&reply, 409, "port_taken");
    taken(">= 25640").await;
    assert_invalid_fields(&two.ask(paris.id, None).await, &["node_id"]);
    sqlx::query("UPDATE allocations SET move_id = NULL WHERE node_id = $1 AND port <> 25640")
        .bind(paris.id)
        .execute(&pool)
        .await
        .expect("free ports");

    let mount = Uuid::now_v7();
    for sql in [
        "INSERT INTO mounts (id, name, source, target, read_only) \
         VALUES ($1, 'maps', '/srv/maps', '/data/maps', true)",
        "INSERT INTO server_mounts (server_id, mount_id) VALUES ($2, $1)",
    ] {
        sqlx::query(sql)
            .bind(mount)
            .bind(server)
            .execute(&pool)
            .await
            .expect("a mount");
    }
    assert_invalid_fields(&two.ask(paris.id, None).await, &["node_id"]);
    sqlx::query("INSERT INTO mount_nodes (mount_id, node_id) VALUES ($1, $2)")
        .bind(mount)
        .bind(paris.id)
        .execute(&pool)
        .await
        .expect("the mount on the new node");

    // Running servers stay where they are.
    assert_status(&fleet.power(&world.owner, server, "start").await, 202);
    london.report(server, State::Running).await;
    fleet.server_state(server, "running").await;
    assert_problem(&two.ask(paris.id, None).await, 409, "conflict");
    two.stop().await;
    assert_eq!(two.leftovers().await, 0, "a refused move leaves nothing");

    // Its own number is taken, so the lowest free one.
    let job = two.begin(london, paris).await;
    let held: Vec<i32> =
        sqlx::query_scalar("SELECT port FROM allocations WHERE move_id = $1 ORDER BY protocol")
            .bind(job)
            .fetch_all(&pool)
            .await
            .expect("the held ports");
    assert_eq!(held, [25641, 25641]);
    assert_status(&two.cancel().await, 202);
    two.job(job, "failed").await;
}
