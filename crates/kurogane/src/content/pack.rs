//! The manifests of packs: `modrinth.index.json` of a `.mrpack` and `manifest.json` of a
//! CurseForge `.zip`. Neither the archive nor what is in it is trusted.

use std::{
    collections::HashSet,
    io::{Cursor, Read, Seek},
};

use kurogane_core::content::Loader;
use serde::Deserialize;

use super::{Hash, PACK_HOSTS};

pub const MODRINTH_INDEX: &str = "modrinth.index.json";
pub const CURSEFORGE_MANIFEST: &str = "manifest.json";
/// The largest archive that is read into memory for its manifest.
pub const MOST_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
const MOST_ENTRIES: usize = 100_000;
const MOST_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum BadPack {
    #[error("The file is not a pack that can be read.")]
    Unreadable,
    #[error("The pack is too large.")]
    TooLarge,
    #[error("The pack names a path that is not allowed.")]
    Path,
}

/// A path inside the server's files: relative, of plain names. A leading `./` is dropped.
#[must_use]
pub fn safe_path(path: &str) -> Option<&str> {
    let path = path.strip_prefix("./").unwrap_or(path);
    let part = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part.len() <= 255
            && !part
                .chars()
                .any(|c| c.is_control() || c == '\\' || c == ':')
    };
    (path.len() <= 4096 && path.split('/').all(part)).then_some(path)
}

/// The one entry of that exact name, never more of it than a manifest can be. Blocking.
pub fn read_entry(archive: &[u8], name: &str) -> Result<Vec<u8>, BadPack> {
    read_entry_of(Cursor::new(archive), name)
}

/// [`read_entry`] of an archive that is not held in memory. Blocking.
pub fn read_entry_of(archive: impl Read + Seek, name: &str) -> Result<Vec<u8>, BadPack> {
    let mut zip = zip::ZipArchive::new(archive).map_err(|_| BadPack::Unreadable)?;
    if zip.len() > MOST_ENTRIES {
        return Err(BadPack::TooLarge);
    }
    let entry = zip.by_name(name).map_err(|_| BadPack::Unreadable)?;
    let mut bytes = Vec::new();
    // What comes out is counted: the size that the archive declares can say anything.
    entry
        .take(MOST_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| BadPack::Unreadable)?;
    if bytes.len() as u64 > MOST_MANIFEST_BYTES {
        return Err(BadPack::TooLarge);
    }
    Ok(bytes)
}

#[derive(Debug, Eq, PartialEq)]
pub struct IndexFile {
    pub path: String,
    /// SHA-1 and SHA-512.
    pub hashes: Vec<Hash>,
    pub size_bytes: u64,
    /// Whether the index says if a server takes it.
    pub side_given: bool,
    /// Those on a host that files are taken from, in the order of the index.
    pub urls: Vec<String>,
}

