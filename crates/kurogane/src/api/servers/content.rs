//! Moving a file's content: streamed between the browser and the node's `Transfer` call, so
//! that the panel never holds a whole file.

use std::{
    fmt::Write as _,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use aws_sdk_s3::primitives::ByteStream;
use axum::{
    body::{Body, BodyDataStream, Bytes, HttpBody},
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use kurogane_core::{ErrorCode, Permission, account::ActivityArea};
use kurogane_db::{
    audit::{self, Actor, Note},
    backups::{self, BackupRow},
    nodes,
    servers::ServerRow,
};
use kurogane_proto::v1::{
    self, Chunk, FileOutcome, FileVersion, OpenTransfer, TransferEnd, chunk,
    open_transfer::Direction,
};
use tokio::{
    sync::mpsc,
    time::{Instant, MissedTickBehavior, interval_at, timeout, timeout_at},
};
use uuid::Uuid;

use super::{
    Id, conflict,
    files::{PathQuery, any_path, named_path, outcome, query_path, writable},
    load_for, node_offline, still_may,
};
use crate::{
    AppState, Problem,
    auth::{Credential, CurrentUser},
    backups::storage::{Fault, Storage},
    gateway::transfers::{MAX_DATA_BYTES, Slot, Wire},
    web,
};

/// A node that sends or takes nothing for this long is gone.
const NODE_SILENCE: Duration = Duration::from_secs(60);
/// An upload of which nothing arrives for this long is given up.
const CLIENT_SILENCE: Duration = Duration::from_secs(30);
/// A browser that takes nothing of a download for this long loses it, so that it cannot
/// hold one of the node's transfers for ever.
const CLIENT_STALL: Duration = Duration::from_secs(10 * 60);
/// With the time a check may take, access that is lost ends a transfer within 5 seconds.
const CHECK_EVERY: Duration = Duration::from_secs(3);
const CHECK_TIMEOUT: Duration = Duration::from_millis(1500);
/// After a refusal this much more of an upload is read, so that the browser gets the answer
/// and not a reset connection.
const DRAIN_BYTES: usize = 64 * 1024 * 1024;
const DRAIN_TIME: Duration = Duration::from_secs(5);
const MAX_VERSION_BYTES: usize = 128;

/// Who a transfer is for, looked at again while it lasts.
struct Watch {
    state: AppState,
    credential: Credential,
    server_id: Uuid,
    permission: Permission,
    /// The node it comes from or goes to, by its certificate. None for storage.
    node: Option<(Uuid, [u8; 32])>,
}

impl Watch {
    async fn check(&self) -> Result<(), Problem> {
        still_may(
            &self.state,
            self.credential,
            self.server_id,
            self.permission,
        )
        .await?;
        let Some((node_id, certificate)) = self.node else {
            return Ok(());
        };
        let node = nodes::find_by_fingerprint(&self.state.db, &certificate).await?;
        if node == Some(node_id) {
            Ok(())
        } else {
            Err(node_offline())
        }
    }

    /// Returns only when the transfer may not go on.
    async fn lost(&self) -> Problem {
        // From one check to the next, however long a check takes.
        let mut every = interval_at(Instant::now() + CHECK_EVERY, CHECK_EVERY);
        every.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            every.tick().await;
            match timeout(CHECK_TIMEOUT, self.check()).await {
                Ok(Ok(())) => {}
                Ok(Err(problem)) => return problem,
                Err(_) => return Problem::internal(&"could not check access to a transfer"),
            }
        }
    }
}

fn take_slot(state: &AppState, user_id: Uuid, row: &ServerRow) -> Result<Slot, Problem> {
    state.transfers.slot(user_id, row.node_id).ok_or_else(|| {
        let mut problem = Problem::rate_limited(10);
        problem.detail = "Too many files are being moved. Wait for one to finish.".into();
        problem
    })
}

/// Takes one of the transfers that may be open, and has the node open it.
async fn open(
    state: &AppState,
    user_id: Uuid,
    row: &ServerRow,
    path: String,
    direction: Direction,
) -> Result<(Slot, Wire), Problem> {
    let slot = take_slot(state, user_id, row)?;
    let expected = state
        .transfers
        .expect(row.node_id)
        .map_err(|e| Problem::internal(&e))?;
    state
        .hub
        .open_transfer(OpenTransfer {
            id: expected.id.to_string(),
            server_id: row.id.to_string(),
            path,
            direction: Some(direction),
        })
        .map_err(|_| node_offline())?;
    let wire = expected.arrive().await.ok_or_else(node_offline)?;
    Ok((slot, wire))
}

fn lost_node() -> Problem {
    Problem::new(
        ErrorCode::NodeOffline,
        "The connection to the node was lost.",
    )
}

/// The node did not follow the protocol.
fn garbled() -> Problem {
    tracing::warn!("a node sent a transfer out of order");
    Problem::new(ErrorCode::Unavailable, "The node could not do that.")
}

/// The next chunk, unless the node is silent until `deadline` or the stream breaks off.
async fn next(wire: &mut Wire, deadline: Instant) -> Result<chunk::Chunk, Problem> {
    match timeout_at(deadline, wire.inbound.message()).await {
        Ok(Ok(Some(Chunk { chunk: Some(chunk) }))) => Ok(chunk),
        Ok(Ok(Some(Chunk { chunk: None }))) => Err(garbled()),
        Ok(Ok(None) | Err(_)) | Err(_) => Err(lost_node()),
    }
}

/// The version as an entity tag, if it can be one.
pub(super) fn etag(version: &str) -> Result<HeaderValue, Problem> {
    Some(version)
        .filter(|version| is_tag(version))
        .and_then(|version| HeaderValue::from_str(&format!("\"{version}\"")).ok())
        .ok_or_else(garbled)
}

fn is_tag(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_VERSION_BYTES
        && text.bytes().all(|b| b.is_ascii_graphic() && b != b'"')
}

/// `attachment` under the file's name: once in plain ASCII for old clients, and once in
/// full, percent-encoded (RFC 6266 and 8187).
fn disposition(path: &str) -> HeaderValue {
    let name = path.rsplit('/').next().unwrap_or(path);
    // Nothing that breaks a line or turns the text around.
    let name: String = name
        .chars()
        .map(|c| match c {
            '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let plain: String = name
        .chars()
        .map(|c| match c {
            '"' | '\\' | '%' => '_',
            c if c == ' ' || c.is_ascii_graphic() => c,
            _ => '_',
        })
        .collect();
    let mut value = format!("attachment; filename=\"{plain}\"; filename*=UTF-8''");
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            value.push(char::from(byte));
        } else {
            // Writing to a string cannot fail.
            let _ = write!(value, "%{byte:02X}");
        }
    }
    HeaderValue::from_str(&value).unwrap_or(HeaderValue::from_static("attachment"))
}

fn download_headers(
    path: &str,
    version: &FileVersion,
) -> Result<[(HeaderName, HeaderValue); 5], Problem> {
    let mut policy = web::content_security_policy().as_bytes().to_vec();
    policy.extend_from_slice(b"; sandbox");
    let policy = HeaderValue::from_bytes(&policy).map_err(|e| Problem::internal(&e))?;
    Ok([
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        ),
        (
            header::CONTENT_LENGTH,
            HeaderValue::from(version.size_bytes),
        ),
        (header::CONTENT_DISPOSITION, disposition(path)),
        (header::ETAG, etag(&version.version)?),
        (header::CONTENT_SECURITY_POLICY, policy),
    ])
}

