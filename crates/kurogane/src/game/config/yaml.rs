//! YAML. The parser gives the places; what a value means is told from its text, so that `yes`,
//! `True` and quotes stay as written.

use std::fmt;

use serde::de;
use serde_json::Value;
use serde_saphyr::Spanned;

use super::{Field, MAX_DEPTH, MAX_FIELDS, number};

enum Raw {
    Null,
    /// The decoded text where the parser reads it as text.
    Scalar(Option<String>),
    Seq(Vec<Spanned<Raw>>),
    Map(Vec<(Spanned<Raw>, Spanned<Raw>)>),
}

impl<'de> de::Deserialize<'de> for Raw {
    fn deserialize<D: de::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Raw;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("YAML")
            }
            fn visit_unit<E>(self) -> Result<Raw, E> {
                Ok(Raw::Null)
            }
            fn visit_none<E>(self) -> Result<Raw, E> {
                Ok(Raw::Null)
            }
            fn visit_bool<E>(self, _: bool) -> Result<Raw, E> {
                Ok(Raw::Scalar(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Raw, E> {
                Ok(Raw::Scalar(None))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Raw, E> {
                Ok(Raw::Scalar(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Raw, E> {
                Ok(Raw::Scalar(None))
            }
            fn visit_str<E>(self, text: &str) -> Result<Raw, E> {
                Ok(Raw::Scalar(Some(text.to_owned())))
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut from: A) -> Result<Raw, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = from.next_element()? {
                    items.push(item);
                }
                Ok(Raw::Seq(items))
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut from: A) -> Result<Raw, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = from.next_entry()? {
                    entries.push(entry);
                }
                Ok(Raw::Map(entries))
            }
        }
        from.deserialize_any(Visitor)
    }
}

pub(super) fn parse(text: &str) -> Option<Vec<Field>> {
    if text.lines().all(|l| {
        let l = l.trim();
        l.is_empty() || l.starts_with('#') || l == "---"
    }) {
        return Some(Vec::new());
    }
    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_depth: MAX_DEPTH,
            max_events: 100_000,
            max_nodes: 50_000,
            max_aliases: 50,
            max_anchors: 50,
        },
        alias_limits: serde_saphyr::alias_limits! {
            max_total_replayed_events: 5_000,
        },
        with_snippet: false,
    };
    let root: Spanned<Raw> = serde_saphyr::from_str_with_options(text, options).ok()?;
    if !matches!(root.value, Raw::Map(_)) {
        return None;
    }
    let mut fields = Vec::new();
    walk(text, root, &mut Vec::new(), &mut fields)?;
    Some(fields)
}

fn span(text: &str, raw: &Spanned<Raw>) -> Option<std::ops::Range<usize>> {
    let span = raw.referenced.span();
    let start = usize::try_from(span.byte_offset()?).ok()?;
    let end = start.checked_add(usize::try_from(span.byte_len()?).ok()?)?;
    text.get(start..end)?;
    Some(start..end)
}

/// Where a bracketed collection that starts at `start` ends.
fn closing(text: &str, start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut chars = text[start..].char_indices();
    let mut before = ' ';
    while let Some((at, c)) = chars.next() {
        match c {
            '[' | '{' => depth += 1,
            ']' | '}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(start + at + 1);
                }
            }
            // A quote opens a text only where a value can begin.
            '"' | '\'' if matches!(before, '[' | '{' | ',' | ':') => loop {
                match chars.next()?.1 {
                    '\\' if c == '"' => {
                        chars.next();
                    }
                    q if q == c => break,
                    _ => {}
                }
            },
            '#' if before.is_whitespace() || matches!(before, '[' | ',') => {
                while chars.next()?.1 != '\n' {}
            }
            _ => {}
        }
        if !c.is_whitespace() {
            before = c;
        } else if before == '#' {
            before = ' ';
        }
    }
    None
}

/// An anchor or a tag before the value: changing it would change more than this place.
fn marked(text: &str, start: usize) -> bool {
    let line = &text[text[..start].rfind('\n').map_or(0, |i| i + 1)..start];
    line.split_whitespace()
        .next_back()
        .is_some_and(|word| word.starts_with(['&', '!']))
}

/// The value of a scalar, and whether it can be edited.
fn scalar(raw: &str, decoded: Option<String>) -> (Value, bool) {
    let one_line = !raw.contains(['\n', '\r']);
    if raw.starts_with(['"', '\'']) {
        return match decoded {
            Some(text) if one_line => (text.into(), true),
            _ => (raw.into(), false),
        };
    }
    // Block text, or text that goes on over several lines.
    if !one_line || raw.starts_with(['|', '>']) || decoded.as_deref().is_some_and(|d| d != raw) {
        return (raw.into(), false);
    }
    match raw {
        "true" | "True" | "TRUE" | "yes" | "Yes" | "YES" | "on" | "On" | "ON" => {
            (true.into(), true)
        }
        "false" | "False" | "FALSE" | "no" | "No" | "NO" | "off" | "Off" | "OFF" => {
            (false.into(), true)
        }
        "" | "~" | "null" | "Null" | "NULL" => (raw.into(), false),
        _ => match number(raw) {
            Some(n) => (n, true),
            // Text for the parser, or else a number in a spelling the form does not keep.
            None => (raw.into(), decoded.is_some()),
        },
    }
}

