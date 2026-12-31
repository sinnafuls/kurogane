//! What installing a modpack comes to: everything that will be downloaded or unpacked, what
//! goes, and what the server runs afterwards. Neither a pack nor a source is trusted.

use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};

use kurogane_core::{
    ErrorCode,
    changes::{Change, SoftwareKind},
    content::{Loader, Side, Source},
};
use kurogane_db::{changes::Wanted, installed::PackRow, servers::ServerRow};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use uuid::Uuid;

use super::{MOST_ENTRIES, hex, name_of};
use crate::{
    AppState, Problem,
    api::servers::{software_change, tools},
    changes::{self, Plan, Record, files::FileStep},
    content::{self, Download, Hash, Session, Version, pack},
};

/// The largest pack archive.
const MOST_PACK_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// The most that is unpacked on the panel's own disk, whatever the server may take.
const MOST_UNPACKED_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// How much of a pack is unpacked for a server with this disk limit, where 0 is none.
fn most_unpacked(disk_limit: u64) -> u64 {
    match disk_limit {
        0 => MOST_UNPACKED_BYTES,
        limit => limit.min(MOST_UNPACKED_BYTES),
    }
}
/// Where the unpacked part of a pack is put on the server, and removed from again.
const ON_SERVER: &str = ".kurogane-pack.zip";
/// Names at the top of a server that only its players and admins write.
const PLAYERS: [&str; 5] = [
    "ops.json",
    "whitelist.json",
    "banned-players.json",
    "banned-ips.json",
    "usercache.json",
];

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum Origin {
    Source {
        source: Source,
        project_id: String,
        version_id: String,
    },
    /// An archive in the server's files.
    Upload { path: String },
}

/// What was asked for.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Asked {
    pub origin: Origin,
    pub new_world: bool,
    pub accept_eula: bool,
    /// What was installed when this was asked for, which a rollback puts back.
    pub previous: Option<PackRow>,
}

pub(crate) enum Outcome {
    Ready {
        plan: Box<Plan>,
        title: String,
    },
    /// What people have to bring, with what each must be.
    Waiting {
        blocked: serde_json::Value,
        title: String,
    },
}

/// Where a received file is kept.
pub(crate) fn received(spool: &Path, file: u64) -> PathBuf {
    spool.join("blocked").join(file.to_string())
}

/// Puts CurseForge's names on what a change waits for. Without it they keep the neutral ones.
pub(crate) async fn name_blocked(state: &AppState, change: &mut Change) {
    let Some(shown) = &mut change.blocked else {
        return;
    };
    let Ok(wanted) = changes::wanted(state, change.id).await else {
        return;
    };
    let ids: Vec<u64> = wanted.iter().map(|w| w.file).collect();
    let Ok(versions) = content::curseforge_named(state, &ids).await else {
        return;
    };
    for (shown, wanted) in shown.iter_mut().zip(wanted) {
        let id = wanted.file.to_string();
        let found = versions.iter().find(|v| v.info.id == id);
        if let Some((version, file)) = found.and_then(|v| Some((v, v.file.as_ref()?))) {
            shown.name.clone_from(&file.name);
            shown.page_url.clone_from(&version.info.page_url);
        }
    }
}

fn refused(why: impl Into<String>) -> Problem {
    Problem::new(ErrorCode::Conflict, why)
}

fn unreadable(error: impl std::fmt::Display) -> Problem {
    refused(error.to_string())
}

fn disk(error: std::io::Error) -> Problem {
    Problem::internal(&anyhow::Error::new(error))
}

/// What a pack must not write: the software the panel installs and starts, and who plays.
fn kept_out(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let first = lower.split('/').next().unwrap_or_default();
    if matches!(first, "libraries" | "versions") || first.starts_with(".kurogane") {
        return true;
    }
    if lower.contains('/') {
        return false;
    }
    [".jar", ".sh", ".bat", ".cmd", ".ps1", ".exe"]
        .iter()
        .any(|end| lower.ends_with(end))
        || matches!(
            first,
            "eula.txt" | "launch.txt" | "unix_args.txt" | "win_args.txt" | "user_jvm_args.txt"
        )
        || PLAYERS.contains(&first)
}

