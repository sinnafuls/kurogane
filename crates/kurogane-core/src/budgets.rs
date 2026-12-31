//! Budgets for self-service servers, from `docs/api/self-service.md`.

use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::api::{Limits, TemplateImage, TemplateVariable, saturating_i64};

/// What a person may own in all, and what they may choose from.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub struct Budget {
    pub servers: i64,
    /// Null for no limit, as are the two below.
    #[schema(required)]
    pub memory_bytes: Option<i64>,
    #[schema(required)]
    pub cpu_percent: Option<i64>,
    #[schema(required)]
    pub disk_bytes: Option<i64>,
    pub node_ids: Vec<Uuid>,
    /// The template groups, or null for all.
    #[schema(required)]
    pub group_ids: Option<Vec<Uuid>>,
    pub root_installs: bool,
    pub may_delete: bool,
}

/// The body of `PUT /admin/users/{id}/budget`. Every field has to be there, but for the last two;
/// the outer `None` is a field left out, which is refused and never read as "no limit".
#[derive(Clone, Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetInput {
    #[serde(default, deserialize_with = "number")]
    #[schema(required, value_type = i64)]
    pub servers: Option<Option<i64>>,
    #[serde(default, deserialize_with = "number")]
    #[schema(required, value_type = Option<i64>)]
    pub memory_bytes: Option<Option<i64>>,
    #[serde(default, deserialize_with = "number")]
    #[schema(required, value_type = Option<i64>)]
    pub cpu_percent: Option<Option<i64>>,
    #[serde(default, deserialize_with = "number")]
    #[schema(required, value_type = Option<i64>)]
    pub disk_bytes: Option<Option<i64>>,
    #[serde(default)]
    #[schema(required, value_type = Vec<Uuid>)]
    pub node_ids: Option<Vec<Uuid>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(required, value_type = Option<Vec<Uuid>>)]
    pub group_ids: Option<Option<Vec<Uuid>>>,
    #[serde(default)]
    pub root_installs: bool,
    #[serde(default)]
    pub may_delete: bool,
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    from: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(from).map(Some)
}

/// A number that does not fit is one that the check refuses, not a malformed body.
#[derive(Deserialize)]
struct Saturated(#[serde(deserialize_with = "saturating_i64")] i64);

fn number<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Option<i64>>, D::Error> {
    Ok(Some(Option::<Saturated>::deserialize(from)?.map(|n| n.0)))
}

/// The body of `PATCH /servers/{id}/limits`. A field left out stays; null is refused as 0 is.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ResizeServer {
    #[serde(default, deserialize_with = "resized")]
    pub memory_bytes: Option<i64>,
    /// Percent of one core.
    #[serde(default, deserialize_with = "resized")]
    pub cpu_percent: Option<i64>,
    #[serde(default, deserialize_with = "resized")]
    pub disk_bytes: Option<i64>,
}

fn resized<'de, D: Deserializer<'de>>(from: D) -> Result<Option<i64>, D::Error> {
    Ok(Some(number(from)?.flatten().unwrap_or(0)))
}

impl ResizeServer {
    /// The limits a server would have after this. What does not fit its type becomes 0 or the
    /// largest there is, which the check of the limits refuses.
    #[must_use]
    pub fn applied(self, now: Limits) -> Limits {
        Limits {
            memory_bytes: self.memory_bytes.unwrap_or(now.memory_bytes),
            cpu_percent: self.cpu_percent.map_or(now.cpu_percent, |cpu| {
                i32::try_from(cpu).unwrap_or(if cpu < 0 { 0 } else { i32::MAX })
            }),
            disk_bytes: self.disk_bytes.unwrap_or(now.disk_bytes),
        }
    }
}

/// What a person's servers add up to.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub struct Used {
    pub servers: i64,
    pub memory_bytes: i64,
    pub cpu_percent: i64,
    pub disk_bytes: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct MyBudget {
    #[schema(required)]
    pub budget: Option<Budget>,
    pub used: Used,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct SetBudget {
    pub budget: Budget,
    pub used: Used,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Named {
    pub id: Uuid,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct BudgetUser {
    pub id: Uuid,
    pub username: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct BudgetEntry {
    pub user: BudgetUser,
    pub budget: Budget,
    pub used: Used,
}

/// What someone with a budget may choose from.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ServerOptions {
    pub nodes: Vec<Named>,
    pub groups: Vec<OptionGroup>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct OptionGroup {
    /// Null for the templates that are in no group.
    #[schema(required)]
    pub id: Option<Uuid>,
    pub name: String,
    pub templates: Vec<OptionTemplate>,
}

/// Of a template what the form needs.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct OptionTemplate {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    /// The default first.
    pub images: Vec<TemplateImage>,
    /// Only those the person may set.
    pub variables: Vec<TemplateVariable>,
}

/// What an API key may do that is not on one server.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
pub enum KeyScope {
    #[serde(rename = "servers.create")]
    ServersCreate,
    #[serde(rename = "servers.resize")]
    ServersResize,
}

impl KeyScope {
    pub const ALL: &[Self] = &[Self::ServersCreate, Self::ServersResize];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ServersCreate => "servers.create",
            Self::ServersResize => "servers.resize",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|scope| scope.as_str() == name)
    }
}
