//! uMod's plugins for Rust, at the addresses of `https://umod.org` that need no sign-in. uMod
//! has not said that panels may use them, so it is asked little: good answers are kept for a
//! few minutes, and a plugin is looked up by searching for it, as there is nothing else.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use kurogane_core::content::{ContentItem, ContentVersion, ReleaseChannel, Side, Source};
use serde::Deserialize;
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::time::Instant;

use super::{
    Download, Fault, FileRef, Found, Hash, Hit, Project, Search, Version, http::Call, is_id,
};

pub(super) const HOST: &str = "umod.org";
/// A page of ten plugins is some 20 KiB.
pub(super) const MOST_ANSWER_BYTES: usize = 1024 * 1024;
/// Far above what a plugin is.
const MOST_PLUGIN_BYTES: u64 = 4 * 1024 * 1024;
const KEPT_FOR: Duration = Duration::from_secs(5 * 60);
const MOST_KEPT: usize = 1000;
const MOST_NAME: usize = 64;
const MOST_TITLE: usize = 100;
const MOST_SUMMARY: usize = 500;

/// Whether this can be the name of a plugin, and so of its file.
pub(crate) fn is_name(name: &str) -> bool {
    (1..=MOST_NAME).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// One plugin as a search describes it.
#[derive(Clone, Debug)]
pub(crate) struct Plugin {
    pub name: String,
    pub title: String,
    summary: String,
    author: String,
    downloads: u64,
    page_url: String,
    /// Of the newest release.
    pub version: String,
    /// None when what uMod publishes is not one.
    pub sha1: Option<String>,
    published_at: Option<OffsetDateTime>,
}

/// One page of a search.
#[derive(Debug)]
pub(super) struct Page {
    plugins: Vec<Plugin>,
    more: bool,
}

/// The text and number of a page, and when it was answered.
type Pages = HashMap<(String, u32), (Instant, Arc<Page>)>;

/// The pages that were answered lately, by what was asked.
#[derive(Default)]
pub(super) struct Seen(Mutex<Pages>);

impl Seen {
    fn held(&self) -> std::sync::MutexGuard<'_, Pages> {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.retain(|_, (at, _)| at.elapsed() < KEPT_FOR);
        held
    }

    fn get(&self, text: &str, page: u32) -> Option<Arc<Page>> {
        let key = (text.to_owned(), page);
        self.held().get(&key).map(|(_, found)| found.clone())
    }

    fn find(&self, name: &str) -> Option<Plugin> {
        self.held()
            .values()
            .flat_map(|(_, page)| &page.plugins)
            .find(|plugin| plugin.name == name)
            .cloned()
    }

    /// Without the pages that describe the plugin whose file is at `url`.
    pub(super) fn forget(&self, url: &str) {
        let name = url
            .rsplit('/')
            .next()
            .and_then(|file| file.strip_suffix(".cs"));
        if let Some(name) = name {
            self.held()
                .retain(|_, (_, page)| page.plugins.iter().all(|p| p.name != name));
        }
    }
}

#[derive(Deserialize)]
struct Answer {
    data: Vec<Value>,
    current_page: u64,
    last_page: u64,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    title: Option<String>,
    description: Option<String>,
    author: Option<String>,
    downloads: Option<u64>,
    url: Option<String>,
    latest_release_version: Option<String>,
    latest_release_version_checksum: Option<String>,
    latest_release_at_atom: Option<String>,
}

fn cut(text: Option<String>, most: usize) -> String {
    text.unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(most)
        .collect()
}

/// One that is not as expected, or whose name could not be a file's, is left out.
fn plugin(value: Value) -> Option<Plugin> {
    let entry: Entry = serde_json::from_value(value).ok()?;
    if !is_name(&entry.name) {
        return None;
    }
    let title = cut(entry.title, MOST_TITLE);
    let page_url = entry
        .url
        .filter(|url| url.len() <= 200 && url.starts_with("https://umod.org/"))
        .unwrap_or_else(|| "https://umod.org/plugins".to_owned());
    Some(Plugin {
        title: if title.is_empty() {
            entry.name.clone()
        } else {
            title
        },
        summary: cut(entry.description, MOST_SUMMARY),
        author: cut(entry.author, MOST_TITLE),
        downloads: entry.downloads.unwrap_or_default(),
        page_url,
        version: cut(entry.latest_release_version, MOST_NAME),
        sha1: entry
            .latest_release_version_checksum
            .and_then(|hex| match Hash::sha1(hex) {
                Some(Hash::Sha1(hex)) => Some(hex.to_ascii_lowercase()),
                _ => None,
            }),
        published_at: entry
            .latest_release_at_atom
            .and_then(|at| OffsetDateTime::parse(&at, &Rfc3339).ok()),
        name: entry.name,
    })
}

