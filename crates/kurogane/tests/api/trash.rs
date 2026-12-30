//! The trash, from `docs/api/more-tools.md`.

use kurogane_db::PgPool;
use kurogane_proto::v1::{FileKind, FileOutcome, TrashItem, file_request::Operation};
use serde_json::json;
use uuid::Uuid;

use crate::filenode::*;

fn item(id: Uuid, path: &str, deleted_at_ms: i64) -> TrashItem {
    TrashItem {
        id: id.to_string(),
        path: path.to_owned(),
        kind: FileKind::File.into(),
        size_bytes: 3,
        deleted_at_ms,
        expires_at_ms: deleted_at_ms + 7 * 24 * 3600 * 1000,
    }
}

fn last(world: &World) -> Operation {
    let request = world.node.requests().pop().expect("a request");
    request.operation.expect("an operation")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_delete_goes_to_the_trash_unless_it_is_permanent(pool: PgPool) {
    let world = World::new(&pool).await;
    for (body, trash) in [
        (json!({ "paths": ["/a"] }), true),
        (json!({ "paths": ["/a"], "permanent": false }), true),
        (json!({ "paths": ["/a"], "permanent": true }), false),
    ] {
        let reply = world.change("delete", &body).await;
        assert_eq!(reply.status, 204, "{reply:?}");
        let Operation::Remove(remove) = last(&world) else {
            panic!("not a removal");
        };
        assert_eq!((remove.paths, remove.trash), (vec!["a".to_owned()], trash));
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_trash_is_listed_restored_and_emptied(pool: PgPool) {
    let world = World::new(&pool).await;
    let (old, new) = (Uuid::now_v7(), Uuid::now_v7());
    world.node.script(|script| {
        script.trash = vec![item(old, "a/old", 1_000), item(new, "new", 2_000)];
    });
    let path = format!("/servers/{}/trash", world.server);
    let listed = world.fleet.get(&world.owner, &path).await;
    assert_eq!(listed.status, 200, "{listed:?}");
    assert_eq!(
        listed.json(),
        json!({ "keep_days": 7, "items": [
            { "id": new, "path": "/new", "kind": "file", "size_bytes": 3,
              "deleted_at": "1970-01-01T00:00:02Z", "expires_at": "1970-01-08T00:00:02Z" },
            { "id": old, "path": "/a/old", "kind": "file", "size_bytes": 3,
              "deleted_at": "1970-01-01T00:00:01Z", "expires_at": "1970-01-08T00:00:01Z" },
        ] })
    );

    let change = async |action: &str, body: serde_json::Value| {
        let path = format!("/servers/{}/trash/{action}", world.server);
        world.fleet.post(&world.owner, &path, &body).await
    };
    let reply = change("restore", json!({ "ids": [old] })).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    let Operation::RestoreTrash(restore) = last(&world) else {
        panic!("not a restore");
    };
    assert_eq!(restore.ids, [old.to_string()]);
    for (outcome, status) in [(FileOutcome::Exists, 409), (FileOutcome::NotFound, 404)] {
        world.node.script(|script| {
            script.outcomes.insert("restore_trash", outcome);
        });
        let reply = change("restore", json!({ "ids": [old] })).await;
        assert_eq!(reply.status, status, "{reply:?}");
    }

    let reply = change("empty", json!({ "ids": [new] })).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    let Operation::EmptyTrash(empty) = last(&world) else {
        panic!("not an emptying");
    };
    assert_eq!((empty.ids, empty.all), (vec![new.to_string()], false));
    let reply = change("empty", json!({ "ids": null })).await;
    assert_eq!(reply.status, 204, "{reply:?}");
    let Operation::EmptyTrash(empty) = last(&world) else {
        panic!("not an emptying");
    };
    assert!(empty.all && empty.ids.is_empty());
    // Nothing is emptied by a body that does not say what.
    for (bad, status) in [
        (json!({}), 400),
        (json!({ "all": true }), 400),
        (json!({ "ids": [] }), 422),
    ] {
        let reply = change("empty", bad.clone()).await;
        assert_eq!(reply.status, status, "{bad}: {reply:?}");
    }

    let reader = world.fleet.user("reader").await;
    world
        .fleet
        .share(world.server, &reader, &["files.read"])
        .await;
    assert_eq!(world.fleet.get(&reader, &path).await.status, 200);
    let restore = format!("{path}/restore");
    let reply = world
        .fleet
        .post(&reader, &restore, &json!({ "ids": [old] }))
        .await;
    assert_eq!(reply.status, 403);
    let stranger = world.fleet.user("stranger").await;
    assert_eq!(world.fleet.get(&stranger, &path).await.status, 404);
}
