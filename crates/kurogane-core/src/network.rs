//! Ports, mounts and server settings, as `docs/api/network.md` describes them.

use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::api::{port, saturating_i32, saturating_i64};

/// One number on one address of the node, for TCP and UDP together.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Port {
    pub id: Uuid,
    pub ip: String,
    pub port: u16,
    pub note: String,
    /// The one that the template's settings name.
    pub primary: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct PortList {
    pub items: Vec<Port>,
    /// How many extra ports people may add by themselves.
    pub limit: i16,
    /// Whether the node has a free port.
    pub available: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreatePort {
    #[serde(default)]
    #[schema(max_length = 64)]
    pub note: String,
    /// For admins only. The lowest free one when left out.
    #[serde(default, deserialize_with = "port")]
    pub port: Option<u16>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct UpdatePort {
    #[serde(default)]
    #[schema(max_length = 64)]
    pub note: Option<String>,
    /// Can only be `true`.
    #[serde(default)]
    pub primary: Option<bool>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, ToSchema)]
pub struct PortSettings {
    #[schema(minimum = 0, maximum = 100)]
    pub limit: i16,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct RenameServer {
    #[schema(max_length = 64)]
    pub name: String,
}

/// The limits to change. Those left out stay.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct LimitsChange {
    #[serde(default, deserialize_with = "some_i64")]
    pub memory_bytes: Option<i64>,
    #[serde(default, deserialize_with = "some_i32")]
    pub cpu_percent: Option<i32>,
    #[serde(default, deserialize_with = "some_i64")]
    pub disk_bytes: Option<i64>,
}

fn some_i64<'de, D: Deserializer<'de>>(from: D) -> Result<Option<i64>, D::Error> {
    saturating_i64(from).map(Some)
}

fn some_i32<'de, D: Deserializer<'de>>(from: D) -> Result<Option<i32>, D::Error> {
    saturating_i32(from).map(Some)
}

/// What an admin changes of a server. What is left out stays.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct UpdateServer {
    #[serde(default)]
    pub owner_id: Option<Uuid>,
    #[serde(default)]
    pub limits: Option<LimitsChange>,
    #[serde(default)]
    #[schema(max_items = 10)]
    pub tags: Option<Vec<String>>,
}

/// A directory of a node that is shown inside servers' containers.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Mount {
    pub id: Uuid,
    pub name: String,
    /// The directory on the node.
    pub source: String,
    /// Where it shows in the container.
    pub target: String,
    pub read_only: bool,
    /// The nodes whose servers may have it.
    pub node_ids: Vec<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateMount {
    #[schema(max_length = 64)]
    pub name: String,
    pub source: String,
    #[schema(max_length = 255)]
    pub target: String,
    /// `true` when left out.
    #[serde(default)]
    pub read_only: Option<bool>,
    pub node_ids: Vec<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct UpdateMount {
    #[serde(default)]
    #[schema(max_length = 64)]
    pub name: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    #[schema(max_length = 255)]
    pub target: Option<String>,
    #[serde(default)]
    pub read_only: Option<bool>,
    #[serde(default)]
    pub node_ids: Option<Vec<Uuid>>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ServerMounts {
    #[schema(max_items = 10)]
    pub mount_ids: Vec<Uuid>,
}

const MAX_TARGET_CHARS: usize = 255;
const MAX_SOURCE_BYTES: usize = 4096;

/// What a container needs for itself. A mount is neither in one of these nor above it.
const RESERVED: [&str; 12] = [
    "/home/container",
    "/mnt/server",
    "/tmp",
    "/proc",
    "/sys",
    "/dev",
    "/etc",
    "/run",
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
];

/// An absolute path without `.`, `..` or empty parts, and not `/`.
fn plain(path: &str) -> bool {
    path.strip_prefix('/')
        .is_some_and(|rest| rest.split('/').all(|part| !matches!(part, "" | "." | "..")))
        && !path.chars().any(char::is_control)
}

/// Whether two plain paths are the same, or one is inside the other.
#[must_use]
pub fn overlaps(a: &str, b: &str) -> bool {
    a.split('/').zip(b.split('/')).all(|(a, b)| a == b)
}

/// Whether a mount may name `path` as the node's directory.
#[must_use]
pub fn valid_source(path: &str) -> bool {
    path.len() <= MAX_SOURCE_BYTES && plain(path)
}

/// Whether a mount may show at `path` in a container.
#[must_use]
pub fn valid_target(path: &str) -> bool {
    path.chars().count() <= MAX_TARGET_CHARS
        && plain(path)
        && !RESERVED.iter().any(|reserved| overlaps(path, reserved))
}

#[cfg(test)]
mod tests {
    use super::{overlaps, valid_source, valid_target};

    #[test]
    fn mount_targets() {
        let longest = format!("/{}", "a".repeat(254));
        for good in [
            "/data",
            "/data/shared/maps",
            "/etcetera",
            "/usr2",
            "/tmpfiles/a",
            "/home/other",
            "/home/containers",
            "/mnt/shared",
            "/var/lib",
            "/.hidden",
            "/a..b",
            "/...",
            "/Etc",
            &longest,
        ] {
            assert!(valid_target(good), "{good}");
        }
        let long = format!("{longest}a");
        for bad in [
            "",
            "/",
            "//",
            "data",
            "./data",
            "/data/",
            "//data",
            "/data//maps",
            "/.",
            "/..",
            "/data/.",
            "/data/..",
            "/data/../etc",
            "/data/./maps",
            "/da\0ta",
            "/da\nta",
            "/home",
            "/home/container",
            "/home/container/world",
            "/mnt",
            "/mnt/server",
            "/mnt/server/x",
            "/tmp",
            "/tmp/x",
            "/proc",
            "/sys/fs",
            "/dev",
            "/etc",
            "/etc/passwd",
            "/run",
            "/usr/local/share",
            "/bin",
            "/sbin",
            "/lib",
            "/lib/modules",
            &long,
        ] {
            assert!(!valid_target(bad), "{bad:?}");
        }
    }

    #[test]
    fn mounts_inside_one_another() {
        for (a, b) in [("/a", "/a"), ("/a", "/a/b"), ("/a/b/c", "/a")] {
            assert!(overlaps(a, b) && overlaps(b, a), "{a} {b}");
        }
        for (a, b) in [("/a", "/ab"), ("/a/b", "/a/c"), ("/data/x", "/x")] {
            assert!(!overlaps(a, b) && !overlaps(b, a), "{a} {b}");
        }
    }

    #[test]
    fn mount_sources() {
        for good in ["/srv/maps", "/etc"] {
            assert!(valid_source(good), "{good}");
        }
        for bad in ["", "/", "srv", "/srv/", "/srv//maps", "/srv/../etc"] {
            assert!(!valid_source(bad), "{bad:?}");
        }
    }
}