fn within(path: &str, directories: &[String]) -> bool {
    let first = path.split('/').next().unwrap_or_default();
    directories.iter().any(|d| d == first)
}

/// One file the pack puts in place.
struct Put {
    path: String,
    sha1: String,
    size: u64,
    step: FileStep,
}

fn sha1_of(hashes: &[Hash]) -> Option<String> {
    hashes.iter().find_map(|hash| match hash {
        Hash::Sha1(hex) => Some(hex.to_ascii_lowercase()),
        _ => None,
    })
}

/// A file of a pack's own list, which never comes from CurseForge's hosts: see [`Download`].
fn listed(wanted: Download) -> Result<Put, Problem> {
    let path = wanted.path.clone();
    let sha1 = sha1_of(&wanted.hashes).ok_or_else(|| refused(format!("{path} has no SHA-1.")))?;
    Ok(Put {
        sha1,
        size: wanted.max_bytes,
        step: FileStep::Download(wanted),
        path,
    })
}

/// What is read from a pack and its source.
#[derive(Default)]
struct Read_ {
    name: String,
    version: String,
    minecraft: Option<String>,
    loader: Option<Loader>,
    loader_version: Option<String>,
    files: Vec<Put>,
    /// Archives whose folders are unpacked over the server, in this order.
    unpack: Vec<(PathBuf, Vec<String>)>,
    wanting: Vec<Wanted>,
}

impl Read_ {
    /// Notes a file that a person has to bring. Where it is, when they have.
    fn blocked(&mut self, spool: &Path, version: &Version) -> Result<Option<PathBuf>, Problem> {
        let file = version
            .file
            .as_ref()
            .ok_or_else(|| refused(format!("{} cannot be downloaded.", version.info.name)))?;
        sha1_of(&file.hashes)
            .ok_or_else(|| refused(format!("{} has no published hash.", file.name)))?;
        let number = |id: &str| {
            id.parse::<u64>()
                .map_err(|e| Problem::internal(&anyhow::Error::new(e)))
        };
        let (project, id) = (number(&version.info.project_id)?, number(&version.info.id)?);
        let at = received(spool, id);
        let there = at.is_file();
        if !self.wanting.iter().any(|w| w.file == id) {
            self.wanting.push(Wanted {
                project,
                file: id,
                received: there,
            });
        }
        Ok(there.then_some(at))
    }

    /// Takes a file of CurseForge as `path`: by its address, from what a person brought, or
    /// as one that is still wanted.
    fn curseforge_file(
        &mut self,
        spool: &Path,
        version: &Version,
        path: String,
    ) -> Result<(), Problem> {
        let cannot = || refused(format!("{path} cannot be downloaded."));
        let file = version.file.as_ref().ok_or_else(cannot)?;
        let sha1 = sha1_of(&file.hashes)
            .ok_or_else(|| refused(format!("{path} has no published hash.")))?;
        let size = file.size_bytes;
        let step = if !version.info.blocked {
            FileStep::Download(version.download(&path).ok_or_else(cannot)?)
        } else if self.blocked(spool, version)?.is_some() {
            FileStep::Upload {
                name: format!("blocked/{}", version.info.id),
                path: path.clone(),
            }
        } else {
            return Ok(());
        };
        self.files.push(Put {
            path,
            sha1,
            size,
            step,
        });
        Ok(())
    }

    fn missing(&self) -> bool {
        self.wanting.iter().any(|w| !w.received)
    }
}

