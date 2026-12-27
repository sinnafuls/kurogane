//! The rules that keep game servers away from link-local addresses, where clouds serve
//! machine credentials.
//!
//! `DOCKER-USER` covers what the host forwards, and Docker leaves that chain alone. `INPUT`
//! covers addresses on the host itself. Both match only this daemon's own bridge.

use sha2::{Digest, Sha256};
use tokio::process::Command;

const BLOCKED: &str = "169.254.0.0/16";

/// The interface of the game servers' network, the same after every restart and different for
/// each network name.
pub fn bridge_name(network: &str) -> String {
    let digest = Sha256::digest(network.as_bytes());
    let hex: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    format!("ak-{hex}")
}

async fn iptables(args: &[&str]) -> Result<(), String> {
    let output = Command::new("iptables")
        .arg("-w")
        .args(args)
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("iptables could not be run: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// Adds whichever rule is missing.
pub async fn ensure(network: &str) -> Result<(), String> {
    let bridge = bridge_name(network);
    let comment = format!("akagane:{network}");
    for chain in ["DOCKER-USER", "INPUT"] {
        let rule = [
            "-i",
            &bridge,
            "-d",
            BLOCKED,
            "-m",
            "comment",
            "--comment",
            &comment,
            "-j",
            "DROP",
        ];
        let with = |action: &'static str| [&[action, chain], &rule[..]].concat();
        if iptables(&with("-C")).await.is_err() {
            iptables(&with("-I"))
                .await
                .map_err(|e| format!("could not block {BLOCKED} in {chain}: {e}"))?;
            tracing::info!(chain, %bridge, "blocked {BLOCKED}");
        }
    }
    Ok(())
}
