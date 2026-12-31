//! Command line and environment settings.

use std::{net::SocketAddr, path::PathBuf, str::FromStr};

use clap::{Args, Parser, Subcommand};
use ipnet::Ipv4Net;

use crate::private_network::SUBNET_PREFIX;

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
    /// Replace the installed daemon with the panel's build of it, and restart the service.
    Update,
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
    /// Where SFTP listens, as ADDRESS:PORT. Empty for no SFTP.
    #[arg(
        long,
        global = true,
        env = "AKAGANE_SFTP_LISTEN",
        default_value = "0.0.0.0:2022"
    )]
    pub sftp_listen: SftpListen,
    /// Directories that may be mounted into servers, separated by commas. None by default.
    #[arg(long, global = true, env = "AKAGANE_MOUNTS", default_value = "")]
    pub mounts: Mounts,
    /// The IPv4 range that private networks are cut from, 32 addresses for each.
    #[arg(
        long,
        global = true,
        env = "AKAGANE_PRIVATE_NETWORK_POOL",
        default_value = "10.213.0.0/16"
    )]
    pub private_network_pool: PrivatePool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrivatePool(pub Ipv4Net);

impl FromStr for PrivatePool {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        text.parse::<Ipv4Net>()
            .ok()
            .map(|net| net.trunc())
            // All of it, not only where it begins.
            .filter(|net| {
                net.prefix_len() <= SUBNET_PREFIX
                    && net.network().is_private()
                    && net.broadcast().is_private()
            })
            .map(Self)
            .ok_or_else(|| "use a private IPv4 range of /27 or wider, such as 10.213.0.0/16".into())
    }
}

/// As written. What may be in the list is checked when the daemon starts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mounts(pub Vec<String>);

impl FromStr for Mounts {
    type Err = std::convert::Infallible;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let listed = text.split(',').map(str::trim).filter(|d| !d.is_empty());
        Ok(Self(listed.map(str::to_owned).collect()))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SftpListen(pub Option<SocketAddr>);

impl FromStr for SftpListen {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        if text.is_empty() {
            return Ok(Self(None));
        }
        match text.parse::<SocketAddr>() {
            // Port 0 would be another port at every start.
            Ok(address) if address.port() != 0 => Ok(Self(Some(address))),
            _ => Err("use ADDRESS:PORT, such as 0.0.0.0:2022, or nothing for no SFTP".into()),
        }
    }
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
    use super::{ContainerUser, PrivatePool, SftpListen};

    #[test]
    fn private_networks_come_from_a_private_range() {
        let pool = "10.1.2.3/16".parse::<PrivatePool>().expect("pool");
        assert_eq!(pool.0.to_string(), "10.1.0.0/16");
        for bad in [
            "8.8.0.0/16",
            "10.0.0.0/28",
            "192.168.0.0/15",
            "10.0.0.0",
            "",
        ] {
            assert!(bad.parse::<PrivatePool>().is_err(), "{bad}");
        }
    }

    #[test]
    fn an_empty_sftp_address_turns_it_off() {
        assert_eq!("".parse(), Ok(SftpListen(None)));
        assert!(matches!("[::]:2022".parse(), Ok(SftpListen(Some(_)))));
        for bad in ["2022", "localhost:2022", "0.0.0.0", "0.0.0.0:0"] {
            assert!(bad.parse::<SftpListen>().is_err(), "{bad}");
        }
    }

    #[test]
    fn root_is_never_a_container_user() {
        assert_eq!("988:987".parse(), Ok(ContainerUser { uid: 988, gid: 987 }));
        for bad in ["0:988", "988:0", "988", "a:b", "4294967295:1", "-1:1"] {
            assert!(bad.parse::<ContainerUser>().is_err(), "{bad}");
        }
    }
}
