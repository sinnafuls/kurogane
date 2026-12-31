//! The file steps of a change's plan. Downloads pass through the panel on their way to the
//! node, and a file whose hash differs is never put in place.

use std::{
    io::{self, Read as _, Write as _},
    path::Path,
    time::Duration,
};

use futures_util::{Stream, StreamExt};
use kurogane_core::{account::ActivityArea, api::JobKind, content::Source};
use kurogane_db::{
    audit::{Actor, Note},
    changes::ChangeRow,
    servers,
};
use kurogane_proto::v1::{
    self, Chunk, FileOutcome, OpenTransfer, TransferEnd, chunk, file_request::Operation,
    open_transfer::Direction,
};
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{self, HeaderValue},
    redirect::Policy,
};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use tokio::time::{Instant, timeout};
use uuid::Uuid;

use super::{Halt, change_owner, failed, job, live, row_of};
pub use crate::content::{Download, Hash};
use crate::{
    AppState, content,
    gateway::transfers::{MAX_DATA_BYTES, Wire},
    software::USER_AGENT,
};

/// A source or a node that says nothing for this long is given up.
const SILENCE: Duration = Duration::from_secs(60);
/// How often a download looks whether its change is still open.
const LOOK_EVERY: Duration = Duration::from_secs(2);
const MAX_REDIRECTS: usize = 10;
/// The most paths one request to a node names.
const MAX_REMOVED: usize = 1000;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum FileStep {
    /// Removes files and folders. One that is not there is no error.
    Remove {
        paths: Vec<String>,
    },
    /// The same, into the trash.
    Trash {
        paths: Vec<String>,
    },
    Download(Download),
    /// A file that preparing made, from the change's own directory in the panel.
    Upload {
        name: String,
        path: String,
    },
    /// Unpacks what is under `folder` of an archive, all of it when empty, over what is there.
    Unpack {
        archive: String,
        folder: String,
        destination: String,
        format: ArchiveFormat,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
}

pub(super) async fn run(
    state: &AppState,
    change: &ChangeRow,
    steps: &[FileStep],
) -> Result<(), Halt> {
    let (server_id, id) = (change.server_id, change.shown.id);
    for step in steps {
        live(state, server_id, id).await?;
        match step {
            FileStep::Remove { paths } => remove(state, change, paths, false).await?,
            FileStep::Trash { paths } => remove(state, change, paths, true).await?,
            FileStep::Download(wanted) => {
                download(state, server_id, Some(id), wanted).await?;
            }
            FileStep::Upload { name, path } => {
                let from = super::spool(state, id).join(name);
                send_file(state, server_id, Some(id), path, &from).await?;
            }
            FileStep::Unpack {
                archive,
                folder,
                destination,
                format,
            } => {
                let format = match format {
                    ArchiveFormat::Zip => v1::ArchiveFormat::Zip,
                    ArchiveFormat::Tar => v1::ArchiveFormat::Tar,
                    ArchiveFormat::TarGz => v1::ArchiveFormat::TarGz,
                };
                let extract = Operation::Extract(v1::ExtractArchive {
                    path: archive.clone(),
                    destination: destination.clone(),
                    format: format.into(),
                    folder: folder.clone(),
                });
                unpack(state, change, extract).await?;
            }
        }
    }
    Ok(())
}

/// What a node says of a request it could not do.
fn done(outcome: i32, detail: &str) -> Result<(), Halt> {
    match FileOutcome::try_from(outcome) {
        Ok(FileOutcome::Ok) => Ok(()),
        Ok(FileOutcome::DiskFull) => Err(failed("The server's disk is full.")),
        _ => Err(failed(format!(
            "The node could not change the files: {detail}"
        ))),
    }
}

pub(super) async fn remove(
    state: &AppState,
    change: &ChangeRow,
    paths: &[String],
    trash: bool,
) -> Result<(), Halt> {
    for paths in paths.chunks(MAX_REMOVED) {
        let operation = Operation::Remove(v1::RemoveFiles {
            paths: paths.to_vec(),
            trash,
        });
        let answer = state
            .hub
            .file_of_change(change.server_id, change.shown.id, Uuid::now_v7(), operation)
            .await
            .map_err(|error| failed(error.to_string()))?;
        done(answer.outcome, &answer.detail)?;
    }
    Ok(())
}

/// Unpacking takes a while, so it is a job of its own.
async fn unpack(state: &AppState, change: &ChangeRow, extract: Operation) -> Result<(), Halt> {
    let (server_id, id) = (change.server_id, change.shown.id);
    let row = row_of(state, server_id).await?;
    let area = Some(ActivityArea::Files);
    let note = Note::server(
        &Actor::system(),
        "files.extract",
        area,
        server_id,
        &row.name,
    )
    .with("change", change.shown.title.clone());
    let by = change_owner(state, &row, change).await?;
    let job_id = Uuid::now_v7();
    state
        .hub
        .begin_job(server_id, job_id)
        .ok_or_else(|| failed("The node is not connected."))?;
    let started = async {
        servers::open_archive(
            &state.db,
            job_id,
            JobKind::Extract,
            server_id,
            by,
            &note,
            Some(id),
        )
        .await?
        .ok_or_else(|| failed("Other work on the server is under way."))?;
        let sent = state
            .hub
            .file_of_change(server_id, id, job_id, extract)
            .await
            .map_err(|error| failed(error.to_string()))
            .and_then(|answer| done(answer.outcome, &answer.detail));
        if let Err(Halt::Failed(why)) = &sent {
            servers::finish_archive(&state.db, job_id, server_id, Some(why)).await?;
        }
        sent
    }
    .await;
    if started.is_err() {
        state.hub.job_over(server_id, job_id);
    }
    started?;
    job(state, server_id, id, job_id).await
}

fn allowed(url: &Url, hosts: &[String]) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && hosts.iter().any(|allowed| match allowed.strip_prefix('*') {
            Some(suffix) if suffix.starts_with('.') => host.ends_with(suffix),
            _ => host == allowed,
        })
}

