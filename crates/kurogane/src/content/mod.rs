//! Mods, plugins and modpacks from Modrinth, CurseForge, FTB, Hangar and uMod, as
//! `docs/api/content.md` and `docs/api/rust.md` describe them.
//!
//! [`open`] gives one source as the admin set it up. Nothing a source answers is kept, but for
//! uMod's searches for a few minutes, and no key of one is in an error, a log or an answer.

mod curseforge;
mod fetch;
mod ftb;
mod hangar;
mod http;
mod modrinth;
pub mod pack;
#[cfg(test)]
mod tests;
mod umod;

use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, PoisonError},
    time::Duration,
};

use futures_util::future::join_all;
use kurogane_core::{
    ErrorCode,
    content::{AlsoIn, ContentItem, ContentSearch, ContentVersion, Loader, Source, SourceProblem},
};
use kurogane_db::integrations::{self as db, Integration};
use reqwest::header::{AUTHORIZATION, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use tokio::{sync::Semaphore, time::Instant};
use uuid::Uuid;

use self::http::{Api, Call, Pace};
pub use self::{fetch::FetchFault, ftb::PackFile};
use crate::{AppState, Problem, auth::limiter::Quota};

/// How many results a source gives for one page of a search.
pub const PAGE: u32 = 20;
/// Searches one person may make in [`SEARCH_WINDOW`], so that nobody uses up what a source
/// allows the panel.
const MOST_SEARCHES: usize = 60;
const SEARCH_WINDOW: Duration = Duration::from_secs(60);
const NAMED_FOR: Duration = Duration::from_secs(5 * 60);
/// A file without a size is never taken past this.
const MOST_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Where the files of mods and plugins may come from, redirects included.
pub const FILE_HOSTS: &[&str] = &[
    "cdn.modrinth.com",
    "edge.forgecdn.net",
    "mediafilez.forgecdn.net",
    "*.feed-the-beast.com",
    "hangarcdn.papermc.io",
];
/// Where the files of a `.mrpack` may come from, and what those redirect to. CurseForge's hosts
/// are not among them: what is there is taken only as CurseForge itself gives it, so that the
/// author's choice about downloads holds.
pub const MRPACK_HOSTS: &[&str] = &[
    "cdn.modrinth.com",
    "github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "gitlab.com",
];
/// Where the other files of an FTB pack may come from. CurseForge's hosts neither.
pub const PACK_HOSTS: &[&str] = &[
    "cdn.modrinth.com",
    "*.feed-the-beast.com",
    "hangarcdn.papermc.io",
    "github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "gitlab.com",
];
/// Where icons may come from.
const ICON_HOSTS: &[&str] = &[
    "cdn.modrinth.com",
    "media.forgecdn.net",
    "*.feed-the-beast.com",
    "hangarcdn.papermc.io",
];

/// Why a source did not do something. Nothing of what it said is kept.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fault {
    /// `401` or `403`.
    Refused,
    /// There is no such thing.
    Gone,
    /// Too many requests; none may be made for this long.
    Busy(Duration),
    /// No answer, or none that can be read.
    Unreachable,
    /// It needs a key and has none.
    NoKey,
}

impl Fault {
    /// A sentence about `source`.
    #[must_use]
    pub fn say(self, source: Source) -> String {
        let name = source.title();
        match self {
            Self::Refused => format!("{name} did not accept the key."),
            Self::Gone => format!("{name} does not have that."),
            Self::Busy(_) => format!("{name} has had too many requests. Try again shortly."),
            Self::Unreachable => format!("{name} could not be reached."),
            Self::NoKey => format!("The {name} key has to be entered again."),
        }
    }

    #[must_use]
    pub fn problem(self, source: Source) -> Problem {
        match self {
            Self::Gone => Problem::not_found(),
            Self::Busy(wait) => Problem::rate_limited(wait.as_secs().max(1)),
            fault => Problem::new(ErrorCode::Unavailable, fault.say(source)),
        }
    }
}