/// A file's bytes on their way to the browser.
enum Part {
    Data(Bytes),
    /// The whole file has been sent.
    Done,
}

/// Passes the data on. The last piece waits for the node to say that all went well, so that
/// a download that failed never looks complete.
async fn pass_on(wire: &mut Wire, size: u64, parts: &mpsc::Sender<Part>) -> Result<(), Problem> {
    let mut received = 0u64;
    let mut held = None;
    let mut deadline = Instant::now() + NODE_SILENCE;
    loop {
        match next(wire, deadline).await? {
            chunk::Chunk::Data(data) => {
                if data.is_empty() {
                    continue;
                }
                received = received.saturating_add(data.len() as u64);
                if data.len() > MAX_DATA_BYTES || received > size {
                    return Err(garbled());
                }
                if let Some(data) = held.replace(Bytes::from(data)) {
                    hand(parts, Part::Data(data)).await?;
                }
                deadline = Instant::now() + NODE_SILENCE;
            }
            chunk::Chunk::End(end) => {
                outcome(end.outcome, &end.detail)?;
                if received != size {
                    return Err(garbled());
                }
                if let Some(data) = held {
                    hand(parts, Part::Data(data)).await?;
                }
                return hand(parts, Part::Done).await;
            }
            chunk::Chunk::Start(_) | chunk::Chunk::File(_) => return Err(garbled()),
        }
    }
}

