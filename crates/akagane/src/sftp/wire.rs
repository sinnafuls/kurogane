//! SFTP version 3 as bytes and as values: packets, paths, attributes and errors. Nothing
//! here touches a file.

use std::io;

use kurogane_core::files::relative_path;
use prost::bytes::Bytes;
use russh_sftp::protocol::{File, FileAttributes, Packet, Status, StatusCode};
use rustix::io::Errno;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

use crate::files::{FileError, Kind, Meta};

/// The largest packet taken in. OpenSSH sends at most this much data and a header.
const MAX_PACKET: usize = 256 * 1024 + 1024;

/// The next packet without its length. None when the client is done, or has sent a length
/// that cannot be followed: there is no finding the next packet after that.
pub async fn read(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<Bytes>> {
    let length = match stream.read_u32().await {
        Ok(length) => length as usize,
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    };
    if length == 0 || length > MAX_PACKET {
        return Ok(None);
    }
    let mut packet = vec![0; length];
    stream.read_exact(&mut packet).await?;
    Ok(Some(packet.into()))
}

pub async fn write(stream: &mut (impl AsyncWrite + Unpin), packet: Packet) -> io::Result<()> {
    let bytes = Bytes::try_from(packet).map_err(io::Error::other)?;
    stream.write_all(&bytes).await?;
    stream.flush().await
}

/// The request in a packet, or what to answer to one that cannot be read.
pub fn parse(mut packet: Bytes) -> Result<Packet, (u32, StatusCode)> {
    let kind = packet.first().copied().unwrap_or_default();
    // Every request but INIT starts with its ID.
    let id = packet
        .get(1..5)
        .and_then(|id| id.try_into().ok())
        .map_or(0, u32::from_be_bytes);
    Packet::try_from(&mut packet).map_err(|_| {
        if matches!(kind, 1..=20 | 200) {
            (id, StatusCode::BadMessage)
        } else {
            (id, StatusCode::OpUnsupported)
        }
    })
}

/// Why a request is refused.
#[derive(Debug)]
pub struct Refusal(pub StatusCode, pub String);

impl Refusal {
    pub fn failure(message: &str) -> Self {
        Self(StatusCode::Failure, message.to_owned())
    }

    pub fn denied() -> Self {
        Self(StatusCode::PermissionDenied, "Permission denied".to_owned())
    }

    pub fn unsupported() -> Self {
        Self(
            StatusCode::OpUnsupported,
            "Operation unsupported".to_owned(),
        )
    }

    pub fn into_packet(self, id: u32) -> Packet {
        status(id, self.0, self.1)
    }
}

impl From<FileError> for Refusal {
    fn from(error: FileError) -> Self {
        match error {
            FileError::NotFound => Self(StatusCode::NoSuchFile, error.to_string()),
            // What the operating system said is for the log, not for the client.
            FileError::Io(cause) => {
                // A client can cause the rest as often as it likes.
                if machine_fault(&cause) {
                    tracing::warn!(error = %cause, "an SFTP request failed");
                } else {
                    tracing::debug!(error = %cause, "an SFTP request failed");
                }
                Self::failure("The files could not be accessed")
            }
            other => Self::failure(&other.to_string()),
        }
    }
}

/// Whether an error says that something is wrong with the node, not with the request.
fn machine_fault(error: &io::Error) -> bool {
    matches!(
        Errno::from_io_error(error),
        Some(Errno::IO | Errno::ROFS | Errno::NOMEM | Errno::MFILE | Errno::NFILE | Errno::STALE)
    )
}

pub fn status(id: u32, status_code: StatusCode, error_message: String) -> Packet {
    Packet::Status(Status {
        id,
        status_code,
        error_message,
        language_tag: "en".to_owned(),
    })
}

pub fn done(id: u32) -> Packet {
    status(id, StatusCode::Ok, "Success".to_owned())
}

/// A path of the client's as the file layer takes it. `/` and `.` are the server's
/// directory, and a path that does not start there is taken from it.
pub fn path(path: &str) -> Result<String, Refusal> {
    // What was not valid Unicode arrives with this in it, and would name another file.
    if path.contains('\u{fffd}') {
        return Err(Refusal::failure("The name is not valid Unicode"));
    }
    let absolute = match path {
        "." => "/".to_owned(),
        _ if path.starts_with('/') => path.to_owned(),
        _ => format!("/{path}"),
    };
    relative_path(&absolute)
        .map_err(|_| Refusal::failure("The path is too long or has parts that are not allowed"))
}

/// REALPATH is how a client goes up a directory, so `.` and `..` are worked out here, as
/// text, and never above the top.
pub fn normalized(raw: &str) -> Result<String, Refusal> {
    let mut parts = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            part => parts.push(part),
        }
    }
    path(&format!("/{}", parts.join("/")))
}

