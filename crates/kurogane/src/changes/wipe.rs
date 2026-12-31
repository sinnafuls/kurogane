//! Wipes, as `docs/api/rust.md` describes them: which files the patterns of a manifest name, and
//! removing them once the change has stopped the server and backed it up.
//!
//! A pattern only ever names regular files. A directory is entered only when its parent lists
//! it as one, so no link is followed and nothing outside the server's folder is seen.

use std::collections::{BTreeMap, VecDeque};

use kurogane_db::changes::{self as db, ChangeRow};
use kurogane_proto::v1::{self, FileKind, FileOutcome, file_request::Operation};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::{Halt, failed, files};
use crate::{
    AppState, Problem,
    api::servers::{outcome, shows_as_written, unanswered},
};

/// The most files one wipe removes.
pub(crate) const MAX_FILES: usize = 1000;
/// The most folders one list is made from.
const MAX_FOLDERS: usize = 500;
const MAX_PATTERN_BYTES: usize = 256;
/// The names of removed files that a change's notes hold.
const NOTED: usize = 50;

/// What a wipe's change does, kept with it.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Asked {
    pub extension: String,
    pub patterns: Vec<String>,
    /// The paths as they were when it was asked for.
    pub confirmed: Vec<String>,
}

/// One file that a wipe would remove.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Found {
    pub(crate) path: String,
    pub(crate) size_bytes: u64,
}

/// Whether a manifest may name this. Matching everything and leaving the folder are ruled out.
pub(crate) fn check_pattern(pattern: &str) -> bool {
    let parts: Vec<&str> = pattern.split('/').collect();
    let any = |part: &&str| part.bytes().all(|byte| byte == b'*');
    pattern.len() <= MAX_PATTERN_BYTES
        && !pattern.contains('\\')
        // An admin approves what is shown, so it has to show as it is.
        && shows_as_written(pattern)
        // An empty part is also what an absolute path and a closing `/` have.
        && parts.iter().all(|part| !matches!(*part, "" | "." | ".."))
        && !(parts.iter().take(2).all(any))
}

/// Whether one part of a path fits one part of a pattern, in which `*` stands for anything.
fn fits(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (pattern.as_bytes(), name.as_bytes());
    let (mut p, mut n) = (0, 0);
    // The last `*`, and how much of the name it has taken.
    let mut star = None;
    while n < name.len() {
        if pattern.get(p) == Some(&b'*') {
            star = Some((p, n));
            p += 1;
        } else if pattern.get(p) == Some(&name[n]) {
            p += 1;
            n += 1;
        } else if let Some((at, taken)) = star {
            star = Some((at, taken + 1));
            p = at + 1;
            n = taken + 1;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|byte| *byte == b'*')
}

/// What a list of one folder says.
struct Folder {
    entries: Vec<v1::FileEntry>,
}

async fn folder(
    state: &AppState,
    server_id: Uuid,
    change: Option<Uuid>,
    path: &str,
) -> Result<Folder, Problem> {
    let operation = Operation::List(v1::ListDirectory {
        path: path.to_owned(),
    });
    let answer = match change {
        Some(change) => {
            let id = Uuid::now_v7();
            state
                .hub
                .file_of_change(server_id, change, id, operation)
                .await
        }
        None => state.hub.file(server_id, operation).await,
    }
    .map_err(unanswered)?;
    // One that has gone, or is no folder, holds nothing.
    if matches!(
        FileOutcome::try_from(answer.outcome),
        Ok(FileOutcome::NotFound | FileOutcome::WrongKind)
    ) {
        return Ok(Folder {
            entries: Vec::new(),
        });
    }
    outcome(answer.outcome, &answer.detail)?;
    // A part of a list would be a part of a wipe.
    if answer.truncated {
        return Err(too_many("A folder holds too many files to be listed."));
    }
    Ok(Folder {
        entries: answer.entries,
    })
}

fn too_many(why: &str) -> Problem {
    Problem::new(kurogane_core::ErrorCode::Conflict, why)
}

/// The files the patterns name now, by path. `change` is the one that holds the server, if the
/// list is made for one.
pub(crate) async fn list(
    state: &AppState,
    server_id: Uuid,
    change: Option<Uuid>,
    patterns: &[String],
) -> Result<Vec<Found>, Problem> {
    let patterns: Vec<Vec<&str>> = patterns
        .iter()
        // Checked when the package was read, and again since this removes files.
        .filter(|pattern| check_pattern(pattern))
        .map(|pattern| pattern.split('/').collect())
        .collect();
    let mut found = BTreeMap::new();
    // Each folder with the patterns, and the part of each, that reach into it.
    let mut waiting = VecDeque::new();
    let top: Vec<(usize, usize)> = (0..patterns.len()).map(|at| (at, 0)).collect();
    if !top.is_empty() {
        waiting.push_back((String::new(), top));
    }
    let mut listed = 0;
    while let Some((path, reaching)) = waiting.pop_front() {
        listed += 1;
        if listed > MAX_FOLDERS {
            return Err(too_many("There are too many folders to look through."));
        }
        for entry in folder(state, server_id, change, &path).await?.entries {
            let name = entry.name.as_str();
            // Names come from the node, and one of these would lead elsewhere.
            if matches!(name, "" | "." | "..") || name.contains(['/', '\0']) {
                continue;
            }
            let kind = entry.kind();
            let mut deeper = Vec::new();
            let mut matched = false;
            for &(pattern, part) in &reaching {
                let parts = &patterns[pattern];
                if !fits(parts[part], name) {
                    continue;
                }
                if part + 1 == parts.len() {
                    matched |= kind == FileKind::File;
                } else if kind == FileKind::Directory {
                    deeper.push((pattern, part + 1));
                }
            }
            if !matched && deeper.is_empty() {
                continue;
            }
            let full = if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}/{name}")
            };
            if matched {
                found.insert(full.clone(), entry.size_bytes);
                if found.len() > MAX_FILES {
                    return Err(too_many(
                        "More than 1000 files match, which is more than one wipe removes. Remove \
                         old ones in the file manager first.",
                    ));
                }
            }
            if !deeper.is_empty() {
                waiting.push_back((full, deeper));
            }
        }
    }
    Ok(found
        .into_iter()
        .map(|(path, size_bytes)| Found { path, size_bytes })
        .collect())
}

