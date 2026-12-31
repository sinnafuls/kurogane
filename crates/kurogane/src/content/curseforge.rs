//! `https://api.curseforge.com/v1`, with the admin's key in `x-api-key`. Its terms forbid
//! storing what it answers, so nothing is kept at all.

use std::collections::{HashMap, HashSet};

use kurogane_core::content::{
    ContentDependency, ContentItem, ContentVersion, DependencyKind, Loader, ReleaseChannel, Side,
    Source,
};
use serde::Deserialize;
use serde_json::json;
use time::OffsetDateTime;

use super::{
    Fault, FileRef, Fit, Found, Hash, Hit, Kind, PAGE, Project, Search, Version, http::Call,
    pack::safe_path,
};

const MINECRAFT: u64 = 432;
const PALWORLD: u64 = 85196;
const PLUGINS: u64 = 5;
const MODS: u64 = 6;
const MODPACKS: u64 = 4471;
/// The most that one page of files holds.
const MOST_FILES: &str = "50";
/// The one host that downloads ask the key on.
pub(super) const KEY_HOST: &str = "edge.forgecdn.net";

/// Whether a download of this address needs CurseForge's key.
pub(super) fn key_from(url: &str) -> Option<Source> {
    url.strip_prefix("https://")
        .and_then(|rest| rest.strip_prefix(KEY_HOST))
        .is_some_and(|rest| rest.starts_with('/'))
        .then_some(Source::Curseforge)
}

#[derive(Deserialize)]
struct Data<T> {
    data: T,
}

pub(super) async fn test(call: &Call<'_>) -> Result<(), Fault> {
    let _: serde_json::Value = call.get(&["games", "432"], &[]).await?;
    Ok(())
}

/// The game and class of a kind. Palworld has several classes, and all of them are mods.
fn place(kind: Kind) -> (u64, Option<u64>) {
    match kind {
        Kind::Mods => (MINECRAFT, Some(MODS)),
        Kind::Plugins => (MINECRAFT, Some(PLUGINS)),
        Kind::Modpacks => (MINECRAFT, Some(MODPACKS)),
        Kind::Palworld => (PALWORLD, None),
        // It has nothing for the game Rust, and is never asked: no game has this number.
        Kind::Rust => (0, None),
    }
}

