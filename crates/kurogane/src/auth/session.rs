//! Session tokens, the cookie that carries them, and their lifetime.

use axum::http::{HeaderMap, HeaderValue, header};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use kurogane_core::account::ActorKind;
use kurogane_db::{
    DbError, PgPool,
    audit::{self, Actor},
    sessions::{self, NewSession, SessionUse},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::{
    caller::{SessionUser, SetupSession, names_a_key},
    record,
};
use crate::Problem;

const COOKIE: &str = "__Host-kurogane_session";
pub(crate) const IDLE_LIMIT: Duration = Duration::days(7);
pub(crate) const ABSOLUTE_LIMIT: Duration = Duration::days(30);
const REFRESH_AFTER: Duration = Duration::minutes(1);
const MAX_USER_AGENT_BYTES: usize = 512;
const CLEANUP_EVERY: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The session that the cookie names, used now.
pub(super) async fn resume(
    db: &PgPool,
    headers: &HeaderMap,
    ip: &str,
) -> Result<Option<SetupSession>, Problem> {
    let now = now();
    let Some(token_hash) = token_hashes(headers).into_iter().next() else {
        return Ok(None);
    };
    let Some(session) = sessions::find(db, &token_hash, now).await? else {
        return Ok(None);
    };
    // The stored expiry is only as fresh as the last refresh, so check the rules too.
    if expiry(session.created_at, session.last_seen_at) <= now {
        return Ok(None);
    }
    let mut expires_at = session.expires_at;
    if now - session.last_seen_at >= REFRESH_AFTER {
        expires_at = expiry(session.created_at, now);
        let used = SessionUse {
            last_seen_at: now,
            expires_at,
            last_ip: ip,
            user_agent: &user_agent(headers),
        };
        sessions::record_use(db, session.id, &used).await?;
    }
    Ok(Some(SetupSession {
        two_factor_setup_required: session.two_factor_setup_required,
        session: SessionUser {
            actor: Actor {
                kind: ActorKind::User,
                id: Some(session.user.id),
                name: Some(session.user.username.clone()),
                api_key: None,
                ip: Some(ip.to_owned()),
            },
            user: session.user,
            session_id: session.id,
            expires_at,
        },
    }))
}

/// The current time to the microsecond, which is all PostgreSQL keeps. Anything finer
/// would make the times sent at sign-in differ from the ones read back.
fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc().truncate_to_microsecond()
}

/// When a session made at `created_at` and last used at `last_seen_at` ends.
fn expiry(created_at: OffsetDateTime, last_seen_at: OffsetDateTime) -> OffsetDateTime {
    (last_seen_at + IDLE_LIMIT).min(created_at + ABSOLUTE_LIMIT)
}

/// A session that has just been stored.
pub struct Started {
    pub cookie: HeaderValue,
    pub expires_at: OffsetDateTime,
}

/// Creates a session for `user_id`, ending any the request already holds.
pub async fn start(
    db: &PgPool,
    user_id: Uuid,
    ip: &str,
    headers: &HeaderMap,
) -> Result<Started, Problem> {
    let mut tx = db.begin().await.map_err(DbError::from)?;
    let started = open(&mut tx, user_id, ip, headers, false).await?;
    tx.commit().await.map_err(DbError::from)?;
    Ok(started)
}

/// As [`start`], in a transaction of the caller's. With `setup_required` the session can do
/// nothing but set two-factor up.
pub(crate) async fn open(
    connection: &mut PgConnection,
    user_id: Uuid,
    ip: &str,
    headers: &HeaderMap,
    setup_required: bool,
) -> Result<Started, Problem> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| Problem::internal(&e))?;
    let token = BASE64_URL_SAFE_NO_PAD.encode(bytes);
    let now = now();
    let expires_at = expiry(now, now);
    let session = NewSession {
        id: Uuid::now_v7(),
        user_id,
        token_hash: &Sha256::digest(&token),
        now,
        expires_at,
        last_ip: ip,
        user_agent: &user_agent(headers),
    };
    sessions::insert(connection, &session, &token_hashes(headers), setup_required).await?;
    Ok(Started {
        cookie: cookie(&token, ABSOLUTE_LIMIT.whole_seconds()),
        expires_at,
    })
}

/// Deletes the sessions the request holds.
pub async fn end(db: &PgPool, headers: &HeaderMap, ip: &str) -> Result<(), Problem> {
    let mut tx = db.begin().await.map_err(DbError::from)?;
    for (id, name) in sessions::delete(&mut tx, &token_hashes(headers)).await? {
        let actor = Actor {
            kind: ActorKind::User,
            id: Some(id),
            name: Some(name),
            api_key: None,
            ip: Some(ip.to_owned()),
        };
        record::sign_in(&mut tx, &actor, "auth.logout", json!({})).await?;
    }
    tx.commit().await.map_err(DbError::from)?;
    Ok(())
}

/// A `Set-Cookie` value that removes the session cookie.
#[must_use]
pub fn cleared_cookie() -> HeaderValue {
    cookie("", 0)
}

