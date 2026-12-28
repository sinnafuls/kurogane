//! Reading a Pterodactyl egg as a template. Everything in an egg is untrusted.

use serde::Serialize;

use crate::Template;

#[derive(Debug, thiserror::Error)]
pub enum EggError {
    /// Why the egg cannot be imported, as a sentence to show.
    #[error("{0}")]
    Refused(String),
}

/// A template made of an egg, and what became of each part of the egg.
#[derive(Debug)]
pub struct Import {
    pub template: Template,
    /// Such as `PTDL_v2`.
    pub format: String,
    pub report: Vec<Item>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Converted,
    Review,
    Dropped,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Item {
    pub outcome: Outcome,
    pub title: String,
    pub detail: String,
    /// The part of the template it is about, such as `variables.PASSWORD`.
    pub field: Option<String>,
}

/// Reads the text of a `PTDL_v1` or `PTDL_v2` egg.
pub fn import(_text: &str) -> Result<Import, EggError> {
    Err(EggError::Refused("Eggs cannot be imported yet.".into()))
}
