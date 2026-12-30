//! Reading a Pterodactyl 1.x panel. There is no way here to send anything but `GET`, and no
//! route that the panel notes in its activity log is asked for.

use std::{collections::BTreeMap, time::Duration};

use reqwest::{
    Client, StatusCode, Url,
    header::{ACCEPT, AUTHORIZATION, HeaderValue, RETRY_AFTER},
    redirect::Policy,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use uuid::Uuid;

const MAX_ANSWER: usize = 16 << 20;
/// Of all pages of a list together, which are held at once.
const MAX_LIST: usize = 64 << 20;
const ANSWER_TIME: Duration = Duration::from_secs(30);
pub(crate) const MAX_ENTRIES: usize = 10_000;
/// How often a `429` is waited out, and the longest wait.
const WAITS: u32 = 10;
const LONGEST_WAIT: u64 = 60;

/// Why the source could not be read, as a sentence. It never holds the key or the address.
#[derive(Clone, Debug, thiserror::Error)]
pub(crate) enum SourceError {
    #[error("The other panel could not be reached: {0}.")]
    Unreachable(String),
    #[error("The other panel did not accept the key, or it is not an administrator's.")]
    Refused,
    #[error("The other panel answered with a redirect. Use its own address.")]
    Redirect,
    #[error("The other panel answered {0}.")]
    Status(u16),
    #[error("The other panel's answer is too large.")]
    TooLarge,
    #[error("The other panel's list has more than 10,000 entries.")]
    TooMany,
    #[error("The other panel's answer is not what a Pterodactyl 1.x panel sends.")]
    Unreadable,
}

/// No `Debug`: it holds the key.
pub(crate) struct Source {
    base: Url,
    key: HeaderValue,
    client: Client,
}

/// Every object of Pterodactyl comes as `{object, attributes}`.
#[derive(Clone, Deserialize)]
pub(crate) struct Object<T> {
    pub attributes: T,
}

#[derive(Clone, Deserialize)]
pub(crate) struct List<T> {
    pub data: Vec<Object<T>>,
    #[serde(default)]
    meta: Meta,
}

impl<T> Default for List<T> {
    fn default() -> Self {
        Self {
            data: Vec::new(),
            meta: Meta::default(),
        }
    }
}

impl<T> List<T> {
    pub(crate) fn into_vec(self) -> Vec<T> {
        self.data.into_iter().map(|one| one.attributes).collect()
    }
}

#[derive(Clone, Default, Deserialize)]
struct Meta {
    #[serde(default)]
    pagination: Pagination,
}

#[derive(Clone, Default, Deserialize)]
struct Pagination {
    #[serde(default)]
    total_pages: u64,
}

#[derive(Deserialize)]
pub(crate) struct Account {
    #[serde(default)]
    pub admin: bool,
    pub username: String,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Node {
    pub id: i64,
    pub name: String,
    pub fqdn: String,
    pub daemon_sftp: u16,
    #[serde(default)]
    pub maintenance_mode: bool,
}

#[derive(Clone, Deserialize)]
pub(crate) struct User {
    pub id: i64,
    pub username: String,
    pub email: String,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Server {
    pub uuid: Uuid,
    pub name: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub suspended: bool,
    pub limits: Limits,
    pub feature_limits: FeatureLimits,
    pub user: i64,
    pub node: i64,
    pub allocation: i64,
    pub nest: i64,
    pub egg: i64,
    pub container: Container,
    #[serde(default)]
    pub relationships: Relationships,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Limits {
    /// MiB.
    pub memory: i64,
    /// MiB.
    pub disk: i64,
    /// Percent of one core.
    pub cpu: i64,
    #[serde(default)]
    pub swap: i64,
    #[serde(default)]
    pub threads: Option<String>,
}

#[derive(Clone, Deserialize)]
pub(crate) struct FeatureLimits {
    #[serde(default)]
    pub databases: Option<i64>,
    #[serde(default)]
    pub allocations: Option<i64>,
    #[serde(default)]
    pub backups: Option<i64>,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Container {
    #[serde(default)]
    pub startup_command: String,
    pub image: String,
}

#[derive(Clone, Default, Deserialize)]
pub(crate) struct Relationships {
    #[serde(default)]
    allocations: Option<List<Allocation>>,
    #[serde(default)]
    subusers: Option<List<Subuser>>,
    #[serde(default)]
    variables: Option<List<Variable>>,
}

impl Server {
    pub(crate) fn allocations(&self) -> impl Iterator<Item = &Allocation> {
        entries(self.relationships.allocations.as_ref())
    }
    pub(crate) fn subusers(&self) -> impl Iterator<Item = &Subuser> {
        entries(self.relationships.subusers.as_ref())
    }
    pub(crate) fn variables(&self) -> impl Iterator<Item = &Variable> {
        entries(self.relationships.variables.as_ref())
    }
}

fn entries<T>(list: Option<&List<T>>) -> impl Iterator<Item = &T> {
    list.into_iter()
        .flat_map(|list| list.data.iter().map(|one| &one.attributes))
}

#[derive(Clone, Deserialize)]
pub(crate) struct Allocation {
    pub id: i64,
    pub port: u16,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Subuser {
    pub user_id: i64,
    #[serde(default)]
    pub permissions: Vec<String>,
}

/// A variable of an egg, with the server's value when it is a server's.
#[derive(Clone, Deserialize)]
pub(crate) struct Variable {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub env_variable: String,
    #[serde(default)]
    pub default_value: Option<String>,
    #[serde(default)]
    pub user_viewable: Value,
    #[serde(default)]
    pub user_editable: Value,
    #[serde(default)]
    pub rules: String,
    #[serde(default)]
    pub server_value: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct Egg {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub docker_images: BTreeMap<String, String>,
    #[serde(default)]
    pub startup: Option<String>,
    /// `{files, startup, stop, logs, extends}`.
    #[serde(default)]
    pub config: Value,
    /// `{install, entry, container, extends}`.
    #[serde(default)]
    pub script: Value,
    #[serde(default)]
    pub relationships: EggRelationships,
}

#[derive(Default, Deserialize)]
pub(crate) struct EggRelationships {
    #[serde(default)]
    pub variables: Option<List<Variable>>,
}

#[derive(Deserialize)]
pub(crate) struct ClientServer {
    #[serde(default)]
    pub egg_features: Option<Vec<String>>,
}

#[derive(Deserialize)]
pub(crate) struct Resources {
    pub current_state: String,
}

#[derive(Deserialize)]
pub(crate) struct Schedule {
    #[serde(default)]
    pub name: String,
    pub cron: Cron,
    #[serde(default)]
    pub only_when_online: bool,
    #[serde(default)]
    pub relationships: ScheduleRelationships,
}

#[derive(Deserialize)]
pub(crate) struct Cron {
    pub minute: String,
    pub hour: String,
    pub day_of_month: String,
    pub month: String,
    pub day_of_week: String,
}

#[derive(Default, Deserialize)]
pub(crate) struct ScheduleRelationships {
    #[serde(default)]
    pub tasks: List<Task>,
}

#[derive(Deserialize)]
pub(crate) struct Task {
    #[serde(default)]
    pub sequence_id: i64,
    pub action: String,
    #[serde(default)]
    pub payload: String,
    #[serde(default)]
    pub time_offset: i64,
    #[serde(default)]
    pub continue_on_failure: bool,
}

impl Source {
    /// `base` is checked by the caller, and `key` is visible ASCII.
    pub(crate) fn new(mut base: Url, key: &str) -> Result<Self, SourceError> {
        if !base.path().ends_with('/') {
            let path = format!("{}/", base.path());
            base.set_path(&path);
        }
        let mut key =
            HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| SourceError::Refused)?;
        key.set_sensitive(true);
        // An error says that there is one already.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = Client::builder()
            .redirect(Policy::none())
            // The key never goes through a proxy from the environment.
            .no_proxy()
            .timeout(ANSWER_TIME)
            .build()
            .map_err(unreachable)?;
        Ok(Self { base, key, client })
    }

    /// `path` is one of the routes below, made of nothing but numbers and UUIDs.
    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, SourceError> {
        let body = self.body(path).await?;
        serde_json::from_slice(&body).map_err(|_| SourceError::Unreadable)
    }

    async fn body(&self, path: &str) -> Result<Vec<u8>, SourceError> {
        let url = self.base.join(path).map_err(|_| SourceError::Unreadable)?;
        let mut waits = 0;
        let mut answer = loop {
            let answer = self
                .client
                .get(url.clone())
                .header(AUTHORIZATION, self.key.clone())
                .header(ACCEPT, "Application/vnd.pterodactyl.v1+json")
                .send()
                .await
                .map_err(unreachable)?;
            if answer.status() != StatusCode::TOO_MANY_REQUESTS || waits == WAITS {
                break answer;
            }
            waits += 1;
            let seconds = answer
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok()?.parse().ok())
                .unwrap_or(5_u64);
            tokio::time::sleep(Duration::from_secs(seconds.min(LONGEST_WAIT))).await;
        };
        let status = answer.status();
        if status.is_redirection() {
            return Err(SourceError::Redirect);
        }
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return Err(SourceError::Refused);
        }
        if !status.is_success() {
            return Err(SourceError::Status(status.as_u16()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = answer.chunk().await.map_err(unreachable)? {
            if body.len() + chunk.len() > MAX_ANSWER {
                return Err(SourceError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    /// Every page of a list of the application API.
    async fn all<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>, SourceError> {
        let and = if path.contains('?') { '&' } else { '?' };
        let mut all = Vec::new();
        let mut size = 0;
        for page in 1.. {
            let body = self
                .body(&format!("{path}{and}per_page=100&page={page}"))
                .await?;
            size += body.len();
            if size > MAX_LIST {
                return Err(SourceError::TooLarge);
            }
            let list: List<T> =
                serde_json::from_slice(&body).map_err(|_| SourceError::Unreadable)?;
            let pages = list.meta.pagination.total_pages;
            let empty = list.data.is_empty();
            all.extend(list.into_vec());
            if all.len() > MAX_ENTRIES {
                return Err(SourceError::TooMany);
            }
            if empty || page >= pages {
                break;
            }
        }
        Ok(all)
    }

    pub(crate) async fn account(&self) -> Result<Account, SourceError> {
        let answer: Object<Account> = self.get("api/client/account").await?;
        Ok(answer.attributes)
    }

    pub(crate) async fn nodes(&self) -> Result<Vec<Node>, SourceError> {
        self.all("api/application/nodes").await
    }

    pub(crate) async fn users(&self) -> Result<Vec<User>, SourceError> {
        self.all("api/application/users").await
    }

    pub(crate) async fn servers(&self) -> Result<Vec<Server>, SourceError> {
        self.all("api/application/servers?include=allocations,subusers,variables")
            .await
    }

    /// The egg with what it inherits from another.
    pub(crate) async fn egg(&self, nest: i64, egg: i64) -> Result<Egg, SourceError> {
        let path = format!("api/application/nests/{nest}/eggs/{egg}");
        let answer: Object<Egg> = self.get(&format!("{path}?include=variables")).await?;
        let mut egg = answer.attributes;
        let inherits = |part: &Value| !part["extends"].is_null();
        if inherits(&egg.config) || inherits(&egg.script) {
            // These two take the place of the egg's own `config` and `script`, so they are
            // asked for apart.
            let answer: Object<Egg> = self.get(&format!("{path}?include=config,script")).await?;
            let effective = answer.attributes;
            for (own, other) in [
                (&mut egg.config, effective.config),
                (&mut egg.script, effective.script),
            ] {
                if inherits(own)
                    && let Some(Value::Object(parts)) = other.get("attributes")
                    && let Some(own) = own.as_object_mut()
                {
                    own.extend(parts.clone());
                }
            }
        }
        Ok(egg)
    }

    pub(crate) async fn client_server(&self, server: Uuid) -> Result<ClientServer, SourceError> {
        let answer: Object<ClientServer> =
            self.get(&format!("api/client/servers/{server}")).await?;
        Ok(answer.attributes)
    }

    pub(crate) async fn resources(&self, server: Uuid) -> Result<Resources, SourceError> {
        let path = format!("api/client/servers/{server}/resources");
        let answer: Object<Resources> = self.get(&path).await?;
        Ok(answer.attributes)
    }

    pub(crate) async fn schedules(&self, server: Uuid) -> Result<Vec<Schedule>, SourceError> {
        let path = format!("api/client/servers/{server}/schedules");
        let list: List<Schedule> = self.get(&path).await?;
        Ok(list.into_vec())
    }
}

/// What went wrong on the way, without the address.
fn unreachable(error: reqwest::Error) -> SourceError {
    SourceError::Unreachable(if error.is_timeout() {
        "it took too long".to_owned()
    } else if error.is_connect() {
        "no connection could be made".to_owned()
    } else {
        "the connection failed".to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::{Source, SourceError};

    #[tokio::test]
    async fn a_list_of_large_pages_is_not_read_for_ever() {
        let name = "x".repeat(15 << 20);
        let page = format!(
            r#"{{"data":[{{"attributes":{{"id":1,"name":"{name}","fqdn":"n","daemon_sftp":2022}}}}],
                "meta":{{"pagination":{{"total_pages":20}}}}}}"#
        );
        let app = axum::Router::new().fallback(move || async move { page });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move { axum::serve(listener, app).await });
        let base = format!("http://{address}").parse().expect("url");
        let source = Source::new(base, "ptlc_key").expect("source");
        assert!(matches!(source.nodes().await, Err(SourceError::TooLarge)));
    }
}
