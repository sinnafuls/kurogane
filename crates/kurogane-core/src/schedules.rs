//! Schedules, as `docs/api/schedules.md` describes them.

use serde::{Deserialize, Deserializer, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

/// Tells a field that is null from one that is left out, with `#[serde(default)]` beside it.
pub(crate) fn present<'de, D, T>(from: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(from).map(Some)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    /// `value` is the console command.
    Command,
    /// `value` is `start`, `stop`, `restart` or `kill`.
    Power,
    /// `value` is the backup's name.
    Backup,
    /// `value` is `{extension}/{action}`.
    Extension,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub struct ScheduleTask {
    pub kind: TaskKind,
    pub value: String,
    /// After the task before it was begun.
    #[schema(minimum = 0, maximum = 3600)]
    pub delay_seconds: i32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Succeeded,
    Failed,
    /// Its time came while the panel was off or the schedule was still running.
    Missed,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ScheduleRun {
    pub id: Uuid,
    pub status: RunStatus,
    /// Null when someone ran it by hand.
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub scheduled_for: Option<OffsetDateTime>,
    pub tasks_begun: i16,
    #[schema(required)]
    pub error: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Schedule {
    pub id: Uuid,
    pub name: String,
    pub cron: String,
    pub time_zone: String,
    pub enabled: bool,
    pub tasks: Vec<ScheduleTask>,
    /// Null while it is paused.
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub next_at: Option<OffsetDateTime>,
    #[schema(required)]
    pub last_run: Option<ScheduleRun>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateSchedule {
    #[schema(max_length = 64)]
    pub name: String,
    pub cron: String,
    pub time_zone: String,
    pub enabled: bool,
    #[schema(min_items = 1, max_items = 20)]
    pub tasks: Vec<ScheduleTask>,
}

/// What is left out stays as it is.
#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct UpdateSchedule {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub cron: Option<String>,
    #[serde(default)]
    pub time_zone: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub tasks: Option<Vec<ScheduleTask>>,
}
