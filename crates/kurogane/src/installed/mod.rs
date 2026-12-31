//! The mods and plugins in a server's files, and what installing more of them comes to, as
//! `docs/api/content.md` describes them.

pub(crate) mod pack;
pub(crate) mod palworld;
mod rust;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
};

use kurogane_core::content::{
    ContentKind, ContentVersion, DependencyKind, InstalledContent, InstalledItem, Loader,
    PlanConflict, PlanItem, ReleaseChannel, Side, Source, SourceProblem, WantedContent,
};
use kurogane_db::{
    installed::{self as db, ContentRow},
    servers::ServerRow,
};
use kurogane_proto::v1::{self, file_request::Operation};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    AppState, Problem,
    api::servers::{takes, tools},
    changes::{Plan, Record, files::FileStep},
    content::{self, Fit, Kind, Version},
};

/// The most that one plan brings in, dependencies included, and how deep it goes.
const MOST_PLANNED: usize = 200;
const DEEPEST: usize = 50;
/// The most files a server may have after something was installed.
pub(crate) const MOST_ENTRIES: usize = 100_000;

/// What a server can load.
#[derive(Clone, Debug)]
pub(crate) struct Takes {
    pub kind: Kind,
    pub loader: Option<Loader>,
    pub minecraft: Option<String>,
}

impl Takes {
    pub(crate) fn fit(&self) -> Fit<'_> {
        Fit {
            kind: self.kind,
            loader: self.loader,
            game_version: self.minecraft.as_deref(),
        }
    }

    fn content_kind(&self) -> ContentKind {
        match self.kind {
            Kind::Plugins | Kind::Rust => ContentKind::Plugins,
            Kind::Palworld => ContentKind::Palworld,
            Kind::Mods | Kind::Modpacks => ContentKind::Mods,
        }
    }
}

pub(crate) fn directory_of(kind: Kind) -> &'static str {
    if kind == Kind::Plugins {
        "plugins"
    } else {
        "mods"
    }
}

/// Where a file that was installed came from.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Hint {
    pub path: String,
    pub source: Source,
    pub project_id: String,
    pub version_id: String,
    /// The mod's files, when there are several.
    #[serde(default)]
    pub files: Vec<String>,
}

pub(crate) const DISABLED: &str = ".disabled";

fn is_jar(name: &str) -> bool {
    let name = name.strip_suffix(DISABLED).unwrap_or(name);
    name.len() > 4 && name.to_ascii_lowercase().ends_with(".jar")
}

