//! Which address counts as the client, directly and behind trusted proxies. The address
//! shows in the session row and in the per-address rate limit.
//!
//! A panel listening on `[::]` sees IPv4 clients as `::ffff:a.b.c.d`.

use axum::http::StatusCode;
use kurogane_db::PgPool;

use crate::support::*;

const PROXY: &str = "10.0.0.1";

fn behind_proxies(pool: &PgPool) -> Panel {
    Panel::with(pool, config(ORIGIN, &["10.0.0.0/8", "2001:db8:ffff::/48"]))
}

/// Signs in with these `X-Forwarded-For` header lines and returns the recorded address.
async fn recorded(panel: &Panel, pool: &PgPool, peer: &str, forwarded: &[&str]) -> String {
    sqlx::query("DELETE FROM sessions")
        .execute(pool)
        .await
        .expect("clear sessions");
    let mut call = Call::login("ada", PASSWORD).from(peer);
    for line in forwarded {
        call = call.header("x-forwarded-for", line);
    }
    let reply = panel.send(call).await;
    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    only_session(pool).await.last_ip
}

fn forwarded(name: &str, password: &str, chain: &str) -> Call {
    Call::login(name, password)
        .from(PROXY)
        .header("x-forwarded-for", chain)
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn forwarded_for_is_ignored_from_an_untrusted_peer(pool: PgPool) {
    create_user(&pool, "ada");

    let without_proxies = Panel::new(&pool);
    let address = recorded(&without_proxies, &pool, PROXY, &["203.0.113.5"]).await;
    assert_eq!(address, PROXY);

    let panel = behind_proxies(&pool);
    let address = recorded(&panel, &pool, PEER, &["203.0.113.5"]).await;
    assert_eq!(address, PEER);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn client_is_the_rightmost_address_that_is_not_a_trusted_proxy(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = behind_proxies(&pool);

    let cases: [(&[&str], &str); 5] = [
        (&["203.0.113.5"], "203.0.113.5"),
        (&["203.0.113.7, 198.51.100.7"], "198.51.100.7"),
        (
            &["203.0.113.7, 198.51.100.7, 10.0.0.2, 10.9.9.9"],
            "198.51.100.7",
        ),
        // Several header lines are one list, in order.
        (&["203.0.113.7", "198.51.100.7, 10.0.0.2"], "198.51.100.7"),
        (
            &["203.0.113.7, 2001:db8:5::1, 2001:db8:ffff::2"],
            "2001:db8:5::1",
        ),
    ];
    for (chain, client) in cases {
        let address = recorded(&panel, &pool, PROXY, chain).await;
        assert_eq!(address, client, "{chain:?}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_trusted_proxy_that_forwards_nothing_is_the_client(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = behind_proxies(&pool);

    assert_eq!(recorded(&panel, &pool, PROXY, &[]).await, PROXY);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_single_proxy_address_can_be_trusted(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::with(&pool, config(ORIGIN, &["10.0.0.1/32"]));

    let address = recorded(&panel, &pool, PROXY, &["203.0.113.5"]).await;
    assert_eq!(address, "203.0.113.5");
    let address = recorded(&panel, &pool, "10.0.0.2", &["203.0.113.5"]).await;
    assert_eq!(address, "10.0.0.2");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn an_untrusted_peer_cannot_escape_the_limit_by_forging_forwarded_for(pool: PgPool) {
    let panel = behind_proxies(&pool);

    for n in 0..30 {
        let call = Call::login(&format!("guess{n}"), WRONG)
            .header("x-forwarded-for", &format!("203.0.113.{n}"));
        assert_problem(&panel.send(call).await, 401, "invalid_credentials");
    }

    let call = Call::login("guess30", WRONG).header("x-forwarded-for", "203.0.113.99");
    assert_rate_limited(&panel.send(call).await);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn clients_behind_a_proxy_are_limited_separately(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = behind_proxies(&pool);

    for n in 0..30 {
        // Whatever the client put in front, the proxy appended its real address.
        let chain = format!("192.0.2.{n}, 203.0.113.5");
        let call = forwarded(&format!("guess{n}"), WRONG, &chain);
        assert_problem(&panel.send(call).await, 401, "invalid_credentials");
    }

    let same = forwarded("ada", PASSWORD, "192.0.2.200, 203.0.113.5");
    assert_rate_limited(&panel.send(same).await);
    let other = panel.send(forwarded("ada", PASSWORD, "203.0.113.6")).await;
    assert_eq!(other.status, StatusCode::OK, "{other:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn forwarded_ipv6_clients_are_counted_by_their_first_64_bits(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = behind_proxies(&pool);

    for n in 0..30 {
        let call = forwarded(&format!("guess{n}"), WRONG, &format!("2001:db8:1:2::{n:x}"));
        assert_problem(&panel.send(call).await, 401, "invalid_credentials");
    }

    let same = forwarded("ada", PASSWORD, "2001:db8:1:2:abcd::1");
    assert_rate_limited(&panel.send(same).await);
    let other = panel
        .send(forwarded("ada", PASSWORD, "2001:db8:1:3::1"))
        .await;
    assert_eq!(other.status, StatusCode::OK, "{other:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ipv4_mapped_addresses_are_recorded_as_ipv4(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = behind_proxies(&pool);

    let direct = recorded(&panel, &pool, "::ffff:192.0.2.44", &[]).await;
    assert_eq!(direct, "192.0.2.44");
    let forwarded = recorded(&panel, &pool, PROXY, &["::ffff:203.0.113.5"]).await;
    assert_eq!(forwarded, "203.0.113.5");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ipv4_mapped_addresses_match_ipv4_proxy_ranges(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = behind_proxies(&pool);

    let peer = recorded(&panel, &pool, "::ffff:10.0.0.1", &["203.0.113.5"]).await;
    assert_eq!(peer, "203.0.113.5");
    let chain = "203.0.113.7, ::ffff:10.0.0.2";
    let hop = recorded(&panel, &pool, PROXY, &[chain]).await;
    assert_eq!(hop, "203.0.113.7");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ipv4_mapped_addresses_are_limited_as_the_ipv4_address(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let from = |name: &str, password: &str, peer: &str| Call::login(name, password).from(peer);

    for n in 0..15 {
        for (form, peer) in ["198.51.100.20", "::ffff:198.51.100.20"].iter().enumerate() {
            let call = from(&format!("guess{form}-{n}"), WRONG, peer);
            assert_problem(&panel.send(call).await, 401, "invalid_credentials");
        }
    }

    for peer in ["198.51.100.20", "::ffff:198.51.100.20"] {
        assert_rate_limited(&panel.send(from("ada", PASSWORD, peer)).await);
    }
    // Counted by /64, every IPv4 client would share one limit.
    for peer in ["198.51.100.21", "::ffff:198.51.100.22"] {
        let reply = panel.send(from("ada", PASSWORD, peer)).await;
        assert_eq!(reply.status, StatusCode::OK, "{peer}: {reply:?}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn forwarded_ipv4_mapped_addresses_are_limited_as_the_ipv4_address(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = behind_proxies(&pool);

    for n in 0..30 {
        let chain = ["203.0.113.5", "::ffff:203.0.113.5"][n % 2];
        let call = forwarded(&format!("guess{n}"), WRONG, chain);
        assert_problem(&panel.send(call).await, 401, "invalid_credentials");
    }

    for chain in ["203.0.113.5", "::ffff:203.0.113.5"] {
        let call = forwarded("ada", PASSWORD, chain);
        assert_rate_limited(&panel.send(call).await);
    }
    let call = forwarded("ada", PASSWORD, "::ffff:203.0.113.6");
    let other = panel.send(call).await;
    assert_eq!(other.status, StatusCode::OK, "{other:?}");
}
