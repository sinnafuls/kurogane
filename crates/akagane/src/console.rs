//! A server's console: cutting output into lines, numbering them and keeping the newest.

use std::{
    collections::VecDeque,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use kurogane_proto::v1::{ConsoleLine, ConsoleSource};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, watch};
use uuid::Uuid;

use crate::store::Store;

pub const MAX_LINE_BYTES: usize = 4096;
const KEPT_LINES: usize = 1000;
/// A server may print this many lines a second, and twice as many in a burst.
const LINES_PER_SECOND: f64 = 1000.0;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

/// One output stream being cut into lines. Holds at most one line's worth of bytes.
#[derive(Debug, Default)]
pub struct Splitter {
    partial: Vec<u8>,
    /// The rest of an over-long line is being thrown away.
    pub discarding: bool,
}

/// Untrusted bytes as text of at most [`MAX_LINE_BYTES`].
fn text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    text.truncate(text.floor_char_boundary(MAX_LINE_BYTES));
    text
}

/// Pterodactyl's images print each command they run after a prompt with their own name in it.
/// Only a prompt that starts the line is changed, whatever its colours: the rest is the game's.
fn our_prompt(text: String) -> String {
    const THEIRS: &str = "container@pterodactyl~";
    let mut rest = text.as_str();
    while let Some(code) = rest.strip_prefix("\x1b[") {
        let after = code.trim_start_matches(|c: char| c.is_ascii_digit() || c == ';');
        let Some(after) = after.strip_prefix('m') else {
            break;
        };
        rest = after;
    }
    match rest.strip_prefix(THEIRS) {
        Some(command) => {
            let colours = &text[..text.len() - rest.len()];
            format!("{colours}container@akagane~{command}")
        }
        None => text,
    }
}

/// Drops the first bytes of a character that the limit cut in two.
fn whole_characters(bytes: &[u8]) -> &[u8] {
    match std::str::from_utf8(bytes) {
        Err(error) if error.error_len().is_none() => &bytes[..error.valid_up_to()],
        _ => bytes,
    }
}

impl Splitter {
    pub fn new(discarding: bool) -> Self {
        Self {
            partial: Vec::new(),
            discarding,
        }
    }

    /// Takes a piece of output. Returns how much of it never has to be read again, if any:
    /// what follows that point is still held here.
    pub fn push(&mut self, chunk: &[u8], mut line: impl FnMut(String)) -> Option<usize> {
        let mut done = None;
        let mut at = 0;
        while at < chunk.len() {
            let rest = &chunk[at..];
            let newline = rest.iter().position(|b| *b == b'\n');
            let piece = &rest[..newline.unwrap_or(rest.len())];
            if !self.discarding {
                let room = MAX_LINE_BYTES - self.partial.len();
                if piece.len() > room {
                    self.partial.extend_from_slice(&piece[..room]);
                    line(text(whole_characters(&self.partial)));
                    self.partial.clear();
                    self.discarding = true;
                } else {
                    self.partial.extend_from_slice(piece);
                }
            }
            match newline {
                Some(newline) => {
                    if !self.discarding {
                        line(text(&self.partial));
                        self.partial.clear();
                    }
                    self.discarding = false;
                    at += newline + 1;
                    done = Some(at);
                }
                None => at = chunk.len(),
            }
        }
        if self.discarding {
            done = Some(chunk.len());
        }
        done
    }

    /// The unfinished line, when the output has ended.
    pub fn finish(&mut self) -> Option<String> {
        let last = (!self.partial.is_empty()).then(|| text(&self.partial));
        self.partial.clear();
        last
    }
}

/// Refuses lines above the rate, so a server cannot keep the daemon busy writing them. It goes
/// by when a line was printed, so that reading a backlog drops nothing extra.
pub struct Rate {
    tokens: f64,
    at_ms: i64,
}

impl Rate {
    pub fn new() -> Self {
        Self {
            tokens: 2.0 * LINES_PER_SECOND,
            at_ms: 0,
        }
    }

