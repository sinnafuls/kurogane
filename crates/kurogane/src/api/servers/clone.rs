//! `POST /servers/{id}/clone`, from `docs/api/more-tools.md`. The copy itself is `moves::clone`.

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{
    Access, ErrorCode,
    api::{CloneServer, ServerCreated, SocketMessage},
};
use kurogane_db::{
    clones::{self as db, NewClone, Start},
    servers,
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{
    Id, conflict,
    create::{MAX_NAME_CHARS, field},
    node_offline, shows_as_written, view,
};
use crate::{AppState, Problem, auth::AdminUser, extract::ApiJson, moves};

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(clone_server))
}

/// Copy a server into a new one.
#[utoipa::path(
    post,
    path = "/servers/{id}/clone",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The server to copy")),
    request_body = CloneServer,
    responses(
        (status = 202, description = "The new server is stored and being filled", body = ServerCreated),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin, or no such server", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The server is not off, or other work on it is under way", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "A node is not connected", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn clone_server(
    State(state): State<AppState>,
    AdminUser {
        user,
        caller,
        actor,
    }: AdminUser,
    Id(source_id): Id,
    ApiJson(request): ApiJson<CloneServer>,
) -> Result<(StatusCode, Json<ServerCreated>), Problem> {
    let source = servers::find(&state.db, source_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let invalid = |name, message: &str| Problem::validation(vec![field(name, message)]);
    let name = request.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || !shows_as_written(&name) {
        return Err(invalid(
            "name",
            "Use 1 to 64 characters on one line, without invisible ones.",
        ));
    }
    let to = request.node_id.unwrap_or(source.node_id);
    if !servers::node_exists(&state.db, to).await? {
        return Err(invalid("node_id", "There is no such node."));
    }
    if !state.hub.is_online(source.node_id) || !state.hub.is_online(to) {
        return Err(node_offline());
    }

    // In its own task, so that a caller who goes away cannot leave a copy that nothing carries
    // out.
    let begun = tokio::spawn({
        let state = state.clone();
        async move {
            // So that no settings are on their way to the source when it is sealed.
            let _current = state.specs.hold(source_id).await;
            let new = NewClone {
                job_id: Uuid::now_v7(),
                hold_id: Uuid::now_v7(),
                server_id: Uuid::now_v7(),
                source_id,
                name: &name,
                node_id: request.node_id,
                owner_id: request.owner_id,
                user_id: user.id,
                actor: &actor,
            };
            let plan = match db::start(&state.db, &new).await? {
                Start::Started(plan) => plan,
                Start::NoServer => return Err(Problem::not_found()),
                Start::Busy => {
                    return Err(conflict(
                        "The server has to be off, with nothing else being done to it.",
                    ));
                }
                Start::NodeFull(full) => {
                    return Err(Problem::new(ErrorCode::NodeFull, full.to_string()));
                }
                Start::BudgetFull(full) => {
                    return Err(Problem::new(ErrorCode::BudgetFull, full.to_string()));
                }
                Start::NoSuchNode => return Err(invalid("node_id", "There is no such node.")),
                Start::NoSuchOwner => return Err(invalid("owner_id", "There is no such person.")),
                Start::TooFewPorts => {
                    return Err(invalid(
                        "node_id",
                        "The node does not have enough free ports.",
                    ));
                }
            };
            let (id, job) = (plan.server_id, plan.job.clone());
            state.hub.add_server(id, plan.to);
            state.hub.publish(
                source_id,
                SocketMessage::Job {
                    job: plan.hold.clone(),
                },
            );
            moves::clone::run(&state, *plan);
            Ok((id, job))
        }
    });
    let (id, job) = begun.await.map_err(|e| Problem::internal(&e))??;
    let row = servers::find(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let server = view(&state, row, &caller.reach(Access::Admin));
    Ok((StatusCode::ACCEPTED, Json(ServerCreated { server, job })))
}
