//! Palworld's mods: paks, and Lua mods for UE4SS with their `mods.txt`.

use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};

use kurogane_db::{
    installed::{self as db, ContentRow},
    servers::ServerRow,
};
use kurogane_proto::v1::{self, file_request::Operation};
use time::OffsetDateTime;
use uuid::Uuid;

use super::{Chosen, DISABLED, Hint, name_of, on_disk, refused, time_of};
use crate::{
    AppState, Problem,
    api::servers::tools,
    changes::{self, Plan, files::FileStep},
    content::pack,
};

const PAKS: &str = "Pal/Content/Paks";
const PAK_FOLDERS: [&str; 2] = ["~mods", "LogicMods"];
const WIN64: &str = "Pal/Binaries/Win64";
const LUA: &str = "Pal/Binaries/Win64/ue4ss/Mods";
pub(crate) const MODS_TXT: &str = "Pal/Binaries/Win64/ue4ss/Mods/mods.txt";
const PAK_ENDS: [&str; 3] = [".pak", ".ucas", ".utoc"];
/// What comes with UE4SS, which is never listed or removed.
const BUILT_IN: [&str; 11] = [
    "shared",
    "ActorDumperMod",
    "BPML_GenericFunctions",
    "BPModLoaderMod",
    "CheatManagerEnablerMod",
    "ConsoleCommandsMod",
    "ConsoleEnablerMod",
    "Keybinds",
    "LineTraceMod",
    "SplitScreenMod",
    "jsbLuaProfilerMod",
];
const MOST_FILES: usize = 2000;
const MOST_UNPACKED: u64 = 2 * 1024 * 1024 * 1024;

fn built_in(name: &str) -> bool {
    BUILT_IN.iter().any(|b| b.eq_ignore_ascii_case(name))
}

