//! How to install, configure, start and stop one kind of server.

mod bundled;
mod catalogue;
mod config_value;
mod document;
pub mod egg;
mod resolve;
mod seconds;

use std::collections::{BTreeMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use bundled::{BUNDLED, Bundled};
pub use catalogue::{CATALOGUE, Entry};
pub use config_value::ConfigValue;
pub use resolve::{Resolved, ServerValues, VariableError, check_total};
pub use seconds::Seconds;

/// Placeholders the panel fills in, besides the template's own variables.
pub const BUILT_IN: [&str; 3] = ["SERVER_MEMORY", "SERVER_IP", "SERVER_PORT"];
/// Set by the daemon in every container, so no variable may have these names.
const RESERVED: [&str; 2] = ["STARTUP", "HOME"];
/// Characters in a rule's pattern, and the memory it may take once compiled.
const MAX_PATTERN_CHARS: usize = 512;
const MAX_PATTERN_BYTES: usize = 1 << 20;
/// How much one template may hold. Every pattern in it is compiled whenever it is read.
pub(crate) const MAX_NAME_CHARS: usize = 100;
pub const MAX_VARIABLES: usize = 256;
pub(crate) const MAX_CONFIG_FILES: usize = 64;
const MAX_KEY_CHARS: usize = 128;
// What a node accepts: keys in all config files together, and the bytes of one key or value.
const MAX_CONFIG_KEYS: usize = 1024;
const MAX_CONFIG_KEY_BYTES: usize = 2048;
pub(crate) const MAX_CONFIG_VALUE_BYTES: usize = 64 * 1024;
/// All keys and filled values together, so that a node can still take the message they are in.
pub(crate) const MAX_CONFIG_BYTES: usize = 1536 * 1024;
// Below what a node accepts: 128 KiB for one variable or the startup command, 512 KiB together.
const MAX_STARTUP_BYTES: usize = 32 * 1024;
pub(crate) const MAX_VALUE_BYTES: usize = 32 * 1024;
pub(crate) const MAX_VALUES_BYTES: usize = 384 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum TemplateError {
    #[error("this is not a template: {0}")]
    Syntax(String),
    #[error("{0}")]
    Invalid(String),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub enum Schema {
    #[serde(rename = "kurogane/v1")]
    V1,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub schema: Schema,
    #[schemars(length(min = 1, max = 100))]
    pub name: String,
    /// Two letters for the template's element tile.
    #[schemars(length(min = 2, max = 2))]
    pub symbol: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Image by label. The first one written is the default.
    pub images: Images,
    /// Goes to the container as written. Its image's entrypoint turns `{{NAME}}` into `${NAME}`,
    /// so that the shell never reads a variable's value as part of the command.
    pub startup: String,
    /// Absent means the server is ready as soon as it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<Ready>,
    pub stop: Stop,
    pub install: Install,
    #[serde(default)]
    #[schemars(length(max = 256))]
    pub variables: Vec<Variable>,
    #[serde(default)]
    #[schemars(length(max = 64))]
    pub config_files: Vec<ConfigFile>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Ready {
    /// Ready when a line contains any of these. A file may have one text instead of a list.
    #[serde(deserialize_with = "one_or_more")]
    #[schemars(with = "Texts")]
    pub contains: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum Texts {
    One(String),
    More(Vec<String>),
}

fn one_or_more<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Vec<String>, D::Error> {
    Ok(match Texts::deserialize(from)? {
        Texts::One(text) => vec![text],
        Texts::More(texts) => texts,
    })
}

/// Exactly one of `command` and `signal` is set.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[schemars(extend("oneOf" = [{ "required": ["command"] }, { "required": ["signal"] }]))]
pub struct Stop {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<Signal>,
    /// Then SIGKILL.
    pub timeout: Seconds,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub enum Signal {
    #[serde(rename = "SIGINT")]
    Int,
    #[serde(rename = "SIGTERM")]
    Term,
    #[serde(rename = "SIGQUIT")]
    Quit,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    pub image: String,
    pub entrypoint: String,
    /// The script's text. In a file it is a path beside the template.
    pub script: String,
    pub timeout: Seconds,
    /// Runs the script as root, for ones that install system packages. The server never is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub root: bool,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Variable {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub default: String,
    /// Whether people other than admins may change it.
    #[serde(default)]
    pub editable: bool,
    /// Whether only admins see it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Whether it may be empty, whatever the rules say.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    pub rules: Rules,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Rules {
    String {
        /// Characters.
        #[serde(default)]
        min: usize,
        max: usize,
        /// A regular expression that has to match somewhere in the value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern: Option<String>,
    },
    Integer {
        min: i64,
        max: i64,
    },
    /// With or without decimals.
    Number {
        min: f64,
        max: f64,
    },
    /// `true` or `false`.
    Boolean {
        /// For terms that have to be accepted.
        #[serde(default)]
        must_be_true: bool,
        /// Written `1` and `0` instead.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        digits: bool,
    },
    Choice {
        options: Vec<String>,
    },
}

impl Rules {
    fn check(&self) -> Result<(), String> {
        match self {
            Self::String { min, max, pattern } => {
                if min > max {
                    return Err("min is above max".into());
                }
                pattern.as_deref().map_or(Ok(()), |p| regex(p).map(|_| ()))
            }
            Self::Integer { min, max } if min > max => Err("min is above max".into()),
            // JSON cannot hold the others.
            Self::Number { min, max } if !min.is_finite() || !max.is_finite() => {
                Err("min and max must be numbers".into())
            }
            Self::Number { min, max } if min > max => Err("min is above max".into()),
            Self::Choice { options } if options.is_empty() => Err("options is empty".into()),
            _ => Ok(()),
        }
    }
}

fn names_an_image(image: &str) -> bool {
    !image.starts_with('-') && image.chars().all(|c| c.is_ascii_graphic()) && !image.is_empty()
}

/// Compiles a pattern. It comes from a template, so its size is bounded.
fn regex(pattern: &str) -> Result<regex::Regex, String> {
    if pattern.chars().count() > MAX_PATTERN_CHARS {
        return Err("the pattern is too long".into());
    }
    regex::RegexBuilder::new(pattern)
        .size_limit(MAX_PATTERN_BYTES)
        .build()
        .map_err(|_| "the pattern is not a regular expression that can be used".into())
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    /// Relative to the server's root directory.
    pub path: String,
    pub parser: Parser,
    /// Value by key. What a key is depends on the parser.
    pub set: BTreeMap<String, ConfigValue>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Parser {
    Properties,
    /// Keys are paths such as `listeners[0].port`.
    Yaml,
    Json,
    /// Keys are paths from the root element, such as `Settings.Port`.
    Xml,
    /// Keys are `section.key`, or `[section.with.dots].key`, or `key` above any section.
    Ini,
    /// A line that begins with the key is replaced by the value, whole.
    File,
}

/// Labels and images in the order written, which JSONB objects would lose.
#[derive(Clone, Debug, PartialEq)]
pub struct Images(pub Vec<(String, String)>);

/// A file writes them as a mapping, not as the list of pairs that is stored.
impl JsonSchema for Images {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Images".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "Image by label. The first one written is the default.",
            "type": "object",
            "minProperties": 1,
            "additionalProperties": { "type": "string", "minLength": 1 }
        })
    }
}

impl Images {
    #[must_use]
    pub fn default_image(&self) -> &str {
        self.0.first().map_or("", |(_, image)| image)
    }

    #[must_use]
    pub fn contains(&self, image: &str) -> bool {
        self.0.iter().any(|(_, known)| known == image)
    }
}

impl Serialize for Images {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Images {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Images;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("images by label")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Images, A::Error> {
                let mut images = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    images.push(entry);
                }
                Ok(Images(images))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Images, A::Error> {
                let mut images = Vec::new();
                while let Some(entry) = seq.next_element()? {
                    images.push(entry);
                }
                Ok(Images(images))
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

impl Template {
    /// Reads a template file. `file` gives the text of a file beside it, by the path written.
    pub fn from_yaml(
        yaml: &str,
        file: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, TemplateError> {
        let mut template: Self =
            serde_saphyr::from_str(yaml).map_err(|e| TemplateError::Syntax(e.to_string()))?;
        template.install.script = file(&template.install.script).ok_or_else(|| {
            TemplateError::Invalid(format!("{} does not exist", template.install.script))
        })?;
        template.check()?;
        Ok(template)
    }

    /// Whether `command` can start servers of this template, and if not, why.
    pub fn check_startup(&self, command: &str) -> Result<(), String> {
        if command.trim().is_empty() {
            return Err("startup is empty".into());
        }
        if command.contains('\0') {
            return Err("startup has a character that cannot be used".into());
        }
        if command.len() > MAX_STARTUP_BYTES {
            return Err(format!("startup may be at most {MAX_STARTUP_BYTES} bytes"));
        }
        resolve::placeholders(command)
            .find(|name| !self.knows(name))
            .map_or(Ok(()), |name| {
                Err(format!("{{{{{name}}}}} is not a variable"))
            })
    }

    fn knows(&self, name: &str) -> bool {
        BUILT_IN.contains(&name) || self.variables.iter().any(|v| v.key == name)
    }

    fn check(&self) -> Result<(), TemplateError> {
        let invalid = |text: String| Err(TemplateError::Invalid(text));
        if self.name.trim().is_empty()
            || self.name.chars().count() > MAX_NAME_CHARS
            || self.name.chars().any(char::is_control)
        {
            return invalid(format!(
                "name must be one line of at most {MAX_NAME_CHARS} characters"
            ));
        }
        if self.symbol.chars().count() != 2 || !self.symbol.chars().all(char::is_alphanumeric) {
            return invalid("symbol must be two letters".into());
        }
        if self.images.0.is_empty() {
            return invalid("images must name at least one image".into());
        }
        let mut labels = HashSet::new();
        for (label, image) in &self.images.0 {
            if label.is_empty() || image.is_empty() {
                return invalid("images must have a label and a name each".into());
            }
            if !labels.insert(label) {
                return invalid(format!("images has two labelled {label:?}"));
            }
            if !names_an_image(image) {
                return invalid(format!("{image:?} is not the name of an image"));
            }
        }
        if !names_an_image(&self.install.image) {
            return invalid(format!(
                "{:?} is not the name of an image",
                self.install.image
            ));
        }
        if self.install.entrypoint.is_empty() || self.install.entrypoint.contains('\0') {
            return invalid("install.entrypoint must name a program".into());
        }
        if let Some(command) = &self.stop.command
            && command.contains(['\n', '\r'])
        {
            return invalid("stop.command must be one line".into());
        }
        if self.variables.len() > MAX_VARIABLES {
            return invalid(format!("there may be at most {MAX_VARIABLES} variables"));
        }
        if self.config_files.len() > MAX_CONFIG_FILES {
            return invalid(format!(
                "there may be at most {MAX_CONFIG_FILES} config files"
            ));
        }
        if self.stop.command.is_some() == self.stop.signal.is_some() {
            return invalid("stop needs either a command or a signal".into());
        }
        if let Some(ready) = &self.ready
            && (ready.contains.is_empty() || ready.contains.iter().any(String::is_empty))
        {
            return invalid("ready.contains must have a text to look for".into());
        }
        let mut keys: HashSet<&str> = BUILT_IN.into_iter().chain(RESERVED).collect();
        for variable in &self.variables {
            let key = variable.key.as_str();
            let named_well = key.starts_with(|c: char| c.is_ascii_uppercase())
                && key
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
            if key.len() > MAX_KEY_CHARS {
                return invalid(format!(
                    "a variable's key may be at most {MAX_KEY_CHARS} characters"
                ));
            }
            if !named_well {
                return invalid(format!("variable {key} must be named like SERVER_JAR"));
            }
            if !keys.insert(key) {
                return invalid(format!("variable {key} is already defined"));
            }
            if let Err(problem) = variable.rules.check() {
                return invalid(format!("the rules of {key}: {problem}"));
            }
        }
        let keys: usize = self.config_files.iter().map(|file| file.set.len()).sum();
        if keys > MAX_CONFIG_KEYS {
            return invalid(format!(
                "config files may set at most {MAX_CONFIG_KEYS} keys together"
            ));
        }
        for file in &self.config_files {
            if file.set.iter().any(|(key, value)| {
                key.len() > MAX_CONFIG_KEY_BYTES
                    || value
                        .text()
                        .is_some_and(|text| text.len() > MAX_CONFIG_VALUE_BYTES)
            }) {
                return invalid(format!(
                    "a config file key may be at most {MAX_CONFIG_KEY_BYTES} bytes and its value \
                     {MAX_CONFIG_VALUE_BYTES}"
                ));
            }
            let inside = !file.path.contains('\0')
                && file
                    .path
                    .split('/')
                    .all(|part| !matches!(part, "" | "." | ".."));
            if !inside {
                return invalid(format!(
                    "{:?} is not a path inside the server's directory",
                    file.path
                ));
            }
            for name in file
                .set
                .values()
                .filter_map(ConfigValue::text)
                .flat_map(resolve::placeholders)
            {
                if !self.knows(name) {
                    return invalid(format!("{{{{{name}}}}} is not a variable"));
                }
            }
        }
        self.check_startup(&self.startup)
            .map_err(TemplateError::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::{BUNDLED, ConfigValue, Template};

    const MINIMAL: &str = "
schema: kurogane/v1
name: Test
symbol: Te
images: { Zulu: z:1, Alpha: a:1 }
startup: run {{SERVER_PORT}}
stop: { signal: SIGINT, timeout: 5s }
install: { image: a:1, entrypoint: sh, script: ./i.sh, timeout: 1m }
";

    fn read(yaml: &str) -> Result<Template, String> {
        Template::from_yaml(yaml, |path| (path == "./i.sh").then(|| "true".into()))
            .map_err(|e| e.to_string())
    }

    #[test]
    fn every_bundled_template_is_valid_and_survives_json() {
        for bundled in BUNDLED {
            let template = bundled.template().expect(bundled.slug);
            assert!(template.install.script.starts_with("#!"));
            let json = serde_json::to_value(&template).expect("serialises");
            let back: Template = serde_json::from_value(json).expect("reads back");
            assert_eq!(back, template);
        }
    }

    #[test]
    fn the_first_image_written_is_the_default() {
        let template = read(MINIMAL).expect("valid");
        assert_eq!(template.images.default_image(), "z:1");
        assert!(template.images.contains("a:1") && !template.images.contains("b:1"));
        assert_eq!(template.install.script, "true");
        assert_eq!(template.install.timeout.0, 60);
    }

    #[test]
    fn mistakes_are_refused() {
        let variable = |key: &str| {
            format!(
                "{MINIMAL}variables: [{{ key: {key}, label: L, default: '', \
                 rules: {{ type: string, max: 5 }} }}]"
            )
        };
        let config = |path: &str, value: &str| {
            format!(
                "{MINIMAL}config_files: [{{ path: {path}, parser: ini, set: {{ a: '{value}' }} }}]"
            )
        };
        let rules = |rules: &str| {
            format!(
                "{MINIMAL}variables: [{{ key: A, label: L, default: '', rules: {{ {rules} }} }}]"
            )
        };
        assert!(read(&variable("GOOD_1")).is_ok());
        assert!(read(&config("a/b.ini", "{{SERVER_PORT}}")).is_ok());
        assert!(read(&rules("type: string, max: 5, pattern: '^a$'")).is_ok());
        for bad in [
            variable("SERVER_PORT"),
            variable("STARTUP"),
            variable("HOME"),
            variable("lower"),
            MINIMAL.replace("SERVER_PORT", "NOTHING"),
            MINIMAL.replace("./i.sh", "../../etc/passwd"),
            MINIMAL.replace("signal: SIGINT, ", ""),
            MINIMAL.replace("signal: SIGINT", "signal: SIGINT, command: stop"),
            MINIMAL.replace("symbol: Te", "symbol: Test"),
            MINIMAL.replace("Zulu: z:1", "Zulu: 'z 1'"),
            MINIMAL.replace("image: a:1", "image: -v"),
            MINIMAL.replace("entrypoint: sh", "entrypoint: ''"),
            MINIMAL.replace("signal: SIGINT", "command: \"stop\\nop me\""),
            MINIMAL.replace("run ", &"x".repeat(32 * 1024)),
            variable(&"K".repeat(129)),
            MINIMAL.replace("{ Zulu: z:1, Alpha: a:1 }", "{}"),
            MINIMAL.replace("kurogane/v1", "kurogane/v2"),
            MINIMAL.replace("run {{SERVER_PORT}}", "''"),
            format!("{MINIMAL}privileged: true"),
            format!("{MINIMAL}ready: {{ contains: [] }}"),
            config("../x", "{{SERVER_PORT}}"),
            config("/etc/x", "{{SERVER_PORT}}"),
            config("x", "{{NOTHING}}"),
            rules("type: string, min: 5, max: 4"),
            rules("type: string, max: 5, pattern: '('"),
            // Small to write, huge once compiled.
            rules("type: string, max: 5, pattern: '((a{1000}){1000}){1000}'"),
            rules("type: number, min: .nan, max: 1"),
            rules("type: choice, options: []"),
        ] {
            assert!(read(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn values_keep_their_kind() {
        let template = read(&format!(
            "{MINIMAL}ready: {{ contains: Done }}
config_files:
  - path: a.json
    parser: json
    set: {{ yes: true, word: 'true', port: 25565, filled: '{{{{SERVER_PORT}}}}' }}
"
        ))
        .expect("valid");
        assert_eq!(template.ready.as_ref().expect("ready").contains, ["Done"]);
        let set = &template.config_files[0].set;
        assert_eq!(set["yes"], ConfigValue::Boolean(true));
        assert_eq!(set["word"], ConfigValue::Text("true".into()));
        assert_eq!(set["port"], ConfigValue::Text("25565".into()));
        let json = serde_json::to_string(&template).expect("serialises");
        assert_eq!(
            serde_json::from_str::<Template>(&json).expect("reads back"),
            template
        );
    }
}
