//! The panel's own look, as `docs/api/branding.md` describes it.

use axum::{
    Json,
    body::Bytes,
    extract::{DefaultBodyLimit, Query, State, rejection::BytesRejection},
    http::header,
    response::{IntoResponse, Response},
};
use kurogane_core::{
    FieldError,
    account::TargetKind,
    branding::{
        ACCENT_BACKGROUNDS, Branding, MAX_NAME_CHARS, MIN_CONTRAST, UpdateBranding, colour,
        contrast,
    },
};
use kurogane_db::{
    DbError,
    branding::{self as db, Stored},
};
use serde::Deserialize;
use serde_json::json;
use utoipa_axum::{
    router::{OpenApiRouter, UtoipaMethodRouterExt},
    routes,
};

use super::servers::shows_as_written;
use crate::{
    AppState, Problem,
    auth::{AdminUser, record},
    extract::ApiJson,
    picture,
};

const MAX_PICTURE_BYTES: usize = 1024 * 1024;
const MAX_SIDE: u32 = 1024;

pub(super) fn router() -> OpenApiRouter<AppState> {
    let limit = DefaultBodyLimit::max(MAX_PICTURE_BYTES);
    OpenApiRouter::new()
        .routes(routes!(get_branding))
        .routes(routes!(update_branding))
        .routes(routes!(put_logo, delete_logo).layer(limit))
        .routes(routes!(put_icon, delete_icon).layer(limit))
        .routes(routes!(get_logo))
        .routes(routes!(get_icon))
}

fn wrong(field: &str, message: impl Into<String>) -> FieldError {
    FieldError {
        field: field.to_owned(),
        message: message.into(),
    }
}

/// The accent as it is stored, or why it cannot be read in its theme.
fn accent(
    field: &str,
    given: &str,
    under: impl Fn(usize) -> &'static str,
) -> Result<String, FieldError> {
    let text = given.to_ascii_lowercase();
    let Some(chosen) = colour(&text) else {
        return Err(wrong(field, "Use a colour written as #rrggbb."));
    };
    // The background it is read worst on.
    let worst = ACCENT_BACKGROUNDS
        .iter()
        .enumerate()
        .filter_map(|(index, background)| {
            Some((contrast(chosen, colour(under(index))?), background.token))
        })
        .min_by(|one, other| one.0.total_cmp(&other.0));
    match worst {
        Some((ratio, token)) if ratio < MIN_CONTRAST => {
            // Cut, not rounded, so that a colour just short never reads as enough.
            let ratio = (ratio * 100.0).floor() / 100.0;
            Err(wrong(
                field,
                format!(
                    "Its contrast with the {token} background is {ratio:.2} to 1. \
                     It needs {MIN_CONTRAST} to 1."
                ),
            ))
        }
        _ => Ok(text),
    }
}

/// `stored` with the changes asked for, or what is wrong with them.
fn changed(mut stored: Stored, request: UpdateBranding) -> Result<Stored, Vec<FieldError>> {
    let mut errors = Vec::new();
    if let Some(name) = request.name {
        let name = name.map(|name| name.trim().to_owned());
        match &name {
            Some(name)
                if name.is_empty()
                    || name.chars().count() > MAX_NAME_CHARS
                    || !shows_as_written(name) =>
            {
                errors.push(wrong("name", "Use 1 to 40 visible characters."));
            }
            _ => stored.name = name,
        }
    }
    if let Some(given) = request.accent_dark {
        match given.map(|given| accent("accent_dark", &given, |i| ACCENT_BACKGROUNDS[i].dark)) {
            Some(Ok(text)) => stored.accent_dark = Some(text),
            Some(Err(error)) => errors.push(error),
            None => stored.accent_dark = None,
        }
    }
    if let Some(given) = request.accent_light {
        match given.map(|given| accent("accent_light", &given, |i| ACCENT_BACKGROUNDS[i].light)) {
            Some(Ok(text)) => stored.accent_light = Some(text),
            Some(Err(error)) => errors.push(error),
            None => stored.accent_light = None,
        }
    }
    if let Some(theme) = request.default_theme {
        stored.default_theme = theme;
    }
    if errors.is_empty() {
        Ok(stored)
    } else {
        Err(errors)
    }
}

/// Which parts differ, as the audit log names them.
fn differences(old: &Stored, new: &Stored) -> Vec<&'static str> {
    [
        ("name", old.name != new.name),
        ("accent_dark", old.accent_dark != new.accent_dark),
        ("accent_light", old.accent_light != new.accent_light),
        ("default_theme", old.default_theme != new.default_theme),
        ("logo", old.logo != new.logo),
        ("icon", old.icon != new.icon),
    ]
    .into_iter()
    .filter_map(|(part, differs)| differs.then_some(part))
    .collect()
}

/// Writes a change with its audit entry, and keeps the result for the pages to come.
async fn change(
    state: &AppState,
    admin: &AdminUser,
    make: impl FnOnce(Stored) -> Result<Stored, Vec<FieldError>>,
) -> Result<Json<Branding>, Problem> {
    let _changing = state.branding.changing.lock().await;
    let mut tx = state.db.begin().await.map_err(DbError::from)?;
    let old = db::get(&mut *tx).await?;
    let new = make(old.clone()).map_err(Problem::validation)?;
    let changed = differences(&old, &new);
    if !changed.is_empty() {
        db::put(&mut *tx, &new).await?;
        let about = record::target(TargetKind::Settings, None, None);
        let details = json!({ "changed": changed });
        record::admin(
            &mut tx,
            &admin.actor,
            "branding.update",
            Some(about),
            details,
        )
        .await?;
    }
    tx.commit().await.map_err(DbError::from)?;
    Ok(Json(state.branding.replace(new).answer()))
}

