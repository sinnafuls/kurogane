//! Copying servers from a Pterodactyl panel, as `docs/api/migration.md` describes it. The keys and
//! passwords of the other panels are only ever held here, in memory.

mod copy;
mod map;
mod source;

use std::{
    collections::{BTreeMap, HashMap, btree_map::Entry},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use kurogane_core::{
    ErrorCode,
    migration::{Migration, SourceNode, SourceServer},
};
use kurogane_db::migrations as db;
use tokio::sync::{Semaphore, watch};
use uuid::Uuid;

pub(crate) use copy::{Asker, begin, cancel, resume};
use source::{Source, SourceError};

use crate::{AppState, Problem, admin, email::Limit, supervisor};

/// How long a key and a password are held.
const HELD_FOR: Duration = Duration::from_secs(24 * 3600);
const AT_ONCE: usize = 2;
const MAX_KEY_BYTES: usize = 256;
const MAX_PASSWORD_BYTES: usize = 1024;
const MAX_URL_BYTES: usize = 2048;

/// No `Debug`: it holds the key and the password.
struct Session {
    source: Source,
    password: String,
    /// The administrator's username there, which SFTP signs in with.
    username: String,
    nodes: Vec<source::Node>,
    available: Vec<SourceServer>,
    /// Filled in after the connection is made, as each server has to be asked for its own.
    states: Mutex<HashMap<String, String>>,
    since: Instant,
}

/// A copy that is under way or waits.
struct Running {
    cancel: watch::Sender<bool>,
    node_id: Uuid,
    /// The numbers it has on the source.
    ports: Vec<i32>,
}

pub(crate) struct Migrations {
    sessions: Mutex<HashMap<Uuid, Arc<Session>>>,
    /// New connections, by who asks.
    connects: Limit,
    /// Who is being copied or waits for it.
    running: Mutex<HashMap<Uuid, Running>>,
    places: Arc<Semaphore>,
    /// One request at a time queues servers, so that two cannot queue the same one.
    queueing: tokio::sync::Mutex<()>,
}

impl Default for Migrations {
    fn default() -> Self {
        Self {
            sessions: Mutex::default(),
            connects: Limit::new(10, Duration::from_secs(15 * 60)),
            running: Mutex::default(),
            places: Arc::new(Semaphore::new(AT_ONCE)),
            queueing: tokio::sync::Mutex::default(),
        }
    }
}

impl Migrations {
    /// The port numbers that other copies to this node are to keep.
    fn wanted_by_others(&self, item_id: Uuid, node_id: Uuid) -> Vec<i32> {
        let running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        running
            .iter()
            .filter(|(id, copy)| **id != item_id && copy.node_id == node_id)
            .flat_map(|(_, copy)| copy.ports.iter().copied())
            .collect()
    }

    fn session(&self, id: Uuid) -> Option<Arc<Session>> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        sessions.retain(|_, session| session.since.elapsed() < HELD_FOR);
        sessions.get(&id).cloned()
    }

    fn hold(self: &Arc<Self>, id: Uuid, session: Arc<Session>) {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, session);
        let held = self.clone();
        // Gone on time also when nobody asks again.
        tokio::spawn(async move {
            tokio::time::sleep(HELD_FOR).await;
            held.forget(id);
        });
    }

    fn forget(&self, id: Uuid) {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
    }
}

fn invalid(field: &str, message: impl Into<String>) -> Problem {
    Problem::validation(vec![kurogane_core::FieldError {
        field: field.to_owned(),
        message: message.into(),
    }])
}

fn conflict(message: impl Into<String>) -> Problem {
    Problem::new(ErrorCode::Conflict, message.into())
}

fn gone() -> Problem {
    conflict("The key and the password are not held any more. Connect again.")
}

/// The address as it is stored, and what it says.
fn address(text: &str) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(text.trim()).ok()?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.as_str().len() <= MAX_URL_BYTES;
    plain.then_some(url)
}

/// A node's address, fit to be given to a node here.
fn host_of(node: &source::Node) -> Option<&str> {
    let host = node.fqdn.as_str();
    let fits = (1..=253).contains(&host.len())
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-:[]_".contains(c));
    (fits && node.daemon_sftp != 0).then_some(host)
}

