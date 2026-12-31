//! The nodes, servers and jobs of the public API, as `docs/api/servers.md` describes them.

use std::collections::BTreeMap;

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, Unexpected, Visitor},
};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{ErrorCode, Permission, lifecycle::State, schedules::present};

/// One page of a list, newest first.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// Send as `cursor` for the next page. Null on the last one.
    #[schema(required)]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeState {
    /// Never enrolled, or its certificate was revoked.
    Pending,
    Online,
    Offline,
}

/// How the daemon that a node runs compares with the one its panel has.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeUpdate {
    Current,
    Available,
    /// The panel has no build for the node's processor.
    Unavailable,
    /// The node is not connected, or does not say which build it runs.
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Node {
    pub id: Uuid,
    pub name: String,
    /// Host name or IP address players connect to.
    pub public_address: String,
    /// Shown as the address of its servers in place of `public_address`.
    #[schema(required)]
    pub public_ip: Option<String>,
    /// How much memory its servers may be given in all. Null for no limit.
    #[schema(required)]
    pub memory_limit_bytes: Option<i64>,
    /// The same for disk.
    #[schema(required)]
    pub disk_limit_bytes: Option<i64>,
    pub state: NodeState,
    pub update: NodeUpdate,
    /// What the node last said about itself. Null until it first connects.
    #[schema(required)]
    pub system: Option<NodeSystem>,
    /// Null unless the node is online.
    #[schema(required)]
    pub usage: Option<NodeUsage>,
    pub server_count: i64,
    /// The directories it allows to be mounted, as it last reported them.
    pub mounts: Vec<String>,
    /// Memory promised to its servers, those that are moving to it among them.
    pub memory_allocated_bytes: i64,
    /// The same for disk.
    pub disk_allocated_bytes: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub last_seen_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct NodeSystem {
    /// The daemon's version.
    pub version: String,
    pub os: String,
    pub arch: String,
    pub cpu_cores: i32,
    pub memory_bytes: i64,
    pub disk_bytes: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct NodeUsage {
    /// Percent of one core.
    pub cpu_percent: f64,
    pub memory_bytes: i64,
    pub disk_bytes: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateNode {
    #[schema(max_length = 64)]
    pub name: String,
    #[schema(max_length = 253)]
    pub public_address: String,
}

/// What is left out stays as it is.
#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct UpdateNode {
    #[serde(default)]
    #[schema(max_length = 64)]
    pub name: Option<String>,
    #[serde(default)]
    #[schema(max_length = 253)]
    pub public_address: Option<String>,
    /// An IP address. Null shows `public_address`.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    pub public_ip: Option<Option<String>>,
    /// Above 0, or null for no limit.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i64>)]
    pub memory_limit_bytes: Option<Option<i64>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i64>)]
    pub disk_limit_bytes: Option<Option<i64>>,
}

// No `Debug`, so that the token cannot end up in a log.
/// A single-use token for a node. It is shown once.
#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct Enrollment {
    pub token: String,
    /// Host and port for `akagane enroll --panel`.
    pub panel_address: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct NodeCreated {
    pub node: Node,
    pub enrollment: Enrollment,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Tcp,
    Udp,
}

/// One port on a node.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Allocation {
    pub id: Uuid,
    pub ip: String,
    pub port: u16,
    pub protocol: Protocol,
    #[schema(required)]
    pub server_id: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateAllocations {
    /// The address on the node to listen on, such as `0.0.0.0`.
    pub ip: String,
    /// One port, or a range such as `25565-25570`.
    pub ports: String,
}

