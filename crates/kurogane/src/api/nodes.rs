//! Nodes, their enrolment and their ports. Behaviour is specified in `docs/api/servers.md`.

use std::{net::IpAddr, ops::RangeInclusive};

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use kurogane_core::{
    ErrorCode, FieldError,
    api::{
        Allocation, CreateAllocations, CreateNode, Enrollment, Node, NodeCreated, NodeState,
        NodeSystem, NodeUpdate, Page, Protocol, UpdateNode,
    },
};
use kurogane_db::nodes::{self, Change, CreateNodeError, DeleteNodeError, TokenIssue, Updated};
use time::OffsetDateTime;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::page::{PageParams, PageRequest};
use crate::{
    AppState, Config, Problem,
    auth::{AdminSession, AdminUser},
    extract::ApiJson,
    gateway,
};

const MAX_NAME_CHARS: usize = 64;
const MAX_ADDRESS_CHARS: usize = 253;
const MAX_PORTS: u16 = 1000;
const LOWEST_PORT: u16 = 1024;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(get_one, update, delete))
        .routes(routes!(enrollment))
        .routes(routes!(revoke))
        .routes(routes!(list_allocations, create_allocations))
}

/// List the nodes, newest first.
#[utoipa::path(
    get,
    path = "/admin/nodes",
    tag = "nodes",
    params(PageParams),
    responses(
        (status = 200, description = "One page of nodes", body = Page<Node>),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad limit or cursor", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn list(
    _: AdminUser,
    State(state): State<AppState>,
    page: PageRequest,
) -> Result<Json<Page<Node>>, Problem> {
    let rows = nodes::list(&state.db, page.before, page.rows()).await?;
    let found = rows.into_iter().map(|row| node(&state, row)).collect();
    Ok(Json(page.page(found, |node: &Node| node.id)))
}