/// Why a server cannot be copied, as far as the lists say.
fn problems(
    server: &source::Server,
    node: Option<&source::Node>,
    owner: Option<&source::User>,
) -> Vec<String> {
    let mut problems = Vec::new();
    let mut add = |text: &str| problems.push(text.to_owned());
    if server.suspended || server.status.as_deref() == Some("suspended") {
        add("It is suspended, and Wings lets nobody read it.");
    }
    match server.status.as_deref() {
        Some("installing") => add("It is being installed."),
        Some("install_failed") => add("Its install failed, and its files cannot be read."),
        Some("restoring_backup") => add("A backup is being restored into it."),
        _ => {}
    }
    match node {
        None => add("Its node is not in the list."),
        Some(node) if node.maintenance_mode => add("Its node is in maintenance."),
        Some(node) if host_of(node).is_none() => add("Its node has no usable SFTP address."),
        Some(_) => {}
    }
    if owner.is_none_or(|owner| admin::check_email(&owner.email).is_err()) {
        add("Its owner's email address is not accepted here.");
    }
    if server.allocations().next().is_none() {
        add("It has no port.");
    }
    problems
}

/// Reads what is on the source and keeps the connection.
pub(crate) async fn connect(
    state: &AppState,
    asker: &Asker,
    url: &str,
    key: String,
    password: String,
) -> Result<Uuid, Problem> {
    state
        .migrations
        .connects
        .take(asker.user_id, Instant::now())
        .map_err(Problem::rate_limited)?;
    let url = address(url).ok_or_else(|| {
        invalid(
            "url",
            "Use the panel's address, such as https://panel.example.com.",
        )
    })?;
    let visible = key.bytes().all(|b| b.is_ascii_graphic());
    if !key.starts_with("ptlc_") || !visible || key.len() > MAX_KEY_BYTES {
        return Err(invalid(
            "api_key",
            "Use an account key, which starts with ptlc_.",
        ));
    }
    if password.is_empty() || password.len() > MAX_PASSWORD_BYTES || password.contains('\0') {
        return Err(invalid("password", "Enter that account's password."));
    }
    let shown = url.as_str().trim_end_matches('/').to_owned();
    let host = url.host_str().unwrap_or_default().to_owned();
    let unread = |error: SourceError| {
        let field = match error {
            SourceError::Refused => "api_key",
            _ => "url",
        };
        invalid(field, error.to_string())
    };
    let source = Source::new(url, &key).map_err(unread)?;
    let account = source.account().await.map_err(unread)?;
    if !account.admin {
        return Err(invalid("api_key", "Use a key of an administrator there."));
    }
    let nodes = source.nodes().await.map_err(unread)?;
    let users = source.users().await.map_err(unread)?;
    let servers = source.servers().await.map_err(unread)?;
    let users: HashMap<i64, &source::User> = users.iter().map(|user| (user.id, user)).collect();
    let mut eggs = BTreeMap::new();
    let mut available = Vec::new();
    for server in &servers {
        let of = (server.nest, server.egg);
        if let Entry::Vacant(slot) = eggs.entry(of) {
            let egg = source.egg(server.nest, server.egg).await.map_err(unread)?;
            slot.insert(map::shown(&egg.name));
        }
        let node = nodes.iter().find(|node| node.id == server.node);
        let owner = users.get(&server.user).copied();
        let mut ports: Vec<_> = server.allocations().collect();
        ports.sort_by_key(|a| (a.id != server.allocation, a.port));
        available.push(SourceServer {
            id: server.uuid.to_string(),
            name: map::shown(&server.name),
            node_id: server.node,
            owner_email: owner
                .map(|o| map::shown_email(&o.email))
                .unwrap_or_default(),
            template: eggs.get(&of).cloned().unwrap_or_default(),
            state: None,
            limits: map::limits(&server.limits),
            ports: ports.iter().map(|a| a.port).collect(),
            problems: problems(server, node, owner),
        });
    }
    let id = Uuid::now_v7();
    let note = db::connected(&asker.actor, id, &host);
    db::insert(&state.db, id, &shown, asker.user_id, &note).await?;
    let session = Arc::new(Session {
        source,
        password,
        username: account.username,
        nodes,
        available,
        states: Mutex::default(),
        since: Instant::now(),
    });
    state.migrations.hold(id, session);
    tokio::spawn(ask_states(state.clone(), id));
    Ok(id)
}

