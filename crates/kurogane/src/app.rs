use std::sync::{Arc, OnceLock};

use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::{HeaderName, HeaderValue, header},
    middleware,
    routing::{any, get},
};
use kurogane_core::ErrorCode;
use kurogane_db::PgPool;
use tokio::sync::{Semaphore, watch};
use tower::ServiceBuilder;
use tower_http::{
    compression::{CompressionLayer, DefaultPredicate, Predicate, predicate::NotForContentType},
    set_header::SetResponseHeaderLayer,
    trace::TraceLayer,
};

use crate::{
    Config, Problem, api,
    auth::{
        limiter::{Quota, RateLimiter},
        origin,
        password::Verifier,
        secrets::SecretKey,
    },
    backups::Work,
    branding, content, databases, domains, email, extensions,
    gateway::transfers::Transfers,
    hub::Hub,
    logshare, migration, notifications, status,
    supervisor::Specs,
    web,
};

/// Shared by every request handler. Cheap to clone.
#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub config: Arc<Config>,
    pub hub: Arc<Hub>,
    /// Turns true when the panel stops. Whoever holds a receiver gets a moment to finish.
    pub stopping: watch::Sender<bool>,
    pub(crate) limiter: Arc<RateLimiter>,
    /// Set by [`crate::secret_key::start`].
    pub(crate) secret_key: Arc<OnceLock<SecretKey>>,
    pub(crate) passwords: Verifier,
    /// Hashes new SFTP passwords, so that making them never holds up a sign-in.
    pub(crate) sftp_passwords: Verifier,
    /// How many SFTP passwords each person has made of late.
    pub(crate) sftp_made: Arc<Quota>,
    /// Host keys that a person has had a node ask for.
    pub(crate) host_keys_asked: Arc<Quota>,
    /// How many servers each person who is no admin has asked for in the last minute.
    pub(crate) creates: Arc<email::Limit>,
    /// Letters that wait to be sent, and how many may be asked for.
    pub(crate) mail: Arc<email::Mail>,
    pub(crate) transfers: Arc<Transfers>,
    pub(crate) backups: Arc<Work>,
    pub(crate) moves: Arc<crate::moves::Work>,
    pub(crate) changes: Arc<crate::changes::Work>,
    /// The lists of software versions, asked for of late.
    pub(crate) software: Arc<crate::software::Cache>,
    pub(crate) notifications: Arc<notifications::Work>,
    /// Who works on which database of which host.
    pub(crate) databases: Arc<databases::Turns>,
    /// The DNS records of servers at Cloudflare.
    pub(crate) domains: Arc<domains::Work>,
    /// The panels that servers are being copied from.
    pub(crate) migrations: Arc<migration::Migrations>,
    /// Which nodes have their servers' stored settings.
    pub(crate) specs: Arc<Specs>,
    /// Where logs are shared to, and how many each person has shared of late.
    pub(crate) sharing: Arc<logshare::Sharing>,
    /// The sources of mods, plugins and packs.
    pub(crate) sources: Arc<content::Sources>,
    pub(crate) extensions: Arc<extensions::Service>,
    /// Fetches of repositories, and what they are fetched for.
    pub(crate) git: Arc<crate::git::Work>,
    /// Limits how much templates and eggs are read and checked at once.
    pub(crate) parsing: Arc<Semaphore>,
    /// The panel's name and look, kept so that no page load asks the database.
    pub(crate) branding: Arc<branding::Current>,
    /// The public status page as it was last made.
    pub(crate) status_cache: Arc<status::Cache>,
}

impl AppState {
    #[must_use]
    pub fn new(db: PgPool, config: Config) -> Self {
        Self {
            db,
            config: Arc::new(config),
            hub: Arc::default(),
            stopping: watch::Sender::new(false),
            limiter: Arc::default(),
            secret_key: Arc::default(),
            passwords: Verifier::default(),
            sftp_passwords: Verifier::with_permits(1),
            sftp_made: Arc::default(),
            host_keys_asked: Arc::default(),
            creates: Arc::new(email::Limit::new(5, std::time::Duration::from_secs(60))),
            mail: Arc::default(),
            transfers: Arc::default(),
            backups: Arc::default(),
            moves: Arc::default(),
            changes: Arc::default(),
            software: Arc::default(),
            notifications: Arc::default(),
            databases: Arc::default(),
            domains: Arc::default(),
            migrations: Arc::default(),
            specs: Arc::default(),
            sharing: Arc::default(),
            sources: Arc::default(),
            extensions: Arc::default(),
            git: Arc::default(),
            parsing: Arc::new(Semaphore::new(2)),
            branding: Arc::default(),
            status_cache: Arc::default(),
        }
    }

    /// Puts a fake mclo.gs on localhost in the place of the real one. Only tests call this.
    #[doc(hidden)]
    #[must_use]
    pub fn with_mclogs_on_localhost(mut self, port: u16) -> Self {
        self.sharing = Arc::new(logshare::Sharing::on_localhost(port));
        self
    }

    /// Answers a source of software versions from memory, for tests.
    #[doc(hidden)]
    pub fn seed_software(&self, url: &str, body: Vec<u8>) {
        self.software.seed(url, body);
    }

    /// Trusts a certificate authority for downloads beside the system's, for tests.
    #[doc(hidden)]
    pub fn trust_for_downloads(&self, der: Vec<u8>) {
        crate::changes::held(&self.changes.roots).push(der);
    }

