//! Reading a Pterodactyl egg as a template. Everything in an egg is untrusted, so every text is
//! cleaned and bounded, and every part of the egg ends up in the report.

mod config;
mod eula;
mod installer;
mod rules;
mod text;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    BUILT_IN, Images, Install, MAX_NAME_CHARS, MAX_VARIABLES, RESERVED, Ready, Rules, Schema,
    Seconds, Signal, Stop, Template, Variable,
};

use text::{block, clean_code, line, scalar, truthy};

/// The most an egg may take.
const MAX_EGG_BYTES: usize = 1 << 20;
const MAX_DESCRIPTION_CHARS: usize = 2000;
const MAX_DEFAULT_CHARS: usize = 4096;
const MAX_DETAIL_CHARS: usize = 600;
const MAX_IMAGES: usize = 32;
const MAX_READY: usize = 32;
/// Far more than a real egg needs. Past it, only that there is more is said.
const MAX_ITEMS: usize = 2000;
const INSTALL_TIMEOUT: Seconds = Seconds(30 * 60);
/// As long as Wings waits, since eggs are written for it. Some games save for minutes.
const STOP_TIMEOUT: Seconds = Seconds(10 * 60);

#[derive(Debug, thiserror::Error)]
pub enum EggError {
    /// Why the egg cannot be imported, as a sentence to show.
    #[error("{0}")]
    Refused(String),
}

/// A template made of an egg, and what became of each part of the egg.
#[derive(Debug)]
pub struct Import {
    pub template: Template,
    /// Such as `PTDL_v2`.
    pub format: String,
    pub report: Vec<Item>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Converted,
    Review,
    Dropped,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Item {
    pub outcome: Outcome,
    pub title: String,
    pub detail: String,
    /// The part of the template it is about, such as `variables.PASSWORD`.
    pub field: Option<String>,
}

#[derive(Default)]
struct Report(Vec<Item>);

impl Report {
    fn add(
        &mut self,
        outcome: Outcome,
        title: &str,
        detail: impl AsRef<str>,
        field: impl Into<Option<String>>,
    ) {
        if self.0.len() > MAX_ITEMS {
            return;
        }
        if self.0.len() == MAX_ITEMS {
            self.0.push(Item {
                outcome: Outcome::Review,
                title: "Report cut short".into(),
                detail: "There is more to say about this egg than a report holds.".into(),
                field: None,
            });
            return;
        }
        self.0.push(Item {
            outcome,
            title: line(title, 100),
            detail: line(detail.as_ref(), MAX_DETAIL_CHARS),
            field: field.into().map(|field| line(&field, 200)),
        });
    }

    fn converted(&mut self, title: &str, detail: impl AsRef<str>, field: &str) {
        self.add(Outcome::Converted, title, detail, field.to_owned());
    }

    fn review(&mut self, title: &str, detail: impl AsRef<str>, field: &str) {
        self.add(Outcome::Review, title, detail, field.to_owned());
    }

