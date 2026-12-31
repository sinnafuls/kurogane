//! Who sends a request, and what that lets them do. A browser proves it with a session cookie
//! and a program with an API key; a key can do what its owner can do now, and of that only what
//! it was made for.

use std::{net::IpAddr, net::SocketAddr, time::Instant};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{HeaderMap, header, request::Parts},
};
use kurogane_core::{Access, ErrorCode, Permission, User, account::ActorKind, budgets::KeyScope};
use kurogane_db::{DbError, PgPool, api_keys, audit::Actor, sessions};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::{
    client_ip::client_ip,
    session::{self, ABSOLUTE_LIMIT, IDLE_LIMIT},
};
use crate::{AppState, Problem};

/// What every API key starts with.
pub const KEY_PREFIX: &str = "kg_";
/// The prefix, and 32 bytes as base64url.
const KEY_CHARS: usize = 3 + 43;

/// Whether the request is to be judged as one with an API key: some `Authorization` header
/// names the `Bearer` scheme. Any other, such as the `Basic` one that a proxy passes on and that
/// browsers attach by themselves, counts as if it were not there.
///
/// Whoever decides anything about such a request asks here, so that no two can disagree: a
/// request that needs no `Origin` must never be judged by its cookies.
pub(crate) fn names_a_key(headers: &HeaderMap) -> bool {
    headers.get_all(header::AUTHORIZATION).iter().any(|value| {
        value
            .as_bytes()
            .split(|b| matches!(b, b' ' | b'\t'))
            .next()
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"bearer"))
    })
}

/// What someone may act on: themselves, or themselves as far as an API key reaches.
#[derive(Clone, Debug)]
pub struct Caller {
    id: Uuid,
    admin: bool,
    /// Set for a key.
    permissions: Option<Vec<Permission>>,
    scopes: Vec<KeyScope>,
    servers: Option<Vec<Uuid>>,
}

impl Caller {
    /// A person with all that they may do. Never for a request that a key may have sent.
    pub(crate) fn person(user: &User) -> Self {
        Self {
            id: user.id,
            admin: user.is_admin,
            permissions: None,
            scopes: Vec::new(),
            servers: None,
        }
    }

    fn key(key: &api_keys::Key) -> Self {
        Self {
            id: key.user.id,
            admin: key.user.is_admin && key.admin,
            permissions: Some(key.permissions.clone()),
            scopes: key.scopes.clone(),
            servers: key.server_ids.clone(),
        }
    }

    /// Whether they may do what is not on one server: a key only what it was made for.
    #[must_use]
    pub fn may(&self, scope: KeyScope) -> bool {
        !self.is_key() || self.scopes.contains(&scope)
    }

    /// The person, also behind a key.
    #[must_use]
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Whether they act as an admin now.
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.admin
    }

    /// The only servers that can be reached, when there is such a limit.
    #[must_use]
    pub fn server_limit(&self) -> Option<&[Uuid]> {
        self.servers.as_deref()
    }

    /// Whether what they act with has this permission at all: a person does, a key when it was
    /// made for it.
    #[must_use]
    pub fn key_holds(&self, permission: Permission) -> bool {
        self.permissions
            .as_ref()
            .is_none_or(|only| only.contains(&permission))
    }

    /// Whether the server is within reach at all.
    #[must_use]
    pub fn covers(&self, server_id: Uuid) -> bool {
        self.servers
            .as_ref()
            .is_none_or(|only| only.contains(&server_id))
    }

    /// Whether an API key acts for the person.
    pub(crate) fn is_key(&self) -> bool {
        self.permissions.is_some()
    }

    /// `access` to a server, as far as this caller can use it.
    pub(crate) fn reach(&self, access: Access) -> Reach {
        Reach {
            access,
            only: self.permissions.clone(),
            deletes: false,
        }
    }
}

/// What a caller may do with one server: [`Access`], cut down to what an API key was made for.
#[derive(Clone, Debug)]
pub struct Reach {
    access: Access,
    only: Option<Vec<Permission>>,
    /// The owner made the server through a budget that lets them delete it.
    deletes: bool,
}

impl Reach {
    fn holds(&self, permission: Permission) -> bool {
        self.only
            .as_ref()
            .is_none_or(|only| only.contains(&permission))
    }

    #[must_use]
    pub fn allows(&self, permission: Permission, suspended: bool) -> bool {
        let made = self.deletes && permission == Permission::ServerDelete && !suspended;
        self.holds(permission) && (self.access.allows(permission, suspended) || made)
    }

