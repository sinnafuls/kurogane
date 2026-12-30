//! The templates that come with the panel.

use crate::{Template, TemplateError};

pub struct Bundled {
    /// Stays the same between versions of the template.
    pub slug: &'static str,
    yaml: &'static str,
    script: &'static str,
}

macro_rules! bundled {
    ($slug:literal) => {
        Bundled {
            slug: $slug,
            yaml: include_str!(concat!("../../../templates/", $slug, "/template.yaml")),
            script: include_str!(concat!("../../../templates/", $slug, "/install.sh")),
        }
    };
}

pub const BUNDLED: &[Bundled] = &[
    bundled!("minecraft-paper"),
    bundled!("minecraft-purpur"),
    bundled!("minecraft-fabric"),
    bundled!("minecraft-quilt"),
    bundled!("minecraft-forge"),
    bundled!("minecraft-neoforge"),
    bundled!("minecraft-vanilla"),
];

impl Bundled {
    pub fn template(&self) -> Result<Template, TemplateError> {
        Template::from_yaml(self.yaml, |path| {
            (path == "./install.sh").then(|| self.script.to_owned())
        })
    }
}