async fn hand(parts: &mpsc::Sender<Part>, part: Part) -> Result<(), Problem> {
    parts
        .send_timeout(part, CLIENT_STALL)
        .await
        .map_err(|_| Problem::new(ErrorCode::RequestTimeout, "The browser stopped reading."))
}

async fn record(
    state: &AppState,
    actor: &Actor,
    action: &'static str,
    row: &ServerRow,
    path: &str,
) -> Result<(), Problem> {
    let area = Some(ActivityArea::Files);
    let note = Note::server(actor, action, area, row.id, &row.name)
        .with("paths", vec![format!("/{path}")])
        .with("count", 1);
    audit::add(&state.db, &note).await?;
    Ok(())
}

/// Download a file.
#[utoipa::path(
    get,
    path = "/servers/{id}/files/content",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server"), ("path" = String, Query, description = "The file")),
    responses(
        (status = 200, description = "The file's bytes, as an attachment", body = Vec<u8>, content_type = "application/octet-stream",
            headers(("ETag" = String, description = "The version of the file"), ("Content-Disposition" = String, description = "The file's name"))),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or file", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "It is not a file", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad path", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many transfers", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn download(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    query: Result<Query<PathQuery>, QueryRejection>,
) -> Result<Response, Problem> {
    let (row, _) = load_for(&state, &current.caller, id, Permission::FilesRead).await?;
    let path = query_path(query)?.unwrap_or_default();
    let path = any_path("path", &path)?;
    if path.is_empty() {
        return Err(conflict("That is a directory."));
    }
    let direction = Direction::Download(v1::Download {});
    let (slot, mut wire) = open(&state, current.caller.id(), &row, path.clone(), direction).await?;
    let version = match next(&mut wire, Instant::now() + NODE_SILENCE).await? {
        chunk::Chunk::File(version) => version,
        chunk::Chunk::End(end) => {
            outcome(end.outcome, &end.detail)?;
            return Err(garbled());
        }
        chunk::Chunk::Start(_) | chunk::Chunk::Data(_) => return Err(garbled()),
    };
    let headers = download_headers(&path, &version)?;
    record(&state, &current.actor, "files.download", &row, &path).await?;
    // Nothing follows the headers of an empty file, so the node has to have finished.
    if version.size_bytes == 0 {
        return match next(&mut wire, Instant::now() + NODE_SILENCE).await? {
            chunk::Chunk::End(end) => {
                outcome(end.outcome, &end.detail)?;
                Ok((headers, Body::empty()).into_response())
            }
            _ => Err(garbled()),
        };
    }
    let watch = Watch {
        state,
        credential: current.credential,
        server_id: row.id,
        permission: Permission::FilesRead,
        node: Some((row.node_id, wire.certificate)),
    };
    let body = body_of(Source::Node(wire), version.size_bytes, slot, watch);
    Ok((headers, body).into_response())
}