fn client(state: &AppState) -> Result<Client, Halt> {
    // An error says that there is one already.
    let _ = crate::gateway::authority::provider().install_default();
    let mut client = Client::builder()
        // Followed here, so that each is held to the list of hosts.
        .redirect(Policy::none())
        .https_only(!state.sources.is_local())
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10));
    for der in super::held(&state.changes.roots).iter() {
        let root = reqwest::Certificate::from_der(der).map_err(|_| failed("A bad certificate."))?;
        client = client.tls_certs_merge([root]);
    }
    client
        .build()
        .map_err(|_| failed("The panel could not begin a download."))
}

/// The key that a source wants with its downloads.
async fn download_key(state: &AppState, source: Source) -> Option<HeaderValue> {
    let of_a_test = super::held(&state.changes.keys)
        .get(source.as_str())
        .cloned();
    if of_a_test.is_some() {
        return of_a_test;
    }
    content::download_key(state, source).await
}

/// The answer that has the file, after any redirects, each to an allowed host.
async fn fetch(state: &AppState, wanted: &Download) -> Result<Response, Halt> {
    let client = client(state)?;
    let refused = || failed(format!("{} may not be downloaded from there.", wanted.path));
    let mut url = Url::parse(&wanted.url).map_err(|_| refused())?;
    for _ in 0..=MAX_REDIRECTS {
        // In tests the sources' file hosts are answered on localhost.
        let at = match state.sources.stand_in(&url, &wanted.hosts) {
            Some(at) => at,
            None if allowed(&url, &wanted.hosts) => url.clone(),
            None => return Err(refused()),
        };
        let mut request = client.get(at);
        if let Some(source) = wanted.key_from
            && url.host_str() == wanted.hosts.first().map(String::as_str)
            && let Some(mut key) = download_key(state, source).await
        {
            key.set_sensitive(true);
            request = request.header("x-api-key", key);
        }
        let of_umod = content::Sources::counts_for_umod(&url);
        let busy = || failed("uMod has had too many requests. Try again shortly.");
        if of_umod {
            state.sources.umod_turn().await.map_err(|_| busy())?;
        }
        let answer = timeout(SILENCE, request.send())
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| failed(format!("{} could not be downloaded.", wanted.path)))?;
        let waits = matches!(
            answer.status(),
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
        );
        if of_umod && waits && answer.headers().contains_key(header::RETRY_AFTER) {
            state.sources.umod_hush(answer.headers());
            return Err(busy());
        }
        if answer.status().is_redirection() {
            url = answer
                .headers()
                .get(header::LOCATION)
                .and_then(|to| url.join(to.to_str().ok()?).ok())
                .ok_or_else(refused)?;
            continue;
        }
        if answer.status() != StatusCode::OK {
            return Err(failed(format!(
                "{} could not be downloaded: the source answered {}.",
                wanted.path,
                answer.status().as_u16()
            )));
        }
        return Ok(answer);
    }
    Err(refused())
}

