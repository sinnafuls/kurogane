//! Template groups, from `docs/api/templates.md`.

use axum::http::Method;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{fleet::*, people::*, support::*, templates};

async fn groups(fleet: &Fleet) -> Vec<Value> {
    fleet
        .read("/admin/template-groups")
        .await
        .as_array()
        .expect("a list")
        .clone()
}

async fn names(fleet: &Fleet) -> Vec<String> {
    groups(fleet)
        .await
        .iter()
        .map(|group| group["name"].as_str().expect("a name").to_owned())
        .collect()
}

async fn group(fleet: &Fleet, name: &str) -> Value {
    groups(fleet)
        .await
        .into_iter()
        .find(|group| group["name"] == name)
        .unwrap_or_else(|| panic!("no group {name}"))["id"]
        .clone()
}

async fn make(fleet: &Fleet, name: &str) -> Reply {
    let body = json!({ "name": name });
    fleet
        .post(&fleet.admin, "/admin/template-groups", &body)
        .await
}

async fn move_to(fleet: &Fleet, template: &Value, group: &Value) -> Reply {
    let id = template.as_str().expect("an ID");
    let path = format!("/admin/templates/{id}/group");
    put(fleet, &fleet.admin, &path, &json!({ "group_id": group })).await
}

async fn delete(fleet: &Fleet, group: &Value) -> Reply {
    let id = group.as_str().expect("an ID");
    let path = format!("/admin/template-groups/{id}");
    fleet
        .request(Method::DELETE, &path, Some(&fleet.admin), None)
        .await
}