    fn dropped(&mut self, title: &str, detail: impl AsRef<str>) {
        self.add(Outcome::Dropped, title, detail, None);
    }
}

fn refuse<T>(why: impl Into<String>) -> Result<T, EggError> {
    Err(EggError::Refused(why.into()))
}

/// Reads the text of a `PTDL_v1` or `PTDL_v2` egg.
pub fn import(text: &str) -> Result<Import, EggError> {
    if text.len() > MAX_EGG_BYTES {
        return refuse("An egg is at most 1 MiB.");
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let egg: Value = match serde_json::from_str(text) {
        Ok(egg) => egg,
        Err(error) => {
            return refuse(format!(
                "This is not an egg: the JSON cannot be read at line {}, column {}.",
                error.line(),
                error.column()
            ));
        }
    };
    let Value::Object(egg) = egg else {
        return refuse("This is not an egg: it is not a JSON object.");
    };
    let format = match egg.get("meta").and_then(|meta| meta.get("version")) {
        Some(Value::String(version)) if version == "PTDL_v1" || version == "PTDL_v2" => {
            version.clone()
        }
        Some(Value::String(version)) => {
            return refuse(format!(
                "Only PTDL_v1 and PTDL_v2 eggs can be imported, and this one is {}.",
                line(version, 40)
            ));
        }
        _ => return refuse("This is not an egg: it has no meta.version."),
    };
    refuse_privileged(&egg)?;

    let mut report = Report::default();
    let name = match egg.get("name").and_then(Value::as_str) {
        Some(name) if !line(name, MAX_NAME_CHARS).is_empty() => {
            report.converted("Name", line(name, MAX_NAME_CHARS), "name");
            line(name, MAX_NAME_CHARS)
        }
        _ => {
            report.review(
                "Name",
                "The egg has no name. Give the template one.",
                "name",
            );
            "Imported egg".to_owned()
        }
    };
    let symbol = symbol(&name);
    report.converted("Symbol", format!("{symbol}, from the name."), "symbol");
    let description = egg
        .get("description")
        .and_then(Value::as_str)
        .map(|text| block(text, MAX_DESCRIPTION_CHARS))
        .unwrap_or_default();
    if !description.is_empty() {
        report.converted("Description", "Copied.", "description");
    }

    let images = images(text, &mut report)?;
    let mut variables = variables(&egg, &mut report)?;
    let keys: Vec<&str> = variables
        .iter()
        .map(|v| v.key.as_str())
        .chain(BUILT_IN)
        .collect();

    let startup = startup(&egg, &keys, &mut report)?;
    let settings = egg.get("config").and_then(Value::as_object);
    let ready = ready(settings, &mut report);
    let stop = stop(settings, &mut report);
    if stop.signal.is_some() && filters_output(&startup) {
        report.review(
            "Stopping may lose data",
            "The startup command passes the game's output through another program. The stop signal can \
             end that program first, and some games then quit without saving. Test a stop, or take \
             the filter out of the command.",
            "startup",
        );
    }
    let mut config_files = config::files(settings, &keys, &mut report)?;
    let install = install(&egg, &images, &mut report)?;
    let capabilities = capabilities(&egg, &name, &startup, &install.script, &mut report);
    if eula::wanted(&egg) {
        eula::add(&mut variables, &mut config_files, &mut report);
    }
    leftovers(&egg, &mut report);

    let template = Template {
        schema: Schema::V1,
        name,
        symbol,
        description,
        capabilities,
        images,
        startup,
        ready,
        stop,
        install,
        variables,
        config_files,
    };
    let invalid = |error| EggError::Refused(format!("The egg does not make a template: {error}."));
    template.check().map_err(invalid)?;
    template.to_yaml().map_err(invalid)?;
    Ok(Import {
        template,
        format,
        report: report.0,
    })
}

/// Anything that is not plainly off counts as asking.
fn refuse_privileged(egg: &Map<String, Value>) -> Result<(), EggError> {
    let installation = egg
        .get("scripts")
        .and_then(|s| s.get("installation"))
        .and_then(Value::as_object);
    let off = |value: &Value| match value {
        Value::Null | Value::Bool(false) => true,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => matches!(text.as_str(), "" | "0" | "false"),
        _ => false,
    };
    let asks = [Some(egg), installation]
        .into_iter()
        .flatten()
        .flat_map(|object| {
            ["privileged", "script_is_privileged"]
                .iter()
                .filter_map(|key| object.get(*key))
        })
        .any(|value| !off(value));
    if asks {
        return refuse("This egg asks for a privileged install, which Kurogane never gives.");
    }
    Ok(())
}

/// Two letters for the element tile: the initials of the first two words, or the first two letters.
fn symbol(name: &str) -> String {
    let mut words = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty());
    let first = words.next().unwrap_or_default();
    let mut letters: Vec<char> = first.chars().take(1).collect();
    match words.next() {
        Some(second) => letters.extend(second.chars().next()),
        None => letters.extend(first.chars().nth(1)),
    }
    if letters.len() != 2 {
        return "Eg".into();
    }
    let keep =
        |changed: Option<char>, c: char| changed.filter(|c| c.is_alphanumeric()).unwrap_or(c);
    [
        keep(letters[0].to_uppercase().next(), letters[0]),
        keep(letters[1].to_lowercase().next(), letters[1]),
    ]
    .iter()
    .collect()
}

/// An image's name, if it can be one.
fn image_name(value: &Value) -> Option<String> {
    let name = value.as_str()?.trim();
    let usable = !name.is_empty()
        && name.len() <= 255
        && name.chars().all(|c| c.is_ascii_graphic())
        && !name.starts_with('-');
    usable.then(|| name.to_owned())
}

/// A value of the egg's top level, with the keys of an object in the order they are written.
/// `Value` sorts them, and the first image written is the default.
#[derive(Deserialize)]
#[serde(untagged)]
enum Written {
    Object(Pairs),
    Other(Value),
}

struct Pairs(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Pairs {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> serde::de::Visitor<'de> for Object {
            type Value = Pairs;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Pairs, A::Error> {
                let mut pairs = Vec::new();
                while let Some(pair) = map.next_entry()? {
                    pairs.push(pair);
                }
                Ok(Pairs(pairs))
            }
        }
        from.deserialize_map(Object)
    }
}

