//! `https://api.modrinth.com/v2`. No key.

use std::collections::HashMap;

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

pub(super) async fn test(call: &Call<'_>) -> Result<(), Fault> {
    let _: serde_json::Value = call.get(&["search"], &[("limit", "1")]).await?;
    Ok(())
}

/// The names Modrinth has for what runs on this loader.
pub(super) fn loaders(loader: Loader) -> &'static [&'static str] {
    match loader {
        Loader::Paper => &["paper", "spigot", "bukkit"],
        Loader::Purpur => &["purpur", "paper", "spigot", "bukkit"],
        Loader::Fabric => &["fabric"],
        Loader::Quilt => &["quilt", "fabric"],
        Loader::Forge => &["forge"],
        Loader::Neoforge => &["neoforge"],
    }
}

fn side(environment: &str) -> Side {
    match environment {
        "client_only" | "singleplayer_only" => Side::Client,
        "server_only" | "dedicated_server_only" | "server_only_client_optional" => Side::Server,
        "" | "unknown" => Side::Unknown,
        _ => Side::Both,
    }
}

fn page_url(slug: &str) -> String {
    format!("https://modrinth.com/project/{slug}")
}

#[derive(Deserialize)]
struct SearchAnswer {
    hits: Vec<SearchHit>,
    total_hits: u64,
}

#[derive(Deserialize)]
struct SearchHit {
    project_id: String,
    slug: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    environment: Vec<String>,
}

pub(super) async fn search(call: &Call<'_>, search: &Search<'_>) -> Result<Found, Fault> {
    let kind = match search.fit.kind {
        Kind::Mods => "mod",
        Kind::Plugins => "plugin",
        _ => "modpack",
    };
    let mut facets = vec![vec![format!("project_type:{kind}")]];
    if let Some(loader) = search.fit.loader {
        facets.push(
            loaders(loader)
                .iter()
                .map(|name| format!("categories:{name}"))
                .collect(),
        );
    }
    if let Some(version) = search.fit.game_version {
        facets.push(vec![format!("versions:{version}")]);
    }
    let facets = json!(facets).to_string();
    let offset = (search.page.saturating_sub(1) * PAGE).to_string();
    let limit = PAGE.to_string();
    let query = [
        ("query", search.text),
        ("facets", &facets),
        ("offset", &offset),
        ("limit", &limit),
    ];
    let answer: SearchAnswer = call.get(&["search"], &query).await?;
    let more = u64::from(search.page) * u64::from(PAGE) < answer.total_hits;
    let hits = answer
        .hits
        .into_iter()
        .map(|hit| Hit {
            item: ContentItem {
                source: Source::Modrinth,
                page_url: page_url(&hit.slug),
                project_id: hit.project_id,
                title: hit.title,
                summary: hit.description,
                author: hit.author,
                downloads: hit.downloads,
                icon_url: hit.icon_url.filter(|url| !url.is_empty()),
                side: hit.environment.first().map_or(Side::Unknown, |e| side(e)),
                also: Vec::new(),
            },
            sha1: Vec::new(),
        })
        .collect();
    Ok(Found { hits, more })
}

#[derive(Deserialize)]
struct ProjectAnswer {
    id: String,
    slug: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    icon_url: Option<String>,
    project_type: String,
}

pub(super) async fn project(call: &Call<'_>, kind: Kind, id: &str) -> Result<Project, Fault> {
    let found: ProjectAnswer = call.get(&["project", id], &[]).await?;
    // A plugin is a project of the type `mod` with other loaders.
    if (kind == Kind::Modpacks) != (found.project_type == "modpack") {
        return Err(Fault::Gone);
    }
    Ok(Project {
        page_url: page_url(&found.slug),
        id: found.id,
        title: found.title,
        summary: found.description,
        icon_url: found.icon_url.filter(|url| !url.is_empty()),
    })
}

#[derive(Deserialize)]
struct RawVersion {
    id: String,
    project_id: String,
    version_number: String,
    version_type: String,
    #[serde(default, with = "time::serde::rfc3339::option")]
    date_published: Option<OffsetDateTime>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
    #[serde(default)]
    environment: Option<String>,
    #[serde(default)]
    dependencies: Vec<RawDependency>,
    files: Vec<RawFile>,
}

#[derive(Deserialize)]
struct RawDependency {
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    version_id: Option<String>,
    #[serde(default)]
    file_name: Option<String>,
    dependency_type: String,
}

#[derive(Deserialize)]
struct RawFile {
    filename: String,
    url: String,
    #[serde(default)]
    primary: bool,
    size: u64,
    hashes: RawHashes,
}

#[derive(Deserialize)]
struct RawHashes {
    #[serde(default)]
    sha1: Option<String>,
    #[serde(default)]
    sha512: Option<String>,
}

