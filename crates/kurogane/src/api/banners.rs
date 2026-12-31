//! `GET /banners` and closing one, for the signed-in person. Never with an API key.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use kurogane_core::banners::{Banner, BannerKind};
use kurogane_db::banners as db;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{AppState, Problem, auth::SessionUser, extensions};

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_banners))
        .routes(routes!(dismiss_banner))
}

/// List the banners that you are shown now.
#[utoipa::path(
    get,
    path = "/banners",
    tag = "account",
    responses(
        (status = 200, description = "Warnings first, then maintenance, then the newest", body = Vec<Banner>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_banners(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
) -> Result<Json<Vec<Banner>>, Problem> {
    if extensions::safe_mode(&state) {
        return Ok(Json(Vec::new()));
    }
    let rows = db::shown_to(&state.db, user.id).await?;
    let shown = rows.into_iter().filter_map(|row| {
        Some(Banner {
            id: row.id,
            kind: BannerKind::parse(&row.kind)?,
            title: row.title,
            text: row.text,
            from: row.from,
            until: row.until,
        })
    });
    Ok(Json(shown.collect()))
}

/// Close a banner for yourself, until it is changed.
#[utoipa::path(
    post,
    path = "/banners/{id}/dismiss",
    tag = "account",
    params(("id" = Uuid, Path, description = "The banner")),
    responses(
        (status = 204, description = "It is not shown to you again, until it is changed"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "You are shown no such banner", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn dismiss_banner(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, Problem> {
    if extensions::safe_mode(&state) || !db::dismiss(&state.db, id, user.id).await? {
        return Err(Problem::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}
