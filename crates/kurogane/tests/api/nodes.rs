//! Nodes, their enrolment tokens and ports, and the templates, from `docs/api/servers.md`.

use kurogane_template::bundled::BUNDLED;
use std::time::Duration;

use axum::http::Method;
use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::ServerStats;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{fleet::*, support::*};

fn assert_token(enrollment: &Value) {
    let token = enrollment["token"].as_str().expect("token");
    let parts: Vec<&str> = token.split('_').collect();
    assert_eq!(parts.len(), 3, "kgn_<secret>_<fingerprint>");
    assert_eq!(parts[0], "kgn");
    for part in &parts[1..] {
        assert_eq!(part.len(), 64, "32 bytes in hex");
        assert!(
            part.chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "lower-case hex"
        );
    }
    let lasts = timestamp(&enrollment["expires_at"]) - OffsetDateTime::now_utc();
    assert!(
        (13 * 60..=15 * 60 + 5).contains(&lasts.whole_seconds()),
        "valid for 15 minutes, not {lasts}"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn creating_a_node_returns_it_pending_with_a_one_time_token(pool: PgPool) {
    let data = tempfile::tempdir().expect("data");
    let mut config = fleet_config(&data);
    config.node_address = Some("nodes.example.test:9443".to_owned());
    let fleet = Fleet::with(&pool, data, config).await;

    let body = json!({ "name": "london-01", "public_address": "203.0.113.10" });
    let reply = fleet.post(&fleet.admin, "/admin/nodes", &body).await;

    assert_eq!(reply.status, 201, "{reply:?}");
    let created = reply.json();
    let node = &created["node"];
    assert_eq!(node["name"], "london-01");
    assert_eq!(node["public_address"], "203.0.113.10");
    assert_eq!(node["state"], "pending");
    for empty in ["system", "usage", "last_seen_at"] {
        assert!(node[empty].is_null(), "{empty} is null: {node}");
    }
    assert_eq!(node["server_count"], 0);
    assert_eq!(node["memory_allocated_bytes"], 0);
    assert!(close(
        timestamp(&node["created_at"]),
        OffsetDateTime::now_utc(),
        30
    ));
    assert_eq!(
        created["enrollment"]["panel_address"],
        "nodes.example.test:9443"
    );
    assert_token(&created["enrollment"]);
    assert_eq!(
        fleet
            .read(&format!("/admin/nodes/{}", uuid(&node["id"])))
            .await,
        *node
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_panel_address_defaults_to_the_public_host_and_the_node_port(pool: PgPool) {
    let data = tempfile::tempdir().expect("data");
    let mut config = fleet_config(&data);
    let port = crate::gateway::free_port();
    config.node_listen = format!("127.0.0.1:{port}").parse().expect("address");
    let fleet = Fleet::with(&pool, data, config).await;

    let created = fleet.new_node("london-01").await;

    assert_eq!(
        created["enrollment"]["panel_address"],
        format!("panel.example.test:{port}")
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_token_secret_is_not_stored(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let created = fleet.new_node("london-01").await;

    let token = created["enrollment"]["token"].as_str().expect("token");
    let secret = token.split('_').nth(1).expect("secret");
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT e::text FROM node_enrollments e UNION ALL SELECT n::text FROM nodes n",
    )
    .fetch_all(&pool)
    .await
    .expect("rows");
    assert!(!rows.is_empty());
    for row in rows {
        assert!(
            !row.contains(secret),
            "the secret is in the database: {row}"
        );
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn node_names_are_unique_without_regard_to_case(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    fleet.new_node("London").await;

    for name in ["London", "lOnDoN"] {
        let body = json!({ "name": name, "public_address": "203.0.113.11" });
        let reply = fleet.post(&fleet.admin, "/admin/nodes", &body).await;
        assert_problem(&reply, 409, "name_taken");
    }
    assert_eq!(fleet.count("nodes").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn bad_node_fields_are_named(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let long_name = "a".repeat(65);
    let long_address = "a".repeat(254);
    let cases: [(&str, &str, &[&str]); 8] = [
        ("", "203.0.113.10", &["name"]),
        (&long_name, "203.0.113.10", &["name"]),
        ("-leading-dash", "203.0.113.10", &["name"]),
        ("has space", "203.0.113.10", &["name"]),
        ("nul\u{0}", "203.0.113.10", &["name"]),
        ("fine", "", &["public_address"]),
        ("fine", &long_address, &["public_address"]),
        ("", "", &["name", "public_address"]),
    ];

    for (name, address, fields) in cases {
        let body = json!({ "name": name, "public_address": address });
        let reply = fleet.post(&fleet.admin, "/admin/nodes", &body).await;
        assert_invalid_fields(&reply, fields);
    }
    assert_eq!(fleet.count("nodes").await, 0);
    // The longest name that is allowed.
    fleet.new_node(&"b".repeat(64)).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_unknown_node_is_not_found(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let known = uuid(&fleet.new_node("london-01").await["node"]["id"]);
    fleet.read(&format!("/admin/nodes/{known}")).await;
    let nobody = Uuid::now_v7();

    for (method, path) in [
        (Method::GET, format!("/admin/nodes/{nobody}")),
        (Method::DELETE, format!("/admin/nodes/{nobody}")),
        (Method::POST, format!("/admin/nodes/{nobody}/enrollment")),
        (Method::POST, format!("/admin/nodes/{nobody}/revoke")),
        (Method::GET, format!("/admin/nodes/{nobody}/allocations")),
    ] {
        let reply = fleet.request(method, &path, Some(&fleet.admin), None).await;
        assert_problem(&reply, 404, "not_found");
    }
    let body = json!({ "ip": "127.0.0.1", "ports": "25640" });
    let reply = fleet
        .post(
            &fleet.admin,
            &format!("/admin/nodes/{nobody}/allocations"),
            &body,
        )
        .await;
    assert_problem(&reply, 404, "not_found");
}

/// Not ruled on in the contract: the lead leans to 404 for an ID that is not a UUID.
const BAD_ID_STATUS: u16 = 404;

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_id_that_is_not_a_uuid_is_not_found(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    // The list proves that the routes are there to refuse the ID.
    fleet.read("/admin/nodes").await;

    for path in [
        "/admin/nodes/nonsense",
        "/servers/nonsense",
        "/jobs/nonsense",
    ] {
        let reply = fleet.get(&fleet.admin, path).await;
        assert_eq!(reply.status.as_u16(), BAD_ID_STATUS, "{path}: {reply:?}");
        assert_eq!(reply.media_type(), "application/problem+json", "{path}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_without_servers_can_be_deleted(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let path = format!("/admin/nodes/{}", node.id);

    let reply = fleet
        .request(Method::DELETE, &path, Some(&fleet.admin), None)
        .await;

    assert_eq!(reply.status, 204, "{reply:?}");
    assert_problem(&fleet.get(&fleet.admin, &path).await, 404, "not_found");
    assert_eq!(fleet.count("allocations").await, 0);
    assert!(
        node.closed_by_panel().await,
        "a deleted node is disconnected"
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_with_servers_cannot_be_deleted(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    fleet.running(&node, "smp").await;
    let path = format!("/admin/nodes/{}", node.id);

    let reply = fleet
        .request(Method::DELETE, &path, Some(&fleet.admin), None)
        .await;

    assert_problem(&reply, 409, "node_in_use");
    assert_eq!(fleet.read(&path).await["server_count"], 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_new_token_replaces_the_open_one(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let created = fleet.new_node("london-01").await;
    let id = uuid(&created["node"]["id"]);

    let reply = fleet
        .request(
            Method::POST,
            &format!("/admin/nodes/{id}/enrollment"),
            Some(&fleet.admin),
            None,
        )
        .await;

    assert_eq!(reply.status, 201, "{reply:?}");
    let enrollment = reply.json();
    assert_token(&enrollment);
    assert_ne!(enrollment["token"], created["enrollment"]["token"]);
    assert_eq!(fleet.count("node_enrollments").await, 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_enrolled_node_gets_no_token_until_it_is_revoked(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let enrollment = format!("/admin/nodes/{}/enrollment", node.id);
    let ask = async || {
        fleet
            .request(Method::POST, &enrollment, Some(&fleet.admin), None)
            .await
    };

    assert_problem(&ask().await, 409, "already_enrolled");

    let reply = fleet
        .request(
            Method::POST,
            &format!("/admin/nodes/{}/revoke", node.id),
            Some(&fleet.admin),
            None,
        )
        .await;
    assert_eq!(reply.status, 204, "{reply:?}");
    assert!(
        node.closed_by_panel().await,
        "revoking closes the connection"
    );
    let after = fleet.read(&format!("/admin/nodes/{}", node.id)).await;
    assert_eq!(after["state"], "pending");
    assert!(after["usage"].is_null());
    assert_eq!(ask().await.status, 201);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_connected_node_shows_its_use_and_its_servers(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await;
    node.heartbeat(vec![ServerStats {
        server_id: server.server.to_string(),
        cpu_percent: 42.5,
        memory_bytes: GIB as u64,
        network_received_bytes: 10,
        network_sent_bytes: 10,
        disk_bytes: 3 * GIB as u64,
    }])
    .await;

    let path = format!("/admin/nodes/{}", node.id);
    let shown = fleet
        .until(&path, "usage", |node| node["usage"].is_object())
        .await;

    assert_eq!(shown["state"], "online");
    assert_eq!(
        shown["usage"],
        json!({ "cpu_percent": 150.0, "memory_bytes": 4 * GIB, "disk_bytes": 20 * GIB })
    );
    assert_eq!(shown["server_count"], 1);
    assert_eq!(shown["memory_allocated_bytes"], 2 * GIB);

    let stats = fleet
        .until(&format!("/servers/{}", server.server), "stats", |server| {
            server["stats"].is_object()
        })
        .await["stats"]
        .clone();
    assert_eq!(stats["cpu_percent"], 42.5);
    assert_eq!(stats["memory_bytes"], GIB);
    assert_eq!(stats["disk_bytes"], 3 * GIB);
    assert_eq!(stats["network_bytes_per_second"], 0.0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_node_silent_for_thirty_seconds_is_offline_and_its_servers_unknown(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await;
    let path = format!("/admin/nodes/{}", node.id);
    let silent_from = tokio::time::Instant::now();
    node.heartbeat(Vec::new()).await;

    tokio::time::sleep(Duration::from_secs(27)).await;
    assert_eq!(fleet.read(&path).await["state"], "online", "too early");
    tokio::time::sleep(Duration::from_secs(5)).await;

    let offline = fleet
        .until(&path, "offline", |node| node["state"] == "offline")
        .await;
    assert!(silent_from.elapsed() >= Duration::from_secs(30));
    assert!(offline["usage"].is_null());
    let shown = fleet.server_state(server.server, "unknown").await;
    assert!(shown["stats"].is_null());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn reconnecting_brings_the_servers_back_from_unknown(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await;
    fleet.state.hub.disconnect(node.id).await;
    fleet.server_state(server.server, "unknown").await;

    let _again = FakeNode::connect(
        fleet.state.hub.clone(),
        node.id,
        vec![(server.server, State::Running)],
    )
    .await;

    fleet.server_state(server.server, "running").await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn allocations_are_added_for_tcp_and_udp_and_existing_ones_are_kept(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let id = uuid(&fleet.new_node("london-01").await["node"]["id"]);
    let path = format!("/admin/nodes/{id}/allocations");

    fleet.allocate(id, "25640").await;
    let first = fleet.read(&path).await;
    fleet.allocate(id, "25640-25642").await;

    let page = fleet.read(&format!("{path}?limit=100")).await;
    let items = page["items"].as_array().expect("items");
    let mut got: Vec<(i64, String)> = items
        .iter()
        .map(|item| {
            assert_eq!(item["ip"], "127.0.0.1", "{item}");
            assert!(item["server_id"].is_null(), "{item}");
            uuid(&item["id"]);
            (
                item["port"].as_i64().expect("port"),
                item["protocol"].as_str().expect("protocol").to_owned(),
            )
        })
        .collect();
    got.sort();
    let expected: Vec<(i64, String)> = (25640..=25642)
        .flat_map(|port| [(port, "tcp".to_owned()), (port, "udp".to_owned())])
        .collect();
    assert_eq!(got, expected);
    for old in first["items"].as_array().expect("items") {
        assert!(items.contains(old), "an existing allocation changed: {old}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn at_most_a_thousand_ports_are_added_at_once(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let id = uuid(&fleet.new_node("london-01").await["node"]["id"]);

    let body = json!({ "ip": "127.0.0.1", "ports": "30000-31000" });
    let reply = fleet
        .post(
            &fleet.admin,
            &format!("/admin/nodes/{id}/allocations"),
            &body,
        )
        .await;
    assert_invalid_fields(&reply, &["ports"]);
    assert_eq!(fleet.count("allocations").await, 0);

    fleet.allocate(id, "30000-30999").await;
    assert_eq!(fleet.count("allocations").await, 2000);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn bad_allocation_fields_are_named(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let id = uuid(&fleet.new_node("london-01").await["node"]["id"]);
    let path = format!("/admin/nodes/{id}/allocations");

    for ports in [
        "",
        "x",
        "0",
        "80",
        "1023",
        "65536",
        "25650-25640",
        "25640-",
        "-25640",
        "25640,25641",
        "1-65535",
    ] {
        let body = json!({ "ip": "127.0.0.1", "ports": ports });
        let reply = fleet.post(&fleet.admin, &path, &body).await;
        assert_eq!(reply.status, 422, "ports {ports:?}: {reply:?}");
        assert_invalid_fields(&reply, &["ports"]);
    }
    for ip in ["", "localhost", "10.0.0.0/24", "999.1.1.1", "127.0.0.1:80"] {
        let body = json!({ "ip": ip, "ports": "25640" });
        let reply = fleet.post(&fleet.admin, &path, &body).await;
        assert_eq!(reply.status, 422, "ip {ip:?}: {reply:?}");
        assert_invalid_fields(&reply, &["ip"]);
    }
    assert_eq!(fleet.count("allocations").await, 0);

    for (ip, ports) in [("0.0.0.0", "1024"), ("::1", "65535")] {
        let body = json!({ "ip": ip, "ports": ports });
        let reply = fleet.post(&fleet.admin, &path, &body).await;
        assert_eq!(reply.status, 201, "{ip} {ports}: {reply:?}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn templates_list_the_bundled_minecraft_server(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let template = fleet.template().await;

    assert_eq!(template["name"], "Minecraft (Paper)");
    assert_eq!(template["symbol"], "Mc");
    assert_eq!(template["version"], 1);
    assert_eq!(
        template["capabilities"],
        json!(["minecraft-java", "plugins"])
    );
    assert_eq!(
        template["images"],
        json!([
            { "label": "Java 25", "image": "ghcr.io/pterodactyl/yolks:java_25" },
            { "label": "Java 21", "image": "ghcr.io/pterodactyl/yolks:java_21" },
            { "label": "Java 17", "image": "ghcr.io/pterodactyl/yolks:java_17" },
            { "label": "Java 11", "image": "ghcr.io/pterodactyl/yolks:java_11" },
            { "label": "Java 8", "image": "ghcr.io/pterodactyl/yolks:java_8" }
        ])
    );
    let variables = template["variables"].as_array().expect("variables");
    assert_eq!(variables.len(), 2);
    assert_eq!(variables[0]["key"], "MINECRAFT_VERSION");
    assert_eq!(variables[0]["label"], "Minecraft version");
    assert_eq!(variables[0]["editable"], true);
    assert_eq!(
        variables[0]["rules"],
        json!({ "type": "string", "min": 1, "max": 32, "pattern": null })
    );
    assert_eq!(variables[1]["key"], "EULA");
    assert_eq!(variables[1]["default"], "false");
    assert_eq!(
        variables[1]["rules"],
        json!({ "type": "boolean", "must_be_true": true, "digits": false })
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn starting_again_does_not_publish_a_template_twice(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let before = fleet.read("/admin/templates").await;

    kurogane::supervisor::start(&kurogane::AppState::new(
        pool.clone(),
        fleet_config(&fleet.data),
    ))
    .await
    .expect("starts again");

    assert_eq!(fleet.read("/admin/templates").await, before);
    assert_eq!(fleet.count("templates").await, BUNDLED.len() as i64);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_the_latest_version_of_a_template_is_listed(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    sqlx::query(
        "INSERT INTO templates (id, slug, version, source, definition) \
         SELECT $1, slug, 2, source, definition FROM templates WHERE slug = 'minecraft-paper'",
    )
    .bind(Uuid::now_v7())
    .execute(&pool)
    .await
    .expect("publish version 2");

    let templates = fleet.read("/admin/templates").await;

    let items = templates["items"].as_array().expect("items");
    assert_eq!(items.len(), BUNDLED.len(), "{templates}");
    let paper: Vec<_> = items
        .iter()
        .filter(|item| item["slug"] == "minecraft-paper")
        .collect();
    assert_eq!(paper.len(), 1, "{templates}");
    assert_eq!(paper[0]["version"], 2);
}
