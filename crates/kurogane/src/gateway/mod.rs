//! The gRPC endpoint that nodes connect to. Behaviour is specified in `docs/nodes.md`.

use crate::AppState;

/// Starts listening for nodes, in the background.
pub async fn start(_state: &AppState) -> anyhow::Result<()> {
    Ok(())
}
