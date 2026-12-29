//! Copying servers from a Pterodactyl panel, as `docs/api/migration.md` describes it. Types that
//! carry a secret have no `Debug`.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::api::Limits;

#[derive(Deserialize, Serialize, ToSchema)]
pub struct CreateMigration {
    /// The address of the other panel, `https` or `http`.
    #[schema(max_length = 2048)]
    pub url: String,
    /// An account key (`ptlc_`) of an administrator there.
    #[schema(format = Password)]
    pub api_key: String,
    /// That person's own password, which SFTP needs.
    #[schema(format = Password, max_length = 1024)]
    pub password: String,
}

/// A node of the other panel.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct SourceNode {
    pub id: i64,
    pub name: String,
    pub host: String,
    pub sftp_port: u16,
}

/// A server of the other panel.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct SourceServer {
    pub id: String,
    pub name: String,
    pub node_id: i64,
    pub owner_email: String,
    /// The name of its egg.
    pub template: String,
    /// What it does there, such as `offline` or `running`. Null while that is not known.
    #[schema(required)]
    pub state: Option<String>,
    /// As the source has them. 0 is no limit there.
    pub limits: Limits,
    /// The primary one first.
    pub ports: Vec<u16>,
    /// Why it cannot be copied.
    pub problems: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CopyStatus {
    Waiting,
    Copying,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct MigrationServer {
    pub id: Uuid,
    pub source_id: String,
    pub name: String,
    pub status: CopyStatus,
    /// Of 100.
    pub progress: i16,
    /// Null until it is made, and once it is gone.
    #[schema(required)]
    pub server_id: Option<Uuid>,
    #[schema(required)]
    pub error: Option<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Migration {
    pub id: Uuid,
    pub url: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Whether the key and password are still held. Copying needs them.
    pub connected: bool,
    /// Empty when not connected.
    pub nodes: Vec<SourceNode>,
    /// Empty when not connected.
    pub available: Vec<SourceServer>,
    pub servers: Vec<MigrationServer>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct AskHostKey {
    pub source_node_id: i64,
    /// The node that is to read from it.
    pub node_id: Uuid,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct SourceHostKey {
    /// `SHA256:` and base64.
    pub fingerprint: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CopyServer {
    pub source_id: String,
    /// Needed where the source has none, or one that is not accepted here.
    #[serde(default)]
    pub limits: Option<Limits>,
    /// Copy it although it is not off on the source.
    #[serde(default)]
    pub accept_running: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CopyServers {
    pub node_id: Uuid,
    /// The host key of the source node, `SHA256:` and base64.
    pub fingerprint: String,
    #[schema(min_items = 1, max_items = 50)]
    pub servers: Vec<CopyServer>,
    /// For the schedules.
    pub time_zone: String,
}

/// For someone who got an account, to set its password. Shown this once.
#[derive(Deserialize, Serialize, ToSchema)]
pub struct PersonLink {
    pub username: String,
    pub email: String,
    /// Null when it was sent by email.
    #[schema(required)]
    pub url: Option<String>,
}

#[derive(Deserialize, Serialize, ToSchema)]
pub struct Copying {
    pub servers: Vec<MigrationServer>,
    pub links: Vec<PersonLink>,
}
