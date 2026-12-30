//! `https://api.feed-the-beast.com/v1/modpacks`. Public packs need no key; a key opens an
//! account's private ones, and the public API takes any, so a wrong one cannot be told.

use futures_util::future::join_all;
use kurogane_core::content::{ContentItem, ContentVersion, Loader, ReleaseChannel, Side, Source};
use serde::Deserialize;
use time::OffsetDateTime;

use super::{Fault, Found, Hash, Hit, PAGE, Project, Search, Version, http::Call, pack::safe_path};

/// FTB's search names no more than this.
const MOST_FOUND: u32 = 100;

/// A file of a pack that a server takes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackFile {
    /// Inside the server's files, checked.
    pub path: String,
    pub url: String,
    pub hashes: Vec<Hash>,
    pub size_bytes: u64,
    /// The CurseForge project and file that it is, where the list says.
    pub curseforge: Option<(u64, u64)>,
}

/// What a version asks of a server.
pub(crate) struct Needs {
    pub loader_version: Option<String>,
    pub java: Option<u16>,
    pub memory_bytes: Option<u64>,
}

pub(super) async fn test(call: &Call<'_>) -> Result<(), Fault> {
    let path = ["public", "modpack", "popular", "installs", "1"];
    let _: serde_json::Value = call.get(&path, &[]).await?;
    Ok(())
}

/// With a key, the addresses that also answer for private packs.
async fn get<T: serde::de::DeserializeOwned>(call: &Call<'_>, rest: &[&str]) -> Result<T, Fault> {
    let root: &[&str] = if call.key.is_some() {
        &["modpack"]
    } else {
        &["public", "modpack"]
    };
    call.get(&[root, rest].concat(), &[]).await
}

#[derive(Deserialize)]
struct Listed {
    #[serde(default)]
    packs: Vec<u64>,
}

#[derive(Deserialize)]
struct Pack {
    id: u64,
    name: String,
    #[serde(default)]
    synopsis: String,
    #[serde(default)]
    installs: u64,
    #[serde(default)]
    authors: Vec<Author>,
    #[serde(default)]
    art: Vec<Art>,
    #[serde(default)]
    versions: Vec<PackVersion>,
}

#[derive(Deserialize)]
struct Author {
    name: String,
}

#[derive(Deserialize)]
struct Art {
    url: String,
    #[serde(rename = "type", default)]
    kind: String,
}

#[derive(Deserialize)]
struct PackVersion {
    id: u64,
    name: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    updated: i64,
    #[serde(default)]
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    version: String,
    #[serde(rename = "type")]
    kind: String,
}

impl Pack {
    fn page(&self) -> String {
        format!("https://www.feed-the-beast.com/modpacks/{}", self.id)
    }

    fn icon(&self) -> Option<String> {
        let square = self.art.iter().find(|art| art.kind == "square")?;
        Some(square.url.clone())
    }
}

async fn pack(call: &Call<'_>, id: u64) -> Result<Pack, Fault> {
    get(call, &[&id.to_string()]).await
}

pub(super) async fn search(call: &Call<'_>, search: &Search<'_>) -> Result<Found, Fault> {
    let skip = search.page.saturating_sub(1) * PAGE;
    // One more than the page, to tell whether there is a next one.
    let limit = (skip + PAGE + 1).min(MOST_FOUND).to_string();
    let listed: Listed = if search.text.is_empty() {
        let path = ["public", "modpack", "popular", "installs", &limit];
        call.get(&path, &[]).await?
    } else {
        let path = ["public", "modpack", "search", &limit];
        call.get(&path, &[("term", search.text)]).await?
    };
    let more = listed.packs.len() > (skip + PAGE) as usize;
    let ids = listed
        .packs
        .into_iter()
        .skip(skip as usize)
        .take(PAGE as usize);
    // The list names IDs only.
    let packs = join_all(ids.map(|id| pack(call, id))).await;
    let mut hits = Vec::new();
    for found in packs {
        let found = match found {
            Err(Fault::Gone) => continue,
            found => found?,
        };
        hits.push(Hit {
            item: ContentItem {
                source: Source::Ftb,
                project_id: found.id.to_string(),
                page_url: found.page(),
                icon_url: found.icon(),
                author: found
                    .authors
                    .first()
                    .map_or_else(String::new, |author| author.name.clone()),
                downloads: found.installs,
                title: found.name,
                summary: found.synopsis,
                side: Side::Unknown,
                also: Vec::new(),
            },
            sha1: Vec::new(),
        });
    }
    Ok(Found { hits, more })
}

