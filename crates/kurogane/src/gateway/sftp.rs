//! Answers a node's questions about SFTP sign-ins and open sessions.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex, PoisonError},
    time::Instant,
};

use kurogane_core::{
    ErrorCode, Permission, User,
    account::{ActivityArea, ActorKind},
};
use kurogane_db::{
    audit::{Actor, Note},
    servers, sftp, ssh_keys,
};
use kurogane_proto::v1::{PanelMessage, SftpAccess, SftpLogin, SftpRenew, panel_message};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tonic::Status;
use uuid::Uuid;

use crate::{
    AppState, Problem,
    api::servers::load_for,
    auth::{
        Caller,
        limiter::{Account, RateLimiter},
        password::Verifier,
    },
};

const MAX_USERNAME_BYTES: usize = 254;
const MAX_PASSWORD_BYTES: usize = 1024;
/// Passwords checked at once for all nodes together, apart from those of web sign-ins.
const HASHING: usize = 2;
/// Sign-ins of one connection that wait or are being checked. More are refused.
const LOGINS_WAITING: usize = 16;
/// Renewals of one connection that wait or are being answered. The daemon holds 128 sessions.
const RENEWALS_WAITING: usize = 256;
/// Far more than any key that is accepted.
const MAX_KEY_BYTES: usize = 1024;
/// Of these, how many may use the database at once.
const RENEWALS_AT_ONCE: usize = 4;

/// What every connection shares.
pub struct Gate {
    passwords: Verifier,
    nodes: Mutex<HashMap<Uuid, Arc<Bounds>>>,
}

/// The limits of one node. They outlast its connections, so that connecting again gets it
/// no more, and what it says of client addresses and names counts only against itself.
struct Bounds {
    limiter: RateLimiter,
    /// Offers of keys that would not do, by address. Apart from failed sign-ins, since clients
    /// offer every key they have, but not without end, or offers would tell who has which key.
    offers: RateLimiter,
    logins: Arc<Semaphore>,
    /// One password at a time.
    hashing: Arc<Semaphore>,
    renewals: Arc<Semaphore>,
    renewing: Arc<Semaphore>,
}

impl Default for Bounds {
    fn default() -> Self {
        Self {
            limiter: RateLimiter::default(),
            offers: RateLimiter::default(),
            logins: Arc::new(Semaphore::new(LOGINS_WAITING)),
            hashing: Arc::new(Semaphore::new(1)),
            renewals: Arc::new(Semaphore::new(RENEWALS_WAITING)),
            renewing: Arc::new(Semaphore::new(RENEWALS_AT_ONCE)),
        }
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            passwords: Verifier::with_permits(HASHING),
            nodes: Mutex::default(),
        }
    }
}

/// The questions of one node's connection.
pub struct Desk {
    state: AppState,
    gate: Arc<Gate>,
    bounds: Arc<Bounds>,
    node_id: Uuid,
    out: mpsc::Sender<Result<PanelMessage, Status>>,
}

impl Desk {
    pub fn new(
        state: AppState,
        gate: Arc<Gate>,
        node_id: Uuid,
        out: mpsc::Sender<Result<PanelMessage, Status>>,
    ) -> Self {
        let bounds = gate
            .nodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(node_id)
            .or_default()
            .clone();
        Self {
            state,
            gate,
            bounds,
            node_id,
            out,
        }
    }

    pub fn login(&self, request: SftpLogin) {
        // The answer repeats the ID, so it is not one of any size.
        if Uuid::parse_str(&request.id).is_err() {
            return;
        }
        let Ok(place) = self.bounds.logins.clone().try_acquire_owned() else {
            answer(&self.out, denied(request.id));
            return;
        };
        let state = self.state.clone();
        let gate = self.gate.clone();
        let bounds = self.bounds.clone();
        let out = self.out.clone();
        let node_id = self.node_id;
        tokio::spawn(async move {
            let _place: OwnedSemaphorePermit = place;
            // A key needs no hashing, only the database, which renewals share.
            let turns = if request.public_key.is_empty() {
                &bounds.hashing
            } else {
                &bounds.renewing
            };
            let Ok(_turn) = turns.acquire().await else {
                return;
            };
            // Nobody is left to hear the answer.
            if out.is_closed() {
                return;
            }
            let id = request.id.clone();
            let signed_in = if request.public_key.is_empty() {
                sign_in(&state, &gate, &bounds.limiter, node_id, request).await
            } else {
                by_key(&state, &bounds.offers, node_id, request).await
            };
            let access = match signed_in {
                Ok(Some(access)) => access,
                Ok(None) => denied(id),
                Err(problem) => {
                    tracing::warn!(%node_id, detail = %problem.detail, "an SFTP sign-in failed");
                    denied(id)
                }
            };
            answer_unless_moving(&state, &out, access);
        });
    }

