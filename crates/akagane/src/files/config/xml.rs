//! XML. Only the text of elements is changed, in place. No entity or DTD is ever expanded.

use std::{collections::BTreeMap, fmt::Write as _, ops::Range};

use anyhow::{Context as _, bail};
use quick_xml::{Reader, events::Event};

use super::{GoOn, MAX_DEPTH, Pairs, Step, newline, steps};

const MAX_ELEMENTS: usize = 100_000;

struct Element {
    name: String,
    parent: Option<usize>,
    /// The whole of an empty element such as `<a/>`, or the start tag.
    open: Range<usize>,
    /// Where `</a>` begins. None for an empty element.
    close: Option<usize>,
    /// Its text, in the pieces that comments part.
    text: Vec<Range<usize>>,
    children: bool,
}

fn parse(text: &str) -> anyhow::Result<Vec<Element>> {
    let mut reader = Reader::from_str(text);
    let mut elements: Vec<Element> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut roots = 0;
    loop {
        let start = usize::try_from(reader.buffer_position())?;
        let event = reader.read_event().context("it is not well-formed XML")?;
        let end = usize::try_from(reader.buffer_position())?;
        match event {
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                let parent = open.last().copied();
                match parent {
                    Some(parent) => elements[parent].children = true,
                    None => roots += 1,
                }
                if roots > 1 || open.len() >= MAX_DEPTH || elements.len() >= MAX_ELEMENTS {
                    bail!("it has more than one root, or is too deep or too large");
                }
                let empty = matches!(event, Event::Empty(_));
                if !empty {
                    open.push(elements.len());
                }
                elements.push(Element {
                    name: tag.name().as_ref().to_owned(),
                    parent,
                    open: start..end,
                    close: None,
                    text: Vec::new(),
                    children: false,
                });
            }
            Event::End(_) => {
                let index = open.pop().context("it closes what it never opened")?;
                elements[index].close = Some(start);
            }
            Event::Text(_) | Event::CData(_) | Event::GeneralRef(_) => {
                let blank = text[start..end].trim().is_empty();
                let Some(&inside) = open.last() else {
                    if blank {
                        continue;
                    }
                    bail!("it has text outside its root");
                };
                let held = &mut elements[inside].text;
                match held.last_mut() {
                    // Nothing but space lies between: one piece.
                    Some(last) if text[last.end..start].trim().is_empty() => last.end = end,
                    _ if blank => {}
                    _ => held.push(start..end),
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !open.is_empty() {
        bail!("it ends early");
    }
    Ok(elements)
}

fn escape(value: &str) -> anyhow::Result<String> {
    let mut out = String::new();
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' | '\r' => {
                let _ = write!(out, "&#{};", u32::from(c));
            }
            '\t' => out.push(c),
            c if c < ' ' || matches!(c, '\u{fffe}' | '\u{ffff}') => {
                bail!("it has a character XML cannot hold")
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

fn element_name(step: &Step) -> anyhow::Result<&str> {
    let Step::Key(name) = step else {
        bail!("an element is named first");
    };
    let fits = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | ':');
    if !name.starts_with(|c: char| c.is_alphabetic() || c == '_') || !name.chars().all(fits) {
        bail!("{name:?} is not an element's name");
    }
    Ok(name)
}

/// `<a><b>value</b></a>` for the names a, b.
fn build(path: &[Step], value: &str) -> anyhow::Result<String> {
    let Some((first, rest)) = path.split_first() else {
        return Ok(value.to_owned());
    };
    let name = element_name(first)?;
    if matches!(rest.first(), Some(Step::Index(index)) if *index != 0) {
        bail!("there is no such element to count from");
    }
    let rest = if matches!(rest.first(), Some(Step::Index(_))) {
        &rest[1..]
    } else {
        rest
    };
    Ok(format!("<{name}>{}</{name}>", build(rest, value)?))
}

/// Puts `inner` last into an element.
fn append(text: &mut String, element: &Element, inner: &str) -> anyhow::Result<()> {
    let end = newline(text.as_bytes());
    let Some(close) = element.close else {
        let tag = text[element.open.clone()]
            .strip_suffix("/>")
            .context("its empty element cannot be edited")?
            .trim_end()
            .to_owned();
        let name = &element.name;
        let whole = format!("{tag}>{inner}</{name}>");
        text.replace_range(element.open.clone(), &whole);
        return Ok(());
    };
    let line = text[..close].rfind('\n').map_or(0, |n| n + 1);
    let pad = &text[line..close];
    if pad.trim().is_empty() && line > 0 {
        let added = format!("{pad}  {inner}{end}");
        text.insert_str(line, &added);
    } else {
        text.insert_str(close, inner);
    }
    Ok(())
}

/// Where a path leads.
enum Found {
    Element(usize),
    /// Nothing from this step of the path on, below this element.
    Missing(usize, usize),
}

fn locate(elements: &[Element], path: &[Step]) -> anyhow::Result<Found> {
    let mut found: Option<usize> = None;
    let mut at = 0;
    while at < path.len() {
        let name = element_name(&path[at])?;
        let (index, used) = match path.get(at + 1) {
            Some(Step::Index(index)) => (*index, 2),
            _ => (0, 1),
        };
        let mut same = elements
            .iter()
            .enumerate()
            .filter(|(_, e)| e.parent == found && e.name == name);
        let Some((next, _)) = same.nth(index) else {
            let parent = found.context("it has another root element")?;
            if index != 0 {
                bail!("there is no item {index}");
            }
            return Ok(Found::Missing(parent, at));
        };
        found = Some(next);
        at += used;
    }
    let element = found.context("the key is empty")?;
    if elements[element].children {
        bail!("it holds other elements, not a value");
    }
    Ok(Found::Element(element))
}

/// Changes an element that holds no others, and nothing outside it.
fn set_value(text: &mut String, element: &Element, value: &str) -> anyhow::Result<()> {
    if let Some((first, more)) = element.text.split_first() {
        for piece in more.iter().rev() {
            text.replace_range(piece.clone(), "");
        }
        text.replace_range(first.clone(), value);
        return Ok(());
    }
    match element.close {
        Some(close) => {
            let inside = element.open.end..close;
            if text[inside.clone()].trim().is_empty() {
                text.replace_range(inside, value);
            } else {
                // Only comments: they stay.
                text.insert_str(close, value);
            }
        }
        None if value.is_empty() => {}
        None => append(text, element, value)?,
    }
    Ok(())
}

/// The file is read once for all the elements that are there, and once more for each that
/// has to be added.
pub fn edit(text: &str, set: &Pairs, go_on: GoOn<'_>) -> anyhow::Result<String> {
    let mut text = text.to_owned();
    let elements = if text.trim().is_empty() {
        Vec::new()
    } else {
        parse(&text)?
    };
    // By the element they change.
    let mut in_place = BTreeMap::new();
    let mut added = Vec::new();
    for (key, value) in set {
        let cannot = || format!("{key} cannot be set");
        let path = steps(key).with_context(cannot)?;
        let value = escape(value).with_context(cannot)?;
        let found = if elements.is_empty() {
            None
        } else {
            Some(locate(&elements, &path).with_context(cannot)?)
        };
        match found {
            Some(Found::Element(element)) => {
                in_place.insert(element, (key, value));
            }
            _ => added.push((key, path, value)),
        }
    }
    // From the back, so that the places before stay where they are.
    for (element, (key, value)) in in_place.into_iter().rev() {
        go_on()?;
        set_value(&mut text, &elements[element], &value)
            .with_context(|| format!("{key} cannot be set"))?;
    }
    for (key, path, value) in added {
        go_on()?;
        add(&mut text, &path, &value).with_context(|| format!("{key} cannot be set"))?;
    }
    parse(&text).context("the result would not be readable")?;
    Ok(text)
}

/// Sets a key that was not there when the file was first read.
fn add(text: &mut String, path: &[Step], value: &str) -> anyhow::Result<()> {
    if text.trim().is_empty() {
        let end = newline(text.as_bytes());
        *text = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>{end}{}{end}",
            build(path, value)?
        );
        return Ok(());
    }
    let elements = parse(text)?;
    match locate(&elements, path)? {
        Found::Element(element) => set_value(text, &elements[element], value),
        Found::Missing(parent, at) => {
            let inner = build(&path[at..], value)?;
            append(text, &elements[parent], &inner)
        }
    }
}
