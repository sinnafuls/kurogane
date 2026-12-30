//! Friendly addresses through Cloudflare, as `docs/api/domains.md` describes them.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

/// A Cloudflare API token. The token itself is never sent.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct DnsCredential {
    pub id: Uuid,
    pub name: String,
    pub last_four: String,
    #[serde(with = "time::serde::rfc3339")]
    pub tested_at: OffsetDateTime,
    /// Why the last test failed. Null when it worked.
    #[schema(required)]
    pub problem: Option<String>,
}

#[derive(Clone, Deserialize, ToSchema)]
pub struct CreateDnsCredential {
    #[schema(max_length = 64)]
    pub name: String,
    pub token: String,
}

/// What is left out stays as it is.
#[derive(Clone, Default, Deserialize, ToSchema)]
pub struct UpdateDnsCredential {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
}

/// A domain that a token sees at Cloudflare.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct DnsZone {
    pub zone_id: String,
    pub domain: String,
}

/// A domain that everyone may use.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct SharedDomain {
    pub id: Uuid,
    pub domain: String,
    pub credential_id: Uuid,
    pub enabled: bool,
    /// How many names a server may have on it.
    pub per_server: i16,
    /// On top of `www`, `mail` and `panel`, which are always reserved.
    pub reserved: Vec<String>,
    /// How many names are on it.
    pub used: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateSharedDomain {
    pub credential_id: Uuid,
    pub zone_id: String,
    #[serde(default = "one")]
    #[schema(minimum = 0, maximum = 100)]
    pub per_server: i16,
    #[serde(default)]
    pub reserved: Vec<String>,
}

fn one() -> i16 {
    1
}

/// What is left out stays as it is.
#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct UpdateSharedDomain {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    #[schema(minimum = 0, maximum = 100)]
    pub per_server: Option<i16>,
    #[serde(default)]
    pub reserved: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DomainKind {
    /// With an `SRV` record, so that Minecraft Java players need no port.
    Minecraft,
    Address,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DomainStatus {
    Active,
    Updating,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ServerDomain {
    pub id: Uuid,
    pub hostname: String,
    pub kind: DomainKind,
    /// Where the records lead. Null for the server's own node.
    #[schema(required)]
    pub target: Option<String>,
    /// Whether it is on a shared domain.
    pub shared: bool,
    /// What a player types.
    pub address: String,
    pub status: DomainStatus,
    #[schema(required)]
    pub problem: Option<String>,
    /// The username of whoever made it, while they have an account.
    #[schema(required)]
    pub created_by: Option<String>,
}

/// A shared domain that takes new names, with what this server uses of it.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct DomainChoice {
    pub id: Uuid,
    pub domain: String,
    pub used: i64,
    pub limit: i16,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CredentialRef {
    pub id: Uuid,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ServerDomains {
    pub items: Vec<ServerDomain>,
    pub shared: Vec<DomainChoice>,
    /// The caller's own credentials.
    pub own: Vec<CredentialRef>,
}

/// `domain_id` for a shared domain; `credential_id` and `zone_id`, and `target` if wanted, for
/// an own one.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateServerDomain {
    #[serde(default)]
    pub domain_id: Option<Uuid>,
    #[serde(default)]
    pub credential_id: Option<Uuid>,
    #[serde(default)]
    pub zone_id: Option<String>,
    #[schema(max_length = 253)]
    pub name: String,
    pub kind: DomainKind,
    #[serde(default)]
    pub target: Option<String>,
}
