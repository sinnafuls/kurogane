//! A node that speaks the file half of `node.proto` over TLS: it answers file requests, calls
//! `Transfer`, reports archive jobs and asks about SFTP sign-ins. It keeps files in memory and
//! does what the test tells it, so it says nothing about how a real daemon treats a disk.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};

use kurogane_core::lifecycle::State;
use kurogane_db::PgPool;
use kurogane_proto::v1::{
    BackupMade, BackupRequest, BackupUrl, BackupUrlRequest, Chunk, Command, CommandOutcome,
    CommandResult, ConsoleBatch, ConsoleLine, ConsoleSource, ExtractArchive, FileContent,
    FileEntry, FileHash, FileJobStatus, FileKind, FileOutcome, FileRequest, FileResponse,
    FileVersion, HashFiles, Heartbeat, Hello, HostKey, HostKeyRequest, NodeMessage, NodeSystem,
    OpenTransfer, PathSize, SftpAccess, SftpLogin, SftpRenew, SftpServer, TransferEnd,
    TransferStart, TrashItem, backup_request, chunk, file_request,
    node_gateway_client::NodeGatewayClient, node_message::Message, open_transfer, panel_message,
};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use tokio::{
    sync::{Semaphore, mpsc},
    task::{JoinHandle, JoinSet},
    time::{Instant, timeout},
};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Status, Streaming, transport::Identity};
use uuid::Uuid;

use crate::{fleet::*, gateway::*, support::*};

pub const SFTP_PORT: u32 = 2299;
pub const HOST_KEY: &str = "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU";

#[derive(Clone)]
pub struct Stored {
    pub data: Vec<u8>,
    pub version: String,
}

/// How a download is answered.
#[derive(Clone, Copy, Default)]
pub enum Down {
    #[default]
    Serve,
    /// `start`, `end` with this outcome.
    Refuse(FileOutcome),
    /// Sends this many bytes, then the stream closes without `end`.
    CutAfter(usize),
    /// Sends this many bytes, then `end` with a failure.
    FailAfter(usize),
    /// Sends this many bytes, then nothing, with the stream left open.
    StallAfter(usize),
    /// Sends this many bytes and the rest once [`FileNode::release`] is called.
    GateAfter(usize),
    /// Names this size for whatever the file holds.
    Declare(u64),
    /// Never calls `Transfer`.
    Ignore,
}

/// How an upload is answered.
#[derive(Clone, Copy, Default)]
pub enum Up {
    #[default]
    Accept,
    /// `end` with this outcome as soon as the stream is open.
    RefuseAtStart(FileOutcome),
    /// Takes everything, then `end` with this outcome.
    RefuseAtEnd(FileOutcome),
    /// Takes everything and never answers.
    Stall,
    /// Takes everything, then closes without `end`.
    Cut,
    Ignore,
}

#[derive(Clone, Default)]
pub struct Script {
    /// The outcome of a file or backup request, by [`operation`] or [`backup_operation`]. `Ok` when absent.
    pub outcomes: HashMap<&'static str, FileOutcome>,
    /// The node no longer holds any server it is told to delete.
    pub deleted: bool,
    /// File requests get no answer.
    pub silent: bool,
    pub entries: Vec<FileEntry>,
    pub truncated: bool,
    /// Listing, renaming and removing go by the files that are held, not by `entries`.
    pub tree: bool,
    /// What `ListTrash` is answered with.
    pub trash: Vec<TrashItem>,
    pub down: Down,
    pub up: Up,
}

/// What the node saw of one upload.
#[derive(Clone, Default)]
pub struct Upload {
    pub path: String,
    pub data: Vec<u8>,
    pub largest_chunk: usize,
    /// The outcome in the panel's `end`, if it sent one.
    pub end: Option<i32>,
    /// The stream is over.
    pub closed: bool,
}

#[derive(Default)]
pub struct Seen {
    pub script: Script,
    /// By path relative to the server's directory.
    pub files: HashMap<String, Stored>,
    pub commands: Vec<Command>,
    pub requests: Vec<FileRequest>,
    pub transfers: Vec<OpenTransfer>,
    pub uploads: Vec<Upload>,
    pub backups: Vec<BackupRequest>,
    pub host_keys: Vec<HostKeyRequest>,
    access: HashMap<String, SftpAccess>,
    urls: HashMap<String, BackupUrl>,
    versions: u64,
}

