//! The public REST API. The OpenAPI document is generated from these handlers.

pub mod auth;
pub mod health;

use utoipa::OpenApi;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::AppState;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Kurogane API",
        description = "Everything the Kurogane panel can do.",
        license(name = "AGPL-3.0-only", identifier = "AGPL-3.0-only")
    ),
    tags(
        (name = "auth", description = "Signing in and out"),
        (name = "system", description = "The panel itself")
    )
)]
struct ApiDoc;

/// Every API route, relative to `/api`.
pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .nest("/v1", OpenApiRouter::new().routes(routes!(health::health)))
}

/// The OpenAPI document as it is committed to `docs/api/openapi.json`.
pub fn openapi_json() -> Result<String, serde_json::Error> {
    let (_, doc) = OpenApiRouter::<AppState>::new()
        .nest("/api", router())
        .split_for_parts();
    let doc = doc.nest("/api/v1", auth::AuthContract::openapi());
    let mut doc = serde_json::to_value(doc)?;
    // Nesting keeps the outer document's info, so take ours.
    doc["info"] = serde_json::to_value(ApiDoc::openapi().info)?;
    doc["tags"] = serde_json::to_value(ApiDoc::openapi().tags)?;
    Ok(serde_json::to_string_pretty(&doc)? + "\n")
}