/// Times that version 3 cannot hold are cut to what it can.
fn seconds(time: i64) -> u32 {
    u32::try_from(time.max(0)).unwrap_or(u32::MAX)
}

pub fn attributes(meta: &Meta) -> FileAttributes {
    let kind = match meta.kind {
        Kind::File => 0o100_000,
        Kind::Directory => 0o040_000,
        Kind::Symlink => 0o120_000,
        Kind::Other => 0o010_000,
    };
    FileAttributes {
        size: Some(meta.size),
        uid: Some(meta.uid),
        user: None,
        gid: Some(meta.gid),
        group: None,
        permissions: Some(kind | meta.mode),
        atime: Some(seconds(meta.accessed)),
        mtime: Some(seconds(meta.modified)),
    }
}

/// One entry of a listing.
pub fn entry(name: String, meta: &Meta) -> File {
    let mut file = File::new(name, attributes(meta));
    // FileZilla reads the kind from this line, which knows only files and directories.
    if meta.kind == Kind::Symlink {
        file.longname.replace_range(..1, "l");
    }
    file
}

#[cfg(test)]
mod tests {
    use prost::bytes::Bytes;
    use russh_sftp::protocol::StatusCode;

    use super::{MAX_PACKET, machine_fault, normalized, parse, path, read};

    #[test]
    fn only_what_is_wrong_with_the_node_is_a_warning() {
        use std::io::Error;

        use rustix::io::Errno;

        let error = |errno: Errno| Error::from_raw_os_error(errno.raw_os_error());
        assert!(machine_fault(&error(Errno::IO)));
        assert!(machine_fault(&error(Errno::ROFS)));
        assert!(!machine_fault(&error(Errno::INVAL)));
        assert!(!machine_fault(&error(Errno::PERM)));
    }

    #[test]
    fn paths_stay_below_the_server() {
        for (given, taken) in [
            ("/", ""),
            (".", ""),
            ("", ""),
            ("a/b", "a/b"),
            ("/a//b/", "a/b"),
        ] {
            assert_eq!(path(given).expect(given), taken);
        }
        for bad in [
            "..",
            "/a/../..",
            "../etc/passwd",
            "/a/./b",
            "a\0b",
            "a\u{fffd}",
        ] {
            assert!(path(bad).is_err(), "{bad:?}");
        }
        for (given, taken) in [
            ("..", ""),
            ("/../../etc", "etc"),
            ("/a/b/..", "a"),
            ("./a/./", "a"),
        ] {
            assert_eq!(normalized(given).expect(given), taken);
        }
    }

    fn answer(bytes: &[u8]) -> (u32, StatusCode) {
        match parse(Bytes::copy_from_slice(bytes)) {
            Err(refused) => refused,
            other => panic!("{bytes:?} gave {other:?}"),
        }
    }

    #[test]
    fn what_cannot_be_read_is_answered_by_its_id() {
        // Unknown type, truncated request, and a string longer than the packet.
        assert_eq!(answer(&[99, 0, 0, 0, 7]), (7, StatusCode::OpUnsupported));
        assert_eq!(answer(&[5, 0, 0, 0, 8, 0]), (8, StatusCode::BadMessage));
        let long = [3, 0, 0, 0, 9, 0xff, 0xff, 0xff, 0xff, b'a'];
        assert_eq!(answer(&long), (9, StatusCode::BadMessage));
        assert_eq!(answer(&[6]), (0, StatusCode::BadMessage));
        // Attributes that claim billions of extensions end with the packet.
        let mut extended = vec![9, 0, 0, 0, 1, 0, 0, 0, 1, b'a'];
        extended.extend([0x80, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
        assert_eq!(answer(&extended), (1, StatusCode::BadMessage));
    }

    #[tokio::test]
    async fn a_length_that_cannot_be_followed_ends_the_stream() {
        let too_long = u32::try_from(MAX_PACKET + 1).expect("fits").to_be_bytes();
        for stream in [&too_long[..], &[0, 0, 0, 0], &[0, 0], &[]] {
            assert!(read(&mut &*stream).await.expect("ends").is_none());
        }
        // Cut off inside a packet.
        assert!(read(&mut &[0, 0, 0, 9, 1][..]).await.is_err());
    }
}