    /// As this, and with whether the server's owner may delete it, as their budget says.
    #[must_use]
    pub(crate) fn with_deletion(mut self, deletes: bool) -> Self {
        self.deletes = deletes && self.is_owner();
        self
    }

    /// Whether they may give someone this permission on the server.
    #[must_use]
    pub fn may_grant(&self, permission: Permission, suspended: bool) -> bool {
        self.holds(Permission::MembersManage)
            && self.holds(permission)
            && self.access.may_grant(permission, suspended)
    }

    /// Whether they may take this permission from a member.
    #[must_use]
    pub fn may_take(&self, permission: Permission, suspended: bool) -> bool {
        self.holds(Permission::MembersManage)
            && self.holds(permission)
            && self.access.may_take(permission, suspended)
    }

    /// Whether they act on the server as an admin. Not by itself a right to do anything: a key
    /// still needs the permission for it.
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.access == Access::Admin
    }

    #[must_use]
    pub fn is_owner(&self) -> bool {
        matches!(self.access, Access::Owner(_))
    }
}

/// What a request proved itself with, to be asked about again while what it opened lasts.
#[derive(Clone, Copy, Debug)]
pub enum Credential {
    Session(Uuid),
    Key(Uuid),
}

impl Credential {
    /// The caller as things are now, or `None` when the session or key no longer holds. This
    /// does not count as using it.
    pub async fn current(self, db: &PgPool) -> Result<Option<Caller>, DbError> {
        Ok(match self {
            Self::Session(id) => sessions::user_of(db, id, IDLE_LIMIT, ABSOLUTE_LIMIT)
                .await?
                .map(|user| Caller::person(&user)),
            Self::Key(id) => api_keys::find_by_id(db, id, OffsetDateTime::now_utc())
                .await?
                .map(|key| Caller::key(&key)),
        })
    }
}

/// A signed-in person or an API key. Taking this as a handler argument requires one of the two.
#[derive(Clone, Debug)]
pub struct CurrentUser {
    /// What to decide access with.
    pub caller: Caller,
    /// The same, as the audit log names them.
    pub actor: Actor,
    pub credential: Credential,
}

/// A signed-in person, for what no API key may do: a key gets `403`.
#[derive(Clone, Debug)]
pub struct SessionUser {
    pub user: User,
    pub actor: Actor,
    pub session_id: Uuid,
    pub expires_at: OffsetDateTime,
}

/// Like [`SessionUser`], and also for someone who still has to set two-factor up. Only for the
/// session itself and the two-factor endpoints.
#[derive(Clone, Debug)]
pub struct SetupSession {
    pub session: SessionUser,
    pub two_factor_setup_required: bool,
}

enum Proof {
    Session(Box<SetupSession>),
    Key(Box<CurrentUser>),
}

async fn prove(parts: &mut Parts, state: &AppState) -> Result<Proof, Problem> {
    let ConnectInfo(peer) = ConnectInfo::<SocketAddr>::from_request_parts(parts, state)
        .await
        .map_err(|e| Problem::internal(&e))?;
    let ip = client_ip(peer.ip(), &parts.headers, &state.config.trusted_proxies);
    // Such a request is judged by the key alone, whatever cookies came with it.
    if names_a_key(&parts.headers) {
        with_key(&parts.headers, state, ip)
            .await
            .map(|current| Proof::Key(Box::new(current)))
    } else {
        session::resume(&state.db, &parts.headers, &ip.to_string())
            .await?
            .map(|found| Proof::Session(Box::new(found)))
            .ok_or_else(unauthenticated)
    }
}

async fn with_key(
    headers: &HeaderMap,
    state: &AppState,
    ip: IpAddr,
) -> Result<CurrentUser, Problem> {
    state
        .limiter
        .address_allowed(ip, Instant::now())
        .map_err(Problem::rate_limited)?;
    let now = OffsetDateTime::now_utc();
    let found = match bearer(headers) {
        Some(key) => api_keys::find(&state.db, &Sha256::digest(key), now).await?,
        None => None,
    };
    // From elsewhere a key is as good as none, and is answered the same way.
    let Some(key) = found.filter(|key| allowed_from(&key.allowed_ips, ip)) else {
        state.limiter.address_failed(ip, Instant::now());
        return Err(unauthenticated());
    };
    if key
        .last_used_at
        .is_none_or(|at| now - at >= Duration::minutes(1))
    {
        api_keys::record_use(&state.db, key.id, now, &ip.to_string()).await?;
    }
    Ok(CurrentUser {
        caller: Caller::key(&key),
        actor: Actor {
            kind: ActorKind::ApiKey,
            id: Some(key.user.id),
            name: Some(key.user.username),
            api_key: Some((key.id, key.name)),
            ip: Some(ip.to_string()),
        },
        credential: Credential::Key(key.id),
    })
}