async fn ask(call: &Call<'_>, text: &str, page: u32) -> Result<Page, Fault> {
    let query = [
        ("query", text),
        ("page", &page.to_string()),
        ("categories", "rust"),
    ];
    let answer: Answer = call.get(&["plugins", "search.json"], &query).await?;
    let given = answer.data.len();
    let plugins: Vec<Plugin> = answer.data.into_iter().filter_map(plugin).collect();
    // Nothing of an answer that cannot be read is not the same as nothing found.
    if given > 0 && plugins.is_empty() {
        return Err(Fault::Unreachable);
    }
    Ok(Page {
        plugins,
        more: answer.current_page < answer.last_page,
    })
}

/// A page as it was answered lately, or as uMod answers now. Only answers are kept.
async fn page(call: &Call<'_>, seen: &Seen, text: &str, number: u32) -> Result<Arc<Page>, Fault> {
    if let Some(found) = seen.get(text, number) {
        return Ok(found);
    }
    let found = Arc::new(ask(call, text, number).await?);
    let mut held = seen.held();
    if held.len() >= MOST_KEPT {
        held.clear();
    }
    held.insert((text.to_owned(), number), (Instant::now(), found.clone()));
    Ok(found)
}

pub(super) async fn test(call: &Call<'_>) -> Result<(), Fault> {
    ask(call, "", 1).await.map(drop)
}

fn item(plugin: &Plugin) -> ContentItem {
    ContentItem {
        source: Source::Umod,
        project_id: plugin.name.clone(),
        title: plugin.title.clone(),
        summary: plugin.summary.clone(),
        author: plugin.author.clone(),
        downloads: plugin.downloads,
        // Its icons are on another host, which is not asked.
        icon_url: None,
        page_url: plugin.page_url.clone(),
        side: Side::Server,
        also: Vec::new(),
    }
}

pub(super) async fn search(
    call: &Call<'_>,
    seen: &Seen,
    search: &Search<'_>,
) -> Result<Found, Fault> {
    let found = page(call, seen, search.text, search.page).await?;
    Ok(Found {
        hits: found
            .plugins
            .iter()
            .map(|plugin| Hit {
                item: item(plugin),
                sha1: Vec::new(),
            })
            .collect(),
        more: found.more,
    })
}

/// `AdminDecayHammer` as `Admin Decay Hammer`, which is how a title has it.
fn words(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut words = String::new();
    for (at, &c) in chars.iter().enumerate() {
        let before = at.checked_sub(1).map(|at| chars[at]);
        let starts = c.is_ascii_uppercase()
            && before.is_some_and(|b| {
                b.is_ascii_lowercase()
                    || (b.is_ascii_uppercase()
                        && chars.get(at + 1).is_some_and(char::is_ascii_lowercase))
            });
        if c == '_' {
            words.push(' ');
        } else {
            if starts {
                words.push(' ');
            }
            words.push(c);
        }
    }
    words
}

pub(super) async fn lookup(
    call: &Call<'_>,
    seen: &Seen,
    name: &str,
    title: Option<&str>,
) -> Result<Option<Plugin>, Fault> {
    if !is_name(name) {
        return Ok(None);
    }
    if let Some(found) = seen.find(name) {
        return Ok(Some(found));
    }
    let spaced = words(name);
    let title = title.map(|title| cut(Some(title.to_owned()), MOST_TITLE));
    let mut asked: Vec<&str> = Vec::new();
    // shortcut: only the first page of each search is read; upgrade when a plugin that uMod
    // has is shown as one it does not know.
    for text in title.as_deref().into_iter().chain([name, spaced.as_str()]) {
        if text.is_empty() || asked.contains(&text) {
            continue;
        }
        asked.push(text);
        let found = page(call, seen, text, 1).await?;
        if let Some(plugin) = found.plugins.iter().find(|plugin| plugin.name == name) {
            return Ok(Some(plugin.clone()));
        }
    }
    Ok(None)
}

