//! Server files. A game server controls everything below its directory, so every path is
//! opened through cap-std, which cannot be led outside it.

mod archive;
mod backup;
mod config;
mod layer;
mod look;

pub use archive::{Task, Watch, prepare_compress, prepare_extract, run as run_task};
pub use backup::{Held, MAX_PATH_BYTES, Mirror, TOO_LARGE, TOO_MANY, note, pack, unpack};
pub use layer::*;
pub use look::{GoOn, hash_files, measure_paths, read_files};

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::Path,
};

use anyhow::{Context, bail};
use cap_std::{ambient_authority, fs::Dir};
use kurogane_proto::v1::ConfigFile;

use crate::config::ContainerUser;

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
/// What an earlier way of writing config files left in a server, which the tests plant.
#[cfg(test)]
const TEMPORARY: &str = ".akagane-new";

/// The tests of the file layer write properties files, and some name a directory handle.
#[cfg(test)]
pub(crate) use in_directory::set_properties;

#[cfg(test)]
mod in_directory {
    use std::{collections::BTreeMap, os::fd::AsRawFd};

    use cap_std::fs::Dir;
    use kurogane_proto::v1::ConfigFile;
    use uuid::Uuid;

    use super::Files;
    use crate::config::ContainerUser;

    impl Files {
        pub fn set_properties(
            &self,
            path: &str,
            set: &BTreeMap<String, String>,
        ) -> anyhow::Result<()> {
            let file = ConfigFile {
                path: path.into(),
                parser: 1,
                set: set.clone().into_iter().collect(),
                booleans: Vec::new(),
            };
            self.configure(&file, &|| Ok(()))
        }
    }

    pub fn set_properties(
        root: &Dir,
        path: &str,
        set: &BTreeMap<String, String>,
        user: ContainerUser,
    ) -> anyhow::Result<()> {
        let server = std::fs::read_link(format!("/proc/self/fd/{}", root.as_raw_fd()))?;
        let staging = server.with_file_name(format!("staging-{}", Uuid::now_v7().simple()));
        let done = Files::new(server, staging.clone(), user, 1 << 30).set_properties(path, set);
        let _ = std::fs::remove_dir(staging);
        done
    }
}

/// Makes the server's directory, owned by the container's user.
pub fn create_server_dir(path: &Path, user: ContainerUser) -> anyhow::Result<Dir> {
    std::fs::create_dir_all(path)?;
    // The last component is in the daemon's own directory, never in the game server's.
    std::os::unix::fs::lchown(path, Some(user.uid), Some(user.gid))?;
    Ok(Dir::open_ambient_dir(path, ambient_authority())?)
}

impl Files {
    /// Sets the keys of one config file, keeping everything else in it. A change like any
    /// other: refused while the server is busy, and held to the disk limit and the link rules.
    pub fn configure(&self, file: &ConfigFile, go_on: config::GoOn<'_>) -> anyhow::Result<()> {
        go_on()?;
        let path = file.path.as_str();
        let before = match self.metadata(path) {
            Err(FileError::NotFound) => {
                // A link that points nowhere is not a missing file.
                if self.symlink_metadata(path).is_ok() {
                    bail!("{path} is a link that cannot be followed");
                }
                None
            }
            Err(error) => return Err(error).with_context(|| format!("{path} cannot be opened")),
            // Opening a pipe or a device could hang the daemon.
            Ok(data) if data.kind != Kind::File => bail!("{path} is not a regular file"),
            Ok(data) if data.size > MAX_CONFIG_BYTES => bail!("{path} is too large to edit"),
            Ok(_) => {
                let mut content = Vec::new();
                self.open_read(path)?
                    .take(MAX_CONFIG_BYTES + 1)
                    .read_to_end(&mut content)?;
                // Cut short, it would be stored cut short.
                if content.len() as u64 > MAX_CONFIG_BYTES {
                    bail!("{path} is too large to edit");
                }
                Some(content)
            }
        };
        let set = file
            .set
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let after = config::edit(
            file.parser(),
            before.as_deref(),
            &set,
            &file.booleans,
            go_on,
        )
        .with_context(|| format!("{path} cannot be edited"))?;
        let Some(after) = after.filter(|after| before.as_ref() != Some(after)) else {
            return Ok(());
        };
        let mut staged = self.stage()?;
        staged.write_all(&after).map_err(FileError::from)?;
        staged.commit(path, Replace::Any)?;
        Ok(())
    }
}

fn continues(line: &[u8]) -> bool {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    line.iter().rev().take_while(|b| **b == b'\\').count() % 2 == 1
}

/// The key a line of a properties file sets, with its escapes undone.
fn key_of(line: &str) -> Option<String> {
    let line = line.trim_start_matches([' ', '\t', '\x0c']);
    if line.is_empty() || line.starts_with(['#', '!']) {
        return None;
    }
    let mut key = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '=' | ':' | ' ' | '\t' | '\x0c' => break,
            '\\' => key.extend(chars.next()),
            c => key.push(c),
        }
    }
    Some(key)
}