#[derive(Default)]
struct Hashing {
    sha1: Sha1,
    sha256: Sha256,
    sha512: Sha512,
}

impl Hashing {
    fn update(&mut self, data: &[u8]) {
        self.sha1.update(data);
        self.sha256.update(data);
        self.sha512.update(data);
    }

    fn matches(self, wanted: &[Hash]) -> bool {
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let sha1 = hex(&self.sha1.finalize());
        let sha256 = hex(&self.sha256.finalize());
        let sha512 = hex(&self.sha512.finalize());
        wanted.iter().all(|hash| match hash {
            Hash::Sha1(want) => want.eq_ignore_ascii_case(&sha1),
            Hash::Sha256(want) => want.eq_ignore_ascii_case(&sha256),
            Hash::Sha512(want) => want.eq_ignore_ascii_case(&sha512),
        })
    }
}

fn no_hash(wanted: &Download) -> Halt {
    failed(format!(
        "{} has no published hash, so it cannot be checked.",
        wanted.path
    ))
}

fn differs(path: &str) -> Halt {
    failed(format!(
        "{path} is not the file its source describes: the hash differs. It may have just changed; \
         try again."
    ))
}

/// Streams a file from its source to the node. A change names itself; without one the server
/// must not be held by any. Gives the bytes sent.
pub(crate) async fn download(
    state: &AppState,
    server_id: Uuid,
    change: Option<Uuid>,
    wanted: &Download,
) -> Result<u64, Halt> {
    if wanted.hashes.is_empty() {
        return Err(no_hash(wanted));
    }
    let answer = fetch(state, wanted).await?;
    let size_bytes = answer.content_length();
    if size_bytes.is_some_and(|size| size > wanted.max_bytes) {
        return Err(failed(format!("{} is larger than it may be.", wanted.path)));
    }
    let body = Body {
        path: &wanted.path,
        size_bytes,
        max_bytes: wanted.max_bytes,
        hashes: &wanted.hashes,
    };
    let sent = send(state, server_id, change, body, answer.bytes_stream()).await;
    // uMod publishes one release only, and it may have changed since its hash was read.
    if sent.is_err() {
        state.sources.umod_forget(&wanted.url);
    }
    sent
}

/// Downloads a file onto the panel's disk, where it is only left if its hash is the right one.
pub(crate) async fn fetch_to(state: &AppState, wanted: &Download, to: &Path) -> Result<(), Halt> {
    if wanted.hashes.is_empty() {
        return Err(no_hash(wanted));
    }
    let disk = |_| failed("The panel could not write to its disk.");
    let broke_off = || failed(format!("The download of {} broke off.", wanted.path));
    let part = to.with_extension("part");
    let mut file = std::fs::File::create(&part).map_err(disk)?;
    let mut body = fetch(state, wanted).await?.bytes_stream();
    let mut hashing = Hashing::default();
    let mut received = 0u64;
    while let Some(data) = timeout(SILENCE, body.next())
        .await
        .map_err(|_| broke_off())?
    {
        let data = data.map_err(|_| broke_off())?;
        received = received.saturating_add(data.len() as u64);
        if received > wanted.max_bytes {
            return Err(failed(format!("{} is larger than it may be.", wanted.path)));
        }
        hashing.update(&data);
        file.write_all(&data).map_err(disk)?;
    }
    if !hashing.matches(&wanted.hashes) {
        return Err(differs(&wanted.path));
    }
    std::fs::rename(&part, to).map_err(disk)
}

