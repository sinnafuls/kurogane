//! JSON and YAML. The file is read into a tree that knows where everything stands, one value or
//! entry is spliced into the text, and the result is read again: what is not touched stays as it
//! was, comments and all.
//!
//! A whole number is written as a number unless the key holds a string now, and a key that
//! holds a number or a boolean keeps its kind when the new value is one. A value listed as
//! boolean is written as `true` or `false`. Everything else is a quoted string.

use std::{
    collections::BTreeMap,
    fmt::{self, Write as _},
};

use anyhow::{Context as _, bail};
use serde::de::{self, Deserialize, Deserializer};
use serde_saphyr::Spanned;

use super::{GoOn, MAX_DEPTH, Pairs, Step, newline, steps};

#[derive(Debug)]
struct Node {
    start: usize,
    end: usize,
    /// Written elsewhere and only referred to here, so it cannot be changed here.
    alias: bool,
    kind: Kind,
}

#[derive(Debug)]
enum Kind {
    Null,
    /// What it reads as, and whether that is a string.
    Scalar(String, bool),
    Map(Vec<Entry>, Style),
    Seq(Vec<Node>, Style),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Style {
    /// YAML by indentation.
    Block,
    /// In brackets, as all of JSON is.
    Flow,
}

#[derive(Debug)]
struct Entry {
    key: String,
    key_start: usize,
    key_end: usize,
    value: Node,
}

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Json,
    Yaml,
}

pub fn json(
    text: &str,
    set: &Pairs,
    booleans: &[String],
    go_on: GoOn<'_>,
) -> anyhow::Result<String> {
    edit(Format::Json, text, set, booleans, go_on)
}

pub fn yaml(
    text: &str,
    set: &Pairs,
    booleans: &[String],
    go_on: GoOn<'_>,
) -> anyhow::Result<String> {
    edit(Format::Yaml, text, set, booleans, go_on)
}

/// A value as it is to be written.
struct Value {
    written: String,
}

fn whole_number(text: &str) -> bool {
    text.parse::<i64>().is_ok_and(|n| n.to_string() == text)
        || text.parse::<u64>().is_ok_and(|n| n.to_string() == text)
}

