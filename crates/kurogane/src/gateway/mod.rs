//! The gRPC endpoint that nodes connect to. Behaviour is specified in `docs/nodes.md`.

pub mod authority;
pub mod daemons;
mod listener;
mod service;
mod sftp;
pub mod token;
pub mod transfers;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod transfer_tests;

use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};

use anyhow::Context;
use kurogane_proto::v1::node_gateway_server::NodeGatewayServer;
use tokio::{net::TcpListener, sync::mpsc};
use tokio_rustls::TlsAcceptor;
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Server;

use self::{authority::Authority, service::Gateway};
use crate::AppState;

/// A Hello with every server of a large node, a batch of console lines, or a full directory
/// listing fits: 10,000 names of 255 bytes, each shown as three.
const MAX_MESSAGE_BYTES: usize = 10 * 1024 * 1024;
/// A node's 32 transfers may share one connection.
const STREAMS_PER_CONNECTION: u32 = 36;

/// Starts listening for nodes, in the background. Node streams end when the panel stops;
/// the rest ends with the runtime, so nothing here holds it up.
pub async fn start(state: &AppState) -> anyhow::Result<()> {
    listen(state).await?;
    Ok(())
}

/// Like [`start`], and says where it listens.
async fn listen(state: &AppState) -> anyhow::Result<SocketAddr> {
    let authority = Arc::new(load_authority(&state.config.data_dir).await?);
    let tls = TlsAcceptor::from(Arc::new(authority.server_config()?));
    let wanted = state.config.node_listen;
    let socket = TcpListener::bind(wanted)
        .await
        .with_context(|| format!("could not listen for nodes on {wanted}"))?;
    let address = socket.local_addr()?;

    let hub = state.hub.clone();
    tokio::spawn(async move { hub.watch_for_silence().await });

    let gateway = Gateway {
        state: state.clone(),
        authority,
        failures: crate::auth::limiter::RateLimiter::default(),
        sftp: Arc::default(),
        downloads: Arc::default(),
    };
    let service = NodeGatewayServer::new(gateway).max_decoding_message_size(MAX_MESSAGE_BYTES);
    let (accepted, incoming) = mpsc::channel(16);
    tokio::spawn(listener::accept(socket, tls, state.db.clone(), accepted));
    let server = Server::builder()
        .max_concurrent_streams(STREAMS_PER_CONNECTION)
        .http2_max_header_list_size(16 * 1024)
        .http2_keepalive_interval(Some(Duration::from_secs(20)))
        .http2_keepalive_timeout(Some(Duration::from_secs(10)))
        .add_service(service)
        .serve_with_incoming(ReceiverStream::new(incoming));
    tokio::spawn(async move {
        if let Err(error) = server.await {
            tracing::error!(%error, "the node listener stopped");
        }
    });
    tracing::info!(listen = %address, "listening for nodes");
    Ok(address)
}

/// The certificate authority, away from the threads that serve requests.
pub(crate) async fn load_authority(data_dir: &Path) -> anyhow::Result<Authority> {
    let data_dir = data_dir.to_owned();
    tokio::task::spawn_blocking(move || Authority::load_or_create(&data_dir)).await?
}