/// Sends a file from the panel's disk to the node.
pub(crate) async fn send_file(
    state: &AppState,
    server_id: Uuid,
    change: Option<Uuid>,
    path: &str,
    from: &Path,
) -> Result<u64, Halt> {
    let lost = |_| failed("The panel could not read from its disk.");
    let file = std::fs::File::open(from).map_err(lost)?;
    let size = file.metadata().map_err(lost)?.len();
    let pieces = futures_util::stream::unfold(Some(file), |file| async {
        let mut file = file?;
        let read = tokio::task::spawn_blocking(move || {
            let mut piece = vec![0; MAX_DATA_BYTES];
            let length = file.read(&mut piece)?;
            piece.truncate(length);
            io::Result::Ok((file, piece))
        })
        .await;
        match read {
            Ok(Ok((_, piece))) if piece.is_empty() => None,
            Ok(Ok((file, piece))) => Some((Ok(piece), Some(file))),
            _ => Some((Err(io::Error::from(io::ErrorKind::Other)), None)),
        }
    });
    let body = Body {
        path,
        size_bytes: Some(size),
        max_bytes: size,
        hashes: &[],
    };
    send(state, server_id, change, body, std::pin::pin!(pieces)).await
}

/// Copies a file of the server's onto the panel's disk.
pub(crate) async fn receive(
    state: &AppState,
    server_id: Uuid,
    path: &str,
    to: &Path,
    max_bytes: u64,
) -> Result<(), Halt> {
    let disk = |_| failed("The panel could not write to its disk.");
    let lost = || failed("The connection to the node was lost.");
    let node_id = row_of(state, server_id).await?.node_id;
    let expected = state.transfers.expect(node_id).map_err(|error| {
        tracing::error!(%error, "no random numbers for a transfer");
        failed("The panel could not begin a transfer.")
    })?;
    let open = OpenTransfer {
        id: expected.id.to_string(),
        server_id: server_id.to_string(),
        path: path.to_owned(),
        direction: Some(Direction::Download(v1::Download {})),
    };
    state
        .hub
        .open_transfer(open)
        .map_err(|error| failed(error.to_string()))?;
    let mut wire = expected.arrive().await.ok_or_else(lost)?;
    let mut file = std::fs::File::create(to).map_err(disk)?;
    let mut size = None;
    let mut received = 0u64;
    loop {
        let piece = match timeout(SILENCE, wire.inbound.message()).await {
            Ok(Ok(Some(Chunk { chunk: Some(piece) }))) => piece,
            _ => return Err(lost()),
        };
        match piece {
            chunk::Chunk::File(version) => {
                if version.size_bytes > max_bytes {
                    return Err(failed(format!("{path} is too large.")));
                }
                size = Some(version.size_bytes);
                if version.size_bytes == 0 {
                    return Ok(());
                }
            }
            chunk::Chunk::Data(data) => {
                received = received.saturating_add(data.len() as u64);
                let whole = size.ok_or_else(lost)?;
                if received > whole {
                    return Err(lost());
                }
                file.write_all(&data).map_err(disk)?;
                if received == whole {
                    return Ok(());
                }
            }
            chunk::Chunk::End(end) => {
                done(end.outcome, &end.detail)?;
                return Err(lost());
            }
            chunk::Chunk::Start(_) => return Err(lost()),
        }
    }
}

/// What is being sent to the node.
struct Body<'a> {
    path: &'a str,
    size_bytes: Option<u64>,
    max_bytes: u64,
    /// Empty for the panel's own files.
    hashes: &'a [Hash],
}

