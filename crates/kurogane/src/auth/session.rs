//! Session tokens, the cookie that carries them, their lifetime, and [`CurrentUser`].

use std::net::SocketAddr;

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{HeaderMap, HeaderValue, header, request::Parts},
};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use kurogane_core::{ErrorCode, User, account::ActorKind};
use kurogane_db::{
    PgPool,
    audit::Actor,
    sessions::{self, NewSession, SessionUse},
};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::client_ip::client_ip;
use crate::{AppState, Problem};

const COOKIE: &str = "__Host-kurogane_session";
pub(crate) const IDLE_LIMIT: Duration = Duration::days(7);
pub(crate) const ABSOLUTE_LIMIT: Duration = Duration::days(30);
const REFRESH_AFTER: Duration = Duration::minutes(1);
const MAX_USER_AGENT_BYTES: usize = 512;
const CLEANUP_EVERY: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The signed-in user. Taking this as a handler argument requires a live session.
#[derive(Clone, Debug)]
pub struct CurrentUser {
    pub user: User,
    /// The same person, as the audit log names them.
    pub actor: Actor,
    pub session_id: Uuid,
    pub expires_at: OffsetDateTime,
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        let now = now();
        let Some(token_hash) = token_hashes(&parts.headers).into_iter().next() else {
            return Err(unauthenticated());
        };
        let Some(session) = sessions::find(&state.db, &token_hash, now).await? else {
            return Err(unauthenticated());
        };
        // The stored expiry is only as fresh as the last refresh, so check the rules too.
        if expiry(session.created_at, session.last_seen_at) <= now {
            return Err(unauthenticated());
        }
        let ConnectInfo(peer) = ConnectInfo::<SocketAddr>::from_request_parts(parts, state)
            .await
            .map_err(|e| Problem::internal(&e))?;
        let ip = client_ip(peer.ip(), &parts.headers, &state.config.trusted_proxies);
        let mut expires_at = session.expires_at;
        if now - session.last_seen_at >= REFRESH_AFTER {
            expires_at = expiry(session.created_at, now);
            let used = SessionUse {
                last_seen_at: now,
                expires_at,
                last_ip: &ip.to_string(),
                user_agent: &user_agent(&parts.headers),
            };
            sessions::record_use(&state.db, session.id, &used).await?;
        }
        Ok(Self {
            actor: Actor {
                kind: ActorKind::User,
                id: Some(session.user.id),
                name: Some(session.user.username.clone()),
                api_key: None,
                ip: Some(ip.to_string()),
            },
            user: session.user,
            session_id: session.id,
            expires_at,
        })
    }
}

fn unauthenticated() -> Problem {
    Problem::new(ErrorCode::Unauthenticated, "Sign in to continue.")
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
    sessions::create(db, &session, &token_hashes(headers)).await?;
    Ok(Started {
        cookie: cookie(&token, ABSOLUTE_LIMIT.whole_seconds()),
        expires_at,
    })
}

/// Deletes the sessions the request holds.
pub async fn end(db: &PgPool, headers: &HeaderMap) -> Result<(), Problem> {
    Ok(sessions::delete(db, &token_hashes(headers)).await?)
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
/// is the session in use.
fn token_hashes(headers: &HeaderMap) -> Vec<Vec<u8>> {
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

/// Deletes expired sessions now and then, until the task is aborted.
pub async fn delete_expired_periodically(db: PgPool) {
    let mut every = tokio::time::interval(CLEANUP_EVERY);
    loop {
        every.tick().await;
        match sessions::delete_expired(&db, now()).await {
            Ok(0) => {}
            Ok(count) => tracing::debug!(count, "deleted expired sessions"),
            Err(error) => tracing::warn!(%error, "could not delete expired sessions"),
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
