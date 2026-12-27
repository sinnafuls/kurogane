//! How to install, configure, start and stop one kind of server.

mod bundled;
mod resolve;
mod seconds;

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

pub use bundled::{BUNDLED, Bundled};
pub use resolve::{Resolved, ServerValues, VariableError};
pub use seconds::Seconds;

/// Placeholders the panel fills in, besides the template's own variables.
pub const BUILT_IN: [&str; 3] = ["SERVER_MEMORY", "SERVER_IP", "SERVER_PORT"];

#[derive(Debug, thiserror::Error)]
pub enum TemplateError {
    #[error("this is not a template: {0}")]
    Syntax(String),
    #[error("{0}")]
    Invalid(String),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Schema {
    #[serde(rename = "kurogane/v1")]
    V1,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub schema: Schema,
    pub name: String,
    /// Two letters for the template's element tile.
    pub symbol: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Image by label. The first one written is the default.
    pub images: Images,
    pub startup: String,
    /// Absent means the server is ready as soon as it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<Ready>,
    pub stop: Stop,
    pub install: Install,
    #[serde(default)]
    pub variables: Vec<Variable>,
    #[serde(default)]
    pub config_files: Vec<ConfigFile>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Ready {
    pub contains: String,
}

/// Exactly one of `command` and `signal` is set.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stop {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<Signal>,
    /// Then SIGKILL.
    pub timeout: Seconds,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Signal {
    #[serde(rename = "SIGINT")]
    Int,
    #[serde(rename = "SIGTERM")]
    Term,
    #[serde(rename = "SIGQUIT")]
    Quit,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    pub image: String,
    pub entrypoint: String,
    /// The script's text. In a file it is a path beside the template.
    pub script: String,
    pub timeout: Seconds,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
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
    pub rules: Rules,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Rules {
    String {
        /// Characters.
        #[serde(default)]
        min: usize,
        max: usize,
    },
    Integer {
        min: i64,
        max: i64,
    },
    /// `true` or `false`.
    Boolean {
        /// For terms that have to be accepted.
        #[serde(default)]
        must_be_true: bool,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    /// Relative to the server's root directory.
    pub path: String,
    pub parser: Parser,
    pub set: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Parser {
    Properties,
}

/// Labels and images in the order written, which JSONB objects would lose.
#[derive(Clone, Debug, PartialEq)]
pub struct Images(pub Vec<(String, String)>);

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

    fn check(&self) -> Result<(), TemplateError> {
        let invalid = |text: String| Err(TemplateError::Invalid(text));
        if self.symbol.chars().count() != 2 {
            return invalid("symbol must be two letters".into());
        }
        if self.images.0.is_empty() {
            return invalid("images must name at least one image".into());
        }
        if self.stop.command.is_some() == self.stop.signal.is_some() {
            return invalid("stop needs either a command or a signal".into());
        }
        let mut keys: HashSet<&str> = BUILT_IN.into();
        for variable in &self.variables {
            let key = variable.key.as_str();
            let named_well = key.starts_with(|c: char| c.is_ascii_uppercase())
                && key
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
            if !named_well {
                return invalid(format!("variable {key} must be named like SERVER_JAR"));
            }
            if key == "STARTUP" || !keys.insert(key) {
                return invalid(format!("variable {key} is already defined"));
            }
        }
        let texts = self
            .config_files
            .iter()
            .flat_map(|file| file.set.values())
            .chain([&self.startup]);
        for text in texts {
            for name in resolve::placeholders(text) {
                if !keys.contains(name) {
                    return invalid(format!("{{{{{name}}}}} is not a variable"));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{BUNDLED, Template};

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
        assert!(read(&variable("GOOD_1")).is_ok());
        for bad in [
            variable("SERVER_PORT"),
            variable("STARTUP"),
            variable("lower"),
            MINIMAL.replace("SERVER_PORT", "NOTHING"),
            MINIMAL.replace("./i.sh", "../../etc/passwd"),
            MINIMAL.replace("signal: SIGINT, ", ""),
            MINIMAL.replace("signal: SIGINT", "signal: SIGINT, command: stop"),
            MINIMAL.replace("symbol: Te", "symbol: Test"),
            MINIMAL.replace("{ Zulu: z:1, Alpha: a:1 }", "{}"),
            MINIMAL.replace("kurogane/v1", "kurogane/v2"),
            format!("{MINIMAL}privileged: true"),
        ] {
            assert!(read(&bad).is_err(), "{bad}");
        }
    }
}