fn images(text: &str, report: &mut Report) -> Result<Images, EggError> {
    // The text has been read as an object already, so this does not fail.
    let mut egg: BTreeMap<String, Written> = serde_json::from_str(text).unwrap_or_default();
    let unlabelled = matches!(
        egg.get("docker_images"),
        Some(Written::Other(Value::String(_) | Value::Array(_)))
    );
    if unlabelled {
        report.review(
            "Image",
            "The images have no labels, so each is named after itself.",
            "images",
        );
    }
    let written: Vec<(Option<String>, Value)> = match ["docker_images", "images", "image"]
        .iter()
        .find_map(|key| egg.remove(*key))
    {
        Some(Written::Object(Pairs(pairs))) => pairs
            .into_iter()
            .map(|(label, image)| (Some(label), image))
            .collect(),
        Some(Written::Other(Value::Array(list))) => {
            list.into_iter().map(|image| (None, image)).collect()
        }
        Some(Written::Other(image @ Value::String(_))) => vec![(None, image)],
        _ => Vec::new(),
    };
    if written.len() > MAX_IMAGES {
        return refuse(format!("The egg lists more than {MAX_IMAGES} images."));
    }
    let first_usable = written.first().and_then(|(_, value)| image_name(value));
    let mut images: Vec<(String, String)> = Vec::new();
    for (label, value) in written {
        let Some(image) = image_name(&value) else {
            report.review(
                "Image",
                format!("Left out {value}, which is not an image's name."),
                "images",
            );
            continue;
        };
        let label = label
            .map(|label| line(&label, MAX_NAME_CHARS))
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| line(&image, 255));
        if images.iter().any(|(known, _)| *known == label) {
            report.review(
                "Image",
                format!("Left out {image}: another image has the label {label}."),
                "images",
            );
            continue;
        }
        images.push((label, image));
    }
    let Some((_, first)) = images.first() else {
        return refuse("The egg names no image to run the server in.");
    };
    if first_usable.is_none() {
        report.review(
            "Image",
            format!("The first image written cannot be used, so the default is {first}."),
            "images",
        );
    }
    report.converted(
        "Images",
        format!("{} listed; the default is {first}.", images.len()),
        "images",
    );
    Ok(Images(images))
}

fn variables(egg: &Map<String, Value>, report: &mut Report) -> Result<Vec<Variable>, EggError> {
    let mut written: Vec<&Value> = match egg.get("variables") {
        Some(Value::Array(list)) => list.iter().collect(),
        None | Some(Value::Null) => Vec::new(),
        Some(_) => {
            report.review(
                "Variables",
                "They are not a list, so none were read.",
                "variables",
            );
            Vec::new()
        }
    };
    if written.len() > MAX_VARIABLES {
        return refuse(format!("The egg has more than {MAX_VARIABLES} variables."));
    }
    if written
        .iter()
        .all(|v| v.get("sort").is_some_and(Value::is_i64))
    {
        written.sort_by_key(|v| v.get("sort").and_then(Value::as_i64));
    }
    let mut variables: Vec<Variable> = Vec::new();
    for value in written {
        let Some(object) = value.as_object() else {
            report.dropped("Variable", "One entry is not an object.");
            continue;
        };
        if let Some(variable) = variable(object, &variables, report) {
            variables.push(variable);
        }
    }
    Ok(variables)
}

