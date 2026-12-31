//! Moving a server between nodes, as `docs/api/moves.md` describes it.

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{ErrorCode, FieldError, Permission, api::JobStarted};
use kurogane_db::{
    moves::{self as db, NewMove, Start},
    servers::ServerRow,
};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{Id, conflict, forbidden, load_for, node_offline};
use crate::{
    AppState, Problem,
    auth::{Caller, CurrentUser},
    extract::ApiJson,
    moves,
};

#[derive(Deserialize, ToSchema)]
pub(super) struct MoveServer {
    /// Another node.
    node_id: Uuid,
    /// The primary port on it.
    port: Option<u16>,
}

fn invalid(field: &str, message: &str) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.into(),
        message: message.into(),
    }])
}

/// The server, for an admin. The permission is what a key of theirs needs; an owner may hold it
/// too, to delete what they made, and that is no right to move it.
async fn load_for_admin(state: &AppState, caller: &Caller, id: Uuid) -> Result<ServerRow, Problem> {
    let (row, access) = load_for(state, caller, id, Permission::ServerDelete).await?;
    if access.is_admin() {
        Ok(row)
    } else {
        Err(forbidden())
    }
}

/// Move a server to another node.
#[utoipa::path(
    post,
    path = "/servers/{id}/move",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = MoveServer,
    responses(
        (status = 202, description = "The move has begun", body = JobStarted),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Only admins may move, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict` or `port_taken`", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The node or the port cannot be used", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "A node is not connected", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn move_server(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<MoveServer>,
) -> Result<(StatusCode, Json<JobStarted>), Problem> {
    let row = load_for_admin(&state, &caller, id).await?;
    if request.node_id == row.node_id {
        return Err(invalid("node_id", "The server is on this node already."));
    }
    if !state.hub.is_online(row.node_id) {
        return Err(node_offline());
    }
    let user_id = caller.id();
    // In its own task, so that a browser that gives up cannot leave a job that nothing works on.
    let begun = tokio::spawn(async move {
        if !state.hub.is_online(request.node_id) {
            // No node at all is a different answer.
            if kurogane_db::nodes::get(&state.db, request.node_id)
                .await?
                .is_none()
            {
                return Err(invalid("node_id", "There is no such node."));
            }
            return Err(Problem::new(
                ErrorCode::NodeOffline,
                "The new node is not connected.",
            ));
        }
        let new = NewMove {
            job_id: Uuid::now_v7(),
            server_id: id,
            to: request.node_id,
            port: request.port,
            user_id,
            actor: &actor,
        };
        let plan = match db::start(&state.db, &new).await? {
            Start::Started(plan) => plan,
            Start::NoServer => return Err(Problem::not_found()),
            Start::Busy => {
                return Err(conflict(
                    "The server has to be off, with no other work under way.",
                ));
            }
            Start::Leftovers => {
                state.moves.wake();
                return Err(conflict(
                    "The new node has not removed its old copy of this server yet. Try again once it has.",
                ));
            }
            Start::InPrivateNetwork => {
                return Err(conflict(
                    "The server is in a private network, which is on one node. Take it out of \
                     the network first.",
                ));
            }
            Start::SameNode => {
                return Err(invalid("node_id", "The server is on this node already."));
            }
            Start::NodeFull(full) => {
                return Err(Problem::new(ErrorCode::NodeFull, full.to_string()));
            }
            Start::NoSuchNode => return Err(invalid("node_id", "There is no such node.")),
            Start::MissingMount => {
                return Err(invalid(
                    "node_id",
                    "The node does not have all of the server's mounts.",
                ));
            }
            Start::TooFewPorts => {
                return Err(invalid(
                    "node_id",
                    "The node does not have enough free ports.",
                ));
            }
            Start::NoSuchPort => return Err(invalid("port", "The node has no such port.")),
            Start::PortTaken => {
                return Err(Problem::new(ErrorCode::PortTaken, "That port is taken."));
            }
        };
        let job = plan.job.clone();
        state.hub.publish(
            id,
            kurogane_core::api::SocketMessage::Job { job: job.clone() },
        );
        moves::run(&state, *plan);
        Ok(job)
    });
    let job = begun.await.map_err(|e| Problem::internal(&e))??;
    Ok((StatusCode::ACCEPTED, Json(JobStarted { job })))
}

/// Stop a move before it switches to the new node.
#[utoipa::path(
    post,
    path = "/servers/{id}/move/cancel",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 202, description = "The move was stopped"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Only admins may, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "No move is under way, or it is past the switch", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn cancel_move(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    load_for_admin(&state, &caller, id).await?;
    let cancelled = tokio::spawn(async move { moves::cancel(&state, id).await });
    if cancelled.await.map_err(|e| Problem::internal(&e))?? {
        Ok(StatusCode::ACCEPTED)
    } else {
        Err(conflict("No move can be stopped now."))
    }
}