pub struct FileNode {
    pub id: Uuid,
    pub target: Target,
    pub credentials: Credentials,
    pub seen: Arc<Mutex<Seen>>,
    gate: Arc<Semaphore>,
    sender: mpsc::Sender<NodeMessage>,
    task: JoinHandle<()>,
}

impl Drop for FileNode {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Whether `path` is `root` or below it.
fn within(path: &str, root: &str) -> bool {
    root.is_empty()
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// What lies directly in `directory`, as the files say.
fn listing(
    files: &HashMap<String, Stored>,
    directory: &str,
) -> Result<Vec<FileEntry>, FileOutcome> {
    if files.contains_key(directory) {
        return Err(FileOutcome::WrongKind);
    }
    let mut entries = BTreeMap::new();
    for (path, file) in files {
        let rest = if directory.is_empty() {
            Some(path.as_str())
        } else {
            path.strip_prefix(directory)
                .and_then(|rest| rest.strip_prefix('/'))
        };
        match rest.map(|rest| rest.split_once('/').map_or((rest, false), |r| (r.0, true))) {
            Some((name, true)) => {
                entries.insert(name, entry(name, FileKind::Directory, 0));
            }
            Some((name, false)) => {
                let size = file.data.len() as u64;
                entries.insert(name, entry(name, FileKind::File, size));
            }
            None => {}
        }
    }
    if entries.is_empty() && !directory.is_empty() {
        Err(FileOutcome::NotFound)
    } else {
        Ok(entries.into_values().collect())
    }
}

/// Does what is asked of the files that are held, and says what it found.
fn serve(seen: &mut Seen, request: &FileRequest, response: &mut FileResponse) {
    use file_request::Operation;
    match &request.operation {
        Some(Operation::List(list)) if seen.script.tree => match listing(&seen.files, &list.path) {
            Ok(entries) => response.entries = entries,
            Err(outcome) => response.outcome = outcome.into(),
        },
        Some(Operation::Read(read)) => {
            let max = read.max_bytes as usize;
            for path in &read.paths {
                let Some(file) = seen.files.get(path) else {
                    continue;
                };
                let data = if read.tail {
                    &file.data[file.data.len().saturating_sub(max)..]
                } else {
                    &file.data[..file.data.len().min(max)]
                };
                response.files.push(FileContent {
                    path: path.clone(),
                    data: data.to_vec(),
                    size_bytes: file.data.len() as u64,
                    modified_at_ms: 1_800_000_000_000,
                    version: file.version.clone(),
                });
            }
        }
        Some(Operation::Measure(measure)) => {
            for path in &measure.paths {
                let sizes: Vec<_> = seen
                    .files
                    .iter()
                    .filter(|(file, _)| within(file, path))
                    .map(|(_, stored)| stored.data.len() as u64)
                    .collect();
                if !sizes.is_empty() {
                    response.sizes.push(PathSize {
                        path: path.clone(),
                        size_bytes: sizes.iter().sum(),
                        modified_at_ms: 1_800_000_000_000,
                    });
                }
            }
        }
        Some(Operation::Rename(rename)) if seen.script.tree => {
            let moved: Vec<_> = seen
                .files
                .keys()
                .filter(|file| within(file, &rename.from))
                .cloned()
                .collect();
            for file in moved {
                let stored = seen.files.remove(&file).expect("listed just now");
                let to = format!("{}{}", rename.to, &file[rename.from.len()..]);
                seen.files.insert(to, stored);
            }
        }
        Some(Operation::Remove(remove)) if seen.script.tree => {
            seen.files
                .retain(|file, _| !remove.paths.iter().any(|path| within(file, path)));
        }
        Some(Operation::Hash(wanted)) => response.hashes = hashed(&seen.files, wanted),
        Some(Operation::Extract(extract)) if seen.script.tree => extract_zip(seen, extract),
        _ => {}
    }
}

/// The hashes of the files directly in a directory. The fingerprint is not CurseForge's.
fn hashed(files: &HashMap<String, Stored>, wanted: &HashFiles) -> Vec<FileHash> {
    let mut hashes = Vec::new();
    for (path, file) in files {
        let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
        let size_bytes = file.data.len() as u64;
        let known = |k: &kurogane_proto::v1::KnownFile| {
            k.name == name && k.size_bytes == size_bytes && k.modified_at_ms == 1_800_000_000_000
        };
        if directory != wanted.directory || wanted.known.iter().any(known) {
            continue;
        }
        hashes.push(FileHash {
            name: name.to_owned(),
            size_bytes,
            modified_at_ms: 1_800_000_000_000,
            sha1: Sha1::digest(&file.data).to_vec(),
            sha256: Sha256::digest(&file.data).to_vec(),
            sha512: Sha512::digest(&file.data).to_vec(),
            fingerprint: 0,
        });
    }
    hashes
}

fn extract_zip(seen: &mut Seen, wanted: &ExtractArchive) {
    let archive = seen.files[&wanted.path].data.clone();
    // A test that puts something else there puts what comes out of it there itself.
    let Ok(mut zip) = zip::ZipArchive::new(std::io::Cursor::new(archive)) else {
        return;
    };
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).expect("an entry");
        let name = entry.name().expect("a name").into_owned();
        let inside = name
            .strip_prefix(&wanted.folder)
            .map(|rest| rest.trim_start_matches('/'));
        let Some(inside) = inside.filter(|_| !entry.is_dir()) else {
            continue;
        };
        let path = if wanted.destination.is_empty() {
            inside.to_owned()
        } else {
            format!("{}/{inside}", wanted.destination)
        };
        let mut data = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut data).expect("its content");
        seen.versions += 1;
        let version = format!("v{}", seen.versions);
        seen.files.insert(path, Stored { data, version });
    }
}