fn is_lua(path: &str) -> bool {
    path.strip_prefix(LUA)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// What `mods.txt` says of a mod.
fn named(line: &str) -> Option<(&str, bool)> {
    let line = line.trim();
    if line.starts_with(';') {
        return None;
    }
    let (name, on) = line.split_once(':')?;
    Some((name.trim(), on.trim() == "1"))
}

/// `mods.txt` with `name` turned on or off, or without it, everything else as it was.
fn set_mod(text: &str, name: &str, on: Option<bool>) -> String {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let line = |on: bool| format!("{name} : {}", u8::from(on));
    let found = lines
        .iter()
        .position(|l| named(l).is_some_and(|(n, _)| n.eq_ignore_ascii_case(name)));
    match (found, on) {
        (Some(at), Some(on)) => lines[at] = line(on),
        (Some(at), None) => {
            lines.remove(at);
        }
        (None, Some(on)) => {
            // UE4SS wants Keybinds, with the comment above it, to stay last.
            let mut at = lines
                .iter()
                .position(|l| named(l).is_some_and(|(n, _)| n == "Keybinds"))
                .unwrap_or(lines.len());
            while at > 0 && (lines[at - 1].trim().is_empty() || lines[at - 1].starts_with(';')) {
                at -= 1;
            }
            lines.insert(at, line(on));
        }
        (None, None) => {}
    }
    let mut out = lines.join(newline);
    out.push_str(newline);
    out
}

async fn mods_txt(state: &AppState, server_id: Uuid) -> Result<String, Problem> {
    let text = tools::text(state, server_id, MODS_TXT, 256 * 1024).await?;
    Ok(text.map_or_else(String::new, |t| t.text))
}

pub(super) async fn scan(
    state: &AppState,
    server: &ServerRow,
    hints: &[Hint],
) -> Result<Vec<ContentRow>, Problem> {
    // Every item with its files, whether it is on, and its size and time.
    let mut found: Vec<(String, Vec<String>, bool, u64, i64)> = Vec::new();
    for folder in PAK_FOLDERS {
        let directory = format!("{PAKS}/{folder}");
        // By name without ending: whether on, and the files.
        let mut groups: BTreeMap<String, Vec<v1::FileEntry>> = BTreeMap::new();
        for entry in tools::list(state, server.id, &directory).await? {
            if !tools::is_file(&entry) {
                continue;
            }
            let name = entry.name.strip_suffix(DISABLED).unwrap_or(&entry.name);
            if let Some(stem) = PAK_ENDS.iter().find_map(|end| name.strip_suffix(end)) {
                groups.entry(stem.to_owned()).or_default().push(entry);
            }
        }
        for (stem, entries) in groups {
            let pak = format!("{stem}.pak");
            let Some(main) = entries
                .iter()
                .find(|e| e.name.strip_suffix(DISABLED).unwrap_or(&e.name) == pak)
            else {
                continue;
            };
            let files = entries
                .iter()
                .map(|e| {
                    let name = e.name.strip_suffix(DISABLED).unwrap_or(&e.name);
                    format!("{directory}/{name}")
                })
                .collect();
            found.push((
                format!("{directory}/{pak}"),
                files,
                !main.name.ends_with(DISABLED),
                entries.iter().map(|e| e.size_bytes).sum(),
                main.modified_at_ms,
            ));
        }
    }
    let folders: Vec<String> = tools::list(state, server.id, LUA)
        .await?
        .into_iter()
        .filter(|e| tools::is_directory(e) && !built_in(&e.name))
        .map(|e| format!("{LUA}/{}", e.name))
        .collect();
    if !folders.is_empty() {
        let text = mods_txt(state, server.id).await?;
        let forced = folders.iter().map(|f| format!("{f}/enabled.txt")).collect();
        let forced = tools::read(state, server.id, forced, 1, false).await?;
        let sizes = tools::measure(state, server.id, &folders).await?;
        for folder in folders {
            let name = name_of(&folder);
            let on = forced.contains_key(&format!("{folder}/enabled.txt"))
                || text
                    .lines()
                    .filter_map(named)
                    .any(|(n, on)| on && n.eq_ignore_ascii_case(name));
            let (size, at) = sizes
                .get(&folder)
                .map_or((0, 0), |s| (s.size_bytes, s.modified_at_ms));
            found.push((folder, Vec::new(), on, size, at));
        }
    }

    let mut stored: HashMap<String, ContentRow> = db::list(&state.db, server.id)
        .await?
        .into_iter()
        .map(|row| (row.path.clone(), row))
        .collect();
    let mut rows = Vec::new();
    for (path, files, enabled, size, at) in found {
        let old = stored.remove(&path);
        let hint = hints.iter().find(|h| h.path == path);
        let size = i64::try_from(size).unwrap_or(i64::MAX);
        let same = old.as_ref().is_some_and(|row| {
            row.size_bytes == size && row.enabled == enabled && row.files == files
        });
        let origin = |f: fn(&Hint) -> String, o: fn(&ContentRow) -> Option<String>| {
            hint.map(f).or_else(|| old.as_ref().and_then(o))
        };
        let row = ContentRow {
            id: old.as_ref().map_or_else(Uuid::now_v7, |row| row.id),
            files,
            size_bytes: size,
            modified_at: time_of(at),
            // Nothing knows a pak or a folder by its hash.
            sha512: vec![0; 64],
            enabled,
            pinned: old.as_ref().is_some_and(|row| row.pinned),
            source: origin(|h| h.source.as_str().to_owned(), |r| r.source.clone()),
            project_id: origin(|h| h.project_id.clone(), |r| r.project_id.clone()),
            version_id: origin(|h| h.version_id.clone(), |r| r.version_id.clone()),
            installed_at: old
                .as_ref()
                .filter(|_| hint.is_none())
                .map_or_else(OffsetDateTime::now_utc, |row| row.installed_at),
            path,
        };
        if !same || hint.is_some() {
            db::put(&state.db, server.id, &row).await?;
        }
        rows.push(row);
    }
    let gone: Vec<Uuid> = stored.into_values().map(|row| row.id).collect();
    if !gone.is_empty() {
        db::remove(&state.db, &gone, None).await?;
    }
    rows.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(rows)
}

/// The files of a Palworld item, as they are on the disk.
fn files_of(row: &ContentRow) -> Vec<String> {
    if is_lua(&row.path) {
        vec![row.path.clone()]
    } else {
        row.files.iter().map(|f| on_disk(f, row.enabled)).collect()
    }
}

async fn write_mods_txt(state: &AppState, server: &ServerRow, text: &str) -> Result<(), Problem> {
    let spool = changes::spool(state, Uuid::now_v7());
    std::fs::create_dir_all(&spool).map_err(disk)?;
    let from = spool.join("mods.txt");
    std::fs::write(&from, text).map_err(disk)?;
    let sent = changes::send_file(state, server.id, None, MODS_TXT, &from).await;
    let _ = std::fs::remove_dir_all(&spool);
    sent?;
    Ok(())
}

pub(crate) async fn set_enabled(
    state: &AppState,
    server: &ServerRow,
    row: &ContentRow,
    enabled: bool,
) -> Result<(), Problem> {
    if is_lua(&row.path) {
        let name = name_of(&row.path);
        let text = mods_txt(state, server.id).await?;
        if !enabled {
            let forced = format!("{}/enabled.txt", row.path);
            tools::remove(state, server.id, vec![forced], false).await?;
        }
        return write_mods_txt(state, server, &set_mod(&text, name, Some(enabled))).await;
    }
    for file in &row.files {
        let operation = Operation::Rename(v1::RenameFile {
            from: on_disk(file, row.enabled),
            to: on_disk(file, enabled),
        });
        tools::ask(state, server.id, operation).await?;
    }
    Ok(())
}

pub(crate) async fn remove(
    state: &AppState,
    server: &ServerRow,
    row: &ContentRow,
) -> Result<(), Problem> {
    tools::remove(state, server.id, files_of(row), false).await?;
    if is_lua(&row.path) {
        let text = mods_txt(state, server.id).await?;
        let new = set_mod(&text, name_of(&row.path), None);
        write_mods_txt(state, server, &new).await?;
    }
    Ok(())
}

fn disk(error: std::io::Error) -> Problem {
    Problem::internal(&anyhow::Error::new(error))
}

/// One file of a mod, taken out of its archive.
struct Unpacked {
    path: String,
    from: PathBuf,
}

/// Where the entries of an archive go. `Err` says why it cannot be installed.
fn places(names: &[String], stem: &str) -> Result<Vec<(usize, String)>, String> {
    // The folders that hold `Scripts/main.lua`, each one Lua mod.
    let mut roots: Vec<&str> = names
        .iter()
        .filter_map(|name| {
            let cut = name.len().checked_sub("Scripts/main.lua".len())?;
            let tail = name.get(cut..)?;
            let root = &name[..cut];
            (tail.eq_ignore_ascii_case("Scripts/main.lua")
                && (root.is_empty() || root.ends_with('/')))
            .then_some(root)
        })
        .collect();
    roots.sort_unstable();
    let mut placed = Vec::new();
    for (index, name) in names.iter().enumerate() {
        if let Some(root) = roots.iter().find(|root| name.starts_with(**root)) {
            let folder = root.trim_end_matches('/');
            let folder = if folder.is_empty() {
                stem
            } else {
                name_of(folder)
            };
            if built_in(folder) || pack::safe_path(folder).is_none() || folder.contains('/') {
                return Err(format!("A mod may not be called {folder}."));
            }
            placed.push((index, format!("{LUA}/{folder}/{}", &name[root.len()..])));
        } else if PAK_ENDS.iter().any(|end| name.ends_with(end)) {
            let logic = name
                .split('/')
                .any(|part| part.eq_ignore_ascii_case("LogicMods"));
            let folder = PAK_FOLDERS[usize::from(logic)];
            placed.push((index, format!("{PAKS}/{folder}/{}", name_of(name))));
        }
    }
    if placed.is_empty() {
        return Err("There is no pak and no Lua mod in it.".to_owned());
    }
    Ok(placed)
}

/// Takes what belongs on the server out of a downloaded archive. Blocking.
fn unpack(archive: &Path, stem: &str, to: &Path) -> Result<Vec<Unpacked>, Problem> {
    let unreadable = || refused("The archive cannot be read.");
    let file = File::open(archive).map_err(disk)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|_| refused("Only zip archives and paks can be installed."))?;
    if zip.len() > MOST_FILES {
        return Err(refused("The archive has too many files."));
    }
    let mut names = Vec::new();
    let mut indexes = Vec::new();
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index).map_err(|_| unreadable())?;
        if entry.is_dir() || entry.is_symlink() {
            continue;
        }
        let name = entry.name().map_err(|_| unreadable())?.replace('\\', "/");
        let name = pack::safe_path(&name).ok_or_else(|| refused("The archive has a bad path."))?;
        names.push(name.to_owned());
        indexes.push(index);
    }
    let mut out = Vec::new();
    let mut total = 0;
    for (at, path) in places(&names, stem).map_err(refused)? {
        let entry = zip.by_index(indexes[at]).map_err(|_| unreadable())?;
        let from = to.with_extension(format!("{at}"));
        let mut file = File::create(&from).map_err(disk)?;
        let mut entry = entry.take(MOST_UNPACKED - total + 1);
        total += std::io::copy(&mut entry, &mut file).map_err(|_| unreadable())?;
        file.flush().map_err(disk)?;
        if total > MOST_UNPACKED {
            return Err(refused("The archive is too large."));
        }
        out.push(Unpacked { path, from });
    }
    Ok(out)
}

