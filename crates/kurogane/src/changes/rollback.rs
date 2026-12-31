//! Undoing a change: stop, restore its backup, put the settings back, start as it was. Every
//! step can be done again, so a rollback that failed can be asked for anew.

use kurogane_core::{account::ActivityArea, changes::ChangeStatus};
use kurogane_db::{
    DbError,
    audit::{Actor, Note},
    backups as backup_db,
    changes::{self as db, ChangeRow, Opening},
    installed as installed_db,
};
use uuid::Uuid;

use super::{
    Halt, Request, busy, change_owner, end, failed, job, live, problem, publish, row_of, stop,
};
use crate::{AppState, Problem, backups, supervisor};

/// Opens the change again and undoes it.
pub(crate) async fn begin(
    state: &AppState,
    server_id: Uuid,
    id: Uuid,
    note: Note,
) -> Result<kurogane_core::changes::Change, Problem> {
    let _turn = supervisor::wish_turn(server_id).await;
    if supervisor::start_under_way(server_id) {
        return Err(busy());
    }
    // A hold of the server's open change stays when this one cannot be opened.
    if db::open(&state.db, server_id).await?.is_some() {
        return Err(busy());
    }
    state.hub.hold(server_id, id);
    let opened = db::reopen(&state.db, server_id, id, &note).await;
    let row = match opened {
        Ok(Opening::Opened(row)) => row,
        other => {
            state.hub.release(server_id, id);
            return Err(match other? {
                Opening::NoServer => Problem::not_found(),
                _ => Problem::new(
                    kurogane_core::ErrorCode::Conflict,
                    "This change cannot be rolled back, or the server is being worked on.",
                ),
            });
        }
    };
    let change = row.shown.clone();
    publish(state, server_id, change.clone());
    tokio::spawn(run(state.clone(), *row));
    Ok(change)
}

async fn run(state: AppState, row: ChangeRow) {
    let (server_id, id) = (row.server_id, row.shown.id);
    let (status, error) = match undo(&state, &row).await {
        Ok(()) => (ChangeStatus::RolledBack, None),
        Err(Halt::Failed(why)) => (ChangeStatus::Failed, Some(supervisor::clean(&why))),
        Err(Halt::Over) => return,
    };
    if let Err(error) = end(&state, server_id, id, status, error.as_deref(), None).await {
        tracing::error!(%server_id, %error, "could not end a rollback");
    }
}

async fn undo(state: &AppState, change: &ChangeRow) -> Result<(), Halt> {
    let (server_id, id) = (change.server_id, change.shown.id);
    stop(state, server_id, id, &mut false).await?;
    live(state, server_id, id).await?;

    let server = row_of(state, server_id).await?;
    let backup = match db::backup(&state.db, id).await? {
        Some(backup) => backup_db::find(&state.db, server_id, backup).await?,
        None => None,
    }
    .ok_or_else(|| failed("The backup of this change is gone."))?;
    let area = Some(ActivityArea::Data);
    let by = Actor::system();
    let note = Note::server(&by, "backup.restore", area, server_id, &server.name)
        .with("name", backup.shown.name.clone());
    let user = change_owner(state, &server, change).await?;
    let restore = backups::restore(state, &server, &backup, user, note, Some(id))
        .await
        .map_err(problem)?;
    job(state, server_id, id, restore.id)
        .await
        .map_err(|halt| match halt {
            Halt::Failed(why) => failed(format!("The restore failed: {why}")),
            Halt::Over => Halt::Over,
        })?;

    // Only now, so that a failed restore leaves the settings that fit the files.
    kurogane_db::git::rolled_back(&state.db, id).await?;
    super::store(state, server_id, id, &change.before).await?;
    if let Ok(Request::Pack(asked)) = serde_json::from_value(change.request.clone()) {
        let mut connection = state.db.acquire().await.map_err(DbError::from)?;
        installed_db::set_pack(&mut connection, server_id, asked.previous.as_ref()).await?;
    }

    if change.was_on {
        super::start_and_wait(state, server_id, id).await?;
    }
    Ok(())
}
