//! The templates that come with the panel.

use crate::{Template, TemplateError};

pub struct Bundled {
    /// Stays the same between versions of the template.
    pub slug: &'static str,
    yaml: &'static str,
    script: &'static str,
}

pub const BUNDLED: &[Bundled] = &[Bundled {
    slug: "minecraft-paper",
    yaml: include_str!("../../../templates/minecraft-paper/template.yaml"),
    script: include_str!("../../../templates/minecraft-paper/install.sh"),
}];

impl Bundled {
    pub fn template(&self) -> Result<Template, TemplateError> {
        Template::from_yaml(self.yaml, |path| {
            (path == "./install.sh").then(|| self.script.to_owned())
        })
    }
}