/// The name of a path's last part.
pub(crate) fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub(crate) fn on_disk(path: &str, enabled: bool) -> String {
    if enabled {
        path.to_owned()
    } else {
        format!("{path}{DISABLED}")
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn time_of(ms: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

pub(crate) fn ms_of(at: OffsetDateTime) -> i64 {
    i64::try_from(at.unix_timestamp_nanos() / 1_000_000).unwrap_or_default()
}

/// The hashes of the files of a directory that are not among `known`.
pub(crate) async fn hashes(
    state: &AppState,
    server_id: Uuid,
    directory: &str,
    known: Vec<v1::KnownFile>,
) -> Result<Vec<v1::FileHash>, Problem> {
    let operation = Operation::Hash(v1::HashFiles {
        directory: directory.to_owned(),
        known,
    });
    let answer = state
        .hub
        .file(server_id, operation)
        .await
        .map_err(crate::api::servers::unanswered)?;
    if matches!(
        v1::FileOutcome::try_from(answer.outcome),
        Ok(v1::FileOutcome::NotFound | v1::FileOutcome::WrongKind)
    ) {
        return Ok(Vec::new());
    }
    crate::api::servers::outcome(answer.outcome, &answer.detail)?;
    Ok(answer.hashes)
}

/// The mods or plugins that are there, after bringing what is stored up to date: files that
/// are new or changed are hashed and the sources are asked what they are, unless `hints`
/// say it.
pub(crate) async fn scan(
    state: &AppState,
    server: &ServerRow,
    kind: Kind,
    hints: &[Hint],
) -> Result<Vec<ContentRow>, Problem> {
    match kind {
        Kind::Palworld => return palworld::scan(state, server, hints).await,
        Kind::Rust => return rust::scan(state, server, hints).await,
        _ => {}
    }
    let directory = directory_of(kind);
    let listed: HashMap<String, v1::FileEntry> = tools::list(state, server.id, directory)
        .await?
        .into_iter()
        .filter(|entry| tools::is_file(entry) && is_jar(&entry.name))
        .map(|entry| (entry.name.clone(), entry))
        .collect();
    let stored = db::list(&state.db, server.id).await?;
    let mut kept = HashMap::new();
    let mut gone = Vec::new();
    for row in stored {
        let path = on_disk(&row.path, row.enabled);
        let name = path
            .strip_prefix(directory)
            .and_then(|p| p.strip_prefix('/'));
        let entry = name.and_then(|name| listed.get(name));
        match entry {
            Some(entry)
                if i64::try_from(entry.size_bytes) == Ok(row.size_bytes)
                    && entry.modified_at_ms == ms_of(row.modified_at) =>
            {
                kept.insert(row.path.clone(), row);
            }
            Some(_) => {
                kept.entry(row.path.clone()).or_insert_with(|| ContentRow {
                    modified_at: OffsetDateTime::UNIX_EPOCH,
                    ..row
                });
            }
            None => gone.push(row),
        }
    }
    let known: Vec<v1::KnownFile> = kept
        .values()
        .filter(|row| row.modified_at != OffsetDateTime::UNIX_EPOCH)
        .filter(|row| !hints.iter().any(|h| h.path == row.path))
        .map(|row| v1::KnownFile {
            name: name_of(&on_disk(&row.path, row.enabled)).to_owned(),
            size_bytes: u64::try_from(row.size_bytes).unwrap_or_default(),
            modified_at_ms: ms_of(row.modified_at),
        })
        .collect();
    let new: Vec<v1::FileHash> = hashes(state, server.id, directory, known)
        .await?
        .into_iter()
        .filter(|hash| listed.contains_key(&hash.name) && hash.sha512.len() == 64)
        .collect();
    let (found, sure) = identify(state, kind, &new).await;
    for hash in &new {
        let enabled = !hash.name.ends_with(DISABLED);
        let name = hash.name.strip_suffix(DISABLED).unwrap_or(&hash.name);
        let path = format!("{directory}/{name}");
        // A file beside its disabled self: the enabled one counts.
        if !enabled && listed.contains_key(name) {
            continue;
        }
        let old = kept
            .get(&path)
            .or_else(|| gone.iter().find(|row| row.sha512 == hash.sha512));
        let hint = hints.iter().find(|h| h.path == path);
        let origin = hint
            .map(|h| (h.source, h.project_id.clone(), h.version_id.clone()))
            .or_else(|| {
                found
                    .get(&hash.name)
                    .map(|v| (v.source, v.project_id.clone(), v.id.clone()))
            })
            .or_else(|| {
                let old = old.filter(|row| row.sha512 == hash.sha512)?;
                Some((
                    Source::parse(old.source.as_deref()?)?,
                    old.project_id.clone()?,
                    old.version_id.clone()?,
                ))
            });
        let installed_at = old
            .filter(|row| row.sha512 == hash.sha512 && hint.is_none())
            .map_or_else(OffsetDateTime::now_utc, |row| row.installed_at);
        let row = ContentRow {
            id: old.map_or_else(Uuid::now_v7, |row| row.id),
            path: path.clone(),
            files: Vec::new(),
            size_bytes: i64::try_from(hash.size_bytes).unwrap_or(i64::MAX),
            // Without every source's answer it is asked about again next time.
            modified_at: if sure || origin.is_some() {
                time_of(hash.modified_at_ms)
            } else {
                OffsetDateTime::UNIX_EPOCH
            },
            sha512: hash.sha512.to_vec(),
            enabled,
            pinned: old.is_some_and(|row| row.pinned),
            source: origin
                .as_ref()
                .map(|(source, ..)| source.as_str().to_owned()),
            project_id: origin.as_ref().map(|(_, project, _)| project.clone()),
            version_id: origin.map(|(.., version)| version),
            installed_at,
        };
        kept.insert(path, row);
    }
    store(state, server.id, kept, &new, directory).await
}

/// Stores what `scan` found and drops what is gone.
async fn store(
    state: &AppState,
    server_id: Uuid,
    kept: HashMap<String, ContentRow>,
    new: &[v1::FileHash],
    directory: &str,
) -> Result<Vec<ContentRow>, Problem> {
    // A renamed file keeps its ID, so the row at its old path goes first.
    let there: HashSet<(Uuid, &str)> = kept
        .values()
        .map(|row| (row.id, row.path.as_str()))
        .collect();
    let gone: Vec<Uuid> = db::list(&state.db, server_id)
        .await?
        .into_iter()
        .filter(|row| !there.contains(&(row.id, row.path.as_str())))
        .map(|row| row.id)
        .collect();
    if !gone.is_empty() {
        db::remove(&state.db, &gone, None).await?;
    }
    let changed: HashSet<String> = new
        .iter()
        .map(|hash| {
            let name = hash.name.strip_suffix(DISABLED).unwrap_or(&hash.name);
            format!("{directory}/{name}")
        })
        .collect();
    let mut rows: Vec<ContentRow> = kept.into_values().collect();
    for row in &rows {
        if changed.contains(&row.path) {
            db::put(&state.db, server_id, row).await?;
        }
    }
    rows.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(rows)
}

/// Asks the sources what these files are, by name on disk. False when one did not answer.
async fn identify(
    state: &AppState,
    kind: Kind,
    files: &[v1::FileHash],
) -> (HashMap<String, ContentVersion>, bool) {
    let mut found = HashMap::new();
    let mut sure = true;
    for &source in kind.sources() {
        let left: Vec<&v1::FileHash> = files
            .iter()
            .filter(|file| !found.contains_key(&file.name))
            .collect();
        if left.is_empty() {
            break;
        }
        // One that is off or has no key is not asked.
        let Ok(session) = content::open(state, source).await else {
            continue;
        };
        let key = |file: &v1::FileHash| match source {
            Source::Modrinth => hex(&file.sha512),
            Source::Hangar => hex(&file.sha256),
            _ => file.fingerprint.to_string(),
        };
        let keys: Vec<String> = left.iter().map(|file| key(file)).collect();
        match session.by_hash(&keys).await {
            Ok(versions) => {
                for file in left {
                    if let Some(version) = versions.get(&key(file)) {
                        found.insert(file.name.clone(), version.info.clone());
                    }
                }
            }
            Err(_) => sure = false,
        }
    }
    (found, sure)
}

/// What the sources say of the installed items, by their IDs here.
#[derive(Default)]
pub(crate) struct Details {
    pub titles: HashMap<Uuid, String>,
    pub versions: HashMap<Uuid, ContentVersion>,
    /// A newer one that fits.
    pub updates: HashMap<Uuid, ContentVersion>,
    // What follows is of uMod's plugins only.
    /// Its name there, for those uMod has.
    pub plugins: HashMap<Uuid, String>,
    /// The version a file names, where uMod could not be asked.
    pub own: HashMap<Uuid, String>,
    /// Not known to be as published.
    pub edited: HashSet<Uuid>,
    pub problems: Vec<SourceProblem>,
}

fn newer(than: &ContentVersion, other: &ContentVersion) -> bool {
    other.id != than.id
        && !other.blocked
        && other.external_url.is_none()
        && match (other.published_at, than.published_at) {
            (Some(new), Some(old)) => new > old,
            _ => false,
        }
}

/// Asks the sources about what is installed. What one does not answer is left out.
pub(crate) async fn details(state: &AppState, takes: &Takes, rows: &[ContentRow]) -> Details {
    if takes.kind == Kind::Rust {
        return rust::details(state, rows).await;
    }
    let mut details = Details::default();
    for &source in takes.kind.sources() {
        let mine: Vec<&ContentRow> = rows
            .iter()
            .filter(|row| row.source.as_deref() == Some(source.as_str()))
            .collect();
        if mine.is_empty() {
            continue;
        }
        let Ok(session) = content::open(state, source).await else {
            continue;
        };
        let projects: Vec<String> = mine.iter().filter_map(|r| r.project_id.clone()).collect();
        let ids = |r: &ContentRow| Some((r.project_id.clone()?, r.version_id.clone()?));
        let titles = session.titles(&projects).await.unwrap_or_default();
        for row in &mine {
            if let Some(title) = row.project_id.as_ref().and_then(|p| titles.get(p)) {
                details.titles.insert(row.id, title.clone());
            }
        }
        match source {
            Source::Modrinth => {
                let hashes: Vec<String> = mine.iter().map(|row| hex(&row.sha512)).collect();
                if let Ok(found) = session.by_hash(&hashes).await {
                    for row in &mine {
                        if let Some(version) = found.get(&hex(&row.sha512)) {
                            details.versions.insert(row.id, version.info.clone());
                        }
                    }
                }
                let (Some(loader), Some(minecraft)) = (takes.loader, &takes.minecraft) else {
                    continue;
                };
                if let Ok(found) = session.updates(&hashes, loader, minecraft).await {
                    for row in &mine {
                        if let (Some(new), Some(old)) =
                            (found.get(&hex(&row.sha512)), details.versions.get(&row.id))
                            && newer(old, &new.info)
                        {
                            details.updates.insert(row.id, new.info.clone());
                        }
                    }
                }
            }
            // shortcut: two or three requests for each item at each look; upgrade when
            // servers with many mods of CurseForge or Hangar run into their limits.
            _ => {
                for row in &mine {
                    let Some((project, version)) = ids(row) else {
                        continue;
                    };
                    if source == Source::Hangar
                        && let Ok(found) = session.project(takes.kind, &project).await
                    {
                        details.titles.insert(row.id, found.title);
                    }
                    let Ok(current) = session.version(&project, &version).await else {
                        continue;
                    };
                    let fits = takes.kind == Kind::Palworld || takes.minecraft.is_some();
                    if fits
                        && let Ok(versions) = session.versions(&project, &takes.fit()).await
                        && let Some(new) = versions
                            .iter()
                            .find(|v| v.info.channel == ReleaseChannel::Release)
                        && newer(&current.info, &new.info)
                    {
                        details.updates.insert(row.id, new.info.clone());
                    }
                    details.versions.insert(row.id, current.info);
                }
            }
        }
    }
    details
}

/// The titles of the items that each one cannot run beside, by either's word.
fn conflicting(rows: &[ContentRow], details: &Details) -> HashMap<Uuid, Vec<String>> {
    let title = |row: &ContentRow| {
        details
            .titles
            .get(&row.id)
            .cloned()
            .unwrap_or_else(|| name_of(&row.path).to_owned())
    };
    let mut all: HashMap<Uuid, Vec<String>> = HashMap::new();
    for row in rows {
        let Some(version) = details.versions.get(&row.id) else {
            continue;
        };
        for dependency in &version.dependencies {
            if dependency.kind != DependencyKind::Incompatible {
                continue;
            }
            for other in rows.iter().filter(|o| {
                o.id != row.id
                    && o.source == row.source
                    && o.project_id == dependency.project_id
                    && o.enabled
                    && row.enabled
            }) {
                all.entry(row.id).or_default().push(title(other));
                all.entry(other.id).or_default().push(title(row));
            }
        }
    }
    for titles in all.values_mut() {
        titles.sort();
        titles.dedup();
    }
    all
}

/// The items as `GET /content` shows them.
pub(crate) async fn shown(
    state: &AppState,
    server: &ServerRow,
    takes: &Takes,
    rows: &[ContentRow],
) -> Result<InstalledContent, Problem> {
    let details = details(state, takes, rows).await;
    let conflicts = conflicting(rows, &details);
    let pack = db::pack(&state.db, server.id).await?;
    let started = server.started_at.filter(|_| server.state.is_live());
    let items = rows
        .iter()
        .map(|row| {
            let version = details.versions.get(&row.id);
            let plugin = details.plugins.get(&row.id);
            InstalledItem {
                id: row.id,
                path: row.path.clone(),
                enabled: row.enabled,
                pinned: row.pinned,
                size_bytes: u64::try_from(row.size_bytes).unwrap_or_default(),
                source: plugin
                    .map(|_| Source::Umod)
                    .or_else(|| row.source.as_deref().and_then(Source::parse)),
                project_id: plugin.cloned().or_else(|| row.project_id.clone()),
                version_id: row.version_id.clone(),
                title: details
                    .titles
                    .get(&row.id)
                    .cloned()
                    .unwrap_or_else(|| name_of(&row.path).to_owned()),
                version: version
                    .map(|v| v.name.clone())
                    .or_else(|| details.own.get(&row.id).cloned()),
                side: version.map_or(Side::Unknown, |v| v.side),
                update: details.updates.get(&row.id).cloned(),
                conflicts: conflicts.get(&row.id).cloned().unwrap_or_default(),
                from_pack: pack.as_ref().is_some_and(|(pack, _)| {
                    pack.files.contains_key(&row.path)
                        || row.files.iter().any(|f| pack.files.contains_key(f))
                }),
                // Oxide and Carbon load a plugin as soon as its file changes.
                needs_restart: takes.kind != Kind::Rust
                    && started.is_some_and(|started| row.installed_at > started),
                edited: details.edited.contains(&row.id),
            }
        })
        .collect();
    Ok(InstalledContent {
        kind: takes.content_kind(),
        loader: takes.loader,
        version: takes.minecraft.clone(),
        items,
        problems: details.problems,
    })
}

/// Something to be installed.
pub(crate) struct Chosen {
    pub version: Version,
    pub title: String,
    pub dependency: bool,
    /// What it takes the place of.
    pub replaces: Option<ContentRow>,
    /// What it replaces may have been changed by hand.
    pub edited: bool,
}

impl Chosen {
    pub(crate) fn plan_item(&self) -> PlanItem {
        PlanItem {
            title: self.title.clone(),
            version: self.version.info.clone(),
            dependency: self.dependency,
            replaces: self.replaces.as_ref().map(|row| row.path.clone()),
            edited: self.edited,
        }
    }
}

pub(crate) struct Resolved {
    pub items: Vec<Chosen>,
    pub client_only: Vec<Chosen>,
    pub conflicts: Vec<PlanConflict>,
}

fn refused(message: impl Into<String>) -> Problem {
    Problem::validation(vec![kurogane_core::FieldError {
        field: "items".to_owned(),
        message: message.into(),
    }])
}

/// Whether the version is marked for the server's software. What says nothing may.
fn fits(version: &ContentVersion, takes: &Takes) -> bool {
    if takes.kind == Kind::Palworld {
        return true;
    }
    let loader = takes.loader.is_none_or(|loader| {
        version.loaders.is_empty()
            || version
                .loaders
                .iter()
                .any(|name| content::runs_on(loader).contains(&name.to_ascii_lowercase().as_str()))
    });
    let game = takes.minecraft.as_ref().is_none_or(|minecraft| {
        version.game_versions.is_empty() || version.game_versions.iter().any(|v| v == minecraft)
    });
    // Hangar marks a plugin with the versions of Paper it was tried on, not all it runs on.
    loader && (game || version.source == Source::Hangar)
}

struct Wanted {
    source: Source,
    project: Option<String>,
    version: Option<String>,
    depth: usize,
}

/// Everything that installing `wanted` would bring: required dependencies that are missing,
/// to any depth, what cannot run beside what, and what does nothing on a server.
pub(crate) async fn resolve(
    state: &AppState,
    server: &ServerRow,
    takes: &Takes,
    installed: &[ContentRow],
    wanted: &[WantedContent],
) -> Result<Resolved, Problem> {
    if takes.kind == Kind::Rust {
        return rust::resolve(state, server, installed, wanted).await;
    }
    let mut queue: VecDeque<Wanted> = wanted
        .iter()
        .map(|w| Wanted {
            source: w.source,
            project: Some(w.project_id.clone()),
            version: w.version_id.clone(),
            depth: 0,
        })
        .collect();
    let mut seen: HashSet<(Source, String)> = HashSet::new();
    let mut resolved = Resolved {
        items: Vec::new(),
        client_only: Vec::new(),
        conflicts: Vec::new(),
    };
    while let Some(next) = queue.pop_front() {
        if !takes.kind.sources().contains(&next.source) {
            return Err(refused("This source has nothing this server can load."));
        }
        let session = content::open(state, next.source).await?;
        let gone = |fault: content::Fault| match fault {
            content::Fault::Gone => refused("A file that is needed is not at its source."),
            fault => fault.problem(next.source),
        };
        // A dependency that names a version only.
        let (project, named) = match (next.project, &next.version) {
            (Some(project), _) => (project, None),
            (None, Some(id)) => {
                let version = session.any_version(id).await.map_err(gone)?;
                (version.info.project_id.clone(), Some(version))
            }
            (None, None) => return Err(refused("A dependency cannot be got from any source.")),
        };
        if !seen.insert((next.source, project.clone())) {
            continue;
        }
        let there = installed.iter().find(|row| {
            row.source.as_deref() == Some(next.source.as_str())
                && row.project_id.as_deref() == Some(project.as_str())
        });
        let dependency = next.depth > 0;
        if dependency && there.is_some() {
            continue;
        }
        let version = match (named, &next.version) {
            (Some(version), _) => version,
            (None, Some(id)) => session.version(&project, id).await.map_err(gone)?,
            (None, None) => {
                let versions = session
                    .versions(&project, &takes.fit())
                    .await
                    .map_err(gone)?;
                versions
                    .iter()
                    .find(|v| v.info.channel == ReleaseChannel::Release)
                    .or_else(|| versions.first())
                    .cloned()
                    .ok_or_else(|| refused("There is no version that fits this server."))?
            }
        };
        if there.is_some_and(|row| row.version_id.as_deref() == Some(version.info.id.as_str())) {
            continue;
        }
        if !fits(&version.info, takes) {
            return Err(refused(format!(
                "Version {} was not made for this server's software.",
                version.info.name
            )));
        }
        let title = match session.project(takes.kind, &project).await {
            Ok(found) => found.title,
            Err(_) => version.info.name.clone(),
        };
        // A file of the same name is replaced too.
        let replaces = there
            .or_else(|| {
                let name = version.info.file_name.as_deref()?;
                installed.iter().find(|row| name_of(&row.path) == name)
            })
            .cloned();
        let chosen = Chosen {
            version,
            title,
            dependency,
            replaces,
            edited: false,
        };
        if chosen.version.info.side == Side::Client {
            resolved.client_only.push(chosen);
            continue;
        }
        if chosen.version.info.blocked {
            return Err(refused(format!(
                "The author of {} does not allow others to download it.",
                chosen.title
            )));
        }
        if chosen.version.download("x").is_none() {
            return Err(refused(format!("{} cannot be downloaded.", chosen.title)));
        }
        for needed in &chosen.version.info.dependencies {
            if needed.kind != DependencyKind::Required {
                continue;
            }
            if next.depth >= DEEPEST || resolved.items.len() + queue.len() >= MOST_PLANNED {
                return Err(refused("Too many dependencies."));
            }
            if needed.project_id.is_none() && needed.version_id.is_none() {
                return Err(refused(format!(
                    "{} needs {}, which no source here can give.",
                    chosen.title,
                    needed.name.as_deref().unwrap_or("another file")
                )));
            }
            queue.push_back(Wanted {
                source: next.source,
                project: needed.project_id.clone(),
                version: needed.version_id.clone(),
                depth: next.depth + 1,
            });
        }
        resolved.items.push(chosen);
    }
    resolved.conflicts = conflicts(state, takes, installed, &resolved.items).await;
    Ok(resolved)
}

async fn conflicts(
    state: &AppState,
    takes: &Takes,
    installed: &[ContentRow],
    items: &[Chosen],
) -> Vec<PlanConflict> {
    let replaced: HashSet<Uuid> = items
        .iter()
        .filter_map(|c| c.replaces.as_ref().map(|r| r.id))
        .collect();
    let staying: Vec<ContentRow> = installed
        .iter()
        .filter(|row| row.enabled && !replaced.contains(&row.id))
        .cloned()
        .collect();
    let details = details(state, takes, &staying).await;
    let title_of = |row: &ContentRow| {
        details
            .titles
            .get(&row.id)
            .cloned()
            .unwrap_or_else(|| name_of(&row.path).to_owned())
    };
    let against = |of: &ContentVersion, source: Source, project: &str| {
        of.source == source
            && of.dependencies.iter().any(|d| {
                d.kind == DependencyKind::Incompatible && d.project_id.as_deref() == Some(project)
            })
    };
    let mut found = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let info = &item.version.info;
        for row in &staying {
            let Some(project) = row.project_id.as_deref() else {
                continue;
            };
            let source = row.source.as_deref().and_then(Source::parse);
            let theirs = details.versions.get(&row.id);
            if source.is_some_and(|source| against(info, source, project))
                || theirs.is_some_and(|v| against(v, info.source, &info.project_id))
            {
                found.push(PlanConflict {
                    title: item.title.clone(),
                    with: title_of(row),
                });
            }
        }
        for other in &items[index + 1..] {
            let theirs = &other.version.info;
            if against(info, theirs.source, &theirs.project_id)
                || against(theirs, info.source, &info.project_id)
            {
                found.push(PlanConflict {
                    title: item.title.clone(),
                    with: other.title.clone(),
                });
            }
        }
    }
    found
}

/// The steps that put `items` in place, and where each file came from. `spool` is a
/// directory of the panel's for files that have to be unpacked first.
pub(crate) async fn steps(
    state: &AppState,
    server: &ServerRow,
    takes: &Takes,
    items: &[Chosen],
    spool: &Path,
) -> Result<(Plan, Vec<Hint>), Problem> {
    let grows: u64 = items.iter().map(|c| c.version.info.size_bytes).sum();
    room(state, server, grows, items.len()).await?;
    match takes.kind {
        Kind::Palworld => return palworld::steps(state, server, items, spool).await,
        Kind::Rust => return rust::steps(state, server, items).await,
        _ => {}
    }
    let directory = directory_of(takes.kind);
    let mut removed = Vec::new();
    let mut downloads = Vec::new();
    let mut hints = Vec::new();
    for item in items {
        let info = &item.version.info;
        let name = info
            .file_name
            .as_deref()
            .filter(|name| is_jar(name) && !name.ends_with(DISABLED))
            .ok_or_else(|| refused(format!("{} is not a jar.", item.title)))?;
        let path = format!("{directory}/{name}");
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
            source: info.source,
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
        ..Plan::default()
    };
    Ok((plan, hints))
}

/// What installing these comes to when some of it takes the place of what is there.
pub(crate) async fn replacing(
    state: &AppState,
    server: &ServerRow,
    items: &[WantedContent],
    (loader, version): (Option<String>, Option<String>),
    spool: &Path,
) -> Result<Plan, Problem> {
    let takes = takes(state, server, loader.as_deref(), version.as_deref()).await?;
    let installed = scan(state, server, takes.kind, &[]).await?;
    let resolved = resolve(state, server, &takes, &installed, items).await?;
    if takes.kind == Kind::Palworld {
        std::fs::create_dir_all(spool).map_err(|e| Problem::internal(&anyhow::Error::new(e)))?;
    }
    let (mut plan, hints) = steps(state, server, &takes, &resolved.items, spool).await?;
    plan.record = Some(Record::Content {
        kind: takes.kind,
        hints,
    });
    Ok(plan)
}

/// Refuses what would not fit on the server's disk.
pub(crate) async fn room(
    state: &AppState,
    server: &ServerRow,
    grows: u64,
    entries: usize,
) -> Result<(), Problem> {
    let full = || {
        Problem::new(
            kurogane_core::ErrorCode::Conflict,
            "This does not fit on the server's disk.",
        )
    };
    if entries > MOST_ENTRIES {
        return Err(full());
    }
    let limit = u64::try_from(server.limits.disk_bytes).unwrap_or_default();
    if limit == 0 {
        return Ok(());
    }
    let used = tools::measure(state, server.id, &[String::new()])
        .await?
        .values()
        .map(|size| size.size_bytes)
        .sum::<u64>();
    if used.saturating_add(grows) > limit {
        return Err(full());
    }
    Ok(())
}
