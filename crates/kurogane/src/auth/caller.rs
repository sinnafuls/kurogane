//! Who sends a request, and what that lets them do. A browser proves it with a session cookie
//! and a program with an API key; a key can do what its owner can do now, and of that only what
//! it was made for.

use std::{net::IpAddr, net::SocketAddr, time::Instant};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{HeaderMap, header, request::Parts},
};
use kurogane_core::{Access, ErrorCode, Permission, User, account::ActorKind};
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

/// What someone may act on: themselves, or themselves as far as an API key reaches.
#[derive(Clone, Debug)]
pub struct Caller {
    id: Uuid,
    admin: bool,
    /// Set for a key.
    permissions: Option<Vec<Permission>>,
    servers: Option<Vec<Uuid>>,
}

impl Caller {
    /// A person with all that they may do. Never for a request that a key may have sent.
    pub(crate) fn person(user: &User) -> Self {
        Self {
            id: user.id,
            admin: user.is_admin,
            permissions: None,
            servers: None,
        }
    }

    fn key(key: &api_keys::Key) -> Self {
        Self {
            id: key.user.id,
            admin: key.user.is_admin && key.admin,
            permissions: Some(key.permissions.clone()),
            servers: key.server_ids.clone(),
        }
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

    /// Whether the server is within reach at all.
    #[must_use]
    pub fn covers(&self, server_id: Uuid) -> bool {
        self.servers
            .as_ref()
            .is_none_or(|only| only.contains(&server_id))
    }

    /// `access` to a server, as far as this caller can use it.
    pub(crate) fn reach(&self, access: Access) -> Reach {
        Reach {
            access,
            only: self.permissions.clone(),
        }
    }
}

/// What a caller may do with one server: [`Access`], cut down to what an API key was made for.
#[derive(Clone, Debug)]
pub struct Reach {
    access: Access,
    only: Option<Vec<Permission>>,
}

impl Reach {
    fn holds(&self, permission: Permission) -> bool {
        self.only
            .as_ref()
            .is_none_or(|only| only.contains(&permission))
    }

    #[must_use]
    pub fn allows(&self, permission: Permission, suspended: bool) -> bool {
        self.holds(permission) && self.access.allows(permission, suspended)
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
    // A request with this header is judged by it alone, whatever cookies came with it.
    if parts.headers.contains_key(header::AUTHORIZATION) {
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

    use super::{Caller, allowed_from, bearer};

    fn key_caller(admin: bool, permissions: &[Permission]) -> Caller {
        Caller {
            id: Uuid::nil(),
            admin,
            permissions: Some(permissions.to_vec()),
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
