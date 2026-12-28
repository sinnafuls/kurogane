//! A whole template as one YAML document, with the text of the install script in it.

use serde::{Serialize, Serializer};
use serde_saphyr::{budget, options, ser_options};

use crate::{ConfigFile, Images, Install, Ready, Schema, Stop, Template, TemplateError, Variable};

/// The most a document may take.
pub(crate) const MAX_DOCUMENT_BYTES: usize = 1 << 20;
/// Of an error's text, which may quote the document.
const MAX_ERROR_CHARS: usize = 300;

/// Reads YAML of a template's shape, within limits. It does not check what the template says.
fn parse(yaml: &str) -> Result<Template, TemplateError> {
    if yaml.len() > MAX_DOCUMENT_BYTES {
        return Err(TemplateError::Invalid("a template is at most 1 MiB".into()));
    }
    // A template has no use for anchors, which are how a small document grows huge.
    let options = options! {
        with_snippet: false,
        budget: budget! {
            max_depth: 16,
            flow_nesting_limit: 16,
            max_aliases: 0,
            max_anchors: 0,
            max_merge_keys: 0,
            max_documents: 1,
            max_nodes: 100_000,
            max_events: 200_000,
            max_total_scalar_bytes: MAX_DOCUMENT_BYTES,
        },
    };
    serde_saphyr::from_str_with_options(yaml, options)
        .map_err(|e| TemplateError::Syntax(e.to_string().chars().take(MAX_ERROR_CHARS).collect()))
}

/// [`Template`] as it is written: images as a mapping, which its JSON form is not.
#[derive(Serialize)]
struct Document<'a> {
    schema: Schema,
    name: &'a str,
    symbol: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    description: &'a str,
    capabilities: &'a [String],
    #[serde(serialize_with = "as_map")]
    images: &'a Images,
    startup: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    ready: &'a Option<Ready>,
    stop: &'a Stop,
    install: &'a Install,
    variables: &'a [Variable],
    config_files: &'a [ConfigFile],
}

fn as_map<S: Serializer>(images: &&Images, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_map(images.0.iter().map(|(label, image)| (label, image)))
}

impl Template {
    /// Reads a whole template, with the script's text in `install.script`.
    pub fn from_document(yaml: &str) -> Result<Self, TemplateError> {
        let template = parse(yaml)?;
        template.check()?;
        Ok(template)
    }

    /// Writes the template so that [`Template::from_document`] reads it back equal.
    pub fn to_yaml(&self) -> Result<String, TemplateError> {
        let Self {
            schema,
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
        } = self;
        let document = Document {
            schema: *schema,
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
        // Block text is the readable form, but cannot hold every string. What is written is
        // read back, and written with quotes instead where it differs.
        let styles = [
            ser_options! { folded_wrap_chars: usize::MAX },
            ser_options! { prefer_block_scalars: false },
            ser_options! { quote_all: true },
        ];
        for style in styles {
            if let Ok(yaml) = serde_saphyr::to_string_with_options(&document, style)
                && parse(&yaml).is_ok_and(|back| back == *self)
            {
                return Ok(yaml);
            }
        }
        Err(TemplateError::Invalid(
            "this template cannot be written as a YAML document of at most 1 MiB".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::{BUNDLED, ConfigValue, Template};

    fn paper() -> Template {
        BUNDLED[0].template().expect("valid")
    }

    #[test]
    fn what_is_written_reads_back_equal() {
        for bundled in BUNDLED {
            let template = bundled.template().expect(bundled.slug);
            let yaml = template.to_yaml().expect(bundled.slug);
            assert!(yaml.contains("script: |"), "{yaml}");
            assert_eq!(Template::from_document(&yaml).expect(&yaml), template);
        }
        for awkward in [
            "",
            " leading",
            "trailing ",
            "\n",
            "\n\nx\n\n\n",
            "  indented\nnot",
            "\ttab\n\ttab",
            "a\r\nb",
            "nul\0byte",
            "\u{202e}bidi\u{2028}separator\u{85}\u{feff}\u{7f}",
            "true",
            "null",
            "~",
            "1_000",
            "0x1F",
            "- a: b # c",
            "{{SERVER_PORT}}",
            "|",
            "word word word word word word word word word word word word word word word word word word end",
        ] {
            let mut template = paper();
            template.description = awkward.into();
            template.install.script = awkward.into();
            template.variables[0].default = awkward.into();
            template.variables[0].description = awkward.into();
            template.config_files[0]
                .set
                .insert(awkward.into(), ConfigValue::Text(awkward.into()));
            let yaml = template.to_yaml().expect(awkward);
            assert_eq!(
                Template::from_document(&yaml).expect(&yaml),
                template,
                "{yaml}"
            );
        }
    }

    #[test]
    fn the_published_schema_is_current() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/template.schema.json"
        );
        let schema = schemars::schema_for!(Template);
        if std::env::var_os("UPDATE_SCHEMA").is_some() {
            let text = serde_json::to_string_pretty(&schema).expect("serialises") + "\n";
            std::fs::write(path, text).expect("writes");
        }
        // Compared as values, because the order of keys depends on the features of serde_json.
        let published = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
        assert!(
            published == Some(schema.to_value()),
            "docs/template.schema.json is out of date. Renew it with:\n\
             UPDATE_SCHEMA=1 cargo test -p kurogane-template the_published_schema_is_current"
        );
    }

    #[test]
    fn mistakes_say_where() {
        let yaml = paper().to_yaml().expect("writes");
        let syntax = Template::from_document(&yaml.replace("stop:", "stopp:"))
            .expect_err("refused")
            .to_string();
        assert!(syntax.contains("line"), "{syntax}");
        let meaning = Template::from_document(&yaml.replace("key: EULA", "key: eula"))
            .expect_err("refused")
            .to_string();
        assert!(meaning.contains("eula"), "{meaning}");
    }

    #[test]
    fn hostile_documents_are_refused() {
        let yaml = paper().to_yaml().expect("writes");
        let deep = format!("{yaml}x: {}{}", "[".repeat(10_000), "]".repeat(10_000));
        let aliases = format!("a: &a [x, x, x]\nb: [*a, *a, *a]\n{yaml}");
        let long = format!("{yaml}# {}", "x".repeat(2 << 20));
        let two = format!("{yaml}---\n{yaml}");
        for bad in [deep, aliases, long, two, "[".repeat(1 << 19)] {
            assert!(Template::from_document(&bad).is_err());
        }
    }
}
