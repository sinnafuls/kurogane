//! Git deploy, as `docs/api/git.md` describes it.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OnPush {
    #[default]
    Nothing,
    Check,
    Deploy,
}

impl OnPush {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nothing => "nothing",
            Self::Check => "check",
            Self::Deploy => "deploy",
        }
    }
}

/// What follows a deploy, if the server is running.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum After {
    Restart {},
    Command { value: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct Link {
    pub id: Uuid,
    pub url: String,
    pub branch: String,
    pub folder: String,
    pub subfolder: String,
    pub on_push: OnPush,
    pub after: Option<After>,
    /// Of an `ssh` link.
    pub public_key: Option<String>,
    pub host_key: Option<String>,
    pub host_confirmed: bool,
    pub commit: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub deployed_at: Option<OffsetDateTime>,
    /// A commit that a push found and that was not deployed.
    pub waiting: Option<String>,
    pub problem: Option<String>,
}

/// Where pushes are sent, and with what they are signed. Given out once.
#[derive(Clone, Serialize)]
pub struct Hook {
    pub url: String,
    pub secret: String,
}

/// Something of the repository that is not put in place.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LeftOut {
    pub path: String,
    pub reason: LeftOutReason,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LeftOutReason {
    Link,
    Submodule,
    Lfs,
}

/// How many paths of each list a preview did not name.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct More {
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    pub edited: usize,
    pub left_out: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Preview {
    pub commit: String,
    pub subject: String,
    pub author: String,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub edited: Vec<String>,
    pub left_out: Vec<LeftOut>,
    pub more: More,
    pub digest: String,
}
