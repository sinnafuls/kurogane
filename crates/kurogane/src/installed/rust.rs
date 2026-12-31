//! uMod's plugins on a server of the game Rust: the `.cs` files of Oxide or Carbon, as
//! `docs/api/rust.md` describes. Both load a file as soon as it changes, so nothing here stops
//! a server.

use std::collections::HashMap;

use kurogane_core::content::{ContentVersion, Source, SourceProblem};
use kurogane_db::{
    DbError,
    installed::{self as db, ContentRow, PluginFile},
    servers::ServerRow,
};
use kurogane_proto::v1;
use time::OffsetDateTime;
use uuid::Uuid;

use super::{
    Chosen, DISABLED, Details, Hint, Resolved, WantedContent, hashes, hex, ms_of, name_of, on_disk,
    refused, time_of,
};
use crate::{
    AppState, Problem,
    api::servers::tools,
    changes::{Plan, files::FileStep},
    content::{self, Plugin},
};

/// How much of a file is read to find its `[Info]` line.
const HEAD: u32 = 64 * 1024;

fn is_plugin(name: &str) -> bool {
    let name = name.strip_suffix(DISABLED).unwrap_or(name);
    name.len() > 3 && name.ends_with(".cs")
}

/// The name uMod would know the file at this path by.
fn plugin_name(path: &str) -> &str {
    let name = name_of(path);
    name.strip_suffix(".cs").unwrap_or(name)
}

/// Where the plugins go: Carbon's folder when there is one, since it does not look into
/// Oxide's once it has started. None with neither.
async fn folder(state: &AppState, server_id: Uuid) -> Result<Option<&'static str>, Problem> {
    let root = tools::list(state, server_id, "").await?;
    let has = |name| {
        root.iter()
            .any(|entry| entry.name == name && tools::is_directory(entry))
    };
    Ok(if has("carbon") {
        Some("carbon/plugins")
    } else if has("oxide") {
        Some("oxide/plugins")
    } else {
        None
    })
}

/// The title and the version of `[Info("Title", "Author", "1.0.0")]`.
fn info(text: &str) -> (Option<String>, Option<String>) {
    let Some(start) = text.find("[Info(") else {
        return (None, None);
    };
    let mut arguments = Vec::new();
    let mut argument = String::new();
    let mut quoted = false;
    let mut chars = text[start + "[Info(".len()..].chars().take(1000);
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => argument.extend(chars.next()),
            ',' | ')' if !quoted => {
                arguments.push(std::mem::take(&mut argument).trim().to_owned());
                if c == ')' {
                    break;
                }
            }
            c => argument.push(c),
        }
    }
    let at = |index: usize, most: usize| {
        arguments
            .get(index)
            .map(|a| {
                a.chars()
                    .filter(|c| !c.is_control())
                    .take(most)
                    .collect::<String>()
            })
            .filter(|a| !a.is_empty())
    };
    (at(0, 100), at(2, 64))
}

