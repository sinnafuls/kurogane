//! Databases on their hosts: signing in to them and working off what is to be deleted. Their
//! rows are in `kurogane_db::databases`.

pub mod export;
mod host;
pub mod quote;
pub mod split;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use anyhow::{Context, anyhow};
use kurogane_db::databases::{self, Database, Host};
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

pub(crate) use self::host::{Failure, Login, Session, open_as_user, within};
use crate::AppState;

/// How often what could not be deleted is tried again.
const EVERY: Duration = Duration::from_secs(5);
/// Removing a large database takes its time, and nobody waits for it.
const REMOVAL: Duration = Duration::from_secs(120);
const CONNECTIONS_PER_HOST: usize = 4;

pub(crate) const PASSWORD_CHARS: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Who works on which database, and how many connections each host has.
#[derive(Default)]
pub struct Turns {
    databases: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    hosts: Mutex<HashMap<Uuid, Arc<Semaphore>>>,
    /// The databases that are being exported or imported.
    transferring: Arc<Mutex<HashSet<Uuid>>>,
}

/// How many exports and imports run at once.
const TRANSFERS: usize = 4;

/// One export or import, until dropped.
pub(crate) struct Transfer {
    all: Arc<Mutex<HashSet<Uuid>>>,
    database: Uuid,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.remove(&self.database);
    }
}

impl Turns {
    fn of(&self, database: Uuid) -> Arc<tokio::sync::Mutex<()>> {
        let mut all = self
            .databases
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // What nobody holds or waits for is forgotten.
        all.retain(|id, turn| *id == database || Arc::strong_count(turn) > 1);
        all.entry(database).or_default().clone()
    }

    /// None while this database is being exported or imported, or too many others are.
    pub(crate) fn transfer(&self, database: Uuid) -> Option<Transfer> {
        let mut all = self
            .transferring
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if all.len() >= TRANSFERS || !all.insert(database) {
            return None;
        }
        Some(Transfer {
            all: self.transferring.clone(),
            database,
        })
    }

    /// Waits until nothing else works on this database.
    pub(crate) async fn take(&self, database: Uuid) -> OwnedMutexGuard<()> {
        self.of(database).lock_owned().await
    }

    async fn connection(&self, host: Uuid) -> Option<OwnedSemaphorePermit> {
        let slots = self
            .hosts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(host)
            .or_insert_with(|| Arc::new(Semaphore::new(CONNECTIONS_PER_HOST)))
            .clone();
        slots.acquire_owned().await.ok()
    }
}

/// Text of `length` characters of `alphabet`, each as likely as the others.
pub(crate) fn random_text(alphabet: &[u8], length: usize) -> Result<String, Failure> {
    let fair = 256 - 256 % alphabet.len();
    let mut text = String::with_capacity(length);
    while text.len() < length {
        let mut bytes = [0; 64];
        getrandom::fill(&mut bytes)
            .map_err(|error| sqlx::Error::Io(std::io::Error::other(error.to_string())))?;
        let drawn = bytes
            .iter()
            .filter(|byte| usize::from(**byte) < fair)
            .map(|byte| char::from(alphabet[usize::from(*byte) % alphabet.len()]));
        text.extend(drawn.take(length - text.len()));
    }
    Ok(text)
}

/// The stored password of a host, in the clear. None once it was forgotten.
pub(crate) fn password_of(state: &AppState, host: &Host) -> anyhow::Result<Option<String>> {
    host.password
        .as_deref()
        .map(|sealed| {
            let opened = state.secret_key()?.open(host.id, sealed)?;
            String::from_utf8(opened).context("a stored password is not text")
        })
        .transpose()
}

/// Signs in to a registered host, with one of the few connections it gets.
pub(crate) async fn connect(
    state: &AppState,
    host: &Host,
) -> Result<(Session, OwnedSemaphorePermit), Failure> {
    let password = password_of(state, host)
        .map_err(|error| sqlx::Error::Configuration(error.into()))?
        .ok_or_else(|| {
            sqlx::Error::Configuration(anyhow!("the host's password was forgotten").into())
        })?;
    let slot = state
        .databases
        .connection(host.id)
        .await
        .ok_or(Failure::Busy)?;
    let login = Login {
        address: &host.address,
        port: host.port,
        tls: host.tls,
        username: &host.username,
        password: &password,
    };
    Ok((Session::open(&login).await?, slot))
}

/// Removes a database that is marked for deletion from its host and then forgets it. Left for
/// the next round while something else works on it, or when the host does not do it.
pub(crate) async fn remove_now(state: AppState, id: Uuid) {
    let turn = state.databases.of(id);
    let Ok(_turn) = turn.try_lock() else {
        return;
    };
    let database = match databases::get(&state.db, id).await {
        // One whose status is none of the others is being deleted.
        Ok(Some(database)) if database.status.is_none() => database,
        Ok(_) => return,
        Err(error) => {
            tracing::warn!(database = %id, %error, "could not read a database to delete");
            return;
        }
    };
    if let Err(failure) = remove_from_host(&state, &database).await {
        tracing::warn!(
            database = %database.name,
            host = %database.host.name,
            cause = %failure.describe(),
            "could not delete a database; it is tried again"
        );
    } else if let Err(error) = databases::remove(&state.db, id).await {
        tracing::warn!(database = %database.name, %error, "could not forget a deleted database");
    }
}

async fn remove_from_host(state: &AppState, database: &Database) -> Result<(), Failure> {
    within(REMOVAL, async {
        let (mut session, _slot) = connect(state, &database.host).await?;
        session
            .remove(
                database.id,
                &database.name,
                &database.username,
                &database.connect_from,
            )
            .await?;
        session.close().await;
        Ok(())
    })
    .await
}

/// Undoes what a restart cut short, and from then on works off what is to be deleted. Run before
/// the panel serves.
pub async fn start(state: &AppState) -> anyhow::Result<()> {
    databases::abandon_creating(&state.db).await?;
    let state = state.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(EVERY);
        loop {
            every.tick().await;
            match databases::deleting(&state.db).await {
                // Each in its own task, so that a host that hangs holds up no other.
                Ok(all) => {
                    for id in all {
                        tokio::spawn(remove_now(state.clone(), id));
                    }
                }
                Err(error) => tracing::warn!(%error, "could not look for databases to delete"),
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{PASSWORD_CHARS, random_text};

    #[test]
    fn random_text_keeps_to_its_alphabet() {
        let text = random_text(PASSWORD_CHARS, 300).expect("random");
        assert_eq!(text.len(), 300);
        assert!(text.bytes().all(|c| c.is_ascii_alphanumeric()), "{text}");
        assert_eq!(random_text(b"a", 5).expect("random"), "aaaaa");
    }
}
