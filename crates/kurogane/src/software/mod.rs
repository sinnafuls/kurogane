//! Which versions of each server software there are, asked of its source and kept for a while.
//! What is installed is downloaded by the templates' own scripts, on the node.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::{StreamExt, TryStreamExt, stream};
use kurogane_core::changes::{LoaderVersion, SoftwareKind, SoftwareVersion};
use reqwest::Client;
use serde::{Deserialize, de::DeserializeOwned};
use tokio::time::Instant;

use crate::changes::held;

pub const USER_AGENT: &str = concat!(
    "kurogane/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/sinnafuls/kurogane)"
);
const KEPT: Duration = Duration::from_secs(10 * 60);
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_BYTES: usize = 8 * 1024 * 1024;
/// Versions that are asked for their Java version at once.
const AT_ONCE: usize = 16;

const MOJANG: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const PAPER: &str = "https://fill.papermc.io/v3/projects/paper";
const PURPUR: &str = "https://api.purpurmc.org/v2/purpur";
const FABRIC: &str = "https://meta.fabricmc.net/v2/versions";
const QUILT: &str = "https://meta.quiltmc.org/v3/versions";
const FORGE: &str =
    "https://files.minecraftforge.net/net/minecraftforge/forge/maven-metadata.json";
const FORGE_PROMOTED: &str =
    "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";
const NEOFORGE: &str =
    "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge";
const NEOFORGE_FIRST: &str =
    "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/forge";

/// The source did not answer, or not with what it should.
#[derive(Debug)]
pub struct Unavailable;

/// An answer, and when it stops being used. None is never.
type Kept = (Option<Instant>, Arc<Vec<u8>>);

#[derive(Default)]
pub struct Cache {
    lists: Mutex<HashMap<String, Kept>>,
    /// By the address of a version's description, which never changes.
    java: Mutex<HashMap<String, u32>>,
}

impl Cache {
    /// Answers `url` with `body` from now on, for tests.
    pub(crate) fn seed(&self, url: &str, body: Vec<u8>) {
        held(&self.lists).insert(url.to_owned(), (None, Arc::new(body)));
    }

    async fn bytes(&self, url: &str) -> Result<Arc<Vec<u8>>, Unavailable> {
        {
            let mut lists = held(&self.lists);
            let now = Instant::now();
            lists.retain(|_, (until, _)| until.is_none_or(|until| until > now));
            if let Some((_, body)) = lists.get(url) {
                return Ok(body.clone());
            }
        }
        let body = Arc::new(fetch(url).await.inspect_err(|_| {
            tracing::warn!(url, "a list of versions could not be had");
        })?);
        let until = Some(Instant::now() + KEPT);
        held(&self.lists).insert(url.to_owned(), (until, body.clone()));
        Ok(body)
    }

    async fn json<T: DeserializeOwned>(&self, url: &str) -> Result<T, Unavailable> {
        serde_json::from_slice(&self.bytes(url).await?).map_err(|_| Unavailable)
    }

    /// The Minecraft releases that have a server, newest first, with where each is described.
    async fn releases(&self) -> Result<Vec<(String, String)>, Unavailable> {
        #[derive(Deserialize)]
        struct Manifest {
            versions: Vec<Version>,
        }
        #[derive(Deserialize)]
        struct Version {
            id: String,
            #[serde(rename = "type")]
            kind: String,
            url: String,
        }
        let manifest: Manifest = self.json(MOJANG).await?;
        Ok(manifest
            .versions
            .into_iter()
            .filter(|v| v.kind == "release" && numbers(&v.id) >= vec![1, 2, 5])
            .map(|v| (v.id, v.url))
            .collect())
    }

    async fn java(&self, url: String) -> Result<u32, Unavailable> {
        #[derive(Deserialize)]
        struct Description {
            #[serde(rename = "javaVersion")]
            java: Option<Java>,
        }
        #[derive(Deserialize)]
        struct Java {
            #[serde(rename = "majorVersion")]
            major: u32,
        }
        if let Some(java) = held(&self.java).get(&url) {
            return Ok(*java);
        }
        let description: Description = self.json(&url).await?;
        // The oldest name none, and run on 8.
        let java = description.java.map_or(8, |java| java.major);
        held(&self.java).insert(url, java);
        Ok(java)
    }

