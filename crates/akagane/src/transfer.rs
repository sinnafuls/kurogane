//! File content, each file on a connection of its own, so that a large one delays nothing.
//! One chunk is in memory at a time.

use std::{
    fs::File,
    io::{Read, Write},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, bail};
use kurogane_proto::v1::{
    Chunk, FileOutcome, FileVersion, OpenTransfer, TransferEnd, TransferStart, Upload, chunk,
    node_gateway_client::NodeGatewayClient, open_transfer::Direction,
};
use tokio::{sync::mpsc, time::timeout};
use tokio_stream::wrappers::ReceiverStream;
use tonic::Streaming;

use crate::{
    backups,
    files::{FileError, Files, Meta, Replace, Staged},
    identity::Identity,
    node::Node,
};

pub const AT_ONCE: usize = 32;
const DATA_BYTES: usize = 256 * 1024;
const SILENCE: Duration = Duration::from_secs(60);

struct Wire {
    out: mpsc::Sender<Chunk>,
    inbound: Streaming<Chunk>,
}

impl Wire {
    async fn send(&self, chunk: chunk::Chunk) -> anyhow::Result<()> {
        self.out
            .send_timeout(Chunk { chunk: Some(chunk) }, SILENCE)
            .await
            .map_err(|_| anyhow::anyhow!("the panel stopped taking the file"))
    }

    async fn end(&self, done: Result<Option<FileVersion>, FileError>) -> anyhow::Result<()> {
        let end = match done {
            Ok(file) => TransferEnd {
                outcome: FileOutcome::Ok.into(),
                file,
                ..Default::default()
            },
            Err(error) => TransferEnd {
                outcome: error.outcome().into(),
                detail: error.to_string(),
                file: None,
            },
        };
        self.send(chunk::Chunk::End(end)).await
    }

    /// Ends this side and waits for the panel to end its own, so that nothing sent is
    /// thrown away with the connection.
    async fn close(self) {
        let Self { out, mut inbound } = self;
        drop(out);
        let drained = async { while matches!(inbound.message().await, Ok(Some(_))) {} };
        // The panel's silence now loses nothing.
        let _ = timeout(SILENCE, drained).await;
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, FileError> + Send + 'static,
) -> Result<T, FileError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(FileError::Io(std::io::Error::other(error))))
}

fn version(meta: &Meta) -> FileVersion {
    FileVersion {
        version: meta.version(),
        size_bytes: meta.size,
    }
}

/// `files` are the server's, as of when the panel asked.
pub async fn run(
    node: Arc<Node>,
    identity: Arc<Identity>,
    panel: String,
    open: OpenTransfer,
    files: Option<Files>,
) {
    // The panel never asks for more, so one that does is left to time out.
    let Ok(_permit) = node.transfers.try_acquire() else {
        // Not louder: a client decides how often this happens.
        tracing::debug!("too many transfers are open");
        return;
    };
    if let Err(error) = carry(&node, &identity, &panel, open, files).await {
        tracing::info!(error = %format!("{error:#}"), "a transfer broke off");
    }
}

async fn carry(
    node: &Node,
    identity: &Identity,
    panel: &str,
    open: OpenTransfer,
    files: Option<Files>,
) -> anyhow::Result<()> {
    let channel = timeout(SILENCE, identity.connect(panel))
        .await
        .context("the panel did not answer")??;
    let (out, requests) = mpsc::channel(1);
    let start = TransferStart {
        transfer_id: open.id.clone(),
    };
    out.send(Chunk {
        chunk: Some(chunk::Chunk::Start(start)),
    })
    .await?;
    let mut client = NodeGatewayClient::new(channel);
    let inbound = timeout(SILENCE, client.transfer(ReceiverStream::new(requests)))
        .await
        .context("the panel did not answer")??
        .into_inner();
    let wire = Wire { out, inbound };
    let direction = open.direction.context("the panel named no direction")?;
    if let Direction::DownloadBackup(backup) = &direction {
        let data = node.engine.settings.data_dir.clone();
        let (server, backup) = (open.server_id, backup.backup_id.clone());
        return download(wire, move || backups::open(&data, &server, &backup)).await;
    }
    if let Direction::UploadBackup(backup) = &direction {
        let data = node.engine.settings.data_dir.clone();
        let (server, backup) = (open.server_id, backup.clone());
        return receive(wire, move || {
            backups::Incoming::new(&data, &server, &backup)
        })
        .await;
    }
    match (files, direction) {
        // The last two were seen to above.
        (None, _) | (_, Direction::DownloadBackup(_) | Direction::UploadBackup(_)) => {
            let end = TransferEnd {
                outcome: FileOutcome::UnknownServer.into(),
                detail: "This node does not hold that server".into(),
                file: None,
            };
            wire.send(chunk::Chunk::End(end)).await?;
            wire.close().await;
            Ok(())
        }
        (Some(files), Direction::Download(_)) => {
            download(wire, move || files.open_read(&open.path)).await
        }
        (Some(files), Direction::Upload(how)) => upload(wire, files, open.path, how).await,
    }
}