/// What a source publishes of a file, in hex. Written as the change engine takes it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", content = "hex", rename_all = "snake_case")]
pub enum Hash {
    Sha1(String),
    Sha256(String),
    Sha512(String),
}

/// A source's hash is taken only when it is one: it is compared, stored and put in commands.
fn digits(hex: String, length: usize) -> Option<String> {
    (hex.len() == length && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hex)
}

impl Hash {
    pub(crate) fn sha1(hex: String) -> Option<Self> {
        digits(hex, 40).map(Self::Sha1)
    }

    pub(crate) fn sha256(hex: String) -> Option<Self> {
        digits(hex, 64).map(Self::Sha256)
    }

    pub(crate) fn sha512(hex: String) -> Option<Self> {
        digits(hex, 128).map(Self::Sha512)
    }
}

/// One file to be put on a server.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Download {
    pub url: String,
    pub path: String,
    pub hashes: Vec<Hash>,
    pub hosts: Vec<String>,
    pub max_bytes: u64,
    /// The source whose key the request needs, see [`download_key`]. Never the key itself.
    #[serde(default)]
    pub key_from: Option<Source>,
}

impl Download {
    /// A file of a pack's list, which may come from more places than a mod's.
    fn new(url: String, path: String, hashes: Vec<Hash>, hosts: &[&str], size: u64) -> Self {
        let key_from = curseforge::key_from(&url).filter(|_| hosts.contains(&curseforge::KEY_HOST));
        let mut hosts: Vec<String> = hosts.iter().map(|host| (*host).to_owned()).collect();
        // The change engine sends a key to the first host only.
        if key_from.is_some() {
            hosts.sort_by_key(|host| host != curseforge::KEY_HOST);
        }
        Self {
            key_from,
            url,
            path,
            hashes,
            hosts,
            max_bytes: match size {
                0 => MOST_FILE_BYTES,
                size => size,
            },
        }
    }

    #[must_use]
    pub fn of_pack(url: String, path: String, hashes: Vec<Hash>, size_bytes: u64) -> Self {
        Self::new(url, path, hashes, PACK_HOSTS, size_bytes)
    }

    #[must_use]
    pub fn of_mrpack(url: String, path: String, hashes: Vec<Hash>, size_bytes: u64) -> Self {
        Self::new(url, path, hashes, MRPACK_HOSTS, size_bytes)
    }
}

/// The file of a version.
#[derive(Clone, Debug)]
pub struct FileRef {
    /// One part of a path, checked.
    pub name: String,
    /// None when the author does not let others download it.
    pub url: Option<String>,
    pub hashes: Vec<Hash>,
    pub size_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct Version {
    /// As the API shows it.
    pub info: ContentVersion,
    /// None for an FTB pack, which is a list of files, and for a file on another site.
    pub file: Option<FileRef>,
    /// The ID of the author's server pack for this file, at CurseForge.
    pub server_pack: Option<String>,
}

impl Version {
    /// The file, to go to `path`. None when the panel may not fetch it.
    #[must_use]
    pub fn download(&self, path: &str) -> Option<Download> {
        let file = self.file.as_ref().filter(|_| !self.info.blocked)?;
        let url = file.url.clone().filter(|_| !file.hashes.is_empty())?;
        if self.info.source == Source::Umod {
            return Some(umod::download(url, path, file.hashes.clone()));
        }
        Some(Download::new(
            url,
            path.to_owned(),
            file.hashes.clone(),
            FILE_HOSTS,
            file.size_bytes,
        ))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Mods,
    Plugins,
    Modpacks,
    Palworld,
    /// Plugins for the game Rust.
    Rust,
}

impl Kind {
    /// The sources that have this kind.
    #[must_use]
    pub fn sources(self) -> &'static [Source] {
        use Source::{Curseforge, Ftb, Hangar, Modrinth, Umod};
        match self {
            Self::Mods => &[Modrinth, Curseforge],
            Self::Plugins => &[Modrinth, Curseforge, Hangar],
            Self::Modpacks => &[Modrinth, Curseforge, Ftb],
            Self::Palworld => &[Curseforge],
            Self::Rust => &[Umod],
        }
    }
}

/// What a server can load: files have to fit this.
#[derive(Clone, Copy, Debug)]
pub struct Fit<'a> {
    pub kind: Kind,
    pub loader: Option<Loader>,
    pub game_version: Option<&'a str>,
}