pub(crate) async fn prepare(
    state: &AppState,
    server: &ServerRow,
    change: Uuid,
    asked: &Asked,
) -> Result<Outcome, Problem> {
    let spool = changes::spool(state, change);
    std::fs::create_dir_all(spool.join("blocked")).map_err(disk)?;
    let read = read(state, server, &spool, asked).await?;
    let title = format!("{} {}", read.name, read.version).trim().to_owned();
    if read.missing() {
        let blocked = serde_json::to_value(&read.wanting).map_err(|e| Problem::internal(&e))?;
        return Ok(Outcome::Waiting { blocked, title });
    }
    let plan = plan(state, server, &spool, asked, read).await?;
    Ok(Outcome::Ready {
        plan: Box::new(plan),
        title,
    })
}

async fn read(
    state: &AppState,
    server: &ServerRow,
    spool: &Path,
    asked: &Asked,
) -> Result<Read_, Problem> {
    let mut read = Read_::default();
    let archive = spool.join("pack.zip");
    match &asked.origin {
        Origin::Upload { path } => {
            changes::receive(state, server.id, path, &archive, MOST_PACK_BYTES).await?;
            manifest(state, spool, archive, &mut read, None).await?;
        }
        Origin::Source {
            source: Source::Ftb,
            project_id,
            version_id,
        } => ftb(state, spool, project_id, version_id, &mut read).await?,
        Origin::Source {
            source,
            project_id,
            version_id,
        } => {
            let session = content::open(state, *source).await?;
            let failed = |fault: content::Fault| fault.problem(*source);
            let version = session
                .version(project_id, version_id)
                .await
                .map_err(failed)?;
            let Some(at) = fetch(state, spool, &version, &archive, &mut read).await? else {
                // Not the source's name for it, which may not be stored.
                read.name = "Modpack".to_owned();
                return Ok(read);
            };
            let server_pack = version.server_pack.clone();
            manifest(
                state,
                spool,
                at,
                &mut read,
                server_pack.map(|id| (&session, project_id, id)),
            )
            .await?;
        }
    }
    Ok(read)
}

/// The archive of a version on the panel's disk. None when a person has to bring it first.
async fn fetch(
    state: &AppState,
    spool: &Path,
    version: &Version,
    to: &Path,
    read: &mut Read_,
) -> Result<Option<PathBuf>, Problem> {
    if version.info.blocked {
        return read.blocked(spool, version);
    }
    let mut wanted = version
        .download("pack")
        .ok_or_else(|| refused("This pack cannot be downloaded."))?;
    wanted.max_bytes = wanted.max_bytes.min(MOST_PACK_BYTES);
    changes::fetch_to(state, &wanted, to).await?;
    Ok(Some(to.to_owned()))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Problem> + Send + 'static,
) -> Result<T, Problem> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| Problem::internal(&e))?
}

fn open_zip(path: &Path) -> Result<zip::ZipArchive<File>, Problem> {
    let file = File::open(path).map_err(disk)?;
    let zip = zip::ZipArchive::new(file).map_err(|_| unreadable(pack::BadPack::Unreadable))?;
    if zip.len() > MOST_ENTRIES {
        return Err(unreadable(pack::BadPack::TooLarge));
    }
    Ok(zip)
}