async fn download(
    wire: Wire,
    open: impl FnOnce() -> Result<File, FileError> + Send + 'static,
) -> anyhow::Result<()> {
    let opened = blocking(move || {
        let file = open()?;
        let meta = Meta::from(&file.metadata()?);
        Ok((file, meta))
    })
    .await;
    let (mut file, meta) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            wire.end(Err(error)).await?;
            wire.close().await;
            return Ok(());
        }
    };
    wire.send(chunk::Chunk::File(version(&meta))).await?;
    // As many bytes as it said, even while the file grows.
    let mut left = meta.size;
    let mut ended = Ok(None);
    while left > 0 {
        let most = usize::try_from(left).map_or(DATA_BYTES, |left| left.min(DATA_BYTES));
        let read = blocking(move || {
            let mut data = vec![0; most];
            let read = file.read(&mut data)?;
            data.truncate(read);
            Ok((file, data))
        })
        .await;
        match read {
            Ok((read_from, data)) if !data.is_empty() => {
                file = read_from;
                left -= data.len() as u64;
                wire.send(chunk::Chunk::Data(data)).await?;
            }
            Ok(_) => {
                ended = Err(FileError::Changed);
                break;
            }
            Err(error) => {
                ended = Err(error);
                break;
            }
        }
    }
    wire.end(ended).await?;
    wire.close().await;
    Ok(())
}

/// Takes a backup from another node. Dropping what has arrived throws it away.
async fn receive(
    mut wire: Wire,
    begin: impl FnOnce() -> Result<Option<backups::Incoming>, FileError> + Send + 'static,
) -> anyhow::Result<()> {
    let mut incoming = match blocking(begin).await {
        Ok(Some(incoming)) => incoming,
        done => {
            wire.end(done.map(|_| None)).await?;
            wire.close().await;
            return Ok(());
        }
    };
    loop {
        let message = timeout(SILENCE, wire.inbound.message())
            .await
            .context("the panel was silent")??;
        match message.and_then(|chunk| chunk.chunk) {
            Some(chunk::Chunk::Data(data)) => {
                incoming = match blocking(move || incoming.write(&data)).await {
                    Ok(incoming) => incoming,
                    Err(error) => {
                        wire.end(Err(error)).await?;
                        wire.close().await;
                        return Ok(());
                    }
                };
            }
            Some(chunk::Chunk::End(end)) if end.outcome() == FileOutcome::Ok => break,
            _ => bail!("the upload was cut short"),
        }
    }
    let kept = blocking(move || incoming.keep()).await;
    wire.end(kept.map(|()| None)).await?;
    wire.close().await;
    Ok(())
}

/// Refuses at once what cannot work, before the browser has sent it.
fn begin(files: &Files, path: &str, how: &Upload) -> Result<Staged, FileError> {
    if path.is_empty() {
        return Err(FileError::WrongKind);
    }
    let there = match files.metadata(path) {
        Ok(meta) => Some(meta),
        Err(FileError::NotFound) => None,
        Err(error) => return Err(error),
    };
    if how.create_only && files.symlink_metadata(path).is_ok() {
        return Err(FileError::Exists);
    }
    if let Some(wanted) = &how.expected_version
        && there.is_none_or(|meta| meta.version() != *wanted)
    {
        return Err(FileError::Changed);
    }
    if there.is_some_and(|meta| meta.kind != crate::files::Kind::File) {
        return Err(FileError::WrongKind);
    }
    files.check_room(how.size_bytes.unwrap_or(0))?;
    files.stage()
}

async fn upload(mut wire: Wire, files: Files, path: String, how: Upload) -> anyhow::Result<()> {
    let begun = {
        let (files, path, how) = (files.clone(), path.clone(), how.clone());
        blocking(move || begin(&files, &path, &how)).await
    };
    let mut staged = match begun {
        Ok(staged) => staged,
        Err(error) => {
            wire.end(Err(error)).await?;
            wire.close().await;
            return Ok(());
        }
    };
    loop {
        // Dropping what is staged throws it away, on every way out of here but `commit`.
        let message = timeout(SILENCE, wire.inbound.message())
            .await
            .context("the panel was silent")??;
        match message.and_then(|chunk| chunk.chunk) {
            Some(chunk::Chunk::Data(data)) => {
                let written = if files.is_busy() {
                    Err(FileError::Busy)
                } else {
                    blocking(move || {
                        staged.write_all(&data)?;
                        Ok(staged)
                    })
                    .await
                };
                staged = match written {
                    Ok(staged) => staged,
                    Err(error) => {
                        wire.end(Err(error)).await?;
                        wire.close().await;
                        return Ok(());
                    }
                };
            }
            Some(chunk::Chunk::End(end)) if end.outcome() == FileOutcome::Ok => break,
            _ => bail!("the upload was cut short"),
        }
    }
    let placed = blocking(move || {
        let replace = match &how.expected_version {
            _ if how.create_only => Replace::Never,
            Some(version) => Replace::Version(version),
            None => Replace::Any,
        };
        staged
            .commit(&path, replace)
            .map(|meta| Some(version(&meta)))
    })
    .await;
    wire.end(placed).await?;
    wire.close().await;
    Ok(())
}
