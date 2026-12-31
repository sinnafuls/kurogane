//! `kurogane admin`: tasks done at the command line on the panel's own machine.

use std::io::{BufRead, IsTerminal};

use anyhow::{Context, bail};
use kurogane_core::account::ActorKind;
use kurogane_db::{
    PgPool,
    audit::Actor,
    databases, email, git, integrations, notifications, schedules, sessions, two_factor,
    users::{self, NewUser},
};
use serde_json::json;
use uuid::Uuid;

use crate::auth::{password, record};

const MIN_PASSWORD_CHARS: usize = 12;
const MAX_PASSWORD_CHARS: usize = 1024;

/// Turns two-factor off for one account, or for every account that has it, and ends their
/// sessions. Needs no `secret.key`, since this is the way out when it is lost.
pub async fn reset_two_factor(database_url: &str, username: Option<&str>) -> anyhow::Result<()> {
    let db = kurogane_db::connect(database_url)
        .await
        .context("could not connect to the database")?;
    kurogane_db::migrate(&db).await?;
    let count = remove_two_factor(&db, username).await?;
    println!("Removed two-factor sign-in from {count} account(s) and ended their sessions.");
    Ok(())
}

/// Without a username, every account that has two-factor or a setup under way.
async fn remove_two_factor(db: &PgPool, username: Option<&str>) -> anyhow::Result<usize> {
    let mut tx = db.begin().await?;
    let accounts = match username {
        Some(name) => {
            let id = users::id_of_username(&mut tx, name)
                .await?
                .with_context(|| format!("there is no account named {name}"))?;
            vec![(id, name.to_owned())]
        }
        None => two_factor::lock_accounts_with_secrets(&mut tx).await?,
    };
    let actor = Actor {
        kind: ActorKind::System,
        id: None,
        name: None,
        api_key: None,
        ip: None,
    };
    let mut removed = 0;
    for (id, _) in &accounts {
        let account = users::lock(&mut tx, *id)
            .await?
            .context("the account is gone")?;
        let on = account.totp_secret.is_some();
        if on || account.pending.is_some() {
            two_factor::remove(&mut tx, *id).await?;
        }
        // As in the panel: a setup under way is just dropped.
        if !on {
            continue;
        }
        removed += 1;
        sessions::delete_of(&mut tx, *id, None).await?;
        let target = record::user(*id, &account.user.username);
        record::admin(
            &mut tx,
            &actor,
            "user.two_factor_remove",
            Some(target),
            json!({}),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(removed)
}

/// Clears the passwords and keys of backup storages, database hosts, databases and email, and the
/// Cloudflare tokens and the
/// keys of mod sources. Needs no
/// `secret.key`, since this is the way out when it is lost. Two-factor is left as it is.
pub async fn forget_secrets(database_url: &str, yes: bool) -> anyhow::Result<()> {
    if !yes {
        eprintln!(
            "This clears the stored keys of backup storages, the passwords of database hosts and \
             of databases, the Cloudflare tokens, the keys of mod sources and the password for sending email. Storage keys, \
             host passwords, tokens and the email password have to be entered again, and \
             database passwords made new. Type \
             yes to go on."
        );
        if read_line(std::io::stdin().lock())? != "yes" {
            bail!("nothing was changed");
        }
    }
    let db = kurogane_db::connect(database_url)
        .await
        .context("could not connect to the database")?;
    kurogane_db::migrate(&db).await?;
    let mut tx = db.begin().await?;
    let cleared = databases::forget_secrets(&mut tx).await?;
    let email = email::forget_secrets(&mut tx).await?;
    let targets = notifications::forget_secrets(&mut tx).await?;
    let sources = integrations::forget_secrets(&mut tx).await?;
    let webhooks = schedules::forget_secrets(&mut tx).await?;
    let links = git::forget_secrets(&mut tx).await?;
    tx.commit().await?;
    println!(
        "Cleared the keys of {} backup storage(s), and the passwords of {} database host(s) and \
         {} database(s), and {} Cloudflare token(s).",
        cleared.storages, cleared.hosts, cleared.databases, cleared.tokens
    );
    if email {
        println!("Cleared the password for sending email.");
    }
    if sources > 0 {
        println!("Cleared the keys of {sources} mod source(s).");
    }
    if targets > 0 {
        println!("Cleared the addresses and secrets of {targets} notification target(s).");
    }
    if webhooks > 0 {
        println!("Cleared the addresses and secrets of {webhooks} webhook step(s) of schedules.");
    }
    if links > 0 {
        println!("Cleared the keys and secrets of {links} Git link(s); save each one again.");
    }
    Ok(())
}

/// Applies migrations, then creates an administrator. A refused value creates no account.
pub async fn create(
    database_url: &str,
    username: &str,
    email: &str,
    password_stdin: bool,
) -> anyhow::Result<()> {
    let db = kurogane_db::connect(database_url)
        .await
        .context("could not connect to the database")?;
    kurogane_db::migrate(&db).await?;

    check_username(username)?;
    check_email(email)?;
    let password = if password_stdin {
        read_line(std::io::stdin().lock())?
    } else {
        ask()?
    };
    check_password(&password)?;

    let user = NewUser {
        id: Uuid::now_v7(),
        username,
        email,
        password_hash: &password::hash(&password)
            .map_err(|e| anyhow::anyhow!("could not hash the password: {e}"))?,
        is_admin: true,
    };
    users::create(&db, &user).await?;
    println!("Created the administrator {username}.");
    Ok(())
}

pub(crate) fn check_username(username: &str) -> anyhow::Result<()> {
    let bytes = username.as_bytes();
    let good = bytes.len() <= 32
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(b));
    if !good {
        bail!(
            "a username is 1 to 32 letters, digits, dots, hyphens or underscores, \
             starting with a letter or digit"
        );
    }
    Ok(())
}

pub(crate) fn check_email(email: &str) -> anyhow::Result<()> {
    let good = email.chars().count() <= 254
        && !email.chars().any(|c| c.is_whitespace() || c.is_control())
        && email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && !domain.is_empty() && !domain.contains('@')
        });
    if !good {
        bail!("that is not an email address of at most 254 characters");
    }
    Ok(())
}

