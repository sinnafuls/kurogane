//! `secret.key` in the data directory, which encrypts what the database must not hold in the
//! clear, and the random tokens of the panel.
//!
//! What is sealed is one version byte, a random 24 byte nonce and the XChaCha20-Poly1305 output,
//! bound to the ID of the row it belongs to.

use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};

use anyhow::{Context, anyhow, bail};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use kurogane_db::two_factor::{self, Stored};
use uuid::Uuid;

use crate::AppState;

const FILE: &str = "secret.key";
const VERSION: u8 = 1;
const KEY_BYTES: usize = 32;
const NONCE_BYTES: usize = 24;

pub struct SecretKey(XChaCha20Poly1305);

impl SecretKey {
    pub fn seal(&self, owner: Uuid, secret: &[u8]) -> anyhow::Result<Vec<u8>> {
        let nonce = random::<NONCE_BYTES>()?;
        let payload = Payload {
            msg: secret,
            aad: owner.as_bytes(),
        };
        let sealed = self
            .0
            .encrypt(&XNonce::from(nonce), payload)
            .map_err(|_| anyhow!("could not encrypt a secret"))?;
        let mut all = vec![VERSION];
        all.extend_from_slice(&nonce);
        all.extend(sealed);
        Ok(all)
    }

    pub fn open(&self, owner: Uuid, sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
        let Some((&VERSION, rest)) = sealed.split_first() else {
            bail!("a stored secret has a format that this panel does not know");
        };
        let (nonce, sealed) = rest
            .split_first_chunk::<NONCE_BYTES>()
            .context("a stored secret is cut short")?;
        let payload = Payload {
            msg: sealed,
            aad: owner.as_bytes(),
        };
        self.0
            .decrypt(&XNonce::from(*nonce), payload)
            .map_err(|_| anyhow!("the key does not open a stored secret"))
    }
}

/// Random bytes from the operating system.
pub fn random<const N: usize>() -> anyhow::Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|error| anyhow!("no random numbers: {error}"))?;
    Ok(bytes)
}

/// 32 random bytes as base64url, which is what keys and links carry.
pub fn token() -> anyhow::Result<String> {
    Ok(BASE64_URL_SAFE_NO_PAD.encode(random::<32>()?))
}

impl AppState {
    /// The key that [`start`] loaded. Without it this is an error: nothing else reads the file,
    /// and nothing else makes one.
    pub fn secret_key(&self) -> anyhow::Result<&SecretKey> {
        self.secret_key.get().context("secret.key was not loaded")
    }
}

/// Reads `secret.key` in the data directory, or makes it. Run before the panel serves.
///
/// Fails when the file is damaged or is not the one the database was written with, and when it
/// is gone while the database has encrypted secrets.
pub async fn start(state: &AppState) -> anyhow::Result<()> {
    let stored = two_factor::any_secret(&state.db).await?;
    let data_dir = state.config.data_dir.clone();
    let key = tokio::task::spawn_blocking(move || load(&data_dir, &stored)).await??;
    // A second call finds the same file, so what is there stays.
    let _ = state.secret_key.set(key);
    Ok(())
}

/// `stored` is one secret of each kind that the database has.
fn load(data_dir: &Path, stored: &[Stored]) -> anyhow::Result<SecretKey> {
    let path = data_dir.join(FILE);
    let exists = path
        .try_exists()
        .with_context(|| format!("could not look for {}", path.display()))?;
    if !exists {
        if !stored.is_empty() {
            bail!(
                "{} is missing, and the database has secrets that only it opens; restore it from \
                 a backup, or run {}",
                path.display(),
                commands(stored.iter())
            );
        }
        create(data_dir, &path)
            .with_context(|| format!("could not make the key in {}", path.display()))?;
    }
    let key = read(&path)?;
    let closed: Vec<&Stored> = stored
        .iter()
        .filter(|secret| key.open(secret.owner, &secret.sealed).is_err())
        .collect();
    if !closed.is_empty() {
        bail!(
            "{} is not the key this database was written with; restore the right one, or run {}",
            path.display(),
            commands(closed.into_iter())
        );
    }
    Ok(key)
}

/// The commands that give up on these secrets.
fn commands<'a>(secrets: impl Iterator<Item = &'a Stored>) -> String {
    let (two_factor, other): (Vec<_>, Vec<_>) = secrets.partition(|secret| secret.two_factor);
    let mut commands = Vec::new();
    if !two_factor.is_empty() {
        commands.push("`kurogane admin reset-two-factor --all`");
    }
    if !other.is_empty() {
        commands.push("`kurogane admin forget-secrets`");
    }
    commands.join(" and ")
}

fn read(path: &Path) -> anyhow::Result<SecretKey> {
    let bytes = read_bytes(path).with_context(|| {
        format!(
            "{} could not be read; check its owner, its permissions and the disk, and keep the \
             file, which may be fine",
            path.display()
        )
    })?;
    XChaCha20Poly1305::new_from_slice(&bytes)
        .map(SecretKey)
        .map_err(|_| {
            anyhow!(
                "{} is damaged: it does not hold {KEY_BYTES} bytes; restore it from a backup, or \
                 run `kurogane admin reset-two-factor --all`, then remove the file, and the panel \
                 makes a new one",
                path.display()
            )
        })
}