#[derive(Clone, Copy, Debug)]
pub struct Search<'a> {
    pub text: &'a str,
    pub fit: Fit<'a>,
    /// From 1.
    pub page: u32,
}

/// One result, with the SHA-1 of its newest files where the search gives them.
pub(crate) struct Hit {
    pub item: ContentItem,
    pub sha1: Vec<String>,
}

pub(crate) struct Found {
    pub hits: Vec<Hit>,
    pub more: bool,
}

#[derive(Clone, Debug)]
pub struct Project {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub icon_url: Option<String>,
    pub page_url: String,
}

/// The clients of all sources.
pub struct Sources {
    modrinth: Api,
    curseforge: Api,
    ftb: Api,
    hangar: Api,
    umod: Api,
    /// What uMod answered lately.
    umod_seen: umod::Seen,
    /// The port of a fake on this machine, whose files may be fetched too.
    local: Option<u16>,
    /// How often each admin has had a key tried.
    pub(crate) tests: Quota,
    searches: Mutex<HashMap<Uuid, Pace>>,
    /// What CurseForge said of files by their IDs, which may be kept for [`NAMED_FOR`] only.
    named: Mutex<HashMap<u64, (Instant, Version)>>,
    /// Pack archives are held in memory, so only a few are read at once.
    pub(crate) reading: Semaphore,
}

impl Default for Sources {
    fn default() -> Self {
        Self::at(
            [
                "https://api.modrinth.com/v2",
                "https://api.curseforge.com/v1",
                "https://api.feed-the-beast.com/v1/modpacks",
                "https://hangar.papermc.io/api/v1",
                "https://umod.org",
            ]
            .map(str::to_owned),
            None,
        )
    }
}

impl Sources {
    fn at([modrinth, curseforge, ftb, hangar, umod]: [String; 5], local: Option<u16>) -> Self {
        let second = Duration::from_secs;
        Self {
            modrinth: Api::new(modrinth, 300, second(60)),
            // CurseForge and FTB name no limit; these keep the panel polite.
            curseforge: Api::new(curseforge, 100, second(10)),
            ftb: Api::new(ftb, 100, second(10)),
            hangar: Api::new(hangar, 20, second(5)),
            // uMod allows callers who are not signed in little.
            umod: Api::new(umod, 20, second(60)).bounded(umod::MOST_ANSWER_BYTES),
            umod_seen: umod::Seen::default(),
            local,
            tests: Quota::default(),
            searches: Mutex::default(),
            named: Mutex::default(),
            reading: Semaphore::new(2),
        }
    }

    /// A fake on this machine, for tests: `/modrinth`, `/curseforge`, `/ftb`, `/hangar` and
    /// `/umod` on one port. It takes a port only, so that no setting and no mistake can send a key
    /// anywhere else.
    pub(crate) fn is_local(&self) -> bool {
        self.local.is_some()
    }

    /// Where a test answers for a file host: a listed `https` address of the real sources is
    /// asked for on localhost. None outside tests.
    pub(crate) fn stand_in(&self, url: &url::Url, hosts: &[String]) -> Option<url::Url> {
        let port = self.local?;
        let host = url.host_str()?;
        if host == "127.0.0.1" && url.port() == Some(port) {
            return Some(url.clone());
        }
        let real = url.scheme() == "https"
            && hosts.iter().any(|allowed| match allowed.strip_prefix('*') {
                Some(suffix) => host.ends_with(suffix),
                None => host == allowed,
            });
        if !real {
            return None;
        }
        url::Url::parse(&format!("http://127.0.0.1:{port}/cdn/{host}{}", url.path())).ok()
    }

