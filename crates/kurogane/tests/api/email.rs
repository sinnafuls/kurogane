//! Email settings, sending, and links by email, from `docs/api/email.md`. The letters are taken
//! by a small SMTP server of the tests' own.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::http::Method;
use base64::{Engine, prelude::BASE64_STANDARD};
use kurogane_db::PgPool;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::{Instant, sleep},
};
use uuid::Uuid;

use crate::{fleet::*, people::*, support::*};

#[derive(Clone, Debug)]
pub struct Mailed {
    pub to: String,
    pub data: String,
}

impl Mailed {
    /// The plain text part, decoded.
    pub fn text(&self) -> String {
        let part = self
            .data
            .split("Content-Type: text/plain")
            .nth(1)
            .expect("a plain part");
        let body = part.split("\r\n\r\n").nth(1).expect("a body");
        let encoded = body.split("\r\n--").next().expect("an end");
        let bytes = BASE64_STANDARD.decode(encoded.replace("\r\n", ""));
        String::from_utf8(bytes.expect("base64")).expect("text")
    }

    /// The token of the link to `page` in the letter.
    pub fn token(&self, page: &str) -> String {
        let text = self.text();
        let prefix = format!("{ORIGIN}/{page}#");
        let line = text.lines().find_map(|line| line.strip_prefix(&prefix));
        line.unwrap_or_else(|| panic!("no link to /{page}: {text}"))
            .to_owned()
    }
}

/// Takes every letter that is sent to it, without encryption.
#[derive(Clone)]
pub struct Smtp {
    pub port: u16,
    letters: Arc<Mutex<Vec<Mailed>>>,
}

async fn take(stream: TcpStream, letters: Arc<Mutex<Vec<Mailed>>>) -> std::io::Result<()> {
    let mut stream = BufReader::new(stream);
    stream.write_all(b"220 test\r\n").await?;
    let mut to = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        if stream.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        let command = line.to_ascii_uppercase();
        let answer: &[u8] = if command.starts_with("RCPT TO:") {
            line.trim()["RCPT TO:".len()..]
                .trim_matches(['<', '>', ' '])
                .clone_into(&mut to);
            b"250 ok\r\n"
        } else if command.starts_with("DATA") {
            stream.write_all(b"354 go on\r\n").await?;
            let mut data = String::new();
            loop {
                line.clear();
                if stream.read_line(&mut line).await? == 0 {
                    return Ok(());
                }
                if line == ".\r\n" {
                    break;
                }
                data.push_str(&line);
            }
            let to = to.clone();
            letters.lock().expect("letters").push(Mailed { to, data });
            b"250 taken\r\n"
        } else if command.starts_with("QUIT") {
            stream.write_all(b"221 bye\r\n").await?;
            return Ok(());
        } else {
            b"250 ok\r\n"
        };
        stream.write_all(answer).await?;
    }
}

impl Smtp {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let port = listener.local_addr().expect("address").port();
        let letters: Arc<Mutex<Vec<Mailed>>> = Arc::default();
        let kept = letters.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(take(stream, kept.clone()));
            }
        });
        Self { port, letters }
    }

    pub fn letters(&self) -> Vec<Mailed> {
        self.letters.lock().expect("letters").clone()
    }

    /// The letters once `count` have arrived.
    pub async fn wait(&self, count: usize) -> Vec<Mailed> {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let letters = self.letters();
            if letters.len() >= count {
                return letters;
            }
            assert!(Instant::now() < until, "{} of {count}", letters.len());
            sleep(Duration::from_millis(20)).await;
        }
    }
}

pub fn settings_body(port: u16) -> Value {
    json!({
        "host": "127.0.0.1",
        "port": port,
        "security": "off",
        "from_address": "panel@example.test",
        "from_name": "Panel",
    })
}

/// A mail server, with the panel set to send through it.
pub async fn set_up(fleet: &Fleet) -> Smtp {
    let smtp = Smtp::start().await;
    let body = settings_body(smtp.port);
    let reply = put(fleet, &fleet.admin, "/admin/email", &body).await;
    assert_status(&reply, 200);
    smtp
}

/// Marks the address confirmed: only then does a reset that anyone asks for go to it.
pub async fn confirmed(pool: &PgPool, user_id: Uuid) {
    let sql = "UPDATE users SET email_confirmed_at = now() WHERE id = $1";
    execute(pool, sql, user_id).await;
}

