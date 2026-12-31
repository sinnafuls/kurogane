//! `kurogane-mcp [--allow-actions]`: the protocol on standard input and output, the panel's
//! address and key from the environment. See `docs/api/assistants.md`.

use std::process::ExitCode;

use kurogane_mcp::Assistant;
use tokio::io::{BufReader, stdin, stdout};

const HELP: &str = "kurogane-mcp [--allow-actions]

Speaks the Model Context Protocol over standard input and output.

  KUROGANE_URL      the panel's address
  KUROGANE_API_KEY  an API key of the panel

  --allow-actions   also offer the tools that change something
  --help, --version
";

/// As `shirogane`: 2 when it was started wrongly, 1 when it failed afterwards.
#[tokio::main]
async fn main() -> ExitCode {
    let mut allow_actions = false;
    for argument in std::env::args_os().skip(1) {
        match argument.to_str() {
            Some("--allow-actions") => allow_actions = true,
            Some("--help" | "-h") => {
                eprint!("{HELP}");
                return ExitCode::SUCCESS;
            }
            Some("--version" | "-V") => {
                eprintln!("kurogane-mcp {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            // Not repeated: it may be a key that was passed by mistake.
            _ => {
                eprintln!("kurogane-mcp: unknown argument. The only one is --allow-actions.");
                return ExitCode::from(2);
            }
        }
    }
    let variable = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
    let (Some(address), Some(key)) = (variable("KUROGANE_URL"), variable("KUROGANE_API_KEY"))
    else {
        eprintln!("kurogane-mcp: set KUROGANE_URL and KUROGANE_API_KEY in the environment.");
        return ExitCode::from(2);
    };
    let assistant = match Assistant::new(&address, &key, allow_actions) {
        Ok(assistant) => assistant,
        Err(error) => {
            eprintln!("kurogane-mcp: {error:#}");
            return ExitCode::from(2);
        }
    };
    match assistant.serve(BufReader::new(stdin()), stdout()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("kurogane-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}