fn wrap(message: Message) -> NodeMessage {
    NodeMessage {
        message: Some(message),
    }
}

fn piece(chunk: chunk::Chunk) -> Chunk {
    Chunk { chunk: Some(chunk) }
}

fn end(outcome: FileOutcome, file: Option<FileVersion>) -> Chunk {
    piece(chunk::Chunk::End(TransferEnd {
        outcome: outcome.into(),
        detail: match outcome {
            FileOutcome::Ok => String::new(),
            _ => "the test node refused".to_owned(),
        },
        file,
    }))
}

pub fn operation(request: &FileRequest) -> &'static str {
    use file_request::Operation;
    match &request.operation {
        Some(Operation::List(_)) => "list",
        Some(Operation::CreateDirectory(_)) => "create_directory",
        Some(Operation::Rename(_)) => "rename",
        Some(Operation::Remove(_)) => "remove",
        Some(Operation::Compress(_)) => "compress",
        Some(Operation::Extract(_)) => "extract",
        Some(Operation::Read(_)) => "read",
        Some(Operation::Hash(_)) => "hash",
        Some(Operation::Measure(_)) => "measure",
        Some(Operation::ListTrash(_)) => "list_trash",
        Some(Operation::RestoreTrash(_)) => "restore_trash",
        Some(Operation::EmptyTrash(_)) => "empty_trash",
        None => "none",
    }
}

pub fn backup_operation(request: &BackupRequest) -> &'static str {
    use backup_request::Operation;
    match &request.operation {
        Some(Operation::Create(_)) => "backup",
        Some(Operation::Restore(_)) => "restore",
        Some(Operation::Cancel(_)) => "cancel",
        Some(Operation::Remove(_)) => "remove_backup",
        Some(Operation::Import(_)) => "import",
        None => "none",
    }
}

pub fn entry(name: &str, kind: FileKind, size_bytes: u64) -> FileEntry {
    FileEntry {
        name: name.to_owned(),
        kind: kind.into(),
        target_kind: FileKind::Unspecified.into(),
        size_bytes,
        modified_at_ms: 1_800_000_000_000,
    }
}

pub fn hello() -> Hello {
    Hello {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        system: Some(NodeSystem {
            os: "Debian 13".to_owned(),
            arch: "x86_64".to_owned(),
            cpu_cores: 8,
            memory_bytes: 32 * GIB as u64,
            disk_bytes: 500 * GIB as u64,
        }),
        servers: Vec::new(),
        sftp: Some(SftpServer {
            port: SFTP_PORT,
            host_key_fingerprint: HOST_KEY.to_owned(),
        }),
        file_jobs: Vec::new(),
        mounts: Vec::new(),
        build_sha256: Vec::new(),
        private_networks: true,
    }
}

fn identity(credentials: &Credentials) -> Identity {
    Identity::from_pem(
        pem("CERTIFICATE", &credentials.certificate),
        credentials.key.as_bytes(),
    )
}

