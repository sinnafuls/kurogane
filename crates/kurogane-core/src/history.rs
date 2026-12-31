//! Resource history and alerts, as `docs/api/history.md` describes them.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

/// Averages over the step that begins at `at`, and the highest reading in it.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct HistorySample {
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    /// Percent of one core.
    pub cpu_percent: f64,
    pub cpu_max: f64,
    pub memory_bytes: i64,
    pub memory_max: i64,
    pub network_bytes_per_second: f64,
    pub disk_bytes: i64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MarkKind {
    Started,
    Stopped,
    Crashed,
}

impl MarkKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Stopped => "stopped",
            Self::Crashed => "crashed",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Started, Self::Stopped, Self::Crashed]
            .into_iter()
            .find(|kind| kind.as_str() == name)
    }
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct HistoryMark {
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub kind: MarkKind,
    /// Only for a crash.
    #[schema(required)]
    pub exit_code: Option<i64>,
    pub out_of_memory: bool,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct History {
    pub step_seconds: i32,
    /// Oldest first. A time without one is a gap.
    pub samples: Vec<HistorySample>,
    /// Oldest first.
    pub marks: Vec<HistoryMark>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlertMetric {
    Cpu,
    Memory,
    Disk,
}

impl AlertMetric {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Memory => "memory",
            Self::Disk => "disk",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Cpu, Self::Memory, Self::Disk]
            .into_iter()
            .find(|metric| metric.as_str() == name)
    }
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Alert {
    pub id: Uuid,
    pub metric: AlertMetric,
    /// Of the server's own limit.
    pub percent: i16,
    pub minutes: i16,
    pub enabled: bool,
    /// Null while it is not true.
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub active_since: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateAlert {
    pub metric: AlertMetric,
    /// 1 to 100.
    pub percent: i64,
    /// 1 to 60.
    pub minutes: i64,
    pub enabled: bool,
}

/// What is left out stays as it is.
#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct UpdateAlert {
    pub metric: Option<AlertMetric>,
    pub percent: Option<i64>,
    pub minutes: Option<i64>,
    pub enabled: Option<bool>,
}
