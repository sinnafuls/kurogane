//! Mods, plugins and modpacks from Modrinth, CurseForge, FTB and Hangar, and the admin's
//! settings for them.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::schedules::present;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Modrinth,
    Curseforge,
    Ftb,
    Hangar,
    /// Plugins for the game Rust.
    Umod,
}

impl Source {
    pub const ALL: [Self; 5] = [
        Self::Modrinth,
        Self::Curseforge,
        Self::Ftb,
        Self::Hangar,
        Self::Umod,
    ];

    /// The name in addresses and in the database.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Modrinth => "modrinth",
            Self::Curseforge => "curseforge",
            Self::Ftb => "ftb",
            Self::Hangar => "hangar",
            Self::Umod => "umod",
        }
    }

    /// The name people know it by.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Modrinth => "Modrinth",
            Self::Curseforge => "CurseForge",
            Self::Ftb => "FTB",
            Self::Hangar => "Hangar",
            Self::Umod => "uMod",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|source| source.as_str() == name)
    }

    #[must_use]
    pub fn provides(self) -> &'static [Provides] {
        use Provides::{Modpacks, Mods, Plugins};
        match self {
            Self::Modrinth | Self::Curseforge => &[Mods, Plugins, Modpacks],
            Self::Ftb => &[Modpacks],
            Self::Hangar | Self::Umod => &[Plugins],
        }
    }

    /// Whether it has keys at all.
    #[must_use]
    pub fn takes_key(self) -> bool {
        matches!(self, Self::Curseforge | Self::Ftb)
    }

    /// Whether it does nothing without one.
    #[must_use]
    pub fn needs_key(self) -> bool {
        self == Self::Curseforge
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Provides {
    Mods,
    Plugins,
    Modpacks,
}

/// One source, as an admin sees it.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct IntegrationSource {
    pub source: Source,
    pub enabled: bool,
    pub provides: Vec<Provides>,
    pub needs_key: bool,
    #[schema(required)]
    pub last_four: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub tested_at: Option<OffsetDateTime>,
    #[schema(required)]
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Integrations {
    pub sources: Vec<IntegrationSource>,
    /// Null for every Minecraft template.
    #[schema(required)]
    pub templates: Option<Vec<Uuid>>,
    pub members_may_install: bool,
    pub backup_first: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct UpdateIntegrations {
    /// Null for every Minecraft template.
    #[serde(default, deserialize_with = "present")]
    #[schema(required = false, value_type = Option<Vec<Uuid>>)]
    pub templates: Option<Option<Vec<Uuid>>>,
    #[serde(default)]
    pub members_may_install: Option<bool>,
    #[serde(default)]
    pub backup_first: Option<bool>,
}

#[derive(Clone, Default, Deserialize, Serialize, ToSchema)]
pub struct UpdateIntegration {
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Null removes it.
    #[serde(default, deserialize_with = "present")]
    #[schema(required = false, value_type = Option<String>)]
    pub key: Option<Option<String>>,
}

impl std::fmt::Debug for UpdateIntegration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateIntegration")
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

/// What a server's software loads.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Loader {
    Paper,
    Purpur,
    Fabric,
    Quilt,
    Forge,
    Neoforge,
}

impl Loader {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Paper => "paper",
            Self::Purpur => "purpur",
            Self::Fabric => "fabric",
            Self::Quilt => "quilt",
            Self::Forge => "forge",
            Self::Neoforge => "neoforge",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::Paper,
            Self::Purpur,
            Self::Fabric,
            Self::Quilt,
            Self::Forge,
            Self::Neoforge,
        ]
        .into_iter()
        .find(|loader| loader.as_str().eq_ignore_ascii_case(name))
    }

    /// Whether it takes plugins and not mods.
    #[must_use]
    pub fn takes_plugins(self) -> bool {
        matches!(self, Self::Paper | Self::Purpur)
    }
}

/// Where a file does something.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Both,
    /// Nothing on a server.
    Client,
    Server,
    #[default]
    Unknown,
}

/// The same project in another source.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct AlsoIn {
    pub source: Source,
    pub project_id: String,
    pub page_url: String,
}

/// A project that a search found.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ContentItem {
    pub source: Source,
    pub project_id: String,
    pub title: String,
    pub summary: String,
    pub author: String,
    pub downloads: u64,
    /// At the source. The browser loads it through `/content/icon?url=`.
    #[schema(required)]
    pub icon_url: Option<String>,
    pub page_url: String,
    pub side: Side,
    pub also: Vec<AlsoIn>,
}