    pub(crate) fn on_localhost(port: u16) -> Self {
        let base = |name| format!("http://127.0.0.1:{port}/{name}");
        Self::at(
            ["modrinth", "curseforge", "ftb", "hangar", "umod"].map(base),
            Some(port),
        )
    }

    fn api(&self, source: Source) -> &Api {
        match source {
            Source::Modrinth => &self.modrinth,
            Source::Curseforge => &self.curseforge,
            Source::Ftb => &self.ftb,
            Source::Hangar => &self.hangar,
            Source::Umod => &self.umod,
        }
    }

    /// Whether a file at this host counts against what uMod may be asked.
    pub(crate) fn counts_for_umod(url: &url::Url) -> bool {
        url.host_str() == Some(umod::HOST)
    }

    /// Takes one of uMod's requests for a download, waiting up to a minute for it.
    pub(crate) async fn umod_turn(&self) -> Result<(), Fault> {
        self.umod.turn_within(Duration::from_secs(60)).await
    }

    /// Obeys what an answer of uMod's says of waiting.
    pub(crate) fn umod_hush(&self, headers: &reqwest::header::HeaderMap) -> Duration {
        self.umod.hush(headers)
    }

    /// Forgets what uMod said of the file at `url`, which was not as it said.
    pub(crate) fn umod_forget(&self, url: &str) {
        self.umod_seen.forget(url);
    }

    /// Without what has been kept for too long.
    fn named(&self) -> std::sync::MutexGuard<'_, HashMap<u64, (Instant, Version)>> {
        let mut named = self.named.lock().unwrap_or_else(PoisonError::into_inner);
        named.retain(|_, (at, _)| at.elapsed() < NAMED_FOR);
        named
    }

    /// Counts a search of `user`, or gives the seconds to wait.
    pub(crate) fn count_search(&self, user: Uuid) -> Result<(), u64> {
        let now = Instant::now();
        let mut all = self.searches.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, pace| !pace.idle(now, SEARCH_WINDOW));
        all.entry(user)
            .or_default()
            .take(now, MOST_SEARCHES, SEARCH_WINDOW)
            .map_err(|wait| wait.as_secs() + 1)
    }
}

/// A key as the header that carries it. Its value never shows in `Debug` output.
pub(crate) type Key = (HeaderName, HeaderValue);

/// None for a source without keys, or for one that cannot be a header.
pub(crate) fn header_of(source: Source, key: &str) -> Option<Key> {
    let (name, value) = match source {
        Source::Curseforge => (HeaderName::from_static("x-api-key"), key.to_owned()),
        Source::Ftb => (AUTHORIZATION, format!("Bearer {key}")),
        Source::Modrinth | Source::Hangar | Source::Umod => return None,
    };
    let mut value = HeaderValue::from_str(&value).ok()?;
    value.set_sensitive(true);
    Some((name, value))
}

fn key_of(state: &AppState, row: &Integration, source: Source) -> anyhow::Result<Option<Key>> {
    let Some(sealed) = &row.key else {
        return Ok(None);
    };
    let opened = state.secret_key()?.open(row.id, sealed)?;
    Ok(header_of(source, &String::from_utf8(opened)?))
}

/// One source, with its key.
pub struct Session<'a> {
    state: &'a AppState,
    source: Source,
    key: Option<Key>,
    /// The stored key that `key` came from, to say that it was refused.
    sealed: Option<Vec<u8>>,
}

/// The source as the admin set it up. `404` when it is off, `503` without the key it needs.
pub async fn open(state: &AppState, source: Source) -> Result<Session<'_>, Problem> {
    let row = db::get(&state.db, source.as_str())
        .await?
        .filter(|row| row.enabled)
        .ok_or_else(Problem::not_found)?;
    session(state, source, row)
}

