//! Sending email, as `docs/api/email.md` describes it. Letters wait in memory and are tried three
//! times. The panel's log says what kind of letter and how it went, never to whom or what.

mod letter;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use anyhow::Context;
use kurogane_core::ErrorCode;
use kurogane_db::email::{self, Settings};
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Tokio1Executor,
    address::Envelope,
    transport::smtp::{
        authentication::Credentials,
        client::{Tls, TlsParameters},
    },
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

pub(crate) use letter::{Letter, address};

use crate::{AppState, Problem};

const WAITING: usize = 100;
const SENDING: usize = 4;
/// The waits before each try. All three fit in [`GIVEN_UP_AFTER`].
const TRIES: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_secs(5),
    Duration::from_secs(300),
];
const GIVEN_UP_AFTER: Duration = Duration::from_secs(600);
const ONE_TRY: Duration = Duration::from_secs(30);

/// So many of something for each person in a stretch of time.
pub(crate) struct Limit {
    most: usize,
    within: Duration,
    taken: Mutex<HashMap<Uuid, Vec<Instant>>>,
}

impl Limit {
    pub(crate) fn new(most: usize, within: Duration) -> Self {
        Self {
            most,
            within,
            taken: Mutex::default(),
        }
    }

    /// Counts one more. At the limit nothing is counted and the error is the seconds to wait.
    pub(crate) fn take(&self, who: Uuid, now: Instant) -> Result<(), u64> {
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        let times = taken.entry(who).or_default();
        times.retain(|at| now.saturating_duration_since(*at) < self.within);
        match times.first() {
            Some(first) if times.len() >= self.most => {
                let wait = self.within - now.saturating_duration_since(*first);
                Err(wait.as_secs() + 1)
            }
            _ => {
                times.push(now);
                Ok(())
            }
        }
    }
}

/// A place among the letters that wait.
pub(crate) type Place = OwnedSemaphorePermit;

pub(crate) struct Mail {
    places: Arc<Semaphore>,
    sending: Semaphore,
    /// Reset links that accounts have asked for by themselves.
    pub(crate) resets: Limit,
    /// Invites to servers, by who sends them.
    pub(crate) invites: Limit,
    /// Letters that confirm an address, by who asks, since they may go to a stranger.
    pub(crate) confirmations: Limit,
    /// Test letters, by the admin who asks.
    pub(crate) tests: Limit,
}

impl Default for Mail {
    fn default() -> Self {
        let hour = Duration::from_secs(3600);
        Self {
            places: Arc::new(Semaphore::new(WAITING)),
            sending: Semaphore::new(SENDING),
            resets: Limit::new(3, hour),
            invites: Limit::new(20, hour),
            confirmations: Limit::new(5, hour),
            tests: Limit::new(10, Duration::from_secs(900)),
        }
    }
}

impl Mail {
    /// None when as many letters wait as may.
    pub(crate) fn place(&self) -> Option<Place> {
        self.places.clone().try_acquire_owned().ok()
    }
}

/// Refused unless a letter can be sent.
pub(crate) async fn set_up(state: &AppState) -> Result<(), Problem> {
    if email::is_set_up(&state.db).await? {
        Ok(())
    } else {
        Err(Problem::new(
            ErrorCode::Conflict,
            "Sending email is not set up.",
        ))
    }
}

/// A place for a letter that someone signed in asked for, taken before the change that the
/// letter is about.
pub(crate) async fn reserve(state: &AppState) -> Result<Place, Problem> {
    set_up(state).await?;
    state.mail.place().ok_or_else(|| Problem::rate_limited(60))
}

/// Sends the letter when it gets its turn.
pub(crate) fn post(state: &AppState, place: Place, letter: Letter) {
    let state = state.clone();
    tokio::spawn(async move {
        let _place = place;
        let began = Instant::now();
        for (tried, wait) in TRIES.into_iter().enumerate() {
            tokio::time::sleep(wait).await;
            let Ok(_turn) = state.mail.sending.acquire().await else {
                return;
            };
            if began.elapsed() > GIVEN_UP_AFTER {
                break;
            }
            match send(&state, &letter).await {
                Ok(()) => {
                    tracing::info!(kind = letter.kind, "sent an email");
                    return;
                }
                // Not the error itself: what a server answers may repeat the address.
                Err(_) => tracing::warn!(
                    kind = letter.kind,
                    tried = tried + 1,
                    "could not send an email"
                ),
            }
        }
        tracing::warn!(kind = letter.kind, "gave up on an email");
    });
}

/// Sends the letter now, with the settings as they are.
pub(crate) async fn send(state: &AppState, letter: &Letter) -> anyhow::Result<()> {
    let settings = email::get(&state.db)
        .await?
        .context("email is not set up")?;
    let from = address(&settings.from_address).context("the sender's address cannot be used")?;
    let panel = state.branding.shown();
    let message = letter.message(&from, &settings.from_name, panel.stored.name.as_deref());
    let envelope = Envelope::new(Some(from), vec![letter.to.clone()])?;
    let transport = transport(state, &settings)?;
    tokio::time::timeout(ONE_TRY, transport.send_raw(&envelope, message.as_bytes()))
        .await
        .context("the mail server took too long")??;
    Ok(())
}

fn transport(
    state: &AppState,
    settings: &Settings,
) -> anyhow::Result<AsyncSmtpTransport<Tokio1Executor>> {
    // With either kind of encryption the certificate is checked against the system's roots.
    let tls = match settings.security.as_str() {
        "tls" => Tls::Wrapper(TlsParameters::new(settings.host.clone())?),
        "starttls" => Tls::Required(TlsParameters::new(settings.host.clone())?),
        _ => Tls::None,
    };
    let mut builder =
        AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(settings.host.clone())
            .port(u16::try_from(settings.port)?)
            .tls(tls)
            .timeout(Some(ONE_TRY));
    if let Some(username) = &settings.username {
        let sealed = settings
            .password
            .as_ref()
            .context("the password has to be entered again")?;
        let password = state.secret_key()?.open(settings.id, sealed)?;
        builder = builder.credentials(Credentials::new(
            username.clone(),
            String::from_utf8(password)?,
        ));
    }
    Ok(builder.build())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use uuid::Uuid;

    use super::Limit;

    #[test]
    fn a_limit_frees_up_as_time_passes() {
        let limit = Limit::new(2, Duration::from_secs(60));
        let (who, start) = (Uuid::now_v7(), Instant::now());
        assert!(limit.take(who, start).is_ok() && limit.take(who, start).is_ok());
        assert_eq!(limit.take(who, start), Err(61));
        assert!(limit.take(Uuid::now_v7(), start).is_ok());
        assert!(limit.take(who, start + Duration::from_secs(60)).is_ok());
    }
}
