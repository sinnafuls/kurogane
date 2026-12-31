//! `wipe.preview` and `wipe.run`. The module names a wipe of its manifest and no more: the
//! panel makes the list of files from the manifest's patterns and does the work.

use kurogane_core::{
    ErrorCode, Permission,
    account::ActivityArea,
    changes::ChangeKind,
    extensions::{Grant, ManifestWipe},
};
use kurogane_db::{
    audit::{Actor, Note},
    extensions as db,
    servers::ServerRow,
};
use serde_json::{Value, json};

use super::{
    Who,
    host::{Host, forbidden, on_node, refused},
    manifest_of,
};
use crate::{
    Problem,
    api::servers as server_api,
    changes::{self, New, Request, wipe},
};

/// The wipe of the calling extension's manifest.
async fn declared(host: &Host, id: &str) -> Result<ManifestWipe, Problem> {
    db::find(&host.state.db, &host.extension)
        .await?
        .as_ref()
        .and_then(manifest_of)
        .and_then(|manifest| manifest.wipes.into_iter().find(|wipe| wipe.id == id))
        .ok_or_else(|| refused(ErrorCode::NotFound, "The extension has no such wipe."))
}

/// The server of the call, if whoever acts may do all of `needs` there and the wipe is for it.
async fn server_for(
    host: &Host,
    wipe: &ManifestWipe,
    needs: &[Permission],
) -> Result<ServerRow, Problem> {
    let id = host.server()?;
    let row = match &host.who {
        Who::Person { caller, .. } => {
            let mut found = None;
            for permission in needs {
                let (row, _) = server_api::load_for(&host.state, caller, id, *permission).await?;
                found = Some(row);
            }
            found.ok_or_else(|| forbidden("You may not do this."))?
        }
        Who::Schedule { .. } => host.unattended(id).await?,
        Who::Nobody => return Err(forbidden("Nobody is acting in an event.")),
    };
    if !row.capabilities.contains(&wipe.capability) {
        return Err(refused(
            ErrorCode::Conflict,
            "This wipe is not for this kind of server.",
        ));
    }
    Ok(row)
}

pub(super) async fn preview(host: &mut Host, id: &str) -> Result<Value, Problem> {
    host.need(Grant::Wipe)?;
    let wanted = declared(host, id).await?;
    let server = server_for(host, &wanted, &[Permission::FilesRead]).await?;
    let state = host.state.clone();
    let files = on_node(&mut host.waited, async move {
        wipe::list(&state, server.id, None, &wanted.paths).await
    })
    .await?;
    Ok(json!({ "digest": wipe::digest(&files), "files": files }))
}

pub(super) async fn run(
    host: &mut Host,
    id: &str,
    digest: Option<String>,
) -> Result<Value, Problem> {
    use Permission::{BackupsCreate, FilesWrite, PowerStart, PowerStop};

    host.need(Grant::Wipe)?;
    let wanted = declared(host, id).await?;
    let needs = [FilesWrite, BackupsCreate, PowerStop, PowerStart];
    let server = server_for(host, &wanted, &needs).await?;
    let (actor, created_by, schedule) = match &host.who {
        Who::Person { caller, actor } => {
            if digest.is_none() {
                return Err(refused(
                    ErrorCode::ValidationFailed,
                    "Look at the files that would be removed first.",
                ));
            }
            (actor.clone(), Some(caller.id()), None)
        }
        Who::Schedule { name } => (Actor::system(), None, Some(name.clone())),
        Who::Nobody => return Err(forbidden("Nobody is acting in an event.")),
    };
    let state = host.state.clone();
    let extension = host.extension.clone();
    on_node(&mut host.waited, async move {
        let files = wipe::list(&state, server.id, None, &wanted.paths).await?;
        if digest.is_some_and(|seen| seen != wipe::digest(&files)) {
            return Err(refused(
                ErrorCode::Conflict,
                "The files have changed since you looked. Look at the new list.",
            ));
        }
        let area = Some(ActivityArea::Settings);
        let mut note = Note::server(&actor, "wipe.run", area, server.id, &server.name)
            .with("name", wanted.title.clone())
            .with("files", files.len())
            .with("extension", extension.clone());
        if let Some(schedule) = schedule {
            note = note.with("schedule", schedule);
        }
        let request = Request::Wipe(Box::new(wipe::Asked {
            extension,
            patterns: wanted.paths,
            confirmed: files.into_iter().map(|file| file.path).collect(),
        }));
        let new = New {
            server_id: server.id,
            kind: ChangeKind::Wipe,
            title: &wanted.title,
            notes: &[],
            request,
            created_by,
        };
        let change = changes::begin(&state, new, note).await?;
        Ok(json!(change.id))
    })
    .await
}
