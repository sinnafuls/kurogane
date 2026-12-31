//! Power, reinstall and delete.

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{
    Permission,
    account::ActivityArea,
    api::{ConfirmName, JobKind, JobStarted, PowerAction, PowerRequest, SocketMessage},
    lifecycle::{Event, State as Lifecycle},
};
use kurogane_db::{
    audit::{self, Actor, Note},
    servers::{self, Desired, ServerRow},
};
use kurogane_proto::v1::{self, CommandOutcome};
use uuid::Uuid;

use super::{Id, conflict, load_for, node_offline};
use crate::{
    AppState, Problem,
    auth::{Caller, CurrentUser},
    changes,
    extract::ApiJson,
    hub::CommandError,
    supervisor,
};

/// Whether the state machine lets `action` happen to a server in `state`. A sleeping one is
/// offline, and can also be stopped or killed, which ends the sleep.
fn allowed(state: Lifecycle, asleep: bool, action: PowerAction) -> bool {
    match action {
        PowerAction::Stop | PowerAction::Kill if asleep => true,
        PowerAction::Start => state.next(Event::Start).is_ok(),
        PowerAction::Restart => state.next(Event::Stop).is_ok(),
        // A crashed server may be waiting for its automatic restart, which these cancel.
        PowerAction::Stop => state == Lifecycle::Crashed || state.next(Event::Stop).is_ok(),
        PowerAction::Kill => state == Lifecycle::Crashed || state.is_live(),
    }
}

/// What a failed command means to the person who asked.
pub(super) fn refused(error: CommandError) -> Problem {
    match error {
        CommandError::NotConnected | CommandError::TooMany => node_offline(),
        CommandError::NoAnswer => Problem::new(
            kurogane_core::ErrorCode::NodeOffline,
            "The node did not answer in time. The action may still happen.",
        ),
        CommandError::Refused {
            outcome: CommandOutcome::Conflict,
            ..
        } => conflict("Something else is being done with this server."),
        CommandError::Refused { detail, .. } => {
            conflict(format!("The node refused: {}", supervisor::clean(&detail)))
        }
    }
}