/// A double-quoted string, which JSON and YAML read alike.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control()
                || matches!(
                    c,
                    '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
                ) =>
            {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn render_key(format: Format, key: &str) -> String {
    let plain = format == Format::Yaml
        && key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        && !["true", "false", "null", "yes", "no", "on", "off", "y", "n"]
            .contains(&key.to_ascii_lowercase().as_str());
    if plain { key.to_owned() } else { quoted(key) }
}

fn parse(format: Format, text: &str) -> anyhow::Result<Option<Node>> {
    match format {
        Format::Json if text.trim().is_empty() => Ok(None),
        Format::Json => Json { text, at: 0 }.document().map(Some),
        Format::Yaml => parse_yaml(text),
    }
}

fn boolean_word(text: &str) -> bool {
    matches!(text, "true" | "false")
}

/// A number as JSON writes one, without an exponent, which YAML may read as text.
fn number(text: &str) -> bool {
    text.trim() == text
        && !text.contains(['e', 'E'])
        && serde_json::from_str::<serde_json::Number>(text).is_ok()
}

/// Whether the file holds this value already.
fn holds(node: Option<&Node>, value: &str, string: bool) -> bool {
    let Some(Kind::Scalar(held, held_string)) = node.map(|n| &n.kind) else {
        return false;
    };
    // `2.0` is read as the number 2.
    let same_fraction = !string
        && (held.contains('.') || value.contains('.'))
        && matches!((held.parse::<f64>(), value.parse::<f64>()), (Ok(a), Ok(b)) if a == b);
    *held_string == string && (held == value || same_fraction)
}

/// The file is read once for all the keys that hold a value already, and once more for each
/// one that has to be added.
fn edit(
    format: Format,
    text: &str,
    set: &Pairs,
    booleans: &[String],
    go_on: GoOn<'_>,
) -> anyhow::Result<String> {
    let mut text = text.to_owned();
    let root = parse(format, &text)?;
    let mut wanted = Vec::new();
    // By the place of the value they replace.
    let mut in_place = BTreeMap::new();
    let mut added = Vec::new();
    for (key, value) in set {
        let path = steps(key)?;
        let held = root.as_ref().and_then(|root| find(root, &path));
        let boolean = booleans.contains(key);
        if boolean && !boolean_word(value) {
            bail!("{key} is to be true or false");
        }
        let (holds_string, keeps_kind) = match held.map(|n| &n.kind) {
            Some(Kind::Scalar(_, true)) => (true, false),
            Some(Kind::Scalar(old, false)) if boolean_word(old) => (false, boolean_word(value)),
            Some(Kind::Scalar(..)) => (false, number(value)),
            _ => (false, false),
        };
        let string = !boolean && !keeps_kind && (holds_string || !whole_number(value));
        // Left as it is written, quoted or not.
        if holds(held, value, string) {
            continue;
        }
        let new = Value {
            written: if string { quoted(value) } else { value.clone() },
        };
        wanted.push((key, path.clone(), value, string));
        match held {
            Some(node) if matches!(node.kind, Kind::Scalar(..)) && node.end > node.start => {
                in_place.insert(node.start, (key, path, new));
            }
            _ => added.push((key, path, new)),
        }
    }
    // From the back, so that the places before stay where they are.
    for (key, path, value) in in_place.into_values().rev() {
        go_on()?;
        set_one(format, &mut text, root.as_ref(), &path, &value)
            .with_context(|| format!("{key} cannot be set"))?;
    }
    for (key, path, value) in added {
        go_on()?;
        let root = parse(format, &text)?;
        set_one(format, &mut text, root.as_ref(), &path, &value)
            .with_context(|| format!("{key} cannot be set"))?;
    }
    // What was written is read back: nothing is stored that says something else.
    let root = parse(format, &text).context("the result would not be readable")?;
    for (key, path, value, string) in wanted {
        let held = root.as_ref().and_then(|root| find(root, &path));
        if !holds(held, value, string) {
            bail!("{key} cannot be set: the file would not read back as set");
        }
    }
    Ok(text)
}

fn index_of(step: &Step) -> Option<usize> {
    match step {
        Step::Index(index) => Some(*index),
        Step::Key(key) => key.parse().ok(),
    }
}

fn child<'a>(node: &'a Node, step: &Step) -> Option<&'a Node> {
    match (&node.kind, step) {
        // The last of two entries of one name is the one that counts.
        (Kind::Map(entries, _), Step::Key(key)) => entries
            .iter()
            .rev()
            .find(|e| e.key == *key)
            .map(|e| &e.value),
        (Kind::Seq(items, _), step) => items.get(index_of(step)?),
        _ => None,
    }
}

fn find<'a>(root: &'a Node, path: &[Step]) -> Option<&'a Node> {
    path.iter().try_fold(root, child)
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |n| n + 1)
}

/// Where the line holding `at` ends, before its newline.
fn line_end(text: &str, at: usize) -> usize {
    let end = text[at..].find('\n').map_or(text.len(), |n| at + n);
    if text[..end].ends_with('\r') {
        end - 1
    } else {
        end
    }
}

fn column(text: &str, at: usize) -> usize {
    text[line_start(text, at)..at].chars().count()
}

/// The next place that is neither space nor comment.
fn skip(text: &str, mut at: usize, yaml: bool) -> usize {
    loop {
        let rest = &text[at..];
        let trimmed = rest.trim_start();
        at += rest.len() - trimmed.len();
        if (yaml && trimmed.starts_with('#')) || (!yaml && trimmed.starts_with("//")) {
            at = line_end(text, at);
        } else if !yaml && trimmed.starts_with("/*") {
            at += trimmed.find("*/").map_or(trimmed.len(), |n| n + 2);
        } else {
            return at;
        }
    }
}

/// Just after the `:` that follows a key.
fn after_colon(format: Format, text: &str, key_end: usize) -> anyhow::Result<usize> {
    let at = skip(text, key_end, format == Format::Yaml);
    if !text[at..].starts_with(':') {
        bail!("its key is written in a way that cannot be edited");
    }
    Ok(at + 1)
}

