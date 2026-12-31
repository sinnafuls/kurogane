//! What a commit and a server's folder differ in. A folder is entered only when its parent
//! lists it as one, so no link is followed, and only files that an earlier deploy of the link
//! wrote are ever named for removal.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    time::{Duration, Instant},
};

use kurogane_core::{
    ErrorCode,
    git::{LeftOut, More},
};
use kurogane_db::git::Written;
use kurogane_proto::v1::{self, FileKind, FileOutcome, file_request::Operation};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::pack::{Checkout, Content, hex};
use crate::{
    AppState, Problem,
    api::servers::{outcome, unanswered},
};

type Hash = [u8; 32];

/// As the node has it: the most files one request hashes, and the largest.
const HASHED_AT_ONCE: usize = 2000;
const MAX_HASHED_BYTES: u64 = 1 << 30;
/// How long all the looking at the server's files takes.
const WITHIN: Duration = Duration::from_secs(120);
/// The most paths of each list that a preview names.
const NAMED: usize = 1000;
/// And at most this much text in each list.
const NAMED_BYTES: usize = 128 << 10;

/// What the server has at a path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum There {
    Nothing,
    File(Hash),
    /// A file that cannot be hashed: too large, or written while it was read.
    Unread,
    /// A folder, a link or a device, or a part of the way there is one that is not a folder.
    Other,
}

/// What deploying would do. All paths are below the link's folder.
#[derive(Debug, Default)]
pub(crate) struct Compared {
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub edited: Vec<String>,
    /// The files to write: those added and changed.
    pub write: Vec<(String, Content)>,
    /// Entries of the record that no longer say anything, the removed among them.
    pub forget: Vec<String>,
    /// Files that are as a deploy left them or meant to.
    pub ours: Vec<(String, Hash)>,
    /// Files of the commit that the server has already.
    pub matching: Vec<(String, Hash)>,
    /// Over the commit, and what the repository, the server and the record have at every path.
    pub digest: String,
}

impl Compared {
    pub(crate) fn differs(&self) -> bool {
        !self.write.is_empty() || !self.removed.is_empty()
    }

    /// The lists of a preview, cut short, and how many each has beyond that.
    pub(crate) fn named(&self, left_out: &[LeftOut]) -> ([Vec<String>; 4], Vec<LeftOut>, More) {
        // Answers wait in memory to be collected, so long paths are cut before 1,000 of them.
        fn fitting<'a>(paths: impl Iterator<Item = &'a String>) -> usize {
            let mut bytes = 0;
            paths
                .take(NAMED)
                .take_while(|path| {
                    bytes += path.len();
                    bytes <= NAMED_BYTES
                })
                .count()
        }
        let lists = [&self.added, &self.changed, &self.removed, &self.edited];
        let [added, changed, removed, edited] = lists.map(|list| {
            let shown = fitting(list.iter());
            (list[..shown].to_vec(), list.len() - shown)
        });
        let shown = fitting(left_out.iter().map(|out| &out.path));
        let more = More {
            added: added.1,
            changed: changed.1,
            removed: removed.1,
            edited: edited.1,
            left_out: left_out.len() - shown,
        };
        (
            [added.0, changed.0, removed.0, edited.0],
            left_out[..shown].to_vec(),
            more,
        )
    }
}

fn conflict(why: impl Into<String>) -> Problem {
    Problem::new(ErrorCode::Conflict, why)
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

async fn ask(
    state: &AppState,
    server_id: Uuid,
    change: Option<Uuid>,
    operation: Operation,
) -> Result<v1::FileResponse, Problem> {
    let answer = match change {
        Some(change) => {
            let id = Uuid::now_v7();
            state
                .hub
                .file_of_change(server_id, change, id, operation)
                .await
        }
        None => state.hub.file(server_id, operation).await,
    };
    answer.map_err(unanswered)
}

/// What the server has at each of `paths`, which are below its own folder.
async fn look(
    state: &AppState,
    server_id: Uuid,
    change: Option<Uuid>,
    paths: &[String],
) -> Result<HashMap<String, There>, Problem> {
    let began = Instant::now();
    // The names asked for in each folder, and the folders in each folder that lead to one.
    let mut files: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut folders: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for path in paths {
        let (mut folder, name) = split(path);
        files.entry(folder).or_default().insert(name);
        while !folder.is_empty() {
            let (parent, name) = split(folder);
            folders.entry(parent).or_default().insert(name);
            folder = parent;
        }
    }
    let mut found = HashMap::new();
    let mut blocked: Vec<String> = Vec::new();
    let mut waiting = VecDeque::from([String::new()]);
    while let Some(folder) = waiting.pop_front() {
        if began.elapsed() > WITHIN {
            return Err(conflict("Looking at the server's files took too long."));
        }
        let operation = Operation::List(v1::ListDirectory {
            path: folder.clone(),
        });
        let answer = ask(state, server_id, change, operation).await?;
        // The server's own folder may not have been made yet.
        if matches!(
            FileOutcome::try_from(answer.outcome),
            Ok(FileOutcome::NotFound)
        ) {
            continue;
        }
        outcome(answer.outcome, &answer.detail)?;
        if answer.truncated {
            return Err(conflict("A folder holds too many files to be listed."));
        }
        let entries: HashMap<&str, &v1::FileEntry> = answer
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry))
            .collect();
        for name in folders.get(folder.as_str()).into_iter().flatten() {
            match entries.get(name) {
                Some(entry) if entry.kind() == FileKind::Directory => {
                    waiting.push_back(join(&folder, name));
                }
                Some(_) => blocked.push(join(&folder, name)),
                None => {}
            }
        }
        let mut wanted = Vec::new();
        for name in files.get(folder.as_str()).into_iter().flatten() {
            let there = match entries.get(name) {
                None => continue,
                Some(entry) if entry.kind() != FileKind::File => There::Other,
                Some(entry) => {
                    if entry.size_bytes <= MAX_HASHED_BYTES {
                        wanted.push(*name);
                    }
                    There::Unread
                }
            };
            found.insert(join(&folder, name), there);
        }
        for names in wanted.chunks(HASHED_AT_ONCE) {
            let chunk: BTreeSet<&str> = names.iter().copied().collect();
            // The node leaves out what it is told is known, so only these are read.
            let known = answer
                .entries
                .iter()
                .filter(|e| e.kind() == FileKind::File && !chunk.contains(e.name.as_str()))
                .map(|e| v1::KnownFile {
                    name: e.name.clone(),
                    size_bytes: e.size_bytes,
                    modified_at_ms: e.modified_at_ms,
                })
                .collect();
            let operation = Operation::Hash(v1::HashFiles {
                directory: folder.clone(),
                known,
            });
            let hashed = ask(state, server_id, change, operation).await?;
            outcome(hashed.outcome, &hashed.detail)?;
            for file in hashed.hashes {
                if chunk.contains(file.name.as_str())
                    && let Ok(hash) = Hash::try_from(file.sha256.as_slice())
                {
                    found.insert(join(&folder, &file.name), There::File(hash));
                }
            }
        }
    }
    for path in paths {
        let under = |folder: &String| {
            path.strip_prefix(folder.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        };
        if blocked.iter().any(under) {
            found.insert(path.clone(), There::Other);
        }
    }
    Ok(found)
}

