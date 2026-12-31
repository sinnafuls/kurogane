//! Console lines that begin with a phrase of an extension, as `docs/api/extensions.md` has it.
//! The hub asks about every new line while it holds its lock, so this only looks: the line is
//! handed on to [`super::events`], which does the rest.

use std::{borrow::Cow, collections::HashMap, sync::Arc};

use kurogane_core::extensions::{Grant, ManifestPhrase, PhraseSource};
use kurogane_db::extensions as db;

use super::{manifest_of, safe_mode};
use crate::AppState;

/// The shortest phrase, so that the first bytes of a line say which phrases can fit it.
const START: usize = 8;

pub(crate) struct Phrase {
    pub(crate) extension: Arc<str>,
    pub(crate) id: Arc<str>,
    begins: String,
    source: PhraseSource,
}

/// The phrases of all extensions that are on, by how they start.
#[derive(Default)]
pub(crate) struct Phrases(HashMap<[u8; START], Vec<Phrase>>);

impl Phrases {
    pub(crate) fn add(&mut self, extension: &str, phrases: Vec<ManifestPhrase>) {
        let extension: Arc<str> = extension.into();
        for phrase in phrases {
            let ManifestPhrase { id, begins, source } = phrase;
            if let Some(start) = begins.as_bytes().first_chunk::<START>() {
                self.0.entry(*start).or_default().push(Phrase {
                    extension: extension.clone(),
                    id: id.into(),
                    begins,
                    source,
                });
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The phrases for lines of `source` that `line` begins with. It has been through [`bare`].
    pub(crate) fn of<'a>(
        &'a self,
        source: PhraseSource,
        line: &'a str,
    ) -> impl Iterator<Item = &'a Phrase> {
        line.as_bytes()
            .first_chunk::<START>()
            .and_then(|start| self.0.get(start))
            .into_iter()
            .flatten()
            .filter(move |phrase| phrase.source == source && line.starts_with(&phrase.begins))
    }
}

/// The line without its colour codes, and without the time and level that a logger puts in
/// front. Nothing else is taken away: chat begins with a name, and so it stays.
pub(crate) fn bare(line: &str) -> Cow<'_, str> {
    if line.contains('\x1b') {
        let plain = uncoloured(line);
        let start = plain.len() - message(&plain).len();
        Cow::Owned(plain[start..].to_owned())
    } else {
        Cow::Borrowed(message(line))
    }
}

/// Without the terminal's `ESC [ … letter` sequences.
fn uncoloured(line: &str) -> String {
    let mut parts = line.split('\x1b');
    let mut plain = String::with_capacity(line.len());
    plain.push_str(parts.next().unwrap_or_default());
    for part in parts {
        let code = part.strip_prefix('[').and_then(|code| {
            let end = code.find(|c: char| !(c.is_ascii_digit() || c == ';' || c == '?'))?;
            code[end..]
                .starts_with(|c: char| c.is_ascii_alphabetic())
                .then(|| &code[end + 1..])
        });
        plain.push_str(code.unwrap_or(part));
    }
    plain
}

fn message(line: &str) -> &str {
    let line = line.trim_start();
    after_log(line).unwrap_or(line).trim_start()
}

/// `[inside]` and what follows.
fn bracket(text: &str) -> Option<(&str, &str)> {
    text.strip_prefix('[')?.split_once(']')
}

fn level(word: &str) -> bool {
    const LEVELS: [&str; 8] = [
        "TRACE", "DEBUG", "INFO", "WARN", "WARNING", "ERROR", "FATAL", "SEVERE",
    ];
    LEVELS.iter().any(|level| word.eq_ignore_ascii_case(level))
}

/// `12:00:00` or `12:00:00.123`.
fn clock(word: &str) -> bool {
    let bytes = word.as_bytes();
    bytes.len() >= 8
        && bytes.iter().enumerate().all(|(at, b)| match at {
            2 | 5 => *b == b':',
            8 => *b == b'.' || *b == b',',
            _ => b.is_ascii_digit(),
        })
}

/// What follows the prefix of a log line, if it is one of the known ones:
/// `[12:00:00 INFO]: ` (Paper), `[12:00:00] [Server thread/INFO]: ` (the game, Fabric),
/// `[31Dec2026 12:00:00.000] [main/INFO] [a.Logger/]: ` (Forge),
/// `[12:00:00] [main/INFO] (FabricLoader) ` and `[1.234s][warning][os,thread] ` (the JVM).
fn after_log(line: &str) -> Option<&str> {
    let (head, rest) = bracket(line)?;
    // The JVM's own messages begin with the seconds that it has run.
    if let Some(seconds) = head.strip_suffix('s')
        && !seconds.is_empty()
        && seconds.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        let (name, rest) = bracket(rest)?;
        let (_, rest) = bracket(rest)?;
        return level(name.trim_end()).then_some(rest);
    }
    let mut words = head.split(' ');
    let word = words.next()?;
    if !clock(word) {
        // A date before the time.
        if !word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return None;
        }
        words.next().filter(|word| clock(word))?;
    }
    match (words.next(), words.next()) {
        (Some(name), None) => return level(name).then(|| rest.strip_prefix(": "))?,
        (None, _) => {}
        _ => return None,
    }
    let (thread, rest) = bracket(rest.strip_prefix(' ')?)?;
    if !level(thread.rsplit_once('/')?.1) {
        return None;
    }
    if let Some(message) = rest.strip_prefix(": ") {
        return Some(message);
    }
    let rest = rest.strip_prefix(' ')?;
    if let Some((_, rest)) = bracket(rest) {
        return rest.strip_prefix(": ");
    }
    rest.strip_prefix('(')?
        .split_once(") ")
        .map(|(_, rest)| rest)
}

