//! Shirogane, the command line client of a Kurogane panel. It uses the public API only, with an
//! API key. `docs/shirogane.md` describes the commands.

mod api;
mod backups;
mod console;
mod egg;
mod login;
mod servers;
mod text;

use std::{ffi::OsString, io::ErrorKind, path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand};

/// Shirogane, the command line client of a Kurogane panel.
///
/// Sign in with `shirogane login`, or set SHIROGANE_URL and SHIROGANE_KEY. Exit codes: 0 for
/// success, 1 when something failed, 2 for a command line that could not be understood.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// Print JSON on standard output, for scripts.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Sign in with a panel's address and an API key, and keep both for later commands.
    Login {
        /// The panel's address, such as https://panel.example.com. Asked for when left out.
        #[arg(long, env = "SHIROGANE_URL")]
        url: Option<String>,
        /// Read the key from standard input. It is never taken as an argument.
        #[arg(long)]
        key_stdin: bool,
    },
    /// Remove the stored address and key.
    Logout,
    /// List the servers.
    Servers,
    /// Show one server.
    Server {
        /// Its ID or exact name.
        server: String,
    },
    /// Start, stop, restart or kill a server.
    Power {
        /// Its ID or exact name.
        server: String,
        action: servers::Action,
        /// Wait until the server has got there.
        #[arg(long)]
        wait: bool,
        /// How many seconds --wait waits at most.
        #[arg(long, default_value_t = 300, requires = "wait", value_parser = seconds())]
        timeout: u64,
    },
    /// Follow a server's console. Lines you type are sent to it as commands.
    Console {
        /// Its ID or exact name.
        server: String,
        /// Print the recent lines and end.
        #[arg(long)]
        no_follow: bool,
    },
    /// Send one command to a server's console.
    Send {
        /// Its ID or exact name.
        server: String,
        /// The command, as one argument.
        #[arg(allow_hyphen_values = true)]
        command: String,
    },
    /// List, make, download and restore backups.
    Backup {
        #[command(subcommand)]
        command: backups::Command,
    },
    /// Work with Pterodactyl and Pelican eggs.
    Egg {
        #[command(subcommand)]
        command: EggCommand,
    },
}

#[derive(Debug, Subcommand)]
enum EggCommand {
    /// Make a template from an egg. Needs an admin's key.
    Import {
        /// The egg's file, or - for standard input.
        file: PathBuf,
        /// Show the importer's report and create nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

/// A wait of at most a year, which the clock can always hold.
pub fn seconds() -> clap::builder::RangedU64ValueParser {
    clap::value_parser!(u64).range(..=31_536_000)
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    let json = cli.json;
    match cli.command {
        Command::Login { url, key_stdin } => login::login(url, key_stdin).await,
        Command::Logout => login::logout(),
        Command::Servers => servers::list(&login::panel()?, json).await,
        Command::Server { server } => servers::show(&login::panel()?, &server, json).await,
        Command::Power {
            server,
            action,
            wait,
            timeout,
        } => {
            let wait = wait.then(|| std::time::Duration::from_secs(timeout));
            servers::power(&login::panel()?, &server, action, wait, json).await
        }
        Command::Console { server, no_follow } => {
            console::run(&login::panel()?, &server, !no_follow, json).await
        }
        Command::Send { server, command } => {
            console::send(&login::panel()?, &server, command).await
        }
        Command::Backup { command } => backups::run(&login::panel()?, command, json).await,
        Command::Egg {
            command: EggCommand::Import { file, dry_run },
        } => egg::import(&login::panel()?, &file, dry_run, json).await,
    }
}

/// The exit code of a command line that was not run, after saying why.
fn refuse(error: &clap::Error, args: &[OsString]) -> u8 {
    // Clap quotes what it did not expect, which must not be a key.
    let key_given = args
        .iter()
        .any(|arg| arg.to_string_lossy().contains(api::KEY_PREFIX));
    if error.use_stderr() && key_given {
        eprintln!(
            "error: a key is never taken as an argument. Run `shirogane login`, or set SHIROGANE_KEY."
        );
        return 2;
    }
    // Nothing is left to do when printing the message fails.
    let _ = error.print();
    u8::from(error.use_stderr()) * 2
}

/// The exit code of a command that was run, after saying what went wrong.
fn finish(result: anyhow::Result<()>) -> u8 {
    let Err(error) = result else { return 0 };
    // Whoever read the output, such as `head`, has had enough.
    let closed = error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == ErrorKind::BrokenPipe);
    if closed {
        return 0;
    }
    let message = format!("{error:#}");
    let lines: Vec<String> = message.lines().map(text::clean).collect();
    eprintln!("error: {}", lines.join("\n"));
    1
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    ExitCode::from(match Cli::try_parse_from(&args) {
        Ok(cli) => finish(run(cli).await),
        Err(error) => refuse(&error, &args),
    })
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, io};

    use clap::{CommandFactory, Parser};

    use super::{Cli, finish, refuse};

    fn code_of(line: &str) -> u8 {
        let args: Vec<OsString> = line.split(' ').map(Into::into).collect();
        match Cli::try_parse_from(&args) {
            Ok(_) => 0,
            Err(error) => refuse(&error, &args),
        }
    }

    #[test]
    fn exit_codes() {
        Cli::command().debug_assert();
        assert_eq!(code_of("shirogane --help"), 0);
        assert_eq!(code_of("shirogane --version"), 0);
        assert_eq!(code_of("shirogane nothing"), 2);
        assert_eq!(code_of("shirogane power s pause"), 2);
        assert_eq!(code_of("shirogane login kg_secret"), 2);
        assert_eq!(code_of("shirogane power s start --timeout 5"), 2);
        assert_eq!(
            code_of("shirogane power s start --wait --timeout 99999999999"),
            2
        );
        assert_eq!(finish(Ok(())), 0);
        assert_eq!(finish(Err(anyhow::anyhow!("no"))), 1);
        let closed = io::Error::from(io::ErrorKind::BrokenPipe);
        assert_eq!(finish(Err(closed.into())), 0);
    }
}