/// Calls `Transfer` as this node, having put `start` with `id` on the stream.
pub async fn transfer(
    target: &Target,
    credentials: &Credentials,
    id: &str,
) -> Result<(mpsc::Sender<Chunk>, Streaming<Chunk>), Status> {
    let channel = target.channel(Some(identity(credentials))).await?;
    let (sender, receiver) = mpsc::channel(8);
    sender
        .try_send(piece(chunk::Chunk::Start(TransferStart {
            transfer_id: id.to_owned(),
        })))
        .expect("room for the start");
    let response = timeout(
        SOON,
        NodeGatewayClient::new(channel).transfer(ReceiverStream::new(receiver)),
    )
    .await
    .map_err(|_| Status::deadline_exceeded("no answer to Transfer"))??;
    Ok((sender, response.into_inner()))
}

async fn download(
    sender: mpsc::Sender<Chunk>,
    mut inbound: Streaming<Chunk>,
    file: Option<Stored>,
    down: Down,
    gate: Arc<Semaphore>,
) {
    let send = async |chunk: Chunk| sender.send(chunk).await.is_ok();
    let data = |bytes: &[u8]| piece(chunk::Chunk::Data(bytes.to_vec()));
    if let Down::Refuse(outcome) = down {
        send(end(outcome, None)).await;
    } else if let Some(file) = file {
        let size_bytes = match down {
            Down::Declare(size) => size,
            _ => file.data.len() as u64,
        };
        send(piece(chunk::Chunk::File(FileVersion {
            version: file.version,
            size_bytes,
        })))
        .await;
        let stop = match down {
            Down::CutAfter(at)
            | Down::FailAfter(at)
            | Down::StallAfter(at)
            | Down::GateAfter(at) => at.min(file.data.len()),
            _ => file.data.len(),
        };
        for part in file.data[..stop].chunks(64 * 1024) {
            if !send(data(part)).await {
                return;
            }
        }
        match down {
            Down::CutAfter(_) => {}
            Down::FailAfter(_) => {
                send(end(FileOutcome::Failed, None)).await;
            }
            Down::StallAfter(_) => while let Ok(Some(_)) = inbound.message().await {},
            Down::GateAfter(_) => {
                gate.acquire().await.expect("the gate").forget();
                for part in file.data[stop..].chunks(64 * 1024) {
                    send(data(part)).await;
                }
                send(end(FileOutcome::Ok, None)).await;
            }
            _ => {
                send(end(FileOutcome::Ok, None)).await;
            }
        }
    } else {
        send(end(FileOutcome::NotFound, None)).await;
    }
    drop(sender);
    while let Ok(Some(_)) = inbound.message().await {}
}

async fn upload(
    sender: mpsc::Sender<Chunk>,
    mut inbound: Streaming<Chunk>,
    seen: Arc<Mutex<Seen>>,
    index: usize,
    up: Up,
) {
    let lock = || seen.lock().expect("seen");
    if let Up::RefuseAtStart(outcome) = up {
        let _ = sender.send(end(outcome, None)).await;
    }
    while let Ok(Some(message)) = inbound.message().await {
        match message.chunk {
            Some(chunk::Chunk::Data(bytes)) => {
                let mut seen = lock();
                let upload = &mut seen.uploads[index];
                upload.largest_chunk = upload.largest_chunk.max(bytes.len());
                upload.data.extend_from_slice(&bytes);
            }
            Some(chunk::Chunk::End(last)) => {
                lock().uploads[index].end = Some(last.outcome);
                match up {
                    Up::Accept if last.outcome == i32::from(FileOutcome::Ok) => {
                        let file = {
                            let mut seen = lock();
                            seen.versions += 1;
                            let version = format!("v{}", seen.versions);
                            let data = seen.uploads[index].data.clone();
                            let size_bytes = data.len() as u64;
                            let path = seen.uploads[index].path.clone();
                            let stored = Stored {
                                data,
                                version: version.clone(),
                            };
                            seen.files.insert(path, stored);
                            FileVersion {
                                version,
                                size_bytes,
                            }
                        };
                        let _ = sender.send(end(FileOutcome::Ok, Some(file))).await;
                    }
                    Up::RefuseAtEnd(outcome) => {
                        let _ = sender.send(end(outcome, None)).await;
                    }
                    Up::Stall => while let Ok(Some(_)) = inbound.message().await {},
                    _ => {}
                }
                break;
            }
            other => panic!("the panel sent {other:?} in an upload"),
        }
    }
    drop(sender);
    while let Ok(Some(_)) = inbound.message().await {}
    lock().uploads[index].closed = true;
}

