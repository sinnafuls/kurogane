use std::net::SocketAddr;

use anyhow::Context;
use clap::{Parser, Subcommand};
use kurogane::{AppState, Config, api, router};
use tracing_subscriber::EnvFilter;

/// Kurogane, a self-hosted game server panel.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the panel.
    Serve {
        #[command(flatten)]
        config: Config,
        #[command(flatten)]
        database: Database,
    },
    /// Print the OpenAPI document.
    Openapi,
}

#[derive(clap::Args)]
struct Database {
    /// PostgreSQL connection address.
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    database_url: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    match Cli::parse().command {
        Command::Serve { config, database } => serve(config, database).await,
        Command::Openapi => {
            print!("{}", api::openapi_json()?);
            Ok(())
        }
    }
}

async fn serve(config: Config, database: Database) -> anyhow::Result<()> {
    let db = kurogane_db::connect(&database.database_url)
        .await
        .context("could not connect to the database")?;
    kurogane_db::migrate(&db).await?;

    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("could not listen on {}", config.listen))?;
    tracing::info!(listen = %config.listen, public_url = %config.public_url, "panel ready");

    let app = router(AppState::new(db, config));
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    Ok(())
}

/// Resolves on Ctrl+C, or on the SIGTERM that Docker and systemd send.
async fn shutdown() {
    let interrupt = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "cannot listen for Ctrl+C");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
}