fn version_of(raw: RawVersion) -> Version {
    let main = raw
        .files
        .iter()
        .position(|file| file.primary)
        .unwrap_or_default();
    // A name that is not one part of a path is no file that can be installed.
    let file = raw
        .files
        .into_iter()
        .nth(main)
        .filter(|file| !file.filename.contains('/') && safe_path(&file.filename).is_some())
        .map(|file| FileRef {
            name: file.filename,
            url: Some(file.url),
            hashes: [
                file.hashes.sha1.and_then(Hash::sha1),
                file.hashes.sha512.and_then(Hash::sha512),
            ]
            .into_iter()
            .flatten()
            .collect(),
            size_bytes: file.size,
        });
    let dependencies = raw
        .dependencies
        .into_iter()
        .map(|dependency| ContentDependency {
            project_id: dependency.project_id,
            version_id: dependency.version_id,
            name: dependency.file_name,
            kind: match dependency.dependency_type.as_str() {
                "required" => DependencyKind::Required,
                "incompatible" => DependencyKind::Incompatible,
                "embedded" => DependencyKind::Embedded,
                _ => DependencyKind::Optional,
            },
            external_url: None,
        })
        .collect();
    Version {
        info: ContentVersion {
            source: Source::Modrinth,
            page_url: format!("{}/version/{}", page_url(&raw.project_id), raw.id),
            project_id: raw.project_id,
            id: raw.id,
            name: raw.version_number,
            channel: match raw.version_type.as_str() {
                "release" => ReleaseChannel::Release,
                "alpha" => ReleaseChannel::Alpha,
                _ => ReleaseChannel::Beta,
            },
            published_at: raw.date_published,
            game_versions: raw.game_versions,
            loaders: raw.loaders,
            side: raw.environment.as_deref().map_or(Side::Unknown, side),
            file_name: file.as_ref().map(|file| file.name.clone()),
            size_bytes: file.as_ref().map_or(0, |file| file.size_bytes),
            dependencies,
            blocked: false,
            external_url: None,
        },
        file,
        server_pack: None,
    }
}

pub(super) async fn versions(
    call: &Call<'_>,
    id: &str,
    fit: &Fit<'_>,
) -> Result<Vec<Version>, Fault> {
    let mut query = vec![("include_changelog", "false".to_owned())];
    if let Some(loader) = fit.loader {
        query.push(("loaders", json!(loaders(loader)).to_string()));
    }
    if let Some(version) = fit.game_version {
        query.push(("game_versions", json!([version]).to_string()));
    }
    let query: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let found: Vec<RawVersion> = call.get(&["project", id, "version"], &query).await?;
    Ok(found.into_iter().map(version_of).collect())
}

pub(super) async fn version(call: &Call<'_>, project: &str, id: &str) -> Result<Version, Fault> {
    let found: RawVersion = call.get(&["version", id], &[]).await?;
    if found.project_id != project {
        return Err(Fault::Gone);
    }
    Ok(version_of(found))
}

pub(super) async fn by_hash(
    call: &Call<'_>,
    algorithm: &str,
    hashes: &[String],
) -> Result<HashMap<String, Version>, Fault> {
    let mut all = HashMap::new();
    for hashes in hashes.chunks(500) {
        let body = json!({ "hashes": hashes, "algorithm": algorithm });
        let found: HashMap<String, RawVersion> = call.post(&["version_files"], &body).await?;
        all.extend(
            found
                .into_iter()
                .map(|(hash, version)| (hash, version_of(version))),
        );
    }
    Ok(all)
}

/// The titles of these projects, by ID.
pub(super) async fn titles(
    call: &Call<'_>,
    ids: &[String],
) -> Result<HashMap<String, String>, Fault> {
    #[derive(Deserialize)]
    struct Titled {
        id: String,
        title: String,
    }
    let mut all = HashMap::new();
    for ids in ids.chunks(100) {
        let ids = json!(ids).to_string();
        let found: Vec<Titled> = call.get(&["projects"], &[("ids", &ids)]).await?;
        all.extend(found.into_iter().map(|p| (p.id, p.title)));
    }
    Ok(all)
}

/// For each SHA-512 the newest release of its project that fits.
pub(super) async fn updates(
    call: &Call<'_>,
    hashes: &[String],
    loader: Loader,
    game_version: &str,
) -> Result<HashMap<String, Version>, Fault> {
    let mut all = HashMap::new();
    for hashes in hashes.chunks(500) {
        let body = json!({
            "hashes": hashes,
            "algorithm": "sha512",
            "loaders": loaders(loader),
            "game_versions": [game_version],
            "version_types": ["release"],
        });
        let found: HashMap<String, RawVersion> =
            call.post(&["version_files", "update"], &body).await?;
        all.extend(found.into_iter().map(|(hash, v)| (hash, version_of(v))));
    }
    Ok(all)
}

/// A version by its ID alone, such as a dependency names it.
pub(super) async fn any_version(call: &Call<'_>, id: &str) -> Result<Version, Fault> {
    let found: RawVersion = call.get(&["version", id], &[]).await?;
    Ok(version_of(found))
}