fn check_password(password: &str) -> anyhow::Result<()> {
    let length = password.chars().count();
    if length < MIN_PASSWORD_CHARS {
        bail!("the password must be at least {MIN_PASSWORD_CHARS} characters");
    }
    if length > MAX_PASSWORD_CHARS {
        bail!("the password must be at most {MAX_PASSWORD_CHARS} characters");
    }
    Ok(())
}

/// One line without its line ending. Spaces are part of the password.
fn read_line(input: impl BufRead) -> anyhow::Result<String> {
    let mut line = String::new();
    // Far more than the longest password, and a bound on what a wrong pipe can feed us.
    std::io::Read::take(input, 8 * 1024)
        .read_line(&mut line)
        .context("could not read the password from standard input")?;
    let line = line.strip_suffix('\n').unwrap_or(&line);
    Ok(line.strip_suffix('\r').unwrap_or(line).to_owned())
}

fn ask() -> anyhow::Result<String> {
    if !std::io::stdin().is_terminal() {
        bail!("standard input is not a terminal; use --password-stdin");
    }
    let first = rpassword::prompt_password("Password: ")?;
    if rpassword::prompt_password("Password again: ")? != first {
        bail!("the two passwords are not the same");
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use kurogane_db::{
        PgPool,
        users::{self, NewUser},
    };
    use uuid::Uuid;

    use super::{check_email, check_password, check_username, read_line, remove_two_factor};

    /// Needs no `secret.key`: the secrets here are bytes that no key opens.
    #[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
    async fn resetting_two_factor_needs_no_key(pool: PgPool) {
        for name in ["ada", "bob"] {
            let user = NewUser {
                id: Uuid::now_v7(),
                username: name,
                email: &format!("{name}@example.test"),
                password_hash: "unused",
                is_admin: false,
            };
            users::create(&pool, &user).await.expect("user");
        }
        sqlx::query("UPDATE users SET totp_secret = 'lost'::bytea")
            .execute(&pool)
            .await
            .expect("secrets");
        assert!(remove_two_factor(&pool, Some("nobody")).await.is_err());
        assert_eq!(remove_two_factor(&pool, Some("ADA")).await.expect("one"), 1);
        assert_eq!(remove_two_factor(&pool, None).await.expect("the rest"), 1);
        assert_eq!(remove_two_factor(&pool, None).await.expect("none"), 0);

        // A setup under way is dropped, and there was nothing to turn off or to record.
        sqlx::query("UPDATE users SET totp_pending_secret = 'x'::bytea, totp_pending_at = now()")
            .execute(&pool)
            .await
            .expect("pending");
        assert_eq!(remove_two_factor(&pool, None).await.expect("pending"), 0);
        let left: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM users WHERE totp_pending_secret IS NOT NULL) \
                    + (SELECT count(*) FROM audit_log)",
        )
        .fetch_one(&pool)
        .await
        .expect("count");
        assert_eq!(left, 2, "the two entries from before");
    }

    #[test]
    fn checks_values_before_writing() {
        for good in ["a", "Admin_1.x-y", &"a".repeat(32)] {
            assert!(check_username(good).is_ok(), "{good}");
        }
        for bad in ["", "_a", "a b", "a@b", "é", &"a".repeat(33)] {
            assert!(check_username(bad).is_err(), "{bad}");
        }
        assert!(check_email("a@example.com").is_ok());
        for bad in ["", "a", "@b", "a@", "a@b@c", " a@b", "a@b\n"] {
            assert!(check_email(bad).is_err(), "{bad:?}");
        }
        assert!(check_password(&"é".repeat(12)).is_ok());
        assert!(check_password(&"a".repeat(11)).is_err());
        assert!(check_password(&"a".repeat(1025)).is_err());
    }

    #[test]
    fn a_piped_password_keeps_its_spaces() {
        for input in [
            "  secret words  \r\nnext",
            "  secret words  \n",
            "  secret words  ",
        ] {
            assert_eq!(
                read_line(input.as_bytes()).expect("read"),
                "  secret words  "
            );
        }
    }
}
