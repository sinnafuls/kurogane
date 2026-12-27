//! Filling a template in for one server.

use std::collections::BTreeMap;

use crate::{Rules, Template, Variable};

/// What the panel knows about the server.
pub struct ServerValues<'a> {
    pub memory_bytes: u64,
    pub ip: &'a str,
    pub port: u16,
}

/// A template with nothing left to fill in.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub startup: String,
    pub environment: BTreeMap<String, String>,
    /// In the order of the template's `config_files`.
    pub config_values: Vec<BTreeMap<String, String>>,
}

/// What is wrong with the value given for one variable.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VariableError {
    pub key: String,
    /// A sentence to show beside the field.
    pub message: String,
}

impl Variable {
    /// Checks a value against the rules.
    pub fn check(&self, value: &str) -> Result<(), String> {
        // A line break could add lines to config files and commands.
        if value.chars().any(char::is_control) {
            return Err("Use one line without control characters.".into());
        }
        match self.rules {
            Rules::String { min, max } => {
                let length = value.chars().count();
                if length < min {
                    Err(if min == 1 {
                        "This cannot be empty.".into()
                    } else {
                        format!("Use at least {min} characters.")
                    })
                } else if length > max {
                    Err(format!("Use at most {max} characters."))
                } else {
                    Ok(())
                }
            }
            Rules::Integer { min, max } => match value.parse::<i64>() {
                Ok(number) if (min..=max).contains(&number) => Ok(()),
                _ => Err(format!("Use a whole number from {min} to {max}.")),
            },
            Rules::Boolean { must_be_true } => match value {
                "true" => Ok(()),
                "false" if must_be_true => Err("You have to accept this.".into()),
                "false" => Ok(()),
                _ => Err("Use true or false.".into()),
            },
        }
    }
}

impl Template {
    /// The value of every variable: the one given, or else the default. All of them are
    /// checked, defaults too, so terms that must be accepted cannot be passed over.
    pub fn variable_values(
        &self,
        given: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, String>, Vec<VariableError>> {
        let mut errors: Vec<VariableError> = given
            .keys()
            .filter(|key| !self.variables.iter().any(|v| v.key == **key))
            .map(|key| VariableError {
                key: key.clone(),
                message: "This template has no such variable.".into(),
            })
            .collect();
        let mut values = BTreeMap::new();
        for variable in &self.variables {
            let value = given.get(&variable.key).unwrap_or(&variable.default);
            if let Err(message) = variable.check(value) {
                errors.push(VariableError {
                    key: variable.key.clone(),
                    message,
                });
            }
            values.insert(variable.key.clone(), value.clone());
        }
        if errors.is_empty() {
            Ok(values)
        } else {
            Err(errors)
        }
    }

    /// Fills in the placeholders. `variables` comes from [`Template::variable_values`].
    #[must_use]
    pub fn resolve(
        &self,
        variables: &BTreeMap<String, String>,
        server: &ServerValues<'_>,
    ) -> Resolved {
        let mut environment = variables.clone();
        environment.insert(
            "SERVER_MEMORY".into(),
            (server.memory_bytes / (1024 * 1024)).to_string(),
        );
        environment.insert("SERVER_IP".into(), server.ip.into());
        environment.insert("SERVER_PORT".into(), server.port.to_string());
        let config_values = self
            .config_files
            .iter()
            .map(|file| {
                file.set
                    .iter()
                    .map(|(key, value)| (key.clone(), fill(value, &environment)))
                    .collect()
            })
            .collect();
        Resolved {
            startup: fill(&self.startup, &environment),
            environment,
            config_values,
        }
    }
}

/// The names between `{{` and `}}`.
pub(crate) fn placeholders(text: &str) -> impl Iterator<Item = &str> {
    text.split("{{")
        .skip(1)
        .filter_map(|rest| rest.split_once("}}"))
        .map(|(name, _)| name.trim())
}

/// Replaces placeholders in one pass, so a value that looks like one stays as it is.
fn fill(text: &str, values: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("{{") {
        out.push_str(before);
        match after.split_once("}}") {
            Some((name, tail)) if values.contains_key(name.trim()) => {
                out.push_str(&values[name.trim()]);
                rest = tail;
            }
            _ => {
                out.push_str("{{");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{ServerValues, fill};
    use crate::{BUNDLED, Template};

    fn paper() -> Template {
        BUNDLED[0].template().expect("valid")
    }

    fn given(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).into(), (*value).into()))
            .collect()
    }

    #[test]
    fn the_eula_has_to_be_accepted() {
        let refused = paper().variable_values(&given(&[])).expect_err("refused");
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].key, "EULA");
        assert!(paper().variable_values(&given(&[("EULA", "true")])).is_ok());
    }

    #[test]
    fn bad_values_and_unknown_variables_are_each_reported() {
        let refused = paper()
            .variable_values(&given(&[
                ("EULA", "yes"),
                ("MINECRAFT_VERSION", "1.21\nop=me"),
                ("OTHER", "x"),
            ]))
            .expect_err("refused");
        let mut keys: Vec<_> = refused.iter().map(|e| e.key.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["EULA", "MINECRAFT_VERSION", "OTHER"]);
    }

    #[test]
    fn fills_in_the_startup_command_environment_and_config() {
        let template = paper();
        let values = template
            .variable_values(&given(&[("EULA", "true")]))
            .expect("valid");
        let server = ServerValues {
            memory_bytes: 2 * 1024 * 1024 * 1024,
            ip: "0.0.0.0",
            port: 25570,
        };
        let resolved = template.resolve(&values, &server);
        assert_eq!(resolved.environment["SERVER_MEMORY"], "2048");
        assert_eq!(resolved.environment["MINECRAFT_VERSION"], "26.3");
        assert!(!resolved.startup.contains("{{"));
        assert_eq!(resolved.config_values[0]["eula"], "true");
        assert_eq!(resolved.config_values[1]["server-port"], "25570");
    }

    #[test]
    fn a_value_is_never_filled_in_again() {
        let values = given(&[("A", "{{B}}"), ("B", "secret")]);
        assert_eq!(
            fill("{{A}} {{ B }} {{C}} {{", &values),
            "{{B}} secret {{C}} {{"
        );
    }
}
