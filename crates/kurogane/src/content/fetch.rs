//! One file into memory: every hop over `https` to a host on the list, no larger than it may
//! be, and with the hashes it has to have.

use std::{sync::LazyLock, time::Duration};

use reqwest::{
    Client,
    header::{HeaderValue, LOCATION},
};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use url::Url;

use super::{Hash, Sources, curseforge, http};

const MOST_HOPS: usize = 5;
const WHOLE_TIME: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum FetchFault {
    #[error("The file is on a host that files are not taken from.")]
    Host,
    #[error("The file is larger than it may be.")]
    TooLarge,
    #[error("The file is not the one that was published: its hash differs.")]
    Hash,
    #[error("The file could not be downloaded.")]
    Unreachable,
}

static CLIENT: LazyLock<Result<Client, reqwest::Error>> = LazyLock::new(|| {
    http::builder()
        .read_timeout(Duration::from_secs(30))
        .timeout(WHOLE_TIME)
        .build()
});

/// Whether `host` is one of `hosts`, where `*.example.com` is any name below it.
fn listed(host: &str, hosts: &[&str]) -> bool {
    hosts.iter().any(|allowed| match allowed.strip_prefix('*') {
        Some(suffix) if suffix.starts_with('.') => host.ends_with(suffix),
        _ => host == *allowed,
    })
}

fn matches(bytes: &[u8], hash: &Hash) -> bool {
    fn is<D: Digest>(bytes: &[u8], hex: &str) -> bool {
        let digest = D::digest(bytes);
        hex.len() == digest.len() * 2
            && digest.iter().enumerate().all(|(i, byte)| {
                hex.get(2 * i..2 * i + 2)
                    .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                    == Some(*byte)
            })
    }
    match hash {
        Hash::Sha1(hex) => is::<Sha1>(bytes, hex),
        Hash::Sha256(hex) => is::<Sha256>(bytes, hex),
        Hash::Sha512(hex) => is::<Sha512>(bytes, hex),
    }
}

impl Sources {
    fn allows(&self, url: &Url, hosts: &[&str]) -> bool {
        if !url.username().is_empty() || url.password().is_some() {
            return false;
        }
        match self.local {
            // Only a test has a port here.
            Some(port) if url.scheme() == "http" => {
                url.host_str() == Some("127.0.0.1") && url.port() == Some(port)
            }
            _ => {
                url.scheme() == "https"
                    && url.port().is_none()
                    && url.host_str().is_some_and(|host| listed(host, hosts))
            }
        }
    }

    fn takes_key(&self, url: &Url) -> bool {
        curseforge::key_from(url.as_str()).is_some()
            || (self.local.is_some() && url.host_str() == Some("127.0.0.1"))
    }

    /// An icon of one of the sources, of at most `max_bytes`.
    pub(crate) async fn icon(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, FetchFault> {
        self.fetch(url, super::ICON_HOSTS, max_bytes, &[], None)
            .await
    }

    /// Reads the file at `url`. `key` is CurseForge's, goes only to its download host and
    /// is dropped at the first redirect that leads elsewhere.
    pub async fn fetch(
        &self,
        url: &str,
        hosts: &[&str],
        max_bytes: u64,
        hashes: &[Hash],
        mut key: Option<HeaderValue>,
    ) -> Result<Vec<u8>, FetchFault> {
        let client = CLIENT.as_ref().map_err(|_| FetchFault::Unreachable)?;
        let mut url = Url::parse(url).map_err(|_| FetchFault::Host)?;
        for _ in 0..=MOST_HOPS {
            if !self.allows(&url, hosts) {
                return Err(FetchFault::Host);
            }
            if !self.takes_key(&url) {
                key = None;
            }
            let mut request = client.get(url.clone());
            if let Some(key) = &key {
                request = request.header("x-api-key", key.clone());
            }
            let mut answer = request
                .send()
                .await
                .map_err(|_| FetchFault::Unreachable)?;
            if answer.status().is_redirection() {
                let to = answer
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or(FetchFault::Unreachable)?;
                url = url.join(to).map_err(|_| FetchFault::Unreachable)?;
                continue;
            }
            if !answer.status().is_success() {
                return Err(FetchFault::Unreachable);
            }
            if answer.content_length().is_some_and(|size| size > max_bytes) {
                return Err(FetchFault::TooLarge);
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = answer
                .chunk()
                .await
                .map_err(|_| FetchFault::Unreachable)?
            {
                if (bytes.len() + chunk.len()) as u64 > max_bytes {
                    return Err(FetchFault::TooLarge);
                }
                bytes.extend_from_slice(&chunk);
            }
            if !hashes.iter().all(|hash| matches(&bytes, hash)) {
                return Err(FetchFault::Hash);
            }
            return Ok(bytes);
        }
        Err(FetchFault::Unreachable)
    }
}
