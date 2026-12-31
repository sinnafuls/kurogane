//! Accounts, API keys, members and the audit log of the public API, as `docs/api/accounts.md` and
//! `docs/api/members.md` describe them. Types that carry a secret have no `Debug`.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{Permission, User};

/// One page of a list that also says how long the list is.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CountedPage<T> {
    pub items: Vec<T>,
    /// Send as `cursor` for the next page. Null on the last one.
    #[schema(required)]
    pub next_cursor: Option<String>,
    /// How many match. Null above 10,000.
    #[schema(required)]
    pub total: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Account {
    pub user: User,
    #[serde(with = "time::serde::rfc3339")]
    pub password_changed_at: OffsetDateTime,
    pub two_factor: bool,
    /// The rules ask it of this person, so it cannot be turned off.
    pub two_factor_required: bool,
    /// 0 while two-factor is off.
    pub recovery_codes_left: i64,
    /// Whether someone who reads mail at the address has shown that it is theirs.
    pub email_confirmed: bool,
    /// The new address that waits for its link.
    #[schema(required)]
    pub email_pending: Option<String>,
}

#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct TwoFactorSetup {
    /// Base32, for typing in.
    pub secret: String,
    pub otpauth_url: String,
    /// The same address as a QR code: rows of `0` and `1`, without a margin.
    pub qr: Vec<String>,
}

/// Shown once.
#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct RecoveryCodes {
    pub codes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Session {
    pub id: Uuid,
    /// The one that asks.
    pub current: bool,
    pub ip: String,
    pub user_agent: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub last_seen_at: OffsetDateTime,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ApiKey {
    pub id: Uuid,
    pub name: String,
    /// The first characters of the key.
    pub prefix: String,
    pub permissions: Vec<Permission>,
    /// What it may do that is not on one server.
    pub scopes: Vec<crate::budgets::KeyScope>,
    /// Null for every server its owner may use.
    #[schema(required)]
    pub server_ids: Option<Vec<Uuid>>,
    pub admin: bool,
    /// Addresses or CIDR ranges it may be used from. Empty for anywhere.
    pub allowed_ips: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub last_used_at: Option<OffsetDateTime>,
}

#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct ApiKeyCreated {
    pub api_key: ApiKey,
    /// The whole key. Shown once.
    pub key: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequireTwoFactor {
    Nobody,
    Admins,
    Everyone,
}

impl RequireTwoFactor {
    #[must_use]
    pub fn applies_to(self, is_admin: bool) -> bool {
        match self {
            Self::Nobody => false,
            Self::Admins => is_admin,
            Self::Everyone => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub struct SignInRules {
    pub require_two_factor: RequireTwoFactor,
    /// 1, 3 or 7.
    pub invite_days: i16,
}

/// A person, as admins see them.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct UserEntry {
    pub user: User,
    pub email_confirmed: bool,
    pub two_factor: bool,
    /// Servers they own.
    pub server_count: i64,
    /// When one of their sessions was last used. Null when they have none.
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub last_active_at: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Invite {
    pub id: Uuid,
    pub email: String,
    pub is_admin: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

/// A one-time link. Shown once.
#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct Link {
    /// Null when the link went out by email.
    #[schema(required)]
    pub url: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct InviteCreated {
    pub invite: Invite,
    pub link: Link,
}

/// Someone who may use a server.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Member {
    pub user_id: Uuid,
    pub username: String,
    /// Null for everyone but admins.
    #[schema(required)]
    pub email: Option<String>,
    /// The address of their picture.
    #[schema(required)]
    pub avatar: Option<String>,
    pub is_owner: bool,
    /// What they may do while the server is not suspended.
    pub permissions: Vec<Permission>,
    /// Null for the owner.
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub added_at: Option<OffsetDateTime>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditCategory {
    SignIn,
    Admin,
    Key,
    Server,
}

/// Where an entry is listed in the activity of a server.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActivityArea {
    Power,
    Files,
    Console,
    Settings,
    /// Backups and databases.
    Data,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    User,
    ApiKey,
    /// The panel by itself.
    System,
    Node,
    /// A failed sign-in.
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct AuditActor {
    pub kind: ActorKind,
    #[schema(required)]
    pub id: Option<Uuid>,
    /// As it was then. For an API key, its owner's.
    #[schema(required)]
    pub name: Option<String>,
    #[schema(required)]
    pub api_key_name: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    User,
    Invite,
    ApiKey,
    Server,
    Node,
    Template,
    Settings,
    BackupStorage,
    DatabaseHost,
    Mount,
    SshKey,
    DnsCredential,
    SharedDomain,
    NotificationTarget,
    Integration,
    Extension,
    PrivateNetwork,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct AuditTarget {
    pub kind: TargetKind,
    #[schema(required)]
    pub id: Option<Uuid>,
    /// As it was then.
    #[schema(required)]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct AuditEntry {
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub category: AuditCategory,
    #[schema(required)]
    pub area: Option<ActivityArea>,
    /// Such as `member.update`; `docs/api/members.md` lists them.
    pub action: String,
    pub actor: AuditActor,
    #[schema(required)]
    pub target: Option<AuditTarget>,
    #[schema(required)]
    pub ip: Option<String>,
    #[schema(value_type = Object)]
    pub details: serde_json::Map<String, serde_json::Value>,
}
