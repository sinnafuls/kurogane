//! Private networks, as `docs/api/private-networks.md` describes them.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    private_network::{
        CreatePrivateNetwork, JoinPrivateNetwork, PrivateNetwork, RenamePrivateNetwork, valid_alias,
    },
};
use kurogane_db::private_networks::{self as store, NetworkError, New};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::servers::{load_for, respec, shows_as_written};
use crate::{
    AppState, Problem,
    auth::{Caller, CurrentUser},
    extract::ApiJson,
};

const MAX_NAME_CHARS: usize = 64;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(rename, delete))
        .routes(routes!(join, leave))
}

fn invalid(field: &str, message: &str) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.into(),
        message: message.into(),
    }])
}

fn forbidden() -> Problem {
    Problem::new(ErrorCode::Forbidden, "You may not do that.")
}

fn conflict(detail: &str) -> Problem {
    Problem::new(ErrorCode::Conflict, detail)
}

fn refused(error: NetworkError) -> Problem {
    match error {
        NetworkError::NoNetwork => Problem::not_found(),
        NetworkError::NoUser => invalid("owner_id", "There is no such user."),
        NetworkError::NoNode => invalid("node_id", "There is no such node."),
        NetworkError::OldNode => conflict(
            "The node's daemon does not know private networks. Update Akagane on the node, and \
             try again once it has connected.",
        ),
        NetworkError::NameTaken => Problem::new(
            ErrorCode::NameTaken,
            "The owner has another network with that name.",
        ),
        NetworkError::TooManyNetworks => conflict("An owner has at most 10 private networks."),
        NetworkError::NotHere => invalid(
            "server",
            "Only servers of the network's owner, on its node, can be in it.",
        ),
        NetworkError::InAnother => conflict("The server is in another private network."),
        NetworkError::Busy => conflict("The server is being moved or deleted."),
        NetworkError::Full => conflict("A private network has at most 20 servers."),
        NetworkError::AliasTaken => Problem::new(
            ErrorCode::NameTaken,
            "Another server in the network has that alias.",
        ),
        NetworkError::Db(error) => error.into(),
    }
}

/// Every request needs `network.write` of an API key.
fn allowed(caller: &Caller) -> Result<(), Problem> {
    if caller.key_holds(Permission::NetworkWrite) {
        Ok(())
    } else {
        Err(forbidden())
    }
}

/// Whether a key that is limited to some servers reaches every server in the network. One
/// without servers is only within reach of its owner's keys.
fn within(caller: &Caller, network: &PrivateNetwork) -> bool {
    if caller.server_limit().is_some() && network.servers.is_empty() {
        return network.owner.id == caller.id();
    }
    network
        .servers
        .iter()
        .all(|server| caller.covers(server.id))
}

async fn found(state: &AppState, id: Uuid) -> Result<Option<PrivateNetwork>, Problem> {
    let online = |node| state.hub.is_online(node);
    Ok(store::list(&state.db, None, Some(id), online).await?.pop())
}

/// The one place that decides who may see a network: its owner and admins, 404 for anyone else.
async fn load(state: &AppState, caller: &Caller, id: &str) -> Result<PrivateNetwork, Problem> {
    allowed(caller)?;
    let id = Uuid::parse_str(id).map_err(|_| Problem::not_found())?;
    found(state, id)
        .await?
        .filter(|network| caller.is_admin() || network.owner.id == caller.id())
        .filter(|network| within(caller, network))
        .ok_or_else(Problem::not_found)
}

fn checked_name(name: &str) -> Result<&str, Problem> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || !shows_as_written(name) {
        return Err(invalid(
            "name",
            "Use 1 to 64 characters on one line, without control or invisible ones.",
        ));
    }
    Ok(name)
}

