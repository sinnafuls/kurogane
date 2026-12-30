//! What may be saved and what may be filled into it. Plain functions, without the panel.

use crate::Server;
use serde::Deserialize;

/// What is wrong, in words for the person.
pub type Problem = std::borrow::Cow<'static, str>;

const LABEL_CHARS: usize = 40;
const SAVED_CHARS: usize = 500;
const TEXT_CHARS: usize = 200;
/// The panel's limit for a console line.
const LINE_CHARS: usize = 1024;

const COMMAND_FIELDS: [&str; 2] = ["player", "text"];
const LINK_FIELDS: [&str; 5] = ["server_name", "server_id", "address", "host", "port"];

/// Values for the placeholders of a command, as the page sends them.
#[derive(Default, Deserialize)]
pub struct Values {
    #[serde(default)]
    pub player: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
}

/// No control characters, line or paragraph separators, or characters that hide or reorder text.
fn one_visible_line(text: &str) -> bool {
    !text.chars().any(|c| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}' | '\u{feff}')
    })
}

/// The text without the spaces around it, if it is one line of 1 to `most` characters. A line
/// break at either end is refused too, not trimmed away.
fn line_of(text: &str, what: &str, most: usize) -> Result<String, Problem> {
    let trimmed = text.trim();
    if !one_visible_line(text) {
        Err(format!("{what} has to be one line without control characters.").into())
    } else if trimmed.is_empty() {
        Err(format!("{what} is empty.").into())
    } else if trimmed.chars().count() > most {
        Err(format!("{what} can be at most {most} characters.").into())
    } else {
        Ok(trimmed.to_owned())
    }
}