/// Where a download's bytes come from.
enum Source {
    Node(Wire),
    Storage(ByteStream),
}

/// Streams a download for as long as the caller may have it.
fn body_of(mut source: Source, size: u64, slot: Slot, watch: Watch) -> Body {
    let (parts, received) = mpsc::channel(2);
    let revoked = Arc::new(AtomicBool::new(false));
    // In its own task, so that it ends on time even while the browser reads nothing.
    tokio::spawn({
        let revoked = revoked.clone();
        async move {
            let _slot = slot;
            let pass = async {
                match &mut source {
                    Source::Node(wire) => pass_on(wire, size, &parts).await,
                    Source::Storage(object) => pass_object(object, size, &parts).await,
                }
            };
            tokio::select! {
                done = pass => {
                    if let Err(problem) = done {
                        tracing::info!(reason = %problem.detail, "a download broke off");
                    }
                }
                _ = watch.lost() => revoked.store(true, Ordering::Release),
                () = parts.closed() => {}
            }
        }
    });
    // Anything but `Done` at the end is an error, which breaks the connection off.
    let body = stream::unfold(Some(received), move |received| {
        let revoked = revoked.clone();
        async move {
            let mut received = received?;
            match received.recv().await {
                Some(Part::Data(data)) if !revoked.load(Ordering::Acquire) => {
                    Some((Ok(data), Some(received)))
                }
                Some(Part::Done) => None,
                _ => Some((Err(io::Error::other("the download broke off")), None)),
            }
        }
    });
    Body::from_stream(body.fuse())
}

/// As [`pass_on`], from storage: the last piece waits until the object has its whole size.
async fn pass_object(
    object: &mut ByteStream,
    size: u64,
    parts: &mpsc::Sender<Part>,
) -> Result<(), Problem> {
    let mut received = 0u64;
    let mut held = None;
    while let Some(data) = timeout(NODE_SILENCE, object.next())
        .await
        .map_err(|_| lost_storage())?
    {
        let data = data.map_err(|_| lost_storage())?;
        received = received.saturating_add(data.len() as u64);
        if received > size {
            return Err(lost_storage());
        }
        if let Some(data) = held.replace(data) {
            hand(parts, Part::Data(data)).await?;
        }
    }
    if received != size {
        return Err(lost_storage());
    }
    if let Some(data) = held {
        hand(parts, Part::Data(data)).await?;
    }
    hand(parts, Part::Done).await
}

fn lost_storage() -> Problem {
    Problem::new(
        ErrorCode::Unavailable,
        "The storage did not give the whole backup.",
    )
}

