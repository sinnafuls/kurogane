//! `akagane update`: replaces the daemon with the build its panel has, and puts the old one
//! back if the new one is not welcomed. The command does this as root; the service is not
//! allowed to write its own program.
//!
//! Beside the program there are `<name>.new`, being written, and `<name>.old`, the program as
//! it was until the new one is welcomed. An update that was cut short leaves them, and the
//! next one begins by clearing them up.

use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, bail};
use futures_util::{Stream, StreamExt};
use kurogane_proto::v1::{
    DownloadPart, DownloadRequest, download_part::Part, node_gateway_client::NodeGatewayClient,
};
use sha2::{Digest, Sha256};
use tokio::{
    process::Command,
    signal::unix::{SignalKind, signal},
    time::{Instant, sleep, timeout},
};
use tonic::{Code, Status};

use crate::{
    config::Settings,
    identity::{self, sync_dir},
};

const UNIT: &str = "akagane";
const LOCK: &str = "/run/akagane-update.lock";
/// In the data directory: which build the daemon that runs is, and its process.
const WELCOMED: &str = "welcomed";
const WELCOME_WITHIN: Duration = Duration::from_secs(60);
/// Many times the size of a daemon.
const MAX_BYTES: u64 = 256 * 1024 * 1024;
const SILENCE: Duration = Duration::from_secs(60);

/// SHA-256 of a file.
pub fn sha256_of(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hash.finalize().into()),
            read => hash.update(&buffer[..read]),
        }
    }
}

fn welcome_line(build: &[u8], process: u32) -> String {
    let build: String = build.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{build} {process}\n")
}

/// Tells an update that this process, which runs `build`, was welcomed by the panel.
pub fn welcomed(data_dir: &Path, build: &[u8]) -> io::Result<()> {
    let temporary = data_dir.join(".welcomed.new");
    fs::write(&temporary, welcome_line(build, std::process::id()))?;
    fs::rename(temporary, data_dir.join(WELCOMED))
}

