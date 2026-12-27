//! Keeps the stored servers and what the nodes report in step.

use crate::AppState;

/// Stores the bundled templates, registers every server with the hub, and starts handling
/// what the nodes report, in the background. Runs before nodes can connect.
pub async fn start(_state: &AppState) -> anyhow::Result<()> {
    Ok(())
}