/// Compares the commit with the link's folder, `folder`, and with what deploys wrote there.
/// `change` is the one that holds the server, if it is done for one.
pub(crate) async fn compare(
    state: &AppState,
    server_id: Uuid,
    change: Option<Uuid>,
    folder: &str,
    checkout: &Checkout,
    record: &BTreeMap<String, Written>,
) -> Result<Compared, Problem> {
    // A submodule or a link may stand where files were.
    let left_out = |path: &str| {
        checkout.left_out.iter().any(|out| {
            path.strip_prefix(&out.path)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    };
    let paths: BTreeSet<&str> = checkout
        .files
        .keys()
        .map(String::as_str)
        .chain(
            record
                .keys()
                .map(String::as_str)
                .filter(|path| !left_out(path)),
        )
        .collect();
    let mut full = Vec::with_capacity(paths.len());
    for path in &paths {
        let joined = join(folder, path);
        // What the node would refuse refuses the whole pull.
        if kurogane_core::files::relative_path(&format!("/{joined}")).as_ref() != Ok(&joined) {
            return Err(conflict(format!("This path is too long: {path:?}.")));
        }
        full.push(joined);
    }
    let found = look(state, server_id, change, &full).await?;

    let mut compared = Compared::default();
    let mut digest = Sha256::new();
    let mut part = |text: &str| {
        digest.update((text.len() as u64).to_be_bytes());
        digest.update(text);
    };
    part(&checkout.commit);
    part(folder);
    for (path, full) in paths.into_iter().zip(&full) {
        let there = found.get(full).copied().unwrap_or(There::Nothing);
        let new = checkout.files.get(path);
        let written = record.get(path);
        let ours = match there {
            There::File(hash) => {
                written.is_some_and(|w| w.hash == Some(hash) || w.pending == Some(hash))
            }
            _ => false,
        };
        part(path);
        part(&new.map(|c| hex(&c.sha256)).unwrap_or_default());
        part(&match there {
            There::Nothing => String::new(),
            There::File(hash) => hex(&hash),
            There::Unread => "unread".into(),
            There::Other => "other".into(),
        });
        part(
            &written
                .and_then(|w| w.hash)
                .map(|h| hex(&h))
                .unwrap_or_default(),
        );
        let path = path.to_owned();
        if let There::File(hash) = there
            && ours
        {
            compared.ours.push((path.clone(), hash));
        }
        match new {
            Some(new) => match there {
                There::Other => {
                    return Err(conflict(format!(
                        "A file cannot be put at {full:?}: a folder or a link is in the way."
                    )));
                }
                There::File(hash) if hash == new.sha256 => {
                    compared.matching.push((path, hash));
                }
                There::Nothing => {
                    compared.added.push(path.clone());
                    compared.write.push((path, *new));
                }
                There::File(_) | There::Unread => {
                    compared.changed.push(path.clone());
                    if !ours {
                        compared.edited.push(path.clone());
                    }
                    compared.write.push((path, *new));
                }
            },
            None => {
                // A deploy that did not finish may only have meant to write it.
                let wrote = ours || written.is_some_and(|w| w.hash.is_some());
                if wrote && matches!(there, There::File(_) | There::Unread) {
                    compared.removed.push(path.clone());
                    if !ours {
                        compared.edited.push(path.clone());
                    }
                }
                compared.forget.push(path);
            }
        }
    }
    compared.digest = hex(&digest.finalize());
    Ok(compared)
}
