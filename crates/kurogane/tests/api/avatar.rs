//! People's pictures, from `docs/api/accounts.md`.

use axum::http::{Method, header};
use kurogane_db::PgPool;
use serde_json::{Value, json};

use crate::{fleet::*, game::png, people::*, support::*};

async fn upload(fleet: &Fleet, user: &User, file: Vec<u8>) -> Reply {
    let call = Call::new(Method::PUT, "/api/v1/account/avatar")
        .origin(ORIGIN)
        .session(&user.token)
        .header("content-type", "image/png")
        .body(file);
    fleet.panel.send(call).await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_picture_is_set_read_and_removed(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    require(&fleet, "nobody").await;
    let ada = fleet.user("ada").await;
    let bob = fleet.user("bob").await;

    let mut large = png(4, 4);
    large.resize(512 * 1024 + 1, 0);
    for file in [png(32, 16), png(513, 513), b"GIF89a".to_vec(), large] {
        let reply = upload(&fleet, &ada, file).await;
        assert_invalid_fields(&reply, &["avatar"]);
    }
    let key = make_key(&fleet, &ada, &key_body(&[])).await;
    let call = keyed(Method::PUT, "/account/avatar", &key.key);
    assert_problem(&fleet.panel.send(call).await, 403, "forbidden");

    let mut trailing = png(512, 512);
    trailing.extend_from_slice(b"<script>alert(1)</script>");
    let reply = upload(&fleet, &ada, trailing).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    let path = reply.json()["avatar"].as_str().expect("a path").to_owned();
    assert!(path.contains("/avatar?v="), "{path}");
    assert_eq!(
        fleet.get(&ada, "/account").await.json()["user"]["avatar"],
        path
    );
    let listed = fleet.read("/admin/users").await;
    let shown: Vec<&Value> = listed["items"]
        .as_array()
        .expect("people")
        .iter()
        .filter(|entry| entry["user"]["avatar"] != Value::Null)
        .map(|entry| &entry["user"]["avatar"])
        .collect();
    assert_eq!(shown, [&json!(path)]);

    let got = fleet.panel.send(Call::get(&path).session(&bob.token)).await;
    assert_eq!(got.status, 200, "{got:?}");
    assert_eq!(got.media_type(), "image/png");
    assert_eq!(
        got.headers[header::CACHE_CONTROL],
        "private, max-age=31536000, immutable"
    );
    assert!(got.body.ends_with(b"IEND\xae\x42\x60\x82"));
    let bare = path.split('?').next().expect("a path");
    let old = fleet.panel.send(Call::get(bare).session(&bob.token)).await;
    assert_eq!(old.headers[header::CACHE_CONTROL], "no-cache");
    let nobody = fleet.panel.send(Call::get(&path)).await;
    assert_problem(&nobody, 401, "unauthenticated");
    assert_eq!(nobody.headers[header::CACHE_CONTROL], "no-store");

    let reply = fleet
        .request(Method::DELETE, "/account/avatar", Some(&ada), None)
        .await;
    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(reply.json()["avatar"], Value::Null);
    let gone = fleet.panel.send(Call::get(&path).session(&bob.token)).await;
    assert_problem(&gone, 404, "not_found");
}
