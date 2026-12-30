//! Config files as forms. A parser says where each value is in the text; a change replaces those
//! bytes only, and the result is read again and compared before anyone sees it.

mod json;
mod known;
mod lines;
mod toml;
mod yaml;

use std::{collections::HashMap, ops::Range};

use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

/// Of a file that is read as a form.
pub const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_FIELDS: usize = 4_000;
const MAX_DEPTH: usize = 32;
const MAX_COMMENT: usize = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = ConfigFormat)]
pub enum Format {
    Yaml,
    Toml,
    Json,
    Ini,
    Properties,
    Palworld,
}

impl Format {
    /// What a file at this path holds, by its name.
    pub fn of(path: &str) -> Option<Self> {
        let name = path.rsplit('/').next()?.to_ascii_lowercase();
        if name == "palworldsettings.ini" || name == "defaultpalworldsettings.ini" {
            return Some(Self::Palworld);
        }
        Some(match name.rsplit_once('.')?.1 {
            "yml" | "yaml" => Self::Yaml,
            "toml" => Self::Toml,
            "json" => Self::Json,
            "ini" | "cfg" | "conf" => Self::Ini,
            "properties" => Self::Properties,
            _ => return None,
        })
    }

    /// Whether every value of the format is written as text.
    fn untyped(self) -> bool {
        matches!(self, Self::Ini | Self::Properties | Self::Palworld)
    }
}

/// One value of a file and where it is.
#[derive(Debug)]
struct Field {
    key: Vec<String>,
    /// What the file holds. Text in the formats that have no other type.
    value: Value,
    span: Range<usize>,
    /// Of a list, where each item is.
    items: Vec<Range<usize>>,
    /// Cannot be edited.
    fixed: bool,
}

impl Field {
    fn scalar(key: Vec<String>, value: Value, span: Range<usize>) -> Self {
        Self {
            key,
            value,
            span,
            items: Vec::new(),
            fixed: false,
        }
    }

    fn fixed(key: Vec<String>, text: &str, span: Range<usize>) -> Self {
        Self {
            fixed: true,
            ..Self::scalar(key, text[span.clone()].into(), span)
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The file cannot be shown as a form.
    Unreadable,
    /// A change names something that cannot be changed, or gives it a value it cannot have.
    Change(&'static str),
    /// Writing it would have changed more than was named.
    Unsafe,
}

fn parse(format: Format, text: &str) -> Result<Vec<Field>, Refused> {
    if text.len() > MAX_FILE_BYTES || text.contains('\0') {
        return Err(Refused::Unreadable);
    }
    let bom = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let rest = &text[bom..];
    let mut fields = match format {
        Format::Yaml => yaml::parse(rest),
        Format::Toml => toml::parse(rest),
        Format::Json => json::parse(rest),
        Format::Ini => Some(lines::ini(rest)),
        Format::Properties => Some(lines::properties(rest)),
        Format::Palworld => Some(lines::palworld(rest)),
    }
    .filter(|fields| fields.len() <= MAX_FIELDS)
    .ok_or(Refused::Unreadable)?;
    for field in &mut fields {
        for range in std::iter::once(&mut field.span).chain(&mut field.items) {
            *range = range.start + bom..range.end + bom;
        }
    }
    // A key that is twice says nothing about which one the game takes.
    let mut seen: HashMap<&[String], usize> = HashMap::new();
    for field in &fields {
        *seen.entry(&field.key).or_default() += 1;
    }
    let twice: Vec<bool> = fields.iter().map(|f| seen[&f.key[..]] > 1).collect();
    for (field, twice) in fields.iter_mut().zip(twice) {
        field.fixed |= twice;
    }
    Ok(fields)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = ConfigKind)]
pub enum Kind {
    Text,
    Number,
    Boolean,
    Choice,
    List,
    Fixed,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = ConfigEntry)]
pub struct Entry {
    /// From the top of the file, so that a part may hold a dot.
    pub key: Vec<String>,
    pub label: Option<&'static str>,
    /// The key without its last part, joined with dots.
    pub section: String,
    /// The comment above the value.
    pub comment: Option<String>,
    pub kind: Kind,
    /// A string, number, boolean or list of those; of a `fixed` value, its text in the file.
    #[schema(value_type = Object)]
    pub value: Value,
    pub options: Option<Vec<&'static str>>,
    pub help: Option<&'static str>,
    /// Set by the panel from the template at each start.
    pub managed: bool,
}

/// A number as a file writes one. None for what only looks like a number, such as `007`.
fn number(text: &str) -> Option<Value> {
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let shape = digits.starts_with(|c: char| c.is_ascii_digit())
        && !(digits.len() > 1 && digits.starts_with('0') && !digits[1..].starts_with('.'))
        && digits
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'-' | b'+'));
    if !shape {
        return None;
    }
    let text = text.strip_prefix('+').unwrap_or(text);
    if let Ok(whole) = text.parse::<i64>() {
        return Some(whole.into());
    }
    if let Ok(whole) = text.parse::<u64>() {
        return Some(whole.into());
    }
    let float: f64 = text.parse().ok()?;
    serde_json::Number::from_f64(float).map(Value::Number)
}

