//! One SFTP session: what each request does with the server's files. Every request is
//! checked against what the panel last said the client may do, also on handles that were
//! opened before that changed.

use std::{
    collections::HashMap,
    os::unix::fs::FileExt as _,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Packet, StatusCode, Version,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{OwnedSemaphorePermit, Semaphore},
};

use super::{
    access::Grant,
    wire::{self, Refusal},
};
use crate::{
    files::{Entries, FileError, Files, Kind, Meta, WriteOptions, Writer},
    node::Node,
};

/// Requests the whole node works on at once. A stalled disk keeps their threads, and the
/// blocking pool has 512 for installs, removals and the rest.
static TURNS: Semaphore = Semaphore::const_new(64);
/// Files and directories one connection may have open.
pub const OPEN_HANDLES: usize = 100;
/// More than this is read in several requests. OpenSSH takes no answer of 256 KiB or more.
const MAX_READ: u32 = 255 * 1024;
const BATCH: usize = 100;
/// Taken from the mode a client asks for when it makes something, as a shell would.
const UMASK: u32 = 0o022;

/// What a connection may still open, over all its channels.
pub type Handles = Arc<Semaphore>;

enum Open {
    Directory(Entries),
    Read(std::fs::File),
    Write { writer: Writer, readable: bool },
}

struct Session {
    files: Files,
    grant: Arc<Grant>,
    handles: Handles,
    open: HashMap<u32, (Open, OwnedSemaphorePermit)>,
    next: u32,
}

/// Serves one channel until the client closes it or stops making sense.
pub async fn serve(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    node: Arc<Node>,
    grant: Arc<Grant>,
    handles: Handles,
) {
    let Some(files) = node.files(grant.server) else {
        return;
    };
    // The first packet says which version, and nothing comes before it.
    let Ok(Some(first)) = wire::read(&mut stream).await else {
        return;
    };
    if !matches!(wire::parse(first), Ok(Packet::Init(_))) {
        return;
    }
    if wire::write(&mut stream, Version::new().into())
        .await
        .is_err()
    {
        return;
    }
    let mut session = Session {
        files,
        grant,
        handles,
        open: HashMap::new(),
        next: 0,
    };
    // One request at a time: a client that does not take an answer is not read from.
    // shortcut: requests of one channel are not carried out side by side; upgrade when
    // transfers over a slow disk or a long link are too slow.
    while let Ok(Some(packet)) = wire::read(&mut stream).await {
        let reply = match wire::parse(packet) {
            Ok(Packet::Init(_)) => return,
            Ok(request) => {
                // Waited for here, where the end of the connection stops the wait.
                let Ok(turn) = TURNS.acquire().await else {
                    return;
                };
                let answered = tokio::task::spawn_blocking(move || {
                    // Held by the work itself, which goes on if nobody waits for it.
                    let _turn = turn;
                    let reply = session.answer(request);
                    (session, reply)
                });
                let Ok((back, reply)) = answered.await else {
                    return;
                };
                session = back;
                reply
            }
            Err((id, code)) => Packet::error(id, code),
        };
        if wire::write(&mut stream, reply).await.is_err() {
            return;
        }
    }
}

/// The next number that no open handle has: a channel that lasts long enough comes round.
fn free_number<T>(open: &HashMap<u32, T>, last: &mut u32) -> u32 {
    loop {
        *last = last.wrapping_add(1);
        if !open.contains_key(last) {
            return *last;
        }
    }
}

fn time(seconds: Option<u32>) -> Option<SystemTime> {
    seconds.map(|s| UNIX_EPOCH + Duration::from_secs(s.into()))
}

fn name(id: u32, path: &str) -> Packet {
    Packet::Name(Name {
        id,
        files: vec![File::dummy(format!("/{path}"))],
    })
}

fn attrs(id: u32, meta: &Meta) -> Packet {
    Packet::Attrs(Attrs {
        id,
        attrs: wire::attributes(meta),
    })
}

/// Owner and group cannot be changed. A request for nothing else is refused, and along
/// with other things it is passed over, so that clients that always send it still work.
fn only_owner(attributes: &FileAttributes) -> bool {
    (attributes.uid.is_some() || attributes.gid.is_some())
        && attributes.size.is_none()
        && attributes.permissions.is_none()
        && attributes.atime.is_none()
        && attributes.mtime.is_none()
}

fn no_such_handle() -> Refusal {
    Refusal::failure("No such handle")
}

fn number(handle: &[u8]) -> Result<u32, Refusal> {
    handle
        .try_into()
        .map(u32::from_be_bytes)
        .map_err(|_| no_such_handle())
}

impl Session {
    fn read_allowed(&self) -> Result<(), Refusal> {
        self.grant
            .can_read()
            .then_some(())
            .ok_or_else(Refusal::denied)
    }

