//! Copying a server, from `docs/api/more-tools.md`. Both nodes are fakes.

use std::time::Duration;

use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{BackupMade, BackupPlace, backup_request::Operation};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use crate::{backups::*, fleet::*, moves::*, people::assert_status, support::*};

/// A copy under way: the new server, its job, and the ID of the archive.
struct Copy {
    server: Uuid,
    job: Uuid,
    hold: Uuid,
}

async fn ask(two: &Two, body: Value) -> Reply {
    let fleet = &two.world.fleet;
    let path = format!("/servers/{}/clone", two.server());
    fleet.post(&fleet.admin, &path, &body).await
}

/// Asks for a copy, and waits for the source's node to be asked to pack.
async fn begin(two: &Two, node: Uuid) -> Copy {
    let before = two.london().seen.lock().expect("seen").backups.len();
    let reply = ask(two, json!({ "name": "copy", "node_id": node })).await;
    let body = assert_status(&reply, 202).json();
    assert_eq!(body["job"]["kind"], "clone", "{body}");
    let (server, job) = (uuid(&body["server"]["id"]), uuid(&body["job"]["id"]));
    let source = two.server().to_string();
    let request = two
        .london()
        .until("the source to be packed", |seen| {
            seen.backups
                .iter()
                .skip(before)
                .find(|request| {
                    request.server_id == source
                        && matches!(request.operation, Some(Operation::Create(_)))
                })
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
    let hold = Uuid::parse_str(&request.id).expect("an ID");
    Copy { server, job, hold }
}

async fn new_is_gone(two: &Two, copy: &Copy) {
    let fleet = &two.world.fleet;
    two.until_nothing_is_left().await;
    let path = format!("/servers/{}", copy.server);
    let deadline = Instant::now() + 3 * SOON;
    while fleet.get(&fleet.admin, &path).await.status != 404 {
        assert!(Instant::now() < deadline, "the new server stays");
        sleep(Duration::from_millis(20)).await;
    }
}

async fn source_row(pool: &PgPool, id: Uuid) -> String {
    sqlx::query_scalar(
        "SELECT (to_jsonb(s) - 'state_changed_at' - 'started_at' - 'desired_state' \
                 - 'observed_state')::text FROM servers s WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("the source")
}

/// What is true of the source afterwards, however the copy ended: nothing of it was changed or
/// replaced, and it starts.
async fn source_is_usable(two: &Two, before: &str) {
    let (world, server) = (&two.world, two.server());
    assert_eq!(source_row(&world.fleet.pool, server).await, before);
    {
        let seen = two.london().seen.lock().expect("seen");
        assert!(
            !seen.backups.iter().any(|request| {
                request.server_id == server.to_string()
                    && matches!(request.operation, Some(Operation::Restore(_)))
            }),
            "the source was written to"
        );
    }
    let reply = world.fleet.power(&world.owner, server, "start").await;
    assert_status(&reply, 202);
    two.london().report(server, State::Running).await;
    world.fleet.server_state(server, "running").await;
    let reply = world.fleet.power(&world.owner, server, "stop").await;
    assert_status(&reply, 202);
    two.london().report(server, State::Stopping).await;
    two.london().report(server, State::Offline).await;
    world.fleet.server_state(server, "offline").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_server_is_copied_to_another_node_and_to_its_own(pool: PgPool) {
    let two = Two::new(&pool).await;
    let (fleet, source) = (&two.world.fleet, two.server());
    sqlx::query("UPDATE servers SET tags = '{survival}' WHERE id = $1")
        .bind(source)
        .execute(&pool)
        .await
        .expect("a tag");
    let before = source_row(&pool, source).await;
    let ports = two.ports().await;

    for node in [two.paris.id, two.london().id] {
        let same = node == two.london().id;
        let to = if same { two.london() } else { &two.paris };
        let starts = count(to, "start");
        let copy = begin(&two, node).await;
        // Nothing may be done to the source, nor to the new server, meanwhile.
        for id in [source, copy.server] {
            let reply = fleet.power(&two.world.owner, id, "start").await;
            assert_eq!(reply.status, 409, "{reply:?}");
        }
        assert_problem(&two.world.put("/a.txt", b"late").await, 409, "conflict");
        let reply = fleet.delete_server(&fleet.admin, source, "smp").await;
        assert_problem(&reply, 409, "conflict");
        assert_problem(&ask(&two, json!({ "name": "too" })).await, 409, "conflict");

        two.packed(two.london(), copy.hold, b"archive").await;
        match restore_asked(to, copy.job).await {
            Operation::Restore(restore) => {
                assert_eq!(restore.backup_id, copy.hold.to_string());
                assert_eq!(restore.sha256, made(b"archive", Vec::new()).sha256);
            }
            other => panic!("{other:?}"),
        }
        to.job(copy.job, copy.server, 100, true, "").await;
        two.job(copy.job, "succeeded").await;
        two.job(copy.hold, "succeeded").await;

        let body = fleet.read(&format!("/servers/{}", copy.server)).await;
        assert_eq!(body["name"], "copy");
        assert_eq!(body["status"]["state"], "offline", "{body}");
        let same_settings: bool = sqlx::query_scalar(
            "SELECT (a.template_id, a.image, a.memory_bytes, a.cpu_percent, a.disk_bytes, a.tags, \
                     a.owner_id) \
                  = (b.template_id, b.image, b.memory_bytes, b.cpu_percent, b.disk_bytes, b.tags, \
                     b.owner_id) AND b.node_id = $3 AND b.desired_state = 'offline' \
             FROM servers a, servers b WHERE a.id = $1 AND b.id = $2",
        )
        .bind(source)
        .bind(copy.server)
        .bind(node)
        .fetch_one(&pool)
        .await
        .expect("both");
        assert!(same_settings);
        let variables: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM (SELECT key, value FROM server_variables WHERE server_id = $1 \
             EXCEPT SELECT key, value FROM server_variables WHERE server_id = $2) missing",
        )
        .bind(source)
        .bind(copy.server)
        .fetch_one(&pool)
        .await
        .expect("variables");
        assert_eq!(variables, 0);
        assert_eq!(two.ports().await, ports, "the source keeps its ports");
        two.until_nothing_is_left().await;
        assert_eq!(count(to, "start"), starts, "the copy is not started");
        assert_eq!(count(to, "delete"), 0);
        source_is_usable(&two, &before).await;
    }
    let noted: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'server.clone' \
         AND details->>'from' = 'smp' AND details->>'to' = 'copy'",
    )
    .fetch_one(&pool)
    .await
    .expect("entries");
    assert_eq!(noted, 4, "both servers, both times");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_copy_that_fails_or_is_cancelled_takes_the_new_server_with_it(pool: PgPool) {
    let two = Two::new(&pool).await;
    let (fleet, paris, source) = (&two.world.fleet, &two.paris, two.server());
    two.london().script(|script| script.deleted = true);
    let before = source_row(&pool, source).await;

    // Something was left out of the archive.
    let copy = begin(&two, paris.id).await;
    two.london()
        .put(&copy.hold.to_string(), b"archive".to_vec());
    let left_out = BackupMade {
        complete: false,
        ..made(b"archive", Vec::new())
    };
    two.london().made(copy.hold, source, left_out).await;
    let body = two.job(copy.job, "failed").await;
    let error = body["error"].as_str().expect("an error");
    assert!(error.contains("was not copied"), "{error}");
    new_is_gone(&two, &copy).await;
    source_is_usable(&two, &before).await;

    // The new node cannot unpack it, on the source's own node too.
    for node in [paris.id, two.london().id] {
        let to = if node == paris.id {
            paris
        } else {
            two.london()
        };
        let copy = begin(&two, node).await;
        two.packed(two.london(), copy.hold, b"archive").await;
        restore_asked(to, copy.job).await;
        to.job(copy.job, copy.server, 50, true, "No room").await;
        two.job(copy.job, "failed").await;
        new_is_gone(&two, &copy).await;
        assert!(count(to, "delete") > 0);
        source_is_usable(&two, &before).await;
    }

    // Deleting the new server cancels it, while packing and while unpacking.
    for unpacking in [false, true] {
        let copy = begin(&two, paris.id).await;
        if unpacking {
            two.packed(two.london(), copy.hold, b"archive").await;
            restore_asked(paris, copy.job).await;
        }
        let reply = fleet.delete_server(&fleet.admin, copy.server, "copy").await;
        assert_status(&reply, 202);
        let body = two.job(copy.job, "failed").await;
        assert_eq!(body["error"], "The copy was cancelled.");
        two.job(copy.hold, "failed").await;
        new_is_gone(&two, &copy).await;
        source_is_usable(&two, &before).await;
    }
    assert_eq!(fleet.count("servers").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_restart_of_the_panel_deletes_a_half_made_copy(pool: PgPool) {
    let mut two = Two::new(&pool).await;
    let source = two.server();
    let before = source_row(&pool, source).await;
    let copy = begin(&two, two.paris.id).await;
    two.packed(two.london(), copy.hold, b"archive").await;
    restore_asked(&two.paris, copy.job).await;

    restart(&mut two).await;
    two.paris.script(|script| script.deleted = true);
    let body = two.job(copy.job, "failed").await;
    assert_eq!(body["error"], "The panel was restarted during the copy.");
    two.job(copy.hold, "failed").await;
    new_is_gone(&two, &copy).await;
    source_is_usable(&two, &before).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_copy_is_in_no_private_network(pool: PgPool) {
    let two = Two::new(&pool).await;
    let source = two.server();
    sqlx::query(
        "WITH network AS (\
             INSERT INTO private_networks (id, name, owner_id, node_id) \
             SELECT gen_random_uuid(), 'proxy', owner_id, node_id FROM servers WHERE id = $1 \
             RETURNING id) \
         INSERT INTO private_network_members (server_id, network_id, alias) \
         SELECT $1, id, 'smp' FROM network",
    )
    .bind(source)
    .execute(&pool)
    .await
    .expect("a member");

    // On the same node, where it could have been.
    let copy = begin(&two, two.london().id).await;
    two.packed(two.london(), copy.hold, b"archive").await;
    restore_asked(two.london(), copy.job).await;
    two.london().job(copy.job, copy.server, 100, true, "").await;
    two.job(copy.job, "succeeded").await;

    let members: Vec<Uuid> = sqlx::query_scalar("SELECT server_id FROM private_network_members")
        .fetch_all(&pool)
        .await
        .expect("the members");
    assert_eq!(members, [source]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_cannot_be_copied(pool: PgPool) {
    let two = Two::new(&pool).await;
    let nowhere = Uuid::now_v7();
    for body in [
        json!({ "name": "" }),
        json!({ "name": "a\nb" }),
        json!({ "name": "copy", "node_id": nowhere }),
        json!({ "name": "copy", "owner_id": nowhere }),
    ] {
        let reply = ask(&two, body.clone()).await;
        assert_eq!(reply.status, 422, "{body}: {reply:?}");
    }
    let (fleet, server) = (&two.world.fleet, two.server());
    let reply = fleet.power(&two.world.owner, server, "start").await;
    assert_status(&reply, 202);
    two.london().report(server, State::Running).await;
    fleet.server_state(server, "running").await;
    assert_problem(&ask(&two, json!({ "name": "copy" })).await, 409, "conflict");
    assert_eq!(fleet.count("servers").await, 1);
}
