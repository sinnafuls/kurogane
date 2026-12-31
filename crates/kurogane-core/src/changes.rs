//! Changes that can be undone and the software of a Minecraft server, as `docs/api/changes.md`
//! describes them.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Software,
    Update,
    Modpack,
    Wipe,
    /// A folder brought up to date with a branch (`docs/api/git.md`).
    Deploy,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeStatus {
    Preparing,
    WaitingForFiles,
    Stopping,
    BackingUp,
    Installing,
    Starting,
    Succeeded,
    Failed,
    RollingBack,
    RolledBack,
}

impl ChangeStatus {
    #[must_use]
    pub const fn is_over(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::RolledBack)
    }
}

/// A file that may not be downloaded by the panel.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct BlockedFile {
    pub name: String,
    pub page_url: String,
    pub received: bool,
}

/// One piece of work that can break a server.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Change {
    pub id: Uuid,
    pub kind: ChangeKind,
    pub title: String,
    pub status: ChangeStatus,
    /// Percent done, roughly, by the step it is at.
    #[schema(required)]
    pub progress: Option<i16>,
    /// Present only when it failed.
    #[schema(required)]
    pub error: Option<String>,
    pub notes: Vec<String>,
    pub can_roll_back: bool,
    /// The files that people have to bring, while it waits for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<Vec<BlockedFile>>,
    /// The username. Null once the account is gone.
    #[schema(required)]
    pub created_by: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SoftwareKind {
    Paper,
    Purpur,
    Fabric,
    Quilt,
    Forge,
    Neoforge,
    Vanilla,
}

impl SoftwareKind {
    pub const ALL: [Self; 7] = [
        Self::Paper,
        Self::Purpur,
        Self::Fabric,
        Self::Quilt,
        Self::Forge,
        Self::Neoforge,
        Self::Vanilla,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Paper => "paper",
            Self::Purpur => "purpur",
            Self::Fabric => "fabric",
            Self::Quilt => "quilt",
            Self::Forge => "forge",
            Self::Neoforge => "neoforge",
            Self::Vanilla => "vanilla",
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Paper => "Paper",
            Self::Purpur => "Purpur",
            Self::Fabric => "Fabric",
            Self::Quilt => "Quilt",
            Self::Forge => "Forge",
            Self::Neoforge => "NeoForge",
            Self::Vanilla => "Vanilla",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    /// The slug of the template that comes with the panel.
    #[must_use]
    pub fn slug(self) -> String {
        format!("minecraft-{}", self.as_str())
    }

    #[must_use]
    pub const fn has_loader(self) -> bool {
        matches!(
            self,
            Self::Fabric | Self::Quilt | Self::Forge | Self::Neoforge
        )
    }
}

/// What a server runs. Null for what cannot be told.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Software {
    #[schema(required)]
    pub kind: Option<SoftwareKind>,
    #[schema(required)]
    pub version: Option<String>,
    #[schema(required)]
    pub loader: Option<String>,
    /// Those that can be chosen.
    pub kinds: Vec<SoftwareKind>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub struct SoftwareVersion {
    pub version: String,
    /// The Java version Mojang names for it.
    pub java: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub struct LoaderVersion {
    pub version: String,
    pub stable: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct SoftwareVersions {
    /// Releases, newest first.
    pub versions: Vec<SoftwareVersion>,
    /// Newest first.
    pub loaders: Vec<LoaderVersion>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeSoftware {
    pub kind: SoftwareKind,
    pub version: String,
    /// Empty or absent for the newest stable one.
    #[serde(default)]
    pub loader: Option<String>,
    #[serde(default)]
    pub accept_eula: bool,
    /// Start the server afterwards, also when it was off.
    #[serde(default)]
    pub start: bool,
}