fn word(text: &str, most: usize) -> bool {
    (1..=most).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn id(id: &str) -> Result<(), Problem> {
    word(id, 40)
        .then_some(())
        .ok_or_else(|| "This is not the id of a chip.".into())
}

pub fn capability(capability: &str) -> Result<String, Problem> {
    (capability.is_empty() || word(capability, 40))
        .then(|| capability.to_owned())
        .ok_or_else(|| "A capability is written like minecraft-java.".into())
}

pub fn label(label: &str) -> Result<String, Problem> {
    line_of(label, "The label", LABEL_CHARS)
}

/// The next `{name}` of letters and underscores. Other braces, as in item data, are text.
fn placeholder(text: &str) -> Option<(&str, &str, &str)> {
    for (start, _) in text.match_indices('{') {
        let inside = &text[start + 1..];
        let end = inside.find(|c: char| !(c.is_ascii_alphabetic() || c == '_'));
        if let Some(end) = end.filter(|&end| end > 0 && inside[end..].starts_with('}')) {
            return Some((&text[..start], &inside[..end], &inside[end + 1..]));
        }
    }
    None
}

fn known(mut text: &str, fields: &[&str]) -> Result<(), Problem> {
    while let Some((_, name, rest)) = placeholder(text) {
        if !fields.contains(&name) {
            let all: Vec<String> = fields.iter().map(|field| format!("{{{field}}}")).collect();
            return Err(format!("{{{name}}} is not known. Use {}.", all.join(", ")).into());
        }
        text = rest;
    }
    Ok(())
}

/// The placeholders of a command, each once, in the order they appear.
pub fn fields(mut text: &str) -> Vec<&str> {
    let mut fields = Vec::new();
    while let Some((_, name, rest)) = placeholder(text) {
        if !fields.contains(&name) {
            fields.push(name);
        }
        text = rest;
    }
    fields
}

/// A console line to save.
pub fn command(text: &str) -> Result<String, Problem> {
    let text = line_of(text, "The command", SAVED_CHARS)?;
    known(&text, &COMMAND_FIELDS)?;
    Ok(text)
}

/// A name that stays one argument: the panel's rule for Minecraft, with Floodgate's `.` or `*`.
fn player(name: &str) -> Result<&str, Problem> {
    let bare = name.strip_prefix(['.', '*']).unwrap_or(name);
    ((1..=16).contains(&bare.len()) && bare.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .then_some(name)
        .ok_or_else(|| "This is not a player's name.".into())
}

/// The line that a saved command sends. A value is put in as it is and never read again, so it
/// cannot bring a placeholder of its own.
pub fn line(mut template: &str, values: &Values) -> Result<String, Problem> {
    let mut line = String::new();
    while let Some((before, name, rest)) = placeholder(template) {
        line.push_str(before);
        match name {
            "player" => line.push_str(player(values.player.as_deref().ok_or("Choose a player.")?)?),
            "text" => {
                let text = values.text.as_deref().ok_or("Enter the text.")?;
                line.push_str(&line_of(text, "The text", TEXT_CHARS)?);
            }
            _ => return Err("This command has a placeholder that is not known.".into()),
        }
        template = rest;
    }
    line.push_str(template);
    // What is stored is checked again: it is what reaches the console.
    line_of(&line, "The line", LINE_CHARS)
}

/// Where the part before the path ends: after the host of a full address, 0 for a path.
fn authority_end(address: &str) -> Option<usize> {
    let lower = address.to_ascii_lowercase();
    if lower.starts_with('/') {
        return (!lower.starts_with("//")).then_some(0);
    }
    let scheme = ["http://", "https://"]
        .into_iter()
        .find(|scheme| lower.starts_with(scheme))?
        .len();
    let end = address[scheme..]
        .find(['/', '?', '#'])
        .map_or(address.len(), |end| scheme + end);
    (end > scheme).then_some(end)
}

/// An address to save: http, https, or a path of the panel.
pub fn address(text: &str) -> Result<String, Problem> {
    let text = line_of(text, "The address", SAVED_CHARS)?;
    let refused = "Use an address that starts with http://, https:// or one /.";
    // A browser reads `\` as `/`, so `/\host` would leave the panel.
    if text.contains(|c: char| c.is_whitespace() || c == '\\') {
        return Err("An address has no spaces or backslashes. Write a space as %20.".into());
    }
    let authority = &text[..authority_end(&text).ok_or(refused)?];
    known(&text, &LINK_FIELDS)?;
    // The name of a server could otherwise choose which site is opened.
    let mut rest = authority;
    while let Some((_, name, after)) = placeholder(rest) {
        if name != "host" && name != "port" {
            return Err("Before the path, only {host} and {port} can be used.".into());
        }
        rest = after;
    }
    Ok(text)
}

/// Percent-encodes everything but the characters that mean nothing in an address.
fn encode(value: &str, out: &mut String) {
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
}

/// `host` and `port` of an address such as `play.example.com:25565` or `[::1]:25565`.
fn host_port(address: &str) -> (&str, Option<&str>) {
    match address.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') => (host, Some(port)),
        _ => (address, None),
    }
}

/// The address that a saved link opens on this server.
pub fn link(template: &str, server: &Server) -> Result<String, Problem> {
    // Stored values are checked again, as they are what is opened.
    let template = address(template)?;
    let authority = authority_end(&template).unwrap_or(0);
    let server_address = server.address.as_deref().filter(|a| !a.is_empty());
    let mut url = String::new();
    let mut rest = template.as_str();
    while let Some((before, name, after)) = placeholder(rest) {
        url.push_str(before);
        let value = match name {
            "server_id" => Some(server.id.as_str()),
            "server_name" => server.name.as_deref(),
            "address" => server_address,
            "host" => server_address.map(|a| host_port(a).0),
            "port" => server_address.and_then(|a| host_port(a).1),
            _ => None,
        };
        let value = value
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("This server has no value for {{{name}}}."))?;
        // As a whole step of a path, these would lead somewhere else.
        if value == "." || value == ".." {
            return Err(format!("{{{name}}} cannot be used with this server's value.").into());
        }
        let in_authority = template.len() - rest.len() + before.len() < authority;
        let ipv6 = value.trim_start_matches('[').trim_end_matches(']');
        if name == "host"
            && ipv6.contains(':')
            && ipv6
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            url.push('[');
            url.push_str(ipv6);
            url.push(']');
        } else {
            let start = url.len();
            encode(value, &mut url);
            if in_authority && url[start..].contains('%') {
                return Err(format!("{{{name}}} of this server cannot be part of a host.").into());
            }
        }
        rest = after;
    }
    url.push_str(rest);
    Ok(url)
}
