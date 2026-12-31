use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use kurogane_core::{ErrorCode, FieldError};
use kurogane_db::DbError;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// The body of every error response, in the RFC 9457 problem format.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Problem {
    /// `urn:kurogane:problem:` followed by the code.
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    pub status: u16,
    pub code: ErrorCode,
    /// A sentence that can be shown to the person using the panel.
    pub detail: String,
    /// Present only when `code` is `validation_failed`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub errors: Vec<FieldError>,
    /// Only on the `401` of `GET /auth/session`: whether the panel can send email, for the
    /// sign-in page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub email: Option<bool>,
    /// Sent as the `Retry-After` header, not in the body.
    #[serde(skip)]
    pub retry_after_secs: Option<u64>,
}

impl Problem {
    #[must_use]
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self {
        let status = status_for(code);
        Self {
            kind: format!("urn:kurogane:problem:{}", code.as_str()),
            title: status.canonical_reason().unwrap_or("Error").to_owned(),
            status: status.as_u16(),
            code,
            detail: detail.into(),
            errors: Vec::new(),
            email: None,
            retry_after_secs: None,
        }
    }

    #[must_use]
    pub fn validation(errors: Vec<FieldError>) -> Self {
        Self {
            errors,
            ..Self::new(ErrorCode::ValidationFailed, "Some fields need attention.")
        }
    }

    #[must_use]
    pub fn rate_limited(retry_after_secs: u64) -> Self {
        Self {
            retry_after_secs: Some(retry_after_secs),
            ..Self::new(
                ErrorCode::RateLimited,
                "Too many attempts. Wait a while, then try again.",
            )
        }
    }

    #[must_use]
    pub fn not_found() -> Self {
        Self::new(ErrorCode::NotFound, "There is nothing at this address.")
    }

    /// Logs the cause and hides it from the caller.
    #[must_use]
    pub fn internal(cause: &dyn std::fmt::Display) -> Self {
        tracing::error!(%cause, "request failed");
        Self::new(
            ErrorCode::Internal,
            "Something went wrong on the panel. Its log has the details.",
        )
    }
}

fn status_for(code: ErrorCode) -> StatusCode {
    match code {
        ErrorCode::BadRequest => StatusCode::BAD_REQUEST,
        ErrorCode::ValidationFailed | ErrorCode::ExtensionRefused => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        ErrorCode::ExtensionFailed => StatusCode::BAD_GATEWAY,
        ErrorCode::InvalidCredentials
        | ErrorCode::TwoFactorRequired
        | ErrorCode::InvalidCode
        | ErrorCode::Unauthenticated => StatusCode::UNAUTHORIZED,
        ErrorCode::OriginMismatch | ErrorCode::Forbidden | ErrorCode::TwoFactorSetupRequired => {
            StatusCode::FORBIDDEN
        }
        ErrorCode::NotFound => StatusCode::NOT_FOUND,
        ErrorCode::Conflict
        | ErrorCode::NameTaken
        | ErrorCode::PortTaken
        | ErrorCode::NodeInUse
        | ErrorCode::NodeFull
        | ErrorCode::BudgetFull
        | ErrorCode::TemplateInUse
        | ErrorCode::LastAdmin
        | ErrorCode::UserInUse
        | ErrorCode::StorageInUse
        | ErrorCode::HostInUse
        | ErrorCode::BackupLimit
        | ErrorCode::DomainLimit
        | ErrorCode::DatabaseLimit
        | ErrorCode::PortLimit
        | ErrorCode::MountInUse
        | ErrorCode::AlreadyEnrolled
        | ErrorCode::GrantsChanged
        | ErrorCode::IdempotencyMismatch
        | ErrorCode::FileExists
        | ErrorCode::FileChanged => StatusCode::CONFLICT,
        ErrorCode::DiskFull => StatusCode::INSUFFICIENT_STORAGE,
        ErrorCode::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
        ErrorCode::RequestTimeout => StatusCode::REQUEST_TIMEOUT,
        ErrorCode::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        ErrorCode::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ErrorCode::RateLimited => StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::Unavailable | ErrorCode::NodeOffline => StatusCode::SERVICE_UNAVAILABLE,
        ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let retry_after = self.retry_after_secs;
        let mut response = (status_for(self.code), Json(self)).into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        if let Some(secs) = retry_after {
            headers.insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        response
    }
}

impl From<DbError> for Problem {
    fn from(error: DbError) -> Self {
        Self::internal(&error)
    }
}
