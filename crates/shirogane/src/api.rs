//! Requests to the panel: where it may be, how the key is sent, and what a refusal says.

use std::{fmt, time::Duration};

use anyhow::{Context, bail};
use kurogane_core::{FieldError, api::Page};
use reqwest::{
    Client, Method, RequestBuilder, Response, StatusCode, Url,
    header::{AUTHORIZATION, HeaderValue, LOCATION},
    redirect,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::text;

/// What every API key starts with.
pub const KEY_PREFIX: &str = "kg_";

/// The panel's address, checked: the key is only sent encrypted, or to this machine.
pub fn address(text: &str) -> anyhow::Result<Url> {
    let text = text.trim().trim_end_matches('/');
    let full = if text.contains("://") {
        format!("{text}/")
    } else {
        format!("https://{text}/")
    };
    // The text is not repeated: it may hold a password.
    let url = Url::parse(&full).context("that is not an address of a panel")?;
    if !url.username().is_empty() || url.password().is_some() {
        bail!("leave user names and passwords out of the panel's address");
    }
    if url.query().is_some() || url.fragment().is_some() {
        bail!("the panel's address has no `?` or `#` part");
    }
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    match url.scheme() {
        "https" => Ok(url),
        "http" if local => Ok(url),
        "http" => bail!(
            "http:// would send the key unencrypted; use https://, which only localhost, \
             127.0.0.1 and ::1 may do without"
        ),
        _ => bail!("the panel's address starts with https://"),
    }
}

/// What the panel answered when it did not do what was asked.
#[derive(Debug)]
pub struct Refused {
    pub status: StatusCode,
    message: String,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refused {}

/// The parts of a problem document that are shown. The code stays text, so that one from a
/// newer panel is shown too.
#[derive(Default, Deserialize)]
pub struct Problem {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub errors: Vec<FieldError>,
}

impl Problem {
    pub fn message(&self) -> String {
        let mut message = text::clean(&self.detail);
        for error in &self.errors {
            let field = text::clean(&error.field);
            message.push_str(&format!("\n  {field}: {}", text::clean(&error.message)));
        }
        message
    }
}

/// Whether trying again later may succeed.
pub fn is_passing(error: &anyhow::Error) -> bool {
    match error.downcast_ref::<Refused>() {
        Some(refused) => {
            refused.status == StatusCode::TOO_MANY_REQUESTS || refused.status.is_server_error()
        }
        None => error.downcast_ref::<reqwest::Error>().is_some(),
    }
}

/// A panel and the key for it. It has no `Debug`, so that the key cannot be printed with it.
pub struct Panel {
    pub url: Url,
    key: String,
    authorization: HeaderValue,
    http: Client,
}

impl Panel {
    pub fn new(address: &str, key: &str) -> anyhow::Result<Self> {
        let url = self::address(address)?;
        let key = key.trim().to_owned();
        if !key.starts_with(KEY_PREFIX) || !key.chars().all(|c| c.is_ascii_graphic()) {
            bail!("that is not an API key: one starts with {KEY_PREFIX}");
        }
        let mut authorization = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| anyhow::anyhow!("that is not an API key"))?;
        authorization.set_sensitive(true);
        // rustls deprecates ring for lacking post-quantum key exchange. It is the workspace's
        // provider. Installing it fails only when one is installed already.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut builder = Client::builder()
            .user_agent(concat!("shirogane/", env!("CARGO_PKG_VERSION")))
            // A redirect could take the key somewhere else.
            .redirect(redirect::Policy::none())
            // The console's upgrade is HTTP/1.
            .http1_only()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60));
        if url.scheme() == "http" {
            // A proxy from the environment would get the key unencrypted.
            builder = builder.no_proxy();
        }
        Ok(Self {
            url,
            key,
            authorization,
            http: builder.build()?,
        })
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    /// A request for `path` under `/api/v1/`.
    pub fn request(&self, method: Method, path: &str) -> anyhow::Result<RequestBuilder> {
        let url = self.url.join(&format!("api/v1/{path}"))?;
        Ok(self
            .http
            .request(method, url)
            .header(AUTHORIZATION, self.authorization.clone()))
    }

    /// Sends a request. Anything but success, or a switch to a WebSocket, is an error.
    pub async fn send(&self, request: RequestBuilder) -> anyhow::Result<Response> {
        let response = request
            .send()
            .await
            .with_context(|| format!("could not reach {}", self.url))?;
        let status = response.status();
        if status.is_success() || status == StatusCode::SWITCHING_PROTOCOLS {
            return Ok(response);
        }
        let message = if status.is_redirection() {
            let to = response.headers().get(LOCATION);
            let to = to.and_then(|to| to.to_str().ok()).unwrap_or("elsewhere");
            format!(
                "the panel answered with a redirect to {}, which is not followed; sign in with \
                 the panel's real address",
                text::clean(to)
            )
        } else {
            let body = response.bytes().await.unwrap_or_default();
            let problem: Problem = serde_json::from_slice(&body).unwrap_or_default();
            let mut message = problem.message();
            if message.is_empty() {
                message = "the panel refused the request".into();
            }
            let mut code = text::clean(&problem.code);
            if !code.is_empty() {
                code.insert(0, ' ');
            }
            format!("{message} (HTTP {}{code})", status.as_u16())
        };
        // A panel, or what stands in front of it, may echo what it was sent.
        let message = message.replace(&self.key, "[key]");
        Err(Refused { status, message }.into())
    }

    async fn read<T: DeserializeOwned>(&self, request: RequestBuilder) -> anyhow::Result<T> {
        let body = self.send(request).await?.bytes().await?;
        serde_json::from_slice(&body)
            .context("the panel's answer is not what was expected; is it a newer version?")
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> anyhow::Result<T> {
        self.read(self.request(Method::GET, path)?).await
    }

    /// The request for a `POST` of a JSON body.
    pub fn posting(&self, path: &str, body: &impl Serialize) -> anyhow::Result<RequestBuilder> {
        Ok(self
            .request(Method::POST, path)?
            .header("content-type", "application/json")
            .body(serde_json::to_vec(body)?))
    }

    pub async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> anyhow::Result<T> {
        self.read(self.posting(path, body)?).await
    }

    /// Every item of a list, page after page.
    pub async fn all<T: DeserializeOwned>(&self, path: &str) -> anyhow::Result<Vec<T>> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            // Only for its encoding of the query.
            let mut url = self.url.join(path)?;
            url.query_pairs_mut().append_pair("limit", "100");
            if let Some(cursor) = &cursor {
                url.query_pairs_mut().append_pair("cursor", cursor);
            }
            let query = url.query().unwrap_or_default();
            let page: Page<T> = self.get(&format!("{path}?{query}")).await?;
            items.extend(page.items);
            match page.next_cursor {
                None => return Ok(items),
                Some(next) if Some(&next) != cursor.as_ref() => cursor = Some(next),
                Some(_) => bail!("the panel gave the same page twice"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::{Panel, address};

    #[test]
    fn http_is_for_this_machine_only() {
        for good in [
            "https://panel.example.com",
            "panel.example.com/",
            "http://localhost:8080",
            "http://LOCALHOST",
            "http://127.0.0.1:8080/",
            "http://[::1]:8080",
        ] {
            address(good).unwrap_or_else(|error| panic!("{good}: {error}"));
        }
        for bad in [
            "http://panel.example.com",
            "http://localhost.example.com",
            "http://127.0.0.2",
            "http://192.168.1.2",
            "http://[::2]",
            "http://localhost@example.com",
            "https://user:password@example.com",
            "https://example.com/?key=1",
            "ftp://localhost",
            "",
        ] {
            assert!(address(bad).is_err(), "{bad} was accepted");
        }
        assert_eq!(
            address("panel.example.com").expect("good").as_str(),
            "https://panel.example.com/"
        );
    }

    /// Answers one request with `response` and returns what was asked.
    async fn answer(listener: TcpListener, response: String) -> String {
        let (mut stream, _) = listener.accept().await.expect("accepts");
        let mut request = vec![0; 4096];
        let read = stream.read(&mut request).await.expect("reads");
        stream.write_all(response.as_bytes()).await.expect("writes");
        String::from_utf8_lossy(&request[..read]).into_owned()
    }

    #[tokio::test]
    async fn a_redirect_is_not_followed_and_the_key_is_not_shown() {
        let panel = TcpListener::bind("127.0.0.1:0").await.expect("binds");
        let elsewhere = TcpListener::bind("127.0.0.1:0").await.expect("binds");
        let location = format!(
            "http://{}/kg_secret",
            elsewhere.local_addr().expect("has one")
        );
        let url = format!("http://{}", panel.local_addr().expect("has one"));
        let served = tokio::spawn(answer(
            panel,
            format!("HTTP/1.1 302 Found\r\nlocation: {location}\r\ncontent-length: 0\r\n\r\n"),
        ));
        let client = Panel::new(&url, "kg_secret").expect("good");
        let error = client
            .get::<serde_json::Value>("servers")
            .await
            .expect_err("refused");
        assert!(error.to_string().contains("redirect"), "{error}");
        assert!(!format!("{error:#}").contains("kg_secret"), "{error:#}");
        let asked = served.await.expect("served");
        assert!(asked.contains("authorization: Bearer kg_secret"), "{asked}");
        let followed =
            tokio::time::timeout(std::time::Duration::from_millis(200), elsewhere.accept()).await;
        assert!(followed.is_err(), "the redirect was followed");
    }
}
