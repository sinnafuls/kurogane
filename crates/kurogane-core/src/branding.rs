//! The panel's own look, as `docs/api/branding.md` describes it.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::schedules::present;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DefaultTheme {
    Dark,
    Light,
    /// What the person's device is set to.
    System,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Branding {
    pub name: String,
    /// `#rrggbb`, or null for copper.
    #[schema(required)]
    pub accent_dark: Option<String>,
    #[schema(required)]
    pub accent_light: Option<String>,
    pub default_theme: DefaultTheme,
    /// The path of the picture, with its hash.
    #[schema(required)]
    pub logo: Option<String>,
    #[schema(required)]
    pub icon: Option<String>,
}

/// What is left out stays as it is. Null goes back to the panel's own.
#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateBranding {
    #[serde(default, deserialize_with = "present")]
    #[schema(max_length = 40, value_type = Option<String>)]
    pub name: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    pub accent_dark: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    pub accent_light: Option<Option<String>>,
    #[serde(default)]
    pub default_theme: Option<DefaultTheme>,
}
