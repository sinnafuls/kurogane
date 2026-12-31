//! The `git.*` calls of `docs/api/git.md`: a person's, on the server of the call. The module
//! carries what was typed and what is shown; keys, fetching and deploying stay with the panel.
//!
//! Fetching a repository takes longer than a run may wait, so `git.preview` and `git.deploy`
//! answer `{"working": true}` until it is done, and are asked again with the same input.

use std::time::Instant;

use kurogane_core::{
    ErrorCode, Permission,
    account::ActivityArea,
    extensions::Grant,
    git::{After, Hook, Link, OnPush},
};
use kurogane_db::{
    audit::{Actor, Note},
    git::{self as db, Added, LinkRow, Saved},
    servers::ServerRow,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    Who,
    host::{Host, forbidden, refused},
};
use crate::{
    Problem,
    api::servers as server_api,
    auth::{Caller, secrets},
    git::{self, By, Key, url},
};

/// What a person typed for a link.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    #[serde(default)]
    id: Option<Uuid>,
    url: String,
    branch: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    subfolder: String,
    #[serde(default)]
    on_push: OnPush,
    #[serde(default)]
    after: Option<After>,
}

#[derive(Serialize)]
struct Shown {
    #[serde(flatten)]
    link: Link,
    #[serde(skip_serializing_if = "Option::is_none")]
    hook: Option<Hook>,
}

struct Acting {
    caller: Caller,
    actor: Actor,
    server: ServerRow,
}

/// The person of the call, who may do all of `needs` on its server.
async fn acting(host: &Host, needs: &[Permission]) -> Result<Acting, Problem> {
    host.need(Grant::Git)?;
    let id = host.server()?;
    let Who::Person { caller, actor } = &host.who else {
        return Err(forbidden("Only a person may use Git links."));
    };
    let mut server = None;
    for permission in needs {
        let (row, _) = server_api::load_for(&host.state, caller, id, *permission).await?;
        server = Some(row);
    }
    Ok(Acting {
        caller: caller.clone(),
        actor: actor.clone(),
        server: server.ok_or_else(|| forbidden("You may not do this."))?,
    })
}

/// The link, if it is one of the call's server.
async fn of_server(host: &Host, acting: &Acting, id: Uuid) -> Result<LinkRow, Problem> {
    db::find(&host.state.db, id)
        .await?
        .filter(|row| row.server_id == acting.server.id)
        .ok_or_else(|| refused(ErrorCode::NotFound, "There is no such link."))
}

fn note(acting: &Acting, action: &'static str, url: &str, folder: &str) -> Note {
    let host = url::parse(url, true).map(|remote| remote.host());
    let server = &acting.server;
    let area = Some(ActivityArea::Files);
    Note::server(&acting.actor, action, area, server.id, &server.name)
        .with("host", host.unwrap_or_default())
        .with("folder", folder.to_owned())
}

fn answer(value: &impl Serialize) -> Result<Value, Problem> {
    serde_json::to_value(value).map_err(|e| Problem::internal(&e))
}

fn invalid(why: &str) -> Problem {
    refused(ErrorCode::ValidationFailed, why)
}

/// A folder as it is kept: relative, without slashes at its ends.
fn folder_of(text: &str) -> Result<String, Problem> {
    let wrong = || invalid("A folder is a path without `..` or `.git` parts.");
    let path = kurogane_core::files::relative_path(&format!("/{text}")).map_err(|_| wrong())?;
    if path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|part| part.eq_ignore_ascii_case(".git"))
    {
        return Err(wrong());
    }
    Ok(path)
}

fn internal(error: anyhow::Error) -> Problem {
    Problem::internal(&*error)
}