fn variable(
    object: &Map<String, Value>,
    earlier: &[Variable],
    report: &mut Report,
) -> Option<Variable> {
    let name = object
        .get("env_variable")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let key = name.to_ascii_uppercase();
    let shown = line(name, 64);
    let named_well = key.len() <= 128
        && key.starts_with(|c: char| c.is_ascii_uppercase())
        && key
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    let refused = if !named_well {
        Some("is not a name a variable can have")
    } else if BUILT_IN.contains(&key.as_str()) || RESERVED.contains(&key.as_str()) {
        Some("is a name that the panel sets itself")
    } else if earlier.iter().any(|v| v.key == key) {
        Some("is defined twice; the first is kept")
    } else {
        None
    };
    if let Some(why) = refused {
        report.add(
            Outcome::Review,
            "Variable left out",
            format!("\"{shown}\" {why}."),
            None,
        );
        return None;
    }
    let field = format!("variables.{key}");
    if key != name {
        report.review(
            "Variable renamed",
            format!(
                "{shown} is now {key}. A script or command that reads ${shown} must use ${key}."
            ),
            &field,
        );
    }

    let written = object
        .get("default_value")
        .and_then(scalar)
        .unwrap_or_default();
    let default: String = written
        .chars()
        .filter(|c| !c.is_control() && !text::is_direction(*c))
        .take(MAX_DEFAULT_CHARS)
        .collect();
    if default != written {
        report.review(
            "Default changed",
            "The default was too long or held characters that a value cannot have.",
            &field,
        );
    }
    let converted = rules::convert(object.get("rules"), &default);
    let editable = truthy(object.get("user_editable")).unwrap_or(false);
    if changes_programs(&key) {
        report.review(
            "Changes how programs run",
            if editable {
                format!(
                    "{key} decides what code programs load or run, and members may edit it: whoever \
                     can change a server's settings can run code of their own in it. Turn editing \
                     off unless that is meant."
                )
            } else {
                format!(
                    "{key} changes how programs load or run. It is kept; check that its value is \
                     what you expect."
                )
            },
            &field,
        );
    }
    let label = object
        .get("name")
        .and_then(Value::as_str)
        .map(|label| line(label, MAX_NAME_CHARS))
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| key.clone());
    let variable = Variable {
        label,
        description: object
            .get("description")
            .and_then(Value::as_str)
            .map(|text| block(text, MAX_DESCRIPTION_CHARS))
            .unwrap_or_default(),
        default,
        editable,
        hidden: !truthy(object.get("user_viewable")).unwrap_or(false),
        optional: converted.optional,
        rules: converted.rules,
        key,
    };
    let kind = match &variable.rules {
        Rules::String { .. } => "text",
        Rules::Integer { .. } => "a whole number",
        Rules::Number { .. } => "a number",
        Rules::Boolean { .. } => "true or false",
        Rules::Choice { .. } => "one of a list",
    };
    report.converted(
        "Variable",
        format!("{} holds {kind}.", variable.key),
        &field,
    );
    if !converted.problems.is_empty() {
        report.review(
            "Rules not fully converted",
            format!("Not checked: {}.", converted.problems.join("; ")),
            &format!("{field}.rules"),
        );
    }
    if let Err(mut problem) = variable.check(&variable.default) {
        if variable.default.is_empty() {
            problem = "The default is empty, and a value is required.".into();
        }
        report.review(
            "Default breaks the rules",
            format!("A server cannot be made without another value. {problem}"),
            &field,
        );
    }
    Some(variable)
}

/// Whether the loader, a shell or a language runtime takes code or options from a variable.
fn changes_programs(key: &str) -> bool {
    key.starts_with("LD_")
        || [
            "BASH_ENV",
            "BASHOPTS",
            "CLASSPATH",
            "ENV",
            "GCONV_PATH",
            "IFS",
            "JAVA_TOOL_OPTIONS",
            "JDK_JAVA_OPTIONS",
            "NODE_OPTIONS",
            "NODE_PATH",
            "PATH",
            "PERL5LIB",
            "PERL5OPT",
            "PROMPT_COMMAND",
            "PS4",
            "PYTHONHOME",
            "PYTHONPATH",
            "PYTHONSTARTUP",
            "RUBYLIB",
            "RUBYOPT",
            "SHELLOPTS",
            "_JAVA_OPTIONS",
        ]
        .contains(&key)
}

