//! Two-factor sign-in, from `docs/api/accounts.md`.

use std::process::{Command, Stdio};

use axum::http::Method;
use kurogane::{AppState, secret_key};
use kurogane_db::PgPool;
use serde_json::{Value, json};
use tokio::task::JoinSet;

use crate::{fleet::*, people::*, support::*};

const HOME: &str = "198.51.100.20";

/// A different documentation address for each `n` below 200.
fn elsewhere(n: usize) -> String {
    format!("203.0.113.{}", n + 1)
}

struct Setup {
    fleet: Fleet,
    ada: User,
    two: TwoFactor,
}

async fn setup(pool: &PgPool) -> Setup {
    let fleet = Fleet::start(pool).await;
    let ada = fleet.user("ada").await;
    let two = enable_two_factor(&fleet, &ada).await;
    Setup { fleet, ada, two }
}

impl Setup {
    async fn attempt(&self, code: Option<&str>, peer: &str) -> Reply {
        self.fleet
            .panel
            .send(sign_in("ada", PASSWORD, code, peer))
            .await
    }

    async fn code(&self, code: &str) -> Reply {
        self.attempt(Some(code), HOME).await
    }

    fn now(&self, step: i64) -> String {
        totp(&self.two.secret, step)
    }

    async fn account(&self) -> Value {
        let reply = self.fleet.get(&self.ada, "/account").await;
        assert_status(&reply, 200).json()
    }
}