fn session(state: &AppState, source: Source, row: Integration) -> Result<Session<'_>, Problem> {
    let key = key_of(state, &row, source).map_err(|e| Problem::internal(&e))?;
    if source.needs_key() && key.is_none() {
        return Err(Fault::NoKey.problem(source));
    }
    Ok(Session {
        state,
        source,
        key,
        sealed: row.key,
    })
}

/// CurseForge's files with these IDs, as it described them within the last five minutes or
/// does now. What it does not know is left out.
pub async fn curseforge_named(state: &AppState, ids: &[u64]) -> Result<Vec<Version>, Problem> {
    let (mut found, missing) = {
        let named = state.sources.named();
        let found: Vec<Version> = ids
            .iter()
            .filter_map(|id| Some(named.get(id)?.1.clone()))
            .collect();
        let missing: Vec<u64> = ids
            .iter()
            .filter(|id| !named.contains_key(id))
            .copied()
            .collect();
        (found, missing)
    };
    if !missing.is_empty() {
        let session = open(state, Source::Curseforge).await?;
        let more = session.curseforge_files(&missing).await;
        found.extend(more.map_err(|fault| fault.problem(Source::Curseforge))?);
    }
    Ok(found)
}

/// The header to send along when a file of `source` is downloaded: CurseForge's `x-api-key`,
/// for `https://edge.forgecdn.net` only and not past a redirect to another host. None for
/// every other source, and when this one is off or has no key.
pub async fn download_key(state: &AppState, source: Source) -> Option<HeaderValue> {
    if source != Source::Curseforge {
        return None;
    }
    let session = open(state, source).await.ok()?;
    session.key.map(|(_, value)| value)
}

/// Whether the source answers and accepts `key`.
pub(crate) async fn try_out(
    state: &AppState,
    source: Source,
    key: Option<Key>,
) -> Result<(), Fault> {
    if source.needs_key() && key.is_none() {
        return Err(Fault::NoKey);
    }
    let call = Call {
        api: state.sources.api(source),
        key: key.as_ref(),
    };
    match source {
        Source::Modrinth => modrinth::test(&call).await,
        Source::Curseforge => curseforge::test(&call).await,
        Source::Ftb => ftb::test(&call).await,
        Source::Hangar => hangar::test(&call).await,
        Source::Umod => umod::test(&call).await,
    }
}

pub(crate) use umod::{Plugin, is_name};

/// An ID as the sources write them: what goes into an address, and nothing else.
fn is_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
}

fn number(id: &str) -> Result<u64, Fault> {
    id.parse().map_err(|_| Fault::Gone)
}

