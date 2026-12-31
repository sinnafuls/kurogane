//! History and alerts on a real database, with minutes and a clock that the tests choose.

use axum::http::Method;
use kurogane_core::lifecycle::State;
use kurogane_db::{
    PgPool,
    history::{self as db, Minute},
    servers::{self, Observed},
};
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::store;
use crate::{
    api::servers::testing::{Caller, Panel},
    hub::{MOST_BYTES, minute_of},
};

const GIB: i64 = 1 << 30;

struct World {
    panel: Panel,
    owner: Caller,
    server: Uuid,
}

impl World {
    /// A server that may use 200% of a core, 2 GiB of memory and 10 GiB of disk.
    async fn new(db: &PgPool) -> Self {
        let panel = Panel::new(db).await;
        let owner = panel.user("owner", false).await;
        let node = panel.node("alpha", 25600).await;
        let server = panel.server(&owner, node, "offline", "offline").await;
        sqlx::query("UPDATE servers SET cpu_percent = 200, memory_bytes = $1, disk_bytes = $2")
            .bind(2 * GIB)
            .bind(10 * GIB)
            .execute(&panel.db)
            .await
            .expect("limits");
        Self {
            panel,
            owner,
            server,
        }
    }

    fn minute(&self, at: OffsetDateTime, cpu: f32) -> Minute {
        Minute {
            server_id: self.server,
            at,
            readings: 6,
            cpu,
            cpu_max: cpu,
            memory: GIB,
            memory_max: GIB,
            network: 100.0,
            disk: GIB,
        }
    }

    async fn finish(&self, at: OffsetDateTime, cpu: f32) {
        store(&self.panel.state, &mut vec![self.minute(at, cpu)])
            .await
            .expect("stored");
    }

    /// The `at`, readings, average and highest CPU of each row of a step.
    async fn rows(&self, step: i16) -> Vec<(OffsetDateTime, i16, f32, f32)> {
        sqlx::query_as(
            "SELECT at, readings, cpu, cpu_max FROM resource_samples \
             WHERE server_id = $1 AND step = $2 ORDER BY at",
        )
        .bind(self.server)
        .bind(step)
        .fetch_all(&self.panel.db)
        .await
        .expect("rows")
    }

    async fn messages(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT message->>'text' FROM notification_deliveries ORDER BY created_at, id",
        )
        .fetch_all(&self.panel.db)
        .await
        .expect("messages")
    }
}