/// CurseForge's number of a mod loader. Plugins have none.
fn loader_type(loader: Loader) -> Option<u8> {
    match loader {
        Loader::Forge => Some(1),
        Loader::Fabric => Some(4),
        Loader::Quilt => Some(5),
        Loader::Neoforge => Some(6),
        Loader::Paper | Loader::Purpur => None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mod {
    id: u64,
    game_id: u64,
    #[serde(default)]
    class_id: Option<u64>,
    name: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    authors: Vec<Author>,
    #[serde(default)]
    download_count: f64,
    #[serde(default)]
    logo: Option<Logo>,
    links: Links,
    #[serde(default)]
    allow_mod_distribution: Option<bool>,
    #[serde(default)]
    latest_files: Vec<File>,
}

#[derive(Deserialize)]
struct Author {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Logo {
    #[serde(default)]
    thumbnail_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Links {
    #[serde(default)]
    website_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    id: u64,
    mod_id: u64,
    display_name: String,
    file_name: String,
    #[serde(default)]
    release_type: u8,
    #[serde(default, with = "time::serde::rfc3339::option")]
    file_date: Option<OffsetDateTime>,
    #[serde(default)]
    file_length: u64,
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    dependencies: Vec<Dependency>,
    #[serde(default)]
    hashes: Vec<FileHash>,
    #[serde(default)]
    file_fingerprint: u64,
    #[serde(default)]
    server_pack_file_id: Option<u64>,
    #[serde(default)]
    is_server_pack: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Dependency {
    mod_id: u64,
    relation_type: u8,
}

#[derive(Deserialize)]
struct FileHash {
    value: String,
    algo: u8,
}

impl File {
    fn sha1(&self) -> Option<Hash> {
        let hash = self.hashes.iter().find(|hash| hash.algo == 1)?;
        Hash::sha1(hash.value.clone())
    }
}

impl Mod {
    fn page(&self) -> String {
        self.links
            .website_url
            .clone()
            .unwrap_or_else(|| format!("https://www.curseforge.com/projects/{}", self.id))
    }

    fn icon(&self) -> Option<String> {
        let url = self.logo.as_ref()?.thumbnail_url.clone()?;
        (!url.is_empty()).then_some(url)
    }

    fn version(&self, file: File) -> Version {
        // The author decides, also when an address is given all the same.
        let blocked = self.allow_mod_distribution == Some(false) || file.download_url.is_none();
        let marked = |name: &str| file.game_versions.iter().any(|v| v == name);
        let side = match (marked("Client"), marked("Server")) {
            (true, true) => Side::Both,
            (true, false) => Side::Client,
            (false, true) => Side::Server,
            (false, false) => Side::Unknown,
        };
        let loaders = file
            .game_versions
            .iter()
            .filter_map(|name| Loader::parse(name))
            .map(|loader| loader.as_str().to_owned())
            .collect();
        let dependencies = file
            .dependencies
            .iter()
            .filter_map(|dependency| {
                let kind = match dependency.relation_type {
                    1 | 6 => DependencyKind::Embedded,
                    2 => DependencyKind::Optional,
                    3 => DependencyKind::Required,
                    5 => DependencyKind::Incompatible,
                    _ => return None,
                };
                Some(ContentDependency {
                    project_id: Some(dependency.mod_id.to_string()),
                    version_id: None,
                    name: None,
                    kind,
                    external_url: None,
                })
            })
            .collect();
        let hashes = file.sha1().into_iter().collect();
        let name =
            Some(file.file_name).filter(|name| !name.contains('/') && safe_path(name).is_some());
        Version {
            info: ContentVersion {
                source: Source::Curseforge,
                project_id: file.mod_id.to_string(),
                id: file.id.to_string(),
                name: file.display_name,
                channel: match file.release_type {
                    2 => ReleaseChannel::Beta,
                    3 => ReleaseChannel::Alpha,
                    _ => ReleaseChannel::Release,
                },
                published_at: file.file_date,
                game_versions: file
                    .game_versions
                    .into_iter()
                    .filter(|v| v.starts_with(|c: char| c.is_ascii_digit()))
                    .collect(),
                loaders,
                side,
                file_name: name.clone(),
                size_bytes: file.file_length,
                dependencies,
                blocked,
                external_url: None,
                page_url: format!("{}/files/{}", self.page(), file.id),
            },
            file: name.map(|name| FileRef {
                name,
                url: file.download_url.filter(|_| !blocked),
                hashes,
                size_bytes: file.file_length,
            }),
            server_pack: file.server_pack_file_id.map(|id| id.to_string()),
        }
    }
}

#[derive(Deserialize)]
struct Paged {
    data: Vec<Mod>,
    pagination: Pagination,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pagination {
    total_count: u64,
}

pub(super) async fn search(call: &Call<'_>, search: &Search<'_>) -> Result<Found, Fault> {
    let (game, class) = place(search.fit.kind);
    let game = game.to_string();
    let page = PAGE.to_string();
    let index = (search.page.saturating_sub(1) * PAGE).to_string();
    let mut query = vec![
        ("gameId", game),
        ("pageSize", page),
        ("index", index),
        // By popularity.
        ("sortField", "2".to_owned()),
        ("sortOrder", "desc".to_owned()),
    ];
    if let Some(class) = class {
        query.push(("classId", class.to_string()));
    }
    if !search.text.is_empty() {
        query.push(("searchFilter", search.text.to_owned()));
    }
    if let Some(version) = search.fit.game_version {
        query.push(("gameVersion", version.to_owned()));
        match search.fit.loader {
            // Quilt runs what was made for Fabric too.
            Some(Loader::Quilt) => query.push(("modLoaderTypes", "[4,5]".to_owned())),
            loader => {
                if let Some(number) = loader.and_then(loader_type) {
                    query.push(("modLoaderType", number.to_string()));
                }
            }
        }
    }
    let query: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let answer: Paged = call.get(&["mods", "search"], &query).await?;
    let more = u64::from(search.page) * u64::from(PAGE) < answer.pagination.total_count;
    let hits = answer
        .data
        .into_iter()
        .map(|found| {
            let sha1 = found
                .latest_files
                .iter()
                .filter_map(|file| match file.sha1()? {
                    Hash::Sha1(hex) => Some(hex),
                    _ => None,
                })
                .collect();
            Hit {
                item: ContentItem {
                    source: Source::Curseforge,
                    project_id: found.id.to_string(),
                    page_url: found.page(),
                    icon_url: found.icon(),
                    author: found
                        .authors
                        .first()
                        .map_or_else(String::new, |author| author.name.clone()),
                    // A count that they write as a float.
                    downloads: found.download_count.max(0.0) as u64,
                    title: found.name,
                    summary: found.summary,
                    side: Side::Unknown,
                    also: Vec::new(),
                },
                sha1,
            }
        })
        .collect();
    Ok(Found { hits, more })
}

async fn one(call: &Call<'_>, id: u64) -> Result<Mod, Fault> {
    let found: Data<Mod> = call.get(&["mods", &id.to_string()], &[]).await?;
    Ok(found.data)
}

pub(super) async fn project(call: &Call<'_>, kind: Kind, id: u64) -> Result<Project, Fault> {
    let found = one(call, id).await?;
    let (game, class) = place(kind);
    if found.game_id != game || class.is_some_and(|class| found.class_id != Some(class)) {
        return Err(Fault::Gone);
    }
    Ok(Project {
        id: found.id.to_string(),
        page_url: found.page(),
        icon_url: found.icon(),
        title: found.name,
        summary: found.summary,
    })
}

pub(super) async fn versions(
    call: &Call<'_>,
    id: u64,
    fit: &Fit<'_>,
) -> Result<Vec<Version>, Fault> {
    let project = one(call, id).await?;
    if project.game_id != place(fit.kind).0 {
        return Err(Fault::Gone);
    }
    // shortcut: only the newest 50 files that fit; upgrade when someone needs an older one.
    let mut query = vec![("pageSize", MOST_FILES.to_owned())];
    if let Some(version) = fit.game_version {
        query.push(("gameVersion", version.to_owned()));
        if let Some(number) = fit
            .loader
            .filter(|loader| *loader != Loader::Quilt)
            .and_then(loader_type)
        {
            query.push(("modLoaderType", number.to_string()));
        }
    }
    let query: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let id = id.to_string();
    let files: Data<Vec<File>> = call.get(&["mods", &id, "files"], &query).await?;
    let quilt = fit.loader == Some(Loader::Quilt);
    Ok(files
        .data
        .into_iter()
        .filter(|file| !file.is_server_pack)
        .filter(|file| {
            !quilt
                || file
                    .game_versions
                    .iter()
                    .any(|v| v == "Quilt" || v == "Fabric")
        })
        .map(|file| project.version(file))
        .collect())
}

pub(super) async fn version(call: &Call<'_>, project: u64, id: u64) -> Result<Version, Fault> {
    let found = one(call, project).await?;
    let path = ["mods", &project.to_string(), "files", &id.to_string()];
    let file: Data<File> = call.get(&path, &[]).await?;
    Ok(found.version(file.data))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Matches {
    #[serde(default)]
    exact_matches: Vec<Match>,
}

#[derive(Deserialize)]
struct Match {
    file: File,
}

pub(super) async fn by_fingerprint(
    call: &Call<'_>,
    fingerprints: &[String],
) -> Result<HashMap<String, Version>, Fault> {
    let numbers: Vec<u32> = fingerprints.iter().filter_map(|f| f.parse().ok()).collect();
    if numbers.is_empty() {
        return Ok(HashMap::new());
    }
    let body = json!({ "fingerprints": numbers });
    let found: Data<Matches> = call.post(&["fingerprints", "432"], &body).await?;
    let files = found
        .data
        .exact_matches
        .into_iter()
        .map(|m| m.file)
        .collect();
    Ok(versions_of(call, files)
        .await?
        .into_iter()
        .map(|(print, version)| (print.to_string(), version))
        .collect())
}

/// The files with these IDs, such as a manifest names, of any project.
pub(super) async fn by_ids(call: &Call<'_>, ids: &[u64]) -> Result<Vec<Version>, Fault> {
    let mut all = Vec::new();
    for ids in ids.chunks(500) {
        let body = json!({ "fileIds": ids });
        let found: Data<Vec<File>> = call.post(&["mods", "files"], &body).await?;
        let versions = versions_of(call, found.data).await?;
        all.extend(versions.into_iter().map(|(_, version)| version));
    }
    Ok(all)
}

/// Each file with its fingerprint. Their projects, which say who may download them, are
/// asked for together.
async fn versions_of(call: &Call<'_>, files: Vec<File>) -> Result<Vec<(u64, Version)>, Fault> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let ids: HashSet<u64> = files.iter().map(|file| file.mod_id).collect();
    let body = json!({ "modIds": ids });
    let mods: Data<Vec<Mod>> = call.post(&["mods"], &body).await?;
    Ok(files
        .into_iter()
        .filter_map(|file| {
            let project = mods.data.iter().find(|m| m.id == file.mod_id)?;
            Some((file.file_fingerprint, project.version(file)))
        })
        .collect())
}

/// The titles of these projects, by ID.
pub(super) async fn titles(call: &Call<'_>, ids: &[u64]) -> Result<HashMap<String, String>, Fault> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let body = json!({ "modIds": ids });
    let mods: Data<Vec<Mod>> = call.post(&["mods"], &body).await?;
    Ok(mods
        .data
        .into_iter()
        .map(|m| (m.id.to_string(), m.name))
        .collect())
}
