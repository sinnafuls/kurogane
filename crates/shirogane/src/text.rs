//! What is written to a terminal. Names, console lines, the panel's errors and an egg's texts
//! are all untrusted: none of them may move the cursor, set a title or hide other text.

use std::{io::Write, iter::Peekable, str::Chars};

/// One line of plain text: no control characters and no escape sequences.
pub fn clean(text: &str) -> String {
    strip(text, false)
}

/// A console line, which keeps its colours when `colour` is true.
pub fn console(text: &str, colour: bool) -> String {
    strip(text, colour)
}

/// Characters that change how other text is shown.
fn hostile(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

fn strip(text: &str, colour: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut coloured = false;
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.peek() {
                Some('[') => {
                    chars.next();
                    coloured |= control_sequence(&mut chars, colour, &mut out);
                }
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    chars.next();
                    skip_string(&mut chars);
                }
                _ => {
                    while chars.next_if(|c| matches!(c, ' '..='/')).is_some() {}
                    chars.next_if(|c| matches!(c, '0'..='~'));
                }
            },
            // The same, as single characters.
            '\u{9b}' => coloured |= control_sequence(&mut chars, colour, &mut out),
            '\u{90}' | '\u{98}' | '\u{9d}'..='\u{9f}' => skip_string(&mut chars),
            '\t' => out.push_str("    "),
            '\n' => out.push(' '),
            c if hostile(c) => {}
            c => out.push(c),
        }
    }
    // So that a colour does not run on into what follows.
    if coloured {
        out.push_str("\u{1b}[0m");
    }
    out
}

/// Reads the rest of a CSI sequence. Writes it, and returns true, if it sets a colour.
fn control_sequence(chars: &mut Peekable<Chars<'_>>, colour: bool, out: &mut String) -> bool {
    let mut parameters = String::new();
    while let Some(c) = chars.next_if(|c| matches!(c, '0'..='?')) {
        parameters.push(c);
    }
    let mut plain = true;
    while chars.next_if(|c| matches!(c, ' '..='/')).is_some() {
        plain = false;
    }
    let last = chars.next_if(|c| matches!(c, '@'..='~'));
    let sets_colour = colour
        && plain
        && last == Some('m')
        && parameters
            .chars()
            .all(|c| c.is_ascii_digit() || c == ';' || c == ':');
    if sets_colour {
        out.push_str("\u{1b}[");
        out.push_str(&parameters);
        out.push('m');
    }
    sets_colour
}

/// Skips the text of a title, link or device command, up to what ends it.
fn skip_string(chars: &mut Peekable<Chars<'_>>) {
    while let Some(c) = chars.next() {
        match c {
            '\u{7}' | '\u{9c}' => return,
            '\u{1b}' => {
                chars.next_if_eq(&'\\');
                return;
            }
            _ => {}
        }
    }
}

/// JSON as one line. What JSON leaves as it is but a terminal would act on is escaped.
pub fn json_line(value: &impl serde::Serialize) -> serde_json::Result<String> {
    let json = serde_json::to_string(value)?;
    let mut out = String::with_capacity(json.len());
    // Outside strings, JSON as written here has no such characters.
    for c in json.chars() {
        if hostile(c) {
            out.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    Ok(out)
}

/// Writes a line to standard output. Unlike `println!`, a closed pipe is not a panic.
pub fn line(text: &str) -> std::io::Result<()> {
    writeln!(std::io::stdout().lock(), "{text}")
}

pub fn print_json(value: &impl serde::Serialize) -> anyhow::Result<()> {
    line(&json_line(value)?)?;
    Ok(())
}

/// Writes rows in columns under `headings`. The cells are cleaned here.
pub fn table<const N: usize>(headings: [&str; N], rows: &[[String; N]]) -> std::io::Result<()> {
    let rows: Vec<[String; N]> = rows
        .iter()
        .map(|row| row.each_ref().map(|cell| clean(cell)))
        .collect();
    let mut widths = headings.map(|heading| heading.chars().count());
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let join = |cells: [&str; N]| {
        let padded: Vec<String> = cells
            .iter()
            .zip(widths)
            .map(|(cell, width)| format!("{cell:width$}"))
            .collect();
        padded.join("  ").trim_end().to_owned()
    };
    line(&join(headings))?;
    for row in &rows {
        line(&join(row.each_ref().map(String::as_str)))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{clean, console, json_line};

    #[test]
    fn escape_sequences_and_controls_are_removed() {
        let hostile = "a\u{1b}[2Jb\u{1b}]0;title\u{7}c\u{1b}]8;;http://x\u{1b}\\d\u{9b}31me\u{1b}c\
                       f\u{1b}(0g\rh\u{8}i\u{202e}j\u{7f}k\nl\u{1b}P1$r\u{1b}\\m\u{1b}";
        assert_eq!(clean(hostile), "abcdefghijk lm");
        assert_eq!(clean("\u{1b}]52;c;aGk="), "");
        assert_eq!(clean("zoë 漢 👩\u{200d}🚀"), "zoë 漢 👩\u{200d}🚀");
    }

    #[test]
    fn only_colours_are_kept_and_only_when_asked() {
        let line = "\u{1b}[1;38:5:2mok\u{1b}[m \u{1b}[2Kx\u{1b}[>4;2my\u{1b}[?25l";
        assert_eq!(
            console(line, true),
            "\u{1b}[1;38:5:2mok\u{1b}[m xy\u{1b}[0m"
        );
        assert_eq!(console(line, false), "ok xy");
        assert_eq!(console("\tat x", true), "    at x");
    }

    #[test]
    fn json_keeps_the_value_and_holds_no_control_character() {
        let text = "a\u{9b}31m\u{7f}\u{202e}\u{1b}";
        let json = json_line(&text).expect("serialises");
        assert_eq!(json, r#""a\u009b31m\u007f\u202e\u001b""#);
        assert_eq!(serde_json::from_str::<String>(&json).expect("reads"), text);
    }
}
