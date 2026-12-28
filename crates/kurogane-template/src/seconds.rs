use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

/// A length of time, written like `60s` or `10m`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Seconds(pub u32);

impl schemars::JsonSchema for Seconds {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Seconds".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "A length of time, such as 60s or 10m.",
            "type": "string",
            "pattern": "^[0-9]+[sm]$"
        })
    }
}

impl Serialize for Seconds {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!("{}s", self.0))
    }
}

impl<'de> Deserialize<'de> for Seconds {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse(&text).ok_or_else(|| D::Error::custom("a time is written like 60s or 10m"))
    }
}

fn parse(text: &str) -> Option<Seconds> {
    let (number, unit) = match text.strip_suffix('s') {
        Some(number) => (number, 1),
        None => (text.strip_suffix('m')?, 60),
    };
    let seconds = number.parse::<u32>().ok()?.checked_mul(unit)?;
    (seconds > 0).then_some(Seconds(seconds))
}

#[cfg(test)]
mod tests {
    use super::{Seconds, parse};

    #[test]
    fn reads_seconds_and_minutes() {
        assert_eq!(parse("60s"), Some(Seconds(60)));
        assert_eq!(parse("10m"), Some(Seconds(600)));
        for bad in [
            "",
            "s",
            "60",
            "0s",
            "-1s",
            "1h",
            "99999999999s",
            "4294967295m",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
