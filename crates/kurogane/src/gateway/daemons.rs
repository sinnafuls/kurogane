//! The daemon builds the panel hands to its nodes, for `akagane update`.

use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::Context;
use kurogane_proto::v1::{self, DownloadPart, download_part::Part};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};
use tonic::Status;
use uuid::Uuid;

use super::listener::Serving;
use crate::hub::Hub;

/// The processors a build may be for, as `std::env::consts::ARCH` names them. A build is the
/// file `akagane-<arch>`, so what a node asks for never becomes a path.
const ARCHES: [&str; 2] = ["x86_64", "aarch64"];
const CHUNK_BYTES: u64 = 256 * 1024;
/// A node that takes no chunk for this long has stopped reading.
const SILENCE: Duration = Duration::from_secs(60);
/// How long the connection is kept once the last piece is queued, to get it to the node.
const LAST_PIECES: Duration = Duration::from_secs(30);
const PER_NODE: usize = 2;
const IN_ALL: usize = 8;

#[derive(Clone)]
pub(crate) struct Build {
    pub arch: &'static str,
    path: PathBuf,
    size: u64,
    pub sha256: [u8; 32],
}

/// Reads and hashes the builds in `dir`, away from the threads that serve requests.
pub async fn load(hub: &Hub, dir: &Path) -> anyhow::Result<()> {
    let dir = dir.to_owned();
    let builds = tokio::task::spawn_blocking(move || read(&dir)).await??;
    hub.set_daemons(builds);
    Ok(())
}

fn read(dir: &Path) -> anyhow::Result<Vec<Build>> {
    let mut builds = Vec::new();
    for arch in ARCHES {
        let path = dir.join(format!("akagane-{arch}"));
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("could not open {}", path.display()));
            }
        };
        let mut hash = Sha256::new();
        let mut size = 0;
        loop {
            let chunk =
                chunk(&mut file).with_context(|| format!("could not read {}", path.display()))?;
            if chunk.is_empty() {
                break;
            }
            size += chunk.len() as u64;
            hash.update(&chunk);
        }
        builds.push(Build {
            arch,
            path,
            size,
            sha256: hash.finalize().into(),
        });
    }
    if builds.is_empty() {
        tracing::warn!(directory = %dir.display(), "there is no daemon build for nodes to fetch");
    }
    Ok(builds)
}

/// The next piece of the file, empty at its end.
fn chunk(file: &mut File) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    file.take(CHUNK_BYTES).read_to_end(&mut data)?;
    Ok(data)
}

/// The downloads that are running, by the node of each.
#[derive(Default)]
pub(super) struct Downloads(Mutex<Vec<Uuid>>);

/// One running download, counted until dropped.
pub(super) struct Slot {
    downloads: Arc<Downloads>,
    node_id: Uuid,
}

impl Downloads {
    fn running(&self) -> MutexGuard<'_, Vec<Uuid>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` when the node, or all nodes together, have as many as they may.
    pub fn slot(self: &Arc<Self>, node_id: Uuid) -> Option<Slot> {
        let mut running = self.running();
        let own = running.iter().filter(|id| **id == node_id).count();
        if own >= PER_NODE || running.len() >= IN_ALL {
            return None;
        }
        running.push(node_id);
        Some(Slot {
            downloads: self.clone(),
            node_id,
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut running = self.downloads.running();
        if let Some(at) = running.iter().position(|id| *id == self.node_id) {
            running.swap_remove(at);
        }
    }
}

/// Sends a build, one piece at a time as the node takes them, until it is all sent or the
/// panel stops.
pub(super) async fn send(
    build: Build,
    out: mpsc::Sender<Result<DownloadPart, Status>>,
    mut stopping: watch::Receiver<bool>,
    serving: Serving,
    slot: Slot,
) {
    let ended = tokio::select! {
        ended = stream(&build, &out) => ended,
        _ = stopping.wait_for(|stopping| *stopping) => {
            Err(Status::unavailable("The panel is stopping."))
        }
    };
    if let Err(status) = ended {
        // Without room for it the stream just ends, short of the announced size.
        let _ = out.try_send(Err(status));
        return;
    }
    // The stream ends now. A connection that serves nothing is closed within seconds, and
    // the end of the program may still be on its way over a slow link.
    drop((out, slot));
    tokio::select! {
        () = tokio::time::sleep(LAST_PIECES) => {}
        _ = stopping.wait_for(|stopping| *stopping) => {}
    }
    drop(serving);
}

async fn stream(
    build: &Build,
    out: &mpsc::Sender<Result<DownloadPart, Status>>,
) -> Result<(), Status> {
    let part = async |part| {
        out.send_timeout(Ok(DownloadPart { part: Some(part) }), SILENCE)
            .await
            .map_err(|_| Status::aborted("The node stopped reading."))
    };
    part(Part::Build(v1::Build {
        size: build.size,
        sha256: build.sha256.to_vec(),
    }))
    .await?;
    let failed = |cause: &dyn std::fmt::Display| {
        tracing::error!(%cause, "could not read a daemon build");
        Status::internal("The panel could not read its daemon build.")
    };
    let mut file = File::open(&build.path).map_err(|e| failed(&e))?;
    loop {
        let (returned, data) = tokio::task::spawn_blocking(move || {
            let data = chunk(&mut file);
            (file, data)
        })
        .await
        .map_err(|e| failed(&e))?;
        file = returned;
        let data = data.map_err(|e| failed(&e))?;
        if data.is_empty() {
            return Ok(());
        }
        part(Part::Data(data)).await?;
    }
}
