//! Pterodactyl asks people to accept the Minecraft EULA in its panel, for eggs with the `eula`
//! feature. Here that is a variable and the file it is written to. Nobody accepts it for them.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::Report;
use crate::{ConfigFile, ConfigValue, MAX_CONFIG_FILES, MAX_VARIABLES, Parser, Rules, Variable};

const KEY: &str = "EULA";
const PATH: &str = "eula.txt";
const FIELD: &str = "variables.EULA";
const TITLE: &str = "Minecraft EULA";

pub(super) fn wanted(egg: &Map<String, Value>) -> bool {
    egg.get("features")
        .and_then(Value::as_array)
        .is_some_and(|list| list.iter().any(|feature| feature == "eula"))
}

pub(super) fn add(variables: &mut Vec<Variable>, files: &mut Vec<ConfigFile>, report: &mut Report) {
    let own = variables.iter().position(|v| v.key == KEY);
    if let Some(at) = own {
        let holds_it = match &variables[at].rules {
            Rules::Boolean { digits, .. } => !digits,
            Rules::Choice { options } => options.iter().all(|o| o == "true" || o == "false"),
            _ => false,
        };
        if !holds_it {
            report.review(
                TITLE,
                "The egg's own EULA variable does not hold true or false, so it is not written to \
                 eula.txt. See to it that people accept the EULA.",
                FIELD,
            );
            return;
        }
    } else if variables.len() >= MAX_VARIABLES {
        report.review(
            TITLE,
            "There is no room for another variable, so nobody is asked to accept the EULA.",
            FIELD,
        );
        return;
    }
    let file = files.iter().position(|f| f.path == PATH);
    if file.is_none() && files.len() >= MAX_CONFIG_FILES {
        report.review(
            TITLE,
            "There is no room for another config file, so nobody is asked to accept the EULA.",
            FIELD,
        );
        return;
    }

    match own {
        Some(at) if variables[at].default == "true" => {
            variables[at].default = "false".into();
            report.review(
                TITLE,
                "The egg accepts the EULA by default. The default is now false.",
                FIELD,
            );
        }
        Some(_) => {}
        None => variables.push(Variable {
            key: KEY.into(),
            label: "I accept the Minecraft EULA".into(),
            description: "Read it at https://aka.ms/MinecraftEULA. The server does not start \
                          without it."
                .into(),
            default: "false".into(),
            editable: true,
            hidden: false,
            optional: false,
            rules: Rules::Boolean {
                must_be_true: true,
                digits: false,
            },
        }),
    }

    let value = ConfigValue::Text("{{EULA}}".into());
    match file.map(|at| &mut files[at]) {
        None => files.push(ConfigFile {
            path: PATH.into(),
            parser: Parser::Properties,
            set: BTreeMap::from([("eula".into(), value)]),
        }),
        Some(file) => {
            // A key of the `file` parser is the start of a line.
            let set = file.set.iter().find(|(key, _)| match file.parser {
                Parser::File => key.trim_start().starts_with("eula"),
                _ => *key == "eula",
            });
            if let Some((_, written)) = set {
                if *written != value {
                    report.review(
                        TITLE,
                        format!(
                            "The egg already sets eula in eula.txt, to {}. That was left as it \
                             is, so check that it accepts nothing by itself.",
                            match written {
                                ConfigValue::Text(text) => text.clone(),
                                ConfigValue::Boolean(value) => value.to_string(),
                            }
                        ),
                        FIELD,
                    );
                    return;
                }
            } else if file.parser == Parser::Properties {
                file.set.insert("eula".into(), value);
            } else {
                report.review(
                    TITLE,
                    "The egg changes eula.txt with another parser, so eula was not added to it.",
                    FIELD,
                );
                return;
            }
        }
    }
    report.converted(
        TITLE,
        if own.is_some() {
            "The egg's EULA variable is written to eula.txt."
        } else {
            "Whoever creates a server has to accept it. The answer is written to eula.txt."
        },
        FIELD,
    );
}