/// The name a placeholder has here, if it has one.
fn placeholder(name: &str, keys: &[&str]) -> Option<String> {
    let mapped = match name {
        "server.build.default.port" | "server.allocations.default.port" => "SERVER_PORT",
        "server.build.default.ip" | "server.allocations.default.ip" => "SERVER_IP",
        "server.build.memory" | "server.build.memory_limit" => "SERVER_MEMORY",
        _ => [
            "server.build.env.",
            "server.build.environment.",
            "server.environment.",
            "env.",
        ]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name),
    }
    .to_ascii_uppercase();
    keys.contains(&mapped.as_str()).then_some(mapped)
}

/// Gives every placeholder in `text` our name for it. `unknown` says what to write for the others.
fn rewrite(text: &str, keys: &[&str], mut unknown: impl FnMut(&str) -> String) -> String {
    let mut parts = text.split("{{");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        match part.split_once("}}") {
            Some((name, tail)) => {
                match placeholder(name.trim(), keys) {
                    Some(key) => {
                        out.push_str("{{");
                        out.push_str(&key);
                        out.push_str("}}");
                    }
                    None => out.push_str(&unknown(name)),
                }
                out.push_str(tail);
            }
            None => {
                out.push_str("{{");
                out.push_str(part);
            }
        }
    }
    out
}

fn startup(
    egg: &Map<String, Value>,
    keys: &[&str],
    report: &mut Report,
) -> Result<String, EggError> {
    let written = egg
        .get("startup")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (command, removed) = clean_code(written);
    if command.trim().is_empty() {
        return refuse("The egg has no startup command.");
    }
    if removed {
        report.review(
            "Startup command changed",
            "Removed characters that hide or reorder text. Read the command.",
            "startup",
        );
    }
    let mut undefined = Vec::new();
    let startup = rewrite(&command, keys, |name| {
        undefined.push(line(name, 64));
        // What the image's entrypoint would make of it.
        format!("${{{name}}}")
    });
    report.converted(
        "Startup command",
        "Copied, with placeholders for values.",
        "startup",
    );
    if !undefined.is_empty() {
        undefined.dedup();
        report.review(
            "Placeholders without a variable",
            format!(
                "Nothing defines {}. They are left to the shell, which reads them as empty unless \
                 the image sets them.",
                undefined.join(", ")
            ),
            "startup",
        );
    }
    Ok(startup)
}

/// A part of `config`, which eggs write as JSON in a string or as it is.
fn nested(settings: Option<&Map<String, Value>>, key: &str) -> Result<Value, ()> {
    match settings.and_then(|settings| settings.get(key)) {
        None => Ok(Value::Null),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(Value::Null),
        Some(Value::String(text)) => serde_json::from_str(text).map_err(|_| ()),
        Some(value) => Ok(value.clone()),
    }
}

fn empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(value) => !value,
        Value::String(text) => text.is_empty(),
        Value::Array(list) => list.is_empty(),
        Value::Object(map) => map.is_empty(),
        Value::Number(_) => false,
    }
}

fn ready(settings: Option<&Map<String, Value>>, report: &mut Report) -> Option<Ready> {
    let startup = nested(settings, "startup").unwrap_or_else(|()| {
        report.review(
            "Ready text",
            "config.startup is not JSON, so it was not read.",
            "ready",
        );
        Value::Null
    });
    let done = match startup.get("done") {
        Some(Value::Array(list)) => list.iter().collect(),
        Some(value) => vec![value],
        None => Vec::new(),
    };
    let mut contains: Vec<String> = Vec::new();
    for value in done {
        let Some(written) = value.as_str() else {
            report.review(
                "Ready text",
                format!("Left out {value}, which is not text."),
                "ready",
            );
            continue;
        };
        if written.starts_with("regex:") {
            report.review(
                "Ready pattern",
                format!("Left out {written}: the panel looks for text, not for a pattern."),
                "ready",
            );
            continue;
        }
        let found = line_as_written(written);
        if !found.is_empty() && !contains.contains(&found) && contains.len() < MAX_READY {
            contains.push(found);
        }
    }
    if let Some(object) = startup.as_object() {
        for (key, value) in object {
            if key != "done" && !empty(value) {
                report.dropped(
                    "Startup detection",
                    format!("config.startup.{} has no equivalent.", line(key, 64)),
                );
            }
        }
    }
    if contains.is_empty() {
        report.review(
            "Ready at once",
            "There is no text to wait for, so a server counts as running as soon as it starts.",
            "ready",
        );
        None
    } else {
        report.converted(
            "Ready text",
            format!(
                "The server is running once a line holds: {}",
                contains.join(" or ")
            ),
            "ready",
        );
        Some(Ready { contains })
    }
}

