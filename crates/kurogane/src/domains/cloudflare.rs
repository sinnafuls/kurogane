//! The part of Cloudflare's API that the panel uses. A token goes only to Cloudflare, as a
//! bearer token, and no redirect is followed. Tests put a fake on localhost in its place.

use std::{
    collections::{HashMap, VecDeque},
    sync::{LazyLock, Mutex, PoisonError},
    time::Duration,
};

use reqwest::{
    Client, Method, StatusCode,
    header::{AUTHORIZATION, HeaderValue, RETRY_AFTER},
    redirect::Policy,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::Instant;
use url::Url;

const BASE: &str = "https://api.cloudflare.com/client/v4";
const ANSWER_TIME: Duration = Duration::from_secs(15);
/// No answer is ever this long.
const MOST_ANSWER_BYTES: usize = 4 * 1024 * 1024;
/// Cloudflare takes 1,200 requests in 5 minutes for each token; this leaves some for others.
const MOST_REQUESTS: usize = 1100;
const WINDOW: Duration = Duration::from_secs(5 * 60);
/// A longer wait is not sat through: the work is put off instead.
const SIT_OUT: Duration = Duration::from_secs(5);
/// How long a `429` without `retry-after` keeps a token quiet.
const UNSAID_WAIT: Duration = Duration::from_secs(60);
/// 20 pages of 50 domains are more than a token sees.
const MOST_ZONE_PAGES: u32 = 20;
/// The errors that say a record is in the way, for the message only.
const CLASH: [i64; 4] = [81053, 81054, 81057, 81058];
const NO_RECORD: i64 = 81044;

/// Why Cloudflare did not do something. Nothing of what it said is kept but the numbers of
/// its errors, so that no answer of its can put a token into a log.
#[derive(Debug)]
pub(crate) enum Fault {
    /// `401` or `403`.
    Refused,
    /// There is no such thing.
    Gone,
    /// It said no, with these errors.
    Rejected(Vec<i64>),
    /// Too many requests; none may be made for this long.
    Busy(Duration),
    /// No answer, or none that can be read. Whether it was done is not known.
    Unreachable,
}

impl Fault {
    /// Whether a record was in the way.
    pub(crate) fn is_clash(&self) -> bool {
        matches!(self, Self::Rejected(codes) if codes.iter().any(|code| CLASH.contains(code)))
    }

    /// A sentence for whoever set the token up.
    pub(crate) fn say(&self) -> String {
        match self {
            Self::Refused => "Cloudflare did not accept the token for this.".to_owned(),
            Self::Gone => "Cloudflare does not have that any more.".to_owned(),
            Self::Rejected(codes) => match codes.first() {
                Some(code) => format!("Cloudflare refused this (error {code})."),
                None => "Cloudflare refused this.".to_owned(),
            },
            Self::Busy(_) => "Cloudflare has had too many requests with this token.".to_owned(),
            Self::Unreachable => "Cloudflare could not be reached.".to_owned(),
        }
    }
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    errors: Option<Vec<ApiError>>,
    #[serde(default)]
    result: Value,
    #[serde(default)]
    result_info: Option<ResultInfo>,
}

#[derive(Deserialize)]
struct ApiError {
    code: i64,
}

#[derive(Deserialize)]
struct ResultInfo {
    #[serde(default)]
    total_pages: u32,
}

#[derive(Deserialize)]
pub(crate) struct Zone {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
pub(crate) struct Record {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub comment: Option<String>,
}

/// What a record is to be.
pub(crate) struct Wanted<'a> {
    pub kind: &'a str,
    pub name: &'a str,
    /// An address or a host name.
    pub content: &'a str,
    /// Of an `SRV` record only.
    pub port: Option<u16>,
    pub comment: &'a str,
}

impl Wanted<'_> {
    fn body(&self) -> Value {
        let mut body = json!({
            "type": self.kind, "name": self.name, "ttl": 60, "comment": self.comment
        });
        if self.kind == "SRV" {
            body["data"] = json!({
                "priority": 0, "weight": 5, "port": self.port, "target": self.content
            });
        } else {
            body["content"] = json!(self.content);
            body["proxied"] = json!(false);
        }
        body
    }
}

/// When requests with a token were made, and until when none may be.
#[derive(Default)]
struct Pace {
    made: VecDeque<Instant>,
    quiet: Option<Instant>,
}