/// Gives the hub the phrases of the extensions as they are now. Without any, lines are not
/// looked at.
pub(crate) async fn reload(state: &AppState) {
    // Not there in safe mode.
    let Some(told) = state.extensions.events.told() else {
        return;
    };
    // One at a time, so that an older list never replaces a newer one.
    let _turn = state.extensions.events.reloading.lock().await;
    let rows = match db::list(&state.db).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "could not read the phrases of the extensions");
            return;
        }
    };
    let mut phrases = Phrases::default();
    for row in rows {
        if row.enabled
            && !safe_mode(state)
            && row.grants.iter().any(|g| g == Grant::ConsoleRead.as_str())
            && let Some(manifest) = manifest_of(&row)
        {
            phrases.add(&row.id, manifest.phrases);
        }
    }
    let watch = (!phrases.is_empty()).then_some((phrases, told));
    state.hub.watch_consoles(watch);
}

#[cfg(test)]
mod tests {
    use kurogane_core::extensions::{ManifestPhrase, PhraseSource};

    use super::{Phrases, bare};

    const PHRASE: &str = "java.lang.OutOfMemoryError: unable to create native thread";

    fn matches(line: &str) -> bool {
        let mut phrases = Phrases::default();
        let begins = PHRASE.to_owned();
        let id = "threads".to_owned();
        let source = PhraseSource::Server;
        phrases.add("doctor", vec![ManifestPhrase { id, begins, source }]);
        phrases.of(source, &bare(line)).next().is_some()
    }

    #[test]
    fn the_time_and_level_of_the_known_loggers_are_taken_away() {
        for prefix in [
            "",
            "\t",
            "[12:00:00 INFO]: ",
            "[12:00:00 ERROR]: \t",
            "[12:00:00] [Server thread/INFO]: ",
            "[12:00:00] [User Authenticator #1/WARN]: ",
            "[31Dec2026 12:00:00.123] [main/INFO] [net.minecraft.server.Main/]: ",
            "[12:00:00] [main/ERROR] [FML]: ",
            "[12:00:00] [main/INFO] (FabricLoader) ",
            "[12.345s][warning][os,thread] ",
            "\x1b[0;31;1m[12:00:00 ERROR]: \x1b[0;31;1m",
            "\x1b[33m[12:00:00] [main/WARN]: \x1b[m",
        ] {
            assert!(matches(&format!("{prefix}{PHRASE}: x")), "{prefix:?}");
        }
    }

    /// Whatever a player can make the server print.
    #[test]
    fn what_a_player_writes_never_begins_a_line() {
        for said in [
            format!("<bob> {PHRASE}"),
            format!("bob: {PHRASE}"),
            format!("[Not Secure] <bob> {PHRASE}"),
            format!("[Rank] bob: {PHRASE}"),
            format!("<[12:00:00 INFO]: {PHRASE}> hi"),
            format!("<bob> [12:00:00 INFO]: {PHRASE}"),
            format!("bob issued server command: /say {PHRASE}"),
            format!("[bob] {PHRASE}"),
            format!("[Server] {PHRASE}"),
            format!("* bob {PHRASE}"),
            format!("[bob: {PHRASE}]"),
            format!("bob has the following entity data: {{Text1: '{PHRASE}'}}"),
            format!("Named entity Wolf['{PHRASE}'/1] died"),
            format!("\"bob<2><STEAM_1:0:1><>\" say \"{PHRASE}\""),
            // A nickname that looks like the time and level.
            format!("<bob\x1b[2K\r> {PHRASE}"),
            format!("[12:00:00] bob: {PHRASE}"),
            format!("[12:00:00 Rank]: {PHRASE}"),
        ] {
            for prefix in [
                "",
                "[12:00:00 INFO]: ",
                "[12:00:00] [Async Chat Thread - #0/INFO]: ",
                "[31Dec2026 12:00:00.123] [Server thread/INFO] [minecraft/MinecraftServer]: ",
                "[12:00:00] [Server thread/INFO] (Minecraft) ",
            ] {
                let line = format!("{prefix}{said}");
                assert!(!matches(&line), "{line:?}");
            }
        }
        // Only one prefix is taken away.
        let twice = format!("[12:00:00 INFO]: [12:00:00 INFO]: {PHRASE}");
        assert!(!matches(&twice));
    }
}
