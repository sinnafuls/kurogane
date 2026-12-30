//! TOML, `[[tables]]` and inline tables included.

use serde_json::Value;
use toml_edit::{Document, Item, TableLike};

use super::{Field, MAX_DEPTH, MAX_FIELDS};

/// A value that is neither a table nor held apart.
fn scalar(value: &toml_edit::Value, text: &str) -> Option<Value> {
    let raw = &text[value.span()?];
    if raw.starts_with("\"\"\"") || raw.starts_with("'''") {
        return None;
    }
    match value {
        toml_edit::Value::String(s) => Some(s.value().as_str().into()),
        toml_edit::Value::Integer(i) => Some((*i.value()).into()),
        toml_edit::Value::Float(f) => serde_json::Number::from_f64(*f.value()).map(Value::Number),
        toml_edit::Value::Boolean(b) => Some((*b.value()).into()),
        _ => None,
    }
}

fn value(
    text: &str,
    value: &toml_edit::Value,
    key: &mut Vec<String>,
    fields: &mut Vec<Field>,
) -> Option<()> {
    let at = value.span()?;
    match value {
        toml_edit::Value::InlineTable(inner) if !inner.is_empty() => {
            table(text, inner, key, fields)?;
        }
        toml_edit::Value::Array(array) => {
            let values: Option<Vec<_>> = array.iter().map(|v| scalar(v, text)).collect();
            match values {
                Some(values) => fields.push(Field {
                    items: array
                        .iter()
                        .map(toml_edit::Value::span)
                        .collect::<Option<_>>()?,
                    ..Field::scalar(key.clone(), values.into(), at)
                }),
                None => fields.push(Field::fixed(key.clone(), text, at)),
            }
        }
        _ => fields.push(match scalar(value, text) {
            Some(value) => Field::scalar(key.clone(), value, at),
            None => Field::fixed(key.clone(), text, at),
        }),
    }
    Some(())
}

fn table(
    text: &str,
    table_like: &dyn TableLike,
    key: &mut Vec<String>,
    fields: &mut Vec<Field>,
) -> Option<()> {
    if fields.len() > MAX_FIELDS || key.len() > MAX_DEPTH {
        return None;
    }
    for (name, item) in table_like.iter() {
        key.push(name.to_owned());
        match item {
            Item::None => {}
            Item::Value(v) => value(text, v, key, fields)?,
            Item::Table(inner) => table(text, inner, key, fields)?,
            Item::ArrayOfTables(tables) => {
                for (i, inner) in tables.iter().enumerate() {
                    key.push(i.to_string());
                    table(text, inner, key, fields)?;
                    key.pop();
                }
            }
        }
        key.pop();
    }
    Some(())
}

pub(super) fn parse(text: &str) -> Option<Vec<Field>> {
    let document = Document::parse(text).ok()?;
    let mut fields = Vec::new();
    table(text, document.as_table(), &mut Vec::new(), &mut fields)?;
    Some(fields)
}

pub(super) fn written(old: Option<&str>, new: &Value) -> Option<String> {
    Some(match new {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => match old {
            Some(old) => super::fraction(old, n),
            None => n.to_string(),
        },
        Value::String(text) => match old {
            Some(old)
                if old.starts_with('\'')
                    && !text.contains('\'')
                    && !text.chars().any(char::is_control) =>
            {
                format!("'{text}'")
            }
            // A JSON string is a TOML basic string, but for one character.
            _ => serde_json::to_string(text)
                .ok()?
                .replace('\u{7f}', "\\u007f"),
        },
        _ => return None,
    })
}