async fn send<B: AsRef<[u8]>, E>(
    state: &AppState,
    server_id: Uuid,
    change: Option<Uuid>,
    body: Body<'_>,
    pieces: impl Stream<Item = Result<B, E>> + Unpin,
) -> Result<u64, Halt> {
    let node_id = row_of(state, server_id).await?.node_id;
    let lost = || failed("The connection to the node was lost.");
    let expected = state.transfers.expect(node_id).map_err(|error| {
        tracing::error!(%error, "no random numbers for a transfer");
        failed("The panel could not begin a transfer.")
    })?;
    let open = OpenTransfer {
        id: expected.id.to_string(),
        server_id: server_id.to_string(),
        path: body.path.to_owned(),
        direction: Some(Direction::Upload(v1::Upload {
            create_only: false,
            expected_version: None,
            size_bytes: body.size_bytes,
        })),
    };
    match change {
        Some(id) => state.hub.transfer_of_change(id, open),
        None => state.hub.open_transfer(open),
    }
    .map_err(|error| failed(error.to_string()))?;
    let mut wire = expected.arrive().await.ok_or_else(lost)?;

    let fed = feed(state, server_id, change, &body, pieces, &mut wire).await;
    let (end, sent) = match &fed {
        Ok((Some(_), sent)) => (None, *sent),
        // Anything but success makes the node throw the file away.
        Ok((None, sent)) => (Some(FileOutcome::Ok), *sent),
        Err(_) => (Some(FileOutcome::Failed), 0),
    };
    if let Some(outcome) = end {
        let end = TransferEnd {
            outcome: outcome.into(),
            ..Default::default()
        };
        let _ = give(&wire, chunk::Chunk::End(end)).await;
    }
    // What the node says ends it, whether it refused early or has put the file in place.
    let said = match fed?.0 {
        Some(said) => said,
        None => match timeout(SILENCE, wire.inbound.message()).await {
            Ok(Ok(Some(Chunk {
                chunk: Some(chunk::Chunk::End(end)),
            }))) => end,
            _ => return Err(lost()),
        },
    };
    done(said.outcome, &said.detail)?;
    if end == Some(FileOutcome::Ok) {
        Ok(sent)
    } else {
        Err(failed("The node ended a transfer too soon."))
    }
}

async fn give(wire: &Wire, piece: chunk::Chunk) -> io::Result<()> {
    let piece = Ok(Chunk { chunk: Some(piece) });
    match timeout(SILENCE, wire.out.send(piece)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(io::ErrorKind::BrokenPipe.into()),
    }
}

/// Sends the pieces on while hashing them. Something when the node ended the transfer early.
async fn feed<B: AsRef<[u8]>, E>(
    state: &AppState,
    server_id: Uuid,
    change: Option<Uuid>,
    body: &Body<'_>,
    mut pieces: impl Stream<Item = Result<B, E>> + Unpin,
    wire: &mut Wire,
) -> Result<(Option<TransferEnd>, u64), Halt> {
    let lost = || failed("The connection to the node was lost.");
    let broke_off = || failed(format!("The download of {} broke off.", body.path));
    let mut hashing = Hashing::default();
    let mut received = 0u64;
    let mut looked = Instant::now();
    loop {
        let data = tokio::select! {
            data = timeout(SILENCE, pieces.next()) => data.map_err(|_| broke_off())?,
            said = wire.inbound.message() => {
                return match said {
                    Ok(Some(Chunk { chunk: Some(chunk::Chunk::End(end)) })) => {
                        Ok((Some(end), received))
                    }
                    _ => Err(lost()),
                };
            }
        };
        let Some(data) = data else {
            break;
        };
        let data = data.map_err(|_| broke_off())?;
        let data = data.as_ref();
        received = received.saturating_add(data.len() as u64);
        if received > body.max_bytes {
            return Err(failed(format!("{} is larger than it may be.", body.path)));
        }
        hashing.update(data);
        for piece in data.chunks(MAX_DATA_BYTES) {
            give(wire, chunk::Chunk::Data(piece.to_vec()))
                .await
                .map_err(|_| lost())?;
        }
        if looked.elapsed() >= LOOK_EVERY {
            if let Some(id) = change {
                live(state, server_id, id).await?;
            }
            looked = Instant::now();
        }
    }
    if !hashing.matches(body.hashes) {
        return Err(differs(body.path));
    }
    Ok((None, received))
}

#[cfg(test)]
mod tests {
    use reqwest::Url;

    use super::allowed;

    #[test]
    fn a_download_is_held_to_https_and_its_hosts() {
        let hosts = ["cdn.example.com".to_owned(), "*.files.net".to_owned()];
        let ok = |url: &str| allowed(&Url::parse(url).expect("a URL"), &hosts);
        assert!(ok("https://cdn.example.com/a.jar"));
        assert!(ok("https://a.b.files.net/a.jar"));
        assert!(!ok("http://cdn.example.com/a.jar"));
        assert!(!ok("https://files.net/a.jar"));
        assert!(!ok("https://evilfiles.net/a.jar"));
        assert!(!ok("https://cdn.example.com.evil.org/a.jar"));
        assert!(!ok("https://user@cdn.example.com/a.jar"));
    }
}
