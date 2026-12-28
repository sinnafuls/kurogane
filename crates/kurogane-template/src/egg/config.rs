//! `config.files`: the keys that are set in the server's files before each start.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::{EggError, Outcome, Report, nested, refuse, rewrite, text};
use crate::{ConfigFile, ConfigValue, MAX_CONFIG_FILES, Parser};

/// Keys in all files together.
const MAX_KEYS: usize = 1024;
const MAX_KEY_CHARS: usize = 512;
const MAX_VALUE_CHARS: usize = 4096;

pub(super) fn files(
    settings: Option<&Map<String, Value>>,
    keys: &[&str],
    report: &mut Report,
) -> Result<Vec<ConfigFile>, EggError> {
    let written = match nested(settings, "files") {
        Ok(Value::Object(files)) => files,
        Ok(value) if super::empty(&value) => return Ok(Vec::new()),
        _ => {
            report.review(
                "Config files",
                "config.files cannot be read, so no file is changed before a start.",
                "config_files",
            );
            return Ok(Vec::new());
        }
    };
    let total: usize = written
        .values()
        .filter_map(|file| file.get("find")?.as_object())
        .map(Map::len)
        .sum();
    if written.len() > MAX_CONFIG_FILES || total > MAX_KEYS {
        return refuse(format!(
            "The egg sets more than {MAX_KEYS} keys or {MAX_CONFIG_FILES} config files."
        ));
    }
    let mut files: Vec<ConfigFile> = Vec::new();
    for (name, definition) in &written {
        let shown = text::line(name, 200);
        let field = format!("config_files.{shown}");
        let Some(path) = inside(name) else {
            report.add(
                Outcome::Dropped,
                "Config file left out",
                format!("{shown} is not a path inside the server's directory."),
                None,
            );
            continue;
        };
        if files.iter().any(|file| file.path == path) {
            report.review(
                "Config file left out",
                format!("{shown} names a file that is already set."),
                &field,
            );
            continue;
        }
        let written_parser = definition.get("parser").and_then(Value::as_str);
        let parser = match written_parser {
            Some("properties") => Parser::Properties,
            Some("yaml" | "yml") => Parser::Yaml,
            Some("json") => Parser::Json,
            Some("xml") => Parser::Xml,
            Some("ini") => Parser::Ini,
            Some("file") => Parser::File,
            other => {
                report.review(
                    "Config file left out",
                    format!(
                        "{shown} uses the parser {}, which there is not.",
                        other.unwrap_or("(none)")
                    ),
                    &field,
                );
                continue;
            }
        };
        let mut set = BTreeMap::new();
        for (key, value) in definition
            .get("find")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            match entry(parser, key, value, keys) {
                Ok((value, note)) => {
                    if let Some(note) = note {
                        report.review("Config key", note, &field);
                    }
                    set.insert(key.clone(), value);
                }
                Err(why) => report.review(
                    "Config key left out",
                    format!("{} in {shown}: {why}", text::line(key, 100)),
                    &field,
                ),
            }
        }
        for (key, value) in definition.as_object().into_iter().flatten() {
            if key != "parser" && key != "find" && !super::empty(value) {
                report.dropped(
                    "Config option",
                    format!("{shown}: {} has no equivalent.", text::line(key, 64)),
                );
            }
        }
        if set.is_empty() {
            report.review(
                "Config file left out",
                format!("Nothing is left to set in {shown}."),
                &field,
            );
            continue;
        }
        report.converted(
            "Config file",
            format!("Sets {} keys in {shown} before each start.", set.len()),
            &field,
        );
        files.push(ConfigFile { path, parser, set });
    }
    Ok(files)
}

/// The path relative to the server's directory, which eggs often begin with `/`.
fn inside(path: &str) -> Option<String> {
    if path.len() > MAX_KEY_CHARS
        || path.contains("{{")
        || path
            .chars()
            .any(|c| c.is_control() || text::is_direction(c))
    {
        return None;
    }
    let parts: Vec<&str> = path
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect();
    (!parts.is_empty() && !parts.contains(&"..")).then(|| parts.join("/"))
}

/// One key and its value, with a note on what to look at, or why it cannot be set.
fn entry(
    parser: Parser,
    key: &str,
    value: &Value,
    keys: &[&str],
) -> Result<(ConfigValue, Option<String>), String> {
    // A key of the `file` parser is the start of a line, which may be indented with tabs.
    let control = |c: char| c.is_control() && !(c == '\t' && parser == Parser::File);
    if key.is_empty()
        || key.chars().count() > MAX_KEY_CHARS
        || key.chars().any(|c| control(c) || text::is_direction(c))
    {
        return Err("this is not a key that can be used.".into());
    }
    let pattern = match parser {
        Parser::Yaml | Parser::Json => key.contains('*'),
        Parser::Xml => key.contains(['*', '[', '/']),
        Parser::File => key.contains(".*"),
        Parser::Properties | Parser::Ini => false,
    };
    if pattern {
        return Err("wildcards and patterns in keys are not supported.".into());
    }
    let written = match value {
        Value::Bool(value) => return Ok((ConfigValue::Boolean(*value), None)),
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Object(_) => {
            return Err("replacing one old value with another is not supported.".into());
        }
        Value::Null | Value::Array(_) => return Err("its value is not text.".into()),
    };
    if written.chars().count() > MAX_VALUE_CHARS || written.chars().any(control) {
        return Err("its value is too long or not one line.".into());
    }
    if parser == Parser::Xml && written.starts_with('[') && written.ends_with("']") {
        return Err("setting XML attributes is not supported.".into());
    }
    let mut unknown = Vec::new();
    let value = rewrite(&written, keys, |name| {
        unknown.push(text::line(name, 64));
        String::new()
    });
    if !unknown.is_empty() {
        return Err(format!(
            "there is no value here for {}.",
            unknown.join(", ")
        ));
    }
    let dots = parser == Parser::Ini && !key.starts_with('[') && key.matches('.').count() > 1;
    let note = dots.then(|| {
        format!(
            "{key} is split at its first dot, into a section and a key. Check that this is meant."
        )
    });
    Ok((ConfigValue::Text(value), note))
}
