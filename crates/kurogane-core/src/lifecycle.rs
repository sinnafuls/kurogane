//! The server lifecycle. A transition that [`State::next`] does not list is rejected.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Known to the panel, but its install has not begun.
    Created,
    Installing,
    InstallFailed,
    Offline,
    Starting,
    Running,
    Stopping,
    Crashed,
}

/// Something that happened to a server, or that someone asked of it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    /// The first install begins.
    Install,
    InstallSucceeded,
    /// The install script failed or ran out of time.
    InstallFailed,
    Reinstall,
    Start,
    /// The ready pattern was seen, or the template defines none.
    Ready,
    /// A stop, or the first half of a restart.
    Stop,
    Kill,
    /// The container ended. Whether that was asked for follows from the state.
    Exited {
        code: i64,
    },
}

/// The event is not allowed in this state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rejected {
    pub state: State,
    pub event: Event,
}

impl State {
    pub const ALL: [Self; 8] = [
        Self::Created,
        Self::Installing,
        Self::InstallFailed,
        Self::Offline,
        Self::Starting,
        Self::Running,
        Self::Stopping,
        Self::Crashed,
    ];

    /// The state after `event`. A restart is a stop followed, once offline, by a start.
    pub fn next(self, event: Event) -> Result<Self, Rejected> {
        use State::{
            Crashed, Created, InstallFailed, Installing, Offline, Running, Starting, Stopping,
        };
        Ok(match (self, event) {
            (Created, Event::Install) | (InstallFailed | Offline | Crashed, Event::Reinstall) => {
                Installing
            }
            (Installing, Event::InstallSucceeded)
            | (Starting | Running | Stopping, Event::Kill)
            | (Stopping, Event::Exited { .. })
            | (Starting | Running, Event::Exited { code: 0 }) => Offline,
            (Installing, Event::InstallFailed) => InstallFailed,
            (Offline | Crashed, Event::Start) => Starting,
            (Starting, Event::Ready) => Running,
            (Starting | Running, Event::Stop) => Stopping,
            (Starting | Running, Event::Exited { .. }) => Crashed,
            (state, event) => return Err(Rejected { state, event }),
        })
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Installing => "installing",
            Self::InstallFailed => "install_failed",
            Self::Offline => "offline",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Crashed => "crashed",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == text)
    }

    /// Whether the server's own container exists and runs.
    #[must_use]
    pub fn is_live(self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Stopping)
    }
}

const RESTART_DELAYS: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(60),
];
const STABLE_AFTER: Duration = Duration::from_secs(10 * 60);

/// Decides whether a crashed server is started again, and when.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CrashBackoff {
    restarts: usize,
}

impl CrashBackoff {
    /// Continues from a stored count, so that restarting the daemon does not reset it.
    #[must_use]
    pub fn from_restarts(restarts: usize) -> Self {
        Self { restarts }
    }

    #[must_use]
    pub fn restarts(self) -> usize {
        self.restarts
    }

    /// Records a crash after `uptime`. `None` means the server stays crashed.
    pub fn crashed(&mut self, uptime: Duration) -> Option<Duration> {
        if uptime >= STABLE_AFTER {
            self.restarts = 0;
        }
        let delay = RESTART_DELAYS.get(self.restarts).copied()?;
        self.restarts += 1;
        Some(delay)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{CrashBackoff, Event, State};

    #[test]
    fn only_the_listed_transitions_are_allowed() {
        use State::*;
        const EXIT_0: Event = Event::Exited { code: 0 };
        const EXIT_1: Event = Event::Exited { code: 1 };
        let allowed = [
            (Created, Event::Install, Installing),
            (Installing, Event::InstallSucceeded, Offline),
            (Installing, Event::InstallFailed, InstallFailed),
            (InstallFailed, Event::Reinstall, Installing),
            (Offline, Event::Reinstall, Installing),
            (Crashed, Event::Reinstall, Installing),
            (Offline, Event::Start, Starting),
            (Crashed, Event::Start, Starting),
            (Starting, Event::Ready, Running),
            (Starting, Event::Stop, Stopping),
            (Running, Event::Stop, Stopping),
            (Starting, Event::Kill, Offline),
            (Running, Event::Kill, Offline),
            (Stopping, Event::Kill, Offline),
            (Stopping, EXIT_0, Offline),
            (Stopping, EXIT_1, Offline),
            (Starting, EXIT_0, Offline),
            (Running, EXIT_0, Offline),
            (Starting, EXIT_1, Crashed),
            (Running, EXIT_1, Crashed),
        ];
        let events = [
            Event::Install,
            Event::InstallSucceeded,
            Event::InstallFailed,
            Event::Reinstall,
            Event::Start,
            Event::Ready,
            Event::Stop,
            Event::Kill,
            EXIT_0,
            EXIT_1,
        ];
        for state in State::ALL {
            for event in events {
                let expected = allowed
                    .iter()
                    .find(|(from, trigger, _)| (*from, *trigger) == (state, event))
                    .map(|(_, _, to)| *to);
                assert_eq!(state.next(event).ok(), expected, "{state:?} {event:?}");
            }
        }
    }

    #[test]
    fn names_match_the_serialised_form_and_parse_back() {
        for state in State::ALL {
            let json = serde_json::to_string(&state).expect("serialises");
            assert_eq!(json, format!("\"{}\"", state.as_str()));
            assert_eq!(State::parse(state.as_str()), Some(state));
        }
        assert_eq!(State::parse("asleep"), None);
    }

    #[test]
    fn crash_restarts_back_off_then_stop_and_reset_after_ten_minutes() {
        let secs = Duration::from_secs;
        let mut backoff = CrashBackoff::default();
        for delay in [5, 15, 60] {
            assert_eq!(backoff.crashed(secs(1)), Some(secs(delay)));
        }
        assert_eq!(backoff.crashed(secs(599)), None);
        assert_eq!(CrashBackoff::from_restarts(3).crashed(secs(1)), None);
        assert_eq!(backoff.crashed(secs(600)), Some(secs(5)));
        assert_eq!(backoff.crashed(secs(1)), Some(secs(15)));
    }
}
