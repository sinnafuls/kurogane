use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Stable, machine-readable reason for a failed request. Clients branch on this, never on text.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The request body is not valid JSON or has the wrong shape.
    BadRequest,
    /// One or more fields are invalid; see `errors`.
    ValidationFailed,
    /// The username, email or password is wrong. Deliberately does not say which.
    InvalidCredentials,
    /// The password is right, and a code is needed too.
    TwoFactorRequired,
    /// The password is right, but the two-factor code is wrong or was used before.
    InvalidCode,
    /// Nothing else can be done until two-factor is set up.
    TwoFactorSetupRequired,
    /// No valid session.
    Unauthenticated,
    /// The `Origin` header is missing or does not match the panel's public address.
    OriginMismatch,
    /// Nothing here, or nothing the caller may see.
    NotFound,
    /// The caller may see this but not do that with it.
    Forbidden,
    /// The server's state, or work already under way, does not allow this.
    Conflict,
    NameTaken,
    PortTaken,
    /// The node still has servers.
    NodeInUse,
    /// The node's limit leaves no room for this.
    NodeFull,
    /// The owner's budget leaves no room for this.
    BudgetFull,
    /// Servers were made with the template.
    TemplateInUse,
    /// The panel would be left without an admin.
    LastAdmin,
    /// The person still owns servers.
    UserInUse,
    /// Backups are stored there, or a server is set to use it.
    StorageInUse,
    /// The host still has databases.
    HostInUse,
    /// The server may have no more backups, and none can make room.
    BackupLimit,
    /// The server may have no more names.
    DomainLimit,
    /// The server may have no more databases.
    DatabaseLimit,
    /// The server may have no more extra ports.
    PortLimit,
    /// Servers use the mount.
    MountInUse,
    /// The node has a certificate; revoke it first.
    AlreadyEnrolled,
    /// The `Idempotency-Key` was used before with another body.
    IdempotencyMismatch,
    /// The approved grants are not those that the extension asks for.
    GrantsChanged,
    /// The extension said no; `detail` is its own text.
    ExtensionRefused,
    /// The extension crashed or took too long.
    ExtensionFailed,
    /// The server's node is not connected.
    NodeOffline,
    /// Something of that name is already there.
    FileExists,
    /// The file is not the version the caller named in `If-Match`.
    FileChanged,
    /// The server's disk limit does not leave room for this.
    DiskFull,
    MethodNotAllowed,
    /// The request body did not arrive in time.
    RequestTimeout,
    PayloadTooLarge,
    UnsupportedMediaType,
    /// Too many attempts; see the `Retry-After` header.
    RateLimited,
    /// The panel cannot reach something it depends on, such as its database.
    Unavailable,
    Internal,
}

impl ErrorCode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadRequest => "bad_request",
            Self::ValidationFailed => "validation_failed",
            Self::InvalidCredentials => "invalid_credentials",
            Self::TwoFactorRequired => "two_factor_required",
            Self::InvalidCode => "invalid_code",
            Self::TwoFactorSetupRequired => "two_factor_setup_required",
            Self::Unauthenticated => "unauthenticated",
            Self::OriginMismatch => "origin_mismatch",
            Self::NotFound => "not_found",
            Self::Forbidden => "forbidden",
            Self::Conflict => "conflict",
            Self::NameTaken => "name_taken",
            Self::PortTaken => "port_taken",
            Self::NodeInUse => "node_in_use",
            Self::NodeFull => "node_full",
            Self::BudgetFull => "budget_full",
            Self::TemplateInUse => "template_in_use",
            Self::LastAdmin => "last_admin",
            Self::UserInUse => "user_in_use",
            Self::StorageInUse => "storage_in_use",
            Self::HostInUse => "host_in_use",
            Self::BackupLimit => "backup_limit",
            Self::DomainLimit => "domain_limit",
            Self::DatabaseLimit => "database_limit",
            Self::PortLimit => "port_limit",
            Self::MountInUse => "mount_in_use",
            Self::AlreadyEnrolled => "already_enrolled",
            Self::IdempotencyMismatch => "idempotency_mismatch",
            Self::GrantsChanged => "grants_changed",
            Self::ExtensionRefused => "extension_refused",
            Self::ExtensionFailed => "extension_failed",
            Self::NodeOffline => "node_offline",
            Self::FileExists => "file_exists",
            Self::FileChanged => "file_changed",
            Self::DiskFull => "disk_full",
            Self::MethodNotAllowed => "method_not_allowed",
            Self::RequestTimeout => "request_timeout",
            Self::PayloadTooLarge => "payload_too_large",
            Self::UnsupportedMediaType => "unsupported_media_type",
            Self::RateLimited => "rate_limited",
            Self::Unavailable => "unavailable",
            Self::Internal => "internal",
        }
    }
}

/// What is wrong with one field of a request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub struct FieldError {
    /// Name of the field in the request body.
    pub field: String,
    /// A sentence to show beside the field.
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::ErrorCode;

    #[test]
    fn as_str_matches_the_serialised_form() {
        for code in [
            ErrorCode::BadRequest,
            ErrorCode::ValidationFailed,
            ErrorCode::InvalidCredentials,
            ErrorCode::TwoFactorRequired,
            ErrorCode::InvalidCode,
            ErrorCode::TwoFactorSetupRequired,
            ErrorCode::Unauthenticated,
            ErrorCode::OriginMismatch,
            ErrorCode::NotFound,
            ErrorCode::Forbidden,
            ErrorCode::Conflict,
            ErrorCode::NameTaken,
            ErrorCode::PortTaken,
            ErrorCode::NodeInUse,
            ErrorCode::NodeFull,
            ErrorCode::BudgetFull,
            ErrorCode::TemplateInUse,
            ErrorCode::LastAdmin,
            ErrorCode::UserInUse,
            ErrorCode::StorageInUse,
            ErrorCode::HostInUse,
            ErrorCode::BackupLimit,
            ErrorCode::DomainLimit,
            ErrorCode::DatabaseLimit,
            ErrorCode::AlreadyEnrolled,
            ErrorCode::IdempotencyMismatch,
            ErrorCode::NodeOffline,
            ErrorCode::FileExists,
            ErrorCode::FileChanged,
            ErrorCode::DiskFull,
            ErrorCode::MethodNotAllowed,
            ErrorCode::RequestTimeout,
            ErrorCode::PayloadTooLarge,
            ErrorCode::UnsupportedMediaType,
            ErrorCode::RateLimited,
            ErrorCode::Unavailable,
            ErrorCode::Internal,
        ] {
            let json = serde_json::to_string(&code).expect("serialises");
            assert_eq!(json, format!("\"{}\"", code.as_str()));
        }
    }
}