/// The steps that put these in place, from `spool`.
pub(super) async fn steps(
    state: &AppState,
    server: &ServerRow,
    items: &[Chosen],
    spool: &Path,
) -> Result<(Plan, Vec<Hint>), Problem> {
    std::fs::create_dir_all(spool).map_err(disk)?;
    let ue4ss = tools::list(state, server.id, WIN64)
        .await?
        .iter()
        .any(|e| tools::is_directory(e) && e.name == "ue4ss");
    let there = db::list(&state.db, server.id).await?;
    let mut removed = Vec::new();
    let mut uploads = Vec::new();
    let mut hints = Vec::new();
    let mut lua: Vec<(String, bool)> = Vec::new();
    for (number, item) in items.iter().enumerate() {
        let info = &item.version.info;
        let file_name = info
            .file_name
            .as_deref()
            .filter(|n| pack::safe_path(n).is_some_and(|n| !n.contains('/')))
            .ok_or_else(|| refused(format!("{} has no usable file name.", item.title)))?;
        let download = item
            .version
            .download(file_name)
            .ok_or_else(|| refused(format!("{} cannot be downloaded.", item.title)))?;
        let archive = spool.join(format!("{number}.download"));
        changes::fetch_to(state, &download, &archive).await?;
        let files = if file_name.ends_with(".pak") {
            vec![Unpacked {
                path: format!("{PAKS}/{}/{file_name}", PAK_FOLDERS[0]),
                from: archive,
            }]
        } else {
            let stem = file_name
                .rsplit_once('.')
                .map_or(file_name, |(stem, _)| stem);
            let (stem, to) = (stem.to_owned(), spool.join(format!("{number}")));
            tokio::task::spawn_blocking(move || unpack(&archive, &stem, &to))
                .await
                .map_err(|e| Problem::internal(&e))??
        };
        let was_on = item.replaces.as_ref().is_none_or(|row| row.enabled);
        if let Some(old) = &item.replaces {
            removed.extend(files_of(old));
        }
        // What the item is made of, by the path it is listed under.
        let mut listed: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for unpacked in files {
            let path = unpacked.path;
            if let Some(rest) = path.strip_prefix(&format!("{LUA}/")) {
                if !ue4ss {
                    return Err(refused(format!(
                        "{} is a Lua mod: the server needs UE4SS first.",
                        item.title
                    )));
                }
                let folder = rest.split('/').next().unwrap_or_default();
                listed.entry(format!("{LUA}/{folder}")).or_default();
                if !lua.iter().any(|(name, _)| name == folder) {
                    lua.push((folder.to_owned(), was_on));
                }
            } else if let Some(stem) = PAK_ENDS.iter().find_map(|end| path.strip_suffix(end)) {
                listed
                    .entry(format!("{stem}.pak"))
                    .or_default()
                    .push(path.clone());
            }
            let name = unpacked
                .from
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned();
            let path = if is_lua(&path) {
                path
            } else {
                on_disk(&path, was_on)
            };
            uploads.push(FileStep::Upload { name, path });
        }
        // What another item has is only replaced by removing that one first.
        let replaced = item.replaces.as_ref().map(|row| row.id);
        if let Some(path) = listed.keys().find(|path| {
            there
                .iter()
                .any(|r| r.path == **path && Some(r.id) != replaced)
        }) {
            return Err(refused(format!(
                "{} is already there: remove it first.",
                name_of(path)
            )));
        }
        hints.extend(listed.into_iter().map(|(path, files)| Hint {
            path,
            files,
            source: info.source,
            project_id: info.project_id.clone(),
            version_id: info.id.clone(),
        }));
    }
    let mut files = Vec::new();
    if !removed.is_empty() {
        files.push(FileStep::Remove { paths: removed });
    }
    files.extend(uploads);
    if !lua.is_empty() {
        let mut text = mods_txt(state, server.id).await?;
        for (name, on) in lua {
            text = set_mod(&text, &name, Some(on));
        }
        std::fs::write(spool.join("mods.txt"), text).map_err(disk)?;
        files.push(FileStep::Upload {
            name: "mods.txt".to_owned(),
            path: MODS_TXT.to_owned(),
        });
    }
    let plan = Plan {
        files,
        ..Plan::default()
    };
    Ok((plan, hints))
}

