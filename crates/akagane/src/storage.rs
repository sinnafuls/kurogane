//! Sending to and fetching from S3-like storage, at addresses the panel signed. Whoever set
//! the storage up chose where they lead, so each is checked before it is connected to. An
//! address is as good as a key: it is in no error and no log.

use std::{
    error::Error,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use kurogane_core::address::is_public;
use kurogane_proto::v1::BackupUrl;
use prost::bytes::Bytes;
use reqwest::{
    Client, Response, Url,
    dns::{Addrs, Name, Resolve, Resolving},
    header::ETAG,
    redirect::Policy,
};

const CONNECT_TIME: Duration = Duration::from_secs(15);
/// For a part of 64 MiB, so that a line of 1 Mbit/s is fast enough.
pub const PUT_TIME: Duration = Duration::from_secs(15 * 60);
/// How long a download may be silent.
const SILENCE: Duration = Duration::from_secs(60);
const MAX_ETAG_BYTES: usize = 256;

/// Why the storage did not do it, for people to read.
#[derive(Debug)]
pub struct Failure {
    pub text: String,
    /// Another try would end the same way.
    pub for_good: bool,
}

impl Failure {
    pub fn for_good(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            for_good: true,
        }
    }

    pub fn passing(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            for_good: false,
        }
    }
}

impl From<reqwest::Error> for Failure {
    fn from(error: reqwest::Error) -> Self {
        let error = error.without_url();
        let mut text = format!("The storage could not be reached: {error}");
        let mut cause = error.source();
        while let Some(at) = cause {
            text.push_str(&format!(": {at}"));
            cause = at.source();
        }
        Self::passing(text)
    }
}

/// Answers every name with the addresses that were checked.
struct Checked(Vec<SocketAddr>);

impl Resolve for Checked {
    fn resolve(&self, _: Name) -> Resolving {
        let addresses: Addrs = Box::new(self.0.clone().into_iter());
        Box::pin(std::future::ready(Ok(addresses)))
    }
}

/// An address that may be connected to, with a client that connects nowhere else.
#[derive(Debug)]
struct Reached {
    url: Url,
    client: Client,
}

async fn reach(given: &BackupUrl) -> Result<Reached, Failure> {
    let unusable = || Failure::for_good("The address of the storage is not one that can be used");
    let private = || Failure::for_good("The storage is at an address that is not public");
    let url = Url::parse(&given.url).map_err(|_| unusable())?;
    match url.scheme() {
        "https" => {}
        "http" if given.private_allowed => {}
        _ => return Err(Failure::for_good("The address of the storage is not https")),
    }
    let host = url.host_str().ok_or_else(unusable)?;
    let port = url.port_or_known_default().ok_or_else(unusable)?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let mut addresses = if let Ok(address) = bare.parse::<IpAddr>() {
        vec![SocketAddr::new(address, port)]
    } else {
        tokio::time::timeout(CONNECT_TIME, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| Failure::passing("The name of the storage was not found in time"))?
            .map_err(|e| Failure::passing(format!("The name of the storage was not found: {e}")))?
            .collect()
    };
    if !given.private_allowed {
        addresses.retain(|address| is_public(address.ip()));
        if addresses.is_empty() {
            return Err(private());
        }
    }
    // An error says that there is one already.
    // As in `identity`, ring is the workspace's provider.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .dns_resolver(Arc::new(Checked(addresses)))
        .redirect(Policy::none())
        .no_proxy()
        .connect_timeout(CONNECT_TIME)
        .build()?;
    Ok(Reached { url, client })
}

fn accepted(response: Response) -> Result<Response, Failure> {
    let status = response.status();
    if status.is_success() {
        Ok(response)
    } else {
        Err(Failure::passing(format!("The storage answered {status}")))
    }
}

