//! The panel's own look, as `docs/api/branding.md` describes it.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::schedules::present;

/// What the panel is called until it is given another name.
pub const NAME: &str = "Kurogane";

pub const MAX_NAME_CHARS: usize = 40;

/// What an accent needs against every background it is used on.
pub const MIN_CONTRAST: f64 = 4.5;

/// A background that the accent is written on, and its colour in each theme, as
/// `web/src/lib/styles/tokens.css` has it.
pub struct Background {
    /// The name of the token.
    pub token: &'static str,
    pub dark: &'static str,
    pub light: &'static str,
}

const fn background(token: &'static str, dark: &'static str, light: &'static str) -> Background {
    Background { token, dark, light }
}

/// Every background the accent is used on.
pub const ACCENT_BACKGROUNDS: [Background; 6] = [
    background("background", "#050505", "#fafafa"),
    background("sidebar", "#0b0b0c", "#f5f5f5"),
    background("well", "#080809", "#ffffff"),
    background("surface", "#111113", "#ffffff"),
    background("raised", "#17171a", "#f2f2f2"),
    background("selected", "#1c1c1f", "#ebebeb"),
];

/// The red, green and blue of `#rrggbb` in small letters.
#[must_use]
pub fn colour(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != 6
        || !digits
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    let [_, red, green, blue] = value.to_be_bytes();
    Some([red, green, blue])
}

/// The contrast ratio of two colours, as WCAG 2 defines it.
#[must_use]
pub fn contrast(one: [u8; 3], other: [u8; 3]) -> f64 {
    let luminance = |colour: [u8; 3]| {
        let [red, green, blue] = colour.map(|part| {
            let part = f64::from(part) / 255.0;
            if part <= 0.040_45 {
                part / 12.92
            } else {
                ((part + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * red + 0.7152 * green + 0.0722 * blue
    };
    let (one, other) = (luminance(one), luminance(other));
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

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

#[cfg(test)]
mod tests {
    use super::{ACCENT_BACKGROUNDS, MIN_CONTRAST, colour, contrast};

    const TOKENS: &str = include_str!("../../../web/src/lib/styles/tokens.css");
    /// The names that the branding page previews an accent on.
    const PAGE: &str = include_str!("../../../web/src/lib/features/branding/contrast.ts");

    /// The colour a theme gives a token.
    fn token(theme: &str, name: &str) -> [u8; 3] {
        let (_, block) = TOKENS
            .split_once(&format!("[data-theme='{theme}'] {{"))
            .expect("the theme");
        let block = block.split_once('}').expect("its end").0;
        let (_, value) = block
            .split_once(&format!("\n\t--{name}: "))
            .unwrap_or_else(|| panic!("--{name} in the {theme} theme"));
        let value = value.split_once(';').expect("a value").0;
        colour(&value.to_ascii_lowercase()).unwrap_or_else(|| panic!("--{name}: {value}"))
    }

    #[test]
    fn the_list_of_backgrounds_is_the_stylesheets() {
        for background in &ACCENT_BACKGROUNDS {
            let name = background.token;
            assert_eq!(colour(background.dark), Some(token("dark", name)), "{name}");
            assert_eq!(
                colour(background.light),
                Some(token("light", name)),
                "{name}"
            );
        }
        let names: Vec<String> = ACCENT_BACKGROUNDS
            .iter()
            .map(|background| format!("'{}'", background.token))
            .collect();
        let list = format!("[{}]", names.join(","));
        // However the formatter breaks it into lines.
        let page: String = PAGE.split_whitespace().collect();
        assert!(page.contains(&list), "contrast.ts has to list {list}");
    }

    #[test]
    fn every_colour_of_both_themes_can_be_read() {
        let text = [
            "text",
            "text-secondary",
            "text-tertiary",
            "accent",
            "running",
            "warning",
            "danger",
        ];
        for theme in ["dark", "light"] {
            for background in &ACCENT_BACKGROUNDS {
                let under = token(theme, background.token);
                for name in text {
                    let ratio = contrast(token(theme, name), under);
                    let on = background.token;
                    assert!(ratio >= MIN_CONTRAST, "{theme} {name} on {on}: {ratio:.2}");
                }
            }
        }
        // The terminal is as light as the rest, and writes on the well only.
        let under = token("light", "well");
        for name in ["blue", "magenta", "cyan"] {
            for name in [format!("ansi-{name}"), format!("ansi-bright-{name}")] {
                let ratio = contrast(token("light", &name), under);
                assert!(ratio >= MIN_CONTRAST, "{name}: {ratio:.2}");
            }
        }
        // Outlines of fields and switches, which the light theme draws with a colour of its own.
        for background in &ACCENT_BACKGROUNDS {
            let ratio = contrast(token("light", "control"), token("light", background.token));
            assert!(ratio >= 3.0, "control on {}: {ratio:.2}", background.token);
        }
    }

    #[test]
    fn contrast_is_as_wcag_says() {
        let (black, white) = ([0, 0, 0], [255, 255, 255]);
        assert!((contrast(black, white) - 21.0).abs() < 1e-9);
        assert_eq!(colour("#0a0B0c"), None);
        assert_eq!(colour("#0a0b0c"), Some([10, 11, 12]));
        assert_eq!(colour("#abc"), None);
    }
}
