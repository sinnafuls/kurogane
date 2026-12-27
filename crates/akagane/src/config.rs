//! Command line and environment settings.

use std::{path::PathBuf, str::FromStr};

use clap::{Args, Parser, Subcommand};

/// Akagane, the Kurogane node daemon.
#[derive(Parser)]
#[command(version)]
pub struct Cli {
    #[command(flatten)]
    pub settings: Settings,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Join a panel with a single-use token read from standard input.
    Enroll {
        /// The panel's node address, as HOST:PORT.
        #[arg(long, env = "AKAGANE_PANEL")]
        panel: String,
        /// Read the token from standard input. It is never taken as an argument.
        #[arg(long, required = true)]
        token_stdin: bool,
    },
    /// Connect to the panel and look after game servers.
    Run {
        /// Overrides the panel address saved at enrolment.
        #[arg(long, env = "AKAGANE_PANEL")]
        panel: Option<String>,
    },
}

#[derive(Args, Clone)]
pub struct Settings {
    /// Where keys, state and server files are kept.
    #[arg(
        long,
        global = true,
        env = "AKAGANE_DATA_DIR",
        default_value = "/var/lib/akagane"
    )]
    pub data_dir: PathBuf,
    /// The Docker bridge network for game servers. Created if missing.
    #[arg(
        long,
        global = true,
        env = "AKAGANE_DOCKER_NETWORK",
        default_value = "akagane"
    )]
    pub docker_network: String,
    /// Prefix of container labels and names.
    #[arg(
        long,
        global = true,
        env = "AKAGANE_NAMESPACE",
        default_value = "kurogane"
    )]
    pub namespace: String,
    /// The user and group inside containers, as UID:GID. Neither may be 0.
    #[arg(
        long,
        global = true,
        env = "AKAGANE_CONTAINER_USER",
        default_value = "988:988"
    )]
    pub container_user: ContainerUser,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContainerUser {
    pub uid: u32,
    pub gid: u32,
}

impl FromStr for ContainerUser {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let parsed = text
            .split_once(':')
            .and_then(|(uid, gid)| Some((uid.parse().ok()?, gid.parse().ok()?)));
        match parsed {
            // u32::MAX means "leave unchanged" to chown.
            Some((uid, gid)) if (1..u32::MAX).contains(&uid) && (1..u32::MAX).contains(&gid) => {
                Ok(Self { uid, gid })
            }
            _ => Err("use UID:GID with neither of them 0, such as 988:988".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ContainerUser;

    #[test]
    fn root_is_never_a_container_user() {
        assert_eq!("988:987".parse(), Ok(ContainerUser { uid: 988, gid: 987 }));
        for bad in ["0:988", "988:0", "988", "a:b", "4294967295:1", "-1:1"] {
            assert!(bad.parse::<ContainerUser>().is_err(), "{bad}");
        }
    }
}
