//! The template catalogue, from `docs/api/catalogue.md`.

use futures_util::future::join_all;
use kurogane_db::PgPool;
use serde_json::{Value, json};

use crate::{fleet::*, people::assert_status, support::*, templates};

const ENTRIES: [(&str, &str); 9] = [
    ("vanilla", "Minecraft"),
    ("bungeecord", "Minecraft"),
    ("nanolimbo", "Minecraft"),
    ("mindustry", "Games"),
    ("necesse", "Games"),
    ("valheim", "Games"),
    ("terraria", "Games"),
    ("teeworlds", "Games"),
    ("openmp", "Games"),
];

async fn add(fleet: &Fleet, entry: &str) -> Reply {
    let path = format!("/admin/catalogue/{entry}");
    fleet.post(&fleet.admin, &path, &json!({})).await
}

async fn added(fleet: &Fleet, entry: &str) -> Value {
    let reply = add(fleet, entry).await;
    assert_eq!(reply.status, 201, "add {entry}: {reply:?}");
    reply.json()
}

async fn listed(fleet: &Fleet, entry: &str) -> Value {
    fleet
        .read("/admin/catalogue")
        .await
        .as_array()
        .expect("a list")
        .iter()
        .find(|listed| listed["id"] == entry)
        .unwrap_or_else(|| panic!("{entry} is not listed"))
        .clone()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn every_entry_is_listed_and_can_be_added(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let list = fleet.read("/admin/catalogue").await;
    let found: Vec<_> = list
        .as_array()
        .expect("a list")
        .iter()
        .map(|entry| {
            assert_eq!(entry["needs_root"], false, "{entry}");
            assert_eq!(entry["template_id"], Value::Null, "{entry}");
            assert_ne!(entry["name"], "", "{entry}");
            assert_ne!(entry["description"], "", "{entry}");
            (entry["id"].as_str(), entry["group"].as_str())
        })
        .collect();
    assert_eq!(found, ENTRIES.map(|(id, group)| (Some(id), Some(group))));

    for (id, _) in ENTRIES {
        let entry = listed(&fleet, id).await;
        let template = added(&fleet, id).await["template"].clone();
        assert_eq!(template["source"], "egg", "{template}");
        assert_eq!(template["install_root"], false, "{template}");
        assert_eq!(template["name"], entry["name"], "{template}");
        assert_eq!(listed(&fleet, id).await["template_id"], template["id"]);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_was_changed_to_make_an_egg_run_is_in_the_template_and_said(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let notes = listed(&fleet, "valheim").await["notes"].to_string();
    assert!(notes.contains("Changed from the egg"), "{notes}");
    let yaml = added(&fleet, "valheim").await["yaml"].clone();
    let startup = templates::parse(yaml.as_str().expect("YAML")).startup;
    assert!(startup.starts_with("./valheim_server.x86_64"), "{startup}");
    assert!(!startup.contains("sed"), "{startup}");

    let notes = listed(&fleet, "openmp").await["notes"].to_string();
    assert!(notes.contains("RCON_PASSWORD: "), "{notes}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_entry_is_added_once_until_its_template_is_deleted(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let before = templates::versions(&fleet).await;

    let replies = join_all([add(&fleet, "vanilla"), add(&fleet, "vanilla")]).await;
    let mut statuses: Vec<_> = replies.iter().map(|reply| reply.status.as_u16()).collect();
    statuses.sort_unstable();
    assert_eq!(statuses, [201, 409], "{replies:?}");
    assert_eq!(templates::versions(&fleet).await, before + 1);
    assert_problem(&add(&fleet, "vanilla").await, 409, "conflict");

    // A new version is still the entry's template.
    let first = listed(&fleet, "vanilla").await["template_id"].clone();
    let details = templates::fetch(&fleet, &first).await;
    let mut template = templates::parse(details["yaml"].as_str().expect("YAML"));
    template.description = "Ours".into();
    let yaml = template.to_yaml().expect("YAML");
    let reply = templates::put_yaml(&fleet, &first, &yaml, false).await;
    let latest = assert_status(&reply, 200).json()["template"]["id"].clone();
    assert_ne!(latest, first);
    assert_eq!(listed(&fleet, "vanilla").await["template_id"], latest);
    assert_problem(&add(&fleet, "vanilla").await, 409, "conflict");

    assert_status(&templates::delete(&fleet, &latest).await, 204);
    assert_eq!(listed(&fleet, "vanilla").await["template_id"], Value::Null);
    added(&fleet, "vanilla").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_template_of_the_same_name_does_not_stand_in_the_way(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let mut own = templates::tiny();
    own["name"] = json!("Teeworlds");
    let own = templates::add(&fleet, &own).await["template"].clone();

    let added = added(&fleet, "teeworlds").await["template"].clone();

    assert_eq!(added["name"], own["name"]);
    assert_ne!(added["slug"], own["slug"]);
    assert_eq!(
        listed(&fleet, "teeworlds").await["template_id"],
        added["id"]
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_entry_that_is_not_there_is_not_found(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let before = templates::versions(&fleet).await;

    // Paper has a template of the panel's own.
    for entry in ["paper", "nothing"] {
        assert_problem(&add(&fleet, entry).await, 404, "not_found");
    }
    assert_eq!(templates::versions(&fleet).await, before);
}