/// Start, stop, restart or kill a server.
#[utoipa::path(
    post,
    path = "/servers/{id}/power",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = PowerRequest,
    responses(
        (status = 202, description = "The node accepted the action"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The state, or other work, does not allow this", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node is not connected, or did not answer", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn power_server(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<PowerRequest>,
) -> Result<StatusCode, Problem> {
    power(&state, &caller, actor, id, request.action).await
}

/// One power action as someone asks for it, alone or with others.
pub(super) async fn power(
    state: &AppState,
    caller: &Caller,
    actor: Actor,
    id: Uuid,
    action: PowerAction,
) -> Result<StatusCode, Problem> {
    // Before the permission is looked at, so that a suspension after that overtakes it.
    let ticket = supervisor::Ticket::take(id).await;
    load_for(state, caller, id, action.permission()).await?;
    // In its own task, so that a browser that gives up cannot leave a refused wish stored.
    tokio::spawn(send_power(
        state.clone(),
        id,
        action,
        ticket,
        actor,
        None,
        None,
    ))
    .await
    .map_err(|e| Problem::internal(&e))?
}

/// Checks the server as it is now, and sends the action with the wish it stands for.
/// `schedule` and `extension` name what asks, for the audit log.
pub(crate) async fn send_power(
    state: AppState,
    id: Uuid,
    action: PowerAction,
    ticket: supervisor::Ticket,
    actor: Actor,
    schedule: Option<String>,
    extension: Option<String>,
) -> Result<StatusCode, Problem> {
    // A kill is wanted most when the node is slow to answer, so it waits for nothing.
    let _turn = match action {
        PowerAction::Kill => None,
        _ => Some(supervisor::wish_turn(id).await),
    };
    let row = servers::find(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    if !state.hub.is_online(row.node_id) {
        return Err(node_offline());
    }
    // A kill fails the server's change, also when there is no process to kill.
    let interrupted =
        action == PowerAction::Kill && kurogane_db::changes::open(&state.db, id).await?.is_some();
    if interrupted {
        changes::interrupt(&state, id, "The server was killed.").await?;
        if !allowed(row.state, row.asleep, action) {
            let area = Some(ActivityArea::Power);
            let note = Note::server(&actor, "power.kill", area, row.id, &row.name);
            audit::add(&state.db, &note).await?;
            return Ok(StatusCode::ACCEPTED);
        }
    } else if kurogane_db::changes::open(&state.db, id).await?.is_some() {
        return Err(conflict("The server is being changed."));
    }
    // Kill goes through whatever else is going on, as long as there is something to kill.
    let kill = action == PowerAction::Kill && row.state.is_live();
    if !kill && row.desired == Desired::Deleted {
        return Err(conflict("This server is marked for deletion."));
    }
    if !kill && servers::open_job(&state.db, id).await?.is_some() {
        return Err(conflict("Other work on this server is under way."));
    }
    // Looked at again here, under the turn that a suspension's stop takes too.
    if schedule.is_some() && row.suspended {
        return Err(conflict("The server is suspended."));
    }
    if !allowed(row.state, row.asleep, action) {
        return Err(conflict("The server's state does not allow this."));
    }
    let (wire, wish) = match action {
        PowerAction::Start => (v1::PowerAction::Start, Desired::Running),
        PowerAction::Stop => (v1::PowerAction::Stop, Desired::Offline),
        PowerAction::Restart => (v1::PowerAction::Restart, Desired::Running),
        PowerAction::Kill => (v1::PowerAction::Kill, Desired::Offline),
    };
    // So that it cannot start with settings that have been changed since.
    if matches!(action, PowerAction::Start | PowerAction::Restart) {
        supervisor::send_spec(&state, id, false)
            .await
            .map_err(|e| Problem::internal(&e))?
            .map_err(|error| match error {
                CommandError::NoAnswer => Problem::new(
                    kurogane_core::ErrorCode::NodeOffline,
                    "The node did not answer in time, so nothing was started.",
                ),
                other => refused(other),
            })?;
    }
    // A crashed or sleeping server that is told to stop is wanted off whatever the node answers.
    let keep = (row.state == Lifecycle::Crashed || row.asleep) && wish == Desired::Offline;
    let name = match action {
        PowerAction::Start => "power.start",
        PowerAction::Stop => "power.stop",
        PowerAction::Restart => "power.restart",
        PowerAction::Kill => "power.kill",
    };
    let area = Some(ActivityArea::Power);
    let mut note = Note::server(&actor, name, area, row.id, &row.name);
    if let Some(schedule) = schedule {
        note = note.with("schedule", schedule);
    }
    if let Some(extension) = extension {
        note = note.with("extension", extension);
    }
    ticket
        .power(&state, wire, Some(wish), keep, Some(&note))
        .await?
        .ok_or_else(|| {
            conflict(
                "The server was killed or suspended after this was asked for, so it was not sent.",
            )
        })?
        .map_err(refused)?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) fn confirm(row: &ServerRow, confirmation: &ConfirmName) -> Result<(), Problem> {
    if confirmation.name == row.name {
        Ok(())
    } else {
        Err(Problem::validation(vec![kurogane_core::FieldError {
            field: "name".into(),
            message: "Type the server's name exactly.".into(),
        }]))
    }
}

/// Opens a job for a server whose node is connected and sends it on its way.
async fn open_job(
    state: &AppState,
    row: &ServerRow,
    kind: JobKind,
    by: servers::Opener,
    note: &Note,
) -> Result<(StatusCode, Json<JobStarted>), Problem> {
    if !state.hub.is_online(row.node_id) {
        return Err(node_offline());
    }
    let (job, interrupted) = servers::open(&state.db, Uuid::now_v7(), kind, row.id, by, note, None)
        .await?
        .ok_or_else(|| conflict("The server's state, or work under way, does not allow this."))?;
    if kind == JobKind::Delete {
        // `open` has ended the archive job, and no other can begin now.
        state.hub.jobs_over(row.id);
    }
    if let Some(job) = interrupted {
        supervisor::forget(job.id);
        state.hub.publish(row.id, SocketMessage::Job { job });
    }
    state
        .hub
        .publish(row.id, SocketMessage::Job { job: job.clone() });
    supervisor::drive(state, row.id);
    Ok((StatusCode::ACCEPTED, Json(JobStarted { job })))
}

/// Run a server's install again.
#[utoipa::path(
    post,
    path = "/servers/{id}/reinstall",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = ConfirmName,
    responses(
        (status = 202, description = "The reinstall has been asked for", body = JobStarted),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The state, or other work, does not allow this", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The name does not match", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node is not connected", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn reinstall_server(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<ConfirmName>,
) -> Result<(StatusCode, Json<JobStarted>), Problem> {
    let (row, _) = load_for(&state, &caller, id, Permission::ServerReinstall).await?;
    confirm(&row, &request)?;
    let area = Some(ActivityArea::Settings);
    let note = Note::server(&actor, "server.reinstall", area, row.id, &row.name);
    open_job(&state, &row, JobKind::Reinstall, caller.id().into(), &note).await
}

/// Delete a server and its files.
#[utoipa::path(
    delete,
    path = "/servers/{id}",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = ConfirmName,
    responses(
        (status = 202, description = "The deletion has been asked for", body = JobStarted),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Only admins may delete, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The server is already being deleted", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The name does not match", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node is not connected", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn delete_server(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<ConfirmName>,
) -> Result<(StatusCode, Json<JobStarted>), Problem> {
    delete(&state, &caller, &actor, id, &request, None).await
}

/// What `DELETE /servers/{id}` does, for the request and for extensions that ask for their user.
pub(crate) async fn delete(
    state: &AppState,
    caller: &Caller,
    actor: &Actor,
    id: Uuid,
    request: &ConfirmName,
    extension: Option<&str>,
) -> Result<(StatusCode, Json<JobStarted>), Problem> {
    let (row, access) = load_for(state, caller, id, Permission::ServerDelete).await?;
    confirm(&row, request)?;
    // Deleting the server that a copy fills is how the copy is stopped. In its own task, as
    // the copy's end and the deletion belong together.
    let (cancelling, by, user_id) = (state.clone(), actor.clone(), caller.id());
    let cancelled =
        tokio::spawn(
            async move { crate::moves::clone::cancel(&cancelling, id, &by, user_id).await },
        );
    if let Some(job) = cancelled.await.map_err(|e| Problem::internal(&e))?? {
        return Ok((StatusCode::ACCEPTED, Json(JobStarted { job })));
    }
    let mut note = Note::server(actor, "server.delete", None, row.id, &row.name);
    if let Some(extension) = extension {
        note = note.with("extension", extension);
    }
    // A delete ends the server's change, which would otherwise hold it.
    if state.hub.is_online(row.node_id) {
        changes::interrupt(state, row.id, "The server is being deleted.").await?;
    }
    let by = servers::Opener {
        user_id: caller.id(),
        only_made: !access.is_admin(),
    };
    open_job(state, &row, JobKind::Delete, by, &note).await
}