/// Streams a complete backup, from its node's disk or from storage.
pub(super) async fn download_backup(
    state: AppState,
    current: &CurrentUser,
    row: &ServerRow,
    backup: &BackupRow,
    note: &Note,
) -> Result<Response, Problem> {
    let shown = &backup.shown;
    let whole = || Problem::internal(&"a complete backup has no size");
    let size = u64::try_from(shown.size_bytes.ok_or_else(whole)?).map_err(|_| whole())?;
    let version = FileVersion {
        version: shown.sha256.clone().ok_or_else(whole)?,
        size_bytes: size,
    };
    // A slash would cut the name short.
    let name = format!("{}.tar.gz", shown.name.replace('/', "_"));
    let headers = download_headers(&name, &version)?;
    let user_id = current.caller.id();
    let (slot, source, node) = match (&shown.storage, &backup.object_key) {
        (Some(storage), Some(key)) => {
            let slot = take_slot(&state, user_id, row)?;
            let unavailable = |fault: Fault| Problem::new(ErrorCode::Unavailable, fault.say);
            let storage = backups::storage(&state.db, storage.id)
                .await?
                .ok_or_else(Problem::not_found)?;
            let object = Storage::of(&state, &storage)
                .map_err(unavailable)?
                .object(key)
                .await
                .map_err(unavailable)?;
            if object.size != shown.size_bytes {
                return Err(lost_storage());
            }
            (slot, Source::Storage(object.body), None)
        }
        _ => {
            let direction = Direction::DownloadBackup(v1::DownloadBackup {
                backup_id: shown.id.to_string(),
            });
            let (slot, mut wire) = open(&state, user_id, row, String::new(), direction).await?;
            match next(&mut wire, Instant::now() + NODE_SILENCE).await? {
                chunk::Chunk::File(file) if file.size_bytes == size => {}
                chunk::Chunk::End(end) => {
                    outcome(end.outcome, &end.detail)?;
                    return Err(garbled());
                }
                _ => return Err(garbled()),
            }
            let node = Some((row.node_id, wire.certificate));
            (slot, Source::Node(wire), node)
        }
    };
    audit::add(&state.db, note).await?;
    let watch = Watch {
        state,
        credential: current.credential,
        server_id: row.id,
        permission: Permission::BackupsDownload,
        node,
    };
    Ok((headers, body_of(source, size, slot, watch)).into_response())
}

/// What the browser asks to be true of the file it replaces.
/// Creates or replaces a file with what the panel made: `condition` is that of an upload.
pub(super) async fn put(
    state: &AppState,
    current: &CurrentUser,
    row: &ServerRow,
    path: &str,
    (create_only, expected_version): (bool, Option<String>),
    body: Body,
) -> Result<HeaderValue, Problem> {
    let direction = Direction::Upload(v1::Upload {
        create_only,
        expected_version,
        size_bytes: body.size_hint().exact(),
    });
    let user_id = current.caller.id();
    let (_slot, mut wire) = open(state, user_id, row, path.to_owned(), direction).await?;
    let watch = Watch {
        state: state.clone(),
        credential: current.credential,
        server_id: row.id,
        permission: Permission::FilesWrite,
        node: Some((row.node_id, wire.certificate)),
    };
    carry(&watch, &mut wire, &mut body.into_data_stream()).await
}

/// A whole file of at most `max` bytes; None when it is larger.
pub(super) async fn fetch(
    state: &AppState,
    user_id: Uuid,
    row: &ServerRow,
    path: &str,
    max: u64,
) -> Result<Option<Vec<u8>>, Problem> {
    let direction = Direction::Download(v1::Download {});
    let (_slot, mut wire) = open(state, user_id, row, path.to_owned(), direction).await?;
    let size = match next(&mut wire, Instant::now() + NODE_SILENCE).await? {
        chunk::Chunk::File(version) => version.size_bytes,
        chunk::Chunk::End(end) => {
            outcome(end.outcome, &end.detail)?;
            return Err(garbled());
        }
        chunk::Chunk::Start(_) | chunk::Chunk::Data(_) => return Err(garbled()),
    };
    if size > max {
        return Ok(None);
    }
    let mut data = Vec::new();
    loop {
        match next(&mut wire, Instant::now() + NODE_SILENCE).await? {
            chunk::Chunk::Data(piece) => {
                data.extend_from_slice(&piece);
                if data.len() as u64 > size {
                    return Err(garbled());
                }
            }
            chunk::Chunk::End(end) => {
                outcome(end.outcome, &end.detail)?;
                return if data.len() as u64 == size {
                    Ok(Some(data))
                } else {
                    Err(garbled())
                };
            }
            chunk::Chunk::Start(_) | chunk::Chunk::File(_) => return Err(garbled()),
        }
    }
}

