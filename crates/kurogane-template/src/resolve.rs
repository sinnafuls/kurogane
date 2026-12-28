//! Filling a template in for one server.

use std::collections::BTreeMap;

use crate::{ConfigValue, Rules, Template, Variable};

/// What the panel knows about the server.
pub struct ServerValues<'a> {
    pub memory_bytes: u64,
    pub ip: &'a str,
    pub port: u16,
}

/// What a template comes to for one server. The startup command is not here, because it is never
/// filled in.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub environment: BTreeMap<String, String>,
    /// In the order of the template's `config_files`.
    pub config_values: Vec<BTreeMap<String, ConfigValue>>,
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
        if value.len() > crate::MAX_VALUE_BYTES {
            return Err("This is too long.".into());
        }
        if self.optional && value.is_empty() {
            return Ok(());
        }
        match &self.rules {
            Rules::String { min, max, pattern } => {
                let length = value.chars().count();
                if length < *min {
                    Err(if *min == 1 {
                        "This cannot be empty.".into()
                    } else {
                        format!("Use at least {min} characters.")
                    })
                } else if length > *max {
                    Err(format!("Use at most {max} characters."))
                } else if let Some(pattern) = pattern
                    && !crate::regex(pattern)?.is_match(value)
                {
                    Err("This is not in the form that the template asks for.".into())
                } else {
                    Ok(())
                }
            }
            Rules::Integer { min, max } => match value.parse::<i64>() {
                Ok(number) if (*min..=*max).contains(&number) => Ok(()),
                _ => Err(format!("Use a whole number from {min} to {max}.")),
            },
            Rules::Number { min, max } => match value.parse::<f64>() {
                Ok(number) if (*min..=*max).contains(&number) => Ok(()),
                _ => Err(format!("Use a number from {min} to {max}.")),
            },
            Rules::Boolean {
                must_be_true,
                digits,
            } => {
                let (yes, no) = if *digits {
                    ("1", "0")
                } else {
                    ("true", "false")
                };
                if value == no && *must_be_true {
                    Err("You have to accept this.".into())
                } else if value == yes || value == no {
                    Ok(())
                } else {
                    Err(format!("Use {yes} or {no}."))
                }
            }
            Rules::Choice { options } => {
                if options.iter().any(|option| option == value) {
                    Ok(())
                } else {
                    Err("Choose one of the options.".into())
                }
            }
        }
    }
}

/// Refuses values that are each allowed but too much for a container together.
pub fn check_total(values: &BTreeMap<String, String>) -> Result<(), VariableError> {
    let size = |(key, value): &(&String, &String)| key.len() + value.len() + 2;
    let total: usize = values.iter().map(|pair| size(&pair)).sum();
    match values.iter().max_by_key(size) {
        Some((key, _)) if total > crate::MAX_VALUES_BYTES => Err(VariableError {
            key: key.clone(),
            message: "All values together are too long. Shorten this one.".into(),
        }),
        _ => Ok(()),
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
        errors.extend(check_total(&values).err());
        if errors.is_empty() {
            Ok(values)
        } else {
            Err(errors)
        }
    }

    /// Fills in the config files. `variables` comes from [`Template::variable_values`].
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
                    .map(|(key, value)| {
                        let filled = match value {
                            ConfigValue::Text(text) => ConfigValue::Text(fill(text, &environment)),
                            ConfigValue::Boolean(_) => value.clone(),
                        };
                        (key.clone(), filled)
                    })
                    .collect()
            })
            .collect();
        Resolved {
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
    use crate::{BUNDLED, ConfigValue, Rules, Template, Variable};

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
    fn fills_in_the_environment_and_config() {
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
        let text = |text: &str| ConfigValue::Text(text.into());
        assert_eq!(resolved.config_values[0]["eula"], text("true"));
        assert_eq!(resolved.config_values[1]["server-port"], text("25570"));
    }

    #[test]
    fn a_value_is_never_filled_in_again() {
        let values = given(&[("A", "{{B}}"), ("B", "secret")]);
        assert_eq!(
            fill("{{A}} {{ B }} {{C}} {{", &values),
            "{{B}} secret {{C}} {{"
        );
    }

    #[test]
    fn values_are_held_to_the_rules() {
        let text = |pattern: Option<&str>| Rules::String {
            min: 2,
            max: 4,
            pattern: pattern.map(str::to_owned),
        };
        let flag = |must_be_true, digits| Rules::Boolean {
            must_be_true,
            digits,
        };
        let choice = Rules::Choice {
            options: vec!["easy".into(), "hard".into()],
        };
        let number = Rules::Number {
            min: -1.0,
            max: 2.5,
        };
        for (rules, good, bad) in [
            (
                text(None),
                vec!["ab", "éééé"],
                vec!["", "a", "abcde", "a\tb"],
            ),
            (text(Some("^[a-z]+$")), vec!["abc"], vec!["ab1", "$(x)"]),
            (
                number,
                vec!["-1", "0.5", "2.5"],
                vec!["", "3", "NaN", "inf", "1x"],
            ),
            (
                flag(false, false),
                vec!["true", "false"],
                vec!["1", "", "yes"],
            ),
            (flag(false, true), vec!["1", "0"], vec!["true", "2"]),
            (flag(true, true), vec!["1"], vec!["0", "true"]),
            (choice, vec!["easy"], vec!["", "Easy", "easy "]),
        ] {
            let mut variable = Variable {
                key: "A".into(),
                label: "A".into(),
                description: String::new(),
                default: String::new(),
                editable: true,
                hidden: false,
                optional: false,
                rules,
            };
            for value in good {
                assert_eq!(variable.check(value), Ok(()), "{:?}", variable.rules);
            }
            for value in bad {
                assert!(
                    variable.check(value).is_err(),
                    "{value}: {:?}",
                    variable.rules
                );
            }
            variable.optional = true;
            assert_eq!(variable.check(""), Ok(()));
        }
    }

    #[test]
    fn values_that_no_container_can_hold_are_refused() {
        let mut variable = paper().variables[0].clone();
        variable.rules = Rules::String {
            min: 0,
            max: usize::MAX,
            pattern: None,
        };
        assert!(variable.check(&"x".repeat(32 * 1024)).is_ok());
        assert!(variable.check(&"x".repeat(32 * 1024 + 1)).is_err());
        let values = |count: usize| {
            (0..count)
                .map(|n| (format!("K{n}"), "x".repeat(32 * 1024)))
                .collect()
        };
        assert!(super::check_total(&values(11)).is_ok());
        assert!(super::check_total(&values(12)).is_err());
    }
}