fn walk(
    text: &str,
    node: Spanned<Raw>,
    key: &mut Vec<String>,
    fields: &mut Vec<Field>,
) -> Option<()> {
    if fields.len() > MAX_FIELDS || key.len() > MAX_DEPTH {
        return None;
    }
    let mut at = span(text, &node)?;
    let alias = node.referenced != node.defined || text[at.clone()].starts_with('*');
    let marked = alias || marked(text, at.start);
    let flow = text[at.clone()].starts_with(['{', '[']);
    if flow {
        at.end = closing(text, at.start)?;
    }
    match node.value {
        Raw::Map(entries) if !alias && !entries.is_empty() => {
            for (name, value) in entries {
                let name = match name.value {
                    Raw::Scalar(Some(ref text)) => text.clone(),
                    Raw::Null => "null".into(),
                    Raw::Scalar(None) => text[span(text, &name)?].to_owned(),
                    _ => return None,
                };
                key.push(name);
                walk(text, value, key, fields)?;
                key.pop();
            }
        }
        Raw::Seq(items) => {
            let mut values = Vec::new();
            let mut places = Vec::new();
            let mut plain = !marked;
            for item in items {
                let place = span(text, &item)?;
                plain &= item.referenced == item.defined && !self::marked(text, place.start);
                match item.value {
                    Raw::Scalar(decoded) => {
                        let (value, editable) = scalar(&text[place.clone()], decoded);
                        plain &= editable;
                        values.push(value);
                        places.push(place);
                    }
                    Raw::Seq(_) | Raw::Map(_) | Raw::Null => plain = false,
                }
                if !flow {
                    at.end = at.end.max(places.last().map_or(at.end, |p| p.end));
                }
            }
            if plain {
                if let Some(first) = places.first()
                    && !flow
                {
                    at.start = first.start;
                    at.end = places.last().map_or(first.end, |p| p.end);
                }
                fields.push(Field {
                    key: key.clone(),
                    value: values.into(),
                    span: at,
                    items: places,
                    fixed: false,
                });
            } else {
                at.end = at.end.max(at.start);
                fields.push(Field::fixed(key.clone(), text, at));
            }
        }
        Raw::Scalar(decoded) if !marked => {
            let (value, editable) = scalar(&text[at.clone()], decoded);
            fields.push(Field {
                fixed: !editable,
                ..Field::scalar(key.clone(), value, at)
            });
        }
        // An empty map, a value that is not there and what an anchor or alias holds.
        _ => fields.push(Field::fixed(key.clone(), text, at)),
    }
    Some(())
}

/// Whether plain text would be read as this very text, by YAML 1.1 readers too.
fn plain_is_safe(text: &str, flow: bool) -> bool {
    !text.is_empty()
        && text.trim() == text
        && !text.starts_with([
            '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%',
            '@', '`', '=', '<', '~', '+', '.',
        ])
        && !text.contains(": ")
        && !text.contains(" #")
        && !text.ends_with(':')
        && !text.chars().any(char::is_control)
        && !(flow && text.contains([',', '[', ']', '{', '}']))
        && ![
            "true", "false", "yes", "no", "on", "off", "y", "n", "null",
        ]
        .contains(&text.to_ascii_lowercase().as_str())
        // Numbers, dates and times in all their spellings begin with a digit.
        && !(text.starts_with(|c: char| c.is_ascii_digit())
            && text
                .chars()
                .all(|c| c.is_ascii_hexdigit() || "._:-+ xXoOTZ".contains(c)))
}

/// A double-quoted string, which JSON and YAML read alike.
fn quoted(text: &str) -> String {
    let mut out = serde_json::to_string(text).unwrap_or_default();
    for (c, escape) in [
        ('\u{7f}', "\\u007f"),
        ('\u{2028}', "\\u2028"),
        ('\u{2029}', "\\u2029"),
        ('\u{feff}', "\\ufeff"),
    ] {
        out = out.replace(c, escape);
    }
    out
}

pub(super) fn written(old: Option<&str>, new: &Value, quote: bool, flow: bool) -> Option<String> {
    Some(match new {
        Value::Bool(b) => {
            let pairs = [
                ("true", "false"),
                ("True", "False"),
                ("TRUE", "FALSE"),
                ("yes", "no"),
                ("Yes", "No"),
                ("YES", "NO"),
                ("on", "off"),
                ("On", "Off"),
                ("ON", "OFF"),
            ];
            let pair = old.and_then(|old| pairs.iter().find(|p| p.0 == old || p.1 == old));
            let (yes, no) = pair.copied().unwrap_or(("true", "false"));
            if *b { yes } else { no }.to_owned()
        }
        Value::Number(n) => match old {
            Some(old) => super::fraction(old, n),
            None => n.to_string(),
        },
        Value::String(text) => match old.and_then(|old| old.chars().next()) {
            Some('\'') if !text.chars().any(char::is_control) => {
                format!("'{}'", text.replace('\'', "''"))
            }
            Some('"') => quoted(text),
            _ if !quote && plain_is_safe(text, flow) => text.clone(),
            _ => quoted(text),
        },
        _ => return None,
    })
}