fn conditions(headers: &HeaderMap) -> Result<(bool, Option<String>), Problem> {
    fn only(headers: &HeaderMap, name: HeaderName) -> Result<Option<&str>, Problem> {
        let mut values = headers.get_all(&name).iter();
        match (values.next(), values.next()) {
            (None, _) => Ok(None),
            (Some(value), None) => value.to_str().map(Some).map_err(|_| unknown_condition()),
            _ => Err(unknown_condition()),
        }
    }
    let create_only = match only(headers, header::IF_NONE_MATCH)? {
        None => false,
        Some("*") => true,
        Some(_) => return Err(unknown_condition()),
    };
    let expected = only(headers, header::IF_MATCH)?
        .map(|value| {
            value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .filter(|version| is_tag(version))
                .map(str::to_owned)
                .ok_or_else(unknown_condition)
        })
        .transpose()?;
    Ok((create_only, expected))
}

fn unknown_condition() -> Problem {
    Problem::new(
        ErrorCode::BadRequest,
        "Send If-Match with one ETag, or If-None-Match: *.",
    )
}

/// Sends a chunk to the node. False when its stream is gone, and its reason is to be read.
async fn give(
    wire_out: &mpsc::Sender<Result<Chunk, tonic::Status>>,
    chunk: chunk::Chunk,
) -> Result<bool, Problem> {
    let chunk = Chunk { chunk: Some(chunk) };
    match timeout(NODE_SILENCE, wire_out.send(Ok(chunk))).await {
        Ok(sent) => Ok(sent.is_ok()),
        Err(_) => Err(lost_node()),
    }
}

/// Passes the browser's bytes to the node as it takes them, then `end`.
async fn feed(
    body: &mut BodyDataStream,
    out: &mpsc::Sender<Result<Chunk, tonic::Status>>,
    finished: &AtomicBool,
) -> Result<(), Problem> {
    loop {
        let next = timeout(CLIENT_SILENCE, body.next()).await.map_err(|_| {
            Problem::new(
                ErrorCode::RequestTimeout,
                "The upload stopped arriving. Try again.",
            )
        })?;
        let Some(data) = next else {
            break;
        };
        let mut data =
            data.map_err(|_| Problem::new(ErrorCode::BadRequest, "The upload was cut short."))?;
        while !data.is_empty() {
            let piece = data.split_to(data.len().min(MAX_DATA_BYTES));
            if !give(out, chunk::Chunk::Data(piece.into())).await? {
                return Ok(());
            }
        }
    }
    finished.store(true, Ordering::Release);
    let end = TransferEnd {
        outcome: FileOutcome::Ok.into(),
        ..Default::default()
    };
    give(out, chunk::Chunk::End(end)).await?;
    Ok(())
}

/// Moves the upload to the node and gives the new version of the file.
async fn carry(
    watch: &Watch,
    wire: &mut Wire,
    body: &mut BodyDataStream,
) -> Result<HeaderValue, Problem> {
    let finished = AtomicBool::new(false);
    let out = wire.out.clone();
    // One for the whole upload, so that the time between two checks never starts again.
    let lost = watch.lost();
    tokio::pin!(lost);
    let answer = {
        let answered = wire.inbound.message();
        tokio::pin!(answered);
        tokio::select! {
            biased;
            // The node may refuse at any time.
            answer = &mut answered => answer,
            fed = feed(body, &out, &finished) => {
                fed?;
                tokio::select! {
                    answer = timeout(NODE_SILENCE, answered) => answer.map_err(|_| lost_node())?,
                    problem = &mut lost => return Err(problem),
                }
            }
            problem = &mut lost => return Err(problem),
        }
    };
    let end = match answer {
        Ok(Some(Chunk {
            chunk: Some(chunk::Chunk::End(end)),
        })) => end,
        Ok(Some(_)) => return Err(garbled()),
        Ok(None) | Err(_) => return Err(lost_node()),
    };
    outcome(end.outcome, &end.detail)?;
    // Success before the whole file was sent cannot be.
    if !finished.load(Ordering::Acquire) {
        return Err(garbled());
    }
    etag(&end.file.ok_or_else(garbled)?.version)
}