/// What is to be written below a new key: the rest of the path and the value.
fn nested(
    format: Format,
    path: &[Step],
    value: &Value,
    style: Style,
    indent: usize,
    end: &str,
) -> anyhow::Result<String> {
    let Some((step, rest)) = path.split_first() else {
        return Ok(value.written.clone());
    };
    let pad = " ".repeat(indent);
    let inner = nested(format, rest, value, style, indent + 2, end)?;
    let section = !rest.is_empty();
    Ok(match (step, style) {
        (Step::Index(index), _) if *index != 0 => bail!("its list has no item {index}"),
        (Step::Key(key), Style::Flow) if format == Format::Json => {
            let key = render_key(format, key);
            format!("{{{end}{pad}  {key}: {inner}{end}{pad}}}")
        }
        (Step::Key(key), Style::Flow) => format!("{{{}: {inner}}}", render_key(format, key)),
        (Step::Index(_), Style::Flow) => format!("[{inner}]"),
        // In a block the caller has put the first line at `indent`.
        (Step::Key(key), Style::Block) if section => {
            let key = render_key(format, key);
            format!("{key}:{end}{pad}  {inner}")
        }
        (Step::Key(key), Style::Block) => format!("{}: {inner}", render_key(format, key)),
        (Step::Index(_), Style::Block) => format!("- {inner}"),
    })
}

/// Replaces the scalar `node`, which follows `colon` when it is the value of a key.
fn replace(
    format: Format,
    text: &mut String,
    node: &Node,
    colon: Option<usize>,
    value: &str,
) -> anyhow::Result<()> {
    let (mut start, mut end) = (node.start, node.end);
    if let Some(colon) = colon
        && format == Format::Yaml
    {
        if start == end {
            // `key:` with nothing after it.
            text.insert_str(colon, &format!(" {value}"));
            return Ok(());
        }
        // The header of a block string lies before what the parser names.
        let mut at = skip(text, colon, true);
        while text[at..].starts_with(['&', '!']) {
            // To the end when nothing follows, so that each round gets further.
            let token = text[at..]
                .find(char::is_whitespace)
                .unwrap_or(text.len() - at);
            at = skip(text, at + token, true);
        }
        if at < start && text[at..].starts_with(['|', '>']) {
            start = at;
            end = node.start + text[node.start..node.end].trim_end().len();
        }
    }
    if start == end {
        bail!("its value is empty in a way that cannot be edited");
    }
    text.replace_range(start..end, value);
    Ok(())
}

/// Adds an entry or item to a list in brackets.
fn add_flow(
    format: Format,
    text: &mut String,
    node: &Node,
    last: Option<(usize, usize)>,
    entry: impl Fn(&str, usize) -> anyhow::Result<String>,
) -> anyhow::Result<()> {
    let end = newline(text.as_bytes());
    let yaml = format == Format::Yaml;
    let close = node.end - 1;
    let multiline = text[node.start..node.end].contains('\n');
    let Some((last_start, last_end)) = last else {
        // JSON objects are written one entry a line, also where they were empty.
        if format == Format::Json && text[node.start..].starts_with('{') {
            let outer = text[line_start(text, node.start)..]
                .chars()
                .take_while(|c| matches!(c, ' ' | '\t'))
                .collect::<String>();
            let new = entry(end, outer.len() + 2)?;
            text.insert_str(node.start + 1, &format!("{end}{outer}  {new}"));
            if !multiline {
                let close = text[node.start..]
                    .find(&new)
                    .map(|at| node.start + at + new.len())
                    .context("its object cannot be edited")?;
                text.insert_str(close, &format!("{end}{outer}"));
            }
        } else {
            let new = entry(end, 0)?;
            text.insert_str(node.start + 1, &new);
        }
        return Ok(());
    };
    let after = skip(text, last_end, yaml);
    let comma = text[after..].starts_with(',');
    let own_line = text[line_start(text, last_start)..last_start]
        .trim()
        .is_empty();
    if multiline && own_line {
        let pad = text[line_start(text, last_start)..last_start].to_owned();
        let new = entry(end, pad.len())?;
        let at = if comma { after + 1 } else { last_end };
        // Past a comment on the same line, but not past the bracket.
        let below = line_end(text, at).min(close);
        text.insert_str(below, &format!("{end}{pad}{new}"));
        if !comma {
            text.insert(last_end, ',');
        }
    } else {
        let new = entry(end, column(text, last_start))?;
        if comma {
            text.insert_str(after + 1, &format!(" {new}"));
        } else {
            text.insert_str(last_end, &format!(", {new}"));
        }
    }
    Ok(())
}