/// Removes what an earlier run said about itself.
pub fn forget_welcome(data_dir: &Path) -> io::Result<()> {
    match fs::remove_file(data_dir.join(WELCOMED)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// What an update needs of the service manager, so that tests need none.
trait Service {
    async fn restart(&self) -> anyhow::Result<()>;
    /// The process of the service, if it has one now.
    async fn process(&self) -> Option<u32>;
}

struct Systemd;

impl Systemd {
    async fn systemctl(arguments: &[&str]) -> anyhow::Result<String> {
        let output = Command::new("systemctl")
            .args(arguments)
            // Ctrl+C or a closing terminal signals the whole group, and a restart that was
            // cut off would look like a daemon that does not start.
            .process_group(0)
            .output()
            .await
            .context("could not run systemctl; updating needs systemd")?;
        if !output.status.success() {
            bail!(
                "`systemctl {}` failed: {}",
                arguments.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

impl Service for Systemd {
    async fn restart(&self) -> anyhow::Result<()> {
        // A program that kept failing may have used up the unit's starts.
        let _ = Self::systemctl(&["reset-failed", UNIT]).await;
        Self::systemctl(&["restart", UNIT]).await.map(drop)
    }

    async fn process(&self) -> Option<u32> {
        let shown = Self::systemctl(&["show", UNIT, "--property=MainPID", "--value"]);
        shown
            .await
            .ok()?
            .trim()
            .parse()
            .ok()
            .filter(|pid| *pid != 0)
    }
}

/// What the service runs, and with which settings.
#[derive(Debug, Eq, PartialEq)]
struct Unit {
    program: PathBuf,
    data_dir: PathBuf,
    /// Set for the service; otherwise the one saved at enrolment counts.
    panel: Option<String>,
}

/// Reads `systemctl show`, and the environment files it names, as the daemon would: a flag
/// before a variable, and a variable of a file before one of the unit.
fn unit(shown: &str, read: impl Fn(&Path) -> io::Result<String>) -> anyhow::Result<Unit> {
    let values = |name: &'static str| {
        shown
            .lines()
            .filter_map(move |line| line.strip_prefix(name)?.strip_prefix('='))
    };
    if values("LoadState").next() != Some("loaded") {
        bail!("there is no {UNIT} service; updating needs the daemon installed as one");
    }
    let start = values("ExecStart").next().unwrap_or_default();
    let field = |name: &str| Some(start.split_once(name)?.1.split_once(" ;")?.0);
    let program = field("path=").context("the service does not say what it runs")?;
    let arguments: Vec<&str> = field("argv[]=")
        .unwrap_or_default()
        .split_whitespace()
        .collect();

    let mut environment = HashMap::new();
    let mut set = |assignment: &str| {
        if let Some((name, value)) = assignment.trim().split_once('=') {
            let value = value.trim();
            let unquoted = ['"', '\'']
                .iter()
                .find_map(|&quote| value.strip_prefix(quote)?.strip_suffix(quote));
            environment.insert(name.to_owned(), unquoted.unwrap_or(value).to_owned());
        }
    };
    // shortcut: a value with a space in the unit's own Environment= is cut there; read the
    // quoting when a setting that may hold one is reported as misread. Files are read whole.
    for line in values("Environment") {
        line.split_whitespace()
            .for_each(|word| set(word.trim_matches('"')));
    }
    for line in values("EnvironmentFiles") {
        let (path, flags) = line.rsplit_once(" (").unwrap_or((line, ""));
        match read(Path::new(path)) {
            Ok(content) => content
                .lines()
                .map(str::trim)
                .filter(|line| !line.starts_with(['#', ';']))
                .for_each(&mut set),
            // With a `-` in the unit, a file may be missing.
            Err(error) if error.kind() == io::ErrorKind::NotFound && flags.contains("yes") => {}
            Err(error) => {
                return Err(error).with_context(|| format!("could not read {path}"));
            }
        }
    }

    let setting = |flag: &str, variable: &str| {
        let given = arguments.iter().enumerate().find_map(|(at, argument)| {
            let rest = argument.strip_prefix(flag)?;
            match rest.strip_prefix('=') {
                Some(value) => Some(value),
                None if rest.is_empty() => arguments.get(at + 1).copied(),
                None => None,
            }
        });
        given
            .map(str::to_owned)
            .or_else(|| environment.get(variable).cloned())
    };
    let data_dir = setting("--data-dir", "AKAGANE_DATA_DIR");
    Ok(Unit {
        program: program.into(),
        // A service runs in `/`.
        data_dir: Path::new("/").join(data_dir.as_deref().unwrap_or("/var/lib/akagane")),
        panel: setting("--panel", "AKAGANE_PANEL"),
    })
}

fn beside(program: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(program);
    name.push(suffix);
    name.into()
}

fn remove_leftover(path: &Path) -> anyhow::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("could not remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Held for as long as the file lives.
fn lock(path: &Path) -> anyhow::Result<fs::File> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("could not open {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => bail!("another update is running"),
        Err(fs::TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("could not lock {}", path.display()))
        }
    }
}

fn say(line: &str) {
    // The terminal may be gone, and the update still has to be finished.
    let _ = writeln!(io::stdout(), "{line}");
}

async fn is_welcomed(data_dir: &Path, build: &[u8], service: &impl Service) -> bool {
    let Ok(said) = fs::read_to_string(data_dir.join(WELCOMED)) else {
        return false;
    };
    // A file left by an earlier process names another one.
    service
        .process()
        .await
        .is_some_and(|process| said == welcome_line(build, process))
}

/// Puts the old program back and restarts the service with it.
async fn roll_back(program: &Path, service: &impl Service) -> anyhow::Result<()> {
    let old = beside(program, ".old");
    fs::rename(&old, program).with_context(|| {
        format!(
            "THE OLD DAEMON COULD NOT BE PUT BACK. Do it by hand: \
             sudo mv {} {} && sudo systemctl restart {UNIT}",
            old.display(),
            program.display()
        )
    })?;
    // The service is restarted even if the disk will not confirm the rename.
    if let Some(error) = program.parent().and_then(|dir| sync_dir(dir).err()) {
        say(&format!(
            "Could not make sure that it is on the disk: {error}"
        ));
    }
    service.restart().await.with_context(|| {
        format!(
            "the old daemon is back in {}, but the service could not be restarted. Do it by \
             hand: sudo systemctl restart {UNIT}",
            program.display()
        )
    })
}

/// Clears up after an update that was cut short. Unless the program it put in place is running
/// and welcomed, the old one goes back.
async fn recover(program: &Path, data_dir: &Path, service: &impl Service) -> anyhow::Result<()> {
    remove_leftover(&beside(program, ".new"))?;
    let old = beside(program, ".old");
    let Ok(kept) = fs::metadata(&old) else {
        return Ok(());
    };
    // Cut short before the exchange: both names are the same file.
    let same = fs::metadata(program).is_ok_and(|now| now.ino() == kept.ino());
    let proven = !same
        && match sha256_of(program) {
            Ok(build) => is_welcomed(data_dir, &build, service).await,
            Err(_) => false,
        };
    if same || proven {
        remove_leftover(&old)
    } else {
        say("An earlier update was cut short. Putting the old daemon back.");
        roll_back(program, service).await
    }
}

/// A download that is complete and matches, beside the program.
#[derive(Debug)]
struct Staged {
    path: PathBuf,
    build: [u8; 32],
}

impl Drop for Staged {
    fn drop(&mut self) {
        // It has another name by now if it was put in place.
        let _ = fs::remove_file(&self.path);
    }
}

async fn next(
    parts: &mut (impl Stream<Item = Result<DownloadPart, Status>> + Unpin),
) -> anyhow::Result<Option<Part>> {
    let next = timeout(SILENCE, parts.next())
        .await
        .context("the panel stopped sending")?;
    match next {
        None => Ok(None),
        Some(Ok(part)) => Ok(part.part),
        Some(Err(status)) => bail!("the panel broke off: {}", status.message()),
    }
}

/// Writes what the panel sends beside the program. `None` when the program is that build.
async fn receive(
    mut parts: impl Stream<Item = Result<DownloadPart, Status>> + Unpin,
    program: &Path,
) -> anyhow::Result<Option<Staged>> {
    let Some(Part::Build(announced)) = next(&mut parts).await? else {
        bail!("the panel did not say what it would send");
    };
    let build: [u8; 32] = announced
        .sha256
        .as_slice()
        .try_into()
        .ok()
        .context("the panel gave no SHA-256")?;
    if sha256_of(program).with_context(|| format!("could not read {}", program.display()))? == build
    {
        return Ok(None);
    }
    let size = announced.size;
    if size > MAX_BYTES {
        bail!("the panel's daemon is {size} bytes, more than a daemon can be");
    }
    let staged = Staged {
        path: beside(program, ".new"),
        build,
    };
    let failed = || format!("could not write {}", staged.path.display());
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(&staged.path)
        .with_context(failed)?;
    let mut hash = Sha256::new();
    let mut received = 0;
    while let Some(part) = next(&mut parts).await? {
        let Part::Data(data) = part else {
            bail!("the panel sent something else than the daemon");
        };
        received += data.len() as u64;
        if received > size {
            bail!("the panel sent more than the {size} bytes it announced");
        }
        hash.update(&data);
        file.write_all(&data).with_context(failed)?;
    }
    if received != size {
        bail!("the download was cut short, at {received} of {size} bytes");
    }
    if hash.finalize()[..] != build {
        bail!("what arrived does not have the SHA-256 that the panel announced");
    }
    // Whatever the umask says.
    file.set_permissions(fs::Permissions::from_mode(0o755))
        .with_context(failed)?;
    file.sync_all().with_context(failed)?;
    Ok(Some(staged))
}

/// The first line the program says about itself, which shows that this machine can run it.
async fn version_of(program: &Path) -> anyhow::Result<String> {
    let mut tries = 0;
    let output = loop {
        let run = Command::new(program)
            .arg("--version")
            .env_clear()
            .kill_on_drop(true)
            .output();
        match timeout(Duration::from_secs(10), run)
            .await
            .context("the new daemon does not answer --version")?
        {
            // Another process may still hold it open for a moment.
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy && tries < 20 => {
                tries += 1;
                sleep(Duration::from_millis(50)).await;
            }
            output => break output.context("the new daemon cannot be run on this machine")?,
        }
    };
    let said = String::from_utf8_lossy(&output.stdout);
    match said.lines().next() {
        Some(line) if output.status.success() && line.starts_with("akagane ") => {
            Ok(line.to_owned())
        }
        _ => bail!(
            "the new daemon does not run: {} {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

/// Puts the download in the program's place, restarts the service, and undoes both unless the
/// new daemon is welcomed in time. The path never is without a program.
async fn replace(
    staged: Staged,
    program: &Path,
    data_dir: &Path,
    service: &impl Service,
    within: Duration,
) -> anyhow::Result<()> {
    let version = version_of(&staged.path).await?;
    // From here on it is finished one way or the other, also when the SSH session ends.
    let _held = [
        signal(SignalKind::hangup())?,
        signal(SignalKind::interrupt())?,
        signal(SignalKind::terminate())?,
    ];
    let dir = program.parent().context("the program has no directory")?;
    let old = beside(program, ".old");
    fs::hard_link(program, &old).with_context(|| format!("could not keep {}", old.display()))?;
    sync_dir(dir)?;
    if let Err(error) = fs::rename(&staged.path, program) {
        remove_leftover(&old)?;
        return Err(error).with_context(|| format!("could not replace {}", program.display()));
    }
    say(&format!("Restarting the service with {version}."));
    let started = async {
        sync_dir(dir)?;
        service.restart().await?;
        let deadline = Instant::now() + within;
        while !is_welcomed(data_dir, &staged.build, service).await {
            if Instant::now() >= deadline {
                bail!(
                    "the panel did not welcome it within {} seconds; `journalctl -u {UNIT}` \
                     says more",
                    within.as_secs()
                );
            }
            sleep(Duration::from_millis(500)).await;
        }
        Ok(())
    };
    if let Err(error) = started.await {
        say("The new daemon did not come up. Putting the old one back.");
        roll_back(program, service)
            .await
            .with_context(|| format!("the new daemon did not come up ({error:#}), and"))?;
        return Err(error.context("the new daemon did not come up, so the old one is back"));
    }
    remove_leftover(&old)?;
    say("Updated. The panel has welcomed the new daemon.");
    Ok(())
}

pub async fn run(settings: Settings) -> anyhow::Result<()> {
    // The effective user of this process.
    if fs::metadata("/proc/self")?.uid() != 0 {
        bail!("updating needs root: sudo akagane update");
    }
    let shown = Systemd::systemctl(&[
        "show",
        UNIT,
        "--property=LoadState,ExecStart,Environment,EnvironmentFiles",
    ])
    .await?;
    let unit = unit(&shown, |path| fs::read_to_string(path))?;
    let program = unit
        .program
        .canonicalize()
        .unwrap_or_else(|_| unit.program.clone());
    let _lock = lock(Path::new(LOCK))?;
    recover(&program, &unit.data_dir, &Systemd).await?;

    // The service's data directory, whatever this command was given.
    let settings = Settings {
        data_dir: unit.data_dir.clone(),
        ..settings
    };
    let identity = identity::load(&settings)?;
    let panel = unit.panel.unwrap_or_else(|| identity.panel.clone());
    let channel = identity
        .connect(&panel)
        .await
        .with_context(|| format!("could not connect to the panel at {panel}"))?;
    let parts = NodeGatewayClient::new(channel)
        .download(DownloadRequest {
            arch: std::env::consts::ARCH.into(),
        })
        .await
        .map_err(|status| match status.code() {
            Code::Unimplemented => {
                anyhow::anyhow!("the panel is too old to hand out daemons; update it first")
            }
            Code::Unauthenticated => anyhow::anyhow!(
                "the panel does not accept this node's certificate; was the node revoked?"
            ),
            _ => anyhow::anyhow!("the panel refused: {}", status.message()),
        })?
        .into_inner();
    match receive(parts, &program).await? {
        Some(staged) => replace(staged, &program, &unit.data_dir, &Systemd, WELCOME_WITHIN).await,
        None => {
            say("This node already has the panel's build of the daemon. Nothing changed.");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests;
