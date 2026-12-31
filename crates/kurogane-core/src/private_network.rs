//! Private networks, as `docs/api/private-networks.md` describes them.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// The most networks one owner has.
pub const MAX_PER_OWNER: i64 = 10;
/// The most servers in one network.
pub const MAX_SERVERS: i64 = 20;
const MAX_ALIAS: usize = 32;

/// Whether the others in a network can call a server this. The panel and the daemon both ask.
#[must_use]
pub fn valid_alias(alias: &str) -> bool {
    let edge = |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    let bytes = alias.as_bytes();
    alias.len() <= MAX_ALIAS
        && bytes.first().is_some_and(edge)
        && bytes.last().is_some_and(edge)
        && bytes.iter().all(|c| edge(c) || *c == b'-')
        && alias != "localhost"
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct PrivateNetworkOwner {
    pub id: Uuid,
    pub username: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct PrivateNetworkNode {
    pub id: Uuid,
    pub name: String,
    /// Its daemon, as last connected, does not know private networks: nothing is joined there.
    pub needs_update: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct PrivateNetworkServer {
    pub id: Uuid,
    pub name: String,
    pub alias: String,
    /// The server's primary port.
    pub port: u16,
    /// Null while the node has not said, false with the node away or when it could not be done.
    #[schema(required)]
    pub applied: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct PrivateNetwork {
    pub id: Uuid,
    pub name: String,
    pub owner: PrivateNetworkOwner,
    pub node: PrivateNetworkNode,
    /// By alias.
    pub servers: Vec<PrivateNetworkServer>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreatePrivateNetwork {
    #[schema(max_length = 64)]
    pub name: String,
    pub node_id: Uuid,
    /// For admins only. The caller when left out.
    #[serde(default)]
    pub owner_id: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct RenamePrivateNetwork {
    #[schema(max_length = 64)]
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct JoinPrivateNetwork {
    #[schema(max_length = 32)]
    pub alias: String,
}

#[cfg(test)]
mod tests {
    use super::valid_alias;

    #[test]
    fn an_alias_is_a_plain_host_name() {
        for good in ["a", "lobby-1", "0", &"a".repeat(32)] {
            assert!(valid_alias(good), "{good}");
        }
        let long = "a".repeat(33);
        for bad in [
            "",
            "-a",
            "a-",
            "A",
            "a.b",
            "a_b",
            "a b",
            "localhost",
            "é",
            &long,
        ] {
            assert!(!valid_alias(bad), "{bad}");
        }
    }
}