/// Adds an entry or item below the last one of a YAML block, `indent` columns in.
fn add_block(text: &mut String, node: &Node, entry: &str, indent: usize) {
    let end = newline(text.as_bytes());
    // A block string ends after its newline.
    let last = node.start + text[node.start..node.end].trim_end().len();
    let at = line_end(text, last);
    text.insert_str(at, &format!("{end}{}{entry}", " ".repeat(indent)));
}

fn set_one(
    format: Format,
    text: &mut String,
    root: Option<&Node>,
    path: &[Step],
    value: &Value,
) -> anyhow::Result<()> {
    let end = newline(text.as_bytes());
    let Some(root) = root.filter(|r| !matches!(r.kind, Kind::Null)) else {
        // A file with nothing in it, or comments only.
        if format == Format::Json {
            *text = nested(format, path, value, Style::Flow, 0, end)? + end;
        } else {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push_str(end);
            }
            text.push_str(&nested(format, path, value, Style::Block, 0, end)?);
            text.push_str(end);
        }
        return Ok(());
    };
    let mut node = root;
    for (done, step) in path.iter().enumerate() {
        let rest = &path[done + 1..];
        if node.alias {
            bail!("it goes through a YAML alias");
        }
        let mut colon = None;
        let next = match (&node.kind, step) {
            (Kind::Map(entries, style), Step::Key(key)) => {
                match entries.iter().rev().find(|e| e.key == *key) {
                    Some(entry) => {
                        colon = Some(after_colon(format, text, entry.key_end));
                        &entry.value
                    }
                    None if *style == Style::Flow => {
                        let last = entries.last().map(|e| (e.key_start, e.value.end));
                        return add_flow(format, text, node, last, |end, indent| {
                            let below = nested(format, rest, value, *style, indent, end)?;
                            Ok(format!("{}: {below}", render_key(format, key)))
                        });
                    }
                    None => {
                        let indent = entries
                            .first()
                            .map(|e| column(text, e.key_start))
                            .context("its section cannot be edited")?;
                        let entry =
                            nested(format, &path[done..], value, Style::Block, indent, end)?;
                        add_block(text, node, &entry, indent);
                        return Ok(());
                    }
                }
            }
            (Kind::Seq(items, style), step) => {
                let index = index_of(step).context("it is a list, and the key names no item")?;
                match items.get(index) {
                    Some(item) => item,
                    None if index != items.len() => bail!("its list has no item {index}"),
                    None if *style == Style::Flow => {
                        let last = items.last().map(|i| (i.start, i.end));
                        return add_flow(format, text, node, last, |end, indent| {
                            nested(format, rest, value, *style, indent, end)
                        });
                    }
                    None => {
                        let first = items.first().context("its list cannot be edited")?;
                        let dash = text[..first.start]
                            .rfind('-')
                            .context("its list cannot be edited")?;
                        let indent = column(text, dash);
                        let below = nested(format, rest, value, Style::Block, indent + 2, end)?;
                        add_block(text, node, &format!("- {below}"), indent);
                        return Ok(());
                    }
                }
            }
            _ => bail!("the file holds a single value where a section is needed"),
        };
        if rest.is_empty() {
            if matches!(next.kind, Kind::Map(..) | Kind::Seq(..)) {
                bail!("it holds a section, not a value");
            }
            if next.alias && next.end == next.start {
                bail!("it goes through a YAML alias");
            }
            let colon = colon.transpose()?;
            return replace(format, text, next, colon, &value.written);
        }
        if matches!(next.kind, Kind::Null) && !next.alias {
            // An empty key grows a section.
            let (Some(colon), Format::Yaml) = (colon.transpose()?, format) else {
                let below = nested(
                    format,
                    rest,
                    value,
                    Style::Flow,
                    column(text, next.start),
                    end,
                )?;
                return replace(format, text, next, None, &below);
            };
            let key_line = line_start(text, colon);
            let indent = text[key_line..colon]
                .chars()
                .take_while(|c| matches!(c, ' ' | '-'))
                .count()
                + 2;
            if next.end > next.start {
                text.replace_range(next.start..next.end, "");
            }
            let below = nested(format, rest, value, Style::Block, indent, end)?;
            let at = line_end(text, colon);
            text.insert_str(at, &format!("{end}{}{below}", " ".repeat(indent)));
            return Ok(());
        }
        node = next;
    }
    bail!("the key is empty")
}

