//! Sends one message: to Discord, to a webhook or by email. No redirect is followed, no proxy
//! from the environment is used, and only public addresses are connected to.

use std::{net::IpAddr, time::Duration};

use base64::{Engine, prelude::BASE64_STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use kurogane_core::{address::is_public, notifications::Message};
use kurogane_db::notifications::{self as db, TargetRow};
use reqwest::{
    Client, StatusCode, Url,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{CONTENT_TYPE, RETRY_AFTER},
    redirect::Policy,
};
use serde_json::{Value, json};
use sha2::Sha256;
use time::OffsetDateTime;
use url::Host;
use uuid::Uuid;

use crate::{
    AppState,
    email::{self, Letter},
};

/// How long a request may take.
const ANSWER: Duration = Duration::from_secs(10);
/// The longest that a receiver is waited for when it says to.
const MOST_WAIT: i64 = 3600;
const NOT_PUBLIC: &str = "It leads to a private or special address.";
const GONE: &str = "The webhook is not there any more, so this was turned off.";

/// Why a message did not arrive, in words that hold nothing of the address.
pub(crate) enum Failure {
    /// There is nothing there any more.
    Gone(String),
    Later {
        problem: String,
        /// Seconds the receiver said to wait.
        asked: Option<i64>,
    },
}

fn later(problem: impl Into<String>) -> Failure {
    Failure::Later {
        problem: problem.into(),
        asked: None,
    }
}

/// Looks a name up, and gives back only addresses that may be connected to: the connector
/// tries those and no others.
struct Resolver {
    private_allowed: bool,
}

impl Resolve for Resolver {
    fn resolve(&self, name: Name) -> Resolving {
        let private_allowed = self.private_allowed;
        Box::pin(async move {
            let found: Vec<_> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|address| private_allowed || is_public(address.ip()))
                .collect();
            if found.is_empty() {
                return Err(NOT_PUBLIC.into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// An address that is written as one never reaches the resolver.
fn private_literal(url: &Url) -> bool {
    let ip = match url.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
        _ => return false,
    };
    !is_public(ip)
}

async fn request(
    state: &AppState,
    url: Url,
    headers: Vec<(&'static str, String)>,
    body: String,
) -> Result<(), Failure> {
    let private_allowed = state.notifications.private_allowed();
    if !private_allowed && private_literal(&url) {
        return Err(later(NOT_PUBLIC));
    }
    // Errors once one is installed, which is fine.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .redirect(Policy::none())
        // A proxy would connect to whatever it is told to.
        .no_proxy()
        .timeout(ANSWER)
        .dns_resolver(Resolver { private_allowed })
        .build()
        .map_err(|_| later("The request could not be made."))?;
    let mut request = client
        .post(url)
        .header(CONTENT_TYPE, "application/json")
        .body(body);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    // The error is not repeated anywhere: it holds the address.
    let answer = request.send().await.map_err(|error| {
        let mut source: Option<&dyn std::error::Error> = Some(&error);
        let mut private = false;
        while let Some(error) = source {
            private |= error.to_string() == NOT_PUBLIC;
            source = error.source();
        }
        later(if private {
            NOT_PUBLIC
        } else if error.is_timeout() {
            "It did not answer in time."
        } else {
            "It could not be reached over a trusted connection."
        })
    })?;
    let status = answer.status();
    if status.is_success() {
        return Ok(());
    }
    if matches!(status, StatusCode::NOT_FOUND | StatusCode::GONE) {
        return Err(Failure::Gone(GONE.to_owned()));
    }
    if status.is_redirection() {
        return Err(later("It answered with a redirect, which is not followed."));
    }
    let asked = (status == StatusCode::TOO_MANY_REQUESTS)
        .then(|| {
            let text = answer.headers().get(RETRY_AFTER)?.to_str().ok()?;
            let seconds: f64 = text.trim().parse().ok()?;
            Some((seconds.ceil() as i64).clamp(1, MOST_WAIT))
        })
        .flatten();
    Err(Failure::Later {
        problem: format!("It answered {}.", status.as_u16()),
        asked,
    })
}

/// What the secret of a webhook looks like.
pub(crate) fn new_secret() -> anyhow::Result<String> {
    let key = crate::secret_key::random::<32>()?;
    Ok(format!("whsec_{}", BASE64_STANDARD.encode(key)))
}

/// The signature of Standard Webhooks.
fn signature(secret: &str, id: Uuid, timestamp: i64, body: &str) -> Option<String> {
    let key = BASE64_STANDARD
        .decode(secret.strip_prefix("whsec_")?)
        .ok()?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).ok()?;
    mac.update(format!("{id}.{timestamp}.{body}").as_bytes());
    let signed = BASE64_STANDARD.encode(mac.finalize().into_bytes());
    Some(format!("v1,{signed}"))
}

fn cut(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

fn discord(message: &Message) -> Value {
    let mut embed = json!({
        "title": cut(&message.title, 256),
        "description": cut(&message.text, 4096),
    });
    if let Some(url) = &message.url {
        embed["url"] = json!(url);
    }
    // Or a server's name could call everyone.
    json!({ "embeds": [embed], "allowed_mentions": { "parse": [] } })
}

/// The page that a message is about.
fn page(message: &Message, server_id: Option<Uuid>) -> Option<String> {
    let subject = message.subject.as_ref()?;
    Some(match (subject.kind.as_str(), server_id) {
        ("server", Some(server)) => format!("/servers/{server}"),
        ("backup", Some(server)) => format!("/servers/{server}/backups"),
        ("node", _) => "/admin/nodes".to_owned(),
        _ => return None,
    })
}

/// Where the panel shows what a message is about. Only an address other than this machine is
/// https, and worth a link.
pub(crate) fn link(state: &AppState, message: &Message, server_id: Option<Uuid>) -> Option<String> {
    let origin = state.config.origin();
    page(message, server_id)
        .filter(|_| state.config.public_url.scheme() == "https")
        .map(|path| format!("{origin}{path}"))
}

/// Sends a message to a webhook, once, signed with its secret.
pub(crate) async fn webhook(
    state: &AppState,
    url: Url,
    secret: &str,
    message: &Message,
) -> Result<(), Failure> {
    let body =
        serde_json::to_string(message).map_err(|_| later("The message could not be written."))?;
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let signed = signature(secret, message.id, now, &body)
        .ok_or_else(|| later("The message could not be signed."))?;
    let headers = vec![
        ("webhook-id", message.id.to_string()),
        ("webhook-timestamp", now.to_string()),
        ("webhook-signature", signed),
    ];
    request(state, url, headers, body).await
}

fn opened(state: &AppState, target: &TargetRow, sealed: Option<&[u8]>) -> Result<String, Failure> {
    let lost = || later("The address has to be entered again.");
    let sealed = sealed.ok_or_else(lost)?;
    state
        .secret_key()
        .and_then(|key| key.open(target.id, sealed))
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or_else(lost)
}

pub(crate) async fn send(
    state: &AppState,
    target: &TargetRow,
    mut message: Message,
    server_id: Option<Uuid>,
) -> Result<(), Failure> {
    message.url = link(state, &message, server_id);
    message.of.clear();
    match target.channel.as_str() {
        "email" => {
            let to = match target.owner_id {
                Some(owner) => match db::mailbox(&state.db, owner).await {
                    Ok(Some((address, true))) => address,
                    Ok(_) => return Err(later("The account's address is not confirmed.")),
                    Err(_) => return Err(later("The panel could not read the address.")),
                },
                None => opened(state, target, target.address.as_deref())?,
            };
            let to = email::address(&to).ok_or_else(|| later("The address cannot be used."))?;
            let link = message.url.clone().unwrap_or(state.config.origin());
            let letter = Letter::notification(to, &message.title, &message.text, link);
            // Not the error itself: what a mail server answers may repeat the address.
            email::send(state, &letter)
                .await
                .map_err(|_| later("The email could not be sent."))
        }
        channel => {
            let address = opened(state, target, target.address.as_deref())?;
            let mut url = Url::parse(&address).map_err(|_| later("The address cannot be used."))?;
            if channel == "discord" {
                // Answers once the message is made, and says what is wrong when it is not.
                url.query_pairs_mut().append_pair("wait", "true");
                return request(state, url, Vec::new(), discord(&message).to_string()).await;
            }
            let secret = opened(state, target, target.secret.as_deref())?;
            webhook(state, url, &secret, &message).await
        }
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::{cut, signature};

    #[test]
    fn what_is_signed_matches_an_independent_computation() {
        // python: base64(hmac.new(bytes(range(32)), msg, sha256).digest())
        let secret = "whsec_AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
        let signed = signature(secret, Uuid::nil(), 1_700_000_000, r#"{"a":1}"#);
        assert_eq!(
            signed.as_deref(),
            Some("v1,ckH80+5656zQQCCQjT+OOZekdIzFRO+vwbQ3aUnSMpA=")
        );
        assert_eq!(cut("éééé", 2), "éé");
    }
}