fn escape(text: &str, is_key: bool, out: &mut String) {
    for (i, c) in text.chars().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' ' if is_key || i == 0 => out.push_str("\\ "),
            '=' | ':' | '#' | '!' if is_key => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            // Java reads properties as Latin-1, so anything else is written as an escape.
            c => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
}

fn entry(key: &str, value: &str) -> Vec<u8> {
    let mut line = String::new();
    escape(key, true, &mut line);
    line.push('=');
    escape(value, false, &mut line);
    line.push('\n');
    line.into_bytes()
}

fn merge_properties(before: &[u8], set: &BTreeMap<String, String>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut written = BTreeSet::new();
    let mut lines = before.split_inclusive(|b| *b == b'\n');
    while let Some(first) = lines.next() {
        // A line ending in a backslash carries on into the next one.
        let mut logical = first.to_vec();
        let comment = matches!(first.trim_ascii_start().first(), Some(b'#' | b'!'));
        let mut last = first;
        while !comment && continues(last) {
            let Some(next) = lines.next() else { break };
            logical.extend_from_slice(next);
            last = next;
        }
        let key = key_of(String::from_utf8_lossy(first).trim_end_matches(['\n', '\r']));
        match key.and_then(|key| set.get_key_value(&key)) {
            Some((key, value)) => {
                if written.insert(key) {
                    out.extend(entry(key, value));
                }
            }
            None => out.extend(logical),
        }
    }
    for (key, value) in set {
        if !written.contains(key) {
            if out.last().is_some_and(|b| *b != b'\n') {
                out.push(b'\n');
            }
            out.extend(entry(key, value));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, os::unix::fs::MetadataExt};

    use super::{create_server_dir, merge_properties, set_properties};
    use crate::config::ContainerUser;

    fn set(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    }

    fn me(path: &std::path::Path) -> ContainerUser {
        let data = std::fs::metadata(path).expect("metadata");
        ContainerUser {
            uid: data.uid(),
            gid: data.gid(),
        }
    }

    #[test]
    fn unknown_keys_and_comments_stay() {
        let before =
            b"# comment \\\nmotd=Hi \\\n  there\nserver-port : 1\nlong=a\\\nserver-port=no\n";
        let after = merge_properties(
            before,
            &set(&[("server-port", "25600"), ("new key", " é\n")]),
        );
        assert_eq!(
            String::from_utf8(after).expect("utf8"),
            "# comment \\\nmotd=Hi \\\n  there\nserver-port=25600\nlong=a\\\nserver-port=no\n\
             new\\ key=\\ \\u00e9\\n\n"
        );
    }

    #[test]
    fn folders_and_pipes_in_the_way_neither_hang_nor_stop_the_rest() {
        let base = tempfile::tempdir().expect("tempdir");
        let user = me(base.path());
        let root = create_server_dir(base.path(), user).expect("dir");
        let wanted = set(&[("a", "b")]);
        let kept = base.path().join(super::TEMPORARY).join("theirs");
        std::fs::create_dir_all(&kept).expect("mkdir");
        set_properties(&root, "server.properties", &wanted, user).expect("writes");
        assert!(kept.exists());

        std::fs::create_dir(base.path().join("folder")).expect("mkdir");
        let pipe = std::process::Command::new("mkfifo")
            .arg(base.path().join("pipe"))
            .status();
        assert!(pipe.expect("mkfifo").success());
        for path in ["folder", "pipe"] {
            let error = set_properties(&root, path, &wanted, user).expect_err("refused");
            assert_eq!(error.to_string(), format!("{path} is not a regular file"));
        }
    }

    #[test]
    fn links_cannot_lead_outside_the_server() {
        let base = tempfile::tempdir().expect("tempdir");
        let outside = base.path().join("secret");
        std::fs::write(&outside, "keep=me\n").expect("write");
        let server = base.path().join("server");
        let user = me(base.path());
        let root = create_server_dir(&server, user).expect("dir");
        let wanted = set(&[("a", "b")]);
        for target in [outside.as_path(), std::path::Path::new("../secret")] {
            std::os::unix::fs::symlink(target, server.join("server.properties")).expect("link");
            assert!(set_properties(&root, "server.properties", &wanted, user).is_err());
            std::fs::remove_file(server.join("server.properties")).expect("remove");
        }
        std::os::unix::fs::symlink(base.path(), server.join("config")).expect("link");
        assert!(set_properties(&root, "config/secret", &wanted, user).is_err());
        // A temporary name planted as a link is replaced, not written through.
        std::os::unix::fs::symlink(&outside, server.join(super::TEMPORARY)).expect("link");
        set_properties(&root, "nested/a.properties", &wanted, user).expect("writes");
        set_properties(&root, "eula.txt", &wanted, user).expect("writes");
        assert_eq!(
            std::fs::read_to_string(&outside).expect("read"),
            "keep=me\n"
        );
        // Links are not followed when measuring either.
        std::fs::write(base.path().join("big"), vec![1; 1 << 20]).expect("write");
        let usage = crate::tree::measure(&server)
            .expect("measured")
            .expect("there");
        assert!(usage.bytes < 1 << 19);
    }
}