/// The key in the one `Authorization: Bearer` header, if it has the shape of one.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let (value, None) = (values.next()?, values.next()) else {
        return None;
    };
    let (scheme, key) = value.to_str().ok()?.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && key.len() == KEY_CHARS && key.starts_with(KEY_PREFIX))
        .then_some(key)
}

fn allowed_from(allowed: &[String], ip: IpAddr) -> bool {
    allowed.is_empty()
        || allowed
            .iter()
            .any(|net| crate::config::parse_network(net).is_ok_and(|net| net.contains(&ip)))
}

fn unauthenticated() -> Problem {
    Problem::new(ErrorCode::Unauthenticated, "Sign in to continue.")
}

fn setup_required() -> Problem {
    Problem::new(
        ErrorCode::TwoFactorSetupRequired,
        "Set up two-factor sign-in to continue.",
    )
}

fn not_for_keys() -> Problem {
    Problem::new(ErrorCode::Forbidden, "An API key may not do this.")
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        match prove(parts, state).await? {
            Proof::Key(current) => Ok(*current),
            Proof::Session(found) if found.two_factor_setup_required => Err(setup_required()),
            Proof::Session(found) => Ok(Self {
                caller: Caller::person(&found.session.user),
                actor: found.session.actor,
                credential: Credential::Session(found.session.session_id),
            }),
        }
    }
}

impl FromRequestParts<AppState> for SetupSession {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        match prove(parts, state).await? {
            Proof::Session(found) => Ok(*found),
            Proof::Key(_) => Err(not_for_keys()),
        }
    }
}

impl FromRequestParts<AppState> for SessionUser {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        let found = SetupSession::from_request_parts(parts, state).await?;
        if found.two_factor_setup_required {
            Err(setup_required())
        } else {
            Ok(found.session)
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue, header};
    use kurogane_core::{Access, Permission};
    use uuid::Uuid;

    use super::{Caller, allowed_from, bearer, names_a_key};

    fn key_caller(admin: bool, permissions: &[Permission]) -> Caller {
        Caller {
            id: Uuid::nil(),
            admin,
            permissions: Some(permissions.to_vec()),
            scopes: Vec::new(),
            servers: None,
        }
    }

    #[test]
    fn a_key_narrows_every_kind_of_access() {
        use Permission::{FilesRead, FilesWrite, MembersManage, StartupCommand};
        let caller = key_caller(true, &[FilesRead, MembersManage]);
        for access in [
            Access::Admin,
            Access::Owner(vec![StartupCommand]),
            Access::Member(Permission::ALL.to_vec()),
        ] {
            let reach = caller.reach(access);
            for permission in Permission::ALL {
                let held = [FilesRead, MembersManage].contains(permission);
                assert_eq!(reach.allows(*permission, false), held, "{permission:?}");
                assert_eq!(reach.may_grant(*permission, false), held);
                assert_eq!(reach.may_take(*permission, false), held);
            }
        }
        // A key never adds to what the person has.
        let reach = caller.reach(Access::Member(vec![FilesWrite]));
        assert!(!reach.allows(FilesRead, false) && !reach.allows(FilesWrite, false));
    }

    #[test]
    fn a_key_is_one_bearer_header_of_the_right_shape() {
        let key = format!("kg_{}", "a".repeat(43));
        let headers = |values: &[String]| {
            let mut headers = HeaderMap::new();
            for value in values {
                let value = HeaderValue::from_str(value).expect("header");
                headers.append(header::AUTHORIZATION, value);
            }
            headers
        };
        for good in [format!("Bearer {key}"), format!("bearer {key}")] {
            assert_eq!(bearer(&headers(&[good])), Some(key.as_str()));
        }
        for bad in [
            vec![format!("Basic {key}")],
            vec![key.clone()],
            vec![format!("Bearer {key}a")],
            vec![format!("Bearer xx_{}", "a".repeat(43))],
            vec![format!("Bearer {key}"), format!("Bearer {key}")],
        ] {
            assert_eq!(bearer(&headers(&bad)), None, "{}", bad.len());
        }
    }

