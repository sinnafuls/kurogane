//! The file steps of a change's plan. Downloads pass through the panel on their way to the
//! node, and a file whose hash differs is never put in place.

use std::{io, time::Duration};

use futures_util::StreamExt;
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

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Download {
    /// An `https` address.
    pub url: String,
    /// Where it goes. Folders on the way are made, and a file that is there is replaced.
    pub path: String,
    /// What the source publishes, in hex. Each is checked.
    pub hashes: Vec<Hash>,
    /// The hosts it may come from, redirects included. `*.example.com` is any subdomain.
    pub hosts: Vec<String>,
    pub max_bytes: u64,
    /// The source whose key goes with the request to the first of `hosts`, and to no other. A
    /// plan is stored, so it names the source and never holds the key.
    #[serde(default)]
    pub key_from: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", content = "hex", rename_all = "snake_case")]
pub enum Hash {
    Sha1(String),
    Sha256(String),
    Sha512(String),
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
            FileStep::Download(wanted) => download(state, change, wanted).await?,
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

async fn remove(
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
        .https_only(true)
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
async fn download_key(state: &AppState, source: &str) -> Option<HeaderValue> {
    let of_a_test = super::held(&state.changes.keys).get(source).cloned();
    if of_a_test.is_some() {
        return of_a_test;
    }
    content::download_key(state, Source::parse(source)?).await
}

/// The answer that has the file, after any redirects, each to an allowed host.
async fn fetch(state: &AppState, wanted: &Download) -> Result<Response, Halt> {
    let client = client(state)?;
    let refused = || failed(format!("{} may not be downloaded from there.", wanted.path));
    let mut url = Url::parse(&wanted.url).map_err(|_| refused())?;
    for _ in 0..=MAX_REDIRECTS {
        if !allowed(&url, &wanted.hosts) {
            return Err(refused());
        }
        let mut request = client.get(url.clone());
        if let Some(source) = &wanted.key_from
            && url.host_str() == wanted.hosts.first().map(String::as_str)
            && let Some(mut key) = download_key(state, source).await
        {
            key.set_sensitive(true);
            request = request.header("x-api-key", key);
        }
        let answer = timeout(SILENCE, request.send())
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| failed(format!("{} could not be downloaded.", wanted.path)))?;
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

async fn download(state: &AppState, change: &ChangeRow, wanted: &Download) -> Result<(), Halt> {
    let (server_id, id) = (change.server_id, change.shown.id);
    if wanted.hashes.is_empty() {
        return Err(failed(format!(
            "{} has no published hash, so it cannot be checked.",
            wanted.path
        )));
    }
    let answer = fetch(state, wanted).await?;
    let size_bytes = answer.content_length();
    let too_large = || failed(format!("{} is larger than it may be.", wanted.path));
    if size_bytes.is_some_and(|size| size > wanted.max_bytes) {
        return Err(too_large());
    }

    let node_id = row_of(state, server_id).await?.node_id;
    let lost = || failed("The connection to the node was lost.");
    let expected = state.transfers.expect(node_id).map_err(|error| {
        tracing::error!(%error, "no random numbers for a transfer");
        failed("The panel could not begin a transfer.")
    })?;
    let open = OpenTransfer {
        id: expected.id.to_string(),
        server_id: server_id.to_string(),
        path: wanted.path.clone(),
        direction: Some(Direction::Upload(v1::Upload {
            create_only: false,
            expected_version: None,
            size_bytes,
        })),
    };
    state.hub.transfer_of_change(id, open).map_err(|_| lost())?;
    let mut wire = expected.arrive().await.ok_or_else(lost)?;

    let fed = feed(state, change, wanted, answer, &mut wire).await;
    let end = match &fed {
        Ok(Some(_)) => None,
        // Anything but success makes the node throw the file away.
        Ok(None) => Some(FileOutcome::Ok),
        Err(_) => Some(FileOutcome::Failed),
    };
    if let Some(outcome) = end {
        let end = TransferEnd {
            outcome: outcome.into(),
            ..Default::default()
        };
        let _ = give(&wire, chunk::Chunk::End(end)).await;
    }
    // What the node says ends it, whether it refused early or has put the file in place.
    let said = match fed? {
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
        Ok(())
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

/// Sends the file on while hashing it. Something when the node ended the transfer early.
async fn feed(
    state: &AppState,
    change: &ChangeRow,
    wanted: &Download,
    answer: Response,
    wire: &mut Wire,
) -> Result<Option<TransferEnd>, Halt> {
    let lost = || failed("The connection to the node was lost.");
    let broke_off = || failed(format!("The download of {} broke off.", wanted.path));
    let mut body = answer.bytes_stream();
    let mut hashing = Hashing::default();
    let mut received = 0u64;
    let mut looked = Instant::now();
    loop {
        let data = tokio::select! {
            data = timeout(SILENCE, body.next()) => data.map_err(|_| broke_off())?,
            said = wire.inbound.message() => {
                return match said {
                    Ok(Some(Chunk { chunk: Some(chunk::Chunk::End(end)) })) => Ok(Some(end)),
                    _ => Err(lost()),
                };
            }
        };
        let Some(data) = data else {
            break;
        };
        let mut data = data.map_err(|_| broke_off())?;
        received = received.saturating_add(data.len() as u64);
        if received > wanted.max_bytes {
            return Err(failed(format!("{} is larger than it may be.", wanted.path)));
        }
        hashing.update(&data);
        while !data.is_empty() {
            let piece = data.split_to(data.len().min(MAX_DATA_BYTES));
            give(wire, chunk::Chunk::Data(piece.into()))
                .await
                .map_err(|_| lost())?;
        }
        if looked.elapsed() >= LOOK_EVERY {
            live(state, change.server_id, change.shown.id).await?;
            looked = Instant::now();
        }
    }
    if !hashing.matches(&wanted.hashes) {
        return Err(failed(format!(
            "{} is not the file its source describes: the hash differs.",
            wanted.path
        )));
    }
    Ok(None)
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
