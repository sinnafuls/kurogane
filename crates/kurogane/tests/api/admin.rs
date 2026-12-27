//! `kurogane admin create`, run as the real binary.

use axum::http::StatusCode;
use kurogane_db::PgPool;

use crate::support::*;

async fn users(pool: &PgPool) -> Vec<(String, String, bool, String)> {
    sqlx::query_as("SELECT username, email, is_admin, password_hash FROM users ORDER BY username")
        .fetch_all(pool)
        .await
        .expect("read users")
}

/// Creates an account that must succeed, so that a refusal afterwards means something.
async fn control_account(pool: &PgPool) -> usize {
    create_user(pool, "control");
    users(pool).await.len()
}

/// A refusal: a failing exit status, a reason of one line, no password in the output.
fn assert_refused(done: &Finished, password: &str) {
    assert!(!done.status.success(), "{done:?}");
    assert!(done.status.code().is_some(), "killed by a signal: {done:?}");
    let output = format!("{}{}", done.stdout, done.stderr);
    let lines: Vec<&str> = output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(lines.len(), 1, "a one-line reason: {done:?}");
    assert!(!output.contains(password), "{done:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn creates_an_admin_who_can_sign_in(pool: PgPool) {
    let done = admin_create(&pool, "Ada", "ada@example.test", PASSWORD);

    assert_eq!(done.status.code(), Some(0), "{done:?}");
    assert!(!done.stdout.contains(PASSWORD), "{done:?}");
    assert!(!done.stderr.contains(PASSWORD), "{done:?}");
    let users = users(&pool).await;
    assert_eq!(users.len(), 1);
    let (username, email, is_admin, hash) = &users[0];
    assert_eq!(username, "Ada");
    assert_eq!(email, "ada@example.test");
    assert!(is_admin);
    assert!(hash.starts_with("$argon2id$"), "{hash}");
    assert!(!hash.contains(PASSWORD));
    let reply = Panel::new(&pool).login("ada", PASSWORD).await;
    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    assert_eq!(reply.json()["user"]["is_admin"], true);
}

#[sqlx::test(migrations = false)]
async fn applies_migrations_to_an_empty_database(pool: PgPool) {
    let done = admin_create(&pool, "ada", "ada@example.test", PASSWORD);

    assert!(done.status.success(), "{done:?}");
    assert_eq!(users(&pool).await.len(), 1);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn each_account_gets_its_own_password_hash(pool: PgPool) {
    create_user(&pool, "ada");
    create_user(&pool, "grace");

    let users = users(&pool).await;
    assert_ne!(users[0].3, users[1].3, "the hashes are salted");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn reads_only_the_first_line_of_standard_input(pool: PgPool) {
    let done = kurogane(
        &pool,
        &[
            "admin",
            "create",
            "--username",
            "ada",
            "--email",
            "ada@example.test",
            "--password-stdin",
        ],
        &format!("{PASSWORD}\nsomething else entirely\n"),
    );

    assert!(done.status.success(), "{done:?}");
    let reply = Panel::new(&pool).login("ada", PASSWORD).await;
    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn refuses_a_taken_username_or_email_in_any_case(pool: PgPool) {
    let done = admin_create(&pool, "Ada", "Ada@Example.Test", PASSWORD);
    assert!(done.status.success(), "{done:?}");
    let before = users(&pool).await;

    for (username, email) in [
        ("Ada", "other@example.test"),
        ("ADA", "other@example.test"),
        ("ada", "other@example.test"),
        ("other", "Ada@Example.Test"),
        ("other", "ada@example.test"),
        ("other", "ADA@EXAMPLE.TEST"),
        ("aDa", "aDa@example.test"),
    ] {
        let password = "another-long-password";
        let done = admin_create(&pool, username, email, password);
        assert_refused(&done, password);
        assert_eq!(users(&pool).await, before, "{username} {email}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn new_passwords_need_12_to_1024_characters(pool: PgPool) {
    let accepted = ["a".repeat(12), "a".repeat(1024), "é".repeat(12)];
    for (n, password) in accepted.iter().enumerate() {
        let done = admin_create(
            &pool,
            &format!("ok{n}"),
            &format!("ok{n}@example.test"),
            password,
        );
        assert!(done.status.success(), "{n}: {done:?}");
        let reply = Panel::new(&pool).login(&format!("ok{n}"), password).await;
        assert_eq!(reply.status, StatusCode::OK, "{n}: {reply:?}");
    }

    // 11 two-byte characters are still too short.
    for password in ["short-pass1".to_owned(), "é".repeat(11), "z".repeat(1025)] {
        let done = admin_create(&pool, "bad", "bad@example.test", &password);
        assert_refused(&done, &password);
        assert_eq!(users(&pool).await.len(), accepted.len());
    }
    let done = admin_create(&pool, "bad", "bad@example.test", "");
    assert!(!done.status.success(), "{done:?}");
    assert_eq!(users(&pool).await.len(), accepted.len());
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn refuses_a_badly_formed_username(pool: PgPool) {
    let before = control_account(&pool).await;
    let long = "a".repeat(33);

    for username in [
        "",
        "-ada",
        ".ada",
        "_ada",
        "ada lovelace",
        " ada",
        "ada@host",
        "ada/root",
        "adá",
        &long,
    ] {
        let done = kurogane(
            &pool,
            &[
                "admin",
                "create",
                &format!("--username={username}"),
                "--email=new@example.test",
                "--password-stdin",
            ],
            &format!("{PASSWORD}\n"),
        );
        assert_refused(&done, PASSWORD);
        assert_eq!(users(&pool).await.len(), before, "{username:?}");
    }

    for (n, username) in ["b", "B.c_d-2", &"c".repeat(32), "9lives"]
        .iter()
        .enumerate()
    {
        let done = admin_create(&pool, username, &format!("v{n}@example.test"), PASSWORD);
        assert!(done.status.success(), "{username}: {done:?}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn refuses_a_badly_formed_email_address(pool: PgPool) {
    let before = control_account(&pool).await;
    let long = format!("{}@example.test", "a".repeat(242));
    assert_eq!(long.len(), 255);

    for email in [
        "",
        "ada",
        "ada.example.test",
        "@example.test",
        "ada@",
        &long,
    ] {
        let done = kurogane(
            &pool,
            &[
                "admin",
                "create",
                "--username=new",
                &format!("--email={email}"),
                "--password-stdin",
            ],
            &format!("{PASSWORD}\n"),
        );
        assert_refused(&done, PASSWORD);
        assert_eq!(users(&pool).await.len(), before, "{email:?}");
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn has_no_way_to_pass_a_password_as_an_argument(pool: PgPool) {
    let before = control_account(&pool).await;

    let help = kurogane(&pool, &["admin", "create", "--help"], "");
    assert!(help.status.success(), "{help:?}");
    for option in ["--username", "--email", "--password-stdin"] {
        assert!(help.stdout.contains(option), "{help:?}");
    }
    assert_eq!(
        help.stdout.matches("--password").count(),
        help.stdout.matches("--password-stdin").count(),
        "{help:?}"
    );

    let secret = "secret-on-the-command-line";
    let flag = format!("--password={secret}");
    let extras: [&[&str]; 4] = [
        &[&flag],
        &["--password", secret],
        &["-p", secret],
        &[secret],
    ];
    for extra in extras {
        let mut args = vec![
            "admin",
            "create",
            "--username",
            "new",
            "--email",
            "new@example.test",
        ];
        args.extend_from_slice(extra);
        let done = kurogane(&pool, &args, "");
        assert!(!done.status.success(), "{extra:?}: {done:?}");
        assert_eq!(users(&pool).await.len(), before, "{extra:?}");
    }
}

/// The interactive prompt needs a terminal, which `script` from util-linux provides.
#[cfg(target_os = "linux")]
mod prompt {
    use std::{
        io::{Read, Write},
        process::{Command, ExitStatus, Stdio},
        sync::mpsc,
        time::{Duration, Instant},
    };

    use super::*;

    const LIMIT: Duration = Duration::from_secs(30);

    /// A prompt is written a moment before the terminal stops echoing, and anything typed in
    /// between would show. Gives up after a while, so that a command which never turns echo
    /// off is typed at anyway and caught showing the password.
    fn wait_until_echo_is_off(terminal: &std::path::Path) {
        let path = std::fs::read_to_string(terminal).expect("terminal name");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let settings = Command::new("stty")
                .args(["-a", "-F", path.trim()])
                .output()
                .expect("run stty");
            let settings = String::from_utf8_lossy(&settings.stdout);
            if settings.split_whitespace().any(|flag| flag == "-echo") {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Runs `admin create` on a terminal, typing each entry after a prompt that mentions
    /// the password, and returns everything the terminal showed.
    fn typed(pool: &PgPool, entries: &[&str]) -> (ExitStatus, String) {
        let terminal = std::env::temp_dir().join(format!(
            "kurogane-test-tty-{}",
            pool.connect_options().get_database().expect("database")
        ));
        let command = format!(
            "tty > '{}'; exec '{}' admin create --username ada --email ada@example.test",
            terminal.display(),
            env!("CARGO_BIN_EXE_kurogane")
        );
        let mut child = Command::new("script")
            .args(["--quiet", "--return", "--flush", "--command", &command])
            .arg("/dev/null")
            .env("DATABASE_URL", database_url(pool))
            .env("SHELL", "/bin/sh")
            .env_remove("RUST_LOG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start script");
        let mut stdin = child.stdin.take().expect("stdin");
        let mut stdout = child.stdout.take().expect("stdout");
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buffer = [0; 1024];
            while let Ok(read @ 1..) = stdout.read(&mut buffer) {
                if sender.send(buffer[..read].to_vec()).is_err() {
                    break;
                }
            }
        });

        let deadline = Instant::now() + LIMIT;
        let mut shown = Vec::new();
        let mut typed = 0;
        loop {
            let prompts = String::from_utf8_lossy(&shown).matches("assword").count();
            if typed < entries.len() && prompts > typed {
                wait_until_echo_is_off(&terminal);
                writeln!(stdin, "{}", entries[typed]).expect("type the password");
                typed += 1;
                continue;
            }
            match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(bytes) => shown.extend(bytes),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let _ = child.kill();
                    panic!(
                        "no end after {typed} entries; the terminal showed: {}",
                        String::from_utf8_lossy(&shown)
                    );
                }
            }
        }
        let status = child.wait().expect("wait for script");
        let _ = std::fs::remove_file(&terminal);
        let shown = String::from_utf8_lossy(&shown).into_owned();
        assert_eq!(typed, entries.len(), "too few prompts: {shown}");
        (status, shown)
    }

    #[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
    async fn asks_twice_without_showing_the_password(pool: PgPool) {
        let (status, shown) = typed(&pool, &[PASSWORD, PASSWORD]);

        assert!(status.success(), "{shown}");
        assert!(!shown.contains(PASSWORD), "the password was shown: {shown}");
        let reply = Panel::new(&pool).login("ada", PASSWORD).await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    }

    #[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
    async fn creates_nothing_when_the_two_entries_differ(pool: PgPool) {
        let (status, shown) = typed(&pool, &[PASSWORD, "correct-horse-battery-8"]);

        assert!(!status.success(), "{shown}");
        assert!(!shown.contains(PASSWORD), "the password was shown: {shown}");
        assert!(users(&pool).await.is_empty());
    }
}