fn boolean(text: &str) -> Option<bool> {
    match text {
        "true" | "True" | "TRUE" => Some(true),
        "false" | "False" | "FALSE" => Some(false),
        _ => None,
    }
}

/// The comment lines right above the line that `at` is on.
fn comment_above(text: &str, at: usize) -> Option<String> {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let mut lines = Vec::new();
    let mut length = 0;
    for line in text[..start].lines().rev() {
        let line = line.trim_start_matches('\u{feff}').trim();
        let Some(comment) = ["#", ";", "!", "//"]
            .iter()
            .find_map(|mark| line.strip_prefix(mark))
        else {
            break;
        };
        length += comment.len();
        if length > MAX_COMMENT {
            break;
        }
        lines.push(comment.trim_start_matches(['#', '!']).trim());
    }
    lines.reverse();
    let comment = lines.join("\n").trim().to_owned();
    (!comment.is_empty()).then_some(comment)
}

/// A value as `server.properties` writes it.
pub fn property(value: &str) -> String {
    lines::property(None, value)
}

/// The settings of a `server.properties`, as Java takes them: the last of a key wins.
pub fn properties(text: &str) -> HashMap<String, String> {
    lines::properties(text)
        .into_iter()
        .filter(|field| !field.fixed)
        .filter_map(|mut field| Some((field.key.pop()?, field.value.as_str()?.to_owned())))
        .collect()
}

/// The form of a file.
pub fn form(format: Format, text: &str) -> Result<Vec<Entry>, Refused> {
    let fields = parse(format, text)?;
    Ok(fields
        .into_iter()
        .map(|field| {
            let name = field.key.last().map_or("", String::as_str);
            let known = known::of(format, name);
            let section = field.key[..field.key.len().saturating_sub(1)].join(".");
            let comment = comment_above(text, field.span.start);
            let mut value = field.value;
            let held = value.as_str().filter(|_| format.untyped() && !field.fixed);
            let mut kind = match &value {
                Value::Bool(_) => Kind::Boolean,
                Value::Number(_) => Kind::Number,
                Value::Array(_) => Kind::List,
                _ => Kind::Text,
            };
            // What the panel knows to be free text stays text, even where it looks like a number.
            let free = known.is_some_and(|k| k.text);
            if let Some(held) = held.filter(|_| !free) {
                if let Some(b) = boolean(held) {
                    (kind, value) = (Kind::Boolean, b.into());
                } else if let Some(n) = number(held) {
                    (kind, value) = (Kind::Number, n);
                }
            }
            let options = known
                .and_then(|k| k.options)
                .filter(|options| value.as_str().is_some_and(|v| options.contains(&v)));
            if options.is_some() {
                kind = Kind::Choice;
            }
            if field.fixed {
                kind = Kind::Fixed;
            }
            Entry {
                key: field.key,
                label: known.map(|k| k.label),
                section,
                comment,
                kind,
                value,
                options: options.map(<[&str]>::to_vec),
                help: known.map(|k| k.help),
                managed: false,
            }
        })
        .collect())
}

/// Whether two values are the same, `2` and `2.0` among them.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        _ => a == b,
    }
}

/// A value of a change as the field takes it.
fn wanted(format: Format, field: &Field, new: &Value) -> Result<Value, Refused> {
    let wrong = Refused::Change("a value of the wrong kind");
    let line_break = |v: &Value| v.as_str().is_some_and(|s| s.contains(['\n', '\r']));
    // Only these keep a line break within one line of the file.
    let breaks = matches!(
        format,
        Format::Yaml | Format::Toml | Format::Json | Format::Properties
    );
    if new.as_str().is_some_and(|s| s.len() > 16 * 1024)
        || new.as_array().is_some_and(|a| a.len() > 1_000)
        || (!breaks && line_break(new))
    {
        return Err(Refused::Change(
            "a value that is too long or has a line break",
        ));
    }
    if format.untyped() {
        let held = field.value.as_str().unwrap_or_default();
        // What the file says already, in another spelling, stays as it is.
        let unchanged = match new {
            Value::Number(_) => number(held).is_some_and(|n| same(&n, new)),
            Value::Bool(b) => boolean(held) == Some(*b),
            _ => false,
        };
        if unchanged {
            return Ok(held.into());
        }
        let text = match new {
            Value::String(text) => text.clone(),
            Value::Number(n) => n.to_string(),
            // The spelling the file has.
            Value::Bool(b) => match (held.chars().next(), *b) {
                (Some('T'), true) | (Some('F'), true) => "True".into(),
                (Some('T'), false) | (Some('F'), false) => "False".into(),
                _ => b.to_string(),
            },
            _ => return Err(wrong),
        };
        let text = match format {
            Format::Palworld => lines::places(held, &text).unwrap_or(text),
            _ => text,
        };
        return Ok(text.into());
    }
    let scalar = |v: &Value| matches!(v, Value::Bool(_) | Value::Number(_) | Value::String(_));
    let fits = match (&field.value, new) {
        (Value::Bool(_), Value::Bool(_))
        | (Value::Number(_), Value::Number(_))
        | (Value::String(_), Value::String(_)) => true,
        (Value::Array(old), Value::Array(new)) => new.iter().all(|item| {
            scalar(item)
                && (old.is_empty()
                    || old
                        .iter()
                        .any(|o| std::mem::discriminant(o) == std::mem::discriminant(item)))
        }),
        _ => false,
    };
    if fits { Ok(new.clone()) } else { Err(wrong) }
}

