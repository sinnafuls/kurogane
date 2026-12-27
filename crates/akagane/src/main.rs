use clap::Parser;

/// Akagane, the Kurogane node daemon.
#[derive(Parser)]
#[command(version)]
struct Cli {}

fn main() {
    Cli::parse();
}
