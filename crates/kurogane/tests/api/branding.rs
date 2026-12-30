//! The panel's own look, from `docs/api/branding.md`. The name in the page is tested with the
//! shell, in `kurogane::branding`.

use axum::http::{Method, header};
use kurogane_db::PgPool;
use serde_json::{Value, json};

use crate::{fleet::*, game::png, people::*, support::*};

const PATH: &str = "/admin/branding";

async fn read(panel: &Panel) -> Value {
    let reply = panel.send(Call::get("/api/v1/branding")).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    reply.json()
}

async fn upload(fleet: &Fleet, user: &User, part: &str, file: Vec<u8>) -> Reply {
    let path = format!("/api/v1{PATH}/{part}");
    let call = Call::new(Method::PUT, &path)
        .origin(ORIGIN)
        .session(&user.token)
        .header("content-type", "image/png")
        .body(file);
    fleet.panel.send(call).await
}

fn refused_field(reply: &Reply, field: &str) -> String {
    assert_problem(reply, 422, "validation_failed");
    let errors = reply.json()["errors"].clone();
    assert_eq!(errors.as_array().map(Vec::len), Some(1), "{errors}");
    assert_eq!(errors[0]["field"], field, "{errors}");
    errors[0]["message"].as_str().expect("a message").to_owned()
}