/// One version of a template, as someone creating a server needs it.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Template {
    pub id: Uuid,
    pub slug: String,
    pub version: i32,
    pub source: TemplateSource,
    pub name: String,
    pub description: String,
    /// Two letters for the template's element tile.
    pub symbol: String,
    pub capabilities: Vec<String>,
    /// The group of the template, whatever the version. Null for none.
    #[schema(required)]
    pub group_id: Option<Uuid>,
    /// Servers on any version of the template.
    pub servers: i64,
    /// Those of them that are not on the latest version.
    pub outdated_servers: i64,
    /// Whether the install script runs as root.
    pub install_root: bool,
    /// The first is the default.
    pub images: Vec<TemplateImage>,
    pub variables: Vec<TemplateVariable>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TemplateSource {
    /// Came with the panel.
    Native,
    Egg,
    /// Written by an admin.
    Custom,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct TemplateDetails {
    pub template: Template,
    /// The whole template, with the text of the install script in it.
    pub yaml: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateTemplate {
    pub yaml: String,
    pub source: NewTemplateSource,
    /// The admin has seen the warning about install scripts that run as root.
    #[serde(default)]
    pub accept_root: bool,
    /// The group to put it in, or null for none. Left out, the panel chooses.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<Uuid>)]
    pub group_id: Option<Option<Uuid>>,
}

/// A group that templates are sorted into.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct TemplateGroup {
    pub id: Uuid,
    pub name: String,
    /// How many templates are in it.
    pub templates: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct TemplateGroupName {
    #[schema(min_length = 1, max_length = 40)]
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct TemplateGroupOrder {
    /// Every group once, in the order wanted.
    pub ids: Vec<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct SetTemplateGroup {
    /// Null for no group.
    #[serde(deserialize_with = "Option::deserialize")]
    #[schema(required)]
    pub group_id: Option<Uuid>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NewTemplateSource {
    Egg,
    Custom,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct UpdateTemplate {
    pub yaml: String,
    /// The admin has seen the warning about install scripts that run as root.
    #[serde(default)]
    pub accept_root: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ImportEgg {
    /// The text of the egg's file.
    pub egg: String,
}

/// What an egg becomes. Nothing is stored yet.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct EggImport {
    pub name: String,
    pub symbol: String,
    /// Such as `PTDL_v2`.
    pub format: String,
    pub yaml: String,
    pub report: Vec<ImportItem>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ImportItem {
    pub outcome: ImportOutcome,
    pub title: String,
    pub detail: String,
    /// The part of the template it is about, such as `variables.PASSWORD`.
    #[schema(required)]
    pub field: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImportOutcome {
    Converted,
    Review,
    Dropped,
}

/// How a server is started.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Startup {
    pub template_id: Uuid,
    pub template_version: i32,
    /// Null when the server is on the latest version.
    #[schema(required)]
    pub latest_template_id: Option<Uuid>,
    /// With `{{NAME}}` in place of values.
    pub command: String,
    /// The template's own command.
    pub default_command: String,
    pub image: String,
    pub images: Vec<TemplateImage>,
    pub variables: Vec<StartupVariable>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct StartupVariable {
    #[serde(flatten)]
    pub variable: TemplateVariable,
    pub value: String,
}

/// What is left out stays as it is.
#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct UpdateStartup {
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub variables: BTreeMap<String, String>,
    /// Admins only. Null goes back to the template's.
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<String>)]
    pub command: Option<Option<String>>,
}

/// Tells null from left out.
fn given<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(from).map(Some)
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct UpgradeServer {
    /// The latest version of the server's own template.
    pub template_id: Uuid,
    #[serde(default)]
    pub variables: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct TemplateImage {
    pub label: String,
    pub image: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct TemplateVariable {
    pub key: String,
    pub label: String,
    pub description: String,
    pub default: String,
    /// Whether people other than admins may change it.
    pub editable: bool,
    /// Whether only admins see it.
    pub hidden: bool,
    /// Whether it may be empty, whatever the rules say.
    pub optional: bool,
    pub rules: VariableRules,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VariableRules {
    /// Lengths in characters.
    String {
        min: usize,
        max: usize,
        /// A regular expression, in the syntax of Rust's `regex`, that has to match somewhere in
        /// the value. The panel checks it.
        #[schema(required)]
        pattern: Option<String>,
    },
    Integer {
        min: i64,
        max: i64,
    },
    /// With or without decimals.
    Number {
        min: f64,
        max: f64,
    },
    /// `true` or `false`, or `1` or `0` with `digits`.
    Boolean {
        must_be_true: bool,
        digits: bool,
    },
    Choice {
        options: Vec<String>,
    },
}

/// A lifecycle state, or `unknown` while the server's node is offline.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ServerState {
    Created,
    Installing,
    InstallFailed,
    Offline,
    Starting,
    Running,
    Stopping,
    Crashed,
    Unknown,
}

impl From<State> for ServerState {
    fn from(state: State) -> Self {
        match state {
            State::Created => Self::Created,
            State::Installing => Self::Installing,
            State::InstallFailed => Self::InstallFailed,
            State::Offline => Self::Offline,
            State::Starting => Self::Starting,
            State::Running => Self::Running,
            State::Stopping => Self::Stopping,
            State::Crashed => Self::Crashed,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub struct Limits {
    #[serde(default, deserialize_with = "unset_i64")]
    #[schema(required)]
    pub memory_bytes: i64,
    /// Percent of one core.
    #[serde(default, deserialize_with = "unset_i32")]
    #[schema(required)]
    pub cpu_percent: i32,
    #[serde(default, deserialize_with = "unset_i64")]
    #[schema(required)]
    pub disk_bytes: i64,
}

// A limit that is null or left out is 0, which validation refuses on its field: a server has no
// "unlimited".
fn unset_i64<'de, D: Deserializer<'de>>(from: D) -> Result<i64, D::Error> {
    #[derive(Deserialize)]
    struct Number(#[serde(deserialize_with = "saturating_i64")] i64);
    Ok(Option::<Number>::deserialize(from)?.map_or(0, |n| n.0))
}

fn unset_i32<'de, D: Deserializer<'de>>(from: D) -> Result<i32, D::Error> {
    #[derive(Deserialize)]
    struct Number(#[serde(deserialize_with = "saturating_i32")] i32);
    Ok(Option::<Number>::deserialize(from)?.map_or(0, |n| n.0))
}

// A number too large or small for its field must not make the whole body malformed: it is
// turned into one that validation refuses, so that the answer names the field.

/// A whole number of any size.
struct Whole;

impl Visitor<'_> for Whole {
    type Value = i128;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a whole number")
    }

    fn visit_i64<E>(self, number: i64) -> Result<i128, E> {
        Ok(number.into())
    }

    fn visit_u64<E>(self, number: u64) -> Result<i128, E> {
        Ok(number.into())
    }

    /// JSON reads an integer beyond 64 bits as a float. Other floats stay refused.
    fn visit_f64<E: de::Error>(self, number: f64) -> Result<i128, E> {
        // Inclusive, because the integers just past either end round to it.
        let beyond = number <= i64::MIN as f64 || number >= u64::MAX as f64;
        if beyond && number.fract() == 0.0 {
            Ok(number as i128)
        } else {
            Err(E::invalid_type(Unexpected::Float(number), &self))
        }
    }
}

pub(crate) fn saturating_i64<'de, D: Deserializer<'de>>(from: D) -> Result<i64, D::Error> {
    let number = from.deserialize_i64(Whole)?;
    Ok(number.clamp(i64::MIN.into(), i64::MAX.into()) as i64)
}

pub(crate) fn saturating_i32<'de, D: Deserializer<'de>>(from: D) -> Result<i32, D::Error> {
    let number = from.deserialize_i32(Whole)?;
    Ok(number.clamp(i32::MIN.into(), i32::MAX.into()) as i32)
}

/// A number that is no port becomes 0, which no server may use.
pub(crate) fn port<'de, D: Deserializer<'de>>(from: D) -> Result<Option<u16>, D::Error> {
    struct Port;

    impl<'de> Visitor<'de> for Port {
        type Value = Option<u16>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a port or null")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D: Deserializer<'de>>(self, from: D) -> Result<Self::Value, D::Error> {
            let number = from.deserialize_u16(Whole)?;
            Ok(Some(u16::try_from(number).unwrap_or(0)))
        }
    }

    from.deserialize_option(Port)
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Server {
    pub id: Uuid,
    pub name: String,
    pub owner_id: Uuid,
    pub node: ServerNode,
    pub template: ServerTemplate,
    pub image: String,
    /// IP address or host name, and port, that players connect to.
    pub address: String,
    /// What a player types for its oldest friendly address that works.
    #[schema(required)]
    pub domain: Option<String>,
    pub limits: Limits,
    pub status: ServerStatus,
    /// As `status.asleep`.
    pub asleep: bool,
    /// Null when there is no reading, as when the server is off.
    #[schema(required)]
    pub stats: Option<ServerStats>,
    pub suspended: bool,
    pub tags: Vec<String>,
    /// What the caller may do with this server now.
    pub permissions: Vec<Permission>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ServerNode {
    pub id: Uuid,
    pub name: String,
}

/// The template version the server was made with.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ServerTemplate {
    pub id: Uuid,
    pub name: String,
    pub symbol: String,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ServerStatus {
    pub state: ServerState,
    #[serde(with = "time::serde::rfc3339")]
    pub changed_at: OffsetDateTime,
    /// Null unless the server is live.
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub started_at: Option<OffsetDateTime>,
    /// Of the last container that ended.
    #[schema(required)]
    pub exit_code: Option<i64>,
    pub out_of_memory: bool,
    /// Why an install or a start failed.
    #[schema(required)]
    pub problem: Option<String>,
    /// Stopped because nobody played, and waiting for someone to join. Only while `offline`.
    pub asleep: bool,
}

/// When a server sleeps.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, ToSchema)]
pub struct SleepSettings {
    /// Of nobody playing. Null for never.
    #[schema(required, minimum = 5, maximum = 1440)]
    pub after_minutes: Option<u32>,
    /// Whether this kind of server can sleep.
    pub available: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetSleep {
    /// 5 to 1440, or null for never.
    #[serde(deserialize_with = "Option::deserialize")]
    #[schema(required, minimum = 5, maximum = 1440)]
    pub after_minutes: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ServerStats {
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    /// Percent of one core.
    pub cpu_percent: f64,
    pub memory_bytes: i64,
    /// Received and sent together.
    pub network_bytes_per_second: f64,
    pub disk_bytes: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateServer {
    #[schema(max_length = 64)]
    pub name: String,
    pub template_id: Uuid,
    pub node_id: Uuid,
    /// The lowest free port when left out.
    #[serde(default, deserialize_with = "port")]
    pub port: Option<u16>,
    /// One of the template's images. Its default when left out.
    #[serde(default)]
    pub image: Option<String>,
    pub limits: Limits,
    /// By variable key. The template's defaults fill in the rest.
    #[serde(default)]
    pub variables: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ServerCreated {
    pub server: Server,
    pub job: Job,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BulkAction {
    Start,
    Stop,
    Restart,
    Kill,
    Command,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BulkRequest {
    /// 1 to 100, each once.
    pub server_ids: Vec<Uuid>,
    pub action: BulkAction,
    /// For `command` only, by the rules of the console.
    #[serde(default)]
    pub command: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct ServerCounts {
    pub total: i64,
    pub running: i64,
    /// Off and not asleep.
    pub offline: i64,
    pub crashed: i64,
    pub asleep: i64,
    /// Counted whatever else they are.
    pub suspended: i64,
    /// Their node is not connected, so they are in none of the states above.
    pub unknown: i64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct NodeCounts {
    pub total: i64,
    pub online: i64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct BackupTotals {
    pub count: i64,
    pub size_bytes: i64,
}

/// Port numbers, on each address.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct PortCounts {
    pub used: i64,
    pub total: i64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, ToSchema)]
pub struct Capacity {
    /// Null unless the node is online.
    #[schema(required)]
    pub used: Option<i64>,
    /// Promised to its servers.
    pub allocated: i64,
    /// Null until the node first connects.
    #[schema(required)]
    pub total: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct NodeOverview {
    pub id: Uuid,
    pub name: String,
    pub state: NodeState,
    pub servers: i64,
    pub ports: PortCounts,
    pub memory: Capacity,
    pub disk: Capacity,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Overview {
    pub servers: ServerCounts,
    pub users: i64,
    pub nodes: NodeCounts,
    pub databases: i64,
    pub backups: BackupTotals,
    pub ports: PortCounts,
    /// By name.
    pub per_node: Vec<NodeOverview>,
}

/// What is running, and where its source is.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct About {
    pub version: String,
    /// The 40 hex digits of the commit the build is from. Null when the build was not told.
    #[schema(required)]
    pub commit: Option<String>,
    /// As an SPDX identifier.
    pub licence: String,
    /// Where the source of the running build is.
    pub source_url: String,
}

/// The SFTP server that files are about to be read from.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportCheck {
    /// A name or an address.
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ImportFingerprint {
    /// Of its host key, as `SHA256:` and base64.
    pub fingerprint: String,
}

/// Where to read a server's files from. Has no `Debug`, so that the password is never written
/// out.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportFromSftp {
    pub host: String,
    pub port: u16,
    pub username: String,
    /// Passed to the node and not kept.
    pub password: String,
    /// `/` when left out.
    #[serde(default)]
    pub directory: Option<String>,
    /// Of the host key, as confirmed.
    pub fingerprint: String,
    /// The server's name.
    pub name: String,
}

/// A copy of a server.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CloneServer {
    #[schema(min_length = 1, max_length = 64)]
    pub name: String,
    /// The source's when left out.
    #[serde(default)]
    pub node_id: Option<Uuid>,
    /// The source's when left out.
    #[serde(default)]
    pub owner_id: Option<Uuid>,
}

/// Names the server that is about to lose its data.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ConfirmName {
    pub name: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PowerAction {
    Start,
    Stop,
    Restart,
    Kill,
}

impl PowerAction {
    #[must_use]
    pub fn permission(self) -> Permission {
        match self {
            Self::Start => Permission::PowerStart,
            Self::Stop => Permission::PowerStop,
            Self::Restart => Permission::PowerRestart,
            Self::Kill => Permission::PowerKill,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct PowerRequest {
    pub action: PowerAction,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct JobStarted {
    pub job: Job,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Install,
    Reinstall,
    Delete,
    /// Packs files into an archive.
    Compress,
    /// Unpacks an archive.
    Extract,
    Backup,
    /// Replaces the server's files with those of a backup.
    Restore,
    /// Takes the server to another node.
    Move,
    /// Fills a new server with another one's files.
    Clone,
    /// Copies a server's files from another panel's node.
    Import,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
}

/// Work that takes a while.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Job {
    pub id: Uuid,
    pub kind: JobKind,
    pub server_id: Uuid,
    pub status: JobStatus,
    /// Percent done, for work that can tell.
    #[schema(required)]
    pub progress: Option<i16>,
    /// Present only when it failed.
    #[schema(required)]
    pub error: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConsoleSource {
    Server,
    Install,
    /// Written by the daemon about the server.
    Daemon,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ConsoleLine {
    /// Rises by one per line.
    pub seq: u64,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub source: ConsoleSource,
    /// Untrusted output.
    pub text: String,
}

/// The latest console lines with secrets hidden, as for a shared log.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct RedactedConsole {
    /// Oldest first. Their text is untrusted.
    pub lines: Vec<ConsoleLine>,
}

/// A text file with secrets hidden, as for a shared log.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct RedactedFile {
    pub path: String,
    /// Untrusted. Whole lines only.
    pub text: String,
    /// Of the whole file.
    pub size_bytes: u64,
    /// There is more of the file than `text` holds.
    pub cut: bool,
}

/// What the panel sends over a server's WebSocket.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SocketMessage {
    Console {
        lines: Vec<ConsoleLine>,
    },
    /// Lines this browser will not get.
    Skipped {
        count: u64,
    },
    Stats(ServerStats),
    State(ServerStatus),
    Job {
        job: Job,
    },
    /// A change has moved on.
    Change {
        change: crate::changes::Change,
    },
    /// About the last command.
    Error {
        code: ErrorCode,
        detail: String,
    },
}

/// What a browser sends over a server's WebSocket.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SocketCommand {
    Command {
        #[schema(min_length = 1, max_length = 1024)]
        text: String,
    },
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use time::macros::datetime;

    use super::{ServerState, ServerStatus, SocketCommand, SocketMessage};
    use crate::lifecycle::State;

    #[test]
    fn socket_messages_are_flat_and_told_apart_by_type() {
        let message = SocketMessage::State(ServerStatus {
            state: ServerState::Running,
            changed_at: datetime!(2026-12-27 01:02:03 UTC),
            started_at: None,
            exit_code: None,
            out_of_memory: false,
            problem: None,
            asleep: false,
        });
        assert_eq!(
            serde_json::to_value(message).expect("serialises"),
            json!({
                "type": "state", "state": "running", "changed_at": "2026-12-27T01:02:03Z",
                "started_at": null, "exit_code": null, "out_of_memory": false, "problem": null,
                "asleep": false
            })
        );
        let read = serde_json::from_value::<SocketCommand>;
        assert!(read(json!({"type": "command", "text": "say hi"})).is_ok());
        assert!(read(json!({"type": "command", "text": "x", "extra": 1})).is_err());
        assert!(read(json!({"type": "other"})).is_err());
    }

    #[test]
    fn api_states_are_named_like_lifecycle_states() {
        for state in State::ALL {
            assert_eq!(
                serde_json::to_value(ServerState::from(state)).expect("serialises"),
                state.as_str()
            );
        }
    }
}