impl FileNode {
    /// Enrols a node through the API and connects it.
    pub async fn join(fleet: &Fleet, port: u16, name: &str) -> Self {
        let (target, credentials, _) = enrolled(fleet, port, name).await;
        Self::connect(target, credentials, hello(), Arc::default()).await
    }

    /// Opens a new stream with the same identity and files, as after a restart of the daemon.
    pub async fn reconnect(&self, hello: Hello) -> Self {
        Self::connect(
            self.target.clone(),
            self.credentials.clone(),
            hello,
            self.seen.clone(),
        )
        .await
    }

    async fn connect(
        target: Target,
        credentials: Credentials,
        hello: Hello,
        seen: Arc<Mutex<Seen>>,
    ) -> Self {
        let channel = target
            .channel(Some(identity(&credentials)))
            .await
            .expect("a channel");
        let (sender, receiver) = mpsc::channel(64);
        sender
            .try_send(wrap(Message::Hello(hello)))
            .expect("room for the hello");
        let mut inbound = timeout(
            SOON,
            NodeGatewayClient::new(channel).connect(ReceiverStream::new(receiver)),
        )
        .await
        .expect("an answer")
        .expect("connect")
        .into_inner();
        let first = timeout(SOON, inbound.message())
            .await
            .expect("a welcome")
            .expect("a welcome")
            .expect("a welcome");
        assert!(
            matches!(first.message, Some(panel_message::Message::Welcome(_))),
            "{first:?}"
        );
        let gate = Arc::new(Semaphore::new(0));
        let task = tokio::spawn({
            let (seen, sender, gate) = (seen.clone(), sender.clone(), gate.clone());
            let (target, credentials) = (target.clone(), credentials.clone());
            async move {
                // Aborting this task takes its transfers along.
                let mut transfers = JoinSet::new();
                // A node without heartbeats is offline after 30 seconds.
                let beat = sender.clone();
                transfers.spawn(async move {
                    let mut every = tokio::time::interval(Duration::from_secs(5));
                    loop {
                        every.tick().await;
                        let message = wrap(Message::Heartbeat(Heartbeat::default()));
                        if beat.send(message).await.is_err() {
                            break;
                        }
                    }
                });
                while let Ok(Some(message)) = inbound.message().await {
                    let reply = match message.message {
                        Some(panel_message::Message::Command(command)) => {
                            let command_id = command.id.clone();
                            let mut seen = seen.lock().expect("seen");
                            let outcome = if seen.script.deleted && kind(&command) == "delete" {
                                CommandOutcome::UnknownServer
                            } else {
                                CommandOutcome::Accepted
                            };
                            seen.commands.push(command);
                            Some(Message::Result(CommandResult {
                                command_id,
                                outcome: outcome.into(),
                                detail: String::new(),
                            }))
                        }
                        Some(panel_message::Message::File(request)) => {
                            let mut seen = seen.lock().expect("seen");
                            let kind = operation(&request);
                            let outcome = seen
                                .script
                                .outcomes
                                .get(kind)
                                .copied()
                                .unwrap_or(FileOutcome::Ok);
                            let list = kind == "list" && outcome == FileOutcome::Ok;
                            let mut response = FileResponse {
                                request_id: request.id.clone(),
                                outcome: outcome.into(),
                                detail: match outcome {
                                    FileOutcome::Ok => String::new(),
                                    _ => "the test node refused".to_owned(),
                                },
                                entries: if list {
                                    seen.script.entries.clone()
                                } else {
                                    Vec::new()
                                },
                                truncated: list && seen.script.truncated,
                                trash: if kind == "list_trash" && outcome == FileOutcome::Ok {
                                    seen.script.trash.clone()
                                } else {
                                    Vec::new()
                                },
                                ..FileResponse::default()
                            };
                            if outcome == FileOutcome::Ok {
                                serve(&mut seen, &request, &mut response);
                            }
                            seen.requests.push(request);
                            (!seen.script.silent).then_some(Message::File(response))
                        }
                        Some(panel_message::Message::Backup(request)) => {
                            let mut seen = seen.lock().expect("seen");
                            let kind = backup_operation(&request);
                            let outcome = seen.script.outcomes.get(kind).copied();
                            let response = FileResponse {
                                request_id: request.id.clone(),
                                outcome: outcome.unwrap_or(FileOutcome::Ok).into(),
                                ..FileResponse::default()
                            };
                            seen.backups.push(request);
                            (!seen.script.silent).then_some(Message::File(response))
                        }
                        Some(panel_message::Message::HostKey(request)) => {
                            seen.lock().expect("seen").host_keys.push(request.clone());
                            Some(Message::HostKey(HostKey {
                                request_id: request.id,
                                fingerprint: HOST_KEY.to_owned(),
                                error: String::new(),
                            }))
                        }
                        Some(panel_message::Message::BackupUrl(url)) => {
                            let mut seen = seen.lock().expect("seen");
                            seen.urls.insert(url.id.clone(), url);
                            None
                        }
                        Some(panel_message::Message::Transfer(open)) => {
                            let (script, file, index) = {
                                let mut seen = seen.lock().expect("seen");
                                let index = seen.uploads.len();
                                let uploaded = match &open.direction {
                                    Some(open_transfer::Direction::Upload(_)) => {
                                        Some(open.path.clone())
                                    }
                                    Some(open_transfer::Direction::UploadBackup(sent)) => {
                                        Some(sent.backup_id.clone())
                                    }
                                    _ => None,
                                };
                                if let Some(path) = uploaded {
                                    seen.uploads.push(Upload {
                                        path,
                                        ..Upload::default()
                                    });
                                }
                                // A backup is kept under its ID.
                                let path = match &open.direction {
                                    Some(open_transfer::Direction::DownloadBackup(wanted)) => {
                                        &wanted.backup_id
                                    }
                                    _ => &open.path,
                                };
                                let file = seen.files.get(path).cloned();
                                seen.transfers.push(open.clone());
                                (seen.script.clone(), file, index)
                            };
                            let ignored = match open.direction {
                                Some(
                                    open_transfer::Direction::Download(_)
                                    | open_transfer::Direction::DownloadBackup(_),
                                ) => {
                                    matches!(script.down, Down::Ignore)
                                }
                                _ => matches!(script.up, Up::Ignore),
                            };
                            if !ignored {
                                let (target, credentials) = (target.clone(), credentials.clone());
                                let (seen, gate) = (seen.clone(), gate.clone());
                                transfers.spawn(async move {
                                    let (sender, inbound) =
                                        match self::transfer(&target, &credentials, &open.id).await
                                        {
                                            Ok(streams) => streams,
                                            Err(status) => panic!("Transfer refused: {status:?}"),
                                        };
                                    match open.direction {
                                        Some(
                                            open_transfer::Direction::Download(_)
                                            | open_transfer::Direction::DownloadBackup(_),
                                        ) => {
                                            download(sender, inbound, file, script.down, gate)
                                                .await;
                                        }
                                        _ => upload(sender, inbound, seen, index, script.up).await,
                                    }
                                });
                            }
                            None
                        }
                        Some(panel_message::Message::SftpAccess(access)) => {
                            let mut seen = seen.lock().expect("seen");
                            seen.access.insert(access.id.clone(), access);
                            None
                        }
                        _ => None,
                    };
                    if let Some(reply) = reply
                        && sender.send(wrap(reply)).await.is_err()
                    {
                        break;
                    }
                }
            }
        });
        Self {
            id: credentials.node_id,
            target,
            credentials,
            seen,
            gate,
            sender,
            task,
        }
    }

