//! What the panel says about an SFTP client: who may sign in, and what a session may still do.

use std::{
    net::IpAddr,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

use kurogane_core::permission::Permission;
use kurogane_proto::v1::{SftpAccess, SftpLogin, SftpRenew, node_message::Message};
use tokio::{
    task::JoinSet,
    time::{Instant, interval_at, sleep_until, timeout},
};
use uuid::Uuid;

use crate::node::Node;

const SIGN_IN_WITHIN: Duration = Duration::from_secs(10);
/// Lost access has to end a session within 5 seconds, the answer included.
const RENEW_EVERY: Duration = Duration::from_secs(3);
/// A session ends when the panel has not answered for this long.
const SILENCE: Duration = Duration::from_secs(30);

const READ: u8 = 1;
const WRITE: u8 = 2;

/// What a signed-in client may do, as the panel last said it.
pub struct Grant {
    pub server: Uuid,
    credential: String,
    rights: AtomicU8,
}

fn rights(permissions: &[String]) -> u8 {
    permissions
        .iter()
        .map(|name| match Permission::parse(name) {
            Some(Permission::FilesRead) => READ,
            Some(Permission::FilesWrite) => WRITE,
            _ => 0,
        })
        .fold(0, |all, one| all | one)
}

impl Grant {
    pub fn can_read(&self) -> bool {
        self.rights.load(Ordering::Relaxed) & READ != 0
    }

    pub fn can_write(&self) -> bool {
        self.rights.load(Ordering::Relaxed) & WRITE != 0
    }

    fn first(access: &SftpAccess) -> Option<Self> {
        if !access.allowed || access.credential_id.is_empty() {
            return None;
        }
        Some(Self {
            server: Uuid::parse_str(&access.server_id).ok()?,
            credential: access.credential_id.clone(),
            rights: AtomicU8::new(rights(&access.permissions)),
        })
    }

    /// False when the session has to end.
    fn renewed(&self, access: &SftpAccess) -> bool {
        let same = Uuid::parse_str(&access.server_id) == Ok(self.server)
            && access.credential_id == self.credential;
        if !access.allowed || !same {
            return false;
        }
        self.rights
            .store(rights(&access.permissions), Ordering::Relaxed);
        true
    }
}

/// Removes a question that nobody waits for any more.
struct Question<'a> {
    node: &'a Node,
    id: String,
}

impl Drop for Question<'_> {
    fn drop(&mut self) {
        self.node.shared().forget_question(&self.id);
    }
}

/// None when there is no panel to ask, or no answer in time.
async fn ask(
    node: &Node,
    within: Duration,
    question: impl FnOnce(String) -> Message,
) -> Option<SftpAccess> {
    let id = Uuid::now_v7().to_string();
    let answered = node.shared().ask(&id, question(id.clone()))?;
    let _question = Question { node, id };
    timeout(within, answered).await.ok()?.ok()
}

/// What a client signs in with.
pub enum Secret<'a> {
    Password(&'a str),
    /// A public key in SSH wire format, which the client has proved that it holds.
    ProvedKey(Vec<u8>),
}

async fn login(
    node: &Node,
    username: &str,
    client: IpAddr,
    password: &str,
    public_key: Vec<u8>,
    key_proved: bool,
) -> Option<SftpAccess> {
    ask(node, SIGN_IN_WITHIN, |id| {
        Message::SftpLogin(SftpLogin {
            id,
            username: username.to_owned(),
            password: password.to_owned(),
            client_ip: client.to_string(),
            public_key,
            key_proved,
        })
    })
    .await
}

/// Whether this key would let its holder in. It grants nothing: anyone may offer any key.
pub async fn would_take(node: &Node, username: &str, key: Vec<u8>, client: IpAddr) -> bool {
    let access = login(node, username, client, "", key, false).await;
    access.is_some_and(|access| access.allowed)
}

/// None for a sign-in that is refused, for whatever reason.
pub async fn sign_in(
    node: &Node,
    username: &str,
    secret: Secret<'_>,
    client: IpAddr,
) -> Option<Grant> {
    let access = match secret {
        Secret::Password(password) => {
            login(node, username, client, password, Vec::new(), false).await
        }
        Secret::ProvedKey(key) => login(node, username, client, "", key, true).await,
    }?;
    let grant = Grant::first(&access)?;
    // The panel only lets in for this node's servers; one it does not hold has no files.
    node.files(grant.server).is_some().then_some(grant)
}

/// Asks every few seconds whether the session may go on. Returns when it may not.
pub async fn keep(node: Arc<Node>, grant: Arc<Grant>) {
    let mut every = interval_at(Instant::now() + RENEW_EVERY, RENEW_EVERY);
    let mut asked = JoinSet::new();
    let mut until = Instant::now() + SILENCE;
    loop {
        tokio::select! {
            () = sleep_until(until) => return,
            _ = every.tick() => {
                let (node, grant) = (node.clone(), grant.clone());
                // A slow answer still counts, so the next question does not wait for it.
                asked.spawn(async move {
                    ask(&node, SILENCE, |id| {
                        Message::SftpRenew(SftpRenew {
                            id,
                            credential_id: grant.credential.clone(),
                            server_id: grant.server.to_string(),
                        })
                    })
                    .await
                });
            }
            Some(answered) = asked.join_next() => {
                if let Ok(Some(access)) = answered {
                    if !grant.renewed(&access) {
                        return;
                    }
                    until = Instant::now() + SILENCE;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use kurogane_proto::v1::SftpAccess;

    use super::Grant;

    #[test]
    fn a_session_follows_the_latest_answer_and_ends_when_it_is_about_something_else() {
        let access = |permissions: &[&str]| SftpAccess {
            allowed: true,
            server_id: "0190b5a4-7c1e-7000-8000-000000000001".into(),
            credential_id: "one".into(),
            permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
            ..Default::default()
        };
        let grant = Grant::first(&access(&["files.read", "files.write", "new.thing"]));
        let grant = grant.expect("allowed");
        assert!(grant.can_read() && grant.can_write());
        assert!(grant.renewed(&access(&["files.read"])));
        assert!(grant.can_read() && !grant.can_write());
        assert!(grant.renewed(&access(&["files.write"])));
        assert!(!grant.can_read() && grant.can_write());

        let mut other = access(&[]);
        other.credential_id = "two".into();
        assert!(!grant.renewed(&other));
        other = access(&[]);
        other.server_id = "0190b5a4-7c1e-7000-8000-000000000002".into();
        assert!(!grant.renewed(&other));
        other = access(&[]);
        other.allowed = false;
        assert!(!grant.renewed(&other) && Grant::first(&other).is_none());
    }
}
