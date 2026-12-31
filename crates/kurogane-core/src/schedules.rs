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
    /// `value` is the address. It is never sent back.
    Webhook,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub struct ScheduleTask {
    /// Sent with an empty `value`, it keeps the address of that webhook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    pub kind: TaskKind,
    pub value: String,
    /// After the task before it was begun.
    #[schema(minimum = 0, maximum = 3600)]
    pub delay_seconds: i32,
    /// Of a webhook: its host and the last four characters of its address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address_hint: Option<String>,
    /// What a webhook's messages are signed with, only in the answer that sets its address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
}

/// What a schedule fires on.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub enum Trigger {
    #[default]
    #[serde(rename = "time")]
    Time,
    #[serde(rename = "server.crashed")]
    ServerCrashed,
    #[serde(rename = "server.running")]
    ServerRunning,
    #[serde(rename = "server.offline")]
    ServerOffline,
    #[serde(rename = "backup.succeeded")]
    BackupSucceeded,
    #[serde(rename = "backup.failed")]
    BackupFailed,
    #[serde(rename = "resource.high")]
    ResourceHigh,
}

impl Trigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Time => "time",
            Self::ServerCrashed => "server.crashed",
            Self::ServerRunning => "server.running",
            Self::ServerOffline => "server.offline",
            Self::BackupSucceeded => "backup.succeeded",
            Self::BackupFailed => "backup.failed",
            Self::ResourceHigh => "resource.high",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExitCodeIs {
    Zero,
    Nonzero,
}

/// What has to hold when an event comes.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Condition {
    /// The time of day in a zone, from `from` up to `to`, both `HH:MM`. Also over midnight.
    Hours {
        from: String,
        to: String,
        time_zone: String,
    },
    /// For `server.crashed` only.
    ExitCode { is: ExitCodeIs },
    /// For `server.crashed` only.
    OutOfMemory { is: bool },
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
    pub trigger: Trigger,
    /// Null with an event.
    #[schema(required)]
    pub cron: Option<String>,
    /// Null with an event.
    #[schema(required)]
    pub time_zone: Option<String>,
    /// Empty by time.
    pub conditions: Vec<Condition>,
    /// Null by time.
    #[schema(required)]
    pub cooldown_seconds: Option<i32>,
    /// Null by time.
    #[schema(required)]
    pub runs_per_hour: Option<i16>,
    pub enabled: bool,
    pub tasks: Vec<ScheduleTask>,
    /// The server crashed again each time it had started it, so it runs nothing for now.
    pub held: bool,
    /// Null while it is paused, and with an event.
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
    #[serde(default)]
    pub trigger: Trigger,
    /// With `time` only.
    #[serde(default)]
    pub cron: Option<String>,
    /// With `time` only.
    #[serde(default)]
    pub time_zone: Option<String>,
    /// With an event only.
    #[serde(default)]
    #[schema(max_items = 5)]
    pub conditions: Vec<Condition>,
    /// Required with an event, and left out by time.
    #[serde(default)]
    #[schema(minimum = 60, maximum = 86400)]
    pub cooldown_seconds: Option<i32>,
    /// Required with an event, and left out by time.
    #[serde(default)]
    #[schema(minimum = 1, maximum = 20)]
    pub runs_per_hour: Option<i16>,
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
    pub trigger: Option<Trigger>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    pub cron: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    pub time_zone: Option<Option<String>>,
    #[serde(default)]
    pub conditions: Option<Vec<Condition>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i32>)]
    pub cooldown_seconds: Option<Option<i32>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i16>)]
    pub runs_per_hour: Option<Option<i16>>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub tasks: Option<Vec<ScheduleTask>>,
}
