//! Databases for servers and the hosts they are on, as `docs/api/databases.md` describes them.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::schedules::present;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseStatus {
    Creating,
    Ready,
}

/// What someone who uses a database needs to know of its host.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct DatabaseHostRef {
    pub id: Uuid,
    pub name: String,
    /// Where game servers connect.
    pub address: String,
    pub port: u16,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Database {
    pub id: Uuid,
    /// As it is called on the host.
    pub name: String,
    pub note: String,
    pub username: String,
    /// `%` for any address.
    pub connect_from: String,
    pub host: DatabaseHostRef,
    pub status: DatabaseStatus,
    /// Null when the host did not answer in time.
    #[schema(required)]
    pub size_bytes: Option<i64>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct DatabaseList {
    pub items: Vec<Database>,
    /// How many the server may have.
    pub limit: i16,
    /// The hosts that the server may use.
    pub hosts: Vec<DatabaseHostRef>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateDatabase {
    /// The panel chooses when left out.
    #[serde(default)]
    pub host_id: Option<Uuid>,
    #[schema(max_length = 32)]
    pub name: String,
    #[serde(default)]
    #[schema(max_length = 100)]
    pub note: String,
    /// `%` for any address.
    pub connect_from: String,
}

#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct DatabasePassword {
    pub password: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, ToSchema)]
pub struct DatabaseSettings {
    #[schema(minimum = 0, maximum = 100)]
    pub limit: i16,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseTls {
    Off,
    /// Encrypted, the certificate not checked.
    Required,
    Verified,
}

/// A MySQL or MariaDB server. Its password is never sent.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct DatabaseHost {
    pub id: Uuid,
    pub name: String,
    /// Where the panel connects.
    pub address: String,
    pub port: u16,
    /// Where game servers connect, when that is another address.
    #[schema(required)]
    pub public_address: Option<String>,
    #[schema(required)]
    pub public_port: Option<u16>,
    pub tls: DatabaseTls,
    pub username: String,
    pub password_set: bool,
    /// Null for servers on every node.
    #[schema(required)]
    pub node_id: Option<Uuid>,
    pub databases: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Clone, Deserialize, ToSchema)]
pub struct CreateDatabaseHost {
    #[schema(max_length = 64)]
    pub name: String,
    pub address: String,
    pub port: u16,
    #[serde(default)]
    pub public_address: Option<String>,
    #[serde(default)]
    pub public_port: Option<u16>,
    pub tls: DatabaseTls,
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub node_id: Option<Uuid>,
}

/// What is left out stays as it is. Null clears what may be null.
#[derive(Clone, Default, Deserialize, ToSchema)]
pub struct UpdateDatabaseHost {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    pub public_address: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<u16>)]
    pub public_port: Option<Option<u16>>,
    #[serde(default)]
    pub tls: Option<DatabaseTls>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<Uuid>)]
    pub node_id: Option<Option<Uuid>>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct DatabaseHostTest {
    pub ok: bool,
    #[schema(required)]
    pub problem: Option<String>,
    /// Such as "11.8.3-MariaDB".
    #[schema(required)]
    pub version: Option<String>,
}

/// What an import of SQL did.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, ToSchema)]
pub struct SqlImported {
    /// How many statements were run.
    pub statements: u64,
}