/// A new webhook secret and where it is used, and what is stored of it.
fn new_hook(host: &Host, link: Uuid) -> Result<(Hook, Vec<u8>), Problem> {
    let secret = secrets::token().map_err(internal)?;
    let sealed = host
        .state
        .secret_key()
        .and_then(|key| key.seal(link, secret.as_bytes()))
        .map_err(internal)?;
    let url = format!("{}/api/v1/hooks/git/{link}", host.state.config.origin());
    Ok((Hook { url, secret }, sealed))
}

pub(super) async fn list(host: &mut Host) -> Result<Value, Problem> {
    let acting = acting(host, &[Permission::FilesRead]).await?;
    answer(&db::list(&host.state.db, acting.server.id).await?)
}

pub(super) async fn save(host: &mut Host, input: Input) -> Result<Value, Problem> {
    let mut needs = vec![Permission::FilesWrite];
    if input.on_push == OnPush::Deploy {
        needs.push(Permission::BackupsCreate);
    }
    match &input.after {
        Some(After::Restart {}) => needs.push(Permission::PowerRestart),
        Some(After::Command { value }) => {
            needs.push(Permission::ConsoleWrite);
            if let Some(wrong) = server_api::check_command(value) {
                return Err(invalid(wrong));
            }
        }
        None => {}
    }
    let acting = acting(host, &needs).await?;
    let text = input.url.trim();
    let remote = url::parse(text, host.state.git.any_port()).map_err(invalid)?;
    let branch = input.branch.trim();
    if !url::branch_is_fine(branch) {
        return Err(invalid("That cannot be a branch."));
    }
    let folder = folder_of(input.folder.trim())?;
    let subfolder = folder_of(input.subfolder.trim())?;

    let old = match input.id {
        Some(id) => Some(of_server(host, &acting, id).await?),
        None => None,
    };
    let id = old.as_ref().map_or_else(Uuid::now_v7, |old| old.shown.id);
    let (mut public_key, mut private_key) = (None, None);
    if matches!(remote, url::Remote::Ssh { .. }) {
        match &old {
            Some(old) if old.private_key.is_some() => {
                public_key.clone_from(&old.shown.public_key);
                private_key.clone_from(&old.private_key);
            }
            _ => {
                let (seed, public) = git::new_key().map_err(|e| Problem::internal(&e))?;
                let sealed = host
                    .state
                    .secret_key()
                    .and_then(|key| key.seal(id, &seed))
                    .map_err(internal)?;
                public_key = Some(public);
                private_key = Some(sealed);
            }
        }
    }
    let (hook, hook_secret) = match old.as_ref().and_then(|old| old.hook_secret.clone()) {
        Some(kept) => (None, kept),
        None => {
            let (made, sealed) = new_hook(host, id)?;
            (Some(made), sealed)
        }
    };
    let saved = Saved {
        url: text,
        branch,
        folder: &folder,
        subfolder: &subfolder,
        on_push: input.on_push,
        after: input.after.as_ref(),
        public_key: public_key.as_deref(),
        private_key: private_key.as_deref(),
        hook_secret: Some(&hook_secret),
    };
    let added = match &old {
        None => {
            let note = note(&acting, "git.link", text, &folder);
            db::insert(&host.state.db, id, acting.server.id, &saved, &note).await?
        }
        Some(old) => {
            let server_of = |url: &str| match url::parse(url, true) {
                Ok(url::Remote::Ssh { host, port, .. }) => Some((host, port)),
                _ => None,
            };
            let forget_host = server_of(&old.shown.url) != server_of(text);
            // What deploys wrote belongs to the folder and the repository they were for.
            let forget_files = old.shown.folder != folder || old.shown.url != text;
            let note = note(&acting, "git.update", text, &folder);
            db::update(
                &host.state.db,
                old,
                &saved,
                forget_host,
                forget_files,
                &note,
            )
            .await?
        }
    };
    match added {
        Added::Stored => {}
        Added::TooMany => {
            return Err(refused(
                ErrorCode::Conflict,
                "A server has at most 5 links.",
            ));
        }
        Added::Overlaps => {
            return Err(refused(
                ErrorCode::Conflict,
                "Another link's folder is in this one, or around it.",
            ));
        }
        Added::NoServer => return Err(Problem::not_found()),
    }
    host.state.git.forget(id);
    // The link is stored whatever the host says, so the answer does not wait on it for long.
    let state = host.state.clone();
    let began = Instant::now();
    let probe = tokio::spawn(async move { git::probe(&state, id).await });
    let _ = tokio::time::timeout(host.wait_left(), probe).await;
    host.waited += began.elapsed();
    let link = of_server(host, &acting, id).await?.shown;
    answer(&Shown { link, hook })
}