/// Reads a `.mrpack` or a CurseForge `.zip`, and its server pack when there is one.
async fn manifest<'a>(
    state: &AppState,
    spool: &Path,
    archive: PathBuf,
    read: &mut Read_,
    server_pack: Option<(&Session<'a>, &String, String)>,
) -> Result<(), Problem> {
    let at = archive.clone();
    let (modrinth, json) = blocking(move || {
        let open = || File::open(&at).map_err(disk);
        match pack::read_entry_of(open()?, pack::MODRINTH_INDEX) {
            Ok(json) => Ok((true, json)),
            Err(pack::BadPack::Unreadable) => {
                pack::read_entry_of(open()?, pack::CURSEFORGE_MANIFEST)
                    .map(|json| (false, json))
                    .map_err(unreadable)
            }
            Err(error) => Err(unreadable(error)),
        }
    })
    .await?;
    if modrinth {
        let index = pack::parse_index(&json).map_err(unreadable)?;
        (read.name, read.version) = (index.name, index.version);
        (read.minecraft, read.loader) = (index.minecraft, index.loader);
        read.loader_version = index.loader_version;
        let unsided: Vec<String> = index
            .files
            .iter()
            .filter(|file| !file.side_given)
            .filter_map(|file| sha1_of(&file.hashes))
            .collect();
        let client = client_only(state, &unsided).await;
        for file in index.files {
            if kept_out(&file.path) || sha1_of(&file.hashes).is_some_and(|h| client.contains(&h)) {
                continue;
            }
            let url = file.urls.first().cloned().unwrap_or_default();
            let size = file.size_bytes;
            let wanted = Download::of_mrpack(url, file.path, file.hashes, size);
            read.files.push(Put {
                size,
                ..listed(wanted)?
            });
        }
        read.unpack.push((
            archive,
            vec!["overrides".to_owned(), "server-overrides".to_owned()],
        ));
        return Ok(());
    }
    let manifest = pack::parse_manifest(&json).map_err(unreadable)?;
    (read.name, read.version) = (manifest.name.clone(), manifest.version.clone());
    (read.minecraft, read.loader) = (manifest.minecraft.clone(), manifest.loader);
    read.loader_version = manifest.loader_version.clone();
    if let Some((session, project, id)) = server_pack {
        let version = session
            .version(project, &id)
            .await
            .map_err(|fault| fault.problem(Source::Curseforge))?;
        let to = spool.join("server.zip");
        if let Some(at) = fetch(state, spool, &version, &to, read).await? {
            let top = at.clone();
            let top = blocking(move || top_folder(&top)).await?;
            read.unpack.push((at, vec![top]));
        }
        return Ok(());
    }
    curseforge(state, spool, &manifest, read).await?;
    read.unpack.push((archive, vec![manifest.overrides]));
    Ok(())
}

/// The folder that everything of a server pack is in, or nothing.
fn top_folder(path: &Path) -> Result<String, Problem> {
    let zip = open_zip(path)?;
    let names: Vec<_> = zip
        .file_names()
        .collect::<Result<_, _>>()
        .map_err(|_| unreadable(pack::BadPack::Unreadable))?;
    let Some(first) = names.first().and_then(|name| name.split('/').next()) else {
        return Ok(String::new());
    };
    let first = first.to_owned();
    let inner = format!("{first}/mods/");
    if names
        .iter()
        .all(|name| name.split('/').next() == Some(first.as_str()))
        && names.iter().any(|name| name.starts_with(&inner))
    {
        Ok(first)
    } else {
        Ok(String::new())
    }
}

/// The SHA-1s among these that Modrinth knows as doing nothing on a server.
async fn client_only(state: &AppState, sha1: &[String]) -> HashSet<String> {
    if sha1.is_empty() {
        return HashSet::new();
    }
    let Ok(session) = content::open(state, Source::Modrinth).await else {
        return HashSet::new();
    };
    session
        .by_modrinth_hash("sha1", sha1)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, version)| version.info.side == Side::Client)
        .map(|(hash, _)| hash)
        .collect()
}

