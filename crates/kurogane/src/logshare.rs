//! Sends a log to mclo.gs, and counts what each person shares.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
    time::{Duration, Instant},
};

use anyhow::Context;
use reqwest::{Client, redirect::Policy};
use serde::Deserialize;
use uuid::Uuid;

const ADDRESS: &str = "https://api.mclo.gs";
const ANSWER_TIME: Duration = Duration::from_secs(30);
const WINDOW: Duration = Duration::from_secs(60 * 60);
const PER_WINDOW: usize = 10;

static CLIENT: LazyLock<Result<Client, reqwest::Error>> = LazyLock::new(|| {
    // An error says that there is one already.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder()
        .redirect(Policy::none())
        .timeout(ANSWER_TIME)
        .build()
});

pub(crate) struct Sharing {
    base: String,
    made: Mutex<HashMap<Uuid, Vec<Instant>>>,
}

impl Default for Sharing {
    fn default() -> Self {
        Self {
            base: ADDRESS.to_owned(),
            made: Mutex::default(),
        }
    }
}

#[derive(Deserialize)]
struct Answer {
    success: bool,
    url: Option<String>,
}

impl Sharing {
    /// Only tests call this.
    pub(crate) fn on_localhost(port: u16) -> Self {
        Self {
            base: format!("http://127.0.0.1:{port}"),
            ..Self::default()
        }
    }

    /// Counts one more. At the limit the error is the seconds to wait.
    pub(crate) fn take(&self, user: Uuid, now: Instant) -> Result<(), u64> {
        let mut made = self.made.lock().unwrap_or_else(PoisonError::into_inner);
        made.retain(|_, times| {
            times.retain(|at| now.saturating_duration_since(*at) < WINDOW);
            !times.is_empty()
        });
        let times = made.entry(user).or_default();
        if times.len() >= PER_WINDOW {
            let oldest = times.first().copied().unwrap_or(now);
            let wait = WINDOW.saturating_sub(now.saturating_duration_since(oldest));
            return Err(wait.as_secs().max(1));
        }
        times.push(now);
        Ok(())
    }

    /// The address of the shared log. Neither the log nor an answer goes into an error.
    pub(crate) async fn send(&self, content: &str) -> anyhow::Result<String> {
        let client = CLIENT.as_ref().context("no HTTP client")?;
        let body = serde_json::json!({ "content": content, "source": "kurogane" });
        let response = client
            .post(format!("{}/1/log", self.base))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await?
            .error_for_status()?;
        let answer: Answer = serde_json::from_slice(&response.bytes().await?)?;
        answer
            .url
            .filter(|url| answer.success && url.starts_with("https://") && url.len() <= 200)
            .context("the answer has no address")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_in_an_hour() {
        let sharing = Sharing::default();
        let (user, now) = (Uuid::from_u128(1), Instant::now());
        for _ in 0..PER_WINDOW {
            assert_eq!(sharing.take(user, now), Ok(()));
        }
        assert_eq!(sharing.take(user, now), Err(3600));
        assert_eq!(sharing.take(Uuid::from_u128(2), now), Ok(()));
        assert_eq!(sharing.take(user, now + WINDOW), Ok(()));
    }
}
