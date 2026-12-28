//! XML. Only the text of elements is changed, in place. No entity or DTD is ever expanded.

use std::{fmt::Write as _, ops::Range};

use anyhow::{Context as _, bail};
use quick_xml::{Reader, events::Event};

use super::{MAX_DEPTH, Pairs, Step, newline, steps};

const MAX_ELEMENTS: usize = 100_000;

struct Element {
    name: String,
    parent: Option<usize>,
    /// The whole of an empty element such as `<a/>`, or the start tag.
    open: Range<usize>,
    /// Where `</a>` begins. None for an empty element.
    close: Option<usize>,
    /// From the first to the last piece of text in it.
    text: Option<Range<usize>>,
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
                    text: None,
                    children: false,
                });
            }
            Event::End(_) => {
                let index = open.pop().context("it closes what it never opened")?;
                elements[index].close = Some(start);
            }
            Event::Text(_) | Event::CData(_) | Event::GeneralRef(_) => {
                if text[start..end].trim().is_empty() {
                    continue;
                }
                let Some(&inside) = open.last() else {
                    bail!("it has text outside its root");
                };
                let held = &mut elements[inside].text;
                *held = Some(held.as_ref().map_or(start, |h| h.start)..end);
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
                bail!("{value:?} has a character XML cannot hold")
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

pub fn edit(text: &str, set: &Pairs) -> anyhow::Result<String> {
    let mut text = text.to_owned();
    for (key, value) in set {
        set_one(&mut text, &steps(key)?, &escape(value)?)
            .with_context(|| format!("{key} cannot be set"))?;
    }
    parse(&text).context("the result would not be readable")?;
    Ok(text)
}

fn set_one(text: &mut String, path: &[Step], value: &str) -> anyhow::Result<()> {
    if text.trim().is_empty() {
        let end = newline(text.as_bytes());
        *text = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>{end}{}{end}",
            build(path, value)?
        );
        return Ok(());
    }
    let elements = parse(text)?;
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
            let inner = build(&path[at..], value)?;
            return append(text, &elements[parent], &inner);
        };
        found = Some(next);
        at += used;
    }
    let element = &elements[found.context("the key is empty")?];
    if element.children {
        bail!("it holds other elements, not a value");
    }
    match (&element.text, element.close) {
        (Some(held), _) => text.replace_range(held.clone(), value),
        (None, Some(close)) => {
            let inside = element.open.end..close;
            if text[inside.clone()].trim().is_empty() {
                text.replace_range(inside, value);
            } else {
                // Only comments: they stay.
                text.insert_str(close, value);
            }
        }
        (None, None) if value.is_empty() => {}
        (None, None) => append(text, element, value)?,
    }
    Ok(())
}