/// The files a CurseForge manifest names, for a pack without a server pack.
async fn curseforge(
    state: &AppState,
    spool: &Path,
    manifest: &pack::Manifest,
    read: &mut Read_,
) -> Result<(), Problem> {
    let ids: Vec<u64> = manifest
        .files
        .iter()
        .filter(|file| file.required)
        .map(|file| file.file_id)
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let session = content::open(state, Source::Curseforge).await?;
    let versions = session
        .curseforge_files(&ids)
        .await
        .map_err(|fault| fault.problem(Source::Curseforge))?;
    if let Some(gone) = ids
        .iter()
        .find(|id| !versions.iter().any(|v| v.info.id == id.to_string()))
    {
        return Err(refused(format!(
            "CurseForge no longer has file {gone}, which the pack needs."
        )));
    }
    let unsided: Vec<String> = versions
        .iter()
        .filter(|v| v.info.side == Side::Unknown)
        .filter_map(|v| sha1_of(&v.file.as_ref()?.hashes))
        .collect();
    let client = client_only(state, &unsided).await;
    for version in &versions {
        // A `.zip` is a resource or shader pack, which a server has no use for.
        let Some(file) = version.file.as_ref().filter(|f| f.name.ends_with(".jar")) else {
            continue;
        };
        let sha1 = sha1_of(&file.hashes).unwrap_or_default();
        if version.info.side == Side::Client || client.contains(&sha1) {
            continue;
        }
        let path = format!("mods/{}", file.name);
        read.curseforge_file(spool, version, path)?;
    }
    Ok(())
}

async fn ftb(
    state: &AppState,
    spool: &Path,
    project: &str,
    version: &str,
    read: &mut Read_,
) -> Result<(), Problem> {
    let session = content::open(state, Source::Ftb).await?;
    let failed = |fault: content::Fault| fault.problem(Source::Ftb);
    let found = session
        .project(content::Kind::Modpacks, project)
        .await
        .map_err(failed)?;
    let chosen = session.version(project, version).await.map_err(failed)?;
    let needs = session.ftb_needs(project, version).await.map_err(failed)?;
    read.name = found.title;
    read.version = chosen.info.name;
    read.minecraft = chosen.info.game_versions.first().cloned();
    read.loader = chosen.info.loaders.first().and_then(|l| Loader::parse(l));
    read.loader_version = needs.loader_version;
    // What is on CurseForge's hosts is asked of CurseForge, whose authors decide.
    let mut forge = Vec::new();
    for file in session.ftb_files(project, version).await.map_err(failed)? {
        if kept_out(&file.path) {
            continue;
        }
        if on_forge(&file.url) {
            forge.push(file);
            continue;
        }
        let size = file.size_bytes;
        let wanted = Download::of_pack(file.url, file.path, file.hashes, size);
        read.files.push(Put {
            size,
            ..listed(wanted)?
        });
    }
    ftb_from_curseforge(state, spool, forge, read).await
}

fn on_forge(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        url.host_str()
            .is_some_and(|host| host.trim_end_matches('.').ends_with("forgecdn.net"))
    })
}

async fn ftb_from_curseforge(
    state: &AppState,
    spool: &Path,
    files: Vec<content::PackFile>,
    read: &mut Read_,
) -> Result<(), Problem> {
    let mut named = Vec::new();
    for file in files {
        let ids = file.curseforge.ok_or_else(|| {
            refused(format!(
                "{} is on CurseForge's download host, and the pack does not say which \
                 CurseForge file it is.",
                file.path
            ))
        })?;
        named.push((ids, file));
    }
    if named.is_empty() {
        return Ok(());
    }
    let session = content::open(state, Source::Curseforge)
        .await
        .map_err(|_| {
            refused(
                "This pack has files from CurseForge. An administrator has to turn CurseForge on \
             and give it a key.",
            )
        })?;
    let ids: Vec<u64> = named.iter().map(|((_, id), _)| *id).collect();
    let versions = session
        .curseforge_files(&ids)
        .await
        .map_err(|fault| fault.problem(Source::Curseforge))?;
    for ((project, id), file) in named {
        let version = versions
            .iter()
            .find(|v| v.info.id == id.to_string() && v.info.project_id == project.to_string())
            .filter(|v| {
                let theirs = v.file.as_ref().and_then(|f| sha1_of(&f.hashes));
                theirs.is_some() && theirs == sha1_of(&file.hashes)
            })
            .ok_or_else(|| {
                refused(format!(
                    "CurseForge does not have {} as the pack names it.",
                    file.path
                ))
            })?;
        read.curseforge_file(spool, version, file.path)?;
    }
    Ok(())
}