impl Session<'_> {
    #[must_use]
    pub fn source(&self) -> Source {
        self.source
    }

    fn seen(&self) -> &umod::Seen {
        &self.state.sources.umod_seen
    }

    /// uMod's plugin of this name. `title` is what its file calls it, which finds it where the
    /// name does not. None when uMod does not have it.
    pub(crate) async fn plugin(
        &self,
        name: &str,
        title: Option<&str>,
    ) -> Result<Option<umod::Plugin>, Fault> {
        if self.source != Source::Umod {
            return Ok(None);
        }
        umod::lookup(&self.call(), self.seen(), name, title).await
    }

    fn call(&self) -> Call<'_> {
        Call {
            api: self.state.sources.api(self.source),
            key: self.key.as_ref(),
        }
    }

    /// Writes down that the key was refused, for the admin's page.
    async fn noted<T>(&self, result: Result<T, Fault>) -> Result<T, Fault> {
        if matches!(result, Err(Fault::Refused))
            && let Some(sealed) = &self.sealed
        {
            let say = Fault::Refused.say(self.source);
            let name = self.source.as_str();
            if let Err(error) = db::refused(&self.state.db, name, sealed, &say).await {
                tracing::error!(%error, "could not store that a key was refused");
            }
        }
        result
    }

    pub(crate) async fn search(&self, search: &Search<'_>) -> Result<Found, Fault> {
        if !search.fit.kind.sources().contains(&self.source) {
            return Ok(Found {
                hits: Vec::new(),
                more: false,
            });
        }
        let call = self.call();
        let found = match self.source {
            Source::Modrinth => modrinth::search(&call, search).await,
            Source::Curseforge => curseforge::search(&call, search).await,
            Source::Ftb => ftb::search(&call, search).await,
            Source::Hangar => hangar::search(&call, search).await,
            Source::Umod => umod::search(&call, self.seen(), search).await,
        };
        self.noted(found).await
    }

    /// A project of this kind. [`Fault::Gone`] when it is of another.
    pub async fn project(&self, kind: Kind, id: &str) -> Result<Project, Fault> {
        if !is_id(id) || !kind.sources().contains(&self.source) {
            return Err(Fault::Gone);
        }
        let call = self.call();
        let project = match self.source {
            Source::Modrinth => modrinth::project(&call, kind, id).await,
            Source::Curseforge => curseforge::project(&call, kind, number(id)?).await,
            Source::Ftb => ftb::project(&call, number(id)?).await,
            Source::Hangar => hangar::project(&call, id).await,
            Source::Umod => umod::project(&call, self.seen(), id).await,
        };
        self.noted(project).await
    }

    /// The versions of a project that fit, newest first. For packs, leave the loader and the
    /// Minecraft version out.
    pub async fn versions(&self, id: &str, fit: &Fit<'_>) -> Result<Vec<Version>, Fault> {
        if !is_id(id) || !fit.kind.sources().contains(&self.source) {
            return Err(Fault::Gone);
        }
        let call = self.call();
        let versions = match self.source {
            Source::Modrinth => modrinth::versions(&call, id, fit).await,
            Source::Curseforge => curseforge::versions(&call, number(id)?, fit).await,
            Source::Ftb => ftb::versions(&call, number(id)?).await,
            Source::Hangar => hangar::versions(&call, id, fit).await,
            Source::Umod => umod::versions(&call, self.seen(), id).await,
        };
        self.noted(versions).await
    }

    /// One version of a project, whether it fits or not.
    pub async fn version(&self, project: &str, id: &str) -> Result<Version, Fault> {
        if !is_id(project) || !is_id(id) {
            return Err(Fault::Gone);
        }
        let call = self.call();
        let version = match self.source {
            Source::Modrinth => modrinth::version(&call, project, id).await,
            Source::Curseforge => curseforge::version(&call, number(project)?, number(id)?).await,
            Source::Ftb => ftb::version(&call, number(project)?, number(id)?).await,
            Source::Hangar => hangar::version(&call, project, number(id)?).await,
            Source::Umod => umod::version(&call, self.seen(), project, id).await,
        };
        self.noted(version).await
    }

    /// Which versions hold the files with these hashes: the SHA-512 for Modrinth, the SHA-256
    /// for Hangar and the fingerprint, in decimal, for CurseForge. What the source does not
    /// know is not in the answer.
    pub async fn by_hash(&self, hashes: &[String]) -> Result<HashMap<String, Version>, Fault> {
        let call = self.call();
        let found = match self.source {
            Source::Modrinth => modrinth::by_hash(&call, "sha512", hashes).await,
            Source::Curseforge => curseforge::by_fingerprint(&call, hashes).await,
            Source::Hangar => hangar::by_hash(&call, hashes).await,
            Source::Ftb | Source::Umod => Ok(HashMap::new()),
        };
        self.noted(found).await
    }

    /// The CurseForge files with these IDs, as a pack's manifest names them. Blocked ones are
    /// among them, marked; an ID it does not know is left out.
    pub async fn curseforge_files(&self, ids: &[u64]) -> Result<Vec<Version>, Fault> {
        if self.source != Source::Curseforge {
            return Err(Fault::Gone);
        }
        let files = curseforge::by_ids(&self.call(), ids).await;
        let files = self.noted(files).await?;
        let now = Instant::now();
        let mut named = self.state.sources.named();
        for version in &files {
            if let Ok(id) = version.info.id.parse() {
                named.insert(id, (now, version.clone()));
            }
        }
        Ok(files)
    }

    /// The files of one version of an FTB pack that a server takes.
    pub async fn ftb_files(&self, pack: &str, version: &str) -> Result<Vec<PackFile>, Fault> {
        if self.source != Source::Ftb {
            return Err(Fault::Gone);
        }
        let files = ftb::files(&self.call(), number(pack)?, number(version)?).await;
        self.noted(files).await
    }

    /// The loader version and the memory that an FTB version names.
    /// The titles of projects of this source. Modrinth and CurseForge only.
    pub async fn titles(&self, ids: &[String]) -> Result<HashMap<String, String>, Fault> {
        let call = self.call();
        let found = match self.source {
            Source::Modrinth => modrinth::titles(&call, ids).await,
            Source::Curseforge => {
                let ids: Vec<u64> = ids.iter().filter_map(|id| id.parse().ok()).collect();
                curseforge::titles(&call, &ids).await
            }
            Source::Ftb | Source::Hangar | Source::Umod => Ok(HashMap::new()),
        };
        self.noted(found).await
    }

    /// For each SHA-512 the newest release that fits, at Modrinth.
    pub async fn updates(
        &self,
        hashes: &[String],
        loader: Loader,
        game_version: &str,
    ) -> Result<HashMap<String, Version>, Fault> {
        if self.source != Source::Modrinth {
            return Ok(HashMap::new());
        }
        let found = modrinth::updates(&self.call(), hashes, loader, game_version).await;
        self.noted(found).await
    }

    /// The side of each file that Modrinth knows by this kind of hash.
    pub async fn by_modrinth_hash(
        &self,
        algorithm: &str,
        hashes: &[String],
    ) -> Result<HashMap<String, Version>, Fault> {
        if self.source != Source::Modrinth {
            return Ok(HashMap::new());
        }
        let found = modrinth::by_hash(&self.call(), algorithm, hashes).await;
        self.noted(found).await
    }

    /// A version that only its ID names, at Modrinth.
    pub async fn any_version(&self, id: &str) -> Result<Version, Fault> {
        if self.source != Source::Modrinth || !is_id(id) {
            return Err(Fault::Gone);
        }
        let found = modrinth::any_version(&self.call(), id).await;
        self.noted(found).await
    }

    pub(crate) async fn ftb_needs(&self, pack: &str, version: &str) -> Result<ftb::Needs, Fault> {
        let needs = ftb::needs(&self.call(), number(pack)?, number(version)?).await;
        self.noted(needs).await
    }
}

