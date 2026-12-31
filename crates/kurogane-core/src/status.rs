//! The public status page, as `docs/api/status-page.md` describes it.
//!
//! The types here are all that someone without an account is told. Nothing else is ever put into
//! them: not the server's name, its ID or anything else about it.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::lifecycle::State;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PublicState {
    Up,
    Starting,
    Down,
    Stopped,
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum IncidentState {
    Investigating,
    Identified,
    Watching,
    Resolved,
}

impl IncidentState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Investigating => "investigating",
            Self::Identified => "identified",
            Self::Watching => "watching",
            Self::Resolved => "resolved",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "investigating" => Some(Self::Investigating),
            "identified" => Some(Self::Identified),
            "watching" => Some(Self::Watching),
            "resolved" => Some(Self::Resolved),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct StatusPage {
    pub title: String,
    pub text: String,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    pub servers: Vec<StatusServer>,
    pub incidents: Vec<StatusIncident>,
    pub maintenance: Vec<StatusMaintenance>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct StatusServer {
    /// What an admin typed for it.
    pub label: String,
    pub state: PublicState,
    /// Of the last 90 days, in percent. Null without a count.
    #[schema(required)]
    pub uptime: Option<f64>,
    /// The last 90 days in UTC, the oldest first.
    pub days: Vec<StatusDay>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct StatusDay {
    /// `YYYY-MM-DD`.
    pub date: String,
    #[schema(required)]
    pub uptime: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct StatusIncident {
    pub title: String,
    pub state: IncidentState,
    #[serde(with = "time::serde::rfc3339")]
    pub began_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub ended_at: Option<OffsetDateTime>,
    /// The newest first.
    pub updates: Vec<StatusUpdate>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct StatusUpdate {
    pub state: IncidentState,
    pub text: String,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct StatusMaintenance {
    pub title: String,
    pub text: String,
    #[serde(with = "time::serde::rfc3339")]
    pub from: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub until: OffsetDateTime,
}

/// What the panel knows about a server that its public state follows from.
#[derive(Clone, Copy, Debug)]
pub struct Facts {
    /// What its node reported last.
    pub state: State,
    pub wanted_running: bool,
    pub asleep: bool,
    pub suspended: bool,
    pub node_away: bool,
    /// An install, a restore, a move or another job holds the whole server.
    pub held: bool,
    /// It was told to start or restart and has not been seen to.
    pub start_under_way: bool,
}

#[must_use]
pub fn public_state(facts: Facts) -> PublicState {
    // What the panel itself decided is known also while the node is away.
    if facts.suspended {
        return PublicState::Stopped;
    }
    if facts.node_away {
        return if facts.wanted_running && !facts.held {
            PublicState::Unknown
        } else {
            PublicState::Stopped
        };
    }
    match facts.state {
        State::Running => PublicState::Up,
        State::Starting => PublicState::Starting,
        // An install, a restore or a move has it off.
        _ if facts.held => PublicState::Stopped,
        _ if !facts.wanted_running => PublicState::Stopped,
        _ if facts.asleep => PublicState::Up,
        State::Created | State::Installing => PublicState::Stopped,
        // Half of a restart.
        State::Stopping => PublicState::Starting,
        State::Offline | State::Crashed if facts.start_under_way => PublicState::Starting,
        State::Offline | State::Crashed | State::InstallFailed => PublicState::Down,
    }
}

/// What one minute counts as: up, down or neither, and whether the server has been up for what
/// follows. `excused` is a job that holds the server, or a maintenance that the page shows.
#[must_use]
pub fn count(state: PublicState, was_up: bool, excused: bool) -> (Option<bool>, bool) {
    if excused {
        return (None, was_up);
    }
    match state {
        PublicState::Up => (Some(true), true),
        PublicState::Starting => (was_up.then_some(true), was_up),
        PublicState::Down | PublicState::Unknown => (Some(false), false),
        PublicState::Stopped => (None, false),
    }
}

/// Up minutes of those counted, in percent with two digits. Rounded down, so that only a time
/// without a minute down is 100.
#[must_use]
pub fn uptime(up: i64, down: i64) -> Option<f64> {
    let counted = up + down;
    if counted <= 0 {
        return None;
    }
    let hundredths = i32::try_from(up.saturating_mul(10_000) / counted).ok()?;
    Some(f64::from(hundredths) / 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(state: State) -> Facts {
        Facts {
            state,
            wanted_running: true,
            asleep: false,
            suspended: false,
            node_away: false,
            held: false,
            start_under_way: false,
        }
    }

    #[test]
    fn every_state_has_its_public_one() {
        use PublicState::{Down, Starting, Stopped, Unknown, Up};
        let running = facts(State::Running);
        let offline = facts(State::Offline);
        let off = Facts {
            wanted_running: false,
            ..offline
        };
        for (facts, expected) in [
            (running, Up),
            (facts(State::Starting), Starting),
            (facts(State::Stopping), Starting),
            (offline, Down),
            (facts(State::Crashed), Down),
            (facts(State::InstallFailed), Down),
            (facts(State::Installing), Stopped),
            (facts(State::Created), Stopped),
            (off, Stopped),
            (
                Facts {
                    wanted_running: false,
                    ..facts(State::Stopping)
                },
                Stopped,
            ),
            (
                Facts {
                    asleep: true,
                    ..offline
                },
                Up,
            ),
            (
                Facts {
                    start_under_way: true,
                    ..offline
                },
                Starting,
            ),
            (
                Facts {
                    suspended: true,
                    node_away: true,
                    ..running
                },
                Stopped,
            ),
            (
                Facts {
                    node_away: true,
                    ..running
                },
                Unknown,
            ),
            (
                Facts {
                    node_away: true,
                    ..off
                },
                Stopped,
            ),
            (
                Facts {
                    held: true,
                    ..offline
                },
                Stopped,
            ),
        ] {
            assert_eq!(public_state(facts), expected, "{facts:?}");
        }
    }

    #[test]
    fn a_start_counts_as_up_only_after_having_been_up() {
        use PublicState::{Down, Starting, Stopped, Unknown, Up};
        assert_eq!(count(Up, false, false), (Some(true), true));
        assert_eq!(count(Starting, true, false), (Some(true), true));
        assert_eq!(count(Starting, false, false), (None, false));
        assert_eq!(count(Down, true, false), (Some(false), false));
        assert_eq!(count(Unknown, true, false), (Some(false), false));
        assert_eq!(count(Stopped, true, false), (None, false));
        assert_eq!(count(Down, true, true), (None, true));
    }

    #[test]
    fn uptime_is_100_only_without_a_minute_down() {
        assert_eq!(uptime(0, 0), None);
        assert_eq!(uptime(5, 0), Some(100.0));
        assert_eq!(uptime(0, 5), Some(0.0));
        assert_eq!(uptime(2, 1), Some(66.66));
        assert_eq!(uptime(129_599, 1), Some(99.99));
    }
}
