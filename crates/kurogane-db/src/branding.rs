//! The panel's own look: one row, made by the migration.

use kurogane_core::branding::DefaultTheme;
use sqlx::{PgExecutor, Row as _};

use crate::DbError;

/// What is stored. `None` is the panel's own.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stored {
    pub name: Option<String>,
    pub accent_dark: Option<String>,
    pub accent_light: Option<String>,
    pub default_theme: DefaultTheme,
    /// PNGs that the panel wrote itself.
    pub logo: Option<Vec<u8>>,
    pub icon: Option<Vec<u8>>,
}

impl Default for Stored {
    fn default() -> Self {
        Self {
            name: None,
            accent_dark: None,
            accent_light: None,
            default_theme: DefaultTheme::Dark,
            logo: None,
            icon: None,
        }
    }
}

fn theme_name(theme: DefaultTheme) -> &'static str {
    match theme {
        DefaultTheme::Dark => "dark",
        DefaultTheme::Light => "light",
        DefaultTheme::System => "system",
    }
}

pub async fn get(executor: impl PgExecutor<'_>) -> Result<Stored, DbError> {
    let row = sqlx::query(
        "SELECT name, accent_dark, accent_light, default_theme, logo, icon FROM branding",
    )
    .fetch_one(executor)
    .await?;
    let theme: String = row.try_get("default_theme")?;
    Ok(Stored {
        name: row.try_get("name")?,
        accent_dark: row.try_get("accent_dark")?,
        accent_light: row.try_get("accent_light")?,
        default_theme: match theme.as_str() {
            "light" => DefaultTheme::Light,
            "system" => DefaultTheme::System,
            _ => DefaultTheme::Dark,
        },
        logo: row.try_get("logo")?,
        icon: row.try_get("icon")?,
    })
}

pub async fn put(executor: impl PgExecutor<'_>, new: &Stored) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE branding SET name = $1, accent_dark = $2, accent_light = $3, \
         default_theme = $4, logo = $5, icon = $6",
    )
    .bind(&new.name)
    .bind(&new.accent_dark)
    .bind(&new.accent_light)
    .bind(theme_name(new.default_theme))
    .bind(&new.logo)
    .bind(&new.icon)
    .execute(executor)
    .await?;
    Ok(())
}