async fn request_reset(fleet: &Fleet, email: &str, peer: &str) -> Reply {
    let call = page(Method::POST, "/auth/password-reset/request", None)
        .json(&json!({ "email": email }))
        .from(peer);
    fleet.panel.send(call).await
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn settings_keep_the_password_to_themselves(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let admin = &fleet.admin;
    let got = fleet.get(admin, "/admin/email").await.json();
    assert_eq!(got, json!({ "enabled": false }));

    let mut body = json!({
        "host": "mail.example.test", "port": 465, "security": "tls", "username": "panel",
        "password": "smtp-secret-1", "from_address": "panel@example.test", "from_name": "Panel",
    });
    let reply = put(&fleet, admin, "/admin/email", &body).await;
    let shown = assert_status(&reply, 200).json();
    assert_eq!(shown["password_set"], true);
    assert_eq!(shown["enabled"], true);
    assert!(!reply.text().contains("smtp-secret-1"));
    let stored: Vec<u8> = sqlx::query_scalar("SELECT password FROM email_settings")
        .fetch_one(&fleet.pool)
        .await
        .expect("the password");
    assert!(!stored.windows(11).any(|part| part == b"smtp-secret"));

    // The same server keeps it; another has to be given it again.
    body.as_object_mut().expect("a body").remove("password");
    assert_status(&put(&fleet, admin, "/admin/email", &body).await, 200);
    for (field, value) in [
        ("host", json!("elsewhere.example.test")),
        ("port", json!(587)),
        ("security", json!("starttls")),
        ("username", json!("other")),
    ] {
        let mut changed = body.clone();
        changed[field] = value;
        let reply = put(&fleet, admin, "/admin/email", &changed).await;
        assert_invalid_fields(&reply, &["password"]);
    }

    let reply = put(&fleet, admin, "/admin/email", &{
        let mut body = body.clone();
        body["security"] = json!("off");
        body
    })
    .await;
    assert_invalid_fields(&reply, &["security"]);
    let bad = json!({
        "host": "a b", "port": 0, "security": "ssl",
        "from_address": "a@example.test\r\nBcc: b@example.test", "from_name": "a\r\nb",
    });
    let reply = put(&fleet, admin, "/admin/email", &bad).await;
    assert_invalid_fields(
        &reply,
        &["from_address", "from_name", "host", "port", "security"],
    );

    // The key check at the start covers the password, and `forget-secrets` is the way out.
    let data = tempfile::tempdir().expect("a directory");
    let state = kurogane::AppState::new(fleet.pool.clone(), fleet_config(&data));
    let refused = kurogane::secret_key::start(&state)
        .await
        .expect_err("the key is missing");
    assert!(refused.to_string().contains("forget-secrets"), "{refused}");
    let done = kurogane(&fleet.pool, &["admin", "forget-secrets", "--yes"], "");
    assert!(done.status.success(), "{done:?}");
    let shown = fleet.get(admin, "/admin/email").await.json();
    assert_eq!(shown["password_set"], false);
    assert_eq!(shown["enabled"], false);

    assert_status(&delete(&fleet, admin, "/admin/email").await, 204);
    let got = fleet.get(admin, "/admin/email").await.json();
    assert_eq!(got, json!({ "enabled": false }));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_test_letter_goes_to_the_admin_and_says_why_it_did_not(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let test = || fleet.request(Method::POST, "/admin/email/test", Some(&fleet.admin), None);
    assert_problem(&test().await, 409, "conflict");
    let smtp = set_up(&fleet).await;

    let answer = assert_status(&test().await, 200).json();

    assert_eq!(answer, json!({ "ok": true, "problem": null }));
    let letter = smtp.wait(1).await.remove(0);
    assert_eq!(letter.to, "root@example.test");
    assert!(letter.data.contains("To: <root@example.test>\r\n"));

    // With STARTTLS asked for, nothing is sent to a server that does not offer it.
    let mut body = settings_body(smtp.port);
    body["security"] = json!("starttls");
    assert_status(&put(&fleet, &fleet.admin, "/admin/email", &body).await, 200);
    let answer = assert_status(&test().await, 200).json();
    assert_eq!(answer["ok"], false, "{answer}");
    assert!(answer["problem"].is_string(), "{answer}");
    assert_eq!(smtp.letters().len(), 1);

    for _ in 2..10 {
        assert_status(&test().await, 200);
    }
    assert_problem(&test().await, 429, "rate_limited");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_forgotten_password_is_reset_by_a_link_in_a_letter(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let signed_out = fleet.panel.send(Call::get("/api/v1/auth/session")).await;
    assert_eq!(signed_out.json()["email"], false);
    let reply = request_reset(&fleet, "ada@example.test", PEER).await;
    assert_problem(&reply, 409, "conflict");

    let smtp = set_up(&fleet).await;
    confirmed(&fleet.pool, ada.id).await;
    let signed_out = fleet.panel.send(Call::get("/api/v1/auth/session")).await;
    assert_eq!(signed_out.status, 401);
    assert_eq!(signed_out.json()["email"], true);
    let elsewhere = fleet.panel.send(Call::get("/api/v1/account")).await;
    assert_eq!(elsewhere.status, 401);
    assert_eq!(elsewhere.json().get("email"), None);
    assert_eq!(fleet.panel.session(&ada.token).await.json()["email"], true);

    // The same answer whether or not there is such an account, and a username is no address.
    let mut answers = Vec::new();
    for email in ["nobody@example.test", "ADA@example.test"] {
        let reply = request_reset(&fleet, email, PEER).await;
        answers.push((reply.status, reply.body.clone()));
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[0].0, 202);
    assert!(answers[0].1.is_empty());
    let letter = smtp.wait(1).await.remove(0);
    assert_eq!(letter.to, "ada@example.test");
    let token = letter.token("reset-password");
    let body = json!({ "token": token, "password": "another-long-password-7" });
    let accept = fleet
        .request(
            Method::POST,
            "/auth/password-reset/accept",
            None,
            Some(&body),
        )
        .await;
    assert_status(&accept, 204);
    let recorded: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'auth.password_reset_request'",
    )
    .fetch_one(&fleet.pool)
    .await
    .expect("the log");
    assert_eq!(recorded, 1, "only for an account that exists");

    // Three letters an hour for one account, and no word of it.
    for _ in 0..4 {
        let reply = request_reset(&fleet, "ada@example.test", PEER).await;
        assert_status(&reply, 202);
    }
    smtp.wait(3).await;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(smtp.letters().len(), 3);

    // Requests count by address, alike for known and unknown.
    for email in ["ada@example.test", "nobody@example.test"] {
        let peer = if email.starts_with("ada") {
            "203.0.113.1"
        } else {
            "203.0.113.2"
        };
        for _ in 0..30 {
            assert_status(&request_reset(&fleet, email, peer).await, 202);
        }
        assert_rate_limited(&request_reset(&fleet, email, peer).await);
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn asking_for_a_reset_does_not_void_the_link_of_an_admin(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let smtp = set_up(&fleet).await;
    confirmed(&fleet.pool, ada.id).await;
    let path = format!("/admin/users/{}/password-reset", ada.id);
    let made = fleet.post(&fleet.admin, &path, &json!({})).await;
    let made = assert_status(&made, 201).json();
    let url = made["url"].as_str().expect("a link");
    let token = url.split_once('#').expect("a token").1.to_owned();

    assert_status(&request_reset(&fleet, "ada@example.test", PEER).await, 202);

    let asked_for = smtp.wait(1).await.remove(0).token("reset-password");
    let accept = async |token: &str| {
        let body = json!({ "token": token, "password": "another-long-password-7" });
        let path = "/auth/password-reset/accept";
        fleet.request(Method::POST, path, None, Some(&body)).await
    };
    assert_status(&accept(&token).await, 204);
    assert_problem(&accept(&asked_for).await, 404, "not_found");
    assert_eq!(fleet.count("password_resets").await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn invites_and_resets_of_an_admin_can_go_by_letter(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    let ada = fleet.user("ada").await;
    let invite = json!({ "email": "new@example.test", "is_admin": false, "send": true });
    let reset = format!("/admin/users/{}/password-reset", ada.id);
    let send = json!({ "send": true });
    for reply in [
        fleet.post(&fleet.admin, "/admin/invites", &invite).await,
        fleet.post(&fleet.admin, &reset, &send).await,
    ] {
        assert_problem(&reply, 409, "conflict");
    }
    assert_eq!(fleet.count("invites").await, 0);
    assert_eq!(fleet.count("password_resets").await, 0);

    let smtp = set_up(&fleet).await;
    let reply = fleet.post(&fleet.admin, "/admin/invites", &invite).await;
    assert_eq!(
        assert_status(&reply, 201).json()["link"]["url"],
        Value::Null
    );
    let letter = smtp.wait(1).await.remove(0);
    assert_eq!(letter.to, "new@example.test");
    let body = json!({ "token": letter.token("invite") });
    let looked = fleet
        .request(Method::POST, "/auth/invite", None, Some(&body))
        .await;
    assert_eq!(
        assert_status(&looked, 200).json()["email"],
        "new@example.test"
    );

    let reply = fleet.post(&fleet.admin, &reset, &send).await;
    assert_eq!(assert_status(&reply, 201).json()["url"], Value::Null);
    let letter = smtp.wait(2).await.remove(1);
    assert_eq!(letter.to, "ada@example.test");
    letter.token("reset-password");
}
