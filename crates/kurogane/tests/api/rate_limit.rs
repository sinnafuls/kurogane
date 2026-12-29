//! Failed sign-ins: 10 per account from one network, 100 per account from everywhere and 30 per
//! client address in 15 minutes.

use axum::http::StatusCode;
use kurogane_db::PgPool;
use tokio::task::JoinSet;

use crate::support::*;

/// A different documentation address for each `n` below 200.
fn address(n: usize) -> String {
    format!("203.0.113.{}", n + 1)
}

async fn fail(panel: &Panel, name: &str, peer: &str) {
    let reply = panel.send(Call::login(name, WRONG).from(peer)).await;
    assert_problem(&reply, 401, "invalid_credentials");
}

async fn attempt(panel: &Panel, name: &str, password: &str, peer: &str) -> Reply {
    panel.send(Call::login(name, password).from(peer)).await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ten_failures_lock_an_account_name_even_for_the_right_password(pool: PgPool) {
    create_user(&pool, "ada");
    create_user(&pool, "grace");
    let panel = Panel::new(&pool);

    for _ in 0..10 {
        fail(&panel, "ada", PEER).await;
    }

    let wrong = panel.login("ada", WRONG).await;
    assert!(assert_rate_limited(&wrong) > 14 * 60, "{wrong:?}");
    assert_rate_limited(&panel.login("ada", PASSWORD).await);
    assert!(sessions(&pool).await.is_empty());
    // The limit belongs to the name, not to everyone at this address.
    assert_eq!(panel.login("grace", PASSWORD).await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_stranger_elsewhere_does_not_lock_the_account_out(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    for _ in 0..10 {
        fail(&panel, "ada", &address(0)).await;
    }

    assert_rate_limited(&attempt(&panel, "ada", PASSWORD, &address(0)).await);
    let owner = attempt(&panel, "ada", PASSWORD, &address(1)).await;
    assert_eq!(owner.status, StatusCode::OK, "{owner:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_hundred_failures_from_anywhere_lock_an_account(pool: PgPool) {
    create_user(&pool, "ada");
    create_user(&pool, "grace");
    let panel = Panel::new(&pool);

    for n in 0..100 {
        fail(&panel, "ada", &address(n)).await;
    }

    assert_rate_limited(&attempt(&panel, "ada", PASSWORD, &address(100)).await);
    assert!(sessions(&pool).await.is_empty());
    let other = attempt(&panel, "grace", PASSWORD, &address(100)).await;
    assert_eq!(other.status, StatusCode::OK, "{other:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ninety_nine_failures_from_anywhere_lock_nothing(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    for n in 0..99 {
        fail(&panel, "ada", &address(n)).await;
    }

    let reply = attempt(&panel, "ada", PASSWORD, &address(100)).await;
    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn one_ipv6_network_of_64_bits_shares_an_accounts_count(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    for n in 0..10 {
        fail(&panel, "ada", &format!("2001:db8:1:2::{n:x}")).await;
    }

    assert_rate_limited(&attempt(&panel, "ada", PASSWORD, "2001:db8:1:2:ffff::1").await);
    let next = attempt(&panel, "ada", PASSWORD, "2001:db8:1:3::1").await;
    assert_eq!(next.status, StatusCode::OK, "{next:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn unknown_names_are_limited_like_real_ones(pool: PgPool) {
    let panel = Panel::new(&pool);

    for _ in 0..10 {
        fail(&panel, "nobody", PEER).await;
    }

    assert_rate_limited(&panel.login("nobody", WRONG).await);
    fail(&panel, "somebody", PEER).await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn case_and_surrounding_spaces_do_not_give_a_name_more_attempts(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    for name in [
        "ada", "Ada", "aDa", "adA", "ADA", " ada", "ada ", "  Ada  ", "AdA", "aDA",
    ] {
        fail(&panel, name, PEER).await;
    }

    assert_rate_limited(&panel.login("  aDa ", PASSWORD).await);
}

/// The account lookup folds case with PostgreSQL's `lower()`, which differs from Unicode's
/// full lower-casing for these letters. The limit has to fold the same way.
#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn non_ascii_case_variants_share_the_count_the_lookup_would_match(pool: PgPool) {
    let panel = Panel::new(&pool);

    for (upper, lower) in [
        ("ÄRGER@example.test", "ärger@example.test"),
        ("ΟΔΟΣ@example.test", "οδοσ@example.test"),
        ("İVAN@example.test", "ivan@example.test"),
    ] {
        let same: bool = sqlx::query_scalar("SELECT lower($1) = lower($2)")
            .bind(upper)
            .bind(lower)
            .fetch_one(&pool)
            .await
            .expect("lower()");
        assert!(same, "this database does not fold {upper} to {lower}");

        for _ in 0..5 {
            fail(&panel, upper, PEER).await;
            fail(&panel, lower, PEER).await;
        }
        assert_rate_limited(&panel.login(lower, WRONG).await);
        assert_rate_limited(&panel.login(upper, WRONG).await);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_successful_sign_in_clears_the_account_count(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    for round in 0..2 {
        for _ in 0..9 {
            fail(&panel, "ada", PEER).await;
        }
        let reply = panel.login("ada", PASSWORD).await;
        assert_eq!(reply.status, StatusCode::OK, "round {round}: {reply:?}");
    }
    for _ in 0..10 {
        fail(&panel, "ada", PEER).await;
    }
    assert_rate_limited(&panel.login("ada", PASSWORD).await);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn thirty_failures_lock_a_client_address_whatever_the_name(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    for n in 0..30 {
        fail(&panel, &format!("guess{n}"), PEER).await;
    }

    assert_rate_limited(&panel.login("guess30", WRONG).await);
    assert_rate_limited(&panel.login("ada", PASSWORD).await);
    assert!(sessions(&pool).await.is_empty());
    let elsewhere = attempt(&panel, "ada", PASSWORD, "198.51.100.11").await;
    assert_eq!(elsewhere.status, StatusCode::OK, "{elsewhere:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn successful_sign_ins_neither_add_to_nor_clear_the_address_count(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    for n in 0..29 {
        fail(&panel, &format!("guess{n}"), PEER).await;
    }
    for _ in 0..3 {
        assert_eq!(panel.login("ada", PASSWORD).await.status, StatusCode::OK);
    }

    fail(&panel, "guess29", PEER).await;
    assert_rate_limited(&panel.login("guess30", WRONG).await);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn parallel_attempts_cannot_exceed_the_account_limit(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    let mut attempts = JoinSet::new();
    for _ in 0..25 {
        let panel = panel.clone();
        attempts.spawn(async move { panel.login("ada", WRONG).await });
    }
    let replies = attempts.join_all().await;

    let tried = replies
        .iter()
        .filter(|reply| reply.status == StatusCode::UNAUTHORIZED)
        .count();
    let limited = replies
        .iter()
        .filter(|reply| reply.status == StatusCode::TOO_MANY_REQUESTS)
        .count();
    assert_eq!((tried, limited), (10, 15));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn parallel_attempts_cannot_exceed_the_limit_from_everywhere(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    let mut attempts = JoinSet::new();
    for n in 0..125 {
        let panel = panel.clone();
        attempts.spawn(async move { attempt(&panel, "ada", WRONG, &address(n)).await });
    }
    let replies = attempts.join_all().await;

    let tried = replies
        .iter()
        .filter(|reply| reply.status == StatusCode::UNAUTHORIZED)
        .count();
    let limited = replies
        .iter()
        .filter(|reply| reply.status == StatusCode::TOO_MANY_REQUESTS)
        .count();
    assert_eq!((tried, limited), (100, 25));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn parallel_attempts_cannot_exceed_the_address_limit(pool: PgPool) {
    let panel = Panel::new(&pool);

    let mut attempts = JoinSet::new();
    for n in 0..45 {
        let panel = panel.clone();
        attempts.spawn(async move { panel.login(&format!("guess{n}"), WRONG).await });
    }
    let replies = attempts.join_all().await;

    let tried = replies
        .iter()
        .filter(|reply| reply.status == StatusCode::UNAUTHORIZED)
        .count();
    let limited = replies
        .iter()
        .filter(|reply| reply.status == StatusCode::TOO_MANY_REQUESTS)
        .count();
    assert_eq!((tried, limited), (30, 15));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ipv6_addresses_are_counted_by_their_first_64_bits(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);

    for n in 0..30 {
        let peer = format!("2001:db8:1:2:{n:x}:{n:x}::{n:x}");
        fail(&panel, &format!("guess{n}"), &peer).await;
    }

    let same = attempt(&panel, "ada", PASSWORD, "2001:db8:1:2:ffff:ffff:ffff:ffff").await;
    assert_rate_limited(&same);
    let next = attempt(&panel, "ada", PASSWORD, "2001:db8:1:3::1").await;
    assert_eq!(next.status, StatusCode::OK, "{next:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_username_and_its_email_address_share_one_limit(pool: PgPool) {
    let email = create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    for n in 0..10 {
        let login = if n % 2 == 0 { "ada" } else { &email };
        fail(&panel, login, PEER).await;
    }
    for login in ["ada", &email] {
        assert_rate_limited(&panel.login(login, PASSWORD).await);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_username_and_its_email_address_share_the_limit_from_everywhere(pool: PgPool) {
    let email = create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    for n in 0..100 {
        let login = if n % 2 == 0 { "ada" } else { &email };
        fail(&panel, login, &address(n)).await;
    }
    for login in ["ada", &email] {
        assert_rate_limited(&attempt(&panel, login, PASSWORD, &address(100)).await);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_network_signed_in_from_is_not_locked_out_by_strangers(pool: PgPool) {
    let panel = Panel::new(&pool);
    // The same address again, and another of the same IPv6 network.
    for (name, before, after) in [
        ("ada", "198.51.100.20", "198.51.100.20"),
        ("grace", "2001:db8:1::1", "2001:db8:1:0:ffff::2"),
    ] {
        create_user(&pool, name);
        assert_eq!(attempt(&panel, name, PASSWORD, before).await.status, 200);
        for n in 0..100 {
            fail(&panel, name, &address(n)).await;
        }
        assert_rate_limited(&attempt(&panel, name, PASSWORD, &address(100)).await);
        let reply = attempt(&panel, name, PASSWORD, after).await;
        assert_eq!(reply.status, 200, "{name} from {after}: {reply:?}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_network_signed_in_from_still_has_only_10_tries(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let home = "198.51.100.20";
    assert_eq!(attempt(&panel, "ada", PASSWORD, home).await.status, 200);
    for n in 0..100 {
        fail(&panel, "ada", &address(n)).await;
    }

    for _ in 0..10 {
        fail(&panel, "ada", home).await;
    }

    assert_rate_limited(&attempt(&panel, "ada", PASSWORD, home).await);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn only_the_networks_of_the_last_20_sign_ins_are_spared(pool: PgPool) {
    create_user(&pool, "ada");
    let panel = Panel::new(&pool);
    let (old, kept, recent) = ("198.51.100.30", "198.51.100.31", "198.51.100.32");
    // `kept` is the 20th latest sign-in, and `old` the 21st.
    for peer in [old, kept].into_iter().chain([recent; 19]) {
        assert_eq!(attempt(&panel, "ada", PASSWORD, peer).await.status, 200);
    }
    for n in 0..100 {
        fail(&panel, "ada", &address(n)).await;
    }

    assert_rate_limited(&attempt(&panel, "ada", PASSWORD, old).await);
    assert_eq!(attempt(&panel, "ada", PASSWORD, kept).await.status, 200);
}
