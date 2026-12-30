//! The formats of one value per line: Java properties, INI, and Palworld's one line of settings.

use std::{fmt::Write, ops::Range};

use super::Field;

/// Each line without its end, and where it starts.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split_inclusive('\n').scan(0, |at, line| {
        let start = *at;
        *at += line.len();
        Some((start, line.trim_end_matches(['\n', '\r'])))
    })
}

/// Whether a properties line goes on in the next one.
fn goes_on(line: &str) -> bool {
    line.bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1
}

/// What a key or value of a properties file says.
fn unescaped(text: &str) -> String {
    let mut out = String::new();
    let mut high = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('f') => out.push('\u{c}'),
            Some('u') => {
                let code: String = chars.by_ref().take(4).collect();
                let code = u16::from_str_radix(&code, 16).unwrap_or(0xfffd);
                match (high.take(), code) {
                    (_, 0xd800..0xdc00) => high = Some(code),
                    (Some(high), 0xdc00..0xe000) => out
                        .extend(char::decode_utf16([high, code]).map(|c| c.unwrap_or('\u{fffd}'))),
                    _ => out.push(char::from_u32(code.into()).unwrap_or('\u{fffd}')),
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// Where the key of a properties line ends and where its value starts.
fn split(line: &str) -> (usize, usize) {
    let bytes = line.as_bytes();
    let mut at = 0;
    while at < bytes.len() && !matches!(bytes[at], b'=' | b':' | b' ' | b'\t' | 0x0c) {
        at += 1 + usize::from(bytes[at] == b'\\');
    }
    let mut end = at.min(bytes.len());
    while !line.is_char_boundary(end) {
        end += 1;
    }
    let space = |b: &u8| matches!(b, b' ' | b'\t' | 0x0c);
    let mut value = end + bytes[end..].iter().take_while(|b| space(b)).count();
    if matches!(bytes.get(value), Some(b'=' | b':')) {
        value += 1;
        value += bytes[value..].iter().take_while(|b| space(b)).count();
    }
    (end, value)
}

pub(super) fn properties(text: &str) -> Vec<Field> {
    let mut fields = Vec::new();
    let mut lines = lines(text);
    while let Some((start, line)) = lines.next() {
        let body = line.trim_start_matches([' ', '\t', '\u{c}']);
        if body.is_empty() || body.starts_with(['#', '!']) {
            continue;
        }
        let start = start + line.len() - body.len();
        let (key_end, value) = split(body);
        let key = vec![unescaped(&body[..key_end])];
        let at = start + value..start + body.len();
        if goes_on(body) {
            let mut end = at.end;
            for (next, line) in lines.by_ref() {
                end = next + line.len();
                if !goes_on(line) {
                    break;
                }
            }
            fields.push(Field::fixed(key, text, at.start..end));
        } else {
            let value = unescaped(&text[at.clone()]);
            fields.push(Field::scalar(key, value.into(), at));
        }
    }
    fields
}

pub(super) fn property(old: Option<&str>, value: &str) -> String {
    let old = old.unwrap_or_default();
    // Characters beyond ASCII are written as the file writes them, else escaped, which every
    // reader takes.
    let raw = !old.is_ascii();
    let mut out = String::new();
    for (i, c) in value.chars().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{c}' => out.push_str("\\f"),
            ' ' if i == 0 => out.push_str("\\ "),
            ':' if old.contains("\\:") => out.push_str("\\:"),
            '=' if old.contains("\\=") => out.push_str("\\="),
            '#' if old.contains("\\#") => out.push_str("\\#"),
            '!' if old.contains("\\!") => out.push_str("\\!"),
            c if c.is_control() || (!raw && !c.is_ascii()) => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    let _ = write!(out, "\\u{unit:04X}");
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// The value of an INI line without the comment that may follow it, within `rest`.
fn ini_span(rest: &str) -> Range<usize> {
    let start = rest.len() - rest.trim_start().len();
    let body = &rest[start..];
    if let Some(inner) = body.strip_prefix('"')
        && let Some(close) = inner.find('"')
    {
        let after = inner[close + 1..].trim_start();
        if after.is_empty() || after.starts_with([';', '#']) {
            return start..start + close + 2;
        }
    }
    // What stands between brackets, such as Palworld's settings, holds no comment.
    if body.starts_with('(')
        && let Some(close) = body.rfind(')')
    {
        let after = body[close + 1..].trim_start();
        if after.is_empty() || after.starts_with([';', '#']) {
            return start..start + close + 1;
        }
    }
    let comment = body
        .as_bytes()
        .windows(2)
        .position(|w| w[0].is_ascii_whitespace() && matches!(w[1], b';' | b'#'));
    let end = body[..comment.unwrap_or(body.len())].trim_end().len();
    start..start + end
}

/// The section, key and value of each line that sets one.
fn settings(text: &str) -> impl Iterator<Item = (Option<&str>, &str, Range<usize>)> {
    let mut section = None;
    lines(text).filter_map(move |(start, line)| {
        let body = line.trim();
        if body.starts_with([';', '#']) || body.starts_with("//") {
            return None;
        }
        if let Some(name) = body.strip_prefix('[').and_then(|b| b.split_once(']')) {
            section = Some(name.0);
            return None;
        }
        let (key, rest) = line.split_once('=')?;
        let at = start + line.len() - rest.len();
        let value = ini_span(rest);
        Some((section, key.trim(), at + value.start..at + value.end))
    })
}

fn key_of(section: Option<&str>, key: &str) -> Vec<String> {
    section
        .into_iter()
        .chain([key])
        .map(ToOwned::to_owned)
        .collect()
}

pub(super) fn ini(text: &str) -> Vec<Field> {
    settings(text)
        .map(|(section, key, at)| {
            let key = key_of(section, key);
            let raw = &text[at.clone()];
            match raw.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
                Some(inner) => Field::scalar(key, inner.into(), at),
                // The start of a block of another format, which a line does not hold.
                None if raw.starts_with(['{', '[', '(']) => Field::fixed(key, text, at),
                None => Field::scalar(key, raw.into(), at),
            }
        })
        .collect()
}

pub(super) fn ini_value(old: Option<&str>, value: &str, quote: bool) -> String {
    if quote || old.is_some_and(|old| old.starts_with('"')) {
        format!("\"{value}\"")
    } else {
        value.to_owned()
    }
}

/// The members of `(a=1,b="x,y",c=(d,e))`, as places within `text`. None when it is not one.
fn members(text: &str, tuple: Range<usize>) -> Option<Vec<(String, Range<usize>)>> {
    let body = text[tuple.clone()].strip_prefix('(')?.strip_suffix(')')?;
    let first = tuple.start + 1;
    let mut out = Vec::new();
    let (mut depth, mut quoted, mut start) = (0usize, false, 0);
    let mut push = |range: Range<usize>| {
        let member = &body[range.clone()];
        if member.trim().is_empty() {
            return Some(());
        }
        let (key, value) = member.split_once('=')?;
        let at = first + range.end - value.len();
        let lead = value.len() - value.trim_start().len();
        out.push((
            key.trim().to_owned(),
            at + lead..at + lead + value.trim().len(),
        ));
        Some(())
    };
    let mut escaped = false;
    for (at, c) in body.char_indices() {
        if quoted {
            quoted = c != '"' || escaped;
            escaped = c == '\\' && !escaped;
            continue;
        }
        match c {
            '"' => quoted = true,
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                push(start..at)?;
                start = at + 1;
            }
            _ => {}
        }
    }
    if quoted || depth != 0 {
        return None;
    }
    push(start..body.len())?;
    Some(out)
}

pub(super) fn palworld(text: &str) -> Vec<Field> {
    let mut fields = Vec::new();
    for (section, key, at) in settings(text) {
        let tuple = (key == "OptionSettings")
            .then(|| members(text, at.clone()))
            .flatten();
        let Some(members) = tuple else {
            fields.push(Field::scalar(
                key_of(section, key),
                text[at.clone()].into(),
                at,
            ));
            continue;
        };
        for (name, place) in members {
            let mut path = key_of(section, key);
            path.push(name);
            let raw = &text[place.clone()];
            let value = raw
                .strip_prefix('"')
                .and_then(|r| r.strip_suffix('"'))
                .map_or_else(|| raw.to_owned(), |inner| inner.replace("\\\"", "\""));
            fields.push(Field::scalar(path, value.into(), place));
        }
    }
    fields
}

/// A number written with as many places as the one it replaces: `1.000000` stays so.
pub(super) fn places(old: &str, value: &str) -> Option<String> {
    let (whole, places) = old.split_once('.')?;
    whole.parse::<i64>().ok()?;
    let number: f64 = value.parse().ok().filter(|n: &f64| n.is_finite())?;
    let fits = places.bytes().all(|b| b.is_ascii_digit())
        && value
            .split_once('.')
            .is_none_or(|(_, new)| new.len() <= places.len());
    fits.then(|| format!("{number:.*}", places.len()))
}

/// One member of `OptionSettings`. None for what would end the member early.
pub(super) fn palworld_value(old: Option<&str>, value: &str) -> Option<String> {
    let old = old.unwrap_or_default();
    if old.starts_with('"') {
        if value.contains(['"', '\\']) {
            return None;
        }
        return Some(format!("\"{value}\""));
    }
    if old.starts_with('(') {
        let inner = value.strip_prefix('(')?.strip_suffix(')')?;
        return (!inner.contains(['(', ')', '"', '='])).then(|| value.to_owned());
    }
    if value.contains([',', '(', ')', '"', '=']) {
        return None;
    }
    Some(value.to_owned())
}