    fn write_allowed(&self) -> Result<(), Refusal> {
        self.grant
            .can_write()
            .then_some(())
            .ok_or_else(Refusal::denied)
    }

    /// Taken before anything is opened, so that a refused open has changed nothing.
    fn room(&self) -> Result<OwnedSemaphorePermit, Refusal> {
        self.handles
            .clone()
            .try_acquire_owned()
            .map_err(|_| Refusal::failure("Too many files are open"))
    }

    fn keep(&mut self, id: u32, open: Open, permit: OwnedSemaphorePermit) -> Packet {
        let number = free_number(&self.open, &mut self.next);
        self.open.insert(number, (open, permit));
        Packet::Handle(Handle {
            id,
            handle: number.to_be_bytes().to_vec().into(),
        })
    }

    fn held(&mut self, handle: &[u8]) -> Result<&mut Open, Refusal> {
        let number = number(handle)?;
        self.open
            .get_mut(&number)
            .map(|(open, _)| open)
            .ok_or_else(no_such_handle)
    }

    fn answer(&mut self, request: Packet) -> Packet {
        let id = request.get_request_id();
        self.perform(id, request)
            .unwrap_or_else(|refusal| refusal.into_packet(id))
    }

    fn perform(&mut self, id: u32, request: Packet) -> Result<Packet, Refusal> {
        match request {
            Packet::RealPath(r) => {
                let path = wire::normalized(&r.path)?;
                // Following links reads the directory; going somewhere to upload does not.
                let real = if self.grant.can_read() {
                    match self.files.real_path(&path) {
                        Ok(real) => real,
                        // Nothing there yet, or nothing that may be told about.
                        Err(FileError::NotFound) => path,
                        Err(error) => return Err(error.into()),
                    }
                } else {
                    path
                };
                Ok(name(id, &real))
            }
            Packet::Stat(r) => {
                self.read_allowed()?;
                Ok(attrs(id, &self.files.metadata(&wire::path(&r.path)?)?))
            }
            Packet::Lstat(r) => {
                self.read_allowed()?;
                let path = wire::path(&r.path)?;
                Ok(attrs(id, &self.files.symlink_metadata(&path)?))
            }
            Packet::Fstat(r) => {
                self.read_allowed()?;
                let meta = match self.held(r.handle.as_bytes())? {
                    Open::Read(file) => Meta::from(&file.metadata().map_err(FileError::from)?),
                    Open::Write { writer, .. } => writer.metadata()?,
                    Open::Directory(_) => return Err(Refusal::failure("That is a directory")),
                };
                Ok(attrs(id, &meta))
            }
            // Links are not made, and what one leads to is told only as a place inside.
            Packet::ReadLink(r) => {
                self.read_allowed()?;
                let path = wire::path(&r.path)?;
                if self.files.symlink_metadata(&path)?.kind != Kind::Symlink {
                    return Err(Refusal::failure("That is not a link"));
                }
                Ok(name(id, &self.files.real_path(&path)?))
            }
            Packet::OpenDir(r) => {
                self.read_allowed()?;
                let permit = self.room()?;
                let entries = self.files.read_dir(&wire::path(&r.path)?)?;
                Ok(self.keep(id, Open::Directory(entries), permit))
            }
            Packet::ReadDir(r) => {
                self.read_allowed()?;
                let Open::Directory(entries) = self.held(r.handle.as_bytes())? else {
                    return Err(Refusal::failure("That is not a directory"));
                };
                let mut files = Vec::new();
                for found in entries.take(BATCH) {
                    let found = found?;
                    let name = found.name.to_string_lossy().into_owned();
                    files.push(wire::entry(name, &found.meta));
                }
                Ok(if files.is_empty() {
                    wire::status(id, StatusCode::Eof, "End of the directory".to_owned())
                } else {
                    Packet::Name(Name { id, files })
                })
            }
            Packet::Open(r) => {
                let permit = self.room()?;
                let open = self.open_file(&r.filename, r.pflags, &r.attrs)?;
                Ok(self.keep(id, open, permit))
            }
            Packet::Close(r) => {
                let number = number(r.handle.as_bytes())?;
                match self.open.remove(&number) {
                    Some(_) => Ok(wire::done(id)),
                    None => Err(no_such_handle()),
                }
            }
            Packet::Read(r) => {
                self.read_allowed()?;
                let open = self.held(r.handle.as_bytes())?;
                let mut data = vec![0; r.len.min(MAX_READ) as usize];
                let read = match open {
                    Open::Read(file) => {
                        file.read_at(&mut data, r.offset).map_err(FileError::from)?
                    }
                    Open::Write {
                        writer,
                        readable: true,
                    } => writer.read_at(r.offset, &mut data)?,
                    _ => return Err(Refusal::failure("That is not open for reading")),
                };
                if read == 0 && r.len > 0 {
                    let end = "End of the file".to_owned();
                    return Ok(wire::status(id, StatusCode::Eof, end));
                }
                data.truncate(read);
                Ok(Packet::Data(Data { id, data }))
            }
            Packet::Write(r) => {
                self.write_allowed()?;
                let Open::Write { writer, .. } = self.held(r.handle.as_bytes())? else {
                    return Err(Refusal::failure("That is not open for writing"));
                };
                writer.write_at(r.offset, &r.data)?;
                Ok(wire::done(id))
            }
            Packet::SetStat(r) => {
                self.write_allowed()?;
                if only_owner(&r.attrs) {
                    return Err(Refusal::unsupported());
                }
                let path = wire::path(&r.path)?;
                if let Some(size) = r.attrs.size {
                    self.files
                        .open_write(&path, WriteOptions::default())?
                        .set_len(size)?;
                }
                if let Some(mode) = r.attrs.permissions {
                    self.files.set_permissions(&path, mode)?;
                }
                let (accessed, modified) = (time(r.attrs.atime), time(r.attrs.mtime));
                if accessed.is_some() || modified.is_some() {
                    self.files.set_times(&path, accessed, modified)?;
                }
                Ok(wire::done(id))
            }
            Packet::FSetStat(r) => {
                self.write_allowed()?;
                if only_owner(&r.attrs) {
                    return Err(Refusal::unsupported());
                }
                let Open::Write { writer, .. } = self.held(r.handle.as_bytes())? else {
                    return Err(Refusal::failure("That is not open for writing"));
                };
                if let Some(size) = r.attrs.size {
                    writer.set_len(size)?;
                }
                if let Some(mode) = r.attrs.permissions {
                    writer.set_permissions(mode)?;
                }
                let (accessed, modified) = (time(r.attrs.atime), time(r.attrs.mtime));
                if accessed.is_some() || modified.is_some() {
                    writer.set_times(accessed, modified)?;
                }
                Ok(wire::done(id))
            }
            Packet::MkDir(r) => {
                self.write_allowed()?;
                let path = wire::path(&r.path)?;
                self.files.create_dir(&path)?;
                if let Some(mode) = r.attrs.permissions {
                    self.files.set_permissions(&path, mode & !UMASK)?;
                }
                Ok(wire::done(id))
            }
            Packet::RmDir(r) => {
                self.write_allowed()?;
                self.files.remove_dir(&wire::path(&r.path)?)?;
                Ok(wire::done(id))
            }
            Packet::Remove(r) => {
                self.write_allowed()?;
                self.files.remove_file(&wire::path(&r.filename)?)?;
                Ok(wire::done(id))
            }
            // Never replaces anything. posix-rename, which would, is not offered.
            Packet::Rename(r) => {
                self.write_allowed()?;
                let (from, to) = (wire::path(&r.oldpath)?, wire::path(&r.newpath)?);
                self.files.rename(&from, &to)?;
                Ok(wire::done(id))
            }
            _ => Err(Refusal::unsupported()),
        }
    }

