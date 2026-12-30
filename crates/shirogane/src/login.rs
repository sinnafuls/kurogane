//! Where the address and the key come from: the environment, or else the file that
//! `shirogane login` writes.

use std::{
    fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::api::{self, Panel};

// No `Debug`, so that the key cannot end up in a message.
#[derive(Deserialize, Serialize)]
struct Saved {
    url: String,
    key: String,
}

fn config_file() -> anyhow::Result<PathBuf> {
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    let directory = if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_CONFIG_HOME")
            .filter(|path| path.is_absolute())
            .or_else(|| Some(var("HOME")?.join(".config")))
    };
    Ok(directory
        .context("no directory for settings; set SHIROGANE_URL and SHIROGANE_KEY")?
        .join("shirogane")
        .join("config.json"))
}

fn load(path: &Path) -> anyhow::Result<Option<Saved>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", path.display()));
        }
    };
    // Not with the parser's message, which may quote the file and so the key.
    let saved = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("{} is damaged; sign in again", path.display()))?;
    Ok(Some(saved))
}

/// Replaces the file as a whole. It is never readable by others, not even while being written.
fn save(path: &Path, saved: &Saved) -> anyhow::Result<()> {
    let directory = path
        .parent()
        .context("the settings file has no directory")?;
    fs::create_dir_all(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    // Made with mode 0600.
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&serde_json::to_vec(saved)?)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// The address and key to use. Each variable wins over the file, but the stored key is only
/// sent to the stored panel.
fn choose(
    url: Option<String>,
    key: Option<String>,
    saved: Option<Saved>,
) -> anyhow::Result<(String, String)> {
    let (saved_url, saved_key) = saved.map(|saved| (saved.url, saved.key)).unzip();
    let elsewhere = match (&url, &saved_url) {
        (Some(url), Some(saved)) => api::address(url)?.origin() != api::address(saved)?.origin(),
        _ => false,
    };
    let key = match key {
        Some(key) => Some(key),
        None if elsewhere => bail!(
            "SHIROGANE_URL names another panel than the one signed in to; set SHIROGANE_KEY too"
        ),
        None => saved_key,
    };
    match (url.or(saved_url), key) {
        (Some(url), Some(key)) => Ok((url, key)),
        _ => bail!("not signed in: run `shirogane login`, or set SHIROGANE_URL and SHIROGANE_KEY"),
    }
}

fn variable(name: &str) -> anyhow::Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value).filter(|value| !value.is_empty())),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => bail!("{name} is not text"),
    }
}

/// The panel that commands talk to.
pub fn panel() -> anyhow::Result<Panel> {
    let url = variable("SHIROGANE_URL")?;
    let key = variable("SHIROGANE_KEY")?;
    // The file is not needed, and may be missing or broken, when both are set.
    let saved = if url.is_some() && key.is_some() {
        None
    } else {
        load(&config_file()?)?
    };
    let (url, key) = choose(url, key, saved)?;
    Panel::new(&url, &key)
}

fn read_line() -> anyhow::Result<String> {
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

pub async fn login(url: Option<String>, key_stdin: bool) -> anyhow::Result<()> {
    let url = match url {
        Some(url) if !url.is_empty() => url,
        _ => {
            eprint!("Panel address: ");
            read_line()?
        }
    };
    // Before the key is asked for, so that a refused address costs nothing.
    api::address(&url)?;
    let key = if key_stdin {
        read_line()?
    } else {
        rpassword::prompt_password("API key: ")
            .context("could not read from the terminal; use --key-stdin")?
    };
    let panel = Panel::new(&url, &key)?;
    panel.get::<serde_json::Value>("servers?limit=1").await?;
    let path = config_file()?;
    let saved = Saved {
        url: panel.url.to_string(),
        key: panel.key().to_owned(),
    };
    save(&path, &saved).with_context(|| format!("could not write {}", path.display()))?;
    eprintln!("Signed in to {}, stored in {}.", saved.url, path.display());
    if variable("SHIROGANE_KEY")?.is_some() {
        eprintln!("SHIROGANE_KEY is set, and wins over what was stored.");
    }
    Ok(())
}

pub fn logout() -> anyhow::Result<()> {
    let path = config_file()?;
    match fs::remove_file(&path) {
        Ok(()) => eprintln!(
            "Removed {}. The key still works until you revoke it in the panel.",
            path.display()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => eprintln!("Not signed in."),
        Err(error) => {
            return Err(error).with_context(|| format!("could not remove {}", path.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Saved, choose, load, save};

    fn saved() -> Option<Saved> {
        Some(Saved {
            url: "https://panel.example.com/".into(),
            key: "kg_saved".into(),
        })
    }

    #[test]
    fn variables_win_and_the_stored_key_stays_with_its_panel() {
        let chosen = |url: Option<&str>, key: Option<&str>, saved| {
            choose(url.map(Into::into), key.map(Into::into), saved).ok()
        };
        let pair = |url: &str, key: &str| Some((url.to_owned(), key.to_owned()));
        let stored = "https://panel.example.com/";
        assert_eq!(chosen(None, None, saved()), pair(stored, "kg_saved"));
        assert_eq!(
            chosen(None, Some("kg_env"), saved()),
            pair(stored, "kg_env")
        );
        let same = "https://panel.example.com:443";
        assert_eq!(chosen(Some(same), None, saved()), pair(same, "kg_saved"));
        assert_eq!(chosen(Some("https://other.example"), None, saved()), None);
        assert_eq!(chosen(None, Some("kg_env"), None), None);
    }

    #[test]
    fn the_stored_file_is_private() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("shirogane").join("config.json");
        save(&path, &saved().expect("some")).expect("saves");
        save(&path, &saved().expect("some")).expect("replaces");
        assert_eq!(load(&path).expect("loads").expect("some").key, "kg_saved");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &std::path::Path| {
                std::fs::metadata(path).expect("there").permissions().mode() & 0o777
            };
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().expect("has one")), 0o700);
        }
    }
}
