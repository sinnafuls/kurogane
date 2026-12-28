//! Sets keys in a game's config file, changing only the lines or spans that hold them. The game
//! server wrote these files, so they are read with bounds, and every value is written so that it
//! stays one value.

mod lines;
mod tree;
mod xml;

use std::collections::BTreeMap;

use anyhow::{Context as _, bail};
use kurogane_proto::v1::ConfigParser;

/// Deepest nesting of a file or a key.
const MAX_DEPTH: usize = 64;

pub type Pairs = BTreeMap<String, String>;

#[derive(Clone, Copy)]
enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

/// Unreal and Windows programs write UTF-16, which would be torn apart if edited as bytes.
fn decode(before: &[u8]) -> anyhow::Result<(Encoding, Vec<u8>)> {
    let (encoding, from): (_, fn([u8; 2]) -> u16) = match before {
        [0xef, 0xbb, 0xbf, rest @ ..] => return Ok((Encoding::Utf8Bom, rest.to_vec())),
        [0xff, 0xfe, ..] => (Encoding::Utf16Le, u16::from_le_bytes),
        [0xfe, 0xff, ..] => (Encoding::Utf16Be, u16::from_be_bytes),
        _ => return Ok((Encoding::Utf8, before.to_vec())),
    };
    let (units, odd) = before[2..].as_chunks::<2>();
    if !odd.is_empty() {
        bail!("it is not whole UTF-16");
    }
    let text = char::decode_utf16(units.iter().map(|u| from(*u)))
        .collect::<Result<String, _>>()
        .context("it is not valid UTF-16")?;
    Ok((encoding, text.into_bytes()))
}

fn encode(encoding: Encoding, after: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    let (mark, to): (_, fn(u16) -> [u8; 2]) = match encoding {
        Encoding::Utf8 => return Ok(after),
        Encoding::Utf8Bom => return Ok([&[0xef, 0xbb, 0xbf], after.as_slice()].concat()),
        Encoding::Utf16Le => ([0xff, 0xfe], u16::to_le_bytes),
        Encoding::Utf16Be => ([0xfe, 0xff], u16::to_be_bytes),
    };
    let text = String::from_utf8(after).context("it is not valid UTF-16")?;
    Ok(mark
        .into_iter()
        .chain(text.encode_utf16().flat_map(to))
        .collect())
}

/// Asked between keys that need the file read again: an error ends the edit.
pub type GoOn<'a> = &'a dyn Fn() -> anyhow::Result<()>;

/// The file with `set` in it. `before` is None when there is no file; the answer is None when
/// none is to be made.
pub fn edit(
    parser: ConfigParser,
    before: Option<&[u8]>,
    set: &Pairs,
    booleans: &[String],
    go_on: GoOn<'_>,
) -> anyhow::Result<Option<Vec<u8>>> {
    if before.is_none() && parser == ConfigParser::File {
        return Ok(None);
    }
    let (encoding, content) = decode(before.unwrap_or_default())?;
    let text = || std::str::from_utf8(&content).context("it is not UTF-8 text");
    let after = match parser {
        ConfigParser::Properties => super::merge_properties(&content, set),
        ConfigParser::Ini => lines::ini(&content, set)?,
        ConfigParser::File => lines::file(&content, set)?,
        ConfigParser::Json => tree::json(text()?, set, booleans, go_on)?.into_bytes(),
        ConfigParser::Yaml => tree::yaml(text()?, set, booleans, go_on)?.into_bytes(),
        ConfigParser::Xml => xml::edit(text()?, set, go_on)?.into_bytes(),
        ConfigParser::Unspecified => bail!("its parser is not known"),
    };
    encode(encoding, after).map(Some)
}

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Key(String),
    Index(usize),
}

/// Reads a key such as `listeners[0].port`.
fn steps(key: &str) -> anyhow::Result<Vec<Step>> {
    let bad = || format!("{key:?} is not a key");
    let mut steps = Vec::new();
    for part in key.split('.') {
        let (name, mut indexes) = part.split_at(part.find('[').unwrap_or(part.len()));
        if name.is_empty() && (indexes.is_empty() || !steps.is_empty()) {
            bail!(bad());
        }
        if !name.is_empty() {
            steps.push(Step::Key(name.to_owned()));
        }
        while !indexes.is_empty() {
            let (index, rest) = indexes
                .strip_prefix('[')
                .and_then(|r| r.split_once(']'))
                .with_context(bad)?;
            steps.push(Step::Index(index.parse().ok().with_context(bad)?));
            indexes = rest;
        }
    }
    if steps.len() > MAX_DEPTH {
        bail!(bad());
    }
    Ok(steps)
}

/// The newline the file uses.
fn newline(content: &[u8]) -> &'static str {
    let first = content.iter().position(|b| *b == b'\n');
    if first.is_some_and(|at| at > 0 && content[at - 1] == b'\r') {
        "\r\n"
    } else {
        "\n"
    }
}

#[cfg(test)]
mod tests;
