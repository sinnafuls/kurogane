//! Notifications, as `docs/api/notifications.md` describes them. Types that carry a secret or an
//! address have no `Debug`.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub enum Event {
    #[serde(rename = "server.crashed")]
    ServerCrashed,
    #[serde(rename = "backup.failed")]
    BackupFailed,
    #[serde(rename = "disk.low")]
    DiskLow,
    #[serde(rename = "resource.high")]
    ResourceHigh,
    /// For the panel's own targets only.
    #[serde(rename = "node.offline")]
    NodeOffline,
    #[serde(rename = "maintenance")]
    Maintenance,
}

impl Event {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ServerCrashed => "server.crashed",
            Self::BackupFailed => "backup.failed",
            Self::DiskLow => "disk.low",
            Self::ResourceHigh => "resource.high",
            Self::NodeOffline => "node.offline",
            Self::Maintenance => "maintenance",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::ServerCrashed,
            Self::BackupFailed,
            Self::DiskLow,
            Self::ResourceHigh,
            Self::NodeOffline,
            Self::Maintenance,
        ]
        .into_iter()
        .find(|event| event.as_str() == name)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Discord,
    Email,
    Webhook,
}

impl Channel {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Discord => "discord",
            Self::Email => "email",
            Self::Webhook => "webhook",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Discord, Self::Email, Self::Webhook]
            .into_iter()
            .find(|channel| channel.as_str() == name)
    }
}

/// Where messages go. The address is never sent back.
#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct NotificationTarget {
    pub id: Uuid,
    pub name: String,
    pub channel: Channel,
    /// The host name and the last four characters of the address, or the email address.
    pub address_hint: String,
    pub events: Vec<Event>,
    pub enabled: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub last_sent_at: Option<OffsetDateTime>,
    /// Why the last message did not arrive.
    #[schema(required)]
    pub problem: Option<String>,
    /// What a webhook's messages are signed with. Only in the answer that makes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
}

#[derive(Deserialize, Serialize, ToSchema)]
pub struct CreateNotificationTarget {
    #[schema(max_length = 64)]
    pub name: String,
    pub channel: Channel,
    /// Null for a person's email, which goes to the account's address.
    #[serde(default)]
    pub address: Option<String>,
    pub events: Vec<Event>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize, Serialize, ToSchema)]
pub struct UpdateNotificationTarget {
    #[serde(default)]
    pub name: Option<String>,
    /// Cannot change: only the one it has is accepted.
    #[serde(default)]
    pub channel: Option<Channel>,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub events: Option<Vec<Event>>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct NotificationTest {
    pub ok: bool,
    #[schema(required)]
    pub problem: Option<String>,
}

/// What a message is about.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Subject {
    /// `server`, `backup` or `node`.
    pub kind: String,
    pub id: Uuid,
    pub name: String,
}

/// One of the happenings that a summary stands for.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Item {
    pub title: String,
    pub server_id: Option<Uuid>,
}

/// One message, as a webhook gets it, and as it is kept until it is sent.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Message {
    pub id: Uuid,
    /// An [`Event`], `notification.bundle` or `notification.test`.
    pub event: String,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub subject: Option<Subject>,
    pub title: String,
    pub text: String,
    pub url: Option<String>,
    /// What a summary was made of. Kept, and taken off before sending.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub of: Vec<Item>,
}

/// How many happenings a summary names.
const NAMED: usize = 10;

impl Message {
    /// Writes a summary's title and text from what it is made of.
    pub fn summarize(&mut self) {
        let count = self.of.len();
        self.title = if count == 1 {
            "1 more notification".to_owned()
        } else {
            format!("{count} more notifications")
        };
        let mut lines: Vec<&str> = self
            .of
            .iter()
            .take(NAMED)
            .map(|item| item.title.as_str())
            .collect();
        let rest;
        if count > NAMED {
            rest = format!("and {} more", count - NAMED);
            lines.push(&rest);
        }
        self.text = lines.join("\n");
    }
}
