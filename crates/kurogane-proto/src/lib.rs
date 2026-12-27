//! The gRPC protocol between the panel and its nodes, generated from `proto/`.

use kurogane_core::lifecycle::State;

/// The generated messages, client and server.
#[allow(clippy::all)]
pub mod v1 {
    tonic::include_proto!("kurogane.node.v1");
}

impl From<State> for v1::ServerState {
    fn from(state: State) -> Self {
        match state {
            State::Created => Self::Created,
            State::Installing => Self::Installing,
            State::InstallFailed => Self::InstallFailed,
            State::Offline => Self::Offline,
            State::Starting => Self::Starting,
            State::Running => Self::Running,
            State::Stopping => Self::Stopping,
            State::Crashed => Self::Crashed,
        }
    }
}

/// The peer sent no state, or one this version does not know.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnknownState;

impl TryFrom<v1::ServerState> for State {
    type Error = UnknownState;

    fn try_from(state: v1::ServerState) -> Result<Self, UnknownState> {
        State::ALL
            .into_iter()
            .find(|known| v1::ServerState::from(*known) == state)
            .ok_or(UnknownState)
    }
}

#[cfg(test)]
mod tests {
    use kurogane_core::lifecycle::State;

    use super::{UnknownState, v1};

    #[test]
    fn states_survive_the_wire() {
        for state in State::ALL {
            assert_eq!(State::try_from(v1::ServerState::from(state)), Ok(state));
        }
        assert_eq!(
            State::try_from(v1::ServerState::Unspecified),
            Err(UnknownState)
        );
    }
}