/// Create or replace a file.
#[utoipa::path(
    put,
    path = "/servers/{id}/files/content",
    tag = "files",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("path" = String, Query, description = "The file"),
        ("If-Match" = Option<String>, Header, description = "Replace only this version"),
        ("If-None-Match" = Option<String>, Header, description = "`*`: never replace"),
    ),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses(
        (status = 204, description = "The file is in place", headers(("ETag" = String, description = "Its version"))),
        (status = 400, description = "A bad query or condition", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The upload stopped arriving", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`, `file_exists` or `file_changed`", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad path", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many transfers", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node could not be asked, or could not do it", body = Problem, content_type = "application/problem+json"),
        (status = 507, description = "The disk is full", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn upload(
    State(state): State<AppState>,
    current: CurrentUser,
    Id(id): Id,
    query: Result<Query<PathQuery>, QueryRejection>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Problem> {
    let (row, _) = load_for(&state, &current.caller, id, Permission::FilesWrite).await?;
    // The length the browser named, when it named one.
    let size_bytes = body.size_hint().exact().or_else(|| {
        headers
            .get(header::CONTENT_LENGTH)
            .and_then(|length| length.to_str().ok()?.parse().ok())
    });
    let mut body = body.into_data_stream();
    let done = async {
        let path = named_path("path", &query_path(query)?.unwrap_or_default())?;
        let (create_only, expected_version) = conditions(&headers)?;
        writable(&state, &row).await?;
        let direction = Direction::Upload(v1::Upload {
            create_only,
            expected_version,
            size_bytes,
        });
        let user_id = current.caller.id();
        let (_slot, mut wire) = open(&state, user_id, &row, path.clone(), direction).await?;
        // Before the first byte goes to the node.
        record(&state, &current.actor, "files.write", &row, &path).await?;
        let watch = Watch {
            state: state.clone(),
            credential: current.credential,
            server_id: row.id,
            permission: Permission::FilesWrite,
            node: Some((row.node_id, wire.certificate)),
        };
        carry(&watch, &mut wire, &mut body).await
    }
    .await;
    match done {
        Ok(tag) => Ok((StatusCode::NO_CONTENT, [(header::ETAG, tag)]).into_response()),
        Err(problem) => {
            if problem.code != ErrorCode::RequestTimeout {
                drain(body);
            }
            Err(problem)
        }
    }
}

/// Reads on a little, in the background.
fn drain(mut body: BodyDataStream) {
    tokio::spawn(timeout(DRAIN_TIME, async move {
        let mut left = DRAIN_BYTES;
        while let Some(Ok(data)) = body.next().await {
            let Some(rest) = left.checked_sub(data.len()) else {
                break;
            };
            left = rest;
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::disposition;

    #[test]
    fn hostile_names_cannot_leave_the_header() {
        let header = |path: &str| disposition(path).to_str().expect("plain ASCII").to_owned();
        assert_eq!(
            header("a/server.properties"),
            "attachment; filename=\"server.properties\"; filename*=UTF-8''server.properties"
        );
        assert_eq!(
            header("x\"; filename=\\evil%.sh"),
            "attachment; filename=\"x_; filename=_evil_.sh\"; \
             filename*=UTF-8''x%22%3B%20filename%3D%5Cevil%25.sh"
        );
        assert_eq!(
            header("evil\u{61c}\u{202e}gpj.exe"),
            "attachment; filename=\"evil__gpj.exe\"; filename*=UTF-8''evil__gpj.exe"
        );
        assert_eq!(
            header("é\r\nSet-Cookie: a\u{202e}b"),
            "attachment; filename=\"___Set-Cookie: a_b\"; \
             filename*=UTF-8''%C3%A9__Set-Cookie%3A%20a_b"
        );
    }
}
