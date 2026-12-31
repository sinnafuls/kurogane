//! Requests to the panel, after `shirogane`: where it may be, how the key is sent, and what a
//! refusal says.

use std::time::Duration;

use anyhow::{Context, bail};
use reqwest::{
    Client, Method, Response, Url,
    header::{AUTHORIZATION, HeaderValue, RETRY_AFTER},
    redirect,
};
use serde_json::Value;

const KEY_PREFIX: &str = "kg_";
/// Far more than any answer that is asked for here.
const MAX_BODY_BYTES: usize = 8 << 20;
const MAX_PAGES: usize = 100;
const MAX_DETAIL_CHARS: usize = 500;

/// The panel's address, checked: the key is only sent encrypted, or to this machine.
fn address(text: &str) -> anyhow::Result<Url> {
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

/// A panel and the key for it. It has no `Debug`, so that the key cannot be printed with it.
pub struct Panel {
    url: Url,
    key: String,
    authorization: HeaderValue,
    http: Client,
}

impl Panel {
    pub fn new(address: &str, key: &str) -> anyhow::Result<Self> {
        let url = self::address(address)?;
        let key = key.trim().to_owned();
        if key.len() <= KEY_PREFIX.len()
            || !key.starts_with(KEY_PREFIX)
            || !key.chars().all(|c| c.is_ascii_graphic())
        {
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
            .user_agent(concat!("kurogane-mcp/", env!("CARGO_PKG_VERSION")))
            // A redirect could take the key somewhere else.
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60));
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

    pub fn without_key(&self, text: &str) -> String {
        text.replace(&self.key, "[key]")
    }

    /// The words of a problem document, on one line and not too long: a panel, or what stands
    /// in front of it, may send anything.
    pub fn detail(&self, problem: &Value) -> String {
        let mut words = vec![problem["detail"].as_str().unwrap_or_default().to_owned()];
        for error in problem["errors"].as_array().into_iter().flatten() {
            if let (Some(field), Some(message)) =
                (error["field"].as_str(), error["message"].as_str())
            {
                words.push(format!("{field}: {message}"));
            }
        }
        let words = words.join(" ");
        let clean: String = words.trim().chars().filter(|c| !c.is_control()).collect();
        // Before it is cut, which could leave a part of the key.
        let clean = self.without_key(&clean);
        clean.chars().take(MAX_DETAIL_CHARS).collect()
    }

    /// `path` under `/api/v1/`, with its query encoded.
    fn url(&self, path: &str, query: &[(&str, &str)]) -> Result<Url, String> {
        let mut url = self
            .url
            .join(&format!("api/v1/{path}"))
            .map_err(|_| "That cannot be asked of the panel.".to_owned())?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }

    /// What the panel answered to a success; null when that was nothing. An error says in
    /// plain words why there is none.
    async fn send(&self, method: Method, url: Url, body: Option<&Value>) -> Result<Value, String> {
        let mut request = self
            .http
            .request(method, url)
            .header(AUTHORIZATION, self.authorization.clone());
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| format!("The panel at {} could not be reached.", self.url))?;
        let status = response.status();
        if status.is_redirection() {
            return Err(
                "The panel answered with a redirect, which is not followed. \
                        KUROGANE_URL has to be the panel's real address."
                    .to_owned(),
            );
        }
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
        let body = read(&mut response).await;
        if status.is_success() {
            let body = body?;
            if body.is_empty() {
                return Ok(Value::Null);
            }
            return serde_json::from_slice(&body).map_err(|_| {
                "The panel's answer is not what was expected. Is it a newer version?".to_owned()
            });
        }
        let problem: Value = body
            .ok()
            .and_then(|body| serde_json::from_slice(&body).ok())
            .unwrap_or_default();
        let why = match status.as_u16() {
            401 => "The panel does not accept the API key".to_owned(),
            403 => "The API key is not allowed to do this".to_owned(),
            404 => "There is no such server or file, or the API key may not see it".to_owned(),
            429 => match retry_after {
                Some(seconds) => format!("Too many requests: wait {seconds} seconds"),
                None => "Too many requests: wait before the next one".to_owned(),
            },
            code => format!("The panel refused (HTTP {code})"),
        };
        Err(format!("{why}. {}", self.detail(&problem)))
    }

    pub async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, String> {
        self.send(Method::GET, self.url(path, query)?, None).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.send(Method::POST, self.url(path, &[])?, Some(body))
            .await
    }

    /// Every item of a list, page after page.
    pub async fn all(&self, path: &str) -> Result<Vec<Value>, String> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut query = vec![("limit", "100")];
            if let Some(cursor) = &cursor {
                query.push(("cursor", cursor));
            }
            let mut page = self.get(path, &query).await?;
            let Some(found) = page["items"].as_array_mut() else {
                return Err("The panel's answer is not a list.".to_owned());
            };
            items.append(found);
            match page["next_cursor"].as_str() {
                None => break,
                next => cursor = next.map(str::to_owned),
            }
        }
        Ok(items)
    }
}

async fn read(response: &mut Response) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if body.len() + chunk.len() <= MAX_BODY_BYTES => {
                body.extend_from_slice(&chunk);
            }
            Ok(Some(_)) => return Err("The panel's answer is too large.".to_owned()),
            Ok(None) => return Ok(body),
            Err(_) => return Err("The panel's answer was cut off.".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::address;

    #[test]
    fn http_is_for_this_machine_only() {
        for good in [
            "https://panel.example.com",
            "panel.example.com/",
            "http://localhost:8080",
            "http://127.0.0.1:8080/",
            "http://[::1]:8080",
        ] {
            address(good).unwrap_or_else(|error| panic!("{good}: {error}"));
        }
        for bad in [
            "http://panel.example.com",
            "http://localhost.example.com",
            "http://192.168.1.2",
            "http://localhost@example.com",
            "https://user:password@example.com",
            "https://example.com/?key=1",
            "ftp://localhost",
            "",
        ] {
            assert!(address(bad).is_err(), "{bad} was accepted");
        }
    }
}