/// A value as the format writes it, in the place of `old`. `quote` asks for quotes whatever the
/// text looks like. None where the format cannot write it.
fn written(
    format: Format,
    old: Option<&str>,
    new: &Value,
    quote: bool,
    flow: bool,
) -> Option<String> {
    match format {
        Format::Yaml => yaml::written(old, new, quote, flow),
        Format::Toml => toml::written(old, new),
        Format::Json => Some(match (old, new) {
            (Some(old), Value::Number(n)) => fraction(old, n),
            _ => serde_json::to_string(new).ok()?,
        }),
        Format::Properties => Some(lines::property(old, new.as_str()?)),
        Format::Ini => Some(lines::ini_value(old, new.as_str()?, quote)),
        Format::Palworld => lines::palworld_value(old, new.as_str()?),
    }
}

/// A number that stays a fraction where the one it replaces is one.
fn fraction(old: &str, new: &serde_json::Number) -> String {
    let mut text = new.to_string();
    if old.contains(['.', 'e', 'E']) && !text.contains(['.', 'e', 'E']) {
        text.push_str(".0");
    }
    text
}

/// The splices that make a list hold `new`, item by item, so that what is between stays.
fn list_splices(
    format: Format,
    text: &str,
    field: &Field,
    new: &[Value],
    quote: bool,
) -> Result<Vec<(Range<usize>, String)>, Refused> {
    let old = field.value.as_array().ok_or(Refused::Unsafe)?;
    let items = &field.items;
    let flow = text[field.span.clone()].starts_with('[');
    let write = |like: Option<&str>, value: &Value| {
        written(format, like, value, quote, flow)
            .ok_or(Refused::Change("a value that cannot be written"))
    };
    let mut splices = Vec::new();
    for ((item, old), new) in items.iter().zip(old).zip(new) {
        if !same(old, new) {
            splices.push((item.clone(), write(Some(&text[item.clone()]), new)?));
        }
    }
    let commented = |range: Range<usize>| {
        let region = &text[range];
        // A `#` inside an item is not a comment.
        region.contains('#') || (format == Format::Json && region.contains("//"))
    };
    let Some(last) = items.last() else {
        if !flow {
            return Err(Refused::Unsafe);
        }
        let all = new
            .iter()
            .map(|v| write(None, v))
            .collect::<Result<Vec<_>, _>>()?;
        if !all.is_empty() {
            if commented(field.span.clone()) {
                return Err(Refused::Unsafe);
            }
            splices.push((field.span.clone(), format!("[{}]", all.join(", "))));
        }
        return Ok(splices);
    };
    let like = Some(&text[last.clone()]);
    if new.len() > items.len() {
        let added = new[items.len()..]
            .iter()
            .map(|v| write(like, v))
            .collect::<Result<Vec<_>, _>>()?;
        if flow {
            let between = match items.as_slice() {
                [.., a, b] if !commented(a.end..b.start) => &text[a.end..b.start],
                _ => ", ",
            };
            let added: String = added.iter().flat_map(|a| [between, a.as_str()]).collect();
            splices.push((last.end..last.end, added));
        } else {
            let start = text[..last.start].rfind('\n').map_or(0, |i| i + 1);
            let dash = &text[start..last.start];
            if dash.trim() != "-" {
                return Err(Refused::Unsafe);
            }
            // After the whole line, a comment at its end included.
            let newline = text[last.end..].find('\n').map(|i| last.end + i);
            let (at, eol) = match newline {
                Some(i) if text[..i].ends_with('\r') => (i - 1, "\r\n"),
                Some(i) => (i, "\n"),
                None => (
                    text.len(),
                    if text.contains("\r\n") { "\r\n" } else { "\n" },
                ),
            };
            let added: String = added.iter().flat_map(|a| [eol, dash, a.as_str()]).collect();
            splices.push((at..at, added));
        }
    } else if new.len() < items.len() {
        if flow {
            let (start, end) = if new.is_empty() {
                let after = &text[last.end..field.span.end];
                let comma = after.trim_start().starts_with(',');
                let extra = if comma {
                    after.find(',').map_or(0, |i| i + 1)
                } else {
                    0
                };
                (items[0].start, last.end + extra)
            } else {
                (items[new.len() - 1].end, last.end)
            };
            if commented(start..end) {
                return Err(Refused::Unsafe);
            }
            splices.push((start..end, String::new()));
        } else {
            let line = |at: usize| text[..at].rfind('\n').map_or(0, |i| i + 1);
            let next = |at: usize| text[at..].find('\n').map_or(text.len(), |i| at + i + 1);
            if new.is_empty() {
                // `key:` and then items becomes `key: []`.
                let colon = text[..items[0].start].rfind(':').ok_or(Refused::Unsafe)?;
                if commented(colon..last.end) {
                    return Err(Refused::Unsafe);
                }
                splices.push((colon + 1..last.end, " []".into()));
            } else {
                for item in &items[new.len()..] {
                    let (start, end) = (line(item.start), next(item.end));
                    if text[start..item.start].trim() != "-" {
                        return Err(Refused::Unsafe);
                    }
                    // The last line of a file has no break of its own.
                    let start = if text[..end].ends_with('\n') {
                        start
                    } else {
                        text[..start].trim_end_matches(['\r', '\n']).len()
                    };
                    splices.push((start..end, String::new()));
                }
            }
        }
    }
    Ok(splices)
}