/// Copies what is under the folders of the archives into one, later ones over earlier ones,
/// without what a pack must not write. Gives what is in it with its SHA-1 and size. Stops when
/// `over` says that nobody wants it any more.
fn repack(
    archives: &[(PathBuf, Vec<String>)],
    keep: &[String],
    most_bytes: u64,
    to: &Path,
    over: impl Fn() -> bool,
) -> Result<BTreeMap<String, (String, u64)>, Problem> {
    let mut wanted: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut zips = Vec::new();
    for (at, (path, folders)) in archives.iter().enumerate() {
        let mut zip = open_zip(path)?;
        for folder in folders {
            let folder = folder.trim_matches('/');
            for index in 0..zip.len() {
                let entry = zip
                    .by_index_raw(index)
                    .map_err(|_| unreadable(pack::BadPack::Unreadable))?;
                if entry.is_dir() || entry.is_symlink() {
                    continue;
                }
                let name = entry
                    .name()
                    .map_err(|_| unreadable(pack::BadPack::Unreadable))?;
                let name: &str = &name;
                let inside = if folder.is_empty() {
                    name
                } else {
                    match name.strip_prefix(folder).and_then(|n| n.strip_prefix('/')) {
                        Some(inside) => inside,
                        None => continue,
                    }
                };
                let inside =
                    pack::safe_path(inside).ok_or_else(|| unreadable(pack::BadPack::Path))?;
                if !kept_out(inside) && !within(inside, keep) {
                    wanted.insert(inside.to_owned(), (at, index));
                }
            }
        }
        zips.push(zip);
    }
    if wanted.len() > MOST_ENTRIES {
        return Err(unreadable(pack::BadPack::TooLarge));
    }
    let mut files = BTreeMap::new();
    let mut out = zip::ZipWriter::new(File::create(to).map_err(disk)?);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(false);
    let mut total = 0u64;
    let mut piece = vec![0; 64 * 1024];
    let written = |_| unreadable(pack::BadPack::Unreadable);
    for (path, (at, index)) in wanted {
        let mut entry = zips[at].by_index(index).map_err(written)?;
        out.start_file(&path, options).map_err(written)?;
        let mut hash = Sha1::new();
        let mut size = 0u64;
        loop {
            if over() {
                return Err(refused("It was stopped."));
            }
            let length = entry
                .read(&mut piece)
                .map_err(|_| unreadable(pack::BadPack::Unreadable))?;
            if length == 0 {
                break;
            }
            // What comes out is counted: the size that the archive declares can say anything.
            size += length as u64;
            total += length as u64;
            if total > most_bytes {
                return Err(refused(if most_bytes < MOST_UNPACKED_BYTES {
                    "This does not fit on the server's disk."
                } else {
                    "The pack unpacks to more than the panel takes."
                }));
            }
            hash.update(&piece[..length]);
            out.write_all(&piece[..length]).map_err(disk)?;
        }
        files.insert(path, (hex(&hash.finalize()), size));
    }
    out.finish().map_err(written)?;
    Ok(files)
}

/// The folders at the top that are worlds.
async fn worlds(state: &AppState, server_id: Uuid) -> Result<Vec<String>, Problem> {
    let listed: Vec<String> = tools::list(state, server_id, "")
        .await?
        .into_iter()
        .filter(tools::is_directory)
        .map(|entry| entry.name)
        .collect();
    let level = tools::level_name(&tools::properties(state, server_id).await?);
    let paths = listed.iter().map(|d| format!("{d}/level.dat")).collect();
    let dats = tools::read(state, server_id, paths, 1, false).await?;
    let named = [
        level.clone(),
        format!("{level}_nether"),
        format!("{level}_the_end"),
    ];
    Ok(listed
        .into_iter()
        .filter(|d| named.contains(d) || dats.contains_key(&format!("{d}/level.dat")))
        .collect())
}