pub(super) async fn project(call: &Call<'_>, id: u64) -> Result<Project, Fault> {
    let found = pack(call, id).await?;
    Ok(Project {
        id: found.id.to_string(),
        page_url: found.page(),
        icon_url: found.icon(),
        title: found.name,
        summary: found.synopsis,
    })
}

fn version_of(pack: u64, raw: PackVersion) -> Version {
    let target = |kind: &str| raw.targets.iter().find(|target| target.kind == kind);
    Version {
        info: ContentVersion {
            source: Source::Ftb,
            project_id: pack.to_string(),
            id: raw.id.to_string(),
            channel: match raw.kind.to_ascii_lowercase().as_str() {
                "release" => ReleaseChannel::Release,
                "alpha" => ReleaseChannel::Alpha,
                _ => ReleaseChannel::Beta,
            },
            published_at: (raw.updated > 0)
                .then(|| OffsetDateTime::from_unix_timestamp(raw.updated).ok())
                .flatten(),
            game_versions: target("game")
                .map(|game| game.version.clone())
                .into_iter()
                .collect(),
            loaders: target("modloader")
                .and_then(|loader| Loader::parse(&loader.name))
                .map(|loader| loader.as_str().to_owned())
                .into_iter()
                .collect(),
            name: raw.name,
            side: Side::Unknown,
            file_name: None,
            size_bytes: 0,
            dependencies: Vec::new(),
            blocked: false,
            external_url: None,
            page_url: format!("https://www.feed-the-beast.com/modpacks/{pack}"),
        },
        file: None,
        server_pack: None,
    }
}

pub(super) async fn versions(call: &Call<'_>, id: u64) -> Result<Vec<Version>, Fault> {
    let mut found = pack(call, id).await?.versions;
    found.sort_by_key(|version| std::cmp::Reverse(version.id));
    Ok(found
        .into_iter()
        .map(|version| version_of(id, version))
        .collect())
}

pub(super) async fn version(call: &Call<'_>, pack: u64, id: u64) -> Result<Version, Fault> {
    versions(call, pack)
        .await?
        .into_iter()
        .find(|version| version.info.id == id.to_string())
        .ok_or(Fault::Gone)
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    targets: Vec<Target>,
    #[serde(default)]
    specs: Option<Specs>,
    #[serde(default)]
    files: Vec<File>,
}

#[derive(Deserialize)]
struct Specs {
    #[serde(default)]
    recommended: u64,
}

#[derive(Deserialize)]
struct File {
    path: String,
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    sha1: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    clientonly: bool,
    #[serde(default)]
    curseforge: Option<serde_json::Value>,
}

/// `{ "project": "1", "file": "2" }`
fn ids(named: Option<&serde_json::Value>) -> Option<(u64, u64)> {
    let number = |name| {
        let value = named?.get(name)?;
        value.as_u64().or_else(|| value.as_str()?.parse().ok())
    };
    Some((number("project")?, number("file")?))
}

async fn manifest(call: &Call<'_>, pack: u64, version: u64) -> Result<Manifest, Fault> {
    get(call, &[&pack.to_string(), &version.to_string()]).await
}

pub(super) async fn files(
    call: &Call<'_>,
    pack: u64,
    version: u64,
) -> Result<Vec<PackFile>, Fault> {
    manifest(call, pack, version)
        .await?
        .files
        .into_iter()
        .filter(|file| !file.clientonly)
        .map(|file| {
            let folder = file.path.trim_end_matches('/');
            let joined = match folder {
                "" | "." => file.name,
                folder => format!("{folder}/{}", file.name),
            };
            // A list with a path that leads out, or a file without address or hash, is not
            // installed in part.
            let path = safe_path(&joined).ok_or(Fault::Unreachable)?.to_owned();
            let hash = Hash::sha1(file.sha1).filter(|_| !file.url.is_empty());
            Ok(PackFile {
                path,
                url: file.url,
                hashes: vec![hash.ok_or(Fault::Unreachable)?],
                size_bytes: file.size,
                curseforge: ids(file.curseforge.as_ref()),
            })
        })
        .collect()
}

pub(super) async fn needs(call: &Call<'_>, pack: u64, version: u64) -> Result<Needs, Fault> {
    let found = manifest(call, pack, version).await?;
    let target = |kind: &str| found.targets.iter().find(|target| target.kind == kind);
    Ok(Needs {
        loader_version: target("modloader").map(|loader| loader.version.clone()),
        java: target("runtime")
            .filter(|runtime| runtime.name == "java")
            .and_then(|java| java.version.split('.').next()?.parse().ok()),
        memory_bytes: found
            .specs
            .map(|specs| specs.recommended.saturating_mul(1024 * 1024))
            .filter(|bytes| *bytes > 0),
    })
}
