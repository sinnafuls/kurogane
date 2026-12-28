use serde::{Deserialize, Deserializer, Serialize, de::Error};

/// What a key in a config file is set to.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ConfigValue {
    /// `true` or `false` itself, for formats that tell it from text.
    Boolean(bool),
    /// May hold placeholders. Written as a number where it is a whole one and the format has them.
    Text(String),
}

impl ConfigValue {
    pub(crate) fn text(&self) -> Option<&str> {
        match self {
            Self::Boolean(_) => None,
            Self::Text(text) => Some(text),
        }
    }
}

impl<'de> Deserialize<'de> for ConfigValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl serde::de::Visitor<'_> for Visitor {
            type Value = ConfigValue;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a text, a whole number, true or false")
            }

            fn visit_bool<E: Error>(self, value: bool) -> Result<ConfigValue, E> {
                Ok(ConfigValue::Boolean(value))
            }

            fn visit_i64<E: Error>(self, value: i64) -> Result<ConfigValue, E> {
                Ok(ConfigValue::Text(value.to_string()))
            }

            fn visit_u64<E: Error>(self, value: u64) -> Result<ConfigValue, E> {
                Ok(ConfigValue::Text(value.to_string()))
            }

            fn visit_str<E: Error>(self, value: &str) -> Result<ConfigValue, E> {
                Ok(ConfigValue::Text(value.to_owned()))
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

impl schemars::JsonSchema for ConfigValue {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ConfigValue".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": ["boolean", "string", "integer"] })
    }
}