fn same_pack(previous: &PackRow, origin: &Origin, name: &str) -> bool {
    match origin {
        Origin::Source {
            source, project_id, ..
        } => {
            previous.source.as_deref() == Some(source.as_str())
                && previous.project_id.as_deref() == Some(project_id)
        }
        Origin::Upload { .. } => previous.source.is_none() && previous.name == name,
    }
}

async fn plan(
    state: &AppState,
    server: &ServerRow,
    spool: &Path,
    asked: &Asked,
    read: Read_,
) -> Result<Plan, Problem> {
    let minecraft = read
        .minecraft
        .ok_or_else(|| refused("The pack does not say which Minecraft version it is for."))?;
    let kind = match read.loader {
        None => SoftwareKind::Vanilla,
        Some(loader) => SoftwareKind::parse(loader.as_str())
            .ok_or_else(|| refused("The pack needs a loader that cannot be installed."))?,
    };
    let (settings, _) = software_change(
        state,
        server,
        kind,
        &minecraft,
        read.loader_version.as_deref(),
        asked.accept_eula,
    )
    .await?;

    let worlds = worlds(state, server.id).await?;
    // Old worlds stay where they are, so nothing is written into them.
    let keep = if asked.new_world {
        Vec::new()
    } else {
        worlds.clone()
    };

    let mut files = read.files;
    files.retain(|put| !within(&put.path, &keep));
    let limit = u64::try_from(server.limits.disk_bytes).unwrap_or_default();
    let most = most_unpacked(limit);
    let bundle = spool.join("overrides.zip");
    let unpacked = {
        let (archives, keep, to) = (read.unpack, keep.clone(), bundle.clone());
        // The end of a change removes its folder, and with it what is being written.
        let over = {
            let to = to.clone();
            move || !to.exists()
        };
        blocking(move || repack(&archives, &keep, most, &to, over)).await?
    };

    let old = asked
        .previous
        .as_ref()
        .filter(|previous| same_pack(previous, &asked.origin, &read.name));
    let new: HashSet<&str> = files
        .iter()
        .map(|put| put.path.as_str())
        .chain(unpacked.keys().map(String::as_str))
        .collect();
    let removed: Vec<String> = match old {
        Some(old) => old
            .files
            .keys()
            .filter(|path| !new.contains(path.as_str()))
            .filter(|path| {
                pack::safe_path(path).is_some() && !within(path, &worlds) && !kept_out(path)
            })
            .flat_map(|path| {
                // One that was turned off goes too.
                let off = path
                    .ends_with(".jar")
                    .then(|| format!("{path}{}", super::DISABLED));
                [Some(path.clone()), off].into_iter().flatten()
            })
            .collect(),
        None => vec!["mods".to_owned(), "plugins".to_owned()],
    };

    let grows = files.iter().map(|put| put.size).sum::<u64>()
        + unpacked.values().map(|(_, size)| size).sum::<u64>();
    let mut goes = removed.clone();
    if asked.new_world {
        goes.extend(worlds.iter().cloned());
    }
    // What goes makes room, though the trash keeps a world.
    let freed: u64 = tools::measure(state, server.id, &removed)
        .await?
        .values()
        .map(|size| size.size_bytes)
        .sum();
    super::room(
        state,
        server,
        grows.saturating_sub(freed),
        files.len() + unpacked.len(),
    )
    .await?;

    let mut steps = Vec::new();
    if asked.new_world && !worlds.is_empty() {
        steps.push(FileStep::Trash { paths: worlds });
    }
    if !removed.is_empty() {
        steps.push(FileStep::Remove { paths: removed });
    }
    let mut record: BTreeMap<String, String> = BTreeMap::new();
    for put in files {
        record.insert(put.path, put.sha1);
        steps.push(put.step);
    }
    if !unpacked.is_empty() {
        steps.push(FileStep::Upload {
            name: "overrides.zip".to_owned(),
            path: ON_SERVER.to_owned(),
        });
        steps.push(FileStep::Unpack {
            archive: ON_SERVER.to_owned(),
            folder: String::new(),
            destination: String::new(),
            format: changes::files::ArchiveFormat::Zip,
        });
        steps.push(FileStep::Remove {
            paths: vec![ON_SERVER.to_owned()],
        });
    }
    // Unpacked last, so it is what is there.
    record.extend(unpacked.into_iter().map(|(path, (sha1, _))| (path, sha1)));

    let (source, project_id, version_id) = match &asked.origin {
        Origin::Source {
            source,
            project_id,
            version_id,
        } => (
            Some(source.as_str().to_owned()),
            Some(project_id.clone()),
            Some(version_id.clone()),
        ),
        Origin::Upload { .. } => (None, None, None),
    };
    Ok(Plan {
        settings: Some(settings),
        install: true,
        files: steps,
        record: Some(Record::Pack(Box::new(PackRow {
            source,
            project_id,
            version_id,
            name: read.name,
            version_name: read.version,
            files: record,
        }))),
        keep_running: false,
    })
}

