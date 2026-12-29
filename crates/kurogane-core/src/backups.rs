//! Backups and their storage, as `docs/api/backups.md` describes them.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{api::Job, schedules::present};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BackupStatus {
    Running,
    Complete,
    Failed,
}

/// Where a backup is stored.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub struct StorageRef {
    pub id: Uuid,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Backup {
    pub id: Uuid,
    pub name: String,
    pub status: BackupStatus,
    /// Percent done, while it is running and can tell.
    #[schema(required)]
    pub progress: Option<i16>,
    /// A locked backup is not deleted to make room, and not by hand.
    pub locked: bool,
    #[schema(required)]
    pub size_bytes: Option<i64>,
    /// Of the archive, in lower-case hex.
    #[schema(required)]
    pub sha256: Option<String>,
    /// Null for the node's own disk.
    #[schema(required)]
    pub storage: Option<StorageRef>,
    pub scheduled: bool,
    /// The username. Null for a schedule, and once the account is gone.
    #[schema(required)]
    pub created_by: Option<String>,
    /// Why it failed, or what was left out.
    #[schema(required)]
    pub log: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateBackup {
    #[schema(max_length = 64)]
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct BackupCreated {
    pub backup: Backup,
    pub job: Job,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct UpdateBackup {
    #[serde(default)]
    #[schema(max_length = 64)]
    pub name: Option<String>,
    #[serde(default)]
    pub locked: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct BackupSettings {
    /// Null for the node's own disk.
    #[schema(required)]
    pub storage: Option<StorageRef>,
    /// How many complete backups are kept.
    pub limit: i16,
    /// How many there are.
    pub used: i64,
    /// What the caller may choose, besides the node's own disk.
    pub choices: Vec<StorageRef>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct UpdateBackupSettings {
    /// Left out, it stays. Null is the node's own disk.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<Uuid>)]
    pub storage_id: Option<Option<Uuid>>,
    /// Admins only.
    #[serde(default)]
    #[schema(minimum = 0, maximum = 100)]
    pub limit: Option<i16>,
}

/// S3-compatible storage. The secret key is never sent.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct BackupStorage {
    pub id: Uuid,
    pub name: String,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub path_style: bool,
    pub access_key_id: String,
    pub secret_set: bool,
    /// How many backups are stored there.
    pub backups: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Clone, Deserialize, ToSchema)]
pub struct CreateBackupStorage {
    #[schema(max_length = 64)]
    pub name: String,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub path_style: bool,
    pub access_key_id: String,
    pub secret_access_key: String,
}

/// What is left out stays as it is.
#[derive(Clone, Default, Deserialize, ToSchema)]
pub struct UpdateBackupStorage {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub bucket: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub path_style: Option<bool>,
    #[serde(default)]
    pub access_key_id: Option<String>,
    #[serde(default)]
    pub secret_access_key: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct StorageTest {
    pub ok: bool,
    #[schema(required)]
    pub problem: Option<String>,
}