/// Sends one part, and gives what the storage calls it.
pub async fn put(given: &BackupUrl, part: Bytes) -> Result<String, Failure> {
    let Reached { url, client } = reach(given).await?;
    let request = client.put(url).timeout(PUT_TIME).body(part);
    let response = accepted(request.send().await?)?;
    response
        .headers()
        .get(ETAG)
        .and_then(|tag| tag.to_str().ok())
        .filter(|tag| !tag.is_empty() && tag.len() <= MAX_ETAG_BYTES)
        .map(str::to_owned)
        .ok_or_else(|| Failure::passing("The storage did not name the part it was sent"))
}

/// An object on its way here.
#[derive(Debug)]
pub struct Object(Response);

impl Object {
    pub async fn next(&mut self) -> Result<Option<Bytes>, Failure> {
        match tokio::time::timeout(SILENCE, self.0.chunk()).await {
            Ok(chunk) => Ok(chunk?),
            Err(_) => Err(Failure::passing("The storage stopped sending the backup")),
        }
    }
}

pub async fn get(given: &BackupUrl) -> Result<Object, Failure> {
    let Reached { url, client } = reach(given).await?;
    let answer = tokio::time::timeout(SILENCE, client.get(url).send())
        .await
        .map_err(|_| Failure::passing("The storage did not answer"))??;
    Ok(Object(accepted(answer)?))
}

#[cfg(test)]
mod tests {
    use kurogane_proto::v1::BackupUrl;
    use prost::bytes::Bytes;
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::TcpListener,
    };

    use super::{get, put};

    fn address(url: &str, private_allowed: bool) -> BackupUrl {
        BackupUrl {
            id: String::new(),
            url: url.into(),
            private_allowed,
        }
    }

    #[tokio::test]
    async fn refuses_what_is_not_https_or_not_public() {
        for (url, why) in [
            ("https://127.0.0.1/x?Signature=secret", "not public"),
            ("https://[::1]/x?Signature=secret", "not public"),
            ("https://[::ffff:10.0.0.1]/x?Signature=secret", "not public"),
            ("https://2130706433/x?Signature=secret", "not public"),
            ("https://169.254.169.254/x?Signature=secret", "not public"),
            ("https://localhost/x?Signature=secret", "not public"),
            ("http://1.1.1.1/x?Signature=secret", "not https"),
            ("file:///etc/passwd?Signature=secret", "not https"),
            ("nonsense?Signature=secret", "can be used"),
        ] {
            let failure = get(&address(url, false)).await.expect_err(url);
            assert!(failure.for_good, "{url}");
            assert!(failure.text.contains(why), "{url}: {}", failure.text);
            assert!(!failure.text.contains("secret"), "{url}");
        }
        // Neither does an admin's lead to a file.
        assert!(get(&address("file:///etc/passwd", true)).await.is_err());
    }

    #[tokio::test]
    async fn follows_no_redirect_and_keeps_the_address_to_itself() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
        let local = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            let mut asked = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut head = vec![0; 4096];
                let read = stream.read(&mut head).await.expect("read");
                head.truncate(read);
                asked.push(String::from_utf8_lossy(&head).into_owned());
                let answer = "HTTP/1.1 302 Found\r\nLocation: /again\r\n\
                              Content-Length: 0\r\nConnection: close\r\n\r\n";
                stream.write_all(answer.as_bytes()).await.expect("write");
            }
            (listener, asked)
        });
        let given = address(&format!("http://{local}/x?Signature=secret"), true);
        let got = get(&given).await.expect_err("a redirect");
        assert!(got.text.contains("302"), "{}", got.text);
        let sent = put(&given, Bytes::from_static(b"x")).await;
        assert!(sent.expect_err("a redirect").text.contains("302"));
        let (listener, asked) = server.await.expect("server");
        assert!(asked.iter().all(|head| !head.contains("again")));
        drop(listener);
        // Nobody listens there any more.
        let gone = get(&given).await.expect_err("gone");
        assert!(!gone.for_good);
        assert!(!gone.text.contains("secret"), "{}", gone.text);
    }
}