    /// The releases there is `kind` for, newest first, each with where it is described.
    async fn offered(&self, kind: SoftwareKind) -> Result<Vec<(String, String)>, Unavailable> {
        let releases = self.releases().await?;
        let has: HashSet<String> = match kind {
            SoftwareKind::Vanilla => return Ok(releases),
            SoftwareKind::Paper => {
                #[derive(Deserialize)]
                struct Project {
                    versions: HashMap<String, Vec<String>>,
                }
                let project: Project = self.json(PAPER).await?;
                project.versions.into_values().flatten().collect()
            }
            SoftwareKind::Purpur => {
                #[derive(Deserialize)]
                struct Project {
                    versions: Vec<String>,
                }
                self.json::<Project>(PURPUR)
                    .await?
                    .versions
                    .into_iter()
                    .collect()
            }
            SoftwareKind::Fabric | SoftwareKind::Quilt => {
                #[derive(Deserialize)]
                struct Game {
                    version: String,
                }
                let base = if kind == SoftwareKind::Fabric {
                    FABRIC
                } else {
                    QUILT
                };
                let games: Vec<Game> = self.json(&format!("{base}/game")).await?;
                games.into_iter().map(|game| game.version).collect()
            }
            SoftwareKind::Forge => self
                .json::<HashMap<String, Vec<String>>>(FORGE)
                .await?
                .into_keys()
                // Older ones cannot be installed by the template.
                .filter(|version| numbers(version) >= vec![1, 8])
                .collect(),
            SoftwareKind::Neoforge => {
                let mut has: HashSet<String> = self
                    .neoforge()
                    .await?
                    .iter()
                    .filter_map(|version| minecraft_of(version))
                    .collect();
                has.insert("1.20.1".into());
                has
            }
        };
        Ok(releases
            .into_iter()
            .filter(|(version, _)| has.contains(version))
            .collect())
    }

    async fn neoforge(&self) -> Result<Vec<String>, Unavailable> {
        #[derive(Deserialize)]
        struct Versions {
            versions: Vec<String>,
        }
        Ok(self.json::<Versions>(NEOFORGE).await?.versions)
    }

    /// The releases there is `kind` for, newest first.
    pub async fn versions(
        &self,
        kind: SoftwareKind,
    ) -> Result<Vec<SoftwareVersion>, Unavailable> {
        let offered = self.offered(kind).await?;
        stream::iter(offered)
            .map(|(version, url)| async move {
                let java = self.java(url).await?;
                Ok(SoftwareVersion { version, java })
            })
            .buffered(AT_ONCE)
            .try_collect()
            .await
    }

    /// The Java version of a release there is `kind` for. None when there is no such release.
    pub async fn java_of(
        &self,
        kind: SoftwareKind,
        version: &str,
    ) -> Result<Option<u32>, Unavailable> {
        let offered = self.offered(kind).await?;
        match offered.into_iter().find(|(id, _)| id == version) {
            Some((_, url)) => self.java(url).await.map(Some),
            None => Ok(None),
        }
    }

