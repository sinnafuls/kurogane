use axum::{
    Json,
    extract::{FromRequest, Request, rejection::JsonRejection},
    http::StatusCode,
};
use kurogane_core::ErrorCode;
use serde::de::DeserializeOwned;

use crate::Problem;

/// Like [`axum::Json`], but a bad body becomes a [`Problem`]. The detail never repeats
/// what was sent, because it may hold a password.
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = Problem;

    async fn from_request(req: Request, state: &S) -> Result<Self, Problem> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(JsonRejection::MissingJsonContentType(_)) => Err(Problem::new(
                ErrorCode::UnsupportedMediaType,
                "Send the request body as application/json.",
            )),
            Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => Err(Problem::new(
                ErrorCode::PayloadTooLarge,
                "The request body is too large.",
            )),
            Err(_) => Err(Problem::new(
                ErrorCode::BadRequest,
                "The request body is not in the expected format.",
            )),
        }
    }
}