/// The start of an hour, about ten days ago.
fn long_ago() -> OffsetDateTime {
    let seconds = (OffsetDateTime::now_utc() - Duration::days(10)).unix_timestamp();
    OffsetDateTime::from_unix_timestamp(seconds - seconds % 3600).expect("a time")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn longer_steps_are_made_before_the_shorter_ones_go(db: PgPool) {
    let world = World::new(&db).await;
    let begin = long_ago();
    let at = |minutes: i64| begin + Duration::minutes(minutes);
    // Two minutes, a gap, and one an hour later.
    let mut minutes = vec![
        world.minute(at(0), 10.0),
        world.minute(at(1), 40.0),
        world.minute(at(70), 80.0),
    ];
    minutes[1].readings = 2;
    db::write(&world.panel.db, &minutes).await.expect("written");
    db::write(&world.panel.db, &minutes)
        .await
        .expect("twice does no harm");

    // Soon after: all steps are made, and the minutes are still there.
    db::thin(&world.panel.db, at(180)).await.expect("thinned");
    assert_eq!(world.rows(60).await.len(), 3);
    let five = world.rows(300).await;
    assert_eq!(
        five,
        [(at(0), 8, 17.5, 40.0), (at(70), 6, 80.0, 80.0)],
        "weighted by readings, and the gap stays"
    );
    let hours = world.rows(3600).await;
    assert_eq!(hours, [(at(0), 8, 17.5, 40.0), (at(60), 6, 80.0, 80.0)]);
    db::thin(&world.panel.db, at(180)).await.expect("thinned");
    assert_eq!(world.rows(300).await, five);
    assert_eq!(world.rows(3600).await, hours);

    // The panel was off for eight days: minutes and 5 minutes go, the hours stay.
    let later = at(8 * 24 * 60);
    db::thin(&world.panel.db, later).await.expect("thinned");
    assert!(world.rows(60).await.is_empty());
    assert!(world.rows(300).await.is_empty());
    assert_eq!(world.rows(3600).await, hours);
    db::thin(&world.panel.db, at(91 * 24 * 60))
        .await
        .expect("thinned");
    assert!(world.rows(3600).await.is_empty());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn minutes_that_never_were_thinned_are_not_lost_after_days(db: PgPool) {
    let world = World::new(&db).await;
    let begin = long_ago();
    db::write(&world.panel.db, &[world.minute(begin, 10.0)])
        .await
        .expect("written");
    db::thin(&world.panel.db, begin + Duration::days(9))
        .await
        .expect("thinned");
    assert!(world.rows(60).await.is_empty());
    assert_eq!(world.rows(3600).await, [(begin, 6, 10.0, 10.0)]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_highest_readings_do_not_stop_the_thinning(db: PgPool) {
    let world = World::new(&db).await;
    let begin = long_ago();
    let minutes: Vec<Minute> = (0..7)
        .map(|minute| Minute {
            readings: 500,
            memory: MOST_BYTES,
            memory_max: MOST_BYTES,
            disk: MOST_BYTES,
            ..world.minute(begin + Duration::minutes(minute), 1e9)
        })
        .collect();
    db::write(&world.panel.db, &minutes).await.expect("written");
    db::thin(&world.panel.db, begin + Duration::hours(3))
        .await
        .expect("thinned");
    assert_eq!(world.rows(3600).await, [(begin, 3500, 1e9, 1e9)]);
}

async fn alerts(world: &World) -> Vec<Value> {
    let path = format!("/api/v1/servers/{}/alerts", world.server);
    let reply = world.panel.get(&path, &world.owner).await;
    reply.body.as_array().expect("alerts").clone()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_alert_is_told_once_until_it_has_cleared(db: PgPool) {
    let mut world = World::new(&db).await;
    sqlx::query(
        "INSERT INTO notification_targets (id, owner_id, name, channel, address_hint, events) \
         VALUES ($1, $2, 'mail', 'email', 'hint', '{resource.high}')",
    )
    .bind(Uuid::now_v7())
    .bind(world.owner.id)
    .execute(&world.panel.db)
    .await
    .expect("target");
    let path = format!("/api/v1/servers/{}/alerts", world.server);
    let body = json!({ "metric": "cpu", "percent": 50, "minutes": 3, "enabled": true });
    let reply = world.panel.post(&path, &world.owner, body).await;
    assert_eq!(reply.status, 201, "{}", reply.body);

    let begin = minute_of(OffsetDateTime::now_utc()) - Duration::minutes(40);
    let at = |minutes: i64| begin + Duration::minutes(minutes);
    // 50% of a limit of 200% is 100% of a core. A gap begins the count anew.
    for (minute, cpu) in [(0, 100.0), (1, 150.0), (3, 150.0), (4, 150.0)] {
        world.finish(at(minute), cpu).await;
    }
    assert!(world.messages().await.is_empty());
    world.finish(at(5), 101.0).await;
    let text = "The server world has used 50% or more of its CPU limit for 3 minutes.";
    assert_eq!(world.messages().await, [text]);
    assert!(alerts(&world).await[0]["active_since"].is_string());

    // Not again, also after a restart and after less than 5 points below.
    world.panel = Panel::new(&db).await;
    for (minute, cpu) in [(6, 150.0), (7, 91.0), (8, 150.0), (9, 150.0), (10, 150.0)] {
        world.finish(at(minute), cpu).await;
    }
    assert_eq!(world.messages().await.len(), 1);

    world.finish(at(20), 90.0).await;
    assert!(alerts(&world).await[0]["active_since"].is_null());
    for minute in 21..24 {
        world.finish(at(minute), 120.0).await;
    }
    assert_eq!(world.messages().await.len(), 2);

    // Switching it off clears it.
    let id = alerts(&world).await[0]["id"]
        .as_str()
        .expect("id")
        .to_owned();
    let one = format!("{path}/{id}");
    let off = json!({ "enabled": false });
    let reply = world
        .panel
        .send(Method::PATCH, &one, &world.owner, off)
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    world.finish(at(24), 120.0).await;
    assert!(alerts(&world).await[0]["active_since"].is_null());
    assert_eq!(world.messages().await.len(), 2);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn changes_of_state_are_marked_once_and_a_crash_keeps_history(db: PgPool) {
    let world = World::new(&db).await;
    let minute = minute_of(OffsetDateTime::now_utc()) - Duration::minutes(5);
    world.finish(minute, 30.0).await;
    let mut seen = Observed {
        state: State::Offline,
        changed_at: minute,
        started_at: None,
        exit_code: Some(137),
        out_of_memory: false,
        problem: None,
        asleep: false,
    };
    // A node that reconnects repeats what it said.
    for state in [
        State::Starting,
        State::Starting,
        State::Running,
        State::Running,
        State::Crashed,
        State::Crashed,
        State::Running,
        State::Stopping,
        State::Offline,
        State::Offline,
    ] {
        seen.state = state;
        servers::record_status(&world.panel.db, world.server, &seen, None)
            .await
            .expect("stored");
    }
    let path = format!("/api/v1/servers/{}/history?range=day", world.server);
    let history = world.panel.get(&path, &world.owner).await;
    assert_eq!(history.body["step_seconds"], 60);
    assert_eq!(history.body["samples"].as_array().map(Vec::len), Some(1));
    assert_eq!(history.body["samples"][0]["cpu_percent"], 30.0);
    let marks: Vec<_> = history.body["marks"]
        .as_array()
        .expect("marks")
        .iter()
        .map(|mark| (mark["kind"].clone(), mark["exit_code"].clone()))
        .collect();
    assert_eq!(
        marks,
        [
            (json!("started"), Value::Null),
            (json!("crashed"), json!(137)),
            (json!("started"), Value::Null),
            (json!("stopped"), Value::Null),
        ]
    );
    for range in ["", "?range=year"] {
        let path = format!("/api/v1/servers/{}/history{range}", world.server);
        assert_eq!(world.panel.get(&path, &world.owner).await.status, 422);
    }
}