impl Pace {
    /// Counts a request now, or says how long it has to wait.
    fn take(&mut self, now: Instant) -> Result<(), Duration> {
        if let Some(until) = self.quiet.filter(|until| *until > now) {
            return Err(until - now);
        }
        while self.made.front().is_some_and(|at| now >= *at + WINDOW) {
            self.made.pop_front();
        }
        match self.made.front() {
            Some(first) if self.made.len() >= MOST_REQUESTS => Err(*first + WINDOW - now),
            _ => {
                self.made.push_back(now);
                Ok(())
            }
        }
    }
}

static CLIENT: LazyLock<Result<Client, reqwest::Error>> = LazyLock::new(|| {
    // An error says that there is one already.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder()
        .redirect(Policy::none())
        // A token never goes through a proxy from the environment.
        .no_proxy()
        .timeout(ANSWER_TIME)
        .build()
});

pub(crate) struct Cloudflare {
    base: String,
    /// By the hash of the token, which is what Cloudflare counts for.
    paces: Mutex<HashMap<[u8; 32], Pace>>,
}

impl Default for Cloudflare {
    fn default() -> Self {
        Self::at(BASE.to_owned())
    }
}

impl Cloudflare {
    fn at(base: String) -> Self {
        Self {
            base,
            paces: Mutex::default(),
        }
    }

    /// A fake on this machine, for tests. It takes a port only, so that no setting and no
    /// mistake can send a token anywhere else.
    pub(crate) fn on_localhost(port: u16) -> Self {
        Self::at(format!("http://127.0.0.1:{port}/client/v4"))
    }

    pub(crate) fn with<'a>(&'a self, token: &'a str) -> Api<'a> {
        Api {
            cloudflare: self,
            token,
        }
    }
}

/// Requests with one token.
pub(crate) struct Api<'a> {
    cloudflare: &'a Cloudflare,
    token: &'a str,
}