/// Guards the authenticator app the other tests use.
#[test]
fn the_tests_own_codes_match_rfc_6238() {
    let secret = b"12345678901234567890";
    for (time, digits) in [
        (59_i64, "287082"),
        (1_111_111_109, "081804"),
        (1_111_111_111, "050471"),
        (1_234_567_890, "005924"),
        (2_000_000_000, "279037"),
        (20_000_000_000, "353130"),
    ] {
        assert_eq!(totp(secret, time / 30), digits, "at {time}");
    }
    assert_eq!(base32("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"), secret);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn setting_up_answers_with_the_secret_an_address_and_a_qr_code(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;

    let setup = begin_two_factor(&fleet, &ada).await;

    let secret = setup["secret"].as_str().expect("a secret");
    assert!(base32(secret).len() >= 20, "a short secret: {secret}");
    let url = url::Url::parse(setup["otpauth_url"].as_str().expect("a url")).expect("a URL");
    assert_eq!(url.scheme(), "otpauth");
    assert_eq!(url.host_str(), Some("totp"));
    let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(query.get("secret").map(|s| base32(s)), Some(base32(secret)));
    // Apps take SHA-1, 6 digits and 30 seconds when the address does not say.
    for (name, value) in [("algorithm", "SHA1"), ("digits", "6"), ("period", "30")] {
        assert!(
            query.get(name).is_none_or(|given| given == value),
            "{name} in {url}"
        );
    }
    let rows: Vec<&str> = setup["qr"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row.as_str().expect("a row"))
        .collect();
    assert!(rows.len() >= 21, "{} rows", rows.len());
    for row in &rows {
        assert_eq!(row.len(), rows.len(), "not square");
        assert!(row.chars().all(|c| c == '0' || c == '1'), "{row}");
    }
    // The finder pattern in the corner: there is no margin around it.
    assert!(rows[0].starts_with("1111111"), "{}", rows[0]);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn nothing_changes_until_a_right_code_turns_it_on(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let begun = begin_two_factor(&fleet, &ada).await;
    let secret = base32(begun["secret"].as_str().expect("a secret"));

    let body = json!({ "code": wrong_code(&secret) });
    let reply = fleet.post(&ada, "/account/two-factor/enable", &body).await;

    assert_invalid_fields(&reply, &["code"]);
    let account = fleet.get(&ada, "/account").await.json();
    assert_eq!(account["two_factor"], false);
    assert_eq!(account["recovery_codes_left"], 0);
    let signed_in = fleet.panel.send(sign_in("ada", PASSWORD, None, HOME)).await;
    assert_status(&signed_in, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_setup_begun_again_voids_the_one_before(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let first = begin_two_factor(&fleet, &ada).await;
    let second = begin_two_factor(&fleet, &ada).await;
    let first = base32(first["secret"].as_str().expect("a secret"));
    let second = base32(second["secret"].as_str().expect("a secret"));
    assert_ne!(first, second);
    let step = steady_step().await;

    let body = json!({ "code": totp(&first, step) });
    let stale = fleet.post(&ada, "/account/two-factor/enable", &body).await;
    assert_invalid_fields(&stale, &["code"]);
    let body = json!({ "code": totp(&second, step) });
    let fresh = fleet.post(&ada, "/account/two-factor/enable", &body).await;
    assert_status(&fresh, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_setup_not_finished_within_ten_minutes_is_void(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let begun = begin_two_factor(&fleet, &ada).await;
    let secret = base32(begun["secret"].as_str().expect("a secret"));
    execute(
        &fleet.pool,
        "UPDATE users SET totp_pending_at = now() - interval '11 minutes' WHERE id = $1",
        ada.id,
    )
    .await;

    let body = json!({ "code": totp(&secret, steady_step().await) });
    let reply = fleet.post(&ada, "/account/two-factor/enable", &body).await;

    assert!(
        matches!(reply.status.as_u16(), 409 | 422),
        "an old setup was accepted: {reply:?}"
    );
    assert_eq!(
        fleet.get(&ada, "/account").await.json()["two_factor"],
        false
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_wrong_password_is_named_and_counts_like_a_failed_sign_in(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let body = json!({ "password": WRONG });

    for _ in 0..10 {
        let reply = fleet.post(&ada, "/account/two-factor/setup", &body).await;
        assert_invalid_fields(&reply, &["password"]);
    }

    let reply = fleet.post(&ada, "/account/two-factor/setup", &body).await;
    assert_problem(&reply, 429, "rate_limited");
    let right = json!({ "password": PASSWORD });
    let reply = fleet.post(&ada, "/account/two-factor/setup", &right).await;
    assert_problem(&reply, 429, "rate_limited");
    assert_rate_limited(&fleet.panel.login("ada", PASSWORD).await);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_needs_two_factor_off_or_on_is_a_conflict_otherwise(pool: PgPool) {
    let t = setup(&pool).await;
    let password = json!({ "password": PASSWORD });

    let again = t
        .fleet
        .post(&t.ada, "/account/two-factor/setup", &password)
        .await;
    assert_problem(&again, 409, "conflict");

    let grace = t.fleet.user("grace").await;
    for path in [
        "/account/two-factor/recovery-codes",
        "/account/two-factor/disable",
    ] {
        let reply = t.fleet.post(&grace, path, &password).await;
        assert_problem(&reply, 409, "conflict");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_sign_in_then_needs_a_code_and_each_mistake_has_its_own_answer(pool: PgPool) {
    let t = setup(&pool).await;
    let step = steady_step().await;

    let no_code = t.attempt(None, HOME).await;
    assert_problem(&no_code, 401, "two_factor_required");
    assert!(no_code.session_cookies().is_empty(), "{no_code:?}");

    let wrong = t.code(&wrong_code(&t.two.secret)).await;
    assert_problem(&wrong, 401, "invalid_code");
    assert!(wrong.session_cookies().is_empty(), "{wrong:?}");

    for code in [None, Some(t.now(step))] {
        let reply = t
            .fleet
            .panel
            .send(sign_in("ada", WRONG, code.as_deref(), HOME))
            .await;
        assert_problem(&reply, 401, "invalid_credentials");
    }

    let right = t.code(&t.now(step)).await;
    assert_status(&right, 200);
    assert_eq!(right.json()["two_factor_setup_required"], false);
    assert!(!right.token().is_empty());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn codes_one_step_either_side_are_taken_and_two_steps_are_not(pool: PgPool) {
    let t = setup(&pool).await;
    let step = steady_step().await;
    // As if no code had been used yet.
    let forget = "UPDATE users SET totp_last_step = 0 WHERE id = $1";

    for (offset, status) in [(-2, 401), (2, 401), (-1, 200), (0, 200), (1, 200)] {
        execute(&t.fleet.pool, forget, t.ada.id).await;
        let reply = t.code(&t.now(step + offset)).await;
        assert_eq!(reply.status, status, "{offset} steps from now: {reply:?}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_used_step_and_earlier_ones_are_never_taken_again(pool: PgPool) {
    let t = setup(&pool).await;
    let step = steady_step().await;

    assert_status(&t.code(&t.now(step)).await, 200);
    assert_problem(&t.code(&t.now(step)).await, 401, "invalid_code");
    assert_problem(&t.code(&t.now(step - 1)).await, 401, "invalid_code");
    assert_status(&t.code(&t.now(step + 1)).await, 200);
    assert_problem(&t.code(&t.now(step + 1)).await, 401, "invalid_code");
    assert_problem(&t.code(&t.now(step)).await, 401, "invalid_code");

    // The step is remembered by the account, not by the process.
    let restarted = Panel::new(&t.fleet.pool);
    let state = AppState::new(t.fleet.pool.clone(), fleet_config(&t.fleet.data));
    secret_key::start(&state).await.expect("the key");
    drop(restarted);
    let restarted = Panel::from_state(state);
    let reply = restarted
        .send(sign_in("ada", PASSWORD, Some(&t.now(step + 1)), HOME))
        .await;
    assert_problem(&reply, 401, "invalid_code");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn one_code_sent_many_times_at_once_signs_in_once(pool: PgPool) {
    let t = setup(&pool).await;
    let code = t.now(steady_step().await);

    let mut attempts = JoinSet::new();
    for n in 0..8 {
        let panel = t.fleet.panel.clone();
        let call = sign_in("ada", PASSWORD, Some(&code), &elsewhere(n));
        attempts.spawn(async move { panel.send(call).await });
    }
    let replies = attempts.join_all().await;

    let accepted = replies.iter().filter(|reply| reply.status == 200).count();
    assert_eq!(accepted, 1, "{replies:?}");
    for reply in replies.iter().filter(|reply| reply.status != 200) {
        assert_problem(reply, 401, "invalid_code");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn spaces_hyphens_and_letter_case_in_a_code_do_not_matter(pool: PgPool) {
    let t = setup(&pool).await;
    let step = steady_step().await;

    let digits = t.now(step);
    let spaced = format!(" {} {} ", &digits[..3], &digits[3..]);
    assert_status(&t.code(&spaced).await, 200);
    let hyphened = t.now(step + 1);
    let hyphened = format!("{}-{}", &hyphened[..3], &hyphened[3..]);
    assert_status(&t.code(&hyphened).await, 200);

    let bare = t.two.recovery[0].replace('-', "");
    assert_status(&t.code(&bare.to_ascii_uppercase()).await, 200);
    let chopped: String = t.two.recovery[1]
        .chars()
        .filter(|c| *c != '-')
        .flat_map(|c| [c.to_ascii_lowercase(), ' '])
        .collect();
    assert_status(&t.code(&chopped).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn there_are_ten_recovery_codes_and_each_signs_in_once(pool: PgPool) {
    let t = setup(&pool).await;
    let mut codes = t.two.recovery.clone();
    codes.sort();
    codes.dedup();
    assert_eq!(codes.len(), 10, "{codes:?}");
    for code in &codes {
        // 80 bits are 16 characters of base32, 20 of hexadecimal.
        let length = code.chars().filter(char::is_ascii_alphanumeric).count();
        assert!(length >= 14, "too short for 80 bits: {code}");
    }
    assert_eq!(t.account().await["recovery_codes_left"], 10);
    let stored = dump(&t.fleet.pool, "recovery_codes").await;
    for code in &codes {
        for spelling in [code.clone(), code.replace('-', "")] {
            assert!(
                !stored.to_lowercase().contains(&spelling.to_lowercase()),
                "stored in the clear: {stored}"
            );
        }
    }

    assert_status(&t.code(&t.two.recovery[0]).await, 200);
    assert_problem(&t.code(&t.two.recovery[0]).await, 401, "invalid_code");
    assert_eq!(t.account().await["recovery_codes_left"], 9);
    assert_status(&t.code(&t.two.recovery[1]).await, 200);
    assert_eq!(t.account().await["recovery_codes_left"], 8);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn one_recovery_code_sent_many_times_at_once_signs_in_once(pool: PgPool) {
    let t = setup(&pool).await;

    let mut attempts = JoinSet::new();
    for n in 0..8 {
        let panel = t.fleet.panel.clone();
        let call = sign_in("ada", PASSWORD, Some(&t.two.recovery[0]), &elsewhere(n));
        attempts.spawn(async move { panel.send(call).await });
    }
    let replies = attempts.join_all().await;

    let accepted = replies.iter().filter(|reply| reply.status == 200).count();
    assert_eq!(accepted, 1, "{replies:?}");
    assert_eq!(t.account().await["recovery_codes_left"], 9);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn new_recovery_codes_replace_the_old_ones(pool: PgPool) {
    let t = setup(&pool).await;
    let body = json!({ "password": PASSWORD });

    let reply = t
        .fleet
        .post(&t.ada, "/account/two-factor/recovery-codes", &body)
        .await;

    let new = assert_status(&reply, 200).json()["codes"].clone();
    assert_eq!(new.as_array().map(Vec::len), Some(10), "{new}");
    assert_problem(&t.code(&t.two.recovery[0]).await, 401, "invalid_code");
    assert_status(&t.code(new[0].as_str().expect("a code")).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn turning_it_off_needs_the_password_and_then_no_code_is_asked(pool: PgPool) {
    let t = setup(&pool).await;

    let wrong = json!({ "password": WRONG });
    let reply = t
        .fleet
        .post(&t.ada, "/account/two-factor/disable", &wrong)
        .await;
    assert_invalid_fields(&reply, &["password"]);
    assert_problem(&t.attempt(None, HOME).await, 401, "two_factor_required");

    let right = json!({ "password": PASSWORD });
    let reply = t
        .fleet
        .post(&t.ada, "/account/two-factor/disable", &right)
        .await;
    assert_status(&reply, 204);
    assert_status(&t.attempt(None, HOME).await, 200);
    let account = t.account().await;
    assert_eq!(account["two_factor"], false);
    assert_eq!(account["recovery_codes_left"], 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn ten_wrong_codes_from_anywhere_lock_the_code(pool: PgPool) {
    let t = setup(&pool).await;
    let step = steady_step().await;

    for n in 0..9 {
        let code = wrong_code(&t.two.secret);
        let reply = t.attempt(Some(&code), &elsewhere(n)).await;
        assert_problem(&reply, 401, "invalid_code");
    }
    // A wrong recovery code is a wrong code too.
    let reply = t.attempt(Some("aaaa-aaaa-aaaa-aaaa"), &elsewhere(9)).await;
    assert_problem(&reply, 401, "invalid_code");

    for code in [t.now(step), t.two.recovery[0].clone()] {
        assert_rate_limited(&t.attempt(Some(&code), &elsewhere(100)).await);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn parallel_wrong_codes_cannot_exceed_the_limit(pool: PgPool) {
    let t = setup(&pool).await;
    let code = wrong_code(&t.two.secret);

    let mut attempts = JoinSet::new();
    for n in 0..25 {
        let panel = t.fleet.panel.clone();
        let call = sign_in("ada", PASSWORD, Some(&code), &elsewhere(n));
        attempts.spawn(async move { panel.send(call).await });
    }
    let replies = attempts.join_all().await;

    let tried = replies.iter().filter(|reply| reply.status == 401).count();
    let limited = replies.iter().filter(|reply| reply.status == 429).count();
    assert_eq!((tried, limited), (10, 15), "{replies:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn asking_without_a_code_neither_counts_nor_clears_the_count(pool: PgPool) {
    let t = setup(&pool).await;
    let step = steady_step().await;

    for _ in 0..40 {
        assert_problem(&t.attempt(None, HOME).await, 401, "two_factor_required");
    }
    for _ in 0..9 {
        let reply = t.code(&wrong_code(&t.two.secret)).await;
        assert_problem(&reply, 401, "invalid_code");
    }
    assert_problem(&t.attempt(None, HOME).await, 401, "two_factor_required");
    let tenth = t.code(&wrong_code(&t.two.secret)).await;
    assert_problem(&tenth, 401, "invalid_code");
    assert_rate_limited(&t.code(&t.now(step)).await);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_stranger_without_the_password_cannot_lock_the_owner_out(pool: PgPool) {
    let t = setup(&pool).await;
    let step = steady_step().await;

    // Guesses at the password with a code, from one network after another.
    for network in 0..3 {
        for _ in 0..10 {
            let code = wrong_code(&t.two.secret);
            let call = sign_in("ada", WRONG, Some(&code), &elsewhere(network));
            let reply = t.fleet.panel.send(call).await;
            assert_problem(&reply, 401, "invalid_credentials");
        }
    }

    assert_status(&t.code(&t.now(step)).await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn wrong_codes_also_count_by_address(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let mut secrets = Vec::new();
    for name in ["ada", "grace", "joan", "mary"] {
        let user = fleet.user(name).await;
        secrets.push((name, enable_two_factor(&fleet, &user).await.secret));
    }

    for (name, secret) in &secrets[..3] {
        for _ in 0..10 {
            let code = wrong_code(secret);
            let call = sign_in(name, PASSWORD, Some(&code), HOME);
            assert_problem(&fleet.panel.send(call).await, 401, "invalid_code");
        }
    }

    let step = steady_step().await;
    let code = totp(&secrets[3].1, step);
    let same = fleet
        .panel
        .send(sign_in("mary", PASSWORD, Some(&code), HOME));
    assert_rate_limited(&same.await);
    let other = sign_in("mary", PASSWORD, Some(&code), &elsewhere(0));
    assert_status(&fleet.panel.send(other).await, 200);
}

/// Signs in through the API and returns the account with that session.
async fn session_of(fleet: &Fleet, name: &str, id: uuid::Uuid) -> (User, bool) {
    let reply = fleet.panel.send(sign_in(name, PASSWORD, None, HOME)).await;
    assert_status(&reply, 200);
    let required = reply.json()["two_factor_setup_required"]
        .as_bool()
        .expect("two_factor_setup_required");
    let token = reply.token();
    let session = fleet.panel.session(&token).await;
    assert_eq!(session.json()["two_factor_setup_required"], required);
    (User { id, token }, required)
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_rule_says_who_must_set_two_factor_up_at_the_next_sign_in(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let person = fleet.user("person").await;

    // What a new panel starts with.
    let rules = fleet.read("/admin/sign-in-rules").await;
    assert_eq!(rules["require_two_factor"], "admins", "{rules}");
    assert_eq!(rules["invite_days"], 3, "{rules}");

    for (rule, admins, others) in [
        ("nobody", false, false),
        ("admins", true, false),
        ("everyone", true, true),
    ] {
        require(&fleet, rule).await;
        let (_, admin) = session_of(&fleet, "root", fleet.admin.id).await;
        let (_, other) = session_of(&fleet, "person", person.id).await;
        assert_eq!((admin, other), (admins, others), "under {rule}");
    }
    let account = fleet.get(&person, "/account").await;
    assert_eq!(
        assert_status(&account, 200).json()["two_factor_required"],
        true
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn until_it_is_set_up_everything_else_is_refused(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = user(&fleet.pool, "ada", true).await;
    let (session, required) = session_of(&fleet, "ada", ada.id).await;
    assert!(required);

    for path in [
        "/servers",
        "/account",
        "/account/sessions",
        "/account/api-keys",
        "/admin/users",
        "/admin/nodes",
        "/admin/templates",
        "/admin/sign-in-rules",
    ] {
        let reply = fleet.get(&session, path).await;
        assert_problem(&reply, 403, "two_factor_setup_required");
    }
    for (path, body) in [
        ("/account/api-keys", key_body(&["console.read"])),
        (
            "/admin/nodes",
            json!({ "name": "n", "public_address": "203.0.113.9" }),
        ),
    ] {
        let reply = fleet.post(&session, path, &body).await;
        assert_problem(&reply, 403, "two_factor_setup_required");
    }
    assert_eq!(fleet.count("api_keys").await, 0);
    assert_eq!(fleet.count("nodes").await, 0);

    enable_two_factor(&fleet, &session).await;

    assert_status(&fleet.get(&session, "/servers").await, 200);
    assert_status(&fleet.get(&session, "/admin/users").await, 200);
    let now = fleet.panel.session(&session.token).await;
    assert_eq!(now.json()["two_factor_setup_required"], false);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn someone_who_must_set_it_up_can_still_sign_out(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let (session, required) = session_of(&fleet, "root", fleet.admin.id).await;
    assert!(required);

    assert_status(&fleet.panel.logout(&session.token).await, 204);
    assert_problem(
        &fleet.panel.session(&session.token).await,
        401,
        "unauthenticated",
    );
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn sessions_open_before_the_rule_changed_go_on(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    require(&fleet, "nobody").await;
    let person = fleet.user("person").await;
    let (session, _) = session_of(&fleet, "person", person.id).await;

    require(&fleet, "everyone").await;

    assert_status(&fleet.get(&session, "/servers").await, 200);
    assert_status(&fleet.get(&person, "/account").await, 200);
    assert_status(&fleet.get(&fleet.admin, "/admin/users").await, 200);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn someone_who_must_use_it_cannot_turn_it_off(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    enable_two_factor(&fleet, &fleet.admin).await;
    let body = json!({ "password": PASSWORD });

    let reply = fleet
        .post(&fleet.admin, "/account/two-factor/disable", &body)
        .await;

    assert_problem(&reply, 409, "conflict");
    let account = fleet.get(&fleet.admin, "/account").await.json();
    assert_eq!(account["two_factor"], true);
    assert_eq!(account["two_factor_required"], true);
}

async fn sealed(pool: &PgPool, id: uuid::Uuid) -> Vec<u8> {
    sqlx::query_scalar("SELECT totp_secret FROM users WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("the stored secret")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_secret_cannot_be_read_in_the_database(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let begun = begin_two_factor(&fleet, &ada).await;
    let text = begun["secret"].as_str().expect("a secret").to_owned();
    let secret = base32(&text);

    let pending = dump_all(&fleet.pool).await.to_lowercase();
    let step = steady_step().await;
    let body = json!({ "code": totp(&secret, step) });
    let reply = fleet.post(&ada, "/account/two-factor/enable", &body).await;
    assert_status(&reply, 200);
    let on = dump_all(&fleet.pool).await.to_lowercase();

    for (when, database) in [("pending", pending), ("on", on)] {
        for spelling in [
            text.to_lowercase(),
            hex(&secret),
            String::from_utf8_lossy(&secret).to_lowercase(),
        ] {
            assert!(!database.contains(&spelling), "{when}: {spelling}");
        }
    }
    let stored = sealed(&fleet.pool, ada.id).await;
    assert!(!stored.windows(secret.len()).any(|w| w == secret));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_secret_copied_to_another_account_does_not_work_there(pool: PgPool) {
    let t = setup(&pool).await;
    let grace = t.fleet.user("grace").await;
    sqlx::query("UPDATE users SET totp_secret = $1 WHERE id = $2")
        .bind(sealed(&t.fleet.pool, t.ada.id).await)
        .bind(grace.id)
        .execute(&t.fleet.pool)
        .await
        .expect("copy the secret");

    let code = t.now(steady_step().await);
    let call = sign_in("grace", PASSWORD, Some(&code), HOME);
    let reply = t.fleet.panel.send(call).await;

    assert_ne!(reply.status, 200, "{reply:?}");
    assert!(reply.session_cookies().is_empty(), "{reply:?}");
}

/// Loads the key of a data directory as a starting panel does.
async fn start_key(pool: &PgPool, data: &std::path::Path) -> anyhow::Result<()> {
    let mut config = config(ORIGIN, &[]);
    config.data_dir = data.to_path_buf();
    secret_key::start(&AppState::new(pool.clone(), config)).await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_key_file_is_private_and_kept(pool: PgPool) {
    let data = tempfile::tempdir().expect("a directory");
    start_key(&pool, data.path()).await.expect("first start");
    let path = data.path().join("secret.key");
    let key = std::fs::read(&path).expect("secret.key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "others may read secret.key: {mode:o}");
    }

    start_key(&pool, data.path()).await.expect("second start");

    assert_eq!(std::fs::read(&path).expect("secret.key"), key);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_missing_key_starts_only_while_nothing_needs_it(pool: PgPool) {
    let t = setup(&pool).await;
    let path = t.fleet.data.path().join("secret.key");
    std::fs::remove_file(&path).expect("remove the key");

    let error = start_key(&t.fleet.pool, t.fleet.data.path()).await;
    assert!(error.is_err(), "started without the key of stored secrets");
    assert!(
        !path.exists(),
        "a new key was made in place of the lost one"
    );

    // A secret that is still being set up needs the key just the same.
    execute(
        &t.fleet.pool,
        "UPDATE users SET totp_pending_secret = totp_secret, totp_pending_at = now(), \
         totp_secret = NULL WHERE id = $1",
        t.ada.id,
    )
    .await;
    let error = start_key(&t.fleet.pool, t.fleet.data.path()).await;
    assert!(
        error.is_err(),
        "started without the key of a pending secret"
    );

    execute(
        &t.fleet.pool,
        "UPDATE users SET totp_pending_secret = NULL, totp_pending_at = NULL WHERE id = $1",
        t.ada.id,
    )
    .await;
    start_key(&t.fleet.pool, t.fleet.data.path())
        .await
        .expect("nothing is encrypted, so a new key is made");
    assert!(path.exists());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_damaged_or_foreign_key_does_not_start(pool: PgPool) {
    let t = setup(&pool).await;
    let path = t.fleet.data.path().join("secret.key");
    let key = std::fs::read(&path).expect("secret.key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("writable");
    }

    let other = tempfile::tempdir().expect("a directory");
    let empty = sqlx::query_scalar::<_, i64>("SELECT 0::bigint")
        .fetch_one(&t.fleet.pool)
        .await
        .expect("query");
    assert_eq!(empty, 0);
    let mut flipped = key.clone();
    flipped[key.len() / 2] ^= 0x01;
    let mut longer = key.clone();
    longer.extend_from_slice(b"more");
    for (what, damaged) in [
        ("empty", Vec::new()),
        ("cut short", key[..key.len() - 1].to_vec()),
        ("made longer", longer),
        ("one bit off", flipped),
        ("something else", vec![0x42; key.len()]),
    ] {
        std::fs::write(&path, &damaged).expect("damage the key");
        let started = start_key(&t.fleet.pool, t.fleet.data.path()).await;
        assert!(started.is_err(), "started with a key that is {what}");
        assert_eq!(
            std::fs::read(&path).expect("secret.key"),
            damaged,
            "a {what} key was written over"
        );
    }
    drop(other);

    std::fs::write(&path, &key).expect("restore the key");
    start_key(&t.fleet.pool, t.fleet.data.path())
        .await
        .expect("the right key starts again");
}

/// `kurogane serve` against this test's database: what it does within 15 seconds.
async fn serve(pool: &PgPool, data: &std::path::Path) -> Option<std::process::ExitStatus> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_kurogane"))
        .arg("serve")
        .env("DATABASE_URL", database_url(pool))
        .env("KUROGANE_LISTEN", "127.0.0.1:0")
        .env("KUROGANE_NODE_LISTEN", "127.0.0.1:0")
        .env("KUROGANE_PUBLIC_URL", ORIGIN)
        .env("KUROGANE_DATA_DIR", data)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start kurogane");
    let mut status = None;
    for _ in 0..150 {
        status = child.try_wait().expect("wait for kurogane");
        if status.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    if status.is_none() {
        child.kill().expect("stop kurogane");
        child.wait().expect("wait for kurogane");
    }
    status
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_panel_process_does_not_serve_without_the_key_it_needs(pool: PgPool) {
    let t = setup(&pool).await;

    let with_key = serve(&t.fleet.pool, t.fleet.data.path()).await;
    assert!(with_key.is_none(), "did not keep serving: {with_key:?}");

    let lost = tempfile::tempdir().expect("a directory");
    let without = serve(&t.fleet.pool, lost.path()).await;
    let status = without.expect("served without secret.key");
    assert!(!status.success(), "{status}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_command_line_takes_two_factor_from_one_account_or_all(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let grace = fleet.user("grace").await;
    enable_two_factor(&fleet, &ada).await;
    enable_two_factor(&fleet, &grace).await;

    let done = kurogane(
        &fleet.pool,
        &["admin", "reset-two-factor", "--username", "Ada"],
        "",
    );
    assert!(done.status.success(), "{done:?}");

    let reply = fleet
        .request(Method::GET, "/servers", Some(&ada), None)
        .await;
    assert_problem(&reply, 401, "unauthenticated");
    let reply = fleet.panel.send(sign_in("ada", PASSWORD, None, HOME)).await;
    assert_status(&reply, 200);
    let reply = fleet
        .panel
        .send(sign_in("grace", PASSWORD, None, HOME))
        .await;
    assert_problem(&reply, 401, "two_factor_required");
    assert_status(&fleet.get(&grace, "/servers").await, 200);

    let unknown = kurogane(
        &fleet.pool,
        &["admin", "reset-two-factor", "--username", "nobody"],
        "",
    );
    assert!(!unknown.status.success(), "{unknown:?}");

    // For when the key is lost: it needs none, and the panel starts again afterwards.
    std::fs::remove_file(fleet.data.path().join("secret.key")).expect("lose the key");
    let done = kurogane(&fleet.pool, &["admin", "reset-two-factor", "--all"], "");
    assert!(done.status.success(), "{done:?}");
    start_key(&fleet.pool, fleet.data.path())
        .await
        .expect("starts without the lost key");
    let reply = fleet
        .panel
        .send(sign_in("grace", PASSWORD, None, HOME))
        .await;
    assert_status(&reply, 200);
    assert_problem(&fleet.get(&grace, "/servers").await, 401, "unauthenticated");
    let codes: i64 = fleet.count("recovery_codes").await;
    assert_eq!(codes, 0);
}