/// Text to find in the console, where spaces at either end matter.
fn line_as_written(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !text::is_direction(*c))
        .take(512)
        .collect()
}

fn stop(settings: Option<&Map<String, Value>>, report: &mut Report) -> Stop {
    let raw = settings
        .and_then(|settings| settings.get("stop"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if clean_code(raw).1 {
        report.review(
            "Stop command changed",
            "Removed characters that hide or reorder text. Check how the server is stopped.",
            "stop",
        );
    }
    let written = line(raw, 512);
    let signal = |signal| Stop {
        command: None,
        signal: Some(signal),
        timeout: STOP_TIMEOUT,
    };
    if written.is_empty() {
        report.review(
            "Stop",
            "The egg names no way to stop, so SIGTERM is sent.",
            "stop",
        );
        return signal(Signal::Term);
    }
    if !written.starts_with('^') {
        report.converted(
            "Stop command",
            format!("Sends \"{written}\" to the console."),
            "stop",
        );
        return Stop {
            command: Some(written),
            signal: None,
            timeout: STOP_TIMEOUT,
        };
    }
    // Many eggs write `^^C`.
    let (found, name) = match written
        .trim_start_matches('^')
        .to_ascii_uppercase()
        .as_str()
    {
        "C" | "SIGINT" | "INT" => (Signal::Int, "SIGINT"),
        "SIGTERM" | "TERM" => (Signal::Term, "SIGTERM"),
        "SIGQUIT" | "QUIT" => (Signal::Quit, "SIGQUIT"),
        _ => {
            report.review(
                "Stop signal",
                format!("{written} is not a signal that can be sent, so SIGTERM is used."),
                "stop",
            );
            return signal(Signal::Term);
        }
    };
    report.converted("Stop signal", format!("{written} is {name}."), "stop");
    signal(found)
}

/// Whether a command has a pipe or writes to a process substitution.
fn filters_output(command: &str) -> bool {
    command.contains(">(") || command.replace("||", "").contains('|')
}

/// Which of `words` a script runs, outside its comments.
fn mentions(script: &str, words: &[&'static str]) -> Vec<&'static str> {
    let used: std::collections::HashSet<&str> = script
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(|line| line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')))
        .collect();
    words.iter().copied().filter(|w| used.contains(w)).collect()
}

fn install(
    egg: &Map<String, Value>,
    images: &Images,
    report: &mut Report,
) -> Result<Install, EggError> {
    let installation = egg.get("scripts").and_then(|s| s.get("installation"));
    let part = |key: &str| {
        installation
            .and_then(|i| i.get(key))
            .filter(|value| !empty(value))
    };
    let script = match part("script") {
        None => String::new(),
        Some(Value::String(script)) => {
            let (script, removed) = clean_code(script);
            if removed {
                report.review(
                    "Install script changed",
                    "Removed characters that hide or reorder text. Read the script.",
                    "install",
                );
            }
            script
        }
        Some(_) => return refuse("The egg's install script is not text."),
    };
    if script.trim().is_empty() {
        report.converted("Install", "The egg has no install script.", "install");
        return Ok(Install {
            image: images.default_image().to_owned(),
            entrypoint: "sh".into(),
            script: String::new(),
            timeout: INSTALL_TIMEOUT,
            root: false,
        });
    }
    let Some(mut image) = part("container").and_then(image_name) else {
        return refuse("The egg's install script has no image to run in.");
    };
    let replaced = installer::replaces(&image);
    if replaced {
        let original = std::mem::replace(&mut image, installer::image());
        report.converted(
            "Install image",
            format!(
                "{image} is used in place of {original}. It holds the common packages, so that a \
                 script can ask for them without root."
            ),
            "install.image",
        );
    }
    let entrypoint = part("entrypoint").and_then(Value::as_str);
    if entrypoint.is_some_and(|text| clean_code(text).1) {
        report.review(
            "Install script changed",
            "Removed characters that hide or reorder text from the program that runs the script.",
            "install",
        );
    }
    let entrypoint = entrypoint
        .map(|text| line(text, 255))
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "bash".into());
    report.converted(
        "Install script",
        format!("Runs with {entrypoint} in {image}, for at most 30 minutes."),
        "install",
    );
    let needs_root = if replaced {
        installer::needs_root(&script)
    } else {
        let managers = mentions(&script, &["apt", "apt-get", "apk", "dnf", "yum"]);
        (!managers.is_empty()).then(|| {
            format!(
                "The script uses {}. Installing system packages needs root, which an import never \
                 turns on.",
                managers.join(", ")
            )
        })
    };
    if let Some(detail) = needs_root {
        report.review("May need root", detail, "install.root");
    }
    let downloads = mentions(
        &script,
        &["curl", "wget", "git", "steamcmd", "steamcmd_linux"],
    );
    if !downloads.is_empty() || script.contains("://") || script.contains("steamcmd") {
        report.review(
            "Read the install script",
            "It downloads files. Check where they come from before using the template.",
            "install",
        );
    }
    Ok(Install {
        image,
        entrypoint,
        script,
        timeout: INSTALL_TIMEOUT,
        root: false,
    })
}

fn capabilities(
    egg: &Map<String, Value>,
    name: &str,
    startup: &str,
    script: &str,
    report: &mut Report,
) -> Vec<String> {
    let name = name.to_ascii_lowercase();
    let script = script.to_ascii_lowercase();
    let has = |text: &str, words: &[&str]| words.iter().any(|word| text.contains(word));
    let eula = egg
        .get("features")
        .and_then(Value::as_array)
        .is_some_and(|list| list.iter().any(|f| f == "eula"));
    let java = startup.split_whitespace().any(|word| word == "java");
    let mut found = Vec::new();
    let minecraft = java
        && (eula
            || has(&name, &["minecraft", "bungeecord", "velocity", "waterfall"])
            || has(&script, &["mojang", "papermc", "minecraft"]));
    if minecraft {
        found.push("minecraft-java");
        if has(
            &name,
            &[
                "paper",
                "spigot",
                "bukkit",
                "purpur",
                "folia",
                "bungee",
                "waterfall",
                "velocity",
            ],
        ) {
            found.push("plugins");
        }
        if has(&name, &["forge", "fabric", "quilt"]) {
            found.push("mods");
        }
    }
    if script.contains("steamcmd") {
        found.push("steamcmd");
    }
    // Rust, the game, whose plugins uMod has: Steam's app 258550, or its program.
    let app = |text: &str| {
        text.split(|c: char| !c.is_ascii_digit())
            .any(|number| number == "258550")
    };
    let app_variable = egg
        .get("variables")
        .and_then(Value::as_array)
        .is_some_and(|variables| {
            variables.iter().any(|variable| {
                let text = |key: &str| variable.get(key).and_then(scalar).unwrap_or_default();
                text("env_variable").contains("APPID") && app(&text("default_value"))
            })
        });
    if app_variable
        || (script.contains("app_update") && app(&script))
        || startup.contains("RustDedicated")
    {
        found.push("rust");
    }
    // How live player lists ask the game, where the program that is started says which it is.
    let startup = startup.to_ascii_lowercase();
    if startup.contains("bedrock_server") || has(&name, &["pocketmine", "nukkit"]) {
        found.push("query-bedrock");
    }
    if has(&startup, &["srcds_run", "srcds_linux", "./srcds"]) {
        found.push("query-source");
    }
    if has(&startup, &["fxserver", "cfx-server"]) {
        found.push("query-fivem");
    }
    if !found.is_empty() {
        report.review(
            "Capabilities",
            format!(
                "Suggested from the egg: {}. Confirm them.",
                found.join(", ")
            ),
            "capabilities",
        );
    }
    found.into_iter().map(str::to_owned).collect()
}

/// Accounts for what the template has no place for.
fn leftovers(egg: &Map<String, Value>, report: &mut Report) {
    let given = |key: &str| egg.get(key).filter(|value| !empty(value));
    if let Some(author) = given("author").and_then(scalar) {
        report.dropped(
            "Author",
            format!(
                "Templates have no author. The egg names {}.",
                line(&author, 200)
            ),
        );
    }
    if let Some(features) = given("features") {
        let mut others = features.clone();
        if let Some(list) = others.as_array_mut() {
            list.retain(|feature| feature != "eula");
        }
        if !empty(&others) {
            report.dropped(
                "Features",
                format!("Panel features have no equivalent: {others}"),
            );
        }
    }
    for (key, title, detail) in [
        (
            "file_denylist",
            "Denied files",
            "Files cannot be locked by a template.",
        ),
        ("tags", "Tags", "Templates have no tags."),
        (
            "icon",
            "Icon",
            "Templates use two letters instead of a picture.",
        ),
    ] {
        if given(key).is_some() {
            report.dropped(title, detail);
        }
    }
    if egg
        .get("meta")
        .and_then(|meta| meta.get("update_url"))
        .is_some_and(|url| !empty(url))
    {
        report.dropped("Update address", "A template does not update itself.");
    }
    let settings = egg.get("config").and_then(Value::as_object);
    if nested(settings, "logs").map_or(true, |logs| !empty(&logs)) {
        report.dropped("Log settings", "config.logs has no effect here.");
    }
    let variables = egg
        .get("variables")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if variables
        .iter()
        .any(|v| v.get("field_type").is_some_and(|t| !empty(t)))
    {
        report.dropped("Field types", "A variable's rules decide how it is shown.");
    }
    if ["_comment", "exported_at", "uuid"]
        .iter()
        .any(|key| given(key).is_some())
    {
        report.dropped(
            "Export details",
            "Comments, dates and IDs of the export are not kept.",
        );
    }

    let mut unknown: Vec<String> = Vec::new();
    let mut check = |place: &str, value: Option<&Value>, known: &[&str]| {
        for (key, value) in value.and_then(Value::as_object).into_iter().flatten() {
            if !known.contains(&key.as_str()) && !empty(value) {
                let path = line(&format!("{place}{key}"), 64);
                if !unknown.contains(&path) && unknown.len() <= 20 {
                    unknown.push(path);
                }
            }
        }
    };
    let whole = Value::Object(egg.clone());
    check(
        "",
        Some(&whole),
        &[
            "_comment",
            "meta",
            "exported_at",
            "uuid",
            "name",
            "author",
            "description",
            "features",
            "docker_images",
            "images",
            "image",
            "file_denylist",
            "startup",
            "config",
            "scripts",
            "variables",
            "tags",
            "icon",
            "privileged",
            "script_is_privileged",
        ],
    );
    check("meta.", egg.get("meta"), &["version", "update_url"]);
    check(
        "config.",
        egg.get("config"),
        &["files", "startup", "logs", "stop"],
    );
    check("scripts.", egg.get("scripts"), &["installation"]);
    check(
        "scripts.installation.",
        egg.get("scripts").and_then(|s| s.get("installation")),
        &[
            "script",
            "container",
            "entrypoint",
            "privileged",
            "script_is_privileged",
        ],
    );
    for variable in variables {
        check(
            "variables.",
            Some(variable),
            &[
                "name",
                "description",
                "env_variable",
                "default_value",
                "user_viewable",
                "user_editable",
                "rules",
                "field_type",
                "sort",
            ],
        );
    }
    if !unknown.is_empty() {
        let more = if unknown.len() > 20 { " and more" } else { "" };
        unknown.truncate(20);
        report.dropped(
            "Unknown fields",
            format!("Not part of the egg format: {}{more}.", unknown.join(", ")),
        );
    }
}

#[cfg(test)]
mod tests;