#[cfg(test)]
mod tests {
    use super::{places, set_mod};

    #[test]
    fn mods_txt_keeps_its_order_and_comments() {
        let text = "; top\r\nA : 1\r\n\r\n; keys\r\nKeybinds : 1\r\n";
        assert_eq!(
            set_mod(text, "A", Some(false)),
            "; top\r\nA : 0\r\n\r\n; keys\r\nKeybinds : 1\r\n"
        );
        assert_eq!(
            set_mod(text, "B", Some(true)),
            "; top\r\nA : 1\r\nB : 1\r\n\r\n; keys\r\nKeybinds : 1\r\n"
        );
        assert_eq!(
            set_mod(text, "A", None),
            "; top\r\n\r\n; keys\r\nKeybinds : 1\r\n"
        );
    }

    #[test]
    fn an_archive_is_laid_out_by_what_it_holds() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let placed = places(
            &names(&[
                "x/Fly/Scripts/main.lua",
                "x/Fly/config.lua",
                "a.pak",
                "Paks/LogicMods/b.pak",
                "readme.txt",
            ]),
            "x",
        )
        .expect("placed");
        let paths: Vec<&str> = placed.iter().map(|(_, p)| p.as_str()).collect();
        assert_eq!(
            paths,
            [
                "Pal/Binaries/Win64/ue4ss/Mods/Fly/Scripts/main.lua",
                "Pal/Binaries/Win64/ue4ss/Mods/Fly/config.lua",
                "Pal/Content/Paks/~mods/a.pak",
                "Pal/Content/Paks/LogicMods/b.pak",
            ]
        );
        assert!(places(&names(&["Keybinds/Scripts/main.lua"]), "x").is_err());
    }
}
