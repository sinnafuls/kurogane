//! A server's files and SFTP access, as `docs/api/files.md` describes them.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

const MAX_PATH_BYTES: usize = 4096;
const MAX_NAME_BYTES: usize = 255;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum PathError {
    #[error("A path starts with a slash.")]
    NotAbsolute,
    #[error("A path cannot contain \".\" or \"..\" as a part.")]
    Dots,
    #[error("A path cannot contain a null character.")]
    Null,
    #[error("The path is too long.")]
    TooLong,
}

/// Turns a path as the API and SFTP write it, where `/` is the server's directory, into one
/// relative to that directory. The directory itself is the empty string.
///
/// This refuses nonsense early. It is not what confines a path: only opening it through the
/// daemon's file layer does.
pub fn relative_path(path: &str) -> Result<String, PathError> {
    if !path.starts_with('/') {
        return Err(PathError::NotAbsolute);
    }
    if path.len() > MAX_PATH_BYTES {
        return Err(PathError::TooLong);
    }
    if path.contains('\0') {
        return Err(PathError::Null);
    }
    let parts: Vec<_> = path.split('/').filter(|part| !part.is_empty()).collect();
    if parts.iter().any(|part| matches!(*part, "." | "..")) {
        return Err(PathError::Dots);
    }
    if parts.iter().any(|part| part.len() > MAX_NAME_BYTES) {
        return Err(PathError::TooLong);
    }
    Ok(parts.join("/"))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    File,
    Directory,
    Symlink,
    /// A pipe, socket or device, or a name that is not valid Unicode. It can only be looked at.
    Other,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct FileEntry {
    pub name: String,
    pub kind: FileKind,
    /// Of a link, what it leads to inside the server. Null when it leads nowhere.
    #[schema(required)]
    pub target_kind: Option<FileKind>,
    /// Zero for anything but a file.
    pub size_bytes: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub modified_at: OffsetDateTime,
}

/// What is in one directory.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct Directory {
    pub path: String,
    /// In no particular order.
    pub entries: Vec<FileEntry>,
    /// There are more entries than are listed here.
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CreateDirectory {
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct RenameFile {
    pub from: String,
    /// The whole new path, so this moves as well.
    pub to: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct DeleteFiles {
    #[schema(min_items = 1, max_items = 1000)]
    pub paths: Vec<String>,
    /// Removes them for good. Left out, they go to the server's trash.
    #[serde(default)]
    pub permanent: bool,
}

/// Something that was deleted and can be put back.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct TrashItem {
    pub id: Uuid,
    /// Where it was.
    pub path: String,
    pub kind: FileKind,
    pub size_bytes: i64,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub deleted_at: OffsetDateTime,
    /// When the node deletes it for good.
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub expires_at: OffsetDateTime,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct TrashList {
    /// The newest first.
    pub items: Vec<TrashItem>,
    /// How long an item is kept.
    pub keep_days: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RestoreTrash {
    /// 1 to 1000.
    pub ids: Vec<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EmptyTrash {
    /// 1 to 1000, or null for everything.
    #[serde(deserialize_with = "Option::deserialize")]
    #[schema(required)]
    pub ids: Option<Vec<Uuid>>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct CompressFiles {
    /// All in the same directory.
    #[schema(min_items = 1, max_items = 1000)]
    pub paths: Vec<String>,
    /// Ends in `.zip` or `.tar.gz`, which decides the format.
    pub destination: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct ExtractArchive {
    /// Ends in `.zip`, `.tar`, `.tar.gz` or `.tgz`.
    pub path: String,
    /// A directory. Made if it is missing.
    pub destination: String,
}

/// How the caller reaches a server's files over SFTP.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct SftpDetails {
    pub host: String,
    /// Null while the node offers no SFTP.
    #[schema(required)]
    pub port: Option<u16>,
    pub username: String,
    /// `SHA256:` and base64, as SSH clients show it.
    #[schema(required)]
    pub host_key_fingerprint: Option<String>,
    /// Null when the caller has no password for this server.
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub password_created_at: Option<OffsetDateTime>,
}

// No `Debug`, so that the password cannot end up in a log.
/// A new SFTP password. It is shown once.
#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct SftpPassword {
    pub password: String,
}

// No `Debug` here either.
/// An SFTP password that the person chose.
#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct SetSftpPassword {
    /// 12 to 128 printable ASCII characters. Spaces count and are kept.
    pub password: String,
}

#[cfg(test)]
mod tests {
    use super::{PathError, relative_path};

    #[test]
    fn paths_become_relative_to_the_server() {
        for (path, relative) in [
            ("/", ""),
            ("//", ""),
            ("/a", "a"),
            ("//world//region/", "world/region"),
            ("/..a/.b/c..", "..a/.b/c.."),
            ("/a\\..\\b", "a\\..\\b"),
        ] {
            assert_eq!(relative_path(path).as_deref(), Ok(relative), "{path}");
        }
    }

    #[test]
    fn paths_that_climb_or_make_no_sense_are_refused() {
        for path in ["/..", "/../etc", "/a/../../b", "/a/..", "/.", "/a/./b"] {
            assert_eq!(relative_path(path), Err(PathError::Dots), "{path}");
        }
        for path in ["", "a", "../a", "C:/a"] {
            assert_eq!(relative_path(path), Err(PathError::NotAbsolute), "{path}");
        }
        assert_eq!(relative_path("/a\0b"), Err(PathError::Null));
        assert_eq!(
            relative_path(&format!("/{}", "a".repeat(256))),
            Err(PathError::TooLong)
        );
        assert_eq!(relative_path(&"/a".repeat(2049)), Err(PathError::TooLong));
        assert!(relative_path(&format!("/{}", "a".repeat(255))).is_ok());
    }
}
