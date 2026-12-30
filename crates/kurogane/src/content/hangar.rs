//! `https://hangar.papermc.io/api/v1`: plugins for Paper. No key.

use std::collections::{BTreeMap, HashMap};

use kurogane_core::content::{
    ContentDependency, ContentItem, ContentVersion, DependencyKind, ReleaseChannel, Side, Source,
};
use serde::Deserialize;
use time::OffsetDateTime;

use super::{
    Fault, FileRef, Fit, Found, Hash, Hit, PAGE, Project, Search, Version, http::Call,
    pack::safe_path,
};

/// The most that one page holds.
const MOST_VERSIONS: u32 = 25;
/// How far back a file is looked for among the versions of its plugin.
const HASH_PAGES: u32 = 4;
const PLATFORM: &str = "PAPER";

#[derive(Deserialize)]
struct Page<T> {
    pagination: Pagination,
    result: Vec<T>,
}

#[derive(Deserialize)]
struct Pagination {
    count: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawProject {
    id: u64,
    name: String,
    namespace: Namespace,
    #[serde(default)]
    description: String,
    #[serde(default)]
    avatar_url: Option<String>,
    #[serde(default)]
    stats: Stats,
}

#[derive(Deserialize)]
struct Namespace {
    owner: String,
    slug: String,
}

#[derive(Default, Deserialize)]
struct Stats {
    #[serde(default)]
    downloads: u64,
}

impl RawProject {
    fn page(&self) -> String {
        let Namespace { owner, slug } = &self.namespace;
        format!("https://hangar.papermc.io/{owner}/{slug}")
    }
}

pub(super) async fn test(call: &Call<'_>) -> Result<(), Fault> {
    let _: serde_json::Value = call.get(&["projects"], &[("limit", "1")]).await?;
    Ok(())
}

pub(super) async fn search(call: &Call<'_>, search: &Search<'_>) -> Result<Found, Fault> {
    let limit = PAGE.to_string();
    let offset = (search.page.saturating_sub(1) * PAGE).to_string();
    let mut query = vec![
        ("platform", PLATFORM),
        ("limit", &limit),
        ("offset", &offset),
    ];
    if !search.text.is_empty() {
        query.push(("query", search.text));
    }
    if let Some(version) = search.fit.game_version {
        query.push(("version", version));
    }
    let answer: Page<RawProject> = call.get(&["projects"], &query).await?;
    let more = u64::from(search.page) * u64::from(PAGE) < answer.pagination.count;
    let hits = answer
        .result
        .into_iter()
        .map(|found| Hit {
            item: ContentItem {
                source: Source::Hangar,
                project_id: found.id.to_string(),
                page_url: found.page(),
                author: found.namespace.owner,
                downloads: found.stats.downloads,
                icon_url: found.avatar_url,
                title: found.name,
                summary: found.description,
                side: Side::Server,
                also: Vec::new(),
            },
            sha1: Vec::new(),
        })
        .collect();
    Ok(Found { hits, more })
}

async fn one(call: &Call<'_>, id: &str) -> Result<RawProject, Fault> {
    call.get(&["projects", id], &[]).await
}

pub(super) async fn project(call: &Call<'_>, id: &str) -> Result<Project, Fault> {
    let found = one(call, id).await?;
    Ok(Project {
        id: found.id.to_string(),
        page_url: found.page(),
        icon_url: found.avatar_url,
        title: found.name,
        summary: found.description,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawVersion {
    id: u64,
    project_id: u64,
    name: String,
    #[serde(default, with = "time::serde::rfc3339::option")]
    created_at: Option<OffsetDateTime>,
    #[serde(default)]
    channel: Option<RawChannel>,
    #[serde(default)]
    downloads: BTreeMap<String, RawDownload>,
    #[serde(default)]
    plugin_dependencies: BTreeMap<String, Vec<RawDependency>>,
    #[serde(default)]
    platform_dependencies: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct RawChannel {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDownload {
    #[serde(default)]
    file_info: Option<FileInfo>,
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default)]
    external_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileInfo {
    name: String,
    size_bytes: u64,
    sha256_hash: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDependency {
    name: String,
    #[serde(default)]
    project_id: Option<u64>,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    external_url: Option<String>,
}

/// None for a version that is not for Paper.
fn version_of(project: &RawProject, mut raw: RawVersion) -> Option<Version> {
    let download = raw.downloads.remove(PLATFORM)?;
    let url = download.download_url;
    let file = download
        .file_info
        .filter(|info| !info.name.contains('/') && safe_path(&info.name).is_some())
        .zip(url)
        .map(|(info, url)| FileRef {
            name: info.name,
            url: Some(url),
            hashes: Hash::sha256(info.sha256_hash).into_iter().collect(),
            size_bytes: info.size_bytes,
        });
    let dependencies = raw
        .plugin_dependencies
        .remove(PLATFORM)
        .unwrap_or_default()
        .into_iter()
        .map(|dependency| ContentDependency {
            project_id: dependency.project_id.map(|id| id.to_string()),
            version_id: None,
            name: Some(dependency.name),
            kind: if dependency.required {
                DependencyKind::Required
            } else {
                DependencyKind::Optional
            },
            external_url: dependency.external_url,
        })
        .collect();
    let channel = raw.channel.map_or_else(String::new, |c| c.name);
    let mut page = url::Url::parse(&project.page()).ok()?;
    page.path_segments_mut()
        .ok()?
        .extend(["versions", &raw.name]);
    Some(Version {
        info: ContentVersion {
            source: Source::Hangar,
            project_id: raw.project_id.to_string(),
            id: raw.id.to_string(),
            name: raw.name,
            channel: match channel.to_ascii_lowercase().as_str() {
                "release" => ReleaseChannel::Release,
                "alpha" | "snapshot" => ReleaseChannel::Alpha,
                _ => ReleaseChannel::Beta,
            },
            published_at: raw.created_at,
            game_versions: raw
                .platform_dependencies
                .remove(PLATFORM)
                .unwrap_or_default(),
            loaders: vec!["paper".to_owned()],
            side: Side::Server,
            file_name: file.as_ref().map(|file| file.name.clone()),
            size_bytes: file.as_ref().map_or(0, |file| file.size_bytes),
            dependencies,
            blocked: false,
            external_url: download
                .external_url
                .filter(|url| url.starts_with("https://")),
            page_url: page.into(),
        },
        file,
        server_pack: None,
    })
}

async fn page(
    call: &Call<'_>,
    project: &str,
    game_version: Option<&str>,
    offset: u32,
) -> Result<Page<RawVersion>, Fault> {
    let limit = MOST_VERSIONS.to_string();
    let offset = offset.to_string();
    let mut query = vec![
        ("platform", PLATFORM),
        ("limit", &limit),
        ("offset", &offset),
    ];
    if let Some(version) = game_version {
        query.push(("platformVersion", version));
    }
    call.get(&["projects", project, "versions"], &query).await
}

pub(super) async fn versions(
    call: &Call<'_>,
    id: &str,
    fit: &Fit<'_>,
) -> Result<Vec<Version>, Fault> {
    let project = one(call, id).await?;
    // shortcut: only the newest 25 versions that fit; upgrade when someone needs an older one.
    let found = page(call, id, fit.game_version, 0).await?;
    Ok(found
        .result
        .into_iter()
        .filter_map(|raw| version_of(&project, raw))
        .collect())
}

pub(super) async fn version(call: &Call<'_>, project: &str, id: u64) -> Result<Version, Fault> {
    let found = one(call, project).await?;
    let raw: RawVersion = call
        .get(&["projects", project, "versions", &id.to_string()], &[])
        .await?;
    if raw.project_id != found.id {
        return Err(Fault::Gone);
    }
    version_of(&found, raw).ok_or(Fault::Gone)
}

/// Hangar names the plugin of a hash, not the version, so its versions are looked through.
// shortcut: the newest 100 versions, one hash at a time; upgrade when older jars stay unknown.
pub(super) async fn by_hash(
    call: &Call<'_>,
    hashes: &[String],
) -> Result<HashMap<String, Version>, Fault> {
    let mut all = HashMap::new();
    for hash in hashes {
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let project: RawProject = match call.get(&["versions", "hash", hash], &[]).await {
            Err(Fault::Gone) => continue,
            found => found?,
        };
        let id = project.id.to_string();
        let wanted = Hash::Sha256(hash.clone());
        for number in 0..HASH_PAGES {
            let found = page(call, &id, None, number * MOST_VERSIONS).await?;
            let last = u64::from((number + 1) * MOST_VERSIONS) >= found.pagination.count;
            let version = found
                .result
                .into_iter()
                .filter_map(|raw| version_of(&project, raw))
                .find(|v| v.file.as_ref().is_some_and(|f| f.hashes.contains(&wanted)));
            if let Some(version) = version {
                all.insert(hash.clone(), version);
                break;
            }
            if last {
                break;
            }
        }
    }
    Ok(all)
}