    #[test]
    fn only_a_bearer_header_counts_as_a_key() {
        let headers = |values: &[&'static str]| {
            let mut headers = HeaderMap::new();
            for value in values {
                headers.append(header::AUTHORIZATION, HeaderValue::from_static(value));
            }
            headers
        };
        for keyed in [
            &["Bearer x"][..],
            &["bEaReR"],
            &["BEARER\tx"],
            &["Basic eDp5", "Bearer x"],
        ] {
            assert!(names_a_key(&headers(keyed)), "{keyed:?}");
        }
        for other in [
            &[][..],
            &["Basic eDp5"],
            &["Bearerx y"],
            &["Token Bearer"],
            &[""],
        ] {
            assert!(!names_a_key(&headers(other)), "{other:?}");
        }
    }

    #[test]
    fn addresses_are_matched_against_ranges() {
        let from = |ip: &str| ip.parse().expect("address");
        let allowed = vec!["192.0.2.7".to_owned(), "2001:db8::/32".to_owned()];
        assert!(allowed_from(&[], from("203.0.113.1")));
        assert!(allowed_from(&allowed, from("192.0.2.7")));
        assert!(allowed_from(&allowed, from("2001:db8::1")));
        assert!(!allowed_from(&allowed, from("192.0.2.8")));
        assert!(!allowed_from(&["nonsense".to_owned()], from("192.0.2.7")));
    }
}

#[cfg(test)]
mod proxy_tests {
    use std::net::SocketAddr;

    use axum::{
        body::Body,
        extract::ConnectInfo,
        http::{Method, Request, header},
    };
    use http_body_util::BodyExt;
    use kurogane_db::{PgPool, users};
    use serde_json::Value;
    use tower::ServiceExt;
    use uuid::Uuid;

    use crate::{AppState, Config, auth::session, router};

    const ORIGIN: &str = "http://localhost:8080";
    const BASIC: (&str, &str) = ("authorization", "Basic eDp5");

    #[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
    async fn a_proxys_basic_header_changes_nothing(pool: PgPool) {
        let config = Config {
            listen: ([127, 0, 0, 1], 0).into(),
            public_url: ORIGIN.parse().expect("url"),
            trusted_proxies: Vec::new(),
            data_dir: "unused".into(),
            node_listen: ([127, 0, 0, 1], 0).into(),
            node_address: None,
            source_url: None,
        };
        let id = Uuid::now_v7();
        let user = users::NewUser {
            id,
            username: "ada",
            email: "ada@example.test",
            password_hash: "unused",
            is_admin: false,
        };
        users::create(&pool, &user).await.expect("user");
        let started = session::start(&pool, id, "127.0.0.1", &Default::default())
            .await
            .expect("session");
        let cookie = started.cookie.to_str().expect("ASCII");
        let cookie = cookie.split(';').next().expect("a pair");
        let app = router(AppState::new(pool, config));
        let call = async |method: Method, path: &str, headers: &[(&str, &str)]| {
            let mut request = Request::builder()
                .method(method)
                .uri(format!("/api/v1{path}"))
                .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1))));
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
            let request = request.body(Body::empty()).expect("request");
            let response = app.clone().oneshot(request).await.expect("infallible");
            let status = response.status().as_u16();
            let body = response.into_body().collect().await.expect("body");
            let body: Value = serde_json::from_slice(&body.to_bytes()).unwrap_or_default();
            (status, body["code"].as_str().unwrap_or_default().to_owned())
        };
        let cookie = ("cookie", cookie);
        let ours = (header::ORIGIN.as_str(), ORIGIN);
        let theirs = ("origin", "https://elsewhere.test");

        let (status, _) = call(Method::GET, "/auth/session", &[BASIC, cookie]).await;
        assert_eq!(status, 200);
        for headers in [&[BASIC, cookie][..], &[BASIC, cookie, theirs]] {
            let refused = call(Method::POST, "/auth/logout", headers).await;
            assert_eq!(refused, (403, "origin_mismatch".into()));
        }
        // None of these counts against the address, which would soon be refused.
        for _ in 0..40 {
            let alone = call(Method::GET, "/servers", &[BASIC]).await;
            assert_eq!(alone, (401, "unauthenticated".into()));
        }
        let bad = ("authorization", "Bearer no");
        let refused = call(Method::GET, "/servers", &[bad, cookie]).await;
        assert_eq!(refused, (401, "unauthenticated".into()));
        let (status, _) = call(Method::POST, "/auth/logout", &[BASIC, cookie, ours]).await;
        assert_eq!(status, 204);
        let (status, _) = call(Method::GET, "/auth/session", &[cookie]).await;
        assert_eq!(status, 401);
    }
}
