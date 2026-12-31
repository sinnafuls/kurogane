//! Extensions as `docs/api/extensions.md` describes them.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::Permission;

/// What an extension may ask of the panel. Each names its target; there is no general access.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize, ToSchema)]
pub enum Grant {
    #[serde(rename = "storage")]
    Storage,
    #[serde(rename = "server.read")]
    ServerRead,
    #[serde(rename = "console.write")]
    ConsoleWrite,
    #[serde(rename = "power")]
    Power,
    #[serde(rename = "players.read")]
    PlayersRead,
    #[serde(rename = "server.query")]
    ServerQuery,
    #[serde(rename = "server.votifier")]
    ServerVotifier,
    #[serde(rename = "banners")]
    Banners,
    #[serde(rename = "console.read")]
    ConsoleRead,
    #[serde(rename = "image.write")]
    ImageWrite,
    #[serde(rename = "wipe")]
    Wipe,
    #[serde(rename = "git")]
    Git,
    #[serde(rename = "status")]
    Status,
    #[serde(rename = "servers.own")]
    ServersOwn,
}

impl Grant {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Storage => "storage",
            Self::ServerRead => "server.read",
            Self::ConsoleWrite => "console.write",
            Self::Power => "power",
            Self::PlayersRead => "players.read",
            Self::ServerQuery => "server.query",
            Self::ServerVotifier => "server.votifier",
            Self::Banners => "banners",
            Self::ConsoleRead => "console.read",
            Self::ImageWrite => "image.write",
            Self::Wipe => "wipe",
            Self::Git => "git",
            Self::Status => "status",
            Self::ServersOwn => "servers.own",
        }
    }
}

/// How a game is asked who plays.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum QueryProtocol {
    Java,
    Bedrock,
    Source,
    Fivem,
}

impl QueryProtocol {
    /// Whether it is spoken over UDP, not TCP.
    #[must_use]
    pub fn udp(self) -> bool {
        matches!(self, Self::Bedrock | Self::Source)
    }
}

/// The most players named in one answer of a game.
pub const MAX_QUERY_PLAYERS: usize = 200;

/// A text a game gave, which a stranger wrote: at most 100 characters, without control
/// characters or ones that change the direction of writing.
#[must_use]
pub fn game_text(text: &str) -> String {
    let shown = |c: &char| {
        !c.is_control()
            && !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    text.chars().filter(shown).take(100).collect()
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub enum ExtensionEvent {
    #[serde(rename = "server.state")]
    ServerState,
    #[serde(rename = "server.crashed")]
    ServerCrashed,
    #[serde(rename = "backup.finished")]
    BackupFinished,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub enum SlotKind {
    /// A row under the console.
    #[serde(rename = "console.below")]
    ConsoleBelow,
    /// A page of a server.
    #[serde(rename = "server.tab")]
    ServerTab,
    /// A page for admins.
    #[serde(rename = "admin.page")]
    AdminPage,
    /// A page for whoever is signed in.
    #[serde(rename = "person.page")]
    PersonPage,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ManifestSlot {
    pub slot: SlotKind,
    /// The path of an HTML file in the package.
    pub page: String,
    /// Needed by the two kinds of page.
    #[serde(default)]
    pub title: Option<String>,
    /// Needed by a page of a server: who sees it.
    #[serde(default)]
    pub permission: Option<Permission>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ManifestAction {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettingKind {
    Text,
    Boolean,
    Number,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ManifestSetting {
    pub key: String,
    pub label: String,
    pub kind: SettingKind,
    #[schema(value_type = Object)]
    pub default: Value,
}

/// Who wrote a console line.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PhraseSource {
    /// The game server.
    #[default]
    Server,
    /// The node, such as why it stops a server.
    Daemon,
}

/// Console lines that the extension is told of: those that begin with this.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ManifestPhrase {
    pub id: String,
    pub begins: String,
    #[serde(default)]
    pub source: PhraseSource,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// The version of the interface it was written for.
    pub api: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub licence: String,
    #[serde(default)]
    pub grants: Vec<Grant>,
    #[serde(default)]
    pub events: Vec<ExtensionEvent>,
    #[serde(default)]
    pub slots: Vec<ManifestSlot>,
    #[serde(default)]
    pub actions: Vec<ManifestAction>,
    #[serde(default)]
    pub settings: Vec<ManifestSetting>,
    /// Needs the grant `console.read`.
    #[serde(default)]
    pub phrases: Vec<ManifestPhrase>,
    /// Needs the grant `wipe`.
    #[serde(default)]
    pub wipes: Vec<ManifestWipe>,
}

/// Files that the panel removes when this is asked for.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ManifestWipe {
    pub id: String,
    pub title: String,
    /// The capability a server has to have.
    pub capability: String,
    /// Patterns under the server's folder, in which `*` stands for anything within one part.
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Extension {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub licence: String,
    pub grants: Vec<Grant>,
    pub slots: Vec<ManifestSlot>,
    pub actions: Vec<ManifestAction>,
    pub enabled: bool,
    /// Why it was last switched off or failed.
    #[schema(required)]
    pub last_error: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub failed_at: Option<OffsetDateTime>,
    #[schema(value_type = Object)]
    pub settings: Map<String, Value>,
    pub setting_fields: Vec<ManifestSetting>,
    /// SHA-256 of the package, as in the paths of its files.
    pub hash: String,
    #[serde(with = "time::serde::rfc3339")]
    pub installed_at: OffsetDateTime,
}

/// One that ships with the panel.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct BundledExtension {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    /// Null when it is not installed.
    #[schema(required)]
    pub installed_version: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Extensions {
    /// The panel was started without any.
    pub safe_mode: bool,
    pub installed: Vec<Extension>,
    pub bundled: Vec<BundledExtension>,
}

/// A package that was read and waits for an admin's approval.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Inspection {
    pub id: Uuid,
    pub manifest: Manifest,
    pub hash: String,
    /// The version that is installed now.
    #[schema(required)]
    pub replaces: Option<String>,
    /// Those that the installed version does not have. All of them when none is installed.
    pub new_grants: Vec<Grant>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct InstallExtension {
    pub inspection: Uuid,
    /// What the admin was shown and approves: exactly those of the manifest.
    pub grants: Vec<Grant>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateExtension {
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Only the keys to change.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub settings: Option<Map<String, Value>>,
}

/// The pages of extensions for whoever is signed in.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct PersonExtensions {
    pub items: Vec<ExtensionSlot>,
}

/// A place on the panel's pages that an extension fills.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ExtensionSlot {
    pub extension: String,
    pub name: String,
    pub slot: SlotKind,
    #[schema(required)]
    pub title: Option<String>,
    /// The whole path of the page for the frame.
    pub page: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ServerExtensions {
    pub items: Vec<ExtensionSlot>,
    /// What a schedule of this server may run.
    pub actions: Vec<ExtensionAction>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ExtensionAction {
    /// The extension and the action, as the value of a schedule's step.
    pub value: String,
    pub extension_name: String,
    pub title: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CallExtension {
    #[schema(max_length = 64)]
    pub method: String,
    #[serde(default)]
    #[schema(value_type = Object)]
    pub input: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CallResult {
    #[schema(value_type = Object)]
    pub result: Value,
}