    pub fn allow(&mut self, at_ms: i64) -> bool {
        let earned = at_ms.saturating_sub(self.at_ms).max(0) as f64 / 1000.0 * LINES_PER_SECOND;
        self.tokens = (self.tokens + earned).min(2.0 * LINES_PER_SECOND);
        // Follows a clock that is set back, or nothing would be earned until it caught up.
        self.at_ms = at_ms;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

/// How far one stream of a container's log has been turned into lines.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
pub struct Mark {
    /// Docker's time of the log entry, in nanoseconds.
    pub at: i64,
    /// Bytes of that entry already used.
    pub used: usize,
    pub discarding: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Checkpoint {
    pub container: String,
    pub stdout: Mark,
    pub stderr: Mark,
}

/// A line waiting for its number. Without text it was dropped, and leaves a gap.
pub struct Pending {
    pub source: ConsoleSource,
    pub at_ms: i64,
    pub text: Option<String>,
}

struct Inner {
    next_seq: u64,
    lines: VecDeque<ConsoleLine>,
    checkpoint: Checkpoint,
}

pub struct Console {
    server: Uuid,
    store: Store,
    inner: Mutex<Inner>,
    changed: Arc<watch::Sender<()>>,
}

impl Console {
    pub async fn open(
        server: Uuid,
        store: Store,
        changed: Arc<watch::Sender<()>>,
    ) -> anyhow::Result<Self> {
        let (next_seq, checkpoint, lines) = store.console(server).await?;
        let checkpoint = serde_json::from_str(&checkpoint).unwrap_or_default();
        Ok(Self {
            server,
            store,
            inner: Mutex::new(Inner {
                next_seq,
                lines: lines.into(),
                checkpoint,
            }),
            changed,
        })
    }

    /// Where reading `container`'s log stopped, or the beginning for a new one.
    pub async fn checkpoint(&self, container: &str) -> Checkpoint {
        let inner = self.inner.lock().await;
        if inner.checkpoint.container == container {
            inner.checkpoint.clone()
        } else {
            Checkpoint {
                container: container.to_owned(),
                ..Checkpoint::default()
            }
        }
    }

    pub async fn append(&self, pending: Vec<Pending>, checkpoint: Option<Checkpoint>) {
        let mut inner = self.inner.lock().await;
        let mut seq = inner.next_seq;
        let mut lines = Vec::new();
        for line in pending {
            if let Some(text) = line.text {
                lines.push(ConsoleLine {
                    seq,
                    at_ms: line.at_ms,
                    source: line.source.into(),
                    text: our_prompt(text),
                });
            }
            seq += 1;
        }
        let excess = lines.len().saturating_sub(KEPT_LINES);
        lines.drain(..excess);
        let checkpoint = checkpoint.unwrap_or_else(|| inner.checkpoint.clone());
        let oldest = seq.saturating_sub(KEPT_LINES as u64);
        let saved = serde_json::to_string(&checkpoint).unwrap_or_default();
        if let Err(error) = self
            .store
            .append(self.server, &lines, seq, oldest, &saved)
            .await
        {
            tracing::error!(server = %self.server, %error, "could not store console lines");
        }
        inner.next_seq = seq;
        inner.checkpoint = checkpoint;
        inner.lines.extend(lines);
        while inner.lines.front().is_some_and(|line| line.seq < oldest) {
            inner.lines.pop_front();
        }
        drop(inner);
        self.changed.send_replace(());
    }

    /// A line from the daemon itself.
    pub async fn say(&self, text: impl Into<String>) {
        let mut text = text.into();
        text.truncate(text.floor_char_boundary(MAX_LINE_BYTES));
        self.append(
            vec![Pending {
                source: ConsoleSource::Daemon,
                at_ms: now_ms(),
                text: Some(text),
            }],
            None,
        )
        .await;
    }

    /// The number the next line will get.
    pub async fn next_seq(&self) -> u64 {
        self.inner.lock().await.next_seq
    }

    /// At most `max` kept lines after `seq`.
    pub async fn after(&self, seq: u64, max: usize) -> Vec<ConsoleLine> {
        let inner = self.inner.lock().await;
        let from = inner.lines.partition_point(|line| line.seq <= seq);
        inner.lines.range(from..).take(max).cloned().collect()
    }

    /// The panel holds lines up to `seq`. Numbering goes on from there if this daemon has
    /// lost its state. Returns the number taken for it.
    pub async fn continue_after(&self, seq: u64) -> u64 {
        // Numbers are stored as i64, and there has to be room to count on from there.
        let seq = seq.min(1 << 62);
        let mut inner = self.inner.lock().await;
        inner.next_seq = inner.next_seq.max(seq + 1);
        seq
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::sync::watch;
    use uuid::Uuid;

    use super::{Console, MAX_LINE_BYTES, Rate, Splitter, our_prompt};
    use crate::store::Store;

    #[tokio::test]
    async fn a_number_out_of_range_from_the_panel_does_no_harm() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = Store::open(&temp.path().join("state.db"))
            .await
            .expect("store");
        let (server, changed) = (Uuid::from_u128(1), Arc::new(watch::Sender::new(())));
        let console = Console::open(server, store.clone(), changed)
            .await
            .expect("open");
        let taken = console.continue_after(u64::MAX).await;
        console.say("still here").await;
        assert_eq!(console.after(taken, 10).await.len(), 1);
        let (_, _, stored) = store.console(server).await.expect("read");
        assert_eq!(stored.len(), 1);
    }

    #[test]
    fn the_prompt_of_an_image_names_this_daemon() {
        for (theirs, ours) in [
            (
                "\x1b[1m\x1b[33mcontainer@pterodactyl~ \x1b[0mjava -version",
                "\x1b[1m\x1b[33mcontainer@akagane~ \x1b[0mjava -version",
            ),
            ("container@pterodactyl~ ls", "container@akagane~ ls"),
            // What a player or a plugin writes stays as it is.
            (
                "<anna> container@pterodactyl~ hi",
                "<anna> container@pterodactyl~ hi",
            ),
            ("\x1b[33", "\x1b[33"),
            ("", ""),
        ] {
            assert_eq!(our_prompt(theirs.to_owned()), ours);
        }
    }

    #[test]
    fn a_flood_is_cut_by_the_time_it_was_printed() {
        let mut rate = Rate::new();
        assert_eq!((0..5000).filter(|_| rate.allow(1_000_000)).count(), 2000);
        assert!(rate.allow(1_001_000));
        // An hour back on the clock does not silence the server for an hour.
        while rate.allow(1_001_000) {}
        assert!(!rate.allow(0));
        assert!(rate.allow(1000));
    }

    fn split(splitter: &mut Splitter, chunk: &[u8]) -> (Vec<String>, Option<usize>) {
        let mut lines = Vec::new();
        let done = splitter.push(chunk, |line| lines.push(line));
        (lines, done)
    }

    #[test]
    fn lines_are_cut_once_and_the_rest_thrown_away() {
        let mut splitter = Splitter::default();
        assert_eq!(
            split(&mut splitter, b"a\r\nb\xff\nc"),
            (vec!["a".into(), "b\u{fffd}".into()], Some(6))
        );
        assert_eq!(split(&mut splitter, b"d"), (vec![], None));
        assert_eq!(splitter.finish(), Some("cd".into()));

        let long = format!("a{}", "é".repeat(MAX_LINE_BYTES));
        let (lines, done) = split(&mut splitter, long.as_bytes());
        assert_eq!(lines, [format!("a{}", "é".repeat(2047))]);
        assert_eq!(done, Some(long.len()));
        // Endless output without a newline gives nothing more and holds nothing.
        for _ in 0..1000 {
            assert_eq!(split(&mut splitter, &[b'x'; 16384]), (vec![], Some(16384)));
        }
        assert_eq!(splitter.finish(), None);
        assert_eq!(split(&mut splitter, b"xx\nnext\n").0, ["next"]);
    }

    #[test]
    fn bad_bytes_cannot_make_a_line_longer_than_the_limit() {
        let mut splitter = Splitter::default();
        let mut chunk = vec![0xff; MAX_LINE_BYTES];
        chunk.push(b'\n');
        let (lines, _) = split(&mut splitter, &chunk);
        assert!(lines[0].len() <= MAX_LINE_BYTES);
    }
}