fn attempt(
    format: Format,
    text: &str,
    fields: &[Field],
    changes: &[(usize, Value)],
    quote: bool,
) -> Result<String, Refused> {
    let mut splices = Vec::new();
    for (at, new) in changes {
        let field = &fields[*at];
        if same(&field.value, new) {
            continue;
        }
        if let Value::Array(new) = new {
            splices.extend(list_splices(format, text, field, new, quote)?);
        } else {
            let old = &text[field.span.clone()];
            let flow = in_flow(format, text, field.span.start);
            let new = written(format, Some(old), new, quote, flow)
                .ok_or(Refused::Change("a value that cannot be written"))?;
            splices.push((field.span.clone(), new));
        }
    }
    splices.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for (range, new) in splices {
        if range.start < done {
            return Err(Refused::Unsafe);
        }
        out.push_str(&text[done..range.start]);
        out.push_str(&new);
        done = range.end;
    }
    out.push_str(&text[done..]);

    let read = parse(format, &out).map_err(|_| Refused::Unsafe)?;
    let expected = |at: usize| {
        let change = changes.iter().find(|(i, _)| *i == at);
        change.map_or(&fields[at].value, |(_, new)| new)
    };
    let unchanged = read.len() == fields.len()
        && read
            .iter()
            .enumerate()
            .all(|(at, f)| f.key == fields[at].key && same(&f.value, expected(at)));
    if unchanged {
        Ok(out)
    } else {
        Err(Refused::Unsafe)
    }
}

/// Whether a YAML value at `at` stands between brackets, where commas end it.
fn in_flow(format: Format, text: &str, at: usize) -> bool {
    if format != Format::Yaml {
        return false;
    }
    let line = &text[text[..at].rfind('\n').map_or(0, |i| i + 1)..at];
    line.contains(['{', '['])
}

/// The text with the named values changed and every other byte as it was.
pub fn edit(
    format: Format,
    text: &str,
    changes: &[(Vec<String>, Value)],
) -> Result<String, Refused> {
    let fields = parse(format, text)?;
    let mut at: HashMap<&[String], Vec<usize>> = HashMap::new();
    for (i, field) in fields.iter().enumerate() {
        at.entry(&field.key).or_default().push(i);
    }
    let mut chosen: Vec<(usize, Value)> = Vec::new();
    for (key, new) in changes {
        let i = match at.get(&key[..]).map(Vec::as_slice) {
            Some(&[i]) => i,
            Some(_) => return Err(Refused::Change("a key that is twice in the file")),
            None => return Err(Refused::Change("a key that is not in the file")),
        };
        if fields[i].fixed {
            return Err(Refused::Change("a value that cannot be edited as a form"));
        }
        if chosen.iter().any(|(j, _)| *j == i) {
            return Err(Refused::Change("a key that is named twice"));
        }
        chosen.push((i, wanted(format, &fields[i], new)?));
    }
    match attempt(format, text, &fields, &chosen, false) {
        // Quotes where the text would otherwise mean something else.
        Err(Refused::Unsafe) => attempt(format, text, &fields, &chosen, true),
        other => other,
    }
}

#[cfg(test)]
mod tests;