    /// The loader's versions for a release, newest first. `version` is one there is `kind` for.
    pub async fn loaders(
        &self,
        kind: SoftwareKind,
        version: &str,
    ) -> Result<Vec<LoaderVersion>, Unavailable> {
        #[derive(Deserialize)]
        struct Entry {
            loader: Loader,
        }
        #[derive(Deserialize)]
        struct Loader {
            version: String,
            stable: Option<bool>,
        }
        let mut loaders: Vec<LoaderVersion> = match kind {
            SoftwareKind::Paper | SoftwareKind::Purpur | SoftwareKind::Vanilla => Vec::new(),
            SoftwareKind::Fabric => {
                let url = format!("{FABRIC}/loader/{version}");
                let entries: Vec<Entry> = self.json(&url).await?;
                return Ok(entries
                    .into_iter()
                    .map(|entry| LoaderVersion {
                        stable: entry.loader.stable == Some(true),
                        version: entry.loader.version,
                    })
                    .collect());
            }
            SoftwareKind::Quilt => {
                let url = format!("{QUILT}/loader/{version}");
                let entries: Vec<Entry> = self.json(&url).await?;
                entries
                    .into_iter()
                    .map(|entry| LoaderVersion {
                        stable: !entry.loader.version.contains('-'),
                        version: entry.loader.version,
                    })
                    .collect()
            }
            SoftwareKind::Forge => {
                let all: HashMap<String, Vec<String>> = self.json(FORGE).await?;
                #[derive(Deserialize)]
                struct Promoted {
                    promos: HashMap<String, String>,
                }
                let promoted: Promoted = self.json(FORGE_PROMOTED).await?;
                let recommended = promoted
                    .promos
                    .get(&format!("{version}-recommended"))
                    .or_else(|| promoted.promos.get(&format!("{version}-latest")));
                let (before, after) = (format!("{version}-"), format!("-{version}"));
                all.get(version)
                    .into_iter()
                    .flatten()
                    .map(|full| {
                        let full = full.strip_prefix(&before).unwrap_or(full);
                        full.strip_suffix(&after).unwrap_or(full)
                    })
                    .map(|loader| LoaderVersion {
                        stable: recommended.is_some_and(|wanted| wanted == loader),
                        version: loader.to_owned(),
                    })
                    .collect()
            }
            SoftwareKind::Neoforge => {
                let all = if version == "1.20.1" {
                    #[derive(Deserialize)]
                    struct Versions {
                        versions: Vec<String>,
                    }
                    let first: Versions = self.json(NEOFORGE_FIRST).await?;
                    first
                        .versions
                        .iter()
                        .filter_map(|v| v.strip_prefix("1.20.1-"))
                        .map(str::to_owned)
                        .collect()
                } else {
                    let mut all = self.neoforge().await?;
                    all.retain(|v| minecraft_of(v).as_deref() == Some(version));
                    all
                };
                all.into_iter()
                    .map(|loader| LoaderVersion {
                        stable: !loader.contains('-'),
                        version: loader,
                    })
                    .collect()
            }
        };
        loaders.sort_by_cached_key(|l| std::cmp::Reverse(numbers(&l.version)));
        Ok(loaders)
    }
}

/// The numbers of a version, to compare two by.
pub(crate) fn numbers(version: &str) -> Vec<u64> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse().ok())
        .collect()
}

/// Which Minecraft a version of NeoForge is for: `21.1.x` is for 1.21.1, `21.0.x` for 1.21,
/// `26.1.0.x` for 26.1 and `26.1.2.x` for 26.1.2.
fn minecraft_of(neoforge: &str) -> Option<String> {
    let release = neoforge.split(['-', '+']).next()?;
    let parts: Vec<u32> = release
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    match parts[..] {
        [minor @ 20..=25, 0, _] => Some(format!("1.{minor}")),
        [minor @ 20..=25, patch, _] => Some(format!("1.{minor}.{patch}")),
        [year @ 26..=u32::MAX, drop, 0, _] => Some(format!("{year}.{drop}")),
        [year @ 26..=u32::MAX, drop, patch, _] => Some(format!("{year}.{drop}.{patch}")),
        _ => None,
    }
}

async fn fetch(url: &str) -> Result<Vec<u8>, Unavailable> {
    // An error says that there is one already.
    let _ = crate::gateway::authority::provider().install_default();
    let client = Client::builder()
        .https_only(true)
        .user_agent(USER_AGENT)
        .timeout(TIMEOUT)
        .build()
        .map_err(|_| Unavailable)?;
    let mut answer = client.get(url).send().await.map_err(|_| Unavailable)?;
    if !answer.status().is_success() {
        return Err(Unavailable);
    }
    let mut body = Vec::new();
    while let Some(piece) = answer.chunk().await.map_err(|_| Unavailable)? {
        if body.len() + piece.len() > MAX_BYTES {
            return Err(Unavailable);
        }
        body.extend_from_slice(&piece);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::{minecraft_of, numbers};

    #[test]
    fn a_neoforge_version_says_its_minecraft() {
        let of = |v| minecraft_of(v);
        assert_eq!(of("21.1.209").as_deref(), Some("1.21.1"));
        assert_eq!(of("21.0.167").as_deref(), Some("1.21"));
        assert_eq!(of("20.4.237").as_deref(), Some("1.20.4"));
        assert_eq!(of("26.1.0.5-beta").as_deref(), Some("26.1"));
        assert_eq!(of("26.1.2.40").as_deref(), Some("26.1.2"));
        assert_eq!(of("0.25w14craftmine.3-beta"), None);
        assert!(numbers("47.10.1") > numbers("47.9.9"));
    }
}
