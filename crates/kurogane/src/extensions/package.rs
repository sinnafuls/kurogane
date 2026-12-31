//! Reads an extension's zip. It comes from anyone, so everything in it is checked, and nothing of
//! it is written to disk.

use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read},
};

use axum::body::Bytes;
use kurogane_core::extensions::{Grant, Manifest, SettingKind, SlotKind};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{api::servers::shows_as_written, changes::wipe::check_pattern, supervisor::clean};

pub(crate) const MAX_PACKAGE: usize = 8 * 1024 * 1024;
const MAX_UNPACKED: u64 = 32 * 1024 * 1024;
const MAX_FILES: usize = 200;
const MAX_MANIFEST: usize = 64 * 1024;
/// Compiling takes time that grows with the module, so it is kept far below the package.
const MAX_WASM: usize = 4 * 1024 * 1024;
/// The version of the interface that this panel has.
const API: u64 = 1;
pub(crate) const MAX_TEXT: usize = 1000;

pub(crate) struct Package {
    pub(crate) manifest: Manifest,
    /// The files for the frames, by their path in the package.
    pub(crate) files: HashMap<String, Bytes>,
    pub(crate) wasm: Option<Bytes>,
}

/// SHA-256, as in the paths of the files.
pub(crate) fn hash(bytes: &[u8]) -> String {
    use std::fmt::Write;
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// What is wrong, which quotes the package: made safe to show.
fn refuse<T>(why: impl AsRef<str>) -> Result<T, String> {
    Err(clean(why.as_ref()))
}

fn path_is_safe(name: &str) -> bool {
    let name = name.strip_suffix('/').unwrap_or(name);
    name.len() <= 200
        && name.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        })
}

fn is_frame_file(name: &str) -> bool {
    name.strip_prefix("ui/").is_some_and(|rest| {
        rest.rsplit_once('.').is_some_and(|(_, kind)| {
            matches!(kind, "html" | "js" | "css" | "svg" | "png" | "woff2")
        })
    })
}

pub(crate) fn read(bytes: &[u8]) -> Result<Package, String> {
    if bytes.len() > MAX_PACKAGE {
        return refuse("The package is larger than 8 MiB.");
    }
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return refuse("This is not a zip file that can be read.");
    };
    if zip.has_duplicate_names() {
        return refuse("A path appears twice in the package.");
    }
    if zip.len() > MAX_FILES {
        return refuse("The package has more than 200 files.");
    }
    let mut manifest = None;
    let mut wasm = None;
    let mut files = HashMap::new();
    let mut unpacked = 0;
    for index in 0..zip.len() {
        let Ok(entry) = zip.by_index(index) else {
            return refuse("The package holds a file that cannot be read.");
        };
        let Ok(name) = entry.name().map(std::borrow::Cow::into_owned) else {
            return refuse("The package holds a name that cannot be read.");
        };
        if !path_is_safe(&name) {
            return refuse(format!(
                "The path {name} is not allowed. Use relative paths of letters, digits, dots, \
                 dashes and underscores."
            ));
        }
        if entry.is_symlink() {
            return refuse(format!("{name} is a link."));
        }
        if entry.is_dir() {
            continue;
        }
        let known = name == "extension.json" || name == "server.wasm" || is_frame_file(&name);
        if !known {
            return refuse(format!(
                "{name} does not belong in a package. It has extension.json, server.wasm and \
                 html, js, css, svg, png and woff2 files under ui/."
            ));
        }
        // What the headers say is not believed: the bytes are counted as they come out.
        let mut data = Vec::new();
        let left = MAX_UNPACKED - unpacked;
        if entry.take(left + 1).read_to_end(&mut data).is_err() {
            return refuse(format!("{name} cannot be read."));
        }
        unpacked += data.len() as u64;
        if unpacked > MAX_UNPACKED {
            return refuse("The package is larger than 32 MiB unpacked.");
        }
        let data = Bytes::from(data);
        match name.as_str() {
            "extension.json" => manifest = Some(data),
            "server.wasm" if data.len() > MAX_WASM => {
                return refuse("server.wasm is larger than 4 MiB.");
            }
            "server.wasm" => wasm = Some(data),
            _ => {
                files.insert(name, data);
            }
        }
    }
    let Some(manifest) = manifest else {
        return refuse("The package has no extension.json.");
    };
    let manifest = read_manifest(&manifest)?;
    check(&manifest, &files, wasm.is_some())?;
    Ok(Package {
        manifest,
        files,
        wasm,
    })
}