/// What a server takes from a `.mrpack`. Then `overrides` and `server-overrides` go on top.
#[derive(Debug)]
pub struct Index {
    pub name: String,
    pub version: String,
    pub minecraft: Option<String>,
    pub loader: Option<Loader>,
    pub loader_version: Option<String>,
    pub files: Vec<IndexFile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawIndex {
    format_version: u32,
    game: String,
    version_id: String,
    name: String,
    files: Vec<RawFile>,
    dependencies: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFile {
    path: String,
    hashes: RawHashes,
    #[serde(default)]
    env: Option<Env>,
    downloads: Vec<String>,
    file_size: u64,
}

#[derive(Deserialize)]
struct RawHashes {
    sha1: String,
    sha512: String,
}

#[derive(Deserialize)]
struct Env {
    #[serde(default)]
    server: Option<String>,
}

fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn allowed_url(text: &str) -> bool {
    url::Url::parse(text).is_ok_and(|url| {
        url.scheme() == "https"
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.host_str().is_some_and(|host| {
                PACK_HOSTS.iter().any(|allowed| {
                    allowed
                        .strip_prefix('*')
                        .map_or(host == *allowed, |suffix| host.ends_with(suffix))
                })
            })
    })
}

/// Reads `modrinth.index.json`. Files that a server does not take are left out.
pub fn parse_index(json: &[u8]) -> Result<Index, BadPack> {
    let raw: RawIndex = serde_json::from_slice(json).map_err(|_| BadPack::Unreadable)?;
    if raw.format_version != 1 || raw.game != "minecraft" {
        return Err(BadPack::Unreadable);
    }
    if raw.files.len() > MOST_ENTRIES {
        return Err(BadPack::TooLarge);
    }
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for file in raw.files {
        let path = safe_path(&file.path).ok_or(BadPack::Path)?.to_owned();
        let server = file.env.and_then(|env| env.server);
        if server.as_deref() == Some("unsupported") {
            continue;
        }
        let urls: Vec<String> = file
            .downloads
            .into_iter()
            .filter(|url| allowed_url(url))
            .collect();
        let hashes = file.hashes;
        if urls.is_empty()
            || !is_hex(&hashes.sha1, 40)
            || !is_hex(&hashes.sha512, 128)
            || !seen.insert(path.clone())
        {
            return Err(BadPack::Unreadable);
        }
        files.push(IndexFile {
            path,
            hashes: vec![Hash::Sha1(hashes.sha1), Hash::Sha512(hashes.sha512)],
            size_bytes: file.file_size,
            side_given: server.is_some(),
            urls,
        });
    }
    let mut dependencies = raw.dependencies;
    let minecraft = dependencies.remove("minecraft");
    let loader = [
        ("fabric-loader", Loader::Fabric),
        ("quilt-loader", Loader::Quilt),
        ("forge", Loader::Forge),
        ("neoforge", Loader::Neoforge),
    ]
    .into_iter()
    .find_map(|(key, loader)| Some((loader, dependencies.remove(key)?)));
    Ok(Index {
        name: raw.name,
        version: raw.version_id,
        minecraft,
        loader: loader.as_ref().map(|(loader, _)| *loader),
        loader_version: loader.map(|(_, version)| version),
        files,
    })
}

/// A file that a CurseForge manifest names by its IDs.
#[derive(Debug, Eq, PartialEq)]
pub struct ManifestFile {
    pub project_id: u64,
    pub file_id: u64,
    pub required: bool,
}

#[derive(Debug)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub minecraft: Option<String>,
    pub loader: Option<Loader>,
    pub loader_version: Option<String>,
    pub memory_bytes: Option<u64>,
    pub files: Vec<ManifestFile>,
    /// The folder of the archive that is copied over the server's files.
    pub overrides: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawManifest {
    manifest_type: String,
    manifest_version: u32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    minecraft: RawMinecraft,
    #[serde(default)]
    files: Vec<RawReference>,
    #[serde(default)]
    overrides: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMinecraft {
    version: String,
    #[serde(default)]
    mod_loaders: Vec<RawLoader>,
    #[serde(default, rename = "recommendedRam")]
    recommended_ram: Option<u64>,
}

#[derive(Deserialize)]
struct RawLoader {
    id: String,
    #[serde(default)]
    primary: bool,
}

#[derive(Deserialize)]
struct RawReference {
    #[serde(rename = "projectID")]
    project_id: u64,
    #[serde(rename = "fileID")]
    file_id: u64,
    #[serde(default = "yes")]
    required: bool,
}

fn yes() -> bool {
    true
}

pub fn parse_manifest(json: &[u8]) -> Result<Manifest, BadPack> {
    let raw: RawManifest = serde_json::from_slice(json).map_err(|_| BadPack::Unreadable)?;
    if raw.manifest_type != "minecraftModpack" || raw.manifest_version != 1 {
        return Err(BadPack::Unreadable);
    }
    if raw.files.len() > MOST_ENTRIES {
        return Err(BadPack::TooLarge);
    }
    let overrides = raw.overrides.as_deref().unwrap_or("overrides");
    let overrides = safe_path(overrides).ok_or(BadPack::Path)?.to_owned();
    let loaders = &raw.minecraft.mod_loaders;
    let loader = loaders
        .iter()
        .find(|loader| loader.primary)
        .or_else(|| loaders.first())
        .and_then(|loader| loader.id.split_once('-'))
        .and_then(|(name, version)| Some((Loader::parse(name)?, version.to_owned())));
    Ok(Manifest {
        name: raw.name,
        version: raw.version,
        minecraft: Some(raw.minecraft.version),
        loader: loader.as_ref().map(|(loader, _)| *loader),
        loader_version: loader.map(|(_, version)| version),
        memory_bytes: raw
            .minecraft
            .recommended_ram
            .map(|mib| mib.saturating_mul(1024 * 1024)),
        files: raw
            .files
            .into_iter()
            .map(|file| ManifestFile {
                project_id: file.project_id,
                file_id: file.file_id,
                required: file.required,
            })
            .collect(),
        overrides,
    })
}