async fn known(call: &Call<'_>, seen: &Seen, name: &str) -> Result<Plugin, Fault> {
    lookup(call, seen, name, None).await?.ok_or(Fault::Gone)
}

pub(super) async fn project(call: &Call<'_>, seen: &Seen, name: &str) -> Result<Project, Fault> {
    let plugin = known(call, seen, name).await?;
    Ok(Project {
        id: plugin.name,
        title: plugin.title,
        summary: plugin.summary,
        icon_url: None,
        page_url: plugin.page_url,
    })
}

impl Plugin {
    /// Its newest release, the only one that can be had.
    pub(crate) fn newest(&self) -> Version {
        // What cannot go into an address is named by the file's hash.
        let id = if is_id(&self.version) {
            self.version.clone()
        } else {
            self.sha1.clone().unwrap_or_else(|| "newest".to_owned())
        };
        let file_name = format!("{}.cs", self.name);
        Version {
            info: ContentVersion {
                source: Source::Umod,
                project_id: self.name.clone(),
                name: if self.version.is_empty() {
                    id.clone()
                } else {
                    self.version.clone()
                },
                id,
                channel: ReleaseChannel::Release,
                published_at: self.published_at,
                game_versions: Vec::new(),
                loaders: Vec::new(),
                side: Side::Server,
                file_name: Some(file_name.clone()),
                // uMod does not say.
                size_bytes: 0,
                dependencies: Vec::new(),
                blocked: false,
                external_url: None,
                page_url: self.page_url.clone(),
            },
            file: Some(FileRef {
                // Made here, so that no answer can send a download elsewhere.
                url: Some(format!("https://{HOST}/plugins/{file_name}")),
                name: file_name,
                hashes: self.sha1.clone().and_then(Hash::sha1).into_iter().collect(),
                size_bytes: 0,
            }),
            server_pack: None,
        }
    }
}

pub(super) async fn versions(
    call: &Call<'_>,
    seen: &Seen,
    name: &str,
) -> Result<Vec<Version>, Fault> {
    Ok(vec![known(call, seen, name).await?.newest()])
}

pub(super) async fn version(
    call: &Call<'_>,
    seen: &Seen,
    name: &str,
    id: &str,
) -> Result<Version, Fault> {
    let newest = known(call, seen, name).await?.newest();
    if newest.info.id == id {
        Ok(newest)
    } else {
        Err(Fault::Gone)
    }
}

pub(super) fn download(url: String, path: &str, hashes: Vec<Hash>) -> Download {
    Download {
        url,
        path: path.to_owned(),
        hashes,
        hosts: vec![HOST.to_owned()],
        max_bytes: MOST_PLUGIN_BYTES,
        key_from: None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{is_name, plugin, words};

    #[test]
    fn only_a_name_that_can_be_a_file_is_taken() {
        assert!(is_name("Vanish") && is_name("x_9"));
        for bad in ["", "../Vanish", "a/b", "a\\b", "a.cs", "a b", "\u{e9}"] {
            assert!(!is_name(bad), "{bad}");
        }
        assert!(!is_name(&"a".repeat(65)));
        assert!(plugin(json!({ "name": "../../server" })).is_none());
        assert!(plugin(json!({ "name": 5 })).is_none());
        let odd = plugin(json!({
            "name": "Odd",
            "url": "https://evil.example/",
            "latest_release_version_checksum": "nonsense"
        }))
        .expect("a plugin");
        assert_eq!(odd.page_url, "https://umod.org/plugins");
        assert_eq!(odd.sha1, None);
        assert!(odd.newest().download("oxide/plugins/Odd.cs").is_none());
    }

    #[test]
    fn a_name_is_also_searched_for_as_words() {
        assert_eq!(words("AdminDecayHammer"), "Admin Decay Hammer");
        assert_eq!(words("NTeleportation"), "N Teleportation");
        assert_eq!(words("Raid_UI"), "Raid UI");
    }
}