fn read_manifest(bytes: &[u8]) -> Result<Manifest, String> {
    if bytes.len() > MAX_MANIFEST {
        return refuse("extension.json is larger than 64 KiB.");
    }
    let value: Value = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(error) => return refuse(format!("extension.json is not JSON: {error}")),
    };
    // Looked at first: a manifest for a newer panel may differ in any other way.
    match value.get("api") {
        Some(api) if api.as_u64() == Some(API) => {}
        Some(api) => {
            return refuse(format!(
                "extension.json asks for api {api}, and this panel has api {API}."
            ));
        }
        None => return refuse("extension.json has no api."),
    }
    serde_json::from_value(value).or_else(|error| refuse(format!("extension.json: {error}")))
}

fn text(field: &str, value: &str, most: usize) -> Result<(), String> {
    if value.is_empty() || value.chars().count() > most || !shows_as_written(value) {
        return refuse(format!(
            "extension.json: use one line of 1 to {most} visible characters for {field}."
        ));
    }
    Ok(())
}

fn word(value: &str, least: usize, most: usize, also: &str) -> bool {
    (least..=most).contains(&value.len())
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || also.contains(c))
}

/// `MAJOR.MINOR.PATCH`, with a pre-release and build as semantic versioning has them.
fn is_version(value: &str) -> bool {
    let (rest, build) = match value.split_once('+') {
        Some((rest, build)) => (rest, Some(build)),
        None => (value, None),
    };
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let names = |part: &str| {
        part.split('.').all(|name| {
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    };
    let numbers: Vec<&str> = core.split('.').collect();
    value.len() <= 64
        && numbers.len() == 3
        && numbers.iter().all(|number| {
            !number.is_empty()
                && number.bytes().all(|b| b.is_ascii_digit())
                && (*number == "0" || !number.starts_with('0'))
        })
        && pre.is_none_or(names)
        && build.is_none_or(names)
}

fn once<T: std::hash::Hash + Eq>(items: impl IntoIterator<Item = T>) -> bool {
    let mut seen = HashSet::new();
    items.into_iter().all(|item| seen.insert(item))
}

/// A phrase is compared with what follows the time and level of a line, so it is written as the
/// line has it from there.
fn check_phrases(manifest: &Manifest, wasm: bool) -> Result<(), String> {
    if manifest.phrases.is_empty() {
        return Ok(());
    }
    if !manifest.grants.contains(&Grant::ConsoleRead) {
        return refuse("extension.json: phrases need the grant console.read.");
    }
    if !wasm {
        return refuse("extension.json has phrases, but there is no server.wasm.");
    }
    if manifest.phrases.len() > 100 {
        return refuse("extension.json: use at most 100 phrases.");
    }
    if !once(manifest.phrases.iter().map(|phrase| &phrase.id)) {
        return refuse("extension.json: a phrase id is used twice.");
    }
    for phrase in &manifest.phrases {
        if !word(&phrase.id, 1, 40, "-_.") {
            return refuse("extension.json: a phrase id is 1 to 40 of a-z, 0-9, -, _ and .");
        }
        let begins = &phrase.begins;
        if !(8..=200).contains(&begins.chars().count())
            || begins.starts_with(char::is_whitespace)
            || !shows_as_written(begins)
        {
            return refuse(
                "extension.json: a phrase begins with 8 to 200 visible characters, the first of \
                 them no space.",
            );
        }
    }
    Ok(())
}

/// The panel removes what these name, so they are held to what `docs/api/rust.md` says.
fn check_wipes(manifest: &Manifest, wasm: bool) -> Result<(), String> {
    if manifest.wipes.is_empty() {
        return Ok(());
    }
    if !manifest.grants.contains(&Grant::Wipe) {
        return refuse("extension.json: wipes need the grant wipe.");
    }
    if !wasm {
        return refuse("extension.json has wipes, but there is no server.wasm.");
    }
    if manifest.wipes.len() > 10 {
        return refuse("extension.json: use at most 10 wipes.");
    }
    if !once(manifest.wipes.iter().map(|wipe| &wipe.id)) {
        return refuse("extension.json: a wipe id is used twice.");
    }
    for wipe in &manifest.wipes {
        if !word(&wipe.id, 1, 40, "-_") {
            return refuse("extension.json: a wipe id is 1 to 40 of a-z, 0-9, - and _.");
        }
        text("a wipe's title", &wipe.title, 64)?;
        if !word(&wipe.capability, 1, 40, "-") {
            return refuse("extension.json: a wipe's capability is 1 to 40 of a-z, 0-9 and -.");
        }
        if !(1..=50).contains(&wipe.paths.len()) {
            return refuse("extension.json: a wipe has 1 to 50 paths.");
        }
        if let Some(pattern) = wipe.paths.iter().find(|pattern| !check_pattern(pattern)) {
            return refuse(format!(
                "extension.json: {pattern:?} is not a pattern a wipe may have. It is a path under \
                 the server's folder, without .. or empty parts, and its first two parts are not \
                 both *."
            ));
        }
    }
    Ok(())
}

/// Whether `value` is one that a setting of `kind` can have.
pub(crate) fn fits(kind: SettingKind, value: &Value) -> bool {
    match kind {
        SettingKind::Text => value
            .as_str()
            .is_some_and(|text| text.chars().count() <= MAX_TEXT && !text.contains('\0')),
        SettingKind::Boolean => value.is_boolean(),
        SettingKind::Number => value.is_number(),
    }
}

fn check(manifest: &Manifest, files: &HashMap<String, Bytes>, wasm: bool) -> Result<(), String> {
    // Addresses of the panel's own end like that.
    if !word(&manifest.id, 3, 40, "-") || matches!(manifest.id.as_str(), "inspect" | "bundled") {
        return refuse(
            "extension.json: the id is 3 to 40 of a-z, 0-9 and -, and not inspect or bundled.",
        );
    }
    if !is_version(&manifest.version) {
        return refuse("extension.json: the version is not a semantic version, such as 1.0.0.");
    }
    text("name", &manifest.name, 60)?;
    text("description", &manifest.description, 500)?;
    text("author", &manifest.author, 100)?;
    text("licence", &manifest.licence, 100)?;
    if (1..manifest.grants.len()).any(|n| manifest.grants[..n].contains(&manifest.grants[n])) {
        return refuse("extension.json: a grant is listed twice.");
    }
    if (1..manifest.events.len()).any(|n| manifest.events[..n].contains(&manifest.events[n])) {
        return refuse("extension.json: an event is listed twice.");
    }
    if !wasm && !(manifest.events.is_empty() && manifest.actions.is_empty()) {
        return refuse("extension.json has events or actions, but there is no server.wasm.");
    }
    check_phrases(manifest, wasm)?;
    check_wipes(manifest, wasm)?;
    if manifest.slots.len() > 10 || manifest.actions.len() > 20 || manifest.settings.len() > 50 {
        return refuse("extension.json: use at most 10 slots, 20 actions and 50 settings.");
    }
    let below = manifest
        .slots
        .iter()
        .filter(|slot| slot.slot == SlotKind::ConsoleBelow);
    if below.count() > 1 {
        return refuse("extension.json: there is one console.below slot at most.");
    }
    for slot in &manifest.slots {
        if !slot.page.ends_with(".html") || !files.contains_key(&slot.page) {
            return refuse(format!(
                "extension.json: there is no HTML file {} under ui/.",
                slot.page
            ));
        }
        match &slot.title {
            Some(title) => text("title", title, 64)?,
            None if slot.slot != SlotKind::ConsoleBelow => {
                return refuse(
                    "extension.json: server.tab, admin.page and person.page need a title.",
                );
            }
            None => {}
        }
        if slot.permission.is_some() != (slot.slot == SlotKind::ServerTab) {
            return refuse("extension.json: server.tab needs a permission, and no other slot.");
        }
    }
    if !once(manifest.actions.iter().map(|action| &action.id)) {
        return refuse("extension.json: an action id is used twice.");
    }
    for action in &manifest.actions {
        if !word(&action.id, 1, 40, "-_") {
            return refuse("extension.json: an action id is 1 to 40 of a-z, 0-9, - and _.");
        }
        text("an action's title", &action.title, 64)?;
    }
    if !once(manifest.settings.iter().map(|setting| &setting.key)) {
        return refuse("extension.json: a setting key is used twice.");
    }
    for setting in &manifest.settings {
        if !word(&setting.key, 1, 40, "-_") {
            return refuse("extension.json: a setting key is 1 to 40 of a-z, 0-9, - and _.");
        }
        text("a setting's label", &setting.label, 100)?;
        if !fits(setting.kind, &setting.default) {
            return refuse(format!(
                "extension.json: the default of {} is not of its kind.",
                setting.key
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_version;

    #[test]
    fn versions() {
        for good in [
            "1.0.0",
            "0.1.20",
            "1.2.3-rc.1",
            "1.2.3+build-5",
            "1.2.3-a+b",
        ] {
            assert!(is_version(good), "{good}");
        }
        for bad in [
            "1",
            "1.0",
            "1.0.0.0",
            "01.0.0",
            "v1.0.0",
            "1.0.0-",
            "1.0.0+a b",
        ] {
            assert!(!is_version(bad), "{bad}");
        }
    }
}