/// The panel's name, colours and pictures.
#[utoipa::path(get, path = "/branding", tag = "system",
    responses((status = 200, body = Branding)))]
async fn get_branding(State(state): State<AppState>) -> Json<Branding> {
    Json(state.branding.shown().answer())
}

/// Change the name, the accents or the default theme.
#[utoipa::path(patch, path = "/admin/branding", tag = "system",
    request_body = UpdateBranding,
    responses((status = 200, body = Branding),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json")
    ))]
async fn update_branding(
    State(state): State<AppState>,
    admin: AdminUser,
    ApiJson(request): ApiJson<UpdateBranding>,
) -> Result<Json<Branding>, Problem> {
    change(&state, &admin, |stored| changed(stored, request)).await
}

/// The picture of an upload, written anew.
fn read(
    field: &str,
    body: Result<Bytes, BytesRejection>,
    square: bool,
) -> Result<Vec<u8>, Problem> {
    let fits = |width: u32, height: u32| {
        width <= MAX_SIDE && height <= MAX_SIDE && (!square || width == height)
    };
    body.ok()
        .and_then(|body| picture::anew(&body, fits))
        .ok_or_else(|| {
            let shape = if square { "a square PNG" } else { "a PNG" };
            Problem::validation(vec![wrong(
                field,
                format!("Choose {shape} of at most 1 MiB and 1024 by 1024 pixels."),
            )])
        })
}

/// Set the logo.
#[utoipa::path(put, path = "/admin/branding/logo", tag = "system",
    request_body(content = Vec<u8>, content_type = "image/png"),
    responses((status = 200, body = Branding),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Not a PNG within the limits", body = Problem, content_type = "application/problem+json")
    ))]
async fn put_logo(
    State(state): State<AppState>,
    admin: AdminUser,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Branding>, Problem> {
    let logo = read("logo", body, false)?;
    change(&state, &admin, |mut stored| {
        stored.logo = Some(logo);
        Ok(stored)
    })
    .await
}

/// Remove the logo.
#[utoipa::path(delete, path = "/admin/branding/logo", tag = "system",
    responses((status = 200, body = Branding),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json")
    ))]
async fn delete_logo(
    State(state): State<AppState>,
    admin: AdminUser,
) -> Result<Json<Branding>, Problem> {
    change(&state, &admin, |mut stored| {
        stored.logo = None;
        Ok(stored)
    })
    .await
}

/// Set the icon of the browser tab.
#[utoipa::path(put, path = "/admin/branding/icon", tag = "system",
    request_body(content = Vec<u8>, content_type = "image/png"),
    responses((status = 200, body = Branding),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Not a square PNG within the limits", body = Problem, content_type = "application/problem+json")
    ))]
async fn put_icon(
    State(state): State<AppState>,
    admin: AdminUser,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Branding>, Problem> {
    let icon = read("icon", body, true)?;
    change(&state, &admin, |mut stored| {
        stored.icon = Some(icon);
        Ok(stored)
    })
    .await
}

/// Remove the icon of the browser tab.
#[utoipa::path(delete, path = "/admin/branding/icon", tag = "system",
    responses((status = 200, body = Branding),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json")
    ))]
async fn delete_icon(
    State(state): State<AppState>,
    admin: AdminUser,
) -> Result<Json<Branding>, Problem> {
    change(&state, &admin, |mut stored| {
        stored.icon = None;
        Ok(stored)
    })
    .await
}

#[derive(Deserialize)]
struct Version {
    v: Option<String>,
}

/// The stored picture. An address with the hash of this very picture is kept for good.
fn sent(
    picture: Option<&Vec<u8>>,
    version: Option<&String>,
    asked: &Version,
) -> Result<Response, Problem> {
    let picture = picture.ok_or_else(Problem::not_found)?;
    let cache = if asked.v.as_ref() == version {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let headers = [
        (header::CONTENT_TYPE, "image/png"),
        (header::CACHE_CONTROL, cache),
    ];
    Ok((headers, picture.clone()).into_response())
}

/// The logo.
#[utoipa::path(get, path = "/branding/logo", tag = "system",
    params(("v" = Option<String>, Query, description = "The hash of the picture")),
    responses((status = 200, description = "The PNG", body = Vec<u8>, content_type = "image/png"),
        (status = 404, description = "There is none", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_logo(
    State(state): State<AppState>,
    Query(asked): Query<Version>,
) -> Result<Response, Problem> {
    let shown = state.branding.shown();
    sent(
        shown.stored.logo.as_ref(),
        shown.logo_version.as_ref(),
        &asked,
    )
}

/// The icon of the browser tab.
#[utoipa::path(get, path = "/branding/icon", tag = "system",
    params(("v" = Option<String>, Query, description = "The hash of the picture")),
    responses((status = 200, description = "The PNG", body = Vec<u8>, content_type = "image/png"),
        (status = 404, description = "There is none", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_icon(
    State(state): State<AppState>,
    Query(asked): Query<Version>,
) -> Result<Response, Problem> {
    let shown = state.branding.shown();
    sent(
        shown.stored.icon.as_ref(),
        shown.icon_version.as_ref(),
        &asked,
    )
}