/// A title or slug, to tell which results may be the same project.
fn alike(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Takes turns between the sources, so that each keeps its own order.
fn interleave(lists: Vec<Vec<Hit>>) -> Vec<Hit> {
    let mut lists: Vec<_> = lists.into_iter().map(Vec::into_iter).collect();
    let mut all = Vec::new();
    loop {
        let before = all.len();
        all.extend(lists.iter_mut().filter_map(Iterator::next));
        if all.len() == before {
            return all;
        }
    }
}

/// A CurseForge result is folded into a Modrinth one of the same name only when Modrinth has
/// a file with the same hash under that project. Hangar publishes no hash that another source
/// has, so its results stay apart.
async fn merged(modrinth: &Session<'_>, mut hits: Vec<Hit>) -> Vec<ContentItem> {
    let names: HashSet<String> = hits
        .iter()
        .filter(|hit| hit.item.source == Source::Modrinth)
        .map(|hit| alike(&hit.item.title))
        .collect();
    let hashes: Vec<String> = hits
        .iter()
        .filter(|hit| hit.item.source == Source::Curseforge)
        .filter(|hit| names.contains(&alike(&hit.item.title)))
        .flat_map(|hit| hit.sha1.iter().cloned())
        .collect();
    let same = if hashes.is_empty() {
        HashMap::new()
    } else {
        // Without an answer both stay, which is right too.
        modrinth::by_hash(&modrinth.call(), "sha1", &hashes)
            .await
            .unwrap_or_default()
    };
    let mut index = 0;
    while index < hits.len() {
        let hit = &hits[index];
        let project = (hit.item.source == Source::Curseforge)
            .then(|| hit.sha1.iter().find_map(|hash| same.get(hash)))
            .flatten()
            .map(|version| version.info.project_id.clone());
        let twin = project.and_then(|project| {
            hits.iter().position(|hit| {
                hit.item.source == Source::Modrinth && hit.item.project_id == project
            })
        });
        match twin {
            Some(twin) => {
                let other = hits.remove(index).item;
                let twin = if twin > index { twin - 1 } else { twin };
                hits[twin].item.also.push(AlsoIn {
                    source: other.source,
                    project_id: other.project_id,
                    page_url: other.page_url,
                });
            }
            None => index += 1,
        }
    }
    hits.into_iter().map(|hit| hit.item).collect()
}

/// Asks every enabled source of this kind, or only `only`, at once. One that fails is in
/// `problems`; `429` when all of them only asked to wait.
pub async fn search(
    state: &AppState,
    only: Option<Source>,
    search: &Search<'_>,
) -> Result<ContentSearch, Problem> {
    let rows = db::all(&state.db).await?;
    // The only source of these: without it there is nothing to find, which is not "no results".
    if search.fit.kind == Kind::Rust && !rows.iter().any(|row| row.source == "umod" && row.enabled)
    {
        return Err(Problem::new(
            ErrorCode::Conflict,
            "uMod is turned off. An admin can turn it on in Integrations.",
        ));
    }
    let mut problems = Vec::new();
    let mut sessions = Vec::new();
    for &source in search.fit.kind.sources() {
        let row = rows.iter().find(|row| row.source == source.as_str());
        let Some(row) = row.filter(|row| row.enabled && only.is_none_or(|only| only == source))
        else {
            continue;
        };
        match session(state, source, row.clone()) {
            Ok(session) => sessions.push(session),
            Err(problem) => problems.push(SourceProblem {
                source,
                problem: problem.detail,
            }),
        }
    }
    let answers = join_all(sessions.iter().map(|session| session.search(search))).await;
    let mut lists = Vec::new();
    let mut more = false;
    let mut waits = Vec::new();
    for (session, answer) in sessions.iter().zip(answers) {
        match answer {
            Ok(found) => {
                more |= found.more;
                lists.push(found.hits);
            }
            Err(fault) => {
                if let Fault::Busy(wait) = fault {
                    waits.push(wait);
                }
                problems.push(SourceProblem {
                    source: session.source,
                    problem: fault.say(session.source),
                });
            }
        }
    }
    if lists.is_empty()
        && waits.len() == sessions.len()
        && let Some(wait) = waits.into_iter().min()
    {
        return Err(Problem::rate_limited(wait.as_secs().max(1)));
    }
    let hits = interleave(lists);
    let modrinth = sessions.iter().find(|s| s.source == Source::Modrinth);
    let items = match modrinth {
        Some(modrinth) => merged(modrinth, hits).await,
        None => hits.into_iter().map(|hit| hit.item).collect(),
    };
    Ok(ContentSearch {
        items,
        problems,
        more,
    })
}

/// The loader names a source may mark a file with for it to run on `loader`.
pub(crate) fn runs_on(loader: Loader) -> &'static [&'static str] {
    modrinth::loaders(loader)
}
