//! Passes one backup from the old node to the new one, a chunk at a time, keeping none of it.

use std::time::Duration;

use kurogane_proto::v1::{
    self, Chunk, FileOutcome, OpenTransfer, TransferEnd, chunk, open_transfer::Direction,
};
use sha2::{Digest, Sha256};
use tokio::time::timeout;
use uuid::Uuid;

use super::{Counted, PACKED, RELAYED, progress};
use crate::{
    AppState,
    gateway::transfers::{MAX_DATA_BYTES, Wire},
    supervisor::clean,
};

/// How long either node may be silent, or not take what it is sent.
const SILENCE: Duration = Duration::from_secs(60);
/// For the new node to give the archive its name once it has all of it.
const STORING: Duration = Duration::from_secs(5 * 60);

fn lost(node: &str) -> String {
    format!("The connection to the {node} node was lost.")
}

fn garbled(node: &str) -> String {
    format!("The {node} node did not follow the protocol.")
}

async fn open(
    state: &AppState,
    node_id: Uuid,
    server_id: Uuid,
    direction: Direction,
    node: &str,
) -> Result<Wire, String> {
    // No slot: a move takes no transfer away from people.
    let expected = state
        .transfers
        .expect(node_id)
        .map_err(|_| "The panel could not open a transfer.".to_owned())?;
    state
        .hub
        .open_transfer_on(
            node_id,
            OpenTransfer {
                id: expected.id.to_string(),
                server_id: server_id.to_string(),
                path: String::new(),
                direction: Some(direction),
            },
        )
        .map_err(|_| lost(node))?;
    expected.arrive().await.ok_or_else(|| lost(node))
}

async fn next(wire: &mut Wire, within: Duration, node: &str) -> Result<chunk::Chunk, String> {
    match timeout(within, wire.inbound.message()).await {
        Ok(Ok(Some(Chunk { chunk: Some(chunk) }))) => Ok(chunk),
        Ok(Ok(Some(Chunk { chunk: None }))) => Err(garbled(node)),
        _ => Err(lost(node)),
    }
}

/// What a node's end of a transfer says.
fn outcome(end: &TransferEnd, node: &str) -> Result<(), String> {
    if end.outcome == i32::from(FileOutcome::Ok) {
        return Ok(());
    }
    Err(format!(
        "The {node} node could not transfer a backup: {}",
        clean(&end.detail)
    ))
}

/// False when the new node takes no more.
async fn give(new: &Wire, chunk: chunk::Chunk) -> Result<bool, String> {
    let chunk = Chunk { chunk: Some(chunk) };
    match timeout(SILENCE, new.out.send(Ok(chunk))).await {
        Ok(sent) => Ok(sent.is_ok()),
        Err(_) => Err(lost("new")),
    }
}

/// The new node's last word. It may come before it has all, when it holds the archive already.
async fn answer(new: &mut Wire, within: Duration) -> Result<(), String> {
    match next(new, within, "new").await? {
        chunk::Chunk::End(end) => outcome(&end, "new"),
        _ => Err(garbled("new")),
    }
}

/// Where one backup lies among all the bytes that the move passes on.
pub(super) struct Part {
    pub before: u64,
    pub total: u64,
    /// The percentage last stored, so that not every chunk asks the database.
    pub noted: u64,
}

impl Part {
    async fn told(&mut self, state: &AppState, counted: Counted, sent: u64) -> Result<(), String> {
        let done = self.before.saturating_add(sent).min(self.total);
        let share = u128::from(done) * u128::from(RELAYED - PACKED) / u128::from(self.total);
        let percent = PACKED + u64::try_from(share).unwrap_or(0);
        if percent == self.noted {
            return Ok(());
        }
        self.noted = percent;
        progress(state, counted, percent).await
    }
}

/// Where a backup comes from and where it goes, each a node and the server it is kept for.
#[derive(Clone, Copy)]
pub(super) struct Ends {
    pub from: (Uuid, Uuid),
    pub to: (Uuid, Uuid),
}

/// Sends the backup, checking its size and hash on the way.
pub(super) async fn send(
    state: &AppState,
    counted: Counted,
    ends: Ends,
    backup_id: Uuid,
    size: u64,
    sha256: &[u8],
    mut part: Part,
) -> Result<(), String> {
    let backup_id = backup_id.to_string();
    let down = Direction::DownloadBackup(v1::DownloadBackup {
        backup_id: backup_id.clone(),
    });
    let mut old = open(state, ends.from.0, ends.from.1, down, "old").await?;
    match next(&mut old, SILENCE, "old").await? {
        chunk::Chunk::File(file) if file.size_bytes == size => {}
        chunk::Chunk::End(end) => {
            outcome(&end, "old")?;
            return Err(garbled("old"));
        }
        _ => return Err("A backup on the old node is not the size it was.".into()),
    }
    let up = Direction::UploadBackup(v1::UploadBackup {
        backup_id,
        size_bytes: size,
        sha256: sha256.to_vec(),
    });
    let mut new = open(state, ends.to.0, ends.to.1, up, "new").await?;

    let mut hash = Sha256::new();
    let mut passed = 0u64;
    loop {
        match next(&mut old, SILENCE, "old").await? {
            chunk::Chunk::Data(data) => {
                passed = passed.saturating_add(data.len() as u64);
                if data.len() > MAX_DATA_BYTES || passed > size {
                    return Err(garbled("old"));
                }
                hash.update(&data);
                if !give(&new, chunk::Chunk::Data(data)).await? {
                    return answer(&mut new, SILENCE).await;
                }
                part.told(state, counted, passed).await?;
            }
            chunk::Chunk::End(end) => {
                outcome(&end, "old")?;
                break;
            }
            _ => return Err(garbled("old")),
        }
    }
    if passed != size || hash.finalize().as_slice() != sha256 {
        return Err("A backup on the old node is damaged: its size or hash is wrong.".into());
    }
    let end = TransferEnd {
        outcome: FileOutcome::Ok.into(),
        ..Default::default()
    };
    give(&new, chunk::Chunk::End(end)).await?;
    answer(&mut new, STORING).await
}
