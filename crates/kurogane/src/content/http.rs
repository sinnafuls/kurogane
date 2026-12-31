//! Requests to the API of a source: paced to its limits, without redirects or proxies, with
//! a bound on every answer.

use std::{
    collections::VecDeque,
    sync::{LazyLock, Mutex, PoisonError},
    time::Duration,
};

use reqwest::{
    Client, Method, StatusCode,
    header::{CONTENT_TYPE, HeaderMap, RETRY_AFTER},
    redirect::Policy,
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::time::Instant;
use url::Url;

use super::{Fault, Key};

const ANSWER_TIME: Duration = Duration::from_secs(20);
/// The list of files of a large FTB pack is about 6 MiB.
const MOST_ANSWER_BYTES: usize = 32 * 1024 * 1024;
/// A longer wait is not sat through.
const SIT_OUT: Duration = Duration::from_secs(5);
/// How long a `429` that names no time keeps a source quiet.
const UNSAID_WAIT: Duration = Duration::from_secs(60);
pub(super) const USER_AGENT: &str = concat!(
    "kurogane/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/sinnafuls/kurogane)"
);

/// Nothing is followed and no proxy from the environment is used, so that a key goes only
/// where the request was sent.
pub(super) fn builder() -> reqwest::ClientBuilder {
    // An error says that there is one already.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
}

static CLIENT: LazyLock<Result<Client, reqwest::Error>> =
    LazyLock::new(|| builder().timeout(ANSWER_TIME).build());

/// When requests were made, and until when none may be.
#[derive(Default)]
pub(super) struct Pace {
    made: VecDeque<Instant>,
    quiet: Option<Instant>,
}

impl Pace {
    /// Counts a request now, or says how long it has to wait.
    pub(super) fn take(
        &mut self,
        now: Instant,
        most: usize,
        window: Duration,
    ) -> Result<(), Duration> {
        if let Some(until) = self.quiet.filter(|until| *until > now) {
            return Err(until - now);
        }
        while self.made.front().is_some_and(|at| now >= *at + window) {
            self.made.pop_front();
        }
        match self.made.front() {
            Some(first) if self.made.len() >= most => Err(*first + window - now),
            _ => {
                self.made.push_back(now);
                Ok(())
            }
        }
    }

    /// Whether there is nothing left to remember.
    pub(super) fn idle(&self, now: Instant, window: Duration) -> bool {
        self.made.back().is_none_or(|at| now >= *at + window)
    }
}

/// The API of one source.
pub(super) struct Api {
    base: String,
    most: usize,
    window: Duration,
    /// How large an answer may be.
    most_bytes: usize,
    pace: Mutex<Pace>,
}

impl Api {
    pub(super) fn new(base: String, most: usize, window: Duration) -> Self {
        Self {
            base,
            most,
            window,
            most_bytes: MOST_ANSWER_BYTES,
            pace: Mutex::default(),
        }
    }

    pub(super) fn bounded(mut self, most_bytes: usize) -> Self {
        self.most_bytes = most_bytes;
        self
    }

    /// Takes a turn for a request made elsewhere, waiting up to `patience` for one.
    pub(super) async fn turn_within(&self, patience: Duration) -> Result<(), Fault> {
        loop {
            let taken = self.pace().take(Instant::now(), self.most, self.window);
            match taken {
                Ok(()) => return Ok(()),
                Err(wait) if wait <= patience => tokio::time::sleep(wait).await,
                Err(wait) => return Err(Fault::Busy(wait)),
            }
        }
    }

    /// Makes no request for as long as this answer asks, and gives that time.
    pub(super) fn hush(&self, headers: &HeaderMap) -> Duration {
        let wait = asked(headers);
        self.pace().quiet = Some(Instant::now() + wait);
        wait
    }

    fn pace(&self) -> std::sync::MutexGuard<'_, Pace> {
        self.pace.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Requests to one source, with its key if it has one.
pub(super) struct Call<'a> {
    pub api: &'a Api,
    pub key: Option<&'a Key>,
}

/// How long a `429` asks to be left alone.
fn asked(headers: &HeaderMap) -> Duration {
    let seconds = |name: &str| headers.get(name)?.to_str().ok()?.parse::<u64>().ok();
    seconds(RETRY_AFTER.as_str())
        .or_else(|| seconds("x-ratelimit-reset"))
        .map_or(UNSAID_WAIT, |seconds| {
            Duration::from_secs(seconds.clamp(1, 3600))
        })
}

impl Call<'_> {
    fn url(&self, path: &[&str], query: &[(&str, &str)]) -> Result<Url, Fault> {
        let mut url = Url::parse(&self.api.base).map_err(|_| Fault::Unreachable)?;
        url.path_segments_mut()
            .map_err(|()| Fault::Unreachable)?
            .extend(path);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }

    async fn send<T: DeserializeOwned>(
        &self,
        method: Method,
        url: Url,
        body: Option<&Value>,
    ) -> Result<T, Fault> {
        let client = CLIENT.as_ref().map_err(|_| Fault::Unreachable)?;
        let mut waited = false;
        let mut answer = loop {
            self.api.turn_within(SIT_OUT).await?;
            let mut request = client.request(method.clone(), url.clone());
            if let Some((name, value)) = self.key {
                request = request.header(name.clone(), value.clone());
            }
            if let Some(body) = body {
                request = request
                    .header(CONTENT_TYPE, "application/json")
                    .body(body.to_string());
            }
            let answer = request.send().await.map_err(|_| Fault::Unreachable)?;
            // A server that is down may say when to come back as well.
            let unavailable = answer.status() == StatusCode::SERVICE_UNAVAILABLE
                && answer.headers().contains_key(RETRY_AFTER);
            if answer.status() != StatusCode::TOO_MANY_REQUESTS && !unavailable {
                break answer;
            }
            let wait = self.api.hush(answer.headers());
            if waited || wait > SIT_OUT {
                return Err(Fault::Busy(wait));
            }
            waited = true;
        };
        match answer.status() {
            status if status.is_success() => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(Fault::Refused),
            StatusCode::NOT_FOUND => return Err(Fault::Gone),
            _ => return Err(Fault::Unreachable),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = answer.chunk().await.map_err(|_| Fault::Unreachable)? {
            if bytes.len() + chunk.len() > self.api.most_bytes {
                return Err(Fault::Unreachable);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| Fault::Unreachable)
    }

    pub(super) async fn get<T: DeserializeOwned>(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
    ) -> Result<T, Fault> {
        self.send(Method::GET, self.url(path, query)?, None).await
    }

    pub(super) async fn post<T: DeserializeOwned>(
        &self,
        path: &[&str],
        body: &Value,
    ) -> Result<T, Fault> {
        self.send(Method::POST, self.url(path, &[])?, Some(body))
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::Pace;

    #[test]
    fn a_source_waits_when_its_requests_are_used_up_or_it_asked_to() {
        let (start, window) = (Instant::now(), Duration::from_secs(5));
        let mut pace = Pace::default();
        for _ in 0..20 {
            assert_eq!(pace.take(start, 20, window), Ok(()));
        }
        let later = start + Duration::from_secs(2);
        assert_eq!(pace.take(later, 20, window), Err(Duration::from_secs(3)));
        assert_eq!(pace.take(start + window, 20, window), Ok(()));
        pace.quiet = Some(start + window + Duration::from_secs(30));
        assert_eq!(
            pace.take(start + window, 20, window),
            Err(Duration::from_secs(30))
        );
    }
}
