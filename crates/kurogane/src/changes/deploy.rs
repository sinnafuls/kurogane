//! The files of a deploy (`docs/api/git.md`): put in place once the backup is complete, the
//! removed ones last, and then what the link asks for if the server is running.

use kurogane_core::{changes::ChangeStatus, git::After};
use kurogane_db::{
    audit::Actor,
    changes::ChangeRow,
    git::{self as db, LinkRow},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Halt, advance, failed, files, live, problem, row_of, spool, start_and_wait, stop};
use crate::{
    AppState,
    api::servers::run_command,
    git::{self, Fetched, compare},
};

/// What a deploy's change does, kept with it.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Asked {
    pub link: Uuid,
    pub commit: String,
    /// Of the comparison that was agreed to.
    pub digest: String,
    pub after: Option<After>,
}

const CHANGED: &str = "The repository or the files have changed since you looked. Look again.";

async fn link(state: &AppState, asked: &Asked) -> Result<LinkRow, Halt> {
    db::find(&state.db, asked.link)
        .await?
        .ok_or_else(|| failed("The link was removed."))
}

/// The commit that was agreed to, before anything is touched.
pub(super) async fn fetch(state: &AppState, asked: &Asked) -> Result<Fetched, Halt> {
    drop(state.git.gate.read().await);
    if let Some(fetched) = git::take_ready(state, asked.link, &asked.commit) {
        return Ok(fetched);
    }
    let row = link(state, asked).await?;
    let place = state.git.place(row.server_id).await.map_err(problem)?;
    let fetched = git::download(state, &row, &place).await.map_err(problem)?;
    if fetched.checkout.commit != asked.commit {
        return Err(failed(CHANGED));
    }
    Ok(fetched)
}

pub(super) async fn apply(
    state: &AppState,
    change: &ChangeRow,
    asked: &Asked,
    mut fetched: Fetched,
) -> Result<(), Halt> {
    let (server_id, id) = (change.server_id, change.shown.id);
    let row = link(state, asked).await?;
    let record = db::files(&state.db, asked.link).await?;
    let folder = row.shown.folder;
    let compared = compare::compare(
        state,
        server_id,
        Some(id),
        &folder,
        &fetched.checkout,
        &record,
    )
    .await
    .map_err(problem)?;
    if compared.digest != asked.digest {
        return Err(failed(CHANGED));
    }
    let full = |path: &str| {
        if folder.is_empty() {
            path.to_owned()
        } else {
            format!("{folder}/{path}")
        }
    };
    let ours = pairs(&compared.ours);
    let writing: Vec<(&str, [u8; 32])> = compared
        .write
        .iter()
        .map(|(path, content)| (path.as_str(), content.sha256))
        .collect();
    db::begin_deploy(&state.db, asked.link, id, &ours, &writing).await?;

    let dir = spool(state, id);
    let disk = |_| failed("The panel could not use its disk.");
    tokio::fs::create_dir_all(&dir).await.map_err(disk)?;
    for (path, content) in &compared.write {
        live(state, server_id, id).await?;
        let from = dir.join("file");
        let (content, to) = (*content, from.clone());
        // A file can be 100 MiB, which the runtime's own threads are not for.
        let (copied, back) =
            tokio::task::spawn_blocking(move || (fetched.checkout.copy(content, &to), fetched))
                .await
                .map_err(|_| failed("The panel could not use its disk."))?;
        fetched = back;
        copied.map_err(|refused| failed(refused.0))?;
        files::send_file(state, server_id, Some(id), &full(path), &from).await?;
        tokio::fs::remove_file(&from).await.map_err(disk)?;
    }
    let removed: Vec<String> = compared.removed.iter().map(|path| full(path)).collect();
    live(state, server_id, id).await?;
    files::remove(state, change, &removed, false).await?;

    let mut written = writing;
    written.extend(pairs(&compared.matching));
    let forget: Vec<&str> = compared.forget.iter().map(String::as_str).collect();
    db::finish_deploy(&state.db, asked.link, &asked.commit, &written, &forget).await?;
    follow(state, change, asked.after.as_ref()).await
}

fn pairs(files: &[(String, [u8; 32])]) -> Vec<(&str, [u8; 32])> {
    files
        .iter()
        .map(|(path, hash)| (path.as_str(), *hash))
        .collect()
}

/// Restarts the server or sends it the command, if it is running.
async fn follow(state: &AppState, change: &ChangeRow, after: Option<&After>) -> Result<(), Halt> {
    let (server_id, id) = (change.server_id, change.shown.id);
    let Some(after) = after else {
        return Ok(());
    };
    live(state, server_id, id).await?;
    if !row_of(state, server_id).await?.state.is_live() {
        return Ok(());
    }
    let after_the_files = |halt| match halt {
        Halt::Failed(why) => failed(format!("The files are in place, but {why}")),
        Halt::Over => Halt::Over,
    };
    match after {
        After::Restart {} => {
            // Not `Stopping`, which could still be cancelled: the files are changed.
            advance(state, server_id, id, ChangeStatus::Starting).await?;
            if let Err(halt) = stop(state, server_id, id, &mut false).await {
                // It was running and is meant to go on, whether or not it could be stopped.
                if matches!(halt, Halt::Failed(_)) {
                    kurogane_db::changes::want_on(&state.db, server_id).await?;
                }
                return Err(after_the_files(halt));
            }
            start_and_wait(state, server_id, id)
                .await
                .map_err(after_the_files)
        }
        After::Command { value } => {
            let system = Actor::system();
            let extension = Some(git::EXTENSION);
            run_command(state, server_id, &system, value.clone(), None, extension)
                .await
                .map_err(|error| after_the_files(problem(error)))
        }
    }
}
