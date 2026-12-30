//! Backups: listing, making, downloading and restoring them.

use std::{
    io::{BufRead, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, anyhow, bail};
use clap::Subcommand;
use kurogane_core::{
    api::{ConfirmName, Job, JobStarted, JobStatus, Server},
    backups::{Backup, BackupCreated, BackupStatus, CreateBackup},
};
use reqwest::Method;
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, format_description::well_known::Rfc3339, macros::format_description};
use tokio::time::Instant;

use crate::{
    api::{self, Panel},
    servers::{self, pick},
    text,
};

const POLL_EVERY: Duration = Duration::from_secs(1);

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List a server's backups, newest first.
    List {
        /// The server's ID or exact name.
        server: String,
    },
    /// Make a backup.
    Create {
        /// The server's ID or exact name.
        server: String,
        /// What to call it. The date and time when left out.
        #[arg(long)]
        name: Option<String>,
        /// Wait until it is made.
        #[arg(long)]
        wait: bool,
        /// How many seconds --wait waits at most. The backup goes on after that.
        #[arg(long, default_value_t = 3600, requires = "wait", value_parser = crate::seconds())]
        timeout: u64,
    },
    /// Download a backup and check it.
    Download {
        /// The server's ID or exact name.
        server: String,
        /// The backup's ID or exact name.
        backup: String,
        /// The file to write. The backup's name when left out. It must not exist.
        #[arg(long, short)]
        output: Option<PathBuf>,
    },
    /// Replace a server's files with those of a backup. The server must be off.
    Restore {
        /// The server's ID or exact name.
        server: String,
        /// The backup's ID or exact name.
        backup: String,
        /// Do not ask for the server's name.
        #[arg(long)]
        yes: bool,
    },
}

pub async fn run(panel: &Panel, command: Command, json: bool) -> anyhow::Result<()> {
    match command {
        Command::List { server } => list(panel, &server, json).await,
        Command::Create {
            server,
            name,
            wait,
            timeout,
        } => {
            let wait = wait.then(|| Duration::from_secs(timeout));
            create(panel, &server, name, wait, json).await
        }
        Command::Download {
            server,
            backup,
            output,
        } => download(panel, &server, &backup, output, json).await,
        Command::Restore {
            server,
            backup,
            yes,
        } => restore(panel, &server, &backup, yes, json).await,
    }
}

async fn all(panel: &Panel, server: &Server) -> anyhow::Result<Vec<Backup>> {
    panel.all(&format!("servers/{}/backups", server.id)).await
}

async fn find(panel: &Panel, server: &Server, wanted: &str) -> anyhow::Result<Backup> {
    pick("backup", wanted, all(panel, server).await?, |backup| {
        (backup.id, &backup.name)
    })
}