/// The plugins that are there, after hashing those that are new or changed. uMod is not asked.
pub(super) async fn scan(
    state: &AppState,
    server: &ServerRow,
    hints: &[Hint],
) -> Result<Vec<ContentRow>, Problem> {
    let directory = folder(state, server.id).await?;
    let listed: HashMap<String, v1::FileEntry> = match directory {
        Some(directory) => tools::list(state, server.id, directory)
            .await?
            .into_iter()
            .filter(|entry| tools::is_file(entry) && is_plugin(&entry.name))
            .map(|entry| (entry.name.clone(), entry))
            .collect(),
        None => HashMap::new(),
    };
    let directory = directory.unwrap_or_default();
    let mut stored: HashMap<String, ContentRow> = db::list(&state.db, server.id)
        .await?
        .into_iter()
        .map(|row| (row.path.clone(), row))
        .collect();
    let ids: Vec<Uuid> = stored.values().map(|row| row.id).collect();
    let files = db::plugin_files(&state.db, &ids).await?;

    let mut rows = Vec::new();
    let mut known = Vec::new();
    let mut new = Vec::new();
    for (name, entry) in &listed {
        let enabled = !name.ends_with(DISABLED);
        let plain = name.strip_suffix(DISABLED).unwrap_or(name);
        // A file beside its disabled self: the enabled one counts.
        if !enabled && listed.contains_key(plain) {
            continue;
        }
        let path = format!("{directory}/{plain}");
        let same = stored.get(&path).is_some_and(|row| {
            i64::try_from(entry.size_bytes) == Ok(row.size_bytes)
                && entry.modified_at_ms == ms_of(row.modified_at)
                && row.enabled == enabled
                && files.contains_key(&row.id)
        });
        if same && !hints.iter().any(|hint| hint.path == path) {
            known.push(v1::KnownFile {
                name: name.clone(),
                size_bytes: entry.size_bytes,
                modified_at_ms: entry.modified_at_ms,
            });
            rows.extend(stored.remove(&path));
        } else {
            new.push((name.clone(), path, enabled));
        }
    }

    if !new.is_empty() {
        let hashed: HashMap<String, v1::FileHash> = hashes(state, server.id, directory, known)
            .await?
            .into_iter()
            .map(|hash| (hash.name.clone(), hash))
            .collect();
        let paths = new
            .iter()
            .map(|(name, ..)| format!("{directory}/{name}"))
            .collect();
        let heads = tools::read(state, server.id, paths, HEAD, false).await?;
        for (name, path, enabled) in new {
            // One that went or could not be hashed is found the next time.
            let Some(hash) = hashed
                .get(&name)
                .filter(|hash| hash.sha1.len() == 20 && hash.sha512.len() == 64)
            else {
                continue;
            };
            let (title, version) = heads
                .get(&format!("{directory}/{name}"))
                .map_or((None, None), |file| {
                    info(&String::from_utf8_lossy(&file.data))
                });
            let old = stored.remove(&path);
            let hint = hints.iter().find(|hint| hint.path == path);
            let row = ContentRow {
                id: old.as_ref().map_or_else(Uuid::now_v7, |row| row.id),
                files: Vec::new(),
                size_bytes: i64::try_from(hash.size_bytes).unwrap_or(i64::MAX),
                modified_at: time_of(hash.modified_at_ms),
                sha512: hash.sha512.to_vec(),
                enabled,
                pinned: old.as_ref().is_some_and(|row| row.pinned),
                source: hint
                    .map(|_| Source::Umod.as_str().to_owned())
                    .or_else(|| old.as_ref().and_then(|row| row.source.clone())),
                project_id: hint
                    .map(|hint| hint.project_id.clone())
                    .or_else(|| old.as_ref().and_then(|row| row.project_id.clone())),
                version_id: version,
                installed_at: old
                    .as_ref()
                    .filter(|row| row.sha512 == hash.sha512[..])
                    .map_or_else(OffsetDateTime::now_utc, |row| row.installed_at),
                path,
            };
            db::put(&state.db, server.id, &row).await?;
            db::put_plugin_file(&state.db, row.id, &hash.sha1, title.as_deref()).await?;
            // The download of a file that was just installed was held to what uMod published.
            if let Some(hint) = hint {
                db::published(&state.db, row.id, &hint.project_id, &hash.sha1).await?;
            }
            rows.push(row);
        }
    }

    let gone: Vec<Uuid> = stored.into_values().map(|row| row.id).collect();
    if !gone.is_empty() {
        db::remove(&state.db, &gone, None).await?;
    }
    rows.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(rows)
}

fn published(file: &PluginFile, plugin: Option<&Plugin>) -> bool {
    file.published.contains(&file.sha1)
        || plugin.is_some_and(|plugin| plugin.sha1.as_deref() == Some(hex(&file.sha1).as_str()))
}

/// What uMod says of these. One it could not be asked about is named in the problems.
pub(super) async fn details(state: &AppState, rows: &[ContentRow]) -> Details {
    let mut details = Details::default();
    if let Err(error) = look_up(state, rows, &mut details).await {
        tracing::error!(%error, "could not look plugins up");
        details.problems.push(SourceProblem {
            source: Source::Umod,
            problem: "The panel could not look these plugins up.".to_owned(),
        });
    }
    details
}

async fn look_up(
    state: &AppState,
    rows: &[ContentRow],
    details: &mut Details,
) -> Result<(), DbError> {
    let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
    let files = db::plugin_files(&state.db, &ids).await?;
    // Off: what is already known is still shown.
    let mut session = content::open(state, Source::Umod).await.ok();
    for row in rows {
        let Some(file) = files.get(&row.id) else {
            continue;
        };
        let name = plugin_name(&row.path);
        if let Some(title) = &file.title {
            details.titles.insert(row.id, title.clone());
        }
        let mut plugin = None;
        if let Some(umod) = &session {
            let answer = umod.plugin(name, file.title.as_deref()).await;
            match answer {
                Ok(found) => plugin = found,
                // Asking about each of the others would only wait for the same answer.
                Err(fault) => {
                    details.problems.push(SourceProblem {
                        source: Source::Umod,
                        problem: fault.say(Source::Umod),
                    });
                    session = None;
                }
            }
        }
        let ours = plugin.is_some() || row.source.as_deref() == Some("umod");
        if ours && !published(file, plugin.as_ref()) {
            details.edited.insert(row.id);
        }
        // The version of the file, by its own word.
        let installed = row.version_id.clone();
        let Some(plugin) = plugin else {
            if let Some(version) = installed {
                details.own.insert(row.id, version);
            }
            continue;
        };
        let newest = plugin.newest().info;
        let same = plugin.sha1.as_deref() == Some(hex(&file.sha1).as_str());
        if same {
            db::published(&state.db, row.id, &plugin.name, &file.sha1).await?;
        } else if row.source.is_none() {
            db::of_umod(&state.db, row.id, &plugin.name).await?;
        }
        details.plugins.insert(row.id, plugin.name.clone());
        details.titles.insert(row.id, plugin.title.clone());
        let version = if same {
            Some(newest.name.clone())
        } else {
            installed
        };
        if !same
            && plugin.sha1.is_some()
            && version
                .as_ref()
                .is_some_and(|version| *version != plugin.version)
        {
            details.updates.insert(row.id, newest.clone());
        }
        if let Some(name) = version {
            details
                .versions
                .insert(row.id, ContentVersion { name, ..newest });
        }
    }
    Ok(())
}

