//! INI files and the `file` parser, which are edited line by line.

use anyhow::bail;

use super::{Pairs, newline};

/// Neither format can escape a line break, so a value with one cannot be written.
fn one_line(text: &str) -> anyhow::Result<()> {
    if text
        .chars()
        .any(|c| matches!(c, '\u{2028}' | '\u{2029}') || (c.is_control() && c != '\t'))
    {
        bail!("{text:?} has a line break or control character");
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
    for (key, value) in set {
        if key.is_empty() {
            bail!("an empty key would replace every line");
        }
        one_line(value)?;
    }
    let mut out = Vec::new();
    for line in before.split_inclusive(|b| *b == b'\n') {
        let (text, ending) = split_ending(line);
        // The longest key, so that `port` does not take the line of `port_query`.
        let found = set
            .iter()
            .filter(|(key, _)| text.starts_with(key.as_bytes()))
            .max_by_key(|(key, _)| key.len());
        out.extend_from_slice(found.map_or(text, |(_, value)| value.as_bytes()));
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
    one_line(key)?;
    if name.trim().is_empty()
        || name.contains('=')
        || name.trim_start().starts_with(['[', ';', '#'])
        || section.is_some_and(|s| s.contains(']'))
    {
        bail!("{key:?} is not a key");
    }
    Ok((section, name))
}

pub fn ini(before: &[u8], set: &Pairs) -> anyhow::Result<Vec<u8>> {
    let end = newline(before).as_bytes();
    let mut lines: Vec<Vec<u8>> = before
        .split_inclusive(|b| *b == b'\n')
        .map(<[u8]>::to_vec)
        .collect();
    for (key, value) in set {
        let (section, name) = split_key(key)?;
        one_line(value)?;
        let mut inside = section.is_none();
        let mut found = None;
        // After the last line of the section that holds anything.
        let mut insert = section.is_none().then_some(0);
        for (at, line) in lines.iter().enumerate() {
            let text = split_ending(line).0;
            if let Some(opened) = header(text) {
                inside = section.is_some_and(|s| s.as_bytes() == opened);
                if inside {
                    insert = Some(at + 1);
                }
                continue;
            }
            if !inside {
                continue;
            }
            if !text.trim_ascii().is_empty() {
                insert = Some(at + 1);
            }
            if let Some((own, value_at)) = assignment(text)
                && own == name.trim().as_bytes()
            {
                found = Some((at, value_at));
                break;
            }
        }
        if let Some((at, value_at)) = found {
            let (text, ending) = split_ending(&lines[at]);
            lines[at] = [&text[..value_at], value.as_bytes(), ending].concat();
            continue;
        }
        if let Some(last) = lines.last_mut()
            && !last.ends_with(b"\n")
        {
            last.extend_from_slice(end);
        }
        let line = [name.as_bytes(), b"=", value.as_bytes(), end].concat();
        match insert {
            Some(at) => lines.insert(at, line),
            None => {
                if lines.last().is_some_and(|l| !l.trim_ascii().is_empty()) {
                    lines.push(end.to_vec());
                }
                let section = section.unwrap_or_default();
                lines.push([b"[", section.as_bytes(), b"]", end].concat());
                lines.push(line);
            }
        }
    }
    Ok(lines.concat())
}
