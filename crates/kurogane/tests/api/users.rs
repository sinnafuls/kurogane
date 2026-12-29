//! `/admin/users`, from `docs/api/accounts.md`.

use axum::http::Method;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::{fleet::*, people::*, support::*};

fn one(user: &User) -> String {
    format!("/admin/users/{}", user.id)
}

async fn set_admin(fleet: &Fleet, by: &User, user: &User, is_admin: bool) -> Reply {
    let body = json!({ "is_admin": is_admin });
    patch(fleet, by, &one(user), &body).await
}

async fn admins(fleet: &Fleet) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM users WHERE is_admin")
        .fetch_one(&fleet.pool)
        .await
        .expect("count admins")
}

fn names(page: &Value) -> Vec<String> {
    let mut names: Vec<String> = page["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|entry| {
            entry["user"]["username"]
                .as_str()
                .expect("a name")
                .to_owned()
        })
        .collect();
    names.sort();
    names
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_list_says_who_has_two_factor_servers_and_was_active(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let ada = fleet.user("ada").await;
    enable_two_factor(&fleet, &ada).await;
    fleet.set_owner(server, &ada).await;
    let grace = fleet.user("grace").await;
    execute(
        &fleet.pool,
        "DELETE FROM sessions WHERE user_id = $1",
        grace.id,
    )
    .await;

    let page = fleet.read("/admin/users").await;

    assert_eq!(page["total"], 3, "{page}");
    assert_eq!(page["next_cursor"], Value::Null);
    let entry = |name: &str| {
        page["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|entry| entry["user"]["username"] == name)
            .unwrap_or_else(|| panic!("no {name} in {page}"))
            .clone()
    };
    let ada_entry = entry("ada");
    assert_eq!(ada_entry["two_factor"], true);
    assert_eq!(ada_entry["server_count"], 1);
    assert_eq!(ada_entry["user"]["id"], ada.id.to_string());
    assert_eq!(ada_entry["user"]["email"], "ada@example.test");
    assert_eq!(ada_entry["user"]["is_admin"], false);
    assert!(ada_entry["last_active_at"].is_string(), "{ada_entry}");
    let grace_entry = entry("grace");
    assert_eq!(grace_entry["two_factor"], false);
    assert_eq!(grace_entry["server_count"], 0);
    assert_eq!(grace_entry["last_active_at"], Value::Null);
    assert_eq!(entry("root")["user"]["is_admin"], true);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_list_is_filtered_by_role_and_by_part_of_a_name_or_address(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    for name in ["ada", "adam", "gr_ce", "grace"] {
        fleet.user(name).await;
    }

    for (query, expected) in [
        ("role=admin", vec!["root"]),
        ("role=user", vec!["ada", "adam", "gr_ce", "grace"]),
        ("q=ADA", vec!["ada", "adam"]),
        ("q=am@example", vec!["adam"]),
        ("q=gr_", vec!["gr_ce"]),
        ("q=%25", vec![]),
        ("q=ada&role=admin", vec![]),
    ] {
        let page = fleet.read(&format!("/admin/users?{query}")).await;
        assert_eq!(names(&page), expected, "{query}");
        assert_eq!(page["total"], expected.len(), "{query}");
    }
    for query in ["role=owner", "limit=0", "limit=101", "cursor=nonsense"] {
        let reply = fleet
            .get(&fleet.admin, &format!("/admin/users?{query}"))
            .await;
        assert_problem(&reply, 422, "validation_failed");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_pages_together_hold_everyone_once(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    for n in 0..5 {
        fleet.user(&format!("user{n}")).await;
    }

    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = fleet.read(&format!("/admin/users?limit=2{cursor}")).await;
        assert_eq!(page["total"], 6);
        assert!(page["items"].as_array().is_some_and(|i| i.len() <= 2));
        seen.extend(names(&page));
        match page["next_cursor"].as_str() {
            Some(next) => cursor = format!("&cursor={next}"),
            None => break,
        }
    }
    seen.sort();
    assert_eq!(seen, ["root", "user0", "user1", "user2", "user3", "user4"]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn becoming_or_ceasing_to_be_an_admin_holds_at_once(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    assert_problem(&fleet.get(&ada, "/admin/users").await, 404, "not_found");

    // Admins must use two-factor; without it ada would first be asked to set it up.
    enable_two_factor(&fleet, &ada).await;

    let reply = set_admin(&fleet, &fleet.admin, &ada, true).await;
    let entry = assert_status(&reply, 200).json();
    assert_eq!(entry["user"]["is_admin"], true);
    assert_status(&fleet.get(&ada, "/admin/users").await, 200);

    assert_status(&set_admin(&fleet, &ada, &fleet.admin, false).await, 200);
    let reply = fleet.get(&fleet.admin, "/admin/users").await;
    assert_problem(&reply, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_last_admin_stays_an_admin_and_stays(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;

    let reply = set_admin(&fleet, &fleet.admin, &fleet.admin, false).await;
    assert_problem(&reply, 409, "last_admin");
    let reply = delete(&fleet, &fleet.admin, &one(&fleet.admin)).await;
    assert_problem(&reply, 409, "last_admin");
    assert_eq!(admins(&fleet).await, 1);
    // Saying what already is so is no problem.
    assert_status(
        &set_admin(&fleet, &fleet.admin, &fleet.admin, true).await,
        200,
    );
}

/// Two admins do `act` to each other at the same moment, over and over.
async fn at_once(pool: PgPool, act: impl Fn(&User, &User) -> Call, done: u16) {
    let fleet = Fleet::start(&pool).await;
    for round in 0..15 {
        let one = user(&fleet.pool, &format!("a{round}"), true).await;
        let other = user(&fleet.pool, &format!("b{round}"), true).await;
        sqlx::query("UPDATE users SET is_admin = (id = $1 OR id = $2)")
            .bind(one.id)
            .bind(other.id)
            .execute(&fleet.pool)
            .await
            .expect("two admins");

        let mut attempts = JoinSet::new();
        for call in [act(&one, &other), act(&other, &one)] {
            let panel = fleet.panel.clone();
            attempts.spawn(async move { panel.send(call).await });
        }
        let replies = attempts.join_all().await;

        assert_eq!(admins(&fleet).await, 1, "round {round}: {replies:?}");
        let succeeded = replies.iter().filter(|reply| reply.status == done).count();
        assert_eq!(succeeded, 1, "round {round}: {replies:?}");
        for reply in replies.iter().filter(|reply| reply.status != done) {
            // The loser is refused as the last admin, or has stopped being one by then, which
            // for a deleted account ends the session.
            assert!(
                [401, 404, 409].contains(&reply.status.as_u16()),
                "round {round}: {reply:?}"
            );
        }
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_admins_cannot_demote_each_other_at_once(pool: PgPool) {
    at_once(
        pool,
        |by, whom| page(Method::PATCH, &one(whom), Some(by)).json(&json!({ "is_admin": false })),
        200,
    )
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_admins_cannot_delete_each_other_at_once(pool: PgPool) {
    at_once(
        pool,
        |by, whom| page(Method::DELETE, &one(whom), Some(by)),
        204,
    )
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_admins_cannot_both_step_down_at_once(pool: PgPool) {
    at_once(
        pool,
        |by, _| page(Method::PATCH, &one(by), Some(by)).json(&json!({ "is_admin": false })),
        200,
    )
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn someone_who_owns_servers_is_not_deleted(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let ada = fleet.user("ada").await;
    fleet.set_owner(server, &ada).await;

    let reply = delete(&fleet, &fleet.admin, &one(&ada)).await;

    assert_problem(&reply, 409, "user_in_use");
    assert_status(&fleet.get(&ada, "/servers").await, 200);

    fleet.set_owner(server, &fleet.admin).await;
    assert_status(&delete(&fleet, &fleet.admin, &one(&ada)).await, 204);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn deleting_someone_ends_their_sessions_keys_memberships_and_passwords(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let node = fleet.node("london-01").await;
    let server = fleet.running(&node, "smp").await.server;
    let ada = fleet.user("ada").await;
    fleet
        .share(server, &ada, &["files.sftp", "console.read"])
        .await;
    let key = make_key(&fleet, &ada, &key_body(&["console.read"])).await;
    let path = format!("/servers/{server}/sftp/password");
    let reply = fleet.request(Method::POST, &path, Some(&ada), None).await;
    assert_status(&reply, 201);
    let grace = fleet.user("grace").await;
    fleet.share(server, &grace, &["console.read"]).await;

    assert_status(&delete(&fleet, &fleet.admin, &one(&ada)).await, 204);

    assert_problem(&fleet.get(&ada, "/servers").await, 401, "unauthenticated");
    let keyed_reply = fleet
        .panel
        .send(keyed(Method::GET, "/servers", &key.key))
        .await;
    assert_problem(&keyed_reply, 401, "unauthenticated");
    assert_problem(
        &fleet.panel.login("ada", PASSWORD).await,
        401,
        "invalid_credentials",
    );
    assert_eq!(fleet.count("api_keys").await, 0);
    assert_eq!(fleet.count("sftp_credentials").await, 0);
    assert_eq!(fleet.count("server_members").await, 1, "grace stays");
    assert_status(&fleet.get(&grace, "/servers").await, 200);
    let reply = delete(&fleet, &fleet.admin, &one(&ada)).await;
    assert_problem(&reply, 404, "not_found");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_unknown_user_is_not_found(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let nobody = format!("/admin/users/{}", Uuid::now_v7());

    for (method, rest, body) in [
        (Method::PATCH, "", Some(json!({ "is_admin": true }))),
        (Method::DELETE, "", None),
        (Method::POST, "/password-reset", None),
        (Method::DELETE, "/two-factor", None),
        (Method::DELETE, "/sessions", None),
    ] {
        let path = format!("{nobody}{rest}");
        let reply = fleet
            .request(method, &path, Some(&fleet.admin), body.as_ref())
            .await;
        assert_problem(&reply, 404, "not_found");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn removing_two_factor_for_a_lost_phone_also_ends_the_sessions(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    enable_two_factor(&fleet, &ada).await;

    let path = format!("{}/two-factor", one(&ada));
    assert_status(&delete(&fleet, &fleet.admin, &path).await, 204);

    assert_problem(&fleet.get(&ada, "/servers").await, 401, "unauthenticated");
    assert_status(&fleet.panel.login("ada", PASSWORD).await, 200);
    assert_eq!(fleet.count("recovery_codes").await, 0);
    assert_status(&fleet.panel.session(&fleet.admin.token).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn removing_two_factor_drops_a_setup_under_way_and_nothing_else(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let setup = begin_two_factor(&fleet, &ada).await;
    let secret = base32(setup["secret"].as_str().expect("a secret"));
    let recorded = audit_rows(&fleet.pool).await;

    let path = format!("{}/two-factor", one(&ada));
    assert_status(&delete(&fleet, &fleet.admin, &path).await, 204);

    assert_eq!(audit_rows(&fleet.pool).await, recorded);
    assert_status(&fleet.get(&ada, "/account").await, 200);
    let body = json!({ "code": totp(&secret, steady_step().await) });
    let reply = fleet.post(&ada, "/account/two-factor/enable", &body).await;
    assert_problem(&reply, 409, "conflict");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_admin_ends_all_of_someones_sessions_and_api_keys(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let second = session(&fleet.pool, ada.id).await;
    let grace = fleet.user("grace").await;
    let theirs = make_key(&fleet, &ada, &key_body(&[])).await;
    let others = make_key(&fleet, &grace, &key_body(&[])).await;

    let path = format!("{}/sessions", one(&ada));
    assert_status(&delete(&fleet, &fleet.admin, &path).await, 204);

    for (key, status) in [(&theirs, 401), (&others, 200)] {
        let call = keyed(Method::GET, "/servers", &key.key);
        assert_status(&fleet.panel.send(call).await, status);
    }

    for token in [&ada.token, &second] {
        assert_problem(&fleet.panel.session(token).await, 401, "unauthenticated");
    }
    assert_status(&fleet.panel.session(&grace.token).await, 200);
    assert_status(&fleet.panel.login("ada", PASSWORD).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn someone_made_an_admin_is_asked_for_two_factor_in_open_sessions(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let second = session(&fleet.pool, ada.id).await;
    assert_status(&fleet.get(&ada, "/servers").await, 200);

    assert_status(&set_admin(&fleet, &fleet.admin, &ada, true).await, 200);

    for token in [&ada.token, &second] {
        let session = fleet.panel.session(token).await;
        let session = assert_status(&session, 200).json();
        assert_eq!(session["two_factor_setup_required"], true, "{session}");
    }
    for path in ["/servers", "/admin/users"] {
        let reply = fleet.get(&ada, path).await;
        assert_problem(&reply, 403, "two_factor_setup_required");
    }
    enable_two_factor(&fleet, &ada).await;
    assert_status(&fleet.get(&ada, "/admin/users").await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_demotion_takes_the_setup_demand_from_open_sessions(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let second = session(&fleet.pool, ada.id).await;
    assert_status(&set_admin(&fleet, &fleet.admin, &ada, true).await, 200);
    let asked = fleet.get(&ada, "/servers").await;
    assert_problem(&asked, 403, "two_factor_setup_required");

    assert_status(&set_admin(&fleet, &fleet.admin, &ada, false).await, 200);

    for token in [&ada.token, &second] {
        let session = fleet.panel.session(token).await;
        let session = assert_status(&session, 200).json();
        assert_eq!(session["two_factor_setup_required"], false, "{session}");
    }
    assert_status(&fleet.get(&ada, "/servers").await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_demotion_leaves_the_demand_on_someone_who_still_must(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    require(&fleet, "everyone").await;
    let mut ada = fleet.user("ada").await;
    // A sign-in under the rule is asked to set two-factor up.
    let call = sign_in("ada", PASSWORD, None, "192.0.2.44");
    ada.token = assert_status(&fleet.panel.send(call).await, 200).token();
    assert_status(&set_admin(&fleet, &fleet.admin, &ada, true).await, 200);

    assert_status(&set_admin(&fleet, &fleet.admin, &ada, false).await, 200);

    let asked = fleet.get(&ada, "/servers").await;
    assert_problem(&asked, 403, "two_factor_setup_required");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_promotion_asks_nothing_where_the_rule_does_not_apply(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    require(&fleet, "nobody").await;
    let ada = fleet.user("ada").await;

    assert_status(&set_admin(&fleet, &fleet.admin, &ada, true).await, 200);

    let session = fleet.panel.session(&ada.token).await.json();
    assert_eq!(session["two_factor_setup_required"], false, "{session}");
    assert_status(&fleet.get(&ada, "/admin/users").await, 200);
}