/// A source that did not answer a search.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct SourceProblem {
    pub source: Source,
    pub problem: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ContentSearch {
    pub items: Vec<ContentItem>,
    pub problems: Vec<SourceProblem>,
    /// Whether there is a next page.
    pub more: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseChannel {
    #[default]
    Release,
    Beta,
    Alpha,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DependencyKind {
    Required,
    Optional,
    Incompatible,
    Embedded,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ContentDependency {
    #[schema(required)]
    pub project_id: Option<String>,
    #[schema(required)]
    pub version_id: Option<String>,
    #[schema(required)]
    pub name: Option<String>,
    pub kind: DependencyKind,
    /// Where it is, when it is in no source.
    #[schema(required)]
    pub external_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ContentVersion {
    pub source: Source,
    pub project_id: String,
    pub id: String,
    /// The version's number or name.
    pub name: String,
    pub channel: ReleaseChannel,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub published_at: Option<OffsetDateTime>,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub side: Side,
    #[schema(required)]
    pub file_name: Option<String>,
    pub size_bytes: u64,
    pub dependencies: Vec<ContentDependency>,
    /// The author does not let others download it: people bring the file themselves.
    pub blocked: bool,
    /// Set when the file is on another site, and cannot be installed from here.
    #[schema(required)]
    pub external_url: Option<String>,
    pub page_url: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct PackVersion {
    pub id: String,
    pub name: String,
    pub channel: ReleaseChannel,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub published_at: Option<OffsetDateTime>,
    #[schema(required)]
    pub minecraft: Option<String>,
    #[schema(required)]
    pub loader: Option<Loader>,
}

/// What one version of a pack needs.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct PackDetails {
    pub version_id: String,
    #[schema(required)]
    pub minecraft: Option<String>,
    #[schema(required)]
    pub loader: Option<Loader>,
    #[schema(required)]
    pub loader_version: Option<String>,
    /// The Java release that the Minecraft version needs.
    #[schema(required)]
    pub java: Option<u16>,
    /// What the pack asks for.
    #[schema(required)]
    pub memory_bytes: Option<u64>,
    pub memory_too_low: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Pack {
    pub source: Source,
    pub project_id: String,
    pub title: String,
    pub summary: String,
    #[schema(required)]
    pub icon_url: Option<String>,
    pub page_url: String,
    /// Newest first.
    pub versions: Vec<PackVersion>,
    #[schema(required)]
    pub details: Option<PackDetails>,
}

/// A mod or plugin in a server's files.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct InstalledItem {
    pub id: Uuid,
    /// Inside the server's files, without the `.disabled` of one that is turned off.
    pub path: String,
    pub enabled: bool,
    pub pinned: bool,
    pub size_bytes: u64,
    /// Null when no source knows the file.
    #[schema(required)]
    pub source: Option<Source>,
    #[schema(required)]
    pub project_id: Option<String>,
    #[schema(required)]
    pub version_id: Option<String>,
    /// The file's name when no source knows it.
    pub title: String,
    #[schema(required)]
    pub version: Option<String>,
    pub side: Side,
    #[schema(required)]
    pub update: Option<ContentVersion>,
    /// Titles of installed items that this one cannot run beside.
    pub conflicts: Vec<String>,
    pub from_pack: bool,
    /// The server is running and started before this was put in place.
    pub needs_restart: bool,
    /// A plugin of uMod's whose file is not known to be as published. Updating all leaves it.
    pub edited: bool,
}

/// What a server's mods are.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ContentKind {
    Mods,
    Plugins,
    Palworld,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct InstalledContent {
    pub kind: ContentKind,
    #[schema(required)]
    pub loader: Option<Loader>,
    #[schema(required)]
    pub version: Option<String>,
    pub items: Vec<InstalledItem>,
    /// Sources that could not say what some of these are or whether they have an update.
    pub problems: Vec<SourceProblem>,
}

/// One thing to install. Without a version the newest release that fits is taken.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct WantedContent {
    pub source: Source,
    pub project_id: String,
    #[serde(default)]
    pub version_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct InstallContent {
    /// 1 to 20.
    pub items: Vec<WantedContent>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct PlanItem {
    pub title: String,
    pub version: ContentVersion,
    /// Asked for by another item, not by the caller.
    pub dependency: bool,
    /// The path of the installed file this takes the place of. Installing is then a change.
    #[schema(required)]
    pub replaces: Option<String>,
    /// What it replaces is not known to be as its source published it: changes made to it by
    /// hand are lost.
    pub edited: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct PlanConflict {
    /// What would be installed.
    pub title: String,
    /// What it cannot run beside.
    pub with: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct InstallPlan {
    pub items: Vec<PlanItem>,
    pub conflicts: Vec<PlanConflict>,
    /// Does nothing on a server, and is not installed.
    pub client_only: Vec<PlanItem>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct UpdateContent {
    /// Null for all that are not pinned.
    #[serde(default)]
    #[schema(required = false)]
    pub ids: Option<Vec<Uuid>>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct PatchContent {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub pinned: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct InstallPack {
    pub source: Source,
    pub project_id: String,
    pub version_id: String,
    /// Move the old worlds into the trash.
    #[serde(default)]
    pub new_world: bool,
    #[serde(default)]
    pub accept_eula: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct UploadPack {
    /// A `.mrpack` or CurseForge `.zip` in the server's files.
    pub path: String,
    #[serde(default)]
    pub new_world: bool,
    #[serde(default)]
    pub accept_eula: bool,
}

/// The pack that is installed.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CurrentPack {
    #[schema(required)]
    pub source: Option<Source>,
    #[schema(required)]
    pub project_id: Option<String>,
    #[schema(required)]
    pub version_id: Option<String>,
    pub name: String,
    pub version_name: String,
    #[serde(with = "time::serde::rfc3339")]
    pub installed_at: OffsetDateTime,
    #[schema(required)]
    pub update: Option<PackVersion>,
    /// Files of the pack that differ from what was installed.
    pub changed_files: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::UpdateIntegration;

    #[test]
    fn a_key_is_never_printed() {
        let body = r#"{"key":"very-secret"}"#;
        let request: UpdateIntegration = serde_json::from_str(body).expect("a body");
        assert!(!format!("{request:?}").contains("very-secret"));
    }
}
