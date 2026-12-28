//! INI files and the `file` parser, which are edited line by line.

use std::collections::{BTreeSet, HashMap};

use anyhow::bail;

use super::{Pairs, newline};

/// Neither format can escape a line break, so a text with one cannot be written. The error
/// does not repeat the text, which may be a password.
fn one_line(text: &str, what: &str) -> anyhow::Result<()> {
    if text
        .chars()
        .any(|c| matches!(c, '\u{2028}' | '\u{2029}') || (c.is_control() && c != '\t'))
    {
        bail!("{what} has a line break or control character");
    }
    Ok(())
}

/// A line and its ending.
fn split_ending(line: &[u8]) -> (&[u8], &[u8]) {
    let mut end = line.len();
    while end > 0 && matches!(line[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    line.split_at(end)
}

/// Every line that begins with a key becomes the value.
pub fn file(before: &[u8], set: &Pairs) -> anyhow::Result<Vec<u8>> {
    let mut keys = HashMap::new();
    for (key, value) in set {
        if key.is_empty() {
            bail!("an empty key would replace every line");
        }
        one_line(value, &format!("the value of {key:?}"))?;
        keys.insert(key.as_bytes(), value.as_bytes());
    }
    // The longest first, so that `port` does not take the line of `port_query`.
    let lengths: BTreeSet<usize> = keys.keys().map(|key| key.len()).collect();
    let mut out = Vec::new();
    for line in before.split_inclusive(|b| *b == b'\n') {
        let (text, ending) = split_ending(line);
        let found = lengths
            .iter()
            .rev()
            .find_map(|length| keys.get(text.get(..*length)?));
        out.extend_from_slice(found.copied().unwrap_or(text));
        out.extend_from_slice(ending);
    }
    Ok(out)
}

/// The section a header line opens.
fn header(line: &[u8]) -> Option<&[u8]> {
    let line = line.trim_ascii();
    let inner = line.strip_prefix(b"[")?;
    Some(&inner[..inner.iter().rposition(|b| *b == b']')?])
}

/// The name a line sets and where its value begins.
fn assignment(line: &[u8]) -> Option<(&[u8], usize)> {
    if matches!(line.trim_ascii_start().first(), Some(b';' | b'#' | b'[')) {
        return None;
    }
    let equals = line.iter().position(|b| *b == b'=')?;
    let after = &line[equals + 1..];
    let spaces = after.len() - after.trim_ascii_start().len();
    Some((line[..equals].trim_ascii(), equals + 1 + spaces))
}

fn split_key(key: &str) -> anyhow::Result<(Option<&str>, &str)> {
    let (section, name) = if let Some(rest) = key.strip_prefix('[')
        && let Some((section, name)) = rest.split_once("].")
    {
        (Some(section), name)
    } else {
        key.split_once('.')
            .map_or((None, key), |(section, name)| (Some(section), name))
    };
    one_line(key, "a key")?;
    if name.trim().is_empty()
        || name.contains('=')
        || name.trim_start().starts_with(['[', ';', '#'])
        || section.is_some_and(|s| s.contains(']'))
    {
        bail!("{key:?} is not a key");
    }
    Ok((section, name))
}

/// A section's name, or none for what comes before the first one.
type Section<'a> = Option<&'a [u8]>;

pub fn ini(before: &[u8], set: &Pairs) -> anyhow::Result<Vec<u8>> {
    let end = newline(before).as_bytes();
    let mut wanted = Vec::new();
    for (key, value) in set {
        let (section, name) = split_key(key)?;
        one_line(value, &format!("the value of {key:?}"))?;
        wanted.push((section.map(str::as_bytes), name, value.as_bytes()));
    }
    let mut lines: Vec<Vec<u8>> = before
        .split_inclusive(|b| *b == b'\n')
        .map(<[u8]>::to_vec)
        .collect();
    // Read once: where each name is first set, and where each section's last content ends.
    let mut found: HashMap<(Section, &[u8]), (usize, usize)> = HashMap::new();
    let mut ends: HashMap<Section, usize> = HashMap::from([(None, 0)]);
    let mut inside: Section = None;
    for (at, line) in before.split_inclusive(|b| *b == b'\n').enumerate() {
        let text = split_ending(line).0;
        if let Some(opened) = header(text) {
            inside = Some(opened);
            ends.insert(inside, at + 1);
            continue;
        }
        if !text.trim_ascii().is_empty() {
            ends.insert(inside, at + 1);
        }
        if let Some((name, value_at)) = assignment(text) {
            found.entry((inside, name)).or_insert((at, value_at));
        }
    }
    let mut added: HashMap<usize, Vec<u8>> = HashMap::new();
    // New sections, in the order of their first key.
    let mut new: Vec<(&[u8], Vec<u8>)> = Vec::new();
    let mut new_at: HashMap<&[u8], usize> = HashMap::new();
    for (section, name, value) in wanted {
        if let Some(&(at, value_at)) = found.get(&(section, name.trim().as_bytes())) {
            let (text, ending) = split_ending(&lines[at]);
            lines[at] = [&text[..value_at], value, ending].concat();
            continue;
        }
        let line = [name.as_bytes(), b"=", value, end].concat();
        if let Some(&at) = ends.get(&section) {
            added.entry(at).or_default().extend(line);
        } else {
            let section = section.unwrap_or_default();
            let index = *new_at.entry(section).or_insert_with(|| {
                new.push((section, Vec::new()));
                new.len() - 1
            });
            new[index].1.extend(line);
        }
    }
    let mut out = Vec::new();
    let mut last_is_blank = true;
    for at in 0..=lines.len() {
        if let Some(more) = added.remove(&at) {
            if !out.is_empty() && !out.ends_with(b"\n") {
                out.extend_from_slice(end);
            }
            out.extend(more);
            last_is_blank = false;
        }
        if let Some(line) = lines.get(at) {
            out.extend_from_slice(line);
            last_is_blank = line.trim_ascii().is_empty();
        }
    }
    for (section, keys) in new {
        if !out.is_empty() && !out.ends_with(b"\n") {
            out.extend_from_slice(end);
        }
        if !last_is_blank {
            out.extend_from_slice(end);
        }
        out.extend([b"[", section, b"]", end].concat());
        out.extend(keys);
        last_is_blank = false;
    }
    Ok(out)
}