async fn list(panel: &Panel, server: &str, json: bool) -> anyhow::Result<()> {
    let server = servers::find(panel, server).await?;
    let backups = all(panel, &server).await?;
    if json {
        return text::print_json(&backups);
    }
    let rows = backups
        .into_iter()
        .map(|backup| {
            Ok([
                backup.name,
                servers::word(&backup.status),
                backup
                    .size_bytes
                    .map(|size| size.to_string())
                    .unwrap_or_default(),
                backup.created_at.format(&Rfc3339)?,
                if backup.locked { "yes" } else { "" }.into(),
                backup.id.to_string(),
            ])
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    text::table(
        ["NAME", "STATUS", "BYTES", "CREATED", "LOCKED", "ID"],
        &rows,
    )?;
    Ok(())
}

/// Waits for a job to succeed, for as long as `limit`.
async fn wait_for(panel: &Panel, job: &Job, limit: Duration) -> anyhow::Result<()> {
    let deadline = Instant::now() + limit;
    loop {
        let path = format!("jobs/{}", job.id);
        match tokio::time::timeout_at(deadline, panel.get::<Job>(&path)).await {
            Ok(Ok(job)) => match job.status {
                JobStatus::Succeeded => return Ok(()),
                JobStatus::Failed => bail!(
                    "it failed: {}",
                    text::clean(job.error.as_deref().unwrap_or("no reason was given"))
                ),
                JobStatus::Pending | JobStatus::Running => {}
            },
            Ok(Err(error)) if api::is_passing(&error) => {}
            Ok(Err(error)) => return Err(error),
            Err(_) => {}
        }
        if Instant::now() >= deadline {
            bail!(
                "gave up waiting after {} s; it has not ended yet",
                limit.as_secs()
            );
        }
        tokio::time::sleep_until(deadline.min(Instant::now() + POLL_EVERY)).await;
    }
}

async fn create(
    panel: &Panel,
    server: &str,
    name: Option<String>,
    wait: Option<Duration>,
    json: bool,
) -> anyhow::Result<()> {
    let server = servers::find(panel, server).await?;
    let name = match name {
        Some(name) => name,
        None => OffsetDateTime::now_utc().format(format_description!(
            "[year]-[month]-[day] [hour]:[minute]:[second]"
        ))?,
    };
    let path = format!("servers/{}/backups", server.id);
    let created: BackupCreated = panel.post(&path, &CreateBackup { name }).await?;
    let mut backup = created.backup;
    if let Some(limit) = wait {
        wait_for(panel, &created.job, limit).await?;
        let id = backup.id;
        backup = all(panel, &server)
            .await?
            .into_iter()
            .find(|backup| backup.id == id)
            .context("the backup is not in the list any more")?;
    }
    if json {
        return text::print_json(&backup);
    }
    let what = if wait.is_some() { "made" } else { "started" };
    text::line(&backup.id.to_string())?;
    eprintln!("Backup {} {what}.", text::clean(&backup.name));
    Ok(())
}

/// The backup's name as a file name that stays in the current directory.
fn file_name(backup: &Backup) -> String {
    let name: String = backup
        .name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = name.trim_start_matches('.').trim();
    if name.is_empty() {
        format!("{}.tar.gz", backup.id)
    } else {
        format!("{name}.tar.gz")
    }
}

/// Writes the archive beside `target` and puts it there only once it is whole and right.
async fn fetch(panel: &Panel, path: &str, sha256: &str, target: &Path) -> anyhow::Result<u64> {
    let directory = match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    // Removed when dropped, and readable by its owner only, as it holds every file.
    let mut file = tempfile::Builder::new()
        .prefix(".shirogane-")
        .suffix(".part")
        .tempfile_in(directory)
        .with_context(|| format!("could not write in {}", directory.display()))?;
    let mut response = panel.send(panel.request(Method::GET, path)?).await?;
    let mut hash = Sha256::new();
    let mut size = 0;
    while let Some(chunk) = response.chunk().await.context("the download broke off")? {
        hash.update(&chunk);
        size += chunk.len() as u64;
        file.write_all(&chunk)?;
    }
    let got: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if got != sha256 {
        bail!("the download is damaged: its SHA-256 is not the backup's, so it was thrown away");
    }
    file.as_file().sync_all()?;
    file.persist_noclobber(target)
        .map_err(|error| error.error)
        .with_context(|| format!("could not write {}", target.display()))?;
    Ok(size)
}

async fn download(
    panel: &Panel,
    server: &str,
    backup: &str,
    output: Option<PathBuf>,
    json: bool,
) -> anyhow::Result<()> {
    let server = servers::find(panel, server).await?;
    let backup = find(panel, &server, backup).await?;
    let (BackupStatus::Complete, Some(sha256)) = (backup.status, &backup.sha256) else {
        bail!("the backup is not complete");
    };
    let target = output.unwrap_or_else(|| file_name(&backup).into());
    // Before the download, so that no time is wasted. Checked again when the file is placed.
    if target.exists() {
        bail!("{} exists already", target.display());
    }
    let path = format!("servers/{}/backups/{}/content", server.id, backup.id);
    let size = tokio::select! {
        size = fetch(panel, &path, sha256, &target) => size?,
        // So that the partial file is removed.
        _ = tokio::signal::ctrl_c() => return Err(anyhow!("interrupted")),
    };
    if json {
        return text::print_json(&serde_json::json!({
            "path": target.to_string_lossy(),
            "size_bytes": size,
            "sha256": sha256,
        }));
    }
    text::line(&text::clean(&target.to_string_lossy()))?;
    Ok(())
}

async fn restore(
    panel: &Panel,
    server: &str,
    backup: &str,
    yes: bool,
    json: bool,
) -> anyhow::Result<()> {
    let server = servers::find(panel, server).await?;
    let backup = find(panel, &server, backup).await?;
    let name = text::clean(&server.name);
    if !yes {
        eprintln!(
            "Restoring {} replaces every file of {name}; files made since are lost.",
            text::clean(&backup.name)
        );
        eprint!("Type the server's name to go on: ");
        let mut typed = String::new();
        std::io::stdin().lock().read_line(&mut typed)?;
        if typed.trim_end_matches(['\r', '\n']) != server.name {
            bail!("that is not the server's name, so nothing was restored");
        }
    }
    let path = format!("servers/{}/backups/{}/restore", server.id, backup.id);
    let confirmed = ConfirmName { name: server.name };
    let started: JobStarted = panel.post(&path, &confirmed).await?;
    if json {
        return text::print_json(&started.job);
    }
    eprintln!("The restore of {name} has started.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use kurogane_core::backups::{Backup, BackupStatus};
    use time::OffsetDateTime;
    use uuid::Uuid;

    use super::file_name;

    #[test]
    fn a_backups_name_cannot_leave_the_directory() {
        let named = |name: &str| {
            file_name(&Backup {
                id: Uuid::nil(),
                name: name.into(),
                status: BackupStatus::Complete,
                progress: None,
                locked: false,
                size_bytes: None,
                sha256: None,
                storage: None,
                scheduled: false,
                created_by: None,
                log: None,
                created_at: OffsetDateTime::UNIX_EPOCH,
                finished_at: None,
            })
        };
        assert_eq!(named("before update 1.2"), "before update 1.2.tar.gz");
        assert_eq!(named("../../etc/x"), "_.._etc_x.tar.gz");
        assert_eq!(named("C:\\x\u{1b}"), "C__x_.tar.gz");
        assert_eq!(named(".."), format!("{}.tar.gz", Uuid::nil()));
    }
}
