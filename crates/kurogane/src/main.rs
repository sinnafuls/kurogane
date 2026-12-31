use std::{path::PathBuf, time::Duration};

use anyhow::Context;
use clap::{Parser, Subcommand};
use kurogane::{
    AppState, Config, admin, api, auth, branding, databases, domains, extensions, gateway, git,
    history, notifications, router, schedules, secret_key, status, supervisor,
};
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
        config: Box<Config>,
        #[command(flatten)]
        database: Database,
        /// Where the daemon builds for nodes are, as files named akagane-<arch>. Without it
        /// the panel has none.
        #[arg(long, env = "KUROGANE_DAEMON_DIR")]
        daemon_dir: Option<PathBuf>,
        /// Where the extensions that ship with the panel are, as files named <id>.zip.
        /// Without it there are none.
        #[arg(long, env = "KUROGANE_EXTENSIONS_DIR")]
        extensions_dir: Option<PathBuf>,
        /// Start without any extension, when one stands in the way.
        #[arg(long, env = "KUROGANE_SAFE_MODE", action = clap::ArgAction::Set, default_value_t = false)]
        safe_mode: bool,
    },
    /// Manage the panel from its own machine.
    Admin {
        #[command(subcommand)]
        command: AdminCommand,
    },
    /// Print the OpenAPI document.
    Openapi,
}

#[derive(Subcommand)]
enum AdminCommand {
    /// Turn two-factor sign-in off, for someone who lost their phone or when secret.key is lost.
    #[command(group(clap::ArgGroup::new("who").required(true)))]
    ResetTwoFactor {
        #[arg(long, group = "who")]
        username: Option<String>,
        /// Every account that has it.
        #[arg(long, group = "who")]
        all: bool,
        #[command(flatten)]
        database: Database,
    },
    /// Clear the stored secrets that can be entered or made again, for when secret.key is lost.
    ForgetSecrets {
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        database: Database,
    },
    /// Create an administrator account.
    Create {
        #[arg(long)]
        username: String,
        #[arg(long)]
        email: String,
        /// Read the password from one line of standard input instead of asking.
        #[arg(long)]
        password_stdin: bool,
        #[command(flatten)]
        database: Database,
    },
}

#[derive(clap::Args)]
struct Database {
    /// PostgreSQL connection address.
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    database_url: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let command = Cli::parse().command;
    // An admin command reports one line, so database notices stay quiet there.
    let level = match command {
        Command::Admin { .. } => "error",
        _ => "info",
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level)),
        )
        .with_writer(std::io::stderr)
        .init();

    match command {
        Command::Serve {
            config,
            database,
            daemon_dir,
            extensions_dir,
            safe_mode,
        } => serve(*config, database, daemon_dir, extensions_dir, safe_mode).await,
        Command::Admin { command } => {
            let done = match command {
                AdminCommand::Create {
                    username,
                    email,
                    password_stdin,
                    database,
                } => admin::create(&database.database_url, &username, &email, password_stdin).await,
                AdminCommand::ForgetSecrets { yes, database } => {
                    admin::forget_secrets(&database.database_url, yes).await
                }
                // Without `--username` the group makes `--all` required.
                AdminCommand::ResetTwoFactor {
                    username,
                    all: _,
                    database,
                } => admin::reset_two_factor(&database.database_url, username.as_deref()).await,
            };
            if let Err(error) = done {
                eprintln!("error: {error:#}");
                std::process::exit(1);
            }
            Ok(())
        }
        Command::Openapi => {
            print!("{}", api::openapi_json()?);
            Ok(())
        }
    }
}

async fn serve(
    config: Config,
    database: Database,
    daemon_dir: Option<PathBuf>,
    extensions_dir: Option<PathBuf>,
    safe_mode: bool,
) -> anyhow::Result<()> {
    let db = kurogane_db::connect(&database.database_url)
        .await
        .context("could not connect to the database")?;
    kurogane_db::migrate(&db).await?;

    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("could not listen on {}", config.listen))?;
    tracing::info!(listen = %config.listen, public_url = %config.public_url, "panel ready");

    let cleanup = tokio::spawn(auth::session::delete_expired_periodically(db.clone()));
    let state = AppState::new(db, config);
    secret_key::start(&state).await?;
    branding::start(&state).await?;
    // Before the supervisor, whose reports become events.
    extensions::start(&state, extensions_dir, safe_mode);
    supervisor::start(&state).await?;
    databases::start(&state).await?;
    if let Some(dir) = daemon_dir {
        gateway::daemons::load(&state.hub, &dir).await?;
    }
    gateway::start(&state).await?;
    schedules::start(&state);
    domains::start(&state);
    notifications::start(&state);
    git::start(&state);
    history::start(&state);
    status::start(&state);
    let stopping = state.stopping.clone();
    let app = router(state);
    let stop = async {
        shutdown().await;
        stopping.send_replace(true);
    };
    kurogane::serve::serve(listener, app, stop).await;
    // Upgraded connections are no longer the server's, so wait for their goodbyes here.
    let _ = tokio::time::timeout(Duration::from_secs(1), stopping.closed()).await;
    cleanup.abort();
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