    pub fn renew(&self, request: SftpRenew) {
        if Uuid::parse_str(&request.id).is_err() {
            return;
        }
        // Unanswered, a session lasts for 30 seconds more, so the node asks again.
        let Ok(place) = self.bounds.renewals.clone().try_acquire_owned() else {
            return;
        };
        let state = self.state.clone();
        let bounds = self.bounds.clone();
        let out = self.out.clone();
        let node_id = self.node_id;
        tokio::spawn(async move {
            let _place = place;
            let Ok(_turn) = bounds.renewing.acquire().await else {
                return;
            };
            match still(&state, node_id, &request).await {
                Ok(Some(access)) => answer_unless_moving(&state, &out, access),
                Ok(None) => answer(&out, denied(request.id)),
                // No answer: the database may be back before the session runs out.
                Err(problem) => {
                    tracing::warn!(%node_id, detail = %problem.detail, "could not renew an SFTP session");
                }
            }
        });
    }
}

fn denied(id: String) -> SftpAccess {
    SftpAccess {
        id,
        ..Default::default()
    }
}

/// A server that is being moved or changed can only be read: what is written now would be left
/// behind, or be in the change's way.
fn answer_unless_moving(
    state: &AppState,
    out: &mpsc::Sender<Result<PanelMessage, Status>>,
    mut access: SftpAccess,
) {
    let Ok(server_id) = Uuid::parse_str(&access.server_id) else {
        return answer(out, access);
    };
    state.hub.unless_moving(server_id, |moving| {
        if moving {
            let write = Permission::FilesWrite.as_str();
            access.permissions.retain(|permission| permission != write);
        }
        answer(out, access);
    });
}

fn answer(out: &mpsc::Sender<Result<PanelMessage, Status>>, access: SftpAccess) {
    // A full queue means that the node has stopped reading.
    let _ = out.try_send(Ok(PanelMessage {
        message: Some(panel_message::Message::SftpAccess(access)),
    }));
}

/// The user's name and the server's last 12 hex digits, taken from the right because a
/// name may hold dots.
fn parts(username: &str) -> Option<(&str, &str)> {
    let (name, suffix) = username.rsplit_once('.')?;
    (!name.is_empty() && suffix.len() == 12 && suffix.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some((name, suffix))
}

/// What `user` may do with the server over SFTP, or nothing when they may not sign in.
async fn granted(
    state: &AppState,
    user: &User,
    server_id: Uuid,
) -> Result<Option<Vec<String>>, Problem> {
    match load_for(
        state,
        &Caller::person(user),
        server_id,
        Permission::FilesSftp,
    )
    .await
    {
        Ok((row, access)) => Ok(Some(
            Permission::ALL
                .iter()
                .filter(|permission| access.allows(**permission, row.suspended))
                .map(|permission| permission.as_str().to_owned())
                .collect(),
        )),
        Err(problem) if matches!(problem.code, ErrorCode::NotFound | ErrorCode::Forbidden) => {
            Ok(None)
        }
        Err(problem) => Err(problem),
    }
}

async fn sign_in(
    state: &AppState,
    gate: &Gate,
    limiter: &RateLimiter,
    node_id: Uuid,
    request: SftpLogin,
) -> Result<Option<SftpAccess>, Problem> {
    let SftpLogin {
        id,
        username,
        password,
        client_ip,
        public_key: _,
        key_proved: _,
    } = request;
    if username.len() > MAX_USERNAME_BYTES || password.len() > MAX_PASSWORD_BYTES {
        return Ok(None);
    }
    let ip = client_address(&client_ip);
    // PostgreSQL text cannot hold NUL, so such a name belongs to nobody.
    let found = match parts(&username).filter(|_| !username.contains('\0')) {
        Some((name, suffix)) => sftp::find_login(&state.db, node_id, name, suffix).await?,
        None => None,
    };
    let account = found.as_ref().map_or_else(
        || Account::unknown(&username.to_lowercase()),
        |found| Account::User(found.id),
    );
    let Ok(attempt) = limiter.reserve_from_anywhere(account, ip, Instant::now()) else {
        return Ok(None);
    };
    // The same work whether or not there is such a password.
    let stored = found.as_ref().map(|found| found.password_hash.clone());
    let right = match gate.passwords.verify(password, stored).await {
        Ok(right) => right,
        Err(error) => {
            limiter.abandoned(attempt);
            return Err(Problem::internal(&error));
        }
    };
    let Some(found) = found.filter(|_| right) else {
        return Ok(None);
    };
    limiter.succeeded(attempt);
    let by = SignIn {
        credential_id: found.id,
        server_id: found.server_id,
        user: found.user,
        ip,
        key_name: None,
    };
    let Some((permissions, note)) = by.allowed(state).await? else {
        return Ok(None);
    };
    // Replaced or deleted while it was being checked.
    if !sftp::used(&state.db, found.id, &note).await? {
        return Ok(None);
    }
    Ok(Some(by.access(id, permissions)))
}

/// A sign-in with a public key. The node asks when the key is offered, which gets no more than
/// whether it would do, and again once the client has proved that it holds it.
async fn by_key(
    state: &AppState,
    offers: &RateLimiter,
    node_id: Uuid,
    request: SftpLogin,
) -> Result<Option<SftpAccess>, Problem> {
    let SftpLogin {
        id,
        username,
        password,
        client_ip,
        public_key,
        key_proved,
    } = request;
    if !password.is_empty()
        || username.len() > MAX_USERNAME_BYTES
        || public_key.len() > MAX_KEY_BYTES
    {
        return Ok(None);
    }
    let ip = client_address(&client_ip);
    if offers.address_allowed(ip, Instant::now()).is_err() {
        return Ok(None);
    }
    let found = match parts(&username).filter(|_| !username.contains('\0')) {
        Some((name, suffix)) => {
            ssh_keys::find_login(&state.db, node_id, name, suffix, &public_key).await?
        }
        None => None,
    };
    let allowed = match found {
        Some(found) => {
            let by = SignIn {
                credential_id: found.id,
                server_id: found.server_id,
                user: found.user,
                ip,
                key_name: Some(found.name),
            };
            by.allowed(state).await?.map(|allowed| (by, allowed))
        }
        None => None,
    };
    let Some((by, (permissions, note))) = allowed else {
        offers.address_failed(ip, Instant::now());
        return Ok(None);
    };
    if !key_proved {
        return Ok(Some(SftpAccess {
            id,
            allowed: true,
            ..Default::default()
        }));
    }
    // Deleted while it was being checked.
    if !ssh_keys::used(&state.db, by.credential_id, &note).await? {
        return Ok(None);
    }
    Ok(Some(by.access(id, permissions)))
}

fn client_address(text: &str) -> IpAddr {
    text.parse()
        .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |ip: IpAddr| {
            ip.to_canonical()
        })
}