/// Over the paths alone: a file that the running game writes to stays the same file.
pub(crate) fn digest(files: &[Found]) -> String {
    let mut hash = Sha256::new();
    for file in files {
        hash.update(file.path.as_bytes());
        hash.update([0]);
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// What the change's notes say of a wipe that removed `removed`.
///
/// The list is made again once the server has stopped, and it is that list which is removed:
/// a game writes its save as it stops, and a wipe that left it would bring the world back.
/// Every file in it is one the approved patterns name and is in the backup, and the notes say
/// which were not there when the wipe was asked for.
fn notes(asked: &Asked, removed: &[Found]) -> Vec<String> {
    if removed.is_empty() {
        return vec!["No file matched, so nothing was removed.".to_owned()];
    }
    let new = removed
        .iter()
        .filter(|file| asked.confirmed.binary_search(&file.path).is_err())
        .count();
    let count = removed.len();
    let mut notes = vec![match count {
        1 => "Removed 1 file.".to_owned(),
        _ => format!("Removed {count} files."),
    }];
    if new > 0 {
        notes.push(format!(
            "{new} of them appeared after the wipe was asked for, while the server stopped."
        ));
    }
    notes.extend(removed.iter().take(NOTED).map(|file| file.path.clone()));
    if count > NOTED {
        notes.push(format!("And {} more.", count - NOTED));
    }
    notes
}

/// The list for the change that holds the server, which has stopped it.
pub(super) async fn list_stopped(
    state: &AppState,
    change: &ChangeRow,
    asked: &Asked,
) -> Result<Vec<Found>, Halt> {
    let id = Some(change.shown.id);
    list(state, change.server_id, id, &asked.patterns)
        .await
        .map_err(|problem| failed(format!("The files could not be listed: {}", problem.detail)))
}

/// Removes what [`list_stopped`] found. Only ever called once the change's backup is complete.
pub(super) async fn remove(
    state: &AppState,
    change: &ChangeRow,
    asked: &Asked,
    found: &[Found],
) -> Result<(), Halt> {
    let paths: Vec<String> = found.iter().map(|file| file.path.clone()).collect();
    files::remove(state, change, &paths, false).await?;
    db::add_notes(&state.db, change.shown.id, &notes(asked, found)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Found, check_pattern, digest, fits};

    #[test]
    fn a_star_stands_for_anything_within_one_part() {
        for (pattern, name, wanted) in [
            ("*.sav", "proceduralmap.1000.1.289.sav", true),
            ("*.sav", "proceduralmap.1000.1.289.sav.1", false),
            ("*.sav.*", "proceduralmap.1000.1.289.sav.1", true),
            ("player.blueprints*.db", "player.blueprints.db", true),
            ("player.blueprints*.db", "player.blueprints.5.db", true),
            ("player.blueprints*.db", "player.blueprints.5.db-wal", false),
            ("*_occlusion_*.dat", "map_occlusion_3.dat", true),
            ("a*a", "a", false),
            ("*ab", "aab", true),
            ("**", "", true),
            ("server", "Server", false),
        ] {
            assert_eq!(fits(pattern, name), wanted, "{pattern} {name}");
        }
    }

    #[test]
    fn patterns_that_leave_the_folder_or_match_everything_are_refused() {
        for pattern in [
            "",
            "*",
            "**",
            "*/*",
            "*/**/x.sav",
            "**/*",
            "/etc/passwd",
            "/",
            "..",
            "../x",
            "server/../../x",
            "server/..",
            "./x",
            "server//x",
            "server/",
            "server\\..\\x",
            "a\0b",
            "a\nb",
            "a\u{202e}b",
            &"a".repeat(257),
        ] {
            assert!(!check_pattern(pattern), "{pattern:?}");
        }
        for pattern in ["server/*/*.map", "*.log", "*/x", "a/*/*", ".rust..old"] {
            assert!(check_pattern(pattern), "{pattern:?}");
        }
    }

    /// What each wipe of the bundled extension takes from a server's folder, as
    /// `extensions/rust-wipes/README.md` says why.
    #[test]
    fn the_bundled_wipes_take_these_files_and_no_others() {
        let manifest: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../extensions/rust-wipes/extension.json"
        ))
        .expect("the manifest");
        let world = [
            "server/my/proceduralmap.1000.1.289.map",
            "server/my/proceduralmap.1000.1.289.sav",
            "server/my/proceduralmap.1000.1.289.sav.1",
            "server/my/proceduralmap.1000.1.289.navmesh",
            "server/my/proceduralmap.1000.1.289_occlusion_3.dat",
        ];
        let blueprints = [
            "server/my/player.blueprints.18.db",
            "server/my/player.blueprints.18.db-wal",
        ];
        let rest = [
            "server/my/player.deaths.18.db",
            "server/my/player.identities.18.db",
            "server/my/player.states.289.db",
            "server/my/player.states.289.db-wal",
            "server/my/relationship.289.db",
            "server/my/clans.289.db",
            "server/my/sv.files.289.db",
        ];
        let kept = [
            "server/my/player.tokens.db",
            "server/my/player.tokens.db-wal",
            "server/my/companion.id",
            "server/my/other.db",
            "server/my/cfg/server.cfg",
            "server/my/cfg/users.cfg",
            "server/my/cfg/bans.cfg",
            "oxide/data/kits.sav",
            "carbon/data/player.blueprints.db",
            "server/proceduralmap.map",
        ];
        let wanted = [
            ("map", world.to_vec()),
            ("blueprints", [&world[..], &blueprints].concat()),
            ("full", [&world[..], &blueprints, &rest].concat()),
        ];
        let all = [&world[..], &blueprints, &rest, &kept].concat();
        let wipes = manifest["wipes"].as_array().expect("wipes");
        assert_eq!(wipes.len(), wanted.len());
        for (wipe, (id, mut wanted)) in wipes.iter().zip(wanted) {
            assert_eq!(wipe["id"], id);
            let patterns: Vec<&str> = wipe["paths"]
                .as_array()
                .expect("paths")
                .iter()
                .map(|path| path.as_str().expect("a pattern"))
                .collect();
            assert!(patterns.iter().all(|pattern| check_pattern(pattern)));
            let mut taken: Vec<&str> = all
                .iter()
                .copied()
                .filter(|path| {
                    patterns.iter().any(|pattern| {
                        pattern.split('/').count() == path.split('/').count()
                            && pattern
                                .split('/')
                                .zip(path.split('/'))
                                .all(|(pattern, name)| fits(pattern, name))
                    })
                })
                .collect();
            taken.sort_unstable();
            wanted.sort_unstable();
            assert_eq!(taken, wanted, "{id}");
        }
    }

    #[test]
    fn the_digest_is_over_the_paths_and_tells_them_apart() {
        let of = |paths: &[&str], size| {
            digest(
                &paths
                    .iter()
                    .map(|path| Found {
                        path: (*path).to_owned(),
                        size_bytes: size,
                    })
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(of(&["a", "b"], 1), of(&["a", "b"], 2));
        assert_ne!(of(&["a", "b"], 1), of(&["ab"], 1));
        assert_ne!(of(&["a"], 1), of(&["a", "b"], 1));
    }
}