fn cookie(value: &str, max_age: i64) -> HeaderValue {
    let text =
        format!("{COOKIE}={value}; HttpOnly; Secure; SameSite=Lax; Path=/; Max-Age={max_age}");
    let mut header = HeaderValue::from_str(&text).expect("base64url and attributes are ASCII");
    header.set_sensitive(true);
    header
}

/// The SHA-256 of every well-formed session token sent, in the order sent. The first one
/// is the session in use. None on a request with an API key: it needs no `Origin`, so its cookies
/// must count for nothing.
fn token_hashes(headers: &HeaderMap) -> Vec<Vec<u8>> {
    if names_a_key(headers) {
        return Vec::new();
    }
    headers
        .get_all(header::COOKIE)
        .iter()
        // Bytes, because another application's odd cookie must not hide ours.
        .flat_map(|value| value.as_bytes().split(|b| *b == b';'))
        .filter_map(|pair| {
            let value = pair
                .trim_ascii()
                .strip_prefix(COOKIE.as_bytes())?
                .strip_prefix(b"=")?;
            let bytes = BASE64_URL_SAFE_NO_PAD.decode(value).ok()?;
            (bytes.len() == 32).then(|| Sha256::digest(value).to_vec())
        })
        .collect()
}

fn user_agent(headers: &HeaderMap) -> String {
    let value = headers.get(header::USER_AGENT).map(HeaderValue::as_bytes);
    let mut text = String::from_utf8_lossy(value.unwrap_or_default()).into_owned();
    text.truncate(text.floor_char_boundary(MAX_USER_AGENT_BYTES));
    text
}

/// Deletes expired sessions and old entries of the audit log now and then, until the task is
/// aborted.
pub async fn delete_expired_periodically(db: PgPool) {
    let mut every = tokio::time::interval(CLEANUP_EVERY);
    loop {
        every.tick().await;
        match sessions::delete_expired(&db, now()).await {
            Ok(0) => {}
            Ok(count) => tracing::debug!(count, "deleted expired sessions"),
            Err(error) => tracing::warn!(%error, "could not delete expired sessions"),
        }
        match audit::delete_old(&db).await {
            Ok(0) => {}
            Ok(count) => tracing::info!(count, "deleted audit log entries older than a year"),
            Err(error) => tracing::warn!(%error, "could not delete old audit log entries"),
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue, header};
    use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};
    use time::{Duration, OffsetDateTime};

    use super::{COOKIE, expiry, token_hashes, user_agent};

    #[test]
    fn expiry_slides_until_the_absolute_limit() {
        let created = OffsetDateTime::now_utc();
        let days = Duration::days;
        assert_eq!(expiry(created, created), created + days(7));
        assert_eq!(expiry(created, created + days(10)), created + days(17));
        assert_eq!(expiry(created, created + days(23)), created + days(30));
        assert_eq!(expiry(created, created + days(29)), created + days(30));
    }

    #[test]
    fn takes_well_formed_tokens_in_order_from_every_cookie_header() {
        let one = BASE64_URL_SAFE_NO_PAD.encode([1; 32]);
        let two = BASE64_URL_SAFE_NO_PAD.encode([2; 32]);
        let mut headers = HeaderMap::new();
        for value in [
            format!("a=b; x{COOKIE}={two}; {COOKIE}x={two}; {COOKIE}=short; {COOKIE}={one}="),
            format!("{COOKIE}={one};{COOKIE}={two}"),
        ] {
            headers.append(
                header::COOKIE,
                HeaderValue::from_str(&value).expect("header"),
            );
        }
        // The hash is of the text in the cookie, not of the bytes it encodes.
        let expected = [&one, &two].map(|t| Sha256::digest(t).to_vec());
        assert_eq!(token_hashes(&headers), expected);

        let mut odd = b"other=\xff; ".to_vec();
        odd.extend(format!("{COOKIE}={one}").bytes());
        headers.insert(
            header::COOKIE,
            HeaderValue::from_bytes(&odd).expect("header"),
        );
        assert_eq!(token_hashes(&headers), expected[..1]);

        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Basic eDp5"),
        );
        assert_eq!(token_hashes(&headers), expected[..1]);
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("bearer no"));
        assert!(token_hashes(&headers).is_empty());
    }

    #[test]
    fn user_agents_are_cut_on_a_character_boundary() {
        let mut headers = HeaderMap::new();
        assert_eq!(user_agent(&headers), "");
        let long = format!("a{}", "é".repeat(400));
        let value = HeaderValue::from_bytes(long.as_bytes()).expect("header");
        headers.insert(header::USER_AGENT, value);
        assert_eq!(user_agent(&headers), format!("a{}", "é".repeat(255)));
        let value = HeaderValue::from_bytes(b"x\xffy").expect("header");
        headers.insert(header::USER_AGENT, value);
        assert_eq!(user_agent(&headers), "x\u{fffd}y");
    }
}
