use axum::{Json, extract::State};
use kurogane_core::ErrorCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{AppState, Problem};

#[derive(Debug, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Ok,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct Health {
    pub status: HealthStatus,
}

/// Report whether the panel and its database are working.
#[utoipa::path(
    get,
    path = "/health",
    tag = "system",
    responses(
        (status = 200, description = "Working", body = Health),
        (status = 503, description = "The database cannot be reached", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn health(State(state): State<AppState>) -> Result<Json<Health>, Problem> {
    kurogane_db::ping(&state.db).await.map_err(|error| {
        tracing::warn!(%error, "health check failed");
        Problem::new(
            ErrorCode::Unavailable,
            "The panel cannot reach its database.",
        )
    })?;
    Ok(Json(Health {
        status: HealthStatus::Ok,
    }))
}
