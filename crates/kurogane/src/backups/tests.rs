//! What the API cannot reach by itself: a backup that a schedule has made.

use kurogane_core::backups::BackupStatus;
use kurogane_db::PgPool;
use serde_json::json;
use uuid::Uuid;

use super::{Origin, begin};
use crate::api::servers::testing::{FakeNode, Panel, until};

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_schedule_makes_a_backup(pool: PgPool) {
    let panel = Panel::new(&pool).await;
    let owner = panel.user("owner", false).await;
    let node = panel.node("london-01", 25_600).await;
    let server = panel.server(&owner, node, "running", "running").await;
    let schedule_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO schedules (id, server_id, name, cron, time_zone, enabled) \
         VALUES ($1, $2, 'nightly', '0 4 * * *', 'UTC', true)",
    )
    .bind(schedule_id)
    .bind(server)
    .execute(&pool)
    .await
    .expect("insert a schedule");
    let by = || Origin::Schedule {
        schedule_id,
        name: "nightly".into(),
    };

    let away = begin(&panel.state, server, "at night", by()).await;
    assert_eq!(away.expect_err("the node is away").status, 503);
    assert!(panel.audit().await.is_empty(), "nothing was recorded");

    let fake = FakeNode::connect(&panel, node, Vec::new()).await;
    let begun = begin(&panel.state, server, "at night", by()).await;
    let (backup, job) = begun.expect("the backup has begun");
    assert_eq!(backup.id, job.id);
    assert_eq!(backup.status, BackupStatus::Running);
    assert!(backup.scheduled);
    assert_eq!(backup.created_by, None);
    let recorded = panel.audit().await;
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    let entry = recorded[0].to_string();
    for part in ["backup.create", "system", "nightly", "at night"] {
        assert!(entry.contains(part), "{part} in {entry}");
    }

    let twice = begin(&panel.state, server, "again", by()).await;
    assert_eq!(twice.expect_err("one at a time").status, 409);
    drop(fake);
    // The next connection does not know of it.
    let _node = FakeNode::connect(&panel, node, Vec::new()).await;
    until(async || panel.job_status(job.id).await == json!("failed")).await;
}
