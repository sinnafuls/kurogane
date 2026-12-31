//! The public status page (`docs/api/status-page.md`). Anyone may ask, so nothing of the request
//! is looked at: not a cookie, not a key.

use axum::{
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use kurogane_core::status::StatusPage;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{AppState, Problem, status};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(public_status))
}

/// The public status page.
#[utoipa::path(
    get,
    path = "/status",
    tag = "system",
    responses(
        (status = 200, description = "What an admin chose to show", body = StatusPage),
        (status = 404, description = "There is no public page", body = Problem, content_type = "application/problem+json"),
    ),
    security(())
)]
async fn public_status(State(state): State<AppState>) -> Result<Response, Problem> {
    let page = status::published(&state)
        .await?
        .ok_or_else(Problem::not_found)?;
    let headers = [
        (header::CONTENT_TYPE, "application/json"),
        (header::CACHE_CONTROL, "public, max-age=15"),
    ];
    Ok((headers, page.body).into_response())
}