fn plain() -> Value {
    json!({
        "name": "Kurogane",
        "accent_dark": null,
        "accent_light": null,
        "default_theme": "dark",
        "logo": null,
        "icon": null,
    })
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn anyone_reads_it_and_only_admins_change_it(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    require(&fleet, "nobody").await;
    let ada = fleet.user("ada").await;
    assert_eq!(read(&fleet.panel).await, plain());

    let body = json!({ "name": "Iron Works" });
    let reply = patch(&fleet, &ada, PATH, &body).await;
    assert_problem(&reply, 404, "not_found");
    let reply = upload(&fleet, &ada, "logo", png(4, 4)).await;
    assert_problem(&reply, 404, "not_found");
    let nobody = page(Method::PATCH, PATH, None).json(&body);
    assert_problem(&fleet.panel.send(nobody).await, 401, "unauthenticated");
    let elsewhere = Call::new(Method::PATCH, &format!("/api/v1{PATH}"))
        .origin("https://elsewhere.test")
        .session(&fleet.admin.token)
        .json(&body);
    assert_eq!(fleet.panel.send(elsewhere).await.status, 403);

    let plain_key = make_key(&fleet, &ada, &key_body(&[])).await;
    let call = keyed(Method::PATCH, PATH, &plain_key.key).json(&body);
    assert_problem(&fleet.panel.send(call).await, 404, "not_found");
    assert_eq!(read(&fleet.panel).await, plain());

    let mut acting = key_body(&[]);
    acting["admin"] = json!(true);
    let admin_key = make_key(&fleet, &fleet.admin, &acting).await;
    let call = keyed(Method::PATCH, PATH, &admin_key.key).json(&body);
    let reply = fleet.panel.send(call).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(reply.json()["name"], "Iron Works");
    assert_eq!(read(&fleet.panel).await["name"], "Iron Works");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_name_and_the_accents_are_checked(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let admin = &fleet.admin;

    for name in [
        "",
        "   ",
        &"a".repeat(41),
        "one\ntwo",
        "Iron\u{202e}Works",
        "a\u{200b}",
    ] {
        let reply = patch(&fleet, admin, PATH, &json!({ "name": name })).await;
        refused_field(&reply, "name");
    }
    for accent in ["red", "#fff", "#12345g", "rgb(1,2,3)", "#d98a5b;}"] {
        let reply = patch(&fleet, admin, PATH, &json!({ "accent_dark": accent })).await;
        assert!(refused_field(&reply, "accent_dark").contains("#rrggbb"));
    }
    // Grey that is lost on the lightest dark background, and copper made for dark on light.
    let reply = patch(&fleet, admin, PATH, &json!({ "accent_dark": "#777777" })).await;
    let why = refused_field(&reply, "accent_dark");
    assert_eq!(
        why,
        "Its contrast with the selected background is 3.79 to 1. It needs 4.5 to 1."
    );
    let reply = patch(&fleet, admin, PATH, &json!({ "accent_light": "#d98a5b" })).await;
    let why = refused_field(&reply, "accent_light");
    assert!(why.contains("the selected background"), "{why}");
    // One wrong part keeps the whole change out.
    let body = json!({ "name": "Iron", "accent_light": "#ffffff" });
    refused_field(&patch(&fleet, admin, PATH, &body).await, "accent_light");
    let reply = patch(&fleet, admin, PATH, &json!({ "default_theme": "blue" })).await;
    assert_problem(&reply, 400, "bad_request");
    let reply = patch(&fleet, admin, PATH, &json!({ "logo": null })).await;
    assert_problem(&reply, 400, "bad_request");
    assert_eq!(read(&fleet.panel).await, plain());

    let longest = "é".repeat(40);
    let body = json!({
        "name": format!("  {longest}  "),
        "accent_dark": "#66CCFF",
        "accent_light": "#1d4ed8",
        "default_theme": "system",
    });
    let reply = patch(&fleet, admin, PATH, &body).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    let expected = json!({
        "name": longest,
        "accent_dark": "#66ccff",
        "accent_light": "#1d4ed8",
        "default_theme": "system",
        "logo": null,
        "icon": null,
    });
    assert_eq!(reply.json(), expected);
    assert_eq!(read(&fleet.panel).await, expected);
    // What is left out stays, and null goes back to the panel's own.
    let body = json!({ "name": null, "accent_dark": null });
    let reply = patch(&fleet, admin, PATH, &body).await.json();
    assert_eq!(reply["name"], "Kurogane");
    assert_eq!(reply["accent_dark"], Value::Null);
    assert_eq!(reply["accent_light"], "#1d4ed8");
}

/// A PNG whose header says it is far larger than it is.
fn claims(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let encoder = png::Encoder::new(&mut out, width, height);
    drop(encoder.write_header().expect("header"));
    out
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn pictures_are_checked_and_written_anew(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let admin = &fleet.admin;

    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><script>x()</script></svg>";
    let mut large = png(4, 4);
    large.resize(1024 * 1024 + 1, 0);
    let refused: [Vec<u8>; 7] = [
        svg.to_vec(),
        b"GIF89a".to_vec(),
        png(1025, 1),
        png(1, 1025),
        claims(100_000, 100_000),
        claims(u32::MAX >> 1, u32::MAX >> 1),
        large,
    ];
    for part in ["logo", "icon"] {
        for file in &refused {
            let reply = upload(&fleet, admin, part, file.clone()).await;
            refused_field(&reply, part);
        }
    }
    let reply = upload(&fleet, admin, "icon", png(32, 16)).await;
    assert!(refused_field(&reply, "icon").contains("square"));
    assert_eq!(read(&fleet.panel).await, plain());
    let none = fleet.panel.send(Call::get("/api/v1/branding/logo")).await;
    assert_problem(&none, 404, "not_found");
    assert_eq!(none.headers[header::CACHE_CONTROL], "no-store");

    let clean = png(1024, 16);
    let mut trailing = clean.clone();
    trailing.extend_from_slice(b"<script>alert(1)</script>");
    let reply = upload(&fleet, admin, "logo", trailing).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    let path = reply.json()["logo"].as_str().expect("a path").to_owned();
    assert!(path.starts_with("/api/v1/branding/logo?v="), "{path}");

    let got = fleet.panel.send(Call::get(&path)).await;
    assert_eq!(got.status, 200, "{got:?}");
    assert_eq!(got.media_type(), "image/png");
    assert_eq!(
        got.headers[header::CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    assert!(got.body.starts_with(b"\x89PNG") && got.body.ends_with(b"IEND\xae\x42\x60\x82"));
    let old = fleet.panel.send(Call::get("/api/v1/branding/logo")).await;
    assert_eq!(old.headers[header::CACHE_CONTROL], "no-cache");

    // Another picture has another address.
    let reply = upload(&fleet, admin, "icon", png(16, 16)).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    let reply = upload(&fleet, admin, "logo", png(8, 8)).await;
    assert_ne!(reply.json()["logo"], json!(path));
    for part in ["logo", "icon"] {
        let path = format!("{PATH}/{part}");
        let reply = fleet
            .request(Method::DELETE, &path, Some(admin), None)
            .await;
        assert_eq!(reply.status, 200, "{reply:?}");
    }
    assert_eq!(read(&fleet.panel).await, plain());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn it_is_kept_in_memory_and_read_at_the_start(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    sqlx::query("UPDATE branding SET name = 'Iron Works'")
        .execute(&fleet.pool)
        .await
        .expect("renamed behind the panel's back");
    assert_eq!(read(&fleet.panel).await["name"], "Kurogane");
    kurogane::branding::start(&fleet.state).await.expect("read");
    assert_eq!(read(&fleet.panel).await["name"], "Iron Works");

    // Authenticator apps show the name.
    let ada = fleet.user("ada").await;
    let body = json!({ "password": PASSWORD });
    let reply = fleet.post(&ada, "/account/two-factor/setup", &body).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    let url = reply.json()["otpauth_url"]
        .as_str()
        .expect("a url")
        .to_owned();
    assert!(url.starts_with("otpauth://totp/Iron%20Works:ada?"), "{url}");
}