/// Asks what each server is doing, one at a time.
async fn ask_states(state: AppState, id: Uuid) {
    let Some(session) = state.migrations.session(id) else {
        return;
    };
    for server in session.available.iter().filter(|s| s.problems.is_empty()) {
        // Forgotten meanwhile.
        if state.migrations.session(id).is_none() {
            return;
        }
        let Ok(uuid) = Uuid::parse_str(&server.id) else {
            continue;
        };
        if let Ok(resources) = session.source.resources(uuid).await {
            session
                .states
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(
                    server.id.clone(),
                    supervisor::clean(&resources.current_state),
                );
        }
    }
}

pub(crate) async fn view(state: &AppState, row: db::Migration) -> Result<Migration, Problem> {
    let servers = db::items(&state.db, row.id).await?;
    let session = state.migrations.session(row.id);
    let mut nodes = Vec::new();
    let mut available = Vec::new();
    if let Some(session) = &session {
        nodes = session
            .nodes
            .iter()
            .map(|node| SourceNode {
                id: node.id,
                name: map::shown(&node.name),
                host: host_of(node).unwrap_or_default().to_owned(),
                sftp_port: node.daemon_sftp,
            })
            .collect();
        let states = session
            .states
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        available = session.available.clone();
        for server in &mut available {
            server.state = states.get(&server.id).cloned();
        }
    }
    Ok(Migration {
        id: row.id,
        url: row.url,
        created_at: row.created_at,
        connected: session.is_some(),
        nodes,
        available,
        servers,
    })
}

async fn found(state: &AppState, id: Uuid) -> Result<db::Migration, Problem> {
    db::find(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)
}

pub(crate) async fn one(state: &AppState, id: Uuid) -> Result<Migration, Problem> {
    let row = found(state, id).await?;
    view(state, row).await
}

/// Forgets the key, the password and the list.
pub(crate) async fn remove(state: &AppState, id: Uuid) -> Result<(), Problem> {
    let _turn = state.migrations.queueing.lock().await;
    found(state, id).await?;
    let under_way = db::items(&state.db, id).await?.iter().any(|item| {
        use kurogane_core::migration::CopyStatus;
        matches!(item.status, CopyStatus::Waiting | CopyStatus::Copying)
    });
    if under_way {
        return Err(conflict(
            "A server is being copied. Cancel it or wait for it.",
        ));
    }
    state.migrations.forget(id);
    db::remove(&state.db, id).await?;
    Ok(())
}

/// The host key that a node here sees on a node of the source.
pub(crate) async fn host_key(
    state: &AppState,
    id: Uuid,
    source_node_id: i64,
    node_id: Uuid,
) -> Result<String, Problem> {
    found(state, id).await?;
    let session = state.migrations.session(id).ok_or_else(gone)?;
    let node = session
        .nodes
        .iter()
        .find(|node| node.id == source_node_id)
        .ok_or_else(|| invalid("source_node_id", "There is no such node there."))?;
    let host = host_of(node).ok_or_else(|| conflict("That node has no usable SFTP address."))?;
    if !kurogane_db::servers::node_exists(&state.db, node_id).await? {
        return Err(invalid("node_id", "There is no such node."));
    }
    let answer = state
        .hub
        // Only admins get this far.
        .host_key(node_id, host.to_owned(), node.daemon_sftp, true)
        .await
        .map_err(|_| Problem::new(ErrorCode::NodeOffline, "The node did not answer."))?;
    if is_fingerprint(&answer.fingerprint) {
        Ok(answer.fingerprint)
    } else {
        let why = supervisor::clean(&answer.error);
        Err(conflict(format!("The host key could not be read: {why}")))
    }
}

pub(crate) fn is_fingerprint(text: &str) -> bool {
    text.strip_prefix("SHA256:").is_some_and(|hash| {
        (43..=44).contains(&hash.len())
            && hash
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c))
    })
}
