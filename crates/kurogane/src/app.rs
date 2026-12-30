use std::sync::{Arc, OnceLock};

use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::{HeaderName, HeaderValue, header},
    middleware,
    routing::any,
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
    content, databases, domains, email,
    gateway::transfers::Transfers,
    hub::Hub,
    logshare, migration, notifications,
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
    /// Letters that wait to be sent, and how many may be asked for.
    pub(crate) mail: Arc<email::Mail>,
    pub(crate) transfers: Arc<Transfers>,
    pub(crate) backups: Arc<Work>,
    pub(crate) moves: Arc<crate::moves::Work>,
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
    /// Limits how much templates and eggs are read and checked at once.
    pub(crate) parsing: Arc<Semaphore>,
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
            mail: Arc::default(),
            transfers: Arc::default(),
            backups: Arc::default(),
            moves: Arc::default(),
            notifications: Arc::default(),
            databases: Arc::default(),
            domains: Arc::default(),
            migrations: Arc::default(),
            specs: Arc::default(),
            sharing: Arc::default(),
            sources: Arc::default(),
            parsing: Arc::new(Semaphore::new(2)),
        }
    }

    /// Puts a fake mclo.gs on localhost in the place of the real one. Only tests call this.
    #[doc(hidden)]
    #[must_use]
    pub fn with_mclogs_on_localhost(mut self, port: u16) -> Self {
        self.sharing = Arc::new(logshare::Sharing::on_localhost(port));
        self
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

    Router::new()
        .merge(api_at_root(api))
        .fallback(web::serve)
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
