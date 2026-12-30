//! The panel's name, logo, icon, accent and default theme, as `docs/api/branding.md` describes
//! them. They are kept in memory, so that no page load asks the database, and are read again
//! when the panel starts and replaced when they change.

use std::sync::{Arc, PoisonError, RwLock};

use kurogane_core::branding::{Branding, DefaultTheme, NAME};
use kurogane_db::branding::{self as db, Stored};
use sha2::{Digest, Sha256};

use crate::AppState;

const LOGO_PATH: &str = "/api/v1/branding/logo";
const ICON_PATH: &str = "/api/v1/branding/icon";

/// The branding as it is now.
#[derive(Debug, Default)]
pub(crate) struct Shown {
    pub stored: Stored,
    /// The hash in the address of each picture, which changes with the picture.
    pub logo_version: Option<String>,
    pub icon_version: Option<String>,
}

pub(crate) fn version(picture: &[u8]) -> String {
    Sha256::digest(picture)
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl Shown {
    fn new(stored: Stored) -> Self {
        Self {
            logo_version: stored.logo.as_deref().map(version),
            icon_version: stored.icon.as_deref().map(version),
            stored,
        }
    }

    pub(crate) fn name(&self) -> &str {
        self.stored.name.as_deref().unwrap_or(NAME)
    }

    fn logo(&self) -> Option<String> {
        let version = self.logo_version.as_ref()?;
        Some(format!("{LOGO_PATH}?v={version}"))
    }

    fn icon(&self) -> Option<String> {
        let version = self.icon_version.as_ref()?;
        Some(format!("{ICON_PATH}?v={version}"))
    }

    pub(crate) fn answer(&self) -> Branding {
        Branding {
            name: self.name().to_owned(),
            accent_dark: self.stored.accent_dark.clone(),
            accent_light: self.stored.accent_light.clone(),
            default_theme: self.stored.default_theme,
            logo: self.logo(),
            icon: self.icon(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Current {
    shown: RwLock<Arc<Shown>>,
    /// Held over a change, so that what is kept here is what was written last.
    pub(crate) changing: tokio::sync::Mutex<()>,
}

impl Current {
    pub(crate) fn shown(&self) -> Arc<Shown> {
        self.shown
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn replace(&self, stored: Stored) -> Arc<Shown> {
        let shown = Arc::new(Shown::new(stored));
        *self.shown.write().unwrap_or_else(PoisonError::into_inner) = shown.clone();
        shown
    }
}

/// Reads the branding, before the panel answers anyone.
///
/// # Errors
/// When the database cannot be read.
pub async fn start(state: &AppState) -> anyhow::Result<()> {
    state.branding.replace(db::get(&state.db).await?);
    Ok(())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// What the shell, `web/src/app.html`, says where the branding goes. Kept as the panel's own
/// values there, so that the development server shows them too.
const TITLE: &str = "<title>Kurogane</title>";
const DEFAULT_THEME: &str = "data-default-theme=\"dark\"";
const APPLICATION_NAME: &str = "<meta name=\"application-name\" content=\"Kurogane\" />";
const SITE_NAME: &str = "<meta property=\"og:site_name\" content=\"Kurogane\" />";
const OG_TITLE: &str = "<meta property=\"og:title\" content=\"Kurogane\" />";
const ICONS: [&str; 2] = [
    "<link rel=\"icon\" href=\"/favicon.ico\" sizes=\"32x32\" />",
    "<link rel=\"icon\" href=\"/favicon.svg\" type=\"image/svg+xml\" />",
];
const TOUCH_ICON: &str = "<link rel=\"apple-touch-icon\" href=\"/apple-touch-icon.png\" />";
const PREVIEW: &str = "<meta property=\"og:image\" content=\"PANEL_ORIGIN/preview.png\" />";
const PREVIEW_DETAILS: [&str; 3] = [
    "<meta property=\"og:image:width\" content=\"1200\" />",
    "<meta property=\"og:image:height\" content=\"630\" />",
    "<meta property=\"og:image:alt\" content=\"Kurogane, a game server panel\" />",
];
const CARD: &str = "<meta name=\"twitter:card\" content=\"summary_large_image\" />";

/// Stands in the shell for the panel's public address: a link preview needs whole addresses.
const ORIGIN: &str = "PANEL_ORIGIN";

/// The shell as it is sent. Nothing is added that runs, so the hash of its script stays right.
pub(crate) fn shell(html: &str, origin: &str, shown: &Shown) -> String {
    let stored = &shown.stored;
    let mut html = html.to_owned();
    // Before the name goes in, which may say anything.
    let branded_preview = stored.name.is_some() || stored.logo.is_some();
    if branded_preview {
        // The panel's own preview picture says Kurogane, so the logo stands in for it.
        let picture = shown.logo().map_or_else(String::new, |logo| {
            format!("<meta property=\"og:image\" content=\"PANEL_ORIGIN{logo}\" />")
        });
        html = html.replace(PREVIEW, &picture);
        for detail in PREVIEW_DETAILS {
            html = html.replace(detail, "");
        }
        html = html.replace(CARD, "<meta name=\"twitter:card\" content=\"summary\" />");
    }
    html = html.replace(ORIGIN, origin);

    let theme = match stored.default_theme {
        DefaultTheme::Dark => "dark",
        DefaultTheme::Light => "light",
        DefaultTheme::System => "system",
    };
    html = html.replace(DEFAULT_THEME, &format!("data-default-theme=\"{theme}\""));

    if let Some(icon) = shown.icon() {
        let [first, second] = ICONS;
        let own = format!("<link rel=\"icon\" href=\"{icon}\" type=\"image/png\" />");
        html = html.replace(first, &own).replace(second, "");
        html = html.replace(
            TOUCH_ICON,
            &format!("<link rel=\"apple-touch-icon\" href=\"{icon}\" />"),
        );
    }

    let mut head = String::new();
    if let Some(logo) = shown.logo() {
        head.push_str(&format!("<meta name=\"panel-logo\" content=\"{logo}\" />"));
    }
    // Stored accents are `#rrggbb`, which the database checks too.
    let accents = [
        ("dark", &stored.accent_dark),
        ("light", &stored.accent_light),
    ];
    let rules: String = accents
        .iter()
        .filter_map(|(theme, accent)| {
            let accent = accent.as_deref()?;
            Some(format!("html[data-theme='{theme}']{{--accent:{accent}}}"))
        })
        .collect();
    if !rules.is_empty() {
        head.push_str(&format!("<style id=\"panel-accent\">{rules}</style>"));
    }
    html = html.replacen("</head>", &format!("{head}</head>"), 1);

    if let Some(name) = &stored.name {
        let name = escape(name);
        // One pass over what the shell said, so that the name is never read as a place for one.
        let places = [
            (TITLE, format!("<title>{name}</title>")),
            (
                APPLICATION_NAME,
                format!("<meta name=\"application-name\" content=\"{name}\" />"),
            ),
            (
                SITE_NAME,
                format!("<meta property=\"og:site_name\" content=\"{name}\" />"),
            ),
            (
                OG_TITLE,
                format!("<meta property=\"og:title\" content=\"{name}\" />"),
            ),
        ];
        for (place, value) in places {
            html = html.replacen(place, &value, 1);
        }
    }
    html
}

#[cfg(test)]
mod tests {
    use kurogane_core::branding::DefaultTheme;
    use kurogane_db::branding::Stored;

    use super::*;

    const SHELL: &str = include_str!("../../../web/src/app.html");

    #[test]
    fn the_shell_has_every_place() {
        let places = [
            TITLE,
            DEFAULT_THEME,
            APPLICATION_NAME,
            SITE_NAME,
            OG_TITLE,
            TOUCH_ICON,
            PREVIEW,
            CARD,
        ];
        for place in places.iter().chain(&ICONS).chain(&PREVIEW_DETAILS) {
            assert_eq!(SHELL.matches(place).count(), 1, "{place}");
        }
    }

    #[test]
    fn without_branding_only_the_address_is_put_in() {
        let sent = shell(SHELL, "https://panel.test", &Shown::default());
        assert_eq!(sent, SHELL.replace(ORIGIN, "https://panel.test"));
    }

    #[test]
    fn a_name_is_text_wherever_it_goes() {
        let shown = Shown::new(Stored {
            name: Some("</title><script>x('PANEL_ORIGIN')&\"".to_owned()),
            ..Stored::default()
        });
        let sent = shell(SHELL, "https://panel.test", &shown);
        let escaped = "&lt;/title&gt;&lt;script&gt;x(&#39;PANEL_ORIGIN&#39;)&amp;&quot;";
        assert_eq!(sent.matches(escaped).count(), 4, "{sent}");
        assert_eq!(
            sent.matches("<script").count(),
            SHELL.matches("<script").count()
        );
        assert_eq!(sent.matches("</title>").count(), 1);
        // The preview picture says Kurogane, so it is left out.
        assert!(!sent.contains("preview.png") && !sent.contains("og:image"));
    }

    #[test]
    fn pictures_theme_and_accents_go_into_the_head() {
        let shown = Shown::new(Stored {
            accent_light: Some("#8a4b22".to_owned()),
            default_theme: DefaultTheme::System,
            logo: Some(vec![1]),
            icon: Some(vec![2]),
            ..Stored::default()
        });
        let sent = shell(SHELL, "https://panel.test", &shown);
        let logo = shown.logo().expect("a logo");
        let icon = shown.icon().expect("an icon");
        for expected in [
            "data-default-theme=\"system\"",
            &format!("<meta name=\"panel-logo\" content=\"{logo}\" />"),
            &format!("content=\"https://panel.test{logo}\""),
            &format!("<link rel=\"icon\" href=\"{icon}\" type=\"image/png\" />"),
            "<style id=\"panel-accent\">html[data-theme='light']{--accent:#8a4b22}</style></head>",
        ] {
            assert!(sent.contains(expected), "{expected}: {sent}");
        }
        assert!(!sent.contains("favicon"));
    }
}