/// List the private networks: the caller's own, and all for an admin.
#[utoipa::path(
    get,
    path = "/private-networks",
    tag = "servers",
    responses(
        (status = 200, description = "The networks, by name", body = Vec<PrivateNetwork>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key without `network.write`", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list(
    CurrentUser { caller, .. }: CurrentUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<PrivateNetwork>>, Problem> {
    allowed(&caller)?;
    let owner = (!caller.is_admin()).then(|| caller.id());
    let online = |node| state.hub.is_online(node);
    let mut networks = store::list(&state.db, owner, None, online).await?;
    networks.retain(|network| within(&caller, network));
    Ok(Json(networks))
}

/// Make a private network on a node.
#[utoipa::path(
    post,
    path = "/private-networks",
    tag = "servers",
    request_body = CreatePrivateNetwork,
    responses(
        (status = 201, description = "The network", body = PrivateNetwork),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`, or `conflict`: too many, or the node needs an update", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create(
    CurrentUser { caller, actor, .. }: CurrentUser,
    State(state): State<AppState>,
    ApiJson(request): ApiJson<CreatePrivateNetwork>,
) -> Result<(StatusCode, Json<PrivateNetwork>), Problem> {
    allowed(&caller)?;
    if caller.server_limit().is_some() || (request.owner_id.is_some() && !caller.is_admin()) {
        return Err(forbidden());
    }
    let new = New {
        id: Uuid::now_v7(),
        name: checked_name(&request.name)?,
        owner_id: request.owner_id.unwrap_or_else(|| caller.id()),
        node_id: request.node_id,
        only_own_nodes: !caller.is_admin(),
    };
    store::create(&state.db, &new, &actor)
        .await
        .map_err(refused)?;
    let network = found(&state, new.id)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok((StatusCode::CREATED, Json(network)))
}

/// Rename a private network.
#[utoipa::path(
    patch,
    path = "/private-networks/{id}",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The network")),
    request_body = RenamePrivateNetwork,
    responses(
        (status = 200, description = "The network", body = PrivateNetwork),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such network", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn rename(
    CurrentUser { caller, actor, .. }: CurrentUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<RenamePrivateNetwork>,
) -> Result<Json<PrivateNetwork>, Problem> {
    let network = load(&state, &caller, &id).await?;
    store::rename(&state.db, network.id, checked_name(&request.name)?, &actor)
        .await
        .map_err(refused)?;
    let network = found(&state, network.id).await?;
    Ok(Json(network.ok_or_else(Problem::not_found)?))
}

/// Remove a private network. Its servers leave it.
#[utoipa::path(
    delete,
    path = "/private-networks/{id}",
    tag = "servers",
    params(("id" = Uuid, Path, description = "The network")),
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such network", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete(
    CurrentUser { caller, actor, .. }: CurrentUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, Problem> {
    let id = load(&state, &caller, &id).await?.id;
    // In its own task, so that a change that was stored always reaches the servers' node.
    let deleted = tokio::spawn(async move {
        let servers = store::delete(&state.db, id, caller.server_limit(), &actor).await?;
        for server in servers.iter().flatten() {
            respec(&state, *server, async {}).await;
        }
        Ok(servers.is_some())
    });
    let deleted = deleted.await.map_err(|e| Problem::internal(&e))?;
    if deleted.map_err(refused)? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::not_found())
    }
}

/// Put a server into a private network, or change its alias there.
#[utoipa::path(
    put,
    path = "/private-networks/{id}/servers/{server}",
    tag = "servers",
    params(
        ("id" = Uuid, Path, description = "The network"),
        ("server" = Uuid, Path, description = "The server"),
    ),
    request_body = JoinPrivateNetwork,
    responses(
        (status = 200, description = "The network. The server's node joins it at once", body = PrivateNetwork),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "No `network.write` on the server, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such network", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`name_taken`, or `conflict`", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The alias is invalid, or the server cannot be in this network", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn join(
    CurrentUser { caller, actor, .. }: CurrentUser,
    State(state): State<AppState>,
    Path((id, server)): Path<(String, String)>,
    ApiJson(request): ApiJson<JoinPrivateNetwork>,
) -> Result<Json<PrivateNetwork>, Problem> {
    let id = load(&state, &caller, &id).await?.id;
    let server = Uuid::parse_str(&server).map_err(|_| Problem::not_found())?;
    // A server that the caller cannot see is answered like one that cannot be in the network.
    if let Err(problem) = load_for(&state, &caller, server, Permission::NetworkWrite).await {
        return Err(if problem.code == ErrorCode::NotFound {
            refused(NetworkError::NotHere)
        } else {
            problem
        });
    }
    if !valid_alias(&request.alias) {
        return Err(invalid(
            "alias",
            "Use 1 to 32 of a-z, 0-9 and “-”, beginning and ending with a letter or digit, \
             and not “localhost”.",
        ));
    }
    let joined = tokio::spawn(async move {
        let joining = store::join(&state.db, id, server, &request.alias, &actor);
        respec(&state, server, joining).await.map_err(refused)?;
        found(&state, id).await?.ok_or_else(Problem::not_found)
    });
    let network = joined.await.map_err(|e| Problem::internal(&e))?;
    Ok(Json(network?))
}

/// Take a server out of a private network.
#[utoipa::path(
    delete,
    path = "/private-networks/{id}/servers/{server}",
    tag = "servers",
    params(
        ("id" = Uuid, Path, description = "The network"),
        ("server" = Uuid, Path, description = "The server"),
    ),
    responses(
        (status = 204, description = "It has left; its node acts on that at once"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "No `network.write` on the server, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such network, or the server is not in it", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn leave(
    CurrentUser { caller, actor, .. }: CurrentUser,
    State(state): State<AppState>,
    Path((id, server)): Path<(String, String)>,
) -> Result<StatusCode, Problem> {
    let network = load(&state, &caller, &id).await?;
    let server = Uuid::parse_str(&server).map_err(|_| Problem::not_found())?;
    if !network.servers.iter().any(|member| member.id == server) {
        return Err(Problem::not_found());
    }
    load_for(&state, &caller, server, Permission::NetworkWrite).await?;
    let left = tokio::spawn(async move {
        let leaving = store::leave(&state.db, network.id, server, &actor);
        respec(&state, server, leaving).await
    });
    let left = left.await.map_err(|e| Problem::internal(&e))?;
    if left.map_err(refused)? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::not_found())
    }
}
