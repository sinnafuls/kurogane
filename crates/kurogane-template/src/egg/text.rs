//! Cleaning what an egg says.

use serde_json::Value;

/// Characters that are not seen, or that change the order in which text is shown.
pub(super) fn is_direction(c: char) -> bool {
    matches!(
        c,
        '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'
    )
}

/// Text to show on one line.
pub(super) fn line(text: &str, max: usize) -> String {
    let spaced: String = text
        .chars()
        .filter(|c| !is_direction(*c))
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect();
    spaced
        .trim()
        .chars()
        .take(max)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// Text to show on several lines.
pub(super) fn block(text: &str, max: usize) -> String {
    let kept: String = text
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !(c.is_control() || is_direction(*c)))
        .collect();
    kept.trim()
        .chars()
        .take(max)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// A command or script with Unix line endings, without what cannot be run or seen. Of the control
/// characters only line breaks and tabs stay. The flag says whether anything but the line endings
/// of Windows was removed.
pub(super) fn clean_code(code: &str) -> (String, bool) {
    let code = code.replace("\r\n", "\n");
    let code = code.strip_prefix('\u{feff}').unwrap_or(&code);
    let kept: String = code
        .chars()
        .filter(|c| matches!(c, '\n' | '\t') || !(c.is_control() || is_direction(*c)))
        .collect();
    let removed = kept.len() != code.len();
    (kept, removed)
}

pub(super) fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

/// Flags come as `true`, `1` or `"1"`.
pub(super) fn truthy(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(value) => Some(*value),
        Value::Number(number) => Some(number.as_f64() != Some(0.0)),
        Value::String(text) => Some(matches!(text.as_str(), "1" | "true")),
        _ => None,
    }
}
