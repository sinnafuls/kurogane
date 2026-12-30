//! The files of the frames. They are the same for everyone and hold no data, so no session is
//! asked for. They run in a sandbox without an origin, away from everything of the panel.

use axum::{
    extract::{Path, State},
    http::{HeaderName, HeaderValue, header},
    response::{IntoResponse, Response},
};
use kurogane_db::extensions as db;

use crate::{AppState, Problem};

pub(crate) const ROUTE: &str = "/extension-files/{hash}/{*path}";

pub(crate) async fn serve(
    State(state): State<AppState>,
    Path((hash, path)): Path<(String, String)>,
) -> Result<Response, Problem> {
    if super::safe_mode(&state) {
        return Err(Problem::not_found());
    }
    let row = db::find_by_hash(&state.db, &hash)
        .await?
        .filter(|row| row.enabled)
        .ok_or_else(Problem::not_found)?;
    let loaded = super::load(&state, &row).await?;
    let data = loaded.files.get(&path).ok_or_else(Problem::not_found)?;
    let kind = match path.rsplit_once('.').map(|(_, kind)| kind) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("woff2") => "font/woff2",
        _ => return Err(Problem::not_found()),
    };
    // A frame without an origin is matched by no `'self'`, so the folder is spelled out.
    let folder = format!("{}/extension-files/{}/", state.config.origin(), row.hash);
    let policy = format!(
        "sandbox allow-scripts; default-src 'none'; script-src {folder}; \
         style-src {folder} 'unsafe-inline'; img-src {folder}; font-src {folder}; \
         connect-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'"
    );
    let policy = HeaderValue::from_str(&policy).map_err(|e| Problem::internal(&e))?;
    let headers: [(HeaderName, HeaderValue); 4] = [
        (header::CONTENT_TYPE, HeaderValue::from_static(kind)),
        (header::CONTENT_SECURITY_POLICY, policy),
        // Or the frame could not load its own fonts and modules.
        (
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        ),
        // Asked for again each time, so that one that is switched off is gone.
        (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
    ];
    Ok((headers, data.clone()).into_response())
}
