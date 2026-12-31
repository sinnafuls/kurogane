//! Akagane, the Kurogane node daemon.

mod backups;
mod config;
mod console;
mod docker;
mod files;
mod firewall;
mod identity;
mod jobs;
mod link;
mod mounts;
mod node;
mod private_network;
mod query;
mod requests;
mod server;
mod sftp;
mod sleep;
mod spec;
mod storage;
mod store;
mod transfer;
mod tree;
mod update;

use clap::Parser;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = config::Cli::parse();
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    match cli.command {
        config::Command::Enroll { panel, token_stdin } => {
            identity::enroll(&cli.settings, &panel, token_stdin).await
        }
        config::Command::Update => update::run(cli.settings).await,
        config::Command::Run { panel } => node::run(cli.settings, panel).await,
    }
}