/// Add a node. The answer holds the token that enrols it, which is not shown again.
#[utoipa::path(
    post,
    path = "/admin/nodes",
    tag = "nodes",
    request_body = CreateNode,
    responses(
        (status = 201, description = "Created", body = NodeCreated),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The name is taken", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn create(
    AdminUser { actor, .. }: AdminUser,
    State(state): State<AppState>,
    ApiJson(request): ApiJson<CreateNode>,
) -> Result<(StatusCode, Json<NodeCreated>), Problem> {
    let errors = node_errors(Some(&request.name), Some(&request.public_address));
    if !errors.is_empty() {
        return Err(Problem::validation(errors));
    }
    let (token, hash) = new_token(&state).await?;
    let id = Uuid::now_v7();
    let expires_at = nodes::create(
        &state.db,
        id,
        &request.name,
        &request.public_address,
        &hash,
        &actor,
    )
    .await
    .map_err(|error| match error {
        CreateNodeError::NameTaken => name_taken(),
        CreateNodeError::Db(error) => error.into(),
    })?;
    let row = nodes::get(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let created = NodeCreated {
        node: node(&state, row),
        enrollment: enrollment_of(&state.config, token, expires_at),
    };
    Ok((StatusCode::CREATED, Json(created)))
}

/// Get one node.
#[utoipa::path(
    get,
    path = "/admin/nodes/{id}",
    tag = "nodes",
    params(("id" = Uuid, Path, description = "The node")),
    responses(
        (status = 200, description = "The node", body = Node),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such node, or not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn get_one(
    _: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Node>, Problem> {
    let row = nodes::get(&state.db, node_id(&id)?)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok(Json(node(&state, row)))
}

/// Change a node.
#[utoipa::path(
    patch,
    path = "/admin/nodes/{id}",
    tag = "nodes",
    params(("id" = Uuid, Path, description = "The node")),
    request_body = UpdateNode,
    responses(
        (status = 200, description = "The node", body = Node),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin, or with an API key", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such node, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The name is taken", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn update(
    AdminSession(admin): AdminSession,
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<UpdateNode>,
) -> Result<Json<Node>, Problem> {
    let id = node_id(&id)?;
    let mut errors = node_errors(request.name.as_deref(), request.public_address.as_deref());
    let public_ip = match &request.public_ip {
        Some(Some(text)) => match text.parse::<IpAddr>() {
            Ok(ip) => Some(Some(ip.to_canonical())),
            Err(_) => {
                errors.push(field("public_ip", "Enter an IPv4 or IPv6 address."));
                None
            }
        },
        cleared => cleared.as_ref().map(|_| None),
    };
    for (name, limit) in [
        ("memory_limit_bytes", request.memory_limit_bytes),
        ("disk_limit_bytes", request.disk_limit_bytes),
    ] {
        if limit.flatten().is_some_and(|limit| limit <= 0) {
            errors.push(field(name, "Use more than 0, or nothing for no limit."));
        }
    }
    if !errors.is_empty() {
        return Err(Problem::validation(errors));
    }
    let change = Change {
        name: request.name,
        public_address: request.public_address,
        public_ip,
        memory_limit_bytes: request.memory_limit_bytes,
        disk_limit_bytes: request.disk_limit_bytes,
    };
    match nodes::update(&state.db, id, change, &admin.actor).await? {
        // The records of friendly addresses that lead to the node are now behind.
        Updated::Done { moved: true } => state.domains.wake(),
        Updated::Done { moved: false } => {}
        Updated::NoNode => return Err(Problem::not_found()),
        Updated::NameTaken => return Err(name_taken()),
    }
    let row = nodes::get(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok(Json(node(&state, row)))
}

/// Remove a node that has no servers.
#[utoipa::path(
    delete,
    path = "/admin/nodes/{id}",
    tag = "nodes",
    params(("id" = Uuid, Path, description = "The node")),
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such node, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The node still has servers", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn delete(
    AdminUser { actor, .. }: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, Problem> {
    let id = node_id(&id)?;
    // A task of its own, so that a caller who goes away cannot leave the node connected.
    let removed = tokio::spawn(async move {
        let removed = nodes::delete(&state.db, id, &actor).await;
        if matches!(removed, Ok(true)) {
            state.hub.disconnect(id).await;
        }
        removed
    });
    match removed.await.map_err(|error| Problem::internal(&error))? {
        Ok(true) => Ok(StatusCode::NO_CONTENT),
        Ok(false) => Err(Problem::not_found()),
        Err(DeleteNodeError::InUse) => Err(Problem::new(
            ErrorCode::NodeInUse,
            "Delete the node's servers first.",
        )),
        Err(DeleteNodeError::HasBackups) => Err(Problem::new(
            ErrorCode::NodeInUse,
            "Backups of deleted servers are still being removed. Try again in a while.",
        )),
        Err(DeleteNodeError::HasLeftovers) => Err(Problem::new(
            ErrorCode::NodeInUse,
            "Files of moved servers are still being removed. Try again once the node has done it.",
        )),
        Err(DeleteNodeError::Db(error)) => Err(error.into()),
    }
}

/// Make a new enrolment token, replacing any open one.
#[utoipa::path(
    post,
    path = "/admin/nodes/{id}/enrollment",
    tag = "nodes",
    params(("id" = Uuid, Path, description = "The node")),
    responses(
        (status = 201, description = "A new token, not shown again", body = Enrollment),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such node, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The node is enrolled; revoke it first", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn enrollment(
    AdminUser { actor, .. }: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<Enrollment>), Problem> {
    let id = node_id(&id)?;
    let (token, hash) = new_token(&state).await?;
    match nodes::issue_token(&state.db, id, &hash, &actor).await? {
        TokenIssue::Issued { expires_at } => Ok((
            StatusCode::CREATED,
            Json(enrollment_of(&state.config, token, expires_at)),
        )),
        TokenIssue::AlreadyEnrolled => Err(Problem::new(
            ErrorCode::AlreadyEnrolled,
            "The node is enrolled. Revoke it to enrol it again.",
        )),
        TokenIssue::NoNode => Err(Problem::not_found()),
    }
}

/// Take away a node's certificate and close its connection.
#[utoipa::path(
    post,
    path = "/admin/nodes/{id}/revoke",
    tag = "nodes",
    params(("id" = Uuid, Path, description = "The node")),
    responses(
        (status = 204, description = "Revoked"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such node, or not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn revoke(
    AdminUser { actor, .. }: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, Problem> {
    let id = node_id(&id)?;
    // A task of its own, so that a caller who goes away cannot leave the node connected.
    let revoked = tokio::spawn(async move {
        // The database first: whoever connects from now on is refused.
        let revoked = nodes::revoke(&state.db, id, &actor).await;
        if matches!(revoked, Ok(true)) {
            state.hub.disconnect(id).await;
        }
        revoked
    });
    if revoked.await.map_err(|error| Problem::internal(&error))?? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::not_found())
    }
}

/// List a node's ports, newest first.
#[utoipa::path(
    get,
    path = "/admin/nodes/{id}/allocations",
    tag = "nodes",
    params(("id" = Uuid, Path, description = "The node"), PageParams),
    responses(
        (status = 200, description = "One page of ports", body = Page<Allocation>),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such node, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad limit or cursor", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn list_allocations(
    _: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    page: PageRequest,
) -> Result<Json<Page<Allocation>>, Problem> {
    let id = node_id(&id)?;
    if nodes::get(&state.db, id).await?.is_none() {
        return Err(Problem::not_found());
    }
    let rows = nodes::allocations(&state.db, id, page.before, page.rows()).await?;
    let found = rows
        .into_iter()
        .map(|row| {
            Ok(Allocation {
                id: row.id,
                ip: row.ip,
                port: u16::try_from(row.port).map_err(|error| Problem::internal(&error))?,
                protocol: if row.udp {
                    Protocol::Udp
                } else {
                    Protocol::Tcp
                },
                server_id: row.server_id,
            })
        })
        .collect::<Result<_, Problem>>()?;
    Ok(Json(page.page(found, |port: &Allocation| port.id)))
}

/// Give a node ports, each for TCP and UDP. Ones it already has are left as they are.
#[utoipa::path(
    post,
    path = "/admin/nodes/{id}/allocations",
    tag = "nodes",
    params(("id" = Uuid, Path, description = "The node")),
    request_body = CreateAllocations,
    responses(
        (status = 201, description = "The node has the ports"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such node, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad address or range", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn create_allocations(
    AdminUser { actor, .. }: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<CreateAllocations>,
) -> Result<StatusCode, Problem> {
    let id = node_id(&id)?;
    let ip = request.ip.parse::<IpAddr>().ok();
    let ports = port_range(&request.ports);
    let (Some(ip), Ok(ports)) = (ip, &ports) else {
        let mut errors = Vec::new();
        if ip.is_none() {
            errors.push(field("ip", "Enter an IP address, such as 0.0.0.0."));
        }
        if let Err(message) = ports {
            errors.push(field("ports", &message));
        }
        return Err(Problem::validation(errors));
    };
    let ip = ip.to_canonical().to_string();
    if nodes::add_allocations(&state.db, id, &ip, ports.clone(), &actor).await? {
        Ok(StatusCode::CREATED)
    } else {
        Err(Problem::not_found())
    }
}

fn name_taken() -> Problem {
    Problem::new(ErrorCode::NameTaken, "Another node has that name.")
}

/// An ID that is not a UUID names nothing.
fn node_id(id: &str) -> Result<Uuid, Problem> {
    Uuid::parse_str(id).map_err(|_| Problem::not_found())
}

fn node(state: &AppState, row: nodes::Node) -> Node {
    let status = match (row.enrolled, state.hub.is_online(row.id)) {
        (false, _) => NodeState::Pending,
        (true, true) => NodeState::Online,
        (true, false) => NodeState::Offline,
    };
    let update = match (state.hub.node_build(row.id), &row.arch) {
        (Some(runs), Some(arch)) if status == NodeState::Online => {
            match state.hub.panel_build(arch) {
                None => NodeUpdate::Unavailable,
                Some(has) if has == runs => NodeUpdate::Current,
                Some(_) => NodeUpdate::Available,
            }
        }
        _ => NodeUpdate::Unknown,
    };
    let system = (|| {
        Some(NodeSystem {
            version: row.version?,
            os: row.os?,
            arch: row.arch?,
            cpu_cores: row.cpu_cores?,
            memory_bytes: row.memory_bytes?,
            disk_bytes: row.disk_bytes?,
        })
    })();
    Node {
        id: row.id,
        name: row.name,
        public_address: row.public_address,
        public_ip: row.public_ip,
        memory_limit_bytes: row.memory_limit_bytes,
        disk_limit_bytes: row.disk_limit_bytes,
        state: status,
        update,
        system,
        usage: (status == NodeState::Online)
            .then(|| state.hub.usage(row.id))
            .flatten(),
        server_count: row.server_count,
        mounts: row.mounts,
        memory_allocated_bytes: row.memory_allocated_bytes,
        disk_allocated_bytes: row.disk_allocated_bytes,
        last_seen_at: row.last_seen_at,
        created_at: row.created_at,
    }
}

async fn new_token(state: &AppState) -> Result<(String, [u8; 32]), Problem> {
    let authority = gateway::load_authority(&state.config.data_dir)
        .await
        .map_err(|error| Problem::internal(&format!("{error:#}")))?;
    gateway::token::issue(&authority.fingerprint()).map_err(|error| Problem::internal(&error))
}

fn enrollment_of(config: &Config, token: String, expires_at: OffsetDateTime) -> Enrollment {
    Enrollment {
        token,
        panel_address: panel_address(config),
        expires_at,
    }
}

/// What a node is told to connect to.
fn panel_address(config: &Config) -> String {
    match config.node_address.as_deref() {
        Some(address) if !address.is_empty() => address.to_owned(),
        // An IPv6 host comes with its brackets.
        _ => format!(
            "{}:{}",
            config.public_url.host_str().unwrap_or("localhost"),
            config.node_listen.port()
        ),
    }
}

fn field(name: &str, message: &str) -> FieldError {
    FieldError {
        field: name.to_owned(),
        message: message.to_owned(),
    }
}

/// What is wrong with the name and the address of a node, of those that are given.
fn node_errors(name: Option<&str>, public_address: Option<&str>) -> Vec<FieldError> {
    let mut errors = Vec::new();
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
    let fits = |name: &str| {
        name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && name.chars().all(allowed)
            && name.len() <= MAX_NAME_CHARS
    };
    if name.is_some_and(|name| !fits(name)) {
        errors.push(field(
            "name",
            "Use 1 to 64 letters, digits, dots, dashes or underscores, starting with a letter or \
             digit.",
        ));
    }
    if public_address.is_some_and(|address| !is_host(address)) {
        errors.push(field(
            "public_address",
            "Enter a host name or an IP address, without a port.",
        ));
    }
    errors
}

pub(super) fn is_host(value: &str) -> bool {
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    value.len() <= MAX_ADDRESS_CHARS
        && (value.parse::<IpAddr>().is_ok() || value.split('.').all(label))
}

/// `25565` or `25565-25570`.
fn port_range(text: &str) -> Result<RangeInclusive<u16>, String> {
    let (first, last) = text.split_once('-').unwrap_or((text, text));
    let port = |text: &str| {
        text.trim()
            .parse::<u16>()
            .ok()
            .filter(|port| *port >= LOWEST_PORT)
    };
    let (Some(first), Some(last)) = (port(first), port(last)) else {
        return Err(format!(
            "Enter a port or a range such as 25565-25570, from {LOWEST_PORT} to {}.",
            u16::MAX
        ));
    };
    if first > last {
        Err("The range ends before it starts.".to_owned())
    } else if last - first >= MAX_PORTS {
        Err(format!("Add at most {MAX_PORTS} ports at a time."))
    } else {
        Ok(first..=last)
    }
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        body::Body,
        extract::ConnectInfo,
        http::{HeaderMap, Method, Request, header},
    };
    use http_body_util::BodyExt;
    use kurogane_db::{PgPool, users};
    use serde_json::{Value, json};
    use tower::ServiceExt;
    use uuid::Uuid;

    use super::{is_host, panel_address, port_range};
    use crate::{AppState, Config, auth::session, router};

    const ORIGIN: &str = "https://panel.example.test";

    fn config(data_dir: &std::path::Path) -> Config {
        Config {
            listen: "127.0.0.1:8080".parse().expect("address"),
            public_url: ORIGIN.parse().expect("URL"),
            trusted_proxies: Vec::new(),
            data_dir: data_dir.to_owned(),
            node_listen: "127.0.0.1:8443".parse().expect("address"),
            node_address: None,
            source_url: None,
        }
    }

    async fn cookie(state: &AppState, name: &str, is_admin: bool) -> String {
        let id = Uuid::now_v7();
        let user = users::NewUser {
            id,
            username: name,
            email: &format!("{name}@example.test"),
            password_hash: "unused",
            is_admin,
        };
        users::create(&state.db, &user).await.expect("user");
        let started = session::start(&state.db, id, "127.0.0.1", &HeaderMap::new())
            .await
            .expect("session");
        let cookie = started.cookie.to_str().expect("ASCII");
        cookie.split(';').next().expect("a pair").to_owned()
    }

    async fn send(
        app: &Router,
        cookie: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, cookie)
            .extension(ConnectInfo(std::net::SocketAddr::from(([127, 0, 0, 1], 1))));
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        let response = app
            .clone()
            .oneshot(request.body(body).expect("request"))
            .await
            .expect("infallible");
        let status = response.status().as_u16();
        let body = response.into_body().collect().await.expect("body");
        let value = serde_json::from_slice(&body.to_bytes()).unwrap_or(Value::Null);
        (status, value)
    }

    #[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
    async fn an_admin_manages_nodes_and_their_ports(pool: PgPool) {
        let data = tempfile::tempdir().expect("directory");
        let state = AppState::new(pool, config(data.path()));
        let admin = cookie(&state, "ada", true).await;
        let app = router(state.clone());
        let call = async |method: Method, path: &str, body: Option<Value>| {
            send(&app, &admin, method, path, body).await
        };
        let new = json!({"name": "alpha", "public_address": "play.example.test"});

        let (status, created) = call(Method::POST, "/admin/nodes", Some(new.clone())).await;
        assert_eq!(status, 201, "{created}");
        assert_eq!(created["node"]["state"], "pending");
        assert_eq!(created["node"]["system"], Value::Null);
        assert_eq!(created["node"]["server_count"], 0);
        assert_eq!(
            created["enrollment"]["panel_address"],
            "panel.example.test:8443"
        );
        let token = created["enrollment"]["token"].as_str().expect("token");
        assert!(token.starts_with("kgn_"));
        let id = created["node"]["id"].as_str().expect("id").to_owned();
        let one = format!("/admin/nodes/{id}");

        let (status, taken) = call(Method::POST, "/admin/nodes", Some(new)).await;
        assert_eq!((status, &taken["code"]), (409, &json!("name_taken")));
        let bad = json!({"name": "-x", "public_address": "a b"});
        let (status, refused) = call(Method::POST, "/admin/nodes", Some(bad)).await;
        assert_eq!(status, 422);
        assert_eq!(refused["errors"][0]["field"], "name");
        assert_eq!(refused["errors"][1]["field"], "public_address");

        let (status, again) = call(Method::POST, &format!("{one}/enrollment"), None).await;
        assert_eq!(status, 201);
        assert_ne!(again["token"], json!(token));

        let ports = format!("{one}/allocations");
        for (field, ip, range) in [
            ("ip", "nonsense", "25565"),
            ("ports", "0.0.0.0", "80"),
            ("ports", "0.0.0.0", "2000-3000"),
        ] {
            let bad = json!({"ip": ip, "ports": range});
            let (status, refused) = call(Method::POST, &ports, Some(bad)).await;
            assert_eq!(status, 422, "{ip} {range}");
            assert_eq!(refused["errors"][0]["field"], field);
        }
        for _ in 0..2 {
            let body = json!({"ip": "0.0.0.0", "ports": "25565-25566"});
            assert_eq!(call(Method::POST, &ports, Some(body)).await.0, 201);
        }
        let (status, first) = call(Method::GET, &format!("{ports}?limit=3"), None).await;
        assert_eq!(status, 200);
        assert_eq!(first["items"].as_array().map(Vec::len), Some(3));
        let cursor = first["next_cursor"].as_str().expect("more");
        let (_, rest) = call(Method::GET, &format!("{ports}?cursor={cursor}"), None).await;
        assert_eq!(rest["items"].as_array().map(Vec::len), Some(1));
        assert_eq!(rest["next_cursor"], Value::Null);

        sqlx::query("UPDATE nodes SET certificate_fingerprint = sha256('x')")
            .execute(&state.db)
            .await
            .expect("enrolled");
        let (status, enrolled) = call(Method::POST, &format!("{one}/enrollment"), None).await;
        assert_eq!(
            (status, &enrolled["code"]),
            (409, &json!("already_enrolled"))
        );

        let (status, list) = call(Method::GET, "/admin/nodes", None).await;
        assert_eq!((status, &list["items"][0]["name"]), (200, &json!("alpha")));
        assert_eq!(call(Method::GET, &one, None).await.0, 200);
        assert_eq!(
            call(Method::POST, &format!("{one}/revoke"), None).await.0,
            204
        );

        // The node may not be removed while a server is on it.
        sqlx::query(
            "WITH t AS (INSERT INTO templates (id, slug, version, source, definition) \
                        VALUES (gen_random_uuid(), 'x', 1, 'native', '{}') RETURNING id) \
             INSERT INTO servers (id, name, owner_id, node_id, template_id, image, \
                                  memory_bytes, cpu_percent, disk_bytes, process_limit) \
             SELECT gen_random_uuid(), 's', (SELECT id FROM users LIMIT 1), $1::uuid, t.id, 'i', \
                    1024, 100, 1024, 10 FROM t",
        )
        .bind(&id)
        .execute(&state.db)
        .await
        .expect("server");
        let (status, in_use) = call(Method::DELETE, &one, None).await;
        assert_eq!((status, &in_use["code"]), (409, &json!("node_in_use")));
        let (_, node) = call(Method::GET, &one, None).await;
        assert_eq!(node["server_count"], 1);
        assert_eq!(node["memory_allocated_bytes"], 1024);
        sqlx::query("DELETE FROM servers")
            .execute(&state.db)
            .await
            .expect("removed");
        assert_eq!(call(Method::DELETE, &one, None).await.0, 204);
        assert_eq!(call(Method::GET, &one, None).await.0, 404);
        assert_eq!(call(Method::DELETE, &one, None).await.0, 404);
    }

    #[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
    async fn to_anyone_but_an_admin_there_are_no_nodes(pool: PgPool) {
        let data = tempfile::tempdir().expect("directory");
        let state = AppState::new(pool, config(data.path()));
        let user = cookie(&state, "bob", false).await;
        let app = router(state);
        let node = format!("/admin/nodes/{}", Uuid::now_v7());
        let calls = [
            (Method::GET, "/admin/nodes".to_owned()),
            (Method::POST, "/admin/nodes".to_owned()),
            (Method::GET, node.clone()),
            (Method::PATCH, node.clone()),
            (Method::DELETE, node.clone()),
            (Method::GET, "/admin/nodes/not-a-uuid".to_owned()),
            (Method::POST, format!("{node}/enrollment")),
            (Method::POST, format!("{node}/revoke")),
            (Method::GET, format!("{node}/allocations?limit=0")),
            (Method::POST, format!("{node}/allocations")),
        ];
        for (method, path) in calls {
            let (status, body) = send(&app, &user, method.clone(), &path, None).await;
            assert_eq!(status, 404, "{method} {path}: {body}");
            let (status, _) = send(&app, "", method.clone(), &path, None).await;
            assert_eq!(status, 401, "{method} {path}");
        }
    }

    #[test]
    fn addresses_and_ranges_are_checked() {
        for good in ["a", "play.example.com", "10.0.0.1", "::1", "my_node"] {
            assert!(is_host(good), "{good}");
        }
        let long = "a".repeat(64);
        for bad in ["", "a b", "host:25565", "-a", "a..b", "http://x", &long] {
            assert!(!is_host(bad), "{bad}");
        }
        assert_eq!(port_range("25565"), Ok(25565..=25565));
        assert_eq!(port_range("1024-2023"), Ok(1024..=2023));
        assert_eq!(port_range("65535"), Ok(65535..=65535));
        for bad in [
            "",
            "1023",
            "65536",
            "2000-1999",
            "1024-2024",
            "2000-",
            "a-b",
        ] {
            assert!(port_range(bad).is_err(), "{bad}");
        }
        let mut config = config(std::path::Path::new("unused"));
        config.public_url = "http://[::1]:8080".parse().expect("URL");
        assert_eq!(panel_address(&config), "[::1]:8443");
        config.node_address = Some("nodes.example.com:9000".into());
        assert_eq!(panel_address(&config), "nodes.example.com:9000");
    }
}