/// No more of the file than tells whether it has the right length.
fn read_bytes(path: &Path) -> io::Result<Vec<u8>> {
    keep_private(path)?;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(KEY_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Writes the key elsewhere and links it into place, so that it is whole or not there, and so
/// that one which is there is never replaced.
fn create(data_dir: &Path, path: &Path) -> anyhow::Result<()> {
    let mut directory = fs::DirBuilder::new();
    directory.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
    directory.create(data_dir)?;

    let staging = data_dir.join(format!(".{FILE}-{}", Uuid::now_v7()));
    let key = random::<KEY_BYTES>()?;
    let written = write_private(&staging, &key).and_then(|()| fs::hard_link(&staging, path));
    // Best effort: what matters is the link.
    let _ = fs::remove_file(&staging);
    match written {
        // Another panel process made it first, and that one is used.
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error.into()),
        _ => {}
    }
    #[cfg(unix)]
    fs::File::open(data_dir)?.sync_all()?;
    Ok(())
}

fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

/// Takes access away from others, as after a restore that widened it.
fn keep_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        if fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
            tracing::warn!(path = %path.display(), "others could read this; taking that away");
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use kurogane_db::two_factor::Stored;
    use uuid::Uuid;

    use super::{FILE, SecretKey, load};

    fn stored(key: &SecretKey, two_factor: bool) -> Stored {
        let owner = Uuid::now_v7();
        let sealed = key.seal(owner, b"secret").expect("sealed");
        Stored {
            two_factor,
            owner,
            sealed,
        }
    }

    /// The error of a start that does not happen.
    fn refusal(data: &std::path::Path, secrets: &[Stored]) -> String {
        match load(data, secrets) {
            Ok(_) => panic!("the key loaded"),
            Err(error) => format!("{error:#}"),
        }
    }

    #[test]
    fn the_key_is_made_once_and_seals_for_one_owner() {
        let data = tempfile::tempdir().expect("directory");
        let directory = data.path().join("data");
        let owner = Uuid::now_v7();
        let first = load(&directory, &[]).expect("made");
        let sealed = first.seal(owner, b"secret").expect("sealed");
        assert_ne!(sealed, first.seal(owner, b"secret").expect("sealed"));

        let secret = Stored {
            two_factor: true,
            owner,
            sealed: sealed.clone(),
        };
        let again = load(&directory, &[secret]).expect("loaded");
        assert_eq!(again.open(owner, &sealed).expect("opened"), b"secret");
        assert!(again.open(Uuid::now_v7(), &sealed).is_err());
        let mut other = sealed.clone();
        other[0] = 2;
        assert!(again.open(owner, &other).is_err());
        assert!(again.open(owner, &sealed[..10]).is_err());
        assert_eq!(fs::read_dir(&directory).expect("list").count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(directory.join(FILE))
                .expect("file")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_wrong_damaged_or_missing_key_stops_the_panel_and_replaces_nothing() {
        let data = tempfile::tempdir().expect("directory");
        let first = load(data.path(), &[]).expect("made");
        let secrets = [stored(&first, true)];
        let path = data.path().join(FILE);

        fs::write(&path, [7; 32]).expect("another key");
        assert!(load(data.path(), &secrets).is_err());
        for damaged in [&b""[..], b"short", &[0; 33]] {
            fs::write(&path, damaged).expect("damaged");
            assert!(load(data.path(), &[]).is_err());
            assert_eq!(fs::read(&path).expect("kept"), damaged);
        }
        fs::remove_file(&path).expect("removed");
        assert!(load(data.path(), &secrets).is_err());
        assert!(!path.exists());
        assert!(load(data.path(), &[]).is_ok());
    }

    #[test]
    fn a_refused_start_names_the_commands_that_give_up_the_secrets() {
        let data = tempfile::tempdir().expect("directory");
        let first = load(data.path(), &[]).expect("made");
        let other = tempfile::tempdir().expect("directory");
        let second = load(other.path(), &[]).expect("made");
        let two_factor = "`kurogane admin reset-two-factor --all`";
        let forget = "`kurogane admin forget-secrets`";

        // A recovery done by halves: one kind is of this key, another of the one before.
        let mixed = [stored(&first, true), stored(&second, false)];
        let error = refusal(data.path(), &mixed);
        assert!(
            error.contains(forget) && !error.contains(two_factor),
            "{error}"
        );

        fs::remove_file(data.path().join(FILE)).expect("removed");
        for (secrets, named, not) in [
            (vec![stored(&first, true)], two_factor, forget),
            (vec![stored(&first, false)], forget, two_factor),
        ] {
            let error = refusal(data.path(), &secrets);
            assert!(error.contains(named) && !error.contains(not), "{error}");
        }
        let both = [stored(&first, true), stored(&first, false)];
        let error = refusal(data.path(), &both);
        assert!(
            error.contains(forget) && error.contains(two_factor),
            "{error}"
        );
    }
}