/// What installing `wanted` would bring. uMod names no dependencies.
pub(super) async fn resolve(
    state: &AppState,
    server: &ServerRow,
    installed: &[ContentRow],
    wanted: &[WantedContent],
) -> Result<Resolved, Problem> {
    if folder(state, server.id).await?.is_none() {
        return Err(refused(
            "Oxide or Carbon has to be installed first: the server has neither folder.",
        ));
    }
    let ids: Vec<Uuid> = installed.iter().map(|row| row.id).collect();
    let files = db::plugin_files(&state.db, &ids).await?;
    let mut resolved = Resolved {
        items: Vec::new(),
        client_only: Vec::new(),
        conflicts: Vec::new(),
    };
    for item in wanted {
        if item.source != Source::Umod {
            return Err(refused("This source has nothing this server can load."));
        }
        let name = &item.project_id;
        if !content::is_name(name) {
            return Err(refused("That is not the name of a plugin."));
        }
        if resolved
            .items
            .iter()
            .any(|chosen| chosen.version.info.project_id == *name)
        {
            continue;
        }
        let there = installed
            .iter()
            .find(|row| plugin_name(&row.path).eq_ignore_ascii_case(name));
        let file = there.and_then(|row| files.get(&row.id));
        let session = content::open(state, Source::Umod).await?;
        let plugin = session
            .plugin(name, file.and_then(|file| file.title.as_deref()))
            .await
            .map_err(|fault| fault.problem(Source::Umod))?
            .ok_or_else(|| refused(format!("uMod has no plugin {name} to give.")))?;
        let version = plugin.newest();
        if item
            .version_id
            .as_ref()
            .is_some_and(|id| *id != version.info.id)
        {
            return Err(refused(
                "uMod gives only the newest version, which has changed meanwhile. Try again.",
            ));
        }
        if version.download("x").is_none() {
            return Err(refused(format!(
                "{} cannot be downloaded: uMod publishes no checksum for it.",
                plugin.title
            )));
        }
        // The very file is there already.
        if file.is_some_and(|file| plugin.sha1.as_deref() == Some(hex(&file.sha1).as_str())) {
            continue;
        }
        let edited = there.is_some() && !file.is_some_and(|file| published(file, Some(&plugin)));
        resolved.items.push(Chosen {
            version,
            title: plugin.title,
            dependency: false,
            replaces: there.cloned(),
            edited,
        });
    }
    Ok(resolved)
}

pub(super) async fn steps(
    state: &AppState,
    server: &ServerRow,
    items: &[Chosen],
) -> Result<(Plan, Vec<Hint>), Problem> {
    let directory = folder(state, server.id)
        .await?
        .ok_or_else(|| refused("Oxide or Carbon has to be installed first."))?;
    let mut removed = Vec::new();
    let mut downloads = Vec::new();
    let mut hints = Vec::new();
    for item in items {
        let info = &item.version.info;
        let path = format!("{directory}/{}.cs", info.project_id);
        let enabled = item.replaces.as_ref().is_none_or(|row| row.enabled);
        let file = on_disk(&path, enabled);
        if let Some(old) = &item.replaces {
            let old = on_disk(&old.path, old.enabled);
            if old != file {
                removed.push(old);
            }
        }
        let download = item
            .version
            .download(&file)
            .ok_or_else(|| refused(format!("{} cannot be downloaded.", item.title)))?;
        downloads.push(FileStep::Download(download));
        hints.push(Hint {
            path,
            source: Source::Umod,
            project_id: info.project_id.clone(),
            version_id: info.id.clone(),
            files: Vec::new(),
        });
    }
    let mut files = Vec::new();
    if !removed.is_empty() {
        files.push(FileStep::Remove { paths: removed });
    }
    files.extend(downloads);
    let plan = Plan {
        files,
        keep_running: true,
        ..Plan::default()
    };
    Ok((plan, hints))
}

#[cfg(test)]
mod tests {
    use super::{info, is_plugin};

    #[test]
    fn the_info_line_gives_title_and_version() {
        let text = "namespace Oxide.Plugins\n{\n    [Info(\"Admin, \\\"Hammer\\\")\", \"ann\", \"1.2.3\")]\n";
        let (title, version) = info(text);
        assert_eq!(title.as_deref(), Some("Admin, \"Hammer\")"));
        assert_eq!(version.as_deref(), Some("1.2.3"));
        assert_eq!(info("class X {}"), (None, None));
        assert_eq!(info("[Info(\"Only"), (None, None));
        assert!(is_plugin("A.cs") && is_plugin("A.cs.disabled"));
        assert!(!is_plugin(".cs") && !is_plugin("A.json"));
    }
}