/// Whose credential was accepted, for which server.
struct SignIn {
    credential_id: Uuid,
    server_id: Uuid,
    user: User,
    ip: IpAddr,
    key_name: Option<String>,
}

impl SignIn {
    /// What they may do over SFTP and the entry that records the sign-in, or nothing when they
    /// may not sign in.
    async fn allowed(&self, state: &AppState) -> Result<Option<(Vec<String>, Note)>, Problem> {
        let Some(permissions) = granted(state, &self.user, self.server_id).await? else {
            return Ok(None);
        };
        let Some(server) = servers::find(&state.db, self.server_id).await? else {
            return Ok(None);
        };
        let actor = Actor {
            kind: ActorKind::User,
            id: Some(self.user.id),
            name: Some(self.user.username.clone()),
            api_key: None,
            ip: (!self.ip.is_unspecified()).then(|| self.ip.to_string()),
        };
        let area = Some(ActivityArea::Files);
        let mut note = Note::server(&actor, "sftp.login", area, server.id, &server.name);
        if let Some(name) = &self.key_name {
            note = note.with("key", name.as_str());
        }
        Ok(Some((permissions, note)))
    }

    fn access(&self, id: String, permissions: Vec<String>) -> SftpAccess {
        SftpAccess {
            id,
            allowed: true,
            server_id: self.server_id.to_string(),
            credential_id: self.credential_id.to_string(),
            permissions,
        }
    }
}

async fn still(
    state: &AppState,
    node_id: Uuid,
    request: &SftpRenew,
) -> Result<Option<SftpAccess>, Problem> {
    let (Ok(credential_id), Ok(server_id)) = (
        Uuid::parse_str(&request.credential_id),
        Uuid::parse_str(&request.server_id),
    ) else {
        return Ok(None);
    };
    let Some(user) = sftp::session_user(&state.db, node_id, credential_id, server_id).await? else {
        return Ok(None);
    };
    Ok(granted(state, &user, server_id)
        .await?
        .map(|permissions| SftpAccess {
            id: request.id.clone(),
            allowed: true,
            server_id: server_id.to_string(),
            credential_id: credential_id.to_string(),
            permissions,
        }))
}

#[cfg(test)]
mod tests {
    use super::parts;

    #[test]
    fn usernames_are_read_from_the_right() {
        assert_eq!(parts("a.b.c.0123456789ab"), Some(("a.b.c", "0123456789ab")));
        for bad in [
            "",
            "alice",
            "alice.",
            ".0123456789ab",
            "alice.0123456789a",
            "alice.0123456789abc",
            "alice.0123456789ag",
        ] {
            assert_eq!(parts(bad), None, "{bad}");
        }
    }
}
