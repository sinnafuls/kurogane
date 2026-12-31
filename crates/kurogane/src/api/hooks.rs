//! Pushes to Git links (`docs/api/git.md`). Anyone may send one, so nothing is done before the
//! signature is checked, and whatever is wrong with it looks like a link that does not exist.

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use axum::{
    body::{Body, to_bytes},
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, StatusCode},
};
use hmac::{Hmac, KeyInit as _, Mac as _};
use kurogane_db::git as db;
use sha2::{Digest as _, Sha256};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{AppState, Problem, auth::client_ip::client_ip};

const MAX_BODY: usize = 1 << 20;
const WITHIN: Duration = Duration::from_secs(10);
/// Requests handled at once, and of them from one address. Each may hold a body for 10 seconds.
const AT_ONCE: usize = 32;
const AT_ONCE_FROM_ONE: usize = 8;
/// The events a push arrives as, in the header each sender names them by.
const EVENT_HEADERS: [&str; 3] = ["x-github-event", "x-gitea-event", "x-forgejo-event"];

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(git_push))
}

/// Whether `header` is `sha256=` and the HMAC of the body, compared in constant time.
fn signed(secret: &[u8], body: &[u8], header: &str) -> bool {
    let Some(hex) = header.strip_prefix("sha256=") else {
        return false;
    };
    if hex.len() != 64 || !hex.is_ascii() {
        return false;
    }
    let mut stated = [0; 32];
    for (index, byte) in stated.iter_mut().enumerate() {
        match u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16) {
            Ok(value) => *byte = value,
            Err(_) => return false,
        }
    }
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&stated).is_ok()
}

/// The ref a push names, whether it was sent as JSON or as a form.
fn pushed_ref(body: &[u8]) -> Option<String> {
    let form = || {
        let text = std::str::from_utf8(body).ok()?;
        let url = reqwest::Url::parse(&format!("http://form/?{text}")).ok()?;
        let (_, payload) = url.query_pairs().find(|(name, _)| name == "payload")?;
        serde_json::from_str(&payload).ok()
    };
    let json: serde_json::Value = serde_json::from_slice(body).ok().or_else(form)?;
    json.get("ref")?.as_str().map(str::to_owned)
}

/// A push from the repository of a Git link.
#[utoipa::path(
    post,
    path = "/hooks/git/{link}",
    tag = "hooks",
    params(("link" = String, Path, description = "The link's ID")),
    request_body(content = Vec<u8>, description = "The event as the sender made it, at most 1 MiB"),
    responses(
        (status = 202, description = "Signed; a push of the link's branch is acted on"),
        (status = 404, description = "No such link, or a wrong signature"),
        (status = 408, description = "The body took longer than 10 seconds"),
        (status = 413, description = "The body is over 1 MiB"),
        (status = 429, description = "More than 10 pushes a minute for the link, or too many requests at once"),
    ),
    security(())
)]
pub async fn git_push(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(link): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<StatusCode, Result<StatusCode, Problem>> {
    let from = client_ip(peer.ip(), &headers, &state.config.trusted_proxies);
    let _place = state
        .git
        .receive(from, AT_ONCE, AT_ONCE_FROM_ONE)
        .ok_or_else(|| Err(Problem::rate_limited(1)))?;
    let body = tokio::time::timeout(WITHIN, to_bytes(body, MAX_BODY))
        .await
        .map_err(|_| Ok(StatusCode::REQUEST_TIMEOUT))?
        .map_err(|_| Ok(StatusCode::PAYLOAD_TOO_LARGE))?;
    let signature = headers
        .get("x-hub-signature-256")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();

    let found = match link.parse::<Uuid>() {
        Ok(id) => db::find(&state.db, id).await.map_err(|e| Err(e.into()))?,
        Err(_) => None,
    };
    let opened = found.as_ref().and_then(|row| {
        let sealed = row.hook_secret.as_deref()?;
        state.secret_key().ok()?.open(row.shown.id, sealed).ok()
    });
    // Unknown links cost the same as a wrong signature.
    let right = signed(opened.as_deref().unwrap_or(&[0; 43]), &body, signature);
    let Some(row) = found.filter(|_| right && opened.is_some()) else {
        return Err(Err(Problem::not_found()));
    };

    let other_event = EVENT_HEADERS
        .iter()
        .filter_map(|name| headers.get(*name))
        .any(|event| event.as_bytes() != b"push");
    let wanted = format!("refs/heads/{}", row.shown.branch);
    if other_event || pushed_ref(&body).as_deref() != Some(&wanted) {
        return Ok(StatusCode::ACCEPTED);
    }
    let id = row.shown.id;
    state
        .git
        .pushes
        .take(id, Instant::now())
        .map_err(|wait| Err(Problem::rate_limited(wait)))?;
    let hash = Sha256::digest(&body);
    if db::delivery(&state.db, id, &hash)
        .await
        .map_err(|e| Err(e.into()))?
    {
        state.git.pushed.notify_one();
    }
    Ok(StatusCode::ACCEPTED)
}

#[cfg(test)]
mod tests {
    use super::{pushed_ref, signed};

    #[test]
    fn a_signature_is_the_hmac_of_the_body() {
        // The example of GitHub's documentation.
        let header = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        let secret = b"It's a Secret to Everybody";
        assert!(signed(secret, b"Hello, World!", header));
        assert!(!signed(secret, b"Hello, World?", header));
        assert!(!signed(b"another", b"Hello, World!", header));
        assert!(!signed(secret, b"Hello, World!", "sha256=zz"));
        assert!(!signed(secret, b"Hello, World!", ""));
    }

    #[test]
    fn the_ref_is_read_from_json_and_from_a_form() {
        let ours = Some("refs/heads/main".to_owned());
        assert_eq!(pushed_ref(br#"{"ref":"refs/heads/main"}"#), ours);
        assert_eq!(
            pushed_ref(b"payload=%7B%22ref%22%3A%22refs%2Fheads%2Fmain%22%7D"),
            ours
        );
        assert_eq!(pushed_ref(b"{}"), None);
    }
}