/// The files of the pack that are not as they were installed.
pub(crate) async fn changed_files(
    state: &AppState,
    server_id: Uuid,
    pack: &PackRow,
) -> Result<Vec<String>, Problem> {
    let mut directories: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for (path, sha1) in &pack.files {
        let directory = path.rsplit_once('/').map_or("", |(directory, _)| directory);
        directories.entry(directory).or_default().push((path, sha1));
    }
    let mut changed = Vec::new();
    for (directory, files) in directories {
        let found: BTreeMap<String, String> =
            super::hashes(state, server_id, directory, Vec::new())
                .await?
                .into_iter()
                .map(|hash| (hash.name, hex(&hash.sha1)))
                .collect();
        changed.extend(
            files
                .into_iter()
                .filter(|(path, sha1)| found.get(name_of(path)).is_none_or(|now| now != sha1))
                .map(|(path, _)| path.to_owned()),
        );
    }
    changed.sort();
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use std::{fs::File, io::Write as _};

    use super::{MOST_UNPACKED_BYTES, kept_out, most_unpacked, repack};

    #[test]
    fn unpacking_has_a_ceiling_and_ends_with_its_change() {
        assert_eq!(most_unpacked(0), MOST_UNPACKED_BYTES);
        assert_eq!(most_unpacked(u64::MAX), MOST_UNPACKED_BYTES);
        assert_eq!(most_unpacked(10), 10);
        let dir = tempfile::tempdir().expect("a directory");
        let at = dir.path().join("pack.zip");
        let mut zip = zip::ZipWriter::new(File::create(&at).expect("a file"));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("overrides/a.txt", options)
            .expect("an entry");
        zip.write_all(b"text").expect("written");
        zip.finish().expect("an archive");
        let archives = [(at, vec!["overrides".to_owned()])];
        let to = dir.path().join("out.zip");
        let go = |over: bool| repack(&archives, &[], 100, &to, move || over);
        assert_eq!(go(false).map(|files| files.len()).ok(), Some(1));
        assert!(go(true).is_err());
    }

    #[test]
    fn a_pack_cannot_write_the_software_or_the_players() {
        for path in [
            "server.jar",
            "run.sh",
            "libraries/a/b.jar",
            "eula.txt",
            "ops.json",
            "user_jvm_args.txt",
            ".kurogane-pack.zip",
        ] {
            assert!(kept_out(path), "{path}");
        }
        for path in [
            "mods/a.jar",
            "config/run.sh",
            "server.properties",
            "kubejs/a.js",
        ] {
            assert!(!kept_out(path), "{path}");
        }
    }
}
