//! One action on many servers, from `docs/api/more-tools.md`. Each is checked, done and
//! recorded as if it had been asked for alone.

use std::collections::HashSet;

use axum::{Json, extract::State};
use futures_util::{StreamExt, stream};
use kurogane_core::{
    Permission,
    api::{BulkAction, BulkRequest, PowerAction},
};
use kurogane_db::audit::Actor;
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{actions::power, create::field, load_for, socket::check_command, socket::run_command};
use crate::{
    AppState, Problem,
    auth::{Caller, CurrentUser},
    extract::ApiJson,
};

const MOST: usize = 100;
const AT_ONCE: usize = 8;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(bulk))
}

/// What became of one server of a bulk action.
#[derive(Debug, Serialize, ToSchema)]
struct BulkResult {
    server_id: Uuid,
    ok: bool,
    /// What the single action would have answered. Null when `ok`.
    #[schema(required)]
    problem: Option<Problem>,
}

#[derive(Clone)]
enum Wanted {
    Power(PowerAction),
    Command(String),
}

async fn one(
    state: &AppState,
    caller: &Caller,
    actor: Actor,
    id: Uuid,
    wanted: Wanted,
) -> Result<(), Problem> {
    match wanted {
        Wanted::Power(action) => {
            power(state, caller, actor, id, action).await?;
        }
        Wanted::Command(text) => {
            load_for(state, caller, id, Permission::ConsoleWrite).await?;
            run_command(state, id, &actor, text, None, None).await?;
        }
    }
    Ok(())
}

fn wanted(request: &BulkRequest) -> Result<Wanted, Problem> {
    let invalid = |name, message: &str| Problem::validation(vec![field(name, message)]);
    let ids = &request.server_ids;
    if ids.is_empty() || ids.len() > MOST {
        return Err(invalid("server_ids", "Name between 1 and 100 servers."));
    }
    if ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        return Err(invalid("server_ids", "Name each server once."));
    }
    let action = match request.action {
        BulkAction::Start => PowerAction::Start,
        BulkAction::Stop => PowerAction::Stop,
        BulkAction::Restart => PowerAction::Restart,
        BulkAction::Kill => PowerAction::Kill,
        BulkAction::Command => {
            let text = request.command.clone().unwrap_or_default();
            return match check_command(&text) {
                Some(why) => Err(invalid("command", why)),
                None => Ok(Wanted::Command(text)),
            };
        }
    };
    if request.command.is_some() {
        return Err(invalid("command", "Only the command action takes one."));
    }
    Ok(Wanted::Power(action))
}

/// Start, stop, restart or kill several servers, or send them a command.
#[utoipa::path(
    post,
    path = "/servers/bulk",
    tag = "servers",
    request_body = BulkRequest,
    responses(
        (status = 200, description = "What became of each, in the order asked", body = Vec<BulkResult>),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "From another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn bulk(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    ApiJson(request): ApiJson<BulkRequest>,
) -> Result<Json<Vec<BulkResult>>, Problem> {
    let wanted = wanted(&request)?;
    // In its own task, so that a browser that gives up does not leave some of them undone.
    let done = tokio::spawn(async move {
        stream::iter(request.server_ids)
            .map(|server_id| {
                let (actor, wanted) = (actor.clone(), wanted.clone());
                let (state, caller) = (&state, &caller);
                async move {
                    let problem = one(state, caller, actor, server_id, wanted).await.err();
                    BulkResult {
                        server_id,
                        ok: problem.is_none(),
                        problem,
                    }
                }
            })
            .buffered(AT_ONCE)
            .collect::<Vec<_>>()
            .await
    });
    Ok(Json(done.await.map_err(|e| Problem::internal(&e))?))
}
