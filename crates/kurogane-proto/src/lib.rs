//! The gRPC protocol between the panel and its nodes, generated from `proto/`.

use kurogane_core::lifecycle::State;

/// The generated messages, client and server.
#[allow(clippy::all)]
pub mod v1 {
    tonic::include_proto!("kurogane.node.v1");
}

impl std::fmt::Debug for v1::SftpLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SftpLogin")
            .field("id", &self.id)
            .field("username", &self.username)
            .field("client_ip", &self.client_ip)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for v1::ImportFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportFiles")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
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
    fn a_password_is_not_printed() {
        let message = v1::NodeMessage {
            message: Some(v1::node_message::Message::SftpLogin(v1::SftpLogin {
                username: "sin.0123456789ab".into(),
                password: "hunter2".into(),
                ..Default::default()
            })),
        };
        let printed = format!("{message:?}");
        assert!(printed.contains("sin.0123456789ab"), "{printed}");
        assert!(!printed.contains("hunter2"), "{printed}");

        let import = v1::ImportFiles {
            username: "admin.0123abcd".into(),
            password: "hunter2".into(),
            ..Default::default()
        };
        let request = v1::BackupRequest {
            operation: Some(v1::backup_request::Operation::Import(import)),
            ..Default::default()
        };
        let printed = format!("{request:?}");
        assert!(printed.contains("admin.0123abcd"), "{printed}");
        assert!(!printed.contains("hunter2"), "{printed}");
    }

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