/// Strict JSON, but for comments and trailing commas, which many games write.
struct Json<'a> {
    text: &'a str,
    at: usize,
}

impl Json<'_> {
    fn document(mut self) -> anyhow::Result<Node> {
        let root = self.value(0)?;
        if skip(self.text, self.at, false) != self.text.len() {
            bail!("it has more after its end");
        }
        Ok(root)
    }

    fn peek(&mut self) -> Option<u8> {
        self.at = skip(self.text, self.at, false);
        self.text.as_bytes().get(self.at).copied()
    }

    fn expect(&mut self, wanted: u8) -> anyhow::Result<()> {
        if self.peek() != Some(wanted) {
            bail!("a {:?} is missing at byte {}", char::from(wanted), self.at);
        }
        self.at += 1;
        Ok(())
    }

    fn string(&mut self) -> anyhow::Result<String> {
        let start = self.at;
        self.expect(b'"')?;
        let bytes = self.text.as_bytes();
        loop {
            match bytes.get(self.at) {
                Some(b'"') => break,
                Some(b'\\') => self.at += 2,
                Some(_) => self.at += 1,
                None => bail!("a string does not end"),
            }
        }
        self.at += 1;
        serde_json::from_str(&self.text[start..self.at]).context("a string is not valid")
    }

    /// After an entry: whether the list goes on.
    fn more(&mut self, close: u8) -> anyhow::Result<bool> {
        if self.peek() == Some(b',') {
            self.at += 1;
        } else if self.peek() != Some(close) {
            bail!("a comma is missing at byte {}", self.at);
        }
        Ok(self.peek() != Some(close))
    }

    fn value(&mut self, depth: usize) -> anyhow::Result<Node> {
        if depth > MAX_DEPTH {
            bail!("it is nested too deeply");
        }
        let first = self.peek().context("it ends early")?;
        let start = self.at;
        let kind = match first {
            b'{' => {
                self.at += 1;
                let mut entries = Vec::new();
                let mut more = self.peek() != Some(b'}');
                while more {
                    self.peek();
                    let key_start = self.at;
                    let key = self.string()?;
                    let key_end = self.at;
                    self.expect(b':')?;
                    let value = self.value(depth + 1)?;
                    entries.push(Entry {
                        key,
                        key_start,
                        key_end,
                        value,
                    });
                    more = self.more(b'}')?;
                }
                self.expect(b'}')?;
                Kind::Map(entries, Style::Flow)
            }
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                let mut more = self.peek() != Some(b']');
                while more {
                    items.push(self.value(depth + 1)?);
                    more = self.more(b']')?;
                }
                self.expect(b']')?;
                Kind::Seq(items, Style::Flow)
            }
            b'"' => Kind::Scalar(self.string()?, true),
            _ => {
                let length = self.text[start..]
                    .find(|c: char| !(c.is_ascii_alphanumeric() || "+-.".contains(c)))
                    .unwrap_or(self.text.len() - start);
                self.at += length;
                let word = &self.text[start..self.at];
                match serde_json::from_str::<serde_json::Value>(word) {
                    Ok(serde_json::Value::Null) => Kind::Null,
                    // As written, so that large numbers are compared exactly.
                    Ok(_) => Kind::Scalar(word.to_owned(), false),
                    Err(_) => bail!("there is no value at byte {start}"),
                }
            }
        };
        Ok(Node {
            start,
            end: self.at,
            alias: false,
            kind,
        })
    }
}

/// What the YAML reader hands over, with the place of everything.
enum Raw {
    Null,
    Scalar(String, bool),
    Seq(Vec<Spanned<Raw>>),
    Map(Vec<(Spanned<Raw>, Spanned<Raw>)>),
}

