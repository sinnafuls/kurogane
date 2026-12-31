//! Files copied from a server on another panel, over SFTP. The source is not trusted: its
//! names are checked one by one, everything it can make large has a limit, and nothing that
//! writes to it is ever sent. What was read is compared with what is in the staging area, so
//! no list of the files is kept.

use std::{
    ffi::OsStr,
    fs,
    io::Write as _,
    net::Shutdown,
    os::unix::ffi::OsStrExt as _,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use futures_util::stream::{FuturesOrdered, StreamExt as _};
use kurogane_core::address::is_public;
use kurogane_proto::v1::{
    BackupMade, FileJobStatus, HostKey, HostKeyRequest, ImportFiles, node_message,
};
use russh::{
    client,
    keys::{HashAlg, PublicKeyOrCertificate},
};
use russh_sftp::{
    client::{Config, RawSftpSession, error::Error as SftpError},
    protocol::{FileAttributes, OpenFlags, StatusCode},
};
use tokio::{
    net::{TcpStream, lookup_host},
    runtime::Handle,
    sync::Semaphore,
    task::JoinHandle,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use super::{Exchange, Result, Room, let_go};
use crate::{
    files::{self, FileError, Held, MAX_PATH_BYTES, Mirror, TOO_LARGE, TOO_MANY},
    jobs,
    node::Node,
    requests::Progress,
    tree::MAX_ENTRIES,
};

/// A source that says nothing for this long is given up.
const SILENCE: Duration = Duration::from_secs(60);
const SILENT: FileError = FileError::Invalid("The source said nothing for 60 seconds");
/// All that one import may take, since a source that answers slowly is never silent.
const WHOLE_TIME: Duration = Duration::from_secs(24 * 60 * 60);
const LATE: &str = "The import took longer than 24 hours";
/// Under the panel's 10 seconds.
const HOST_KEY_TIME: Duration = Duration::from_secs(8);
/// Host keys asked for at once.
static ASKING: Semaphore = Semaphore::const_new(8);
/// What Wings answers one read with, and how many are asked for ahead.
const CHUNK: u32 = 32 * 1024;
const AHEAD: usize = 16;
const NAME_BYTES: usize = 255;
/// Of all names together: they are held while their folders are read.
const ALL_NAME_BYTES: usize = 64 << 20;
/// Times a file that changed is read again.
const AGAIN: usize = 2;

/// Ends the connection when dropped, and with it whatever still waits on it.
struct Cut(std::net::TcpStream);

impl Drop for Cut {
    fn drop(&mut self) {
        // One that has ended already is fine.
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

/// Notes the host key, and refuses one other than the expected.
struct Trust {
    expected: Option<String>,
    seen: Arc<Mutex<String>>,
}

impl client::Handler for Trust {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        let shown = key.fingerprint(HashAlg::Sha256).to_string();
        let trusted = self.expected.as_ref().is_none_or(|e| *e == shown);
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = shown;
        Ok(trusted)
    }
}

struct Connection {
    ssh: client::Handle<Trust>,
    fingerprint: String,
    cut: Cut,
}

/// Connects and exchanges keys. No credentials are sent. Without `private_allowed`, only a
/// public address is connected to.
async fn dial(
    host: &str,
    port: u32,
    expected: Option<&str>,
    private_allowed: bool,
) -> Result<Connection, String> {
    let port = u16::try_from(port)
        .ok()
        .filter(|port| *port > 0)
        .ok_or("The port is not one from 1 to 65535")?;
    let told = |e: std::io::Error| format!("Could not connect to {host} on port {port}: {e}");
    // The addresses that are checked are the ones connected to, so a name cannot answer
    // otherwise the second time.
    let addresses: Vec<_> = lookup_host((host, port))
        .await
        .map_err(told)?
        .filter(|address| private_allowed || is_public(address.ip()))
        .collect();
    if addresses.is_empty() {
        return Err(format!("{host} is not at a public address"));
    }
    let stream = TcpStream::connect(&addresses[..]).await.map_err(told)?;
    let stream = stream.into_std().map_err(told)?;
    let cut = Cut(stream.try_clone().map_err(told)?);
    let stream = TcpStream::from_std(stream).map_err(told)?;
    let seen = Arc::new(Mutex::default());
    let trust = Trust {
        expected: expected.map(str::to_owned),
        seen: Arc::clone(&seen),
    };
    let connected = client::connect_stream(Arc::default(), stream, trust).await;
    let fingerprint = std::mem::take(&mut *seen.lock().unwrap_or_else(PoisonError::into_inner));
    match connected {
        Ok(ssh) => Ok(Connection {
            ssh,
            fingerprint,
            cut,
        }),
        Err(_) if expected.is_some_and(|e| !fingerprint.is_empty() && e != fingerprint) => Err(
            format!("The source's host key is not the expected one but {fingerprint}"),
        ),
        Err(error) => Err(format!(
            "{host} on port {port} did not answer as SSH: {error}"
        )),
    }
}

/// Answers which host key a server has.
pub fn host_key(node: &Arc<Node>, request: HostKeyRequest) {
    let node = node.clone();
    let answer = |node: &Node, request_id, found: Result<String, String>| {
        let (fingerprint, error) = match found {
            Ok(fingerprint) => (fingerprint, String::new()),
            Err(error) => (String::new(), error),
        };
        node.send(node_message::Message::HostKey(HostKey {
            request_id,
            fingerprint,
            error,
        }));
    };
    let Ok(permit) = ASKING.try_acquire() else {
        let busy = Err("The node is asking for too many host keys; try again".into());
        return answer(&node, request.id, busy);
    };
    tokio::spawn(async move {
        let _permit = permit;
        let asked = dial(&request.host, request.port, None, request.private_allowed);
        let found = match timeout(HOST_KEY_TIME, asked).await {
            Ok(found) => found.map(|connection| connection.fingerprint),
            Err(_) => Err("The source did not answer in time".into()),
        };
        answer(&node, request.id, found);
    });
}

pub(super) fn stopped(node: &Node) -> FileError {
    FileError::Invalid(if node.stopping.is_cancelled() {
        "The node was stopped"
    } else {
        "The import was cancelled"
    })
}

/// What the source says of itself is cut short.
fn told(error: SftpError) -> FileError {
    if matches!(error, SftpError::Timeout) {
        return SILENT;
    }
    let text: String = error.to_string().chars().take(200).collect();
    FileError::Told(format!("The source could not be read: {text}"))
}

fn is(error: &SftpError, code: StatusCode) -> bool {
    matches!(error, SftpError::Status(status) if status.status_code == code)
}

/// Signs in, and starts SFTP.
async fn sign_in(source: ImportFiles) -> Result<(Connection, RawSftpSession), FileError> {
    let silent = |_| SILENT;
    let failed = |e: russh::Error| FileError::Told(format!("The source could not be used: {e}"));
    let asked = dial(
        &source.host,
        source.port,
        Some(&source.fingerprint),
        source.private_allowed,
    );
    let mut connection = timeout(SILENCE, asked)
        .await
        .map_err(silent)?
        .map_err(FileError::Told)?;
    let ssh = &mut connection.ssh;
    let signed_in = timeout(
        SILENCE,
        ssh.authenticate_password(source.username, source.password),
    )
    .await
    .map_err(silent)?
    .map_err(failed)?;
    if !signed_in.success() {
        return Err(FileError::Invalid(
            "The source did not accept the username and password",
        ));
    }
    let channel = async {
        let channel = ssh.channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        Ok(channel)
    };
    let channel = timeout(SILENCE, channel)
        .await
        .map_err(silent)?
        .map_err(failed)?;
    let config = Config {
        request_timeout_secs: SILENCE.as_secs(),
        ..Config::default()
    };
    let sftp = RawSftpSession::new_with_config(channel.into_stream(), config);
    timeout(SILENCE, sftp.init())
        .await
        .map_err(silent)?
        .map_err(told)?;
    Ok((connection, sftp))
}

/// A signed-in source, asked from a blocking thread.
struct Source {
    node: Arc<Node>,
    sftp: RawSftpSession,
    _ssh: client::Handle<Trust>,
    _cut: Cut,
    runtime: Handle,
    stop: CancellationToken,
}

impl Source {
    /// Waits for an answer, but not once the import is to stop, and no longer than a source
    /// may be silent: the library's own limit starts only once a request is sent, which a
    /// source that takes nothing in can hold up.
    fn ask<T>(&self, answer: impl Future<Output = T>) -> Result<T> {
        self.runtime.block_on(async {
            tokio::select! {
                biased;
                () = self.stop.cancelled() => Err(stopped(&self.node)),
                answer = timeout(SILENCE, answer) => answer.map_err(|_| SILENT),
            }
        })
    }

    /// Whether a refusal only means that there is no such folder or file any more. Wings says
    /// no more than that it failed, so it is asked again.
    fn gone(&self, path: &str, folder: bool, refusal: &SftpError) -> Result<bool> {
        if is(refusal, StatusCode::NoSuchFile) {
            return Ok(true);
        }
        if !is(refusal, StatusCode::Failure) {
            return Ok(false);
        }
        let stat = self.ask(self.sftp.stat(path))?;
        Ok(match stat {
            Ok(now) => now.attrs.is_dir() != folder,
            Err(error) => is(&error, StatusCode::NoSuchFile),
        })
    }
}

/// A name in a listing that is a folder or a file.
struct Item {
    name: Vec<u8>,
    folder: bool,
    size: u64,
    mode: u32,
    modified: i64,
}

/// What one walk has been listed.
#[derive(Default)]
struct Listed {
    entries: u64,
    name_bytes: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Pass {
    /// Adds up what there is to read, and notes what will be left out.
    Measure,
    First,
    /// Reads what has another size or time than was read.
    Again,
    /// Notes what still has.
    Last,
}

struct Copying {
    source: Source,
    /// The directory of the source that is copied, without a "/" around it.
    from: String,
    mirror: Mirror,
    room: Room,
    /// The server's disk limit, and what the files read so far add up to.
    limit: u64,
    held: u64,
    /// For progress: what the listing promised, and what has arrived.
    total: u64,
    arrived: u64,
    progress: Progress,
    notes: Vec<String>,
}

impl Copying {
    /// The remote path of what is at `parts`, which are all from listings and so are text.
    fn remote(&self, parts: &[Vec<u8>]) -> String {
        let below = parts.join(&b'/');
        let below = String::from_utf8_lossy(&below);
        match (self.from.as_str(), below.as_ref()) {
            ("", below) => format!("/{below}"),
            (from, "") => format!("/{from}"),
            (from, below) => format!("/{from}/{below}"),
        }
    }

    fn note(&mut self, parts: &[Vec<u8>], what: &str) {
        let path = parts.join(&b'/');
        files::note(&mut self.notes, Path::new(OsStr::from_bytes(&path)), what);
    }

    /// The folders and files of one folder. None when it is not there any more.
    fn list(
        &mut self,
        parts: &mut Vec<Vec<u8>>,
        pass: Pass,
        seen: &mut Listed,
    ) -> Result<Option<Vec<Item>>> {
        let path = self.remote(parts);
        // Each part with its separator, and the zero that ends it.
        let used: usize = parts.iter().map(|part| part.len() + 1).sum();
        let opened = self.source.ask(self.source.sftp.opendir(path.as_str()))?;
        let handle = match opened {
            Ok(opened) => opened.handle,
            Err(refusal) if self.source.gone(&path, true, &refusal)? => return Ok(None),
            Err(refusal) => return Err(told(refusal)),
        };
        let mut items = Vec::new();
        loop {
            let listed = match self.source.ask(self.source.sftp.readdir(handle.clone()))? {
                Ok(listed) => listed.files,
                Err(end) if is(&end, StatusCode::Eof) => break,
                Err(refusal) if self.source.gone(&path, true, &refusal)? => return Ok(None),
                Err(refusal) => return Err(told(refusal)),
            };
            // Such a listing would never end.
            if listed.is_empty() {
                return Err(FileError::Invalid("The source sent an empty listing"));
            }
            for file in listed {
                seen.entries += 1;
                if seen.entries > MAX_ENTRIES {
                    return Err(TOO_MANY);
                }
                // Every real server lists these two. They are never followed.
                if matches!(file.filename.as_str(), "." | "..") {
                    continue;
                }
                let attrs = file.attrs;
                let replaced = file.filename.contains(char::REPLACEMENT_CHARACTER);
                let name = file.filename.into_bytes();
                if name.is_empty() || name.iter().any(|byte| matches!(byte, b'/' | 0)) {
                    return Err(FileError::Invalid(
                        "The source listed a name that no file can have",
                    ));
                }
                if name.len() > NAME_BYTES || used + name.len() + 1 > MAX_PATH_BYTES {
                    return Err(FileError::Invalid("A path on the source is too long"));
                }
                // A name that is not UTF-8 arrives changed, and then there is nothing
                // under it to ask for.
                let lost = replaced && {
                    parts.push(name.clone());
                    let stat = self.source.ask(self.source.sftp.stat(self.remote(parts)))?;
                    let lost = stat.is_err_and(|e| is(&e, StatusCode::NoSuchFile));
                    if lost && pass == Pass::Measure {
                        self.note(parts, "left out, because its name is not UTF-8");
                    }
                    parts.pop();
                    lost
                };
                if lost {
                    continue;
                }
                seen.name_bytes += name.len();
                if seen.name_bytes > ALL_NAME_BYTES {
                    return Err(FileError::Invalid(
                        "The names on the source are too long to hold",
                    ));
                }
                if attrs.is_dir() || attrs.is_regular() {
                    items.push(Item {
                        folder: attrs.is_dir(),
                        size: attrs.size.unwrap_or(0),
                        mode: attrs.permissions.unwrap_or(0),
                        modified: attrs.mtime.unwrap_or(0).into(),
                        name,
                    });
                } else if pass == Pass::Measure {
                    let what = if attrs.is_symlink() {
                        "left out, because it is a link"
                    } else {
                        "left out, because it is not a file"
                    };
                    parts.push(name);
                    self.note(parts, what);
                    parts.pop();
                }
            }
        }
        // It was only read, so nothing is lost if this fails.
        let _ = self.source.ask(self.source.sftp.close(handle))?;
        Ok(Some(items))
    }

    /// Goes through the whole tree. Says whether a file had changed.
    fn walk(&mut self, pass: Pass) -> Result<bool> {
        let (mut seen, mut changed) = (Listed::default(), false);
        let mut parts = Vec::new();
        let root = self
            .list(&mut parts, pass, &mut seen)?
            .ok_or(FileError::Invalid("The source has no directory to read"))?;
        // Each folder on the way down, with what is in it that is still to be seen.
        let mut open = vec![(None::<Item>, root)];
        while let Some((_, waiting)) = open.last_mut() {
            let Some(item) = waiting.pop() else {
                // Now that nothing more is made in it.
                if let Some((Some(folder), _)) = open.pop() {
                    parts.pop();
                    if matches!(pass, Pass::First | Pass::Again) {
                        let above: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
                        let Item {
                            name,
                            mode,
                            modified,
                            ..
                        } = &folder;
                        self.mirror.settle(&above, name, *mode, *modified)?;
                    }
                }
                continue;
            };
            parts.push(item.name.clone());
            if pass == Pass::Measure {
                if item.folder {
                    if let Some(inside) = self.list(&mut parts, pass, &mut seen)? {
                        open.push((Some(item), inside));
                        continue;
                    }
                } else {
                    self.total = self.total.saturating_add(item.size);
                }
                parts.pop();
                continue;
            }
            let held = {
                let above: Vec<&[u8]> =
                    parts[..parts.len() - 1].iter().map(Vec::as_slice).collect();
                self.mirror.held(&above, &item.name)?
            };
            match (item.folder, held) {
                (true, Held::Nothing) if pass == Pass::Last => {
                    changed = true;
                    self.note(
                        &parts,
                        "left out, because it appeared while the files were read",
                    );
                }
                (true, Held::Nothing | Held::Folder) => {
                    if let Some(inside) = self.list(&mut parts, pass, &mut seen)? {
                        let all: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
                        let room = &mut self.room;
                        if pass != Pass::Last {
                            self.mirror.folder(&all, &mut |bytes| room.take(bytes))?;
                        }
                        open.push((Some(item), inside));
                        continue;
                    }
                }
                (false, Held::File { size, modified })
                    if pass != Pass::First && (size, modified) == (item.size, item.modified) => {}
                (false, Held::Nothing | Held::File { .. }) if pass == Pass::Last => {
                    changed = true;
                    self.note(
                        &parts,
                        "kept changing while it was read, and may not be whole",
                    );
                }
                (false, held @ (Held::Nothing | Held::File { .. })) => {
                    changed = true;
                    let old = match held {
                        Held::File { size, .. } => Some(size),
                        _ => None,
                    };
                    self.fetch(&parts, &item, old)?;
                }
                _ => self.note(
                    &parts,
                    "left as it was, because it changed into something else while it was read",
                ),
            }
            parts.pop();
        }
        Ok(changed)
    }

    /// Reads the file at `parts` to its end, whatever size the listing gave. `old` is the
    /// size of an earlier copy, which this replaces.
    fn fetch(&mut self, parts: &[Vec<u8>], item: &Item, old: Option<u64>) -> Result<()> {
        let path = self.remote(parts);
        let above: Vec<&[u8]> = parts[..parts.len() - 1].iter().map(Vec::as_slice).collect();
        let source = &self.source;
        let opened = source
            .sftp
            .open(path.as_str(), OpenFlags::READ, FileAttributes::empty());
        let handle = match source.ask(opened)? {
            Ok(opened) => opened.handle,
            Err(refusal) if source.gone(&path, false, &refusal)? => return Ok(()),
            Err(refusal) => return Err(told(refusal)),
        };
        let room = &mut self.room;
        let mut file = self
            .mirror
            .file(&above, &item.name, old.is_none(), &mut |bytes| {
                room.take(bytes)
            })?;
        self.held -= old.unwrap_or(0);
        let (mut offset, mut next) = (0_u64, 0_u64);
        let mut asked = FuturesOrdered::new();
        // A small file takes one request and the one that finds its end.
        let mut ahead = 1;
        loop {
            while asked.len() < ahead {
                asked.push_back(source.sftp.read(handle.clone(), next, CHUNK));
                next += u64::from(CHUNK);
            }
            let data = match source.ask(asked.next())? {
                Some(Ok(data)) => data.data,
                Some(Err(end)) if is(&end, StatusCode::Eof) => break,
                Some(Err(error)) => return Err(told(error)),
                None => break,
            };
            let length = data.len() as u64;
            if length == 0 || length > u64::from(CHUNK) {
                return Err(FileError::Invalid("The source answered a read wrongly"));
            }
            self.held += length;
            if self.held > self.limit {
                return Err(TOO_LARGE);
            }
            self.room.take(length)?;
            file.write_all(&data)?;
            offset += length;
            // A short answer leaves a gap before the ones asked for ahead.
            if length < u64::from(CHUNK) {
                asked.clear();
                next = offset;
            } else {
                ahead = AHEAD;
            }
            self.arrived = self.arrived.saturating_add(length);
            self.progress.at(self.arrived, self.total);
        }
        drop(asked);
        // As above.
        let _ = source.ask(source.sftp.close(handle))?;
        drop(file);
        self.mirror
            .settle(&above, &item.name, item.mode, item.modified)
    }

    /// Blocks.
    fn run(mut self) -> Result<BackupMade> {
        self.walk(Pass::Measure)?;
        self.walk(Pass::First)?;
        let mut changed = true;
        for _ in 0..AGAIN {
            changed = self.walk(Pass::Again)?;
            if !changed {
                break;
            }
        }
        if changed {
            self.walk(Pass::Last)?;
        }
        self.mirror.flush()?;
        Ok(BackupMade {
            size_bytes: self.held,
            sha256: Vec::new(),
            etags: Vec::new(),
            complete: self.notes.is_empty(),
            notes: self.notes,
        })
    }
}

/// Reads the source's files beside the server's, and marks them to take their place. The
/// error is for people, and nothing was changed then.
pub(super) async fn read(
    node: &Arc<Node>,
    context: &jobs::Context,
    status: FileJobStatus,
    source: ImportFiles,
    stop: CancellationToken,
    cancel: &CancellationToken,
) -> Result<BackupMade, String> {
    // An empty one is everything.
    let from = kurogane_core::files::relative_path(&format!(
        "/{}",
        source.directory.trim_start_matches('/')
    ))
    .map_err(|_| "The source's directory is not a path".to_owned())?;
    let_go(context).await?;
    let work = {
        let (node, stop, job) = (node.clone(), stop.clone(), status.job_id.clone());
        let exchange = Exchange::new(&context.engine, context.server);
        let user = context.engine.settings.container_user;
        let limit = context.files.limit();
        let runtime = Handle::current();
        move || -> Result<BackupMade> {
            let copy = || {
                exchange.clear()?;
                let staging = exchange.unpacked.parent().map(Path::to_owned);
                let staging = staging.unwrap_or_default();
                fs::create_dir_all(&staging)?;
                let (connection, sftp) = runtime.block_on(async {
                    tokio::select! {
                        biased;
                        () = stop.cancelled() => Err(stopped(&node)),
                        signed_in = sign_in(source) => signed_in,
                    }
                })?;
                let copying = Copying {
                    from,
                    mirror: Mirror::new(&exchange.unpacked, user)?,
                    room: Room::new(staging),
                    limit,
                    held: 0,
                    total: 0,
                    arrived: 0,
                    progress: Progress::new(node.clone(), status),
                    notes: Vec::new(),
                    source: Source {
                        node: node.clone(),
                        sftp,
                        _ssh: connection.ssh,
                        _cut: connection.cut,
                        runtime: runtime.clone(),
                        stop: stop.clone(),
                    },
                };
                let made = copying.run()?;
                if stop.is_cancelled() {
                    return Err(stopped(&node));
                }
                exchange.mark(&job)?;
                Ok(made)
            };
            // Here too, so that a daemon that stops leaves nothing behind.
            copy().inspect_err(|_| {
                if let Err(error) = exchange.clear() {
                    tracing::warn!(%error, "an import left files behind");
                }
            })
        }
    };
    finished(tokio::task::spawn_blocking(work), &stop, cancel).await
}

/// Waits for the work, and has it stop when it is cancelled or takes too long.
async fn finished<T>(
    mut work: JoinHandle<Result<T>>,
    stop: &CancellationToken,
    cancel: &CancellationToken,
) -> Result<T, String> {
    let (done, late) = tokio::select! {
        done = &mut work => (done, false),
        () = cancel.cancelled() => {
            stop.cancel();
            (work.await, false)
        }
        () = sleep(WHOLE_TIME) => {
            stop.cancel();
            (work.await, true)
        }
    };
    done.map_err(|e| e.to_string())?
        .map_err(|e| if late { LATE.to_owned() } else { e.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn an_import_that_takes_too_long_is_stopped() {
        let (stop, cancel) = (CancellationToken::new(), CancellationToken::new());
        let stopping = stop.clone();
        let work = tokio::spawn(async move {
            stopping.cancelled().await;
            Err::<(), _>(FileError::Invalid("It was stopped"))
        });
        let begun = tokio::time::Instant::now();
        let done = finished(work, &stop, &cancel).await;
        assert_eq!(done, Err(LATE.to_owned()));
        assert!(begun.elapsed() >= WHOLE_TIME);

        // One that ends in time says what it says.
        let stop = CancellationToken::new();
        let work = tokio::spawn(async { Ok(1) });
        assert_eq!(finished(work, &stop, &cancel).await, Ok(1));
        assert!(!stop.is_cancelled());
    }
}