async fn group_of(fleet: &Fleet, template: &Value) -> Value {
    templates::fetch(fleet, template).await["template"]["group_id"].clone()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn groups_are_made_renamed_ordered_and_deleted(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let begun = ["Minecraft", "Source engine", "Other games", "Applications"];
    assert_eq!(names(&fleet).await, begun);
    let minecraft = group(&fleet, "Minecraft").await;
    assert_eq!(fleet.template().await["group_id"], minecraft);

    let made = make(&fleet, "  Discord bots ").await;
    let made = assert_status(&made, 201).json();
    assert_eq!(made["name"], "Discord bots");
    assert_eq!(made["templates"], 0);
    for name in [
        "",
        "   ",
        "a\nb",
        &"x".repeat(41),
        "MINECRAFT",
        "discord Bots",
    ] {
        assert_invalid_fields(&make(&fleet, name).await, &["name"]);
    }

    let path = format!(
        "/admin/template-groups/{}",
        made["id"].as_str().expect("an ID")
    );
    let rename = |name: &str| json!({ "name": name });
    let reply = patch(&fleet, &fleet.admin, &path, &rename("Bots")).await;
    assert_eq!(assert_status(&reply, 200).json()["name"], "Bots");
    let reply = patch(&fleet, &fleet.admin, &path, &rename("minecraft")).await;
    assert_invalid_fields(&reply, &["name"]);
    let nobody = format!("/admin/template-groups/{}", Uuid::nil());
    let reply = patch(&fleet, &fleet.admin, &nobody, &rename("Else")).await;
    assert_problem(&reply, 404, "not_found");

    let mut ids: Vec<Value> = groups(&fleet)
        .await
        .iter()
        .map(|group| group["id"].clone())
        .collect();
    ids.reverse();
    let order = "/admin/template-groups/order";
    let reply = put(&fleet, &fleet.admin, order, &json!({ "ids": ids })).await;
    assert_status(&reply, 204);
    assert_eq!(names(&fleet).await[0], "Bots");
    for wrong in [json!(ids[1..]), json!([ids[0], ids[0]]), json!([])] {
        let reply = put(&fleet, &fleet.admin, order, &json!({ "ids": wrong })).await;
        assert_problem(&reply, 409, "conflict");
    }

    assert_status(&delete(&fleet, &made["id"]).await, 204);
    assert_problem(&delete(&fleet, &made["id"]).await, 404, "not_found");

    for index in groups(&fleet).await.len()..50 {
        assert_status(&make(&fleet, &format!("Group {index}")).await, 201);
    }
    assert_problem(&make(&fleet, "One too many").await, 409, "conflict");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn moving_a_template_and_deleting_a_group_outlast_a_restart(pool: PgPool) {
    let mut fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let paper = fleet.template().await["id"].clone();
    let body = fleet.server_body(node.id, "kept").await;
    fleet.create(&body).await;
    let versions = templates::versions(&fleet).await;
    let minecraft = group(&fleet, "Minecraft").await;
    let apps = group(&fleet, "Applications").await;

    assert_status(&move_to(&fleet, &paper, &apps).await, 204);
    assert_eq!(group_of(&fleet, &paper).await, apps);
    assert_invalid_fields(
        &move_to(&fleet, &paper, &json!(Uuid::nil())).await,
        &["group_id"],
    );
    assert_problem(
        &move_to(&fleet, &json!(Uuid::nil()), &apps).await,
        404,
        "not_found",
    );
    // Deleting the group leaves every template it held, and the server on one of them.
    assert_status(&delete(&fleet, &minecraft).await, 204);
    assert_status(&move_to(&fleet, &paper, &Value::Null).await, 204);
    fleet.restart().await;

    assert_eq!(
        names(&fleet).await,
        ["Source engine", "Other games", "Applications"]
    );
    assert_eq!(group_of(&fleet, &paper).await, Value::Null);
    let after = fleet.template().await;
    assert_eq!(after["id"], paper);
    assert_eq!(after["servers"], 1);
    assert_eq!(templates::versions(&fleet).await, versions);
    let listed = fleet.read("/admin/templates?limit=100").await;
    assert_eq!(
        listed["items"].as_array().expect("items").len() as i64,
        versions
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_template_is_placed_as_chosen_or_by_the_panel(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let post = async |template: Value, group: Option<Value>| {
        let mut body = json!({ "yaml": template.to_string(), "source": "custom" });
        if let Some(group) = group {
            body["group_id"] = group;
        }
        fleet.post(&fleet.admin, "/admin/templates", &body).await
    };
    let placed = |reply: &Reply| assert_status(reply, 201).json()["template"].clone();
    let tiny = templates::tiny;
    let mut source = tiny();
    source["startup"] = json!("./srcds_run -port {{SERVER_PORT}}");
    let apps = group(&fleet, "Applications").await;

    assert_eq!(placed(&post(tiny(), None).await)["group_id"], Value::Null);
    let made = placed(&post(source.clone(), None).await);
    assert_eq!(made["group_id"], group(&fleet, "Source engine").await);
    let chosen = placed(&post(source.clone(), Some(apps.clone())).await);
    assert_eq!(chosen["group_id"], apps);
    let none = placed(&post(source.clone(), Some(Value::Null)).await);
    assert_eq!(none["group_id"], Value::Null);
    let before = templates::versions(&fleet).await;
    let reply = post(source.clone(), Some(json!(Uuid::nil()))).await;
    assert_invalid_fields(&reply, &["group_id"]);
    assert_eq!(templates::versions(&fleet).await, before);

    // A new version stays where the template is.
    let second = templates::change(&fleet, &chosen["id"], &tiny()).await;
    assert_eq!(second["template"]["group_id"], apps);

    for (entry, expected) in [("vanilla", "Minecraft"), ("terraria", "Other games")] {
        let path = format!("/admin/catalogue/{entry}");
        let reply = fleet.post(&fleet.admin, &path, &json!({})).await;
        assert_eq!(placed(&reply)["group_id"], group(&fleet, expected).await);
    }
    // A group the panel began with is found after it is renamed.
    let games = group(&fleet, "Other games").await;
    let path = format!("/admin/template-groups/{}", games.as_str().expect("an ID"));
    let reply = patch(&fleet, &fleet.admin, &path, &json!({ "name": "Games" })).await;
    assert_status(&reply, 200);
    let reply = fleet
        .post(&fleet.admin, "/admin/catalogue/mindustry", &json!({}))
        .await;
    assert_eq!(placed(&reply)["group_id"], games);
}