    fn open_file(
        &self,
        path: &str,
        flags: OpenFlags,
        attributes: &FileAttributes,
    ) -> Result<Open, Refusal> {
        let path = wire::path(path)?;
        let writing = flags.intersects(
            OpenFlags::WRITE | OpenFlags::APPEND | OpenFlags::CREATE | OpenFlags::TRUNCATE,
        );
        if !writing {
            self.read_allowed()?;
            return Ok(Open::Read(self.files.open_read(&path)?));
        }
        self.write_allowed()?;
        let readable = flags.contains(OpenFlags::READ);
        if readable {
            self.read_allowed()?;
        }
        let create = flags.contains(OpenFlags::CREATE);
        let new = create && matches!(self.files.symlink_metadata(&path), Err(FileError::NotFound));
        let writer = self.files.open_write(
            &path,
            WriteOptions {
                create,
                exclusive: create && flags.contains(OpenFlags::EXCLUDE),
                truncate: flags.contains(OpenFlags::TRUNCATE),
                append: flags.contains(OpenFlags::APPEND),
                read: readable,
            },
        )?;
        // The mode is for a file that the request makes, not for one that is there.
        if let Some(mode) = attributes.permissions.filter(|_| new) {
            writer.set_permissions(mode & !UMASK)?;
        }
        Ok(Open::Write { writer, readable })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::free_number;

    #[test]
    fn a_number_that_comes_round_passes_over_open_handles() {
        let open = HashMap::from([(u32::MAX, ()), (0, ()), (1, ())]);
        let mut last = u32::MAX - 1;
        assert_eq!(free_number(&open, &mut last), 2);
        assert_eq!(free_number(&open, &mut last), 3);
    }
}