pub(super) async fn confirm_host(
    host: &mut Host,
    id: Uuid,
    host_key: &str,
) -> Result<Value, Problem> {
    let acting = acting(host, &[Permission::FilesWrite]).await?;
    let link = of_server(host, &acting, id).await?.shown;
    let note = note(&acting, "git.confirm_host", &link.url, &link.folder);
    if !db::confirm_host(&host.state.db, id, host_key, &note).await? {
        return Err(refused(
            ErrorCode::Conflict,
            "The host's key is another now. Look at it again.",
        ));
    }
    host.state.git.forget(id);
    answer(&of_server(host, &acting, id).await?.shown)
}

pub(super) async fn new_secret(host: &mut Host, id: Uuid) -> Result<Value, Problem> {
    let acting = acting(host, &[Permission::FilesWrite]).await?;
    let link = of_server(host, &acting, id).await?.shown;
    let (hook, sealed) = new_hook(host, id)?;
    let note = note(&acting, "git.secret", &link.url, &link.folder);
    db::set_hook_secret(&host.state.db, id, &sealed, &note).await?;
    answer(&hook)
}

pub(super) async fn remove(host: &mut Host, id: Uuid) -> Result<Value, Problem> {
    let acting = acting(host, &[Permission::FilesWrite]).await?;
    let link = of_server(host, &acting, id).await?.shown;
    let note = note(&acting, "git.unlink", &link.url, &link.folder);
    db::delete(&host.state.db, id, &note).await?;
    host.state.git.forget(id);
    Ok(Value::Null)
}

/// Waits for the job of this person, link and input, which `start` begins when there is none.
async fn job<F>(host: &mut Host, key: Key, start: impl FnOnce() -> F) -> Result<Value, Problem>
where
    F: Future<Output = Result<Value, Problem>> + Send + 'static,
{
    let user = key.user;
    let work = host.state.git.clone();
    let began = Instant::now();
    let done = work
        .job(key, host.wait_left(), || {
            work.previews
                .take(user, Instant::now())
                .map_err(Problem::rate_limited)?;
            Ok(start())
        })
        .await;
    host.waited += began.elapsed();
    Ok(done?.unwrap_or_else(|| json!({ "working": true })))
}

pub(super) async fn preview(host: &mut Host, id: Uuid) -> Result<Value, Problem> {
    let acting = acting(host, &[Permission::FilesRead]).await?;
    of_server(host, &acting, id).await?;
    let key = Key {
        user: acting.caller.id(),
        link: id,
        digest: None,
    };
    let state = host.state.clone();
    job(host, key, || git::preview(state, id)).await
}

pub(super) async fn deploy(host: &mut Host, id: Uuid, digest: String) -> Result<Value, Problem> {
    let needs = [Permission::FilesWrite, Permission::BackupsCreate];
    let acting = acting(host, &needs).await?;
    of_server(host, &acting, id).await?;
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("Give the digest of a preview."));
    }
    let key = Key {
        user: acting.caller.id(),
        link: id,
        digest: Some(digest.clone()),
    };
    let by = By {
        actor: acting.actor,
        user: Some(key.user),
    };
    let state = host.state.clone();
    job(host, key, || git::deploy(state, id, digest, by)).await
}
