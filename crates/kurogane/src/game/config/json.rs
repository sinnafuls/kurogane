//! JSON, with the place of each value.

use serde_json::Value;

use super::{Field, MAX_DEPTH, MAX_FIELDS};

struct Reader<'a> {
    text: &'a str,
    at: usize,
    fields: Vec<Field>,
}

impl Reader<'_> {
    fn space(&mut self) {
        let rest = &self.text[self.at..];
        self.at += rest.len() - rest.trim_start_matches([' ', '\t', '\r', '\n']).len();
    }

    fn next_is(&mut self, byte: u8) -> bool {
        self.space();
        let found = self.text.as_bytes().get(self.at) == Some(&byte);
        self.at += usize::from(found);
        found
    }

    /// Where a string, number or word ends, and what it holds.
    fn scalar(&mut self) -> Option<(Value, std::ops::Range<usize>)> {
        self.space();
        let start = self.at;
        let mut values =
            serde_json::Deserializer::from_str(&self.text[start..]).into_iter::<Value>();
        let value = values.next()?.ok()?;
        if value.is_array() || value.is_object() {
            return None;
        }
        self.at = start + values.byte_offset();
        Some((value, start..self.at))
    }

    fn value(&mut self, key: &mut Vec<String>) -> Option<()> {
        if self.fields.len() > MAX_FIELDS || key.len() > MAX_DEPTH {
            return None;
        }
        self.space();
        let start = self.at;
        if self.next_is(b'{') {
            if self.next_is(b'}') {
                self.fields
                    .push(Field::fixed(key.clone(), self.text, start..self.at));
                return Some(());
            }
            loop {
                let (name, _) = self.scalar()?;
                if !self.next_is(b':') {
                    return None;
                }
                key.push(name.as_str()?.to_owned());
                self.value(key)?;
                key.pop();
                if !self.next_is(b',') {
                    return self.next_is(b'}').then_some(());
                }
            }
        }
        if self.next_is(b'[') {
            let mut values = Vec::new();
            let mut items = Vec::new();
            let before = self.fields.len();
            let mut plain = true;
            if !self.next_is(b']') {
                loop {
                    self.space();
                    if matches!(self.text.as_bytes().get(self.at), Some(b'{' | b'[')) {
                        plain = false;
                        key.push(items.len().to_string());
                        self.value(key)?;
                        key.pop();
                        items.push(0..0);
                    } else {
                        let (value, at) = self.scalar()?;
                        plain &= !value.is_null();
                        values.push(value);
                        items.push(at);
                    }
                    if !self.next_is(b',') {
                        if !self.next_is(b']') {
                            return None;
                        }
                        break;
                    }
                }
            }
            if plain {
                self.fields.push(Field {
                    items,
                    ..Field::scalar(key.clone(), values.into(), start..self.at)
                });
            } else {
                // A list of more than plain values is shown whole.
                self.fields.truncate(before);
                self.fields
                    .push(Field::fixed(key.clone(), self.text, start..self.at));
            }
            return Some(());
        }
        let (value, at) = self.scalar()?;
        self.fields.push(if value.is_null() {
            Field::fixed(key.clone(), self.text, at)
        } else {
            Field::scalar(key.clone(), value, at)
        });
        Some(())
    }
}

pub(super) fn parse(text: &str) -> Option<Vec<Field>> {
    let mut reader = Reader {
        text,
        at: 0,
        fields: Vec::new(),
    };
    reader.space();
    if reader.at == text.len() {
        return Some(Vec::new());
    }
    // The whole is an object; anything else has no names to show.
    if !text[reader.at..].starts_with('{') {
        return None;
    }
    reader.value(&mut Vec::new())?;
    reader.space();
    (reader.at == text.len()).then_some(reader.fields)
}