impl<'de> Deserialize<'de> for Raw {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Raw;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a YAML value")
            }

            fn visit_unit<E>(self) -> Result<Raw, E> {
                Ok(Raw::Null)
            }

            fn visit_none<E>(self) -> Result<Raw, E> {
                Ok(Raw::Null)
            }

            fn visit_some<D: Deserializer<'de>>(self, from: D) -> Result<Raw, D::Error> {
                Raw::deserialize(from)
            }

            fn visit_bool<E>(self, value: bool) -> Result<Raw, E> {
                Ok(Raw::Scalar(value.to_string(), false))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Raw, E> {
                Ok(Raw::Scalar(value.to_string(), false))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Raw, E> {
                Ok(Raw::Scalar(value.to_string(), false))
            }

            fn visit_i128<E>(self, value: i128) -> Result<Raw, E> {
                Ok(Raw::Scalar(value.to_string(), false))
            }

            fn visit_u128<E>(self, value: u128) -> Result<Raw, E> {
                Ok(Raw::Scalar(value.to_string(), false))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Raw, E> {
                Ok(Raw::Scalar(value.to_string(), false))
            }

            fn visit_str<E>(self, value: &str) -> Result<Raw, E> {
                Ok(Raw::Scalar(value.to_owned(), true))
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

fn parse_yaml(text: &str) -> anyhow::Result<Option<Node>> {
    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_depth: MAX_DEPTH,
            max_events: 200_000,
            max_nodes: 100_000,
            max_aliases: 100,
            max_anchors: 100,
        },
        alias_limits: serde_saphyr::alias_limits! {
            max_total_replayed_events: 10_000,
        },
        with_snippet: false,
    };
    // Errors name a place, never the file's content.
    let root: Spanned<Raw> = serde_saphyr::from_str_with_options(text, options)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(Some(node(text, root)?))
}

fn node(text: &str, raw: Spanned<Raw>) -> anyhow::Result<Node> {
    let span = raw.referenced.span();
    let (Some(start), Some(length)) = (span.byte_offset(), span.byte_len()) else {
        bail!("its places cannot be told");
    };
    let start = usize::try_from(start)?;
    let mut end = start + usize::try_from(length)?;
    if text.get(start..end).is_none() {
        bail!("its places cannot be told");
    }
    let alias = raw.referenced != raw.defined;
    let flow = !alias && text[start..].starts_with(['{', '[']);
    let style = if flow { Style::Flow } else { Style::Block };
    // Where the last thing inside ends.
    let mut inside = start + usize::from(flow);
    let kind = match raw.value {
        Raw::Null => Kind::Null,
        Raw::Scalar(value, string) => Kind::Scalar(value, string),
        Raw::Seq(items) => {
            let items = items
                .into_iter()
                .map(|item| node(text, item))
                .collect::<anyhow::Result<Vec<_>>>()?;
            inside = items.iter().map(|i| i.end).fold(inside, usize::max);
            Kind::Seq(items, style)
        }
        Raw::Map(entries) => {
            let entries = entries
                .into_iter()
                .map(|(key, value)| {
                    let key = node(text, key)?;
                    let name = match key.kind {
                        Kind::Scalar(name, _) => name,
                        Kind::Null => "null".to_owned(),
                        _ => bail!("it has a key that is not text"),
                    };
                    Ok(Entry {
                        key: name,
                        key_start: key.start,
                        key_end: key.end,
                        value: node(text, value)?,
                    })
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            inside = entries.iter().map(|e| e.value.end).fold(inside, usize::max);
            Kind::Map(entries, style)
        }
    };
    if flow {
        let mut at = skip(text, inside, true);
        if text[at..].starts_with(',') {
            at = skip(text, at + 1, true);
        }
        if !text[at..].starts_with(['}', ']']) {
            bail!("a bracket cannot be found");
        }
        end = at + 1;
    } else if matches!(kind, Kind::Map(..) | Kind::Seq(..)) && !alias {
        end = inside;
    }
    Ok(Node {
        start,
        end,
        alias,
        kind,
    })
}