    pub fn script(&self, change: impl FnOnce(&mut Script)) {
        change(&mut self.seen.lock().expect("seen").script);
    }

    /// Puts a file on the node, by path relative to the server's directory.
    pub fn put(&self, path: &str, data: impl Into<Vec<u8>>) {
        let mut seen = self.seen.lock().expect("seen");
        seen.versions += 1;
        let version = format!("v{}", seen.versions);
        let data = data.into();
        seen.files.insert(path.to_owned(), Stored { data, version });
    }

    pub fn file(&self, path: &str) -> Option<Stored> {
        self.seen.lock().expect("seen").files.get(path).cloned()
    }

    pub fn requests(&self) -> Vec<FileRequest> {
        self.seen.lock().expect("seen").requests.clone()
    }

    pub fn transfers(&self) -> Vec<OpenTransfer> {
        self.seen.lock().expect("seen").transfers.clone()
    }

    /// File requests and transfers together: what the panel has asked of the node's files.
    pub fn asked(&self) -> usize {
        let seen = self.seen.lock().expect("seen");
        seen.requests.len() + seen.transfers.len()
    }

    /// Lets one gated download go on.
    pub fn release(&self) {
        self.gate.add_permits(1);
    }

    /// Waits until `found` answers with something.
    pub async fn until<T>(&self, what: &str, found: impl Fn(&Seen) -> Option<T>) -> T {
        let deadline = Instant::now() + SOON;
        loop {
            if let Some(found) = found(&self.seen.lock().expect("seen")) {
                return found;
            }
            assert!(Instant::now() < deadline, "the node waited for {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The only upload, once its stream is over.
    pub async fn uploaded(&self) -> Upload {
        self.until("an upload to end", |seen| {
            assert!(seen.uploads.len() <= 1, "more than one upload");
            seen.uploads.first().filter(|u| u.closed).cloned()
        })
        .await
    }

    pub async fn send(&self, message: Message) {
        self.sender
            .send(wrap(message))
            .await
            .expect("the stream is open");
    }

    /// Console lines of the game with these numbers.
    pub async fn lines(&self, server: Uuid, seqs: impl IntoIterator<Item = u64>) {
        let lines = seqs
            .into_iter()
            .map(|seq| ConsoleLine {
                seq,
                at_ms: 1_800_000_000_000,
                source: ConsoleSource::Server.into(),
                text: format!("line {seq}"),
            })
            .collect();
        let batch = ConsoleBatch {
            server_id: server.to_string(),
            lines,
        };
        self.sender
            .send(wrap(Message::Console(batch)))
            .await
            .expect("connected");
    }

    pub async fn report(&self, server: Uuid, state: State) {
        self.send(Message::Status(FakeNode::status(server, state)))
            .await;
    }

    pub async fn job(&self, job: Uuid, server: Uuid, progress: u32, ended: bool, error: &str) {
        self.send(Message::FileJob(FileJobStatus {
            job_id: job.to_string(),
            server_id: server.to_string(),
            progress,
            ended,
            error: error.to_owned(),
            backup: None,
        }))
        .await;
    }

    /// Says that a backup is done.
    pub async fn made(&self, backup: Uuid, server: Uuid, made: BackupMade) {
        self.send(Message::FileJob(FileJobStatus {
            job_id: backup.to_string(),
            server_id: server.to_string(),
            progress: 100,
            ended: true,
            error: String::new(),
            backup: Some(made),
        }))
        .await;
    }

    /// Waits for the `nth` request of a kind about backups.
    pub async fn backup_request(&self, wanted: &str, nth: usize) -> BackupRequest {
        self.until(wanted, |seen| {
            seen.backups
                .iter()
                .filter(|request| backup_operation(request) == wanted)
                .nth(nth - 1)
                .cloned()
        })
        .await
    }

    /// Asks for an address in storage, as for a part of an upload.
    pub async fn url(&self, job: Uuid, part: u32) -> BackupUrl {
        let id = Uuid::now_v7().to_string();
        self.send(Message::BackupUrl(BackupUrlRequest {
            id: id.clone(),
            job_id: job.to_string(),
            part,
        }))
        .await;
        self.until("an address", |seen| seen.urls.get(&id).cloned())
            .await
    }

    async fn access(&self, id: &str) -> SftpAccess {
        self.until("an answer about SFTP", |seen| seen.access.get(id).cloned())
            .await
    }

    pub async fn login(&self, username: &str, password: &str, client_ip: &str) -> SftpAccess {
        let id = Uuid::now_v7().to_string();
        self.send(Message::SftpLogin(SftpLogin {
            id: id.clone(),
            username: username.to_owned(),
            password: password.to_owned(),
            client_ip: client_ip.to_owned(),
            ..Default::default()
        }))
        .await;
        self.access(&id).await
    }

    /// As `login`, with a public key in place of a password.
    pub async fn login_with_key(
        &self,
        username: &str,
        public_key: Vec<u8>,
        key_proved: bool,
        client_ip: &str,
    ) -> SftpAccess {
        let id = Uuid::now_v7().to_string();
        self.send(Message::SftpLogin(SftpLogin {
            id: id.clone(),
            username: username.to_owned(),
            client_ip: client_ip.to_owned(),
            public_key,
            key_proved,
            ..Default::default()
        }))
        .await;
        self.access(&id).await
    }

    pub async fn renew(&self, credential_id: &str, server_id: &str) -> SftpAccess {
        let id = Uuid::now_v7().to_string();
        self.send(Message::SftpRenew(SftpRenew {
            id: id.clone(),
            credential_id: credential_id.to_owned(),
            server_id: server_id.to_owned(),
        }))
        .await;
        self.access(&id).await
    }

    /// A server on this node, installed and running.
    pub async fn server(&self, fleet: &Fleet, name: &str) -> Uuid {
        let body = fleet.server_body(self.id, name).await;
        self.server_from(fleet, &body).await
    }

    /// The same, made from a body of the test's own.
    pub async fn server_from(&self, fleet: &Fleet, body: &serde_json::Value) -> Uuid {
        let server = self.installing_from(fleet, body).await;
        self.report(server, State::Offline).await;
        self.commanded(server, 2).await;
        self.report(server, State::Starting).await;
        self.report(server, State::Running).await;
        fleet.server_state(server, "running").await;
        server
    }

    pub async fn installing(&self, fleet: &Fleet, name: &str) -> Uuid {
        let body = fleet.server_body(self.id, name).await;
        self.installing_from(fleet, &body).await
    }

    async fn installing_from(&self, fleet: &Fleet, body: &serde_json::Value) -> Uuid {
        let created = fleet.create(body).await;
        self.commanded(created.server, 1).await;
        self.report(created.server, State::Installing).await;
        fleet.server_state(created.server, "installing").await;
        created.server
    }

    /// Waits for the `nth` command about a server, not counting `apply`.
    async fn commanded(&self, server: Uuid, nth: usize) {
        let server = server.to_string();
        self.until("a command", |seen| {
            let found = seen
                .commands
                .iter()
                .filter(|c| c.server_id == server && kind(c) != "apply");
            (found.count() >= nth).then_some(())
        })
        .await;
    }
}

/// A panel, one node of the kind above and a running server on it that `owner` owns.
pub struct World {
    pub fleet: Fleet,
    pub port: u16,
    pub node: FileNode,
    pub server: Uuid,
    pub owner: User,
}

impl World {
    pub async fn new(pool: &PgPool) -> Self {
        let (fleet, port) = listening(pool).await;
        let node = FileNode::join(&fleet, port, "london-01").await;
        fleet.allocate(node.id, "25640-25649").await;
        let server = node.server(&fleet, "smp").await;
        let owner = fleet.user("owner").await;
        fleet.set_owner(server, &owner).await;
        Self {
            fleet,
            port,
            node,
            server,
            owner,
        }
    }

    /// The address under this server, such as `/files`.
    pub fn at(&self, rest: &str) -> String {
        format!("/api/v1/servers/{}{rest}", self.server)
    }

    pub fn content(&self, path: &str) -> String {
        self.at(&format!("/files/content?path={}", encode(path)))
    }

    /// A download as the owner.
    pub async fn download(&self, path: &str) -> Reply {
        let call = Call::get(&self.content(path)).session(&self.owner.token);
        self.fleet.panel.send(call).await
    }

    /// An upload as the owner, not yet sent.
    pub fn upload(&self, path: &str) -> Call {
        Call::new(axum::http::Method::PUT, &self.content(path))
            .origin(ORIGIN)
            .header("content-type", "application/octet-stream")
            .session(&self.owner.token)
    }

    pub async fn put(&self, path: &str, data: &[u8]) -> Reply {
        self.fleet.panel.send(self.upload(path).body(data)).await
    }

    /// A POST below `/files` as the owner.
    pub async fn change(&self, action: &str, body: &serde_json::Value) -> Reply {
        let path = format!("/servers/{}/files/{action}", self.server);
        self.fleet.post(&self.owner, &path, body).await
    }

    pub async fn list(&self, path: &str) -> Reply {
        let path = format!("/servers/{}/files?path={}", self.server, encode(path));
        self.fleet.get(&self.owner, &path).await
    }
}

/// Percent-encodes everything a query value may not hold as it is.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}
