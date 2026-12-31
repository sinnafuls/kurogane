//! Banners, as `docs/api/extensions.md` describes them.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BannerKind {
    Info,
    Warning,
    Maintenance,
}

impl BannerKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Maintenance => "maintenance",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Info, Self::Warning, Self::Maintenance]
            .into_iter()
            .find(|kind| kind.as_str() == name)
    }
}

/// One banner as it is shown to a person.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Banner {
    pub id: Uuid,
    pub kind: BannerKind,
    pub title: String,
    /// With the marks of the small Markdown subset. Never HTML.
    pub text: String,
    #[serde(with = "time::serde::rfc3339")]
    pub from: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub until: OffsetDateTime,
}

/// An open `**` or `*`, and what has followed it.
struct Open {
    mark: &'static str,
    said: String,
}

/// Takes back the marks that were never closed: they are text.
fn literal(open: &mut Vec<Open>, out: &mut String, above: usize) {
    while open.len() > above {
        let Some(frame) = open.pop() else { break };
        let into = open.last_mut().map_or(&mut *out, |frame| &mut frame.said);
        into.push_str(frame.mark);
        into.push_str(&frame.said);
    }
}

/// A link at the start of `rest`: its words, its address and its length.
fn link(rest: &str) -> Option<(&str, &str, usize)> {
    let close = rest.find(']')?;
    let label = &rest[1..close];
    if label.is_empty() || label.contains(['[', '\n']) {
        return None;
    }
    let after = rest[close + 1..].strip_prefix('(')?;
    let end = after.find(')')?;
    let address = &after[..end];
    let web = address.len() > 8
        && address.as_bytes()[..8].eq_ignore_ascii_case(b"https://")
        && !matches!(address.as_bytes()[8], b'/' | b'?' | b'#');
    let panel = address.starts_with('/') && !address.starts_with("//");
    let clean =
        !address.contains(|c: char| c == '\\' || c == '(' || c.is_whitespace() || c.is_control());
    ((web || panel) && clean).then(|| (label, address, close + end + 3))
}

/// The text without the marks, for a notification. It reads the marks as the web app does, in
/// `web/src/lib/features/banners/markdown.ts`.
#[must_use]
pub fn plain_text(text: &str) -> String {
    // Embeddings, overrides and isolates could disguise what a link says.
    let text = text.replace(
        |c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'),
        "",
    );
    let text = text.as_str();
    let mut out = String::new();
    // At most one of each mark is open, so this never holds more than two.
    let mut open: Vec<Open> = Vec::new();
    let mut at = 0;
    while let Some(next) = text[at..].chars().next() {
        let rest = &text[at..];
        let mut taken = next.len_utf8();
        let mut said = None;
        if next == '`' {
            if let Some(end) = rest[1..].find(['`', '\n'])
                && end > 0
                && rest.as_bytes()[end + 1] == b'`'
            {
                said = Some(rest[1..=end].to_owned());
                taken = end + 2;
            }
        } else if next == '[' {
            if let Some((label, address, length)) = link(rest) {
                let words = plain_text(label);
                said = Some(if address.starts_with('/') || words == address {
                    words
                } else {
                    format!("{words} ({address})")
                });
                taken = length;
            }
        } else if next == '\n' {
            literal(&mut open, &mut out, 0);
        } else if next == '*' {
            let closes = text[..at]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_whitespace());
            let italic_on_top = open.last().is_some_and(|frame| frame.mark == "*");
            let mark = if rest.starts_with("**")
                && !(closes && italic_on_top && rest.starts_with("***"))
            {
                "**"
            } else {
                "*"
            };
            taken = mark.len();
            let opens = rest[taken..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace());
            let held = open.iter().position(|frame| frame.mark == mark);
            match held {
                Some(held) if closes && !open[held].said.is_empty() => {
                    literal(&mut open, &mut out, held + 1);
                    said = open.pop().map(|frame| frame.said);
                }
                None if opens => {
                    open.push(Open {
                        mark,
                        said: String::new(),
                    });
                    said = Some(String::new());
                }
                _ => {}
            }
        }
        let into = open.last_mut().map_or(&mut out, |frame| &mut frame.said);
        match said {
            Some(said) => into.push_str(&said),
            None => into.push_str(&text[at..at + taken]),
        }
        at += taken;
    }
    literal(&mut open, &mut out, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::plain_text;

    #[test]
    fn marks_are_taken_off_and_all_else_stays() {
        for (marked, plain) in [
            ("**Back** *soon*, run `stop`", "Back soon, run stop"),
            ("***both*** and **a *b* c**", "both and a b c"),
            (
                "[status](https://example.test/s) [here](/account)",
                "status (https://example.test/s) here",
            ),
            ("2 * 3 * 4, **open\n*line", "2 * 3 * 4, **open\n*line"),
            (
                "<b>x</b> [x](//evil) [y](javascript:void)",
                "<b>x</b> [x](//evil) [y](javascript:void)",
            ),
            ("`a*b*` ` [é", "a*b* ` [é"),
            ("\u{202e}**ab**\u{2069}", "ab"),
        ] {
            assert_eq!(plain_text(marked), plain, "{marked}");
        }
        let long = "*[x ".repeat(5_000);
        assert_eq!(plain_text(&long), long);
    }
}