    /// Lets Git links reach servers on this machine, on any port, and trusts `roots` for their
    /// certificates. Only tests call this.
    #[doc(hidden)]
    pub fn allow_git_on_localhost(&self, roots: Vec<Vec<u8>>) {
        self.git.allow_localhost(roots);
    }

    /// Lowers what a Git fetch may receive and how long it may take. Only tests call this.
    #[doc(hidden)]
    pub fn limit_git(&self, received: u64, within: std::time::Duration) {
        self.git.limit(received, within);
    }

    /// Keeps the changes of Git deploys from going on until the guard is dropped. Only tests call
    /// this.
    #[doc(hidden)]
    pub async fn hold_git_deploys(&self) -> tokio::sync::OwnedRwLockWriteGuard<()> {
        std::sync::Arc::clone(&self.git.gate).write_owned().await
    }

    /// Gives a download source a key, for tests.
    #[doc(hidden)]
    pub fn set_download_key(&self, source: &str, key: &'static str) {
        let key = reqwest::header::HeaderValue::from_static(key);
        crate::changes::held(&self.changes.keys).insert(source.to_owned(), key);
    }

    /// Opens a change that only puts files in place, as mods will, for tests. `steps` are the
    /// file steps of its plan.
    ///
    /// # Errors
    /// When the steps cannot be read, or the change cannot be opened.
    #[doc(hidden)]
    pub async fn begin_file_change(
        &self,
        server_id: uuid::Uuid,
        user_id: uuid::Uuid,
        steps: serde_json::Value,
    ) -> anyhow::Result<uuid::Uuid> {
        let files = serde_json::from_value(steps)?;
        let new = crate::changes::New {
            server_id,
            kind: kurogane_core::changes::ChangeKind::Update,
            title: "Test",
            notes: &[],
            request: crate::changes::Request::Planned {
                plan: crate::changes::Plan {
                    files,
                    ..Default::default()
                },
                start: false,
            },
            created_by: Some(user_id),
        };
        let actor = kurogane_db::audit::Actor::system();
        let note = kurogane_db::audit::Note::server(&actor, "software.change", None, server_id, "");
        match crate::changes::begin(self, new, note).await {
            Ok(change) => Ok(change.id),
            Err(problem) => Err(anyhow::anyhow!(problem.detail)),
        }
    }

    /// How long a change waits for its server to be ready, for tests.
    #[doc(hidden)]
    pub fn set_start_within(&self, within: std::time::Duration) {
        self.changes.set_start_within(within);
    }

    /// Puts a fake Cloudflare on localhost in the place of the real one. Only tests call this.
    #[doc(hidden)]
    #[must_use]
    pub fn with_cloudflare_on_localhost(mut self, port: u16) -> Self {
        self.domains = Arc::new(domains::Work::on_localhost(port));
        self
    }

    /// Puts fake mod sources on localhost in the place of the real ones. Only tests call this.
    #[doc(hidden)]
    #[must_use]
    pub fn with_sources_on_localhost(mut self, port: u16) -> Self {
        self.sources = Arc::new(content::Sources::on_localhost(port));
        self
    }
}

/// The whole panel: `/api/v1`, and the web app everywhere else.
pub fn router(state: AppState) -> Router {
    let (api, _) = api::router().split_for_parts();
    let api = api
        .fallback(async || Problem::not_found())
        .method_not_allowed_fallback(async || {
            Problem::new(
                ErrorCode::MethodNotAllowed,
                "This address does not accept that method.",
            )
        });

    let public = state.config.origin();
    let branding = state.branding.clone();
    let listing = state.clone();
    Router::new()
        .merge(api_at_root(api))
        // Sets its own policy, which the layers below leave as it is.
        .route(extensions::files::ROUTE, get(extensions::files::serve))
        .fallback(async move |method, uri: axum::http::Uri| {
            // Only the status page may be listed by search engines, when an admin says so.
            let listed = uri.path() == "/status" && status::indexed(&listing).await;
            web::serve(method, uri, &public, &branding.shown(), listed).await
        })
        .layer(
            ServiceBuilder::new()
                .layer(TraceLayer::new_for_http())
                .layer(set(
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                ))
                .layer(set(
                    header::REFERRER_POLICY,
                    HeaderValue::from_static("same-origin"),
                ))
                // A download adds to the policy, which this must not undo.
                .layer(SetResponseHeaderLayer::if_not_present(
                    header::CONTENT_SECURITY_POLICY,
                    web::content_security_policy(),
                ))
                // Downloads keep their length and their bytes.
                .layer(
                    CompressionLayer::new().compress_when(
                        DefaultPredicate::new()
                            .and(NotForContentType::const_new("application/octet-stream")),
                    ),
                )
                .layer(DefaultBodyLimit::max(64 * 1024))
                // Runs before any handler reads the body or looks at the session.
                .layer(middleware::from_fn_with_state(
                    state.clone(),
                    origin::guard_api,
                )),
        )
        .with_state(state)
}

/// Mounts the API so that unknown paths under `/api` get a problem response, not the web app.
fn api_at_root(api: Router<AppState>) -> Router<AppState> {
    // Nesting does not cover the address with only a trailing slash.
    Router::new()
        .nest("/api", api)
        .route("/api/", any(async || Problem::not_found()))
}

fn set(name: HeaderName, value: HeaderValue) -> SetResponseHeaderLayer<HeaderValue> {
    SetResponseHeaderLayer::overriding(name, value)
}