impl Api<'_> {
    fn url(&self, path: &[&str], query: &[(&str, &str)]) -> Result<Url, Fault> {
        let mut url = Url::parse(&self.cloudflare.base).map_err(|_| Fault::Unreachable)?;
        url.path_segments_mut()
            .map_err(|()| Fault::Unreachable)?
            .extend(path);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }

    /// Waits for the turn of the token, unless that takes long.
    async fn turn(&self) -> Result<(), Fault> {
        let key: [u8; 32] = Sha256::digest(self.token).into();
        loop {
            let taken = self
                .cloudflare
                .paces
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(key)
                .or_default()
                .take(Instant::now());
            match taken {
                Ok(()) => return Ok(()),
                Err(wait) if wait <= SIT_OUT => tokio::time::sleep(wait).await,
                Err(wait) => return Err(Fault::Busy(wait)),
            }
        }
    }

    fn keep_quiet(&self, wait: Duration) {
        let key: [u8; 32] = Sha256::digest(self.token).into();
        self.cloudflare
            .paces
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key)
            .or_default()
            .quiet = Some(Instant::now() + wait);
    }

    async fn send(
        &self,
        method: Method,
        url: Url,
        body: Option<&Value>,
    ) -> Result<Envelope, Fault> {
        let client = CLIENT.as_ref().map_err(|_| Fault::Unreachable)?;
        let mut header =
            HeaderValue::from_str(&format!("Bearer {}", self.token)).map_err(|_| Fault::Refused)?;
        header.set_sensitive(true);
        let mut waits = 0;
        let mut answer = loop {
            self.turn().await?;
            let mut request = client
                .request(method.clone(), url.clone())
                .header(AUTHORIZATION, header.clone());
            if let Some(body) = body {
                request = request
                    .header("content-type", "application/json")
                    .body(body.to_string());
            }
            let answer = request.send().await.map_err(|_| Fault::Unreachable)?;
            if answer.status() != StatusCode::TOO_MANY_REQUESTS {
                break answer;
            }
            let wait = answer
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok()?.parse().ok())
                .map_or(UNSAID_WAIT, Duration::from_secs);
            self.keep_quiet(wait);
            waits += 1;
            if waits > 2 {
                return Err(Fault::Busy(wait));
            }
        };
        let status = answer.status();
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return Err(Fault::Refused);
        }
        if status.is_redirection() || status.is_server_error() {
            return Err(Fault::Unreachable);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = answer.chunk().await.map_err(|_| Fault::Unreachable)? {
            if bytes.len() + chunk.len() > MOST_ANSWER_BYTES {
                return Err(Fault::Unreachable);
            }
            bytes.extend_from_slice(&chunk);
        }
        let envelope: Option<Envelope> = serde_json::from_slice(&bytes).ok();
        match envelope {
            Some(envelope) if status.is_success() && envelope.success => Ok(envelope),
            envelope => {
                let codes: Vec<i64> = envelope
                    .and_then(|envelope| envelope.errors)
                    .unwrap_or_default()
                    .iter()
                    .map(|error| error.code)
                    .collect();
                if status == StatusCode::NOT_FOUND || codes.contains(&NO_RECORD) {
                    Err(Fault::Gone)
                } else if status.is_success() && codes.is_empty() {
                    Err(Fault::Unreachable)
                } else {
                    Err(Fault::Rejected(codes))
                }
            }
        }
    }

    async fn get<T: DeserializeOwned>(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
    ) -> Result<T, Fault> {
        let envelope = self.send(Method::GET, self.url(path, query)?, None).await?;
        read(envelope.result)
    }

    /// Whether a token that a person set up is in use. Not for account tokens.
    pub(crate) async fn active(&self) -> Result<bool, Fault> {
        #[derive(Deserialize)]
        struct Verified {
            status: String,
        }
        let verified: Verified = self.get(&["user", "tokens", "verify"], &[]).await?;
        Ok(verified.status == "active")
    }

    /// Whether the token may read this.
    pub(crate) async fn may_read(&self, path: &[&str]) -> Result<bool, Fault> {
        match self.send(Method::GET, self.url(path, &[])?, None).await {
            Ok(_) => Ok(true),
            Err(Fault::Refused | Fault::Gone | Fault::Rejected(_)) => Ok(false),
            Err(fault) => Err(fault),
        }
    }

    pub(crate) async fn zones(&self) -> Result<Vec<Zone>, Fault> {
        let mut all = Vec::new();
        for page in 1..=MOST_ZONE_PAGES {
            let page_text = page.to_string();
            let query = [("page", page_text.as_str()), ("per_page", "50")];
            let envelope = self
                .send(Method::GET, self.url(&["zones"], &query)?, None)
                .await?;
            let pages = envelope.result_info.map_or(0, |info| info.total_pages);
            all.extend(read::<Vec<Zone>>(envelope.result)?);
            if page >= pages {
                break;
            }
        }
        Ok(all)
    }

    /// The records that one filter finds, such as `name.exact` or `comment.exact`.
    pub(crate) async fn records(
        &self,
        zone: &str,
        filter: &str,
        value: &str,
    ) -> Result<Vec<Record>, Fault> {
        let query = [(filter, value), ("per_page", "100")];
        self.get(&["zones", zone, "dns_records"], &query).await
    }

    pub(crate) async fn record(&self, zone: &str, id: &str) -> Result<Record, Fault> {
        self.get(&["zones", zone, "dns_records", id], &[]).await
    }

    pub(crate) async fn create(&self, zone: &str, wanted: &Wanted<'_>) -> Result<Record, Fault> {
        let url = self.url(&["zones", zone, "dns_records"], &[])?;
        let envelope = self.send(Method::POST, url, Some(&wanted.body())).await?;
        read(envelope.result)
    }

    pub(crate) async fn update(
        &self,
        zone: &str,
        id: &str,
        wanted: &Wanted<'_>,
    ) -> Result<(), Fault> {
        let url = self.url(&["zones", zone, "dns_records", id], &[])?;
        self.send(Method::PATCH, url, Some(&wanted.body())).await?;
        Ok(())
    }

    pub(crate) async fn delete(&self, zone: &str, id: &str) -> Result<(), Fault> {
        let url = self.url(&["zones", zone, "dns_records", id], &[])?;
        self.send(Method::DELETE, url, None).await?;
        Ok(())
    }
}

fn read<T: DeserializeOwned>(result: Value) -> Result<T, Fault> {
    serde_json::from_value(result).map_err(|_| Fault::Unreachable)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::{MOST_REQUESTS, Pace, WINDOW};

    #[test]
    fn a_token_waits_when_it_has_used_its_requests_or_was_told_to() {
        let start = Instant::now();
        let mut pace = Pace::default();
        for _ in 0..MOST_REQUESTS {
            assert_eq!(pace.take(start), Ok(()));
        }
        let later = start + Duration::from_secs(100);
        assert_eq!(pace.take(later), Err(WINDOW - Duration::from_secs(100)));
        assert_eq!(pace.take(start + WINDOW), Ok(()));
        pace.quiet = Some(start + WINDOW + Duration::from_secs(30));
        assert_eq!(pace.take(start + WINDOW), Err(Duration::from_secs(30)));
    }
}
