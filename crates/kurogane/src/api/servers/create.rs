//! Creating a server.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use kurogane_core::{
    Access, ErrorCode, FieldError,
    api::{CreateServer, Limits, ServerCreated},
};
use kurogane_db::{
    DbError,
    servers::{self, Creation, Earlier, NewServer},
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{conflict, node_offline, template_of, view};
use crate::{AppState, Problem, auth::AdminUser, extract::ApiJson, supervisor};

const MAX_NAME_CHARS: usize = 64;
const MAX_KEY_CHARS: usize = 255;
const PROCESS_LIMIT: i32 = 1024;
const MIB: i64 = 1024 * 1024;
const GIB: i64 = 1024 * MIB;
const MEMORY_BYTES: (i64, i64) = (128 * MIB, 1024 * GIB);
const DISK_BYTES: (i64, i64) = (256 * MIB, 100 * 1024 * GIB);
/// Percent of one core.
const CPU_PERCENT: (i32, i32) = (10, 512 * 100);

fn field(field: &str, message: impl Into<String>) -> FieldError {
    FieldError {
        field: field.to_owned(),
        message: message.into(),
    }
}

fn check_limits(limits: Limits, errors: &mut Vec<FieldError>) {
    let (least, most) = MEMORY_BYTES;
    if !(least..=most).contains(&limits.memory_bytes) {
        errors.push(field("limits.memory_bytes", "Use from 128 MiB to 1 TiB."));
    }
    let (least, most) = CPU_PERCENT;
    if !(least..=most).contains(&limits.cpu_percent) {
        errors.push(field(
            "limits.cpu_percent",
            "Use from 10 to 51200 percent of one core.",
        ));
    }
    let (least, most) = DISK_BYTES;
    if !(least..=most).contains(&limits.disk_bytes) {
        errors.push(field("limits.disk_bytes", "Use from 256 MiB to 100 TiB."));
    }
}

/// Whether `name` shows as what it is: on one line, in order, with nothing invisible in it.
/// The zero width joiner is let through only between two emoji, which it makes into one. That
/// refuses the joiners of some scripts, and the tag characters of the flags of regions.
fn shows_as_written(name: &str) -> bool {
    // Roughly where emoji are. Enough to tell them from letters and digits.
    let emoji = |c: Option<char>| {
        c.is_some_and(|c| {
            matches!(c,
                '\u{2139}' | '\u{24c2}' | '\u{2194}'..='\u{21aa}' | '\u{2300}'..='\u{23ff}'
                | '\u{2600}'..='\u{27bf}' | '\u{2b00}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}')
        })
    };
    let mut before = None;
    let mut rest = name.chars().peekable();
    while let Some(c) = rest.next() {
        let hidden = match c {
            '\u{200d}' => !(emoji(before) && emoji(rest.peek().copied())),
            // These pick how an emoji or a sign is drawn. After a letter or a space they show
            // nothing. Some emoji count as letters, such as U+2139.
            // shortcut: after a digit or punctuation they are let through, though they may show
            // nothing there; upgrade when two names must never look alike.
            '\u{fe0e}' | '\u{fe0f}' => {
                before.is_none_or(|c| c.is_whitespace() || (c.is_alphabetic() && !emoji(Some(c))))
            }
            // Soft hyphen, fillers, separators, direction marks and overrides, and other
            // characters that take no space.
            '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0d}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e007f}'
            | '\u{e0100}'..='\u{e01ef}' => true,
            other => other.is_control(),
        };
        if hidden {
            return false;
        }
        // Asks only that an emoji be shown as one, so the joiner looks past it.
        if c != '\u{fe0f}' {
            before = Some(c);
        }
    }
    true
}

fn idempotency_key(headers: &HeaderMap) -> Result<Option<&str>, Problem> {
    let mut values = headers.get_all("idempotency-key").iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .filter(|key| (1..=MAX_KEY_CHARS).contains(&key.len()) && values.next().is_none())
        .map(Some)
        .ok_or_else(|| {
            Problem::validation(vec![field(
                "Idempotency-Key",
                "Send one key of 1 to 255 visible ASCII characters.",
            )])
        })
}

/// Create a server and install it.
#[utoipa::path(
    post,
    path = "/servers",
    tag = "servers",
    params(("Idempotency-Key" = Option<String>, Header, description = "The same key and body within a day create nothing new")),
    request_body = CreateServer,
    responses(
        (status = 202, description = "Stored; the install has been asked for", body = ServerCreated),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "The request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`port_taken`, `idempotency_mismatch`, or `conflict` for a repeat whose server was deleted", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The node is not connected", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn create_server(
    State(state): State<AppState>,
    AdminUser(user): AdminUser,
    headers: HeaderMap,
    ApiJson(request): ApiJson<CreateServer>,
) -> Result<(StatusCode, Json<ServerCreated>), Problem> {
    let key = idempotency_key(&headers)?;
    // Of the request as understood, so that spacing does not make it another one.
    let hash = Sha256::digest(serde_json::to_vec(&request).map_err(|e| Problem::internal(&e))?);
    // Before anything else, so that a repeat is answered even when a new create could not be.
    if let Some(key) = key
        && let Some(earlier) = servers::find_earlier(&state.db, user.id, key).await?
    {
        return repeat(&state, &earlier, &hash).await;
    }

    let mut errors = Vec::new();
    let name = request.name.trim();
    if name.is_empty() {
        errors.push(field("name", "Enter a name."));
    } else if name.chars().count() > MAX_NAME_CHARS {
        errors.push(field("name", "Use at most 64 characters."));
    } else if !shows_as_written(name) {
        errors.push(field(
            "name",
            "Use one line without control or invisible characters.",
        ));
    }
    check_limits(request.limits, &mut errors);
    if request.port.is_some_and(|port| port < 1024) {
        errors.push(field("port", "Use a port from 1024 to 65535."));
    }
    if !servers::node_exists(&state.db, request.node_id).await? {
        errors.push(field("node_id", "There is no such node."));
    }
    let mut image = String::new();
    let mut variables = Vec::new();
    match servers::find_template(&state.db, request.template_id).await? {
        None => errors.push(field("template_id", "There is no such template.")),
        Some(row) => {
            let template = template_of(&row.definition)?;
            image = request
                .image
                .clone()
                .unwrap_or_else(|| template.images.default_image().to_owned());
            if !template.images.contains(&image) {
                errors.push(field("image", "Choose one of the template's images."));
            }
            match template.variable_values(&request.variables) {
                Ok(values) => variables = values.into_iter().collect(),
                Err(refused) => errors.extend(
                    refused
                        .into_iter()
                        .map(|e| field(&format!("variables.{}", e.key), e.message)),
                ),
            }
        }
    }
    if !errors.is_empty() {
        return Err(Problem::validation(errors));
    }
    if !state.hub.is_online(request.node_id) {
        return Err(node_offline());
    }

    let id = Uuid::now_v7();
    let job_id = Uuid::now_v7();
    // In its own task, so that a caller who goes away cannot leave a server that is stored
    // but that nothing carries on with.
    let storing = tokio::spawn({
        let state = state.clone();
        let name = name.to_owned();
        let key = key.map(str::to_owned);
        async move {
            let new = NewServer {
                id,
                job_id,
                name: &name,
                owner_id: user.id,
                node_id: request.node_id,
                template_id: request.template_id,
                image: &image,
                limits: request.limits,
                process_limit: PROCESS_LIMIT,
                port: request.port,
                variables: &variables,
                key: key.as_deref().map(|key| (key, hash.as_slice())),
            };
            let creation = servers::create(&state.db, &new).await?;
            if matches!(creation, Creation::Created) {
                state.hub.add_server(id, new.node_id);
                supervisor::drive_unsent(&state, id, job_id);
            }
            Ok::<_, DbError>(creation)
        }
    });
    match storing.await.map_err(|e| Problem::internal(&e))?? {
        Creation::Created => {}
        Creation::Repeated(earlier) => return repeat(&state, &earlier, &hash).await,
        Creation::NoSuchNode => {
            return Err(Problem::validation(vec![field(
                "node_id",
                "There is no such node.",
            )]));
        }
        Creation::NoSuchPort => {
            return Err(Problem::validation(vec![field(
                "port",
                "The node has no allocation for this port.",
            )]));
        }
        Creation::PortTaken => {
            return Err(Problem::new(
                ErrorCode::PortTaken,
                if request.port.is_some() {
                    "Another server uses this port."
                } else {
                    "The node has no free port. Add allocations to it."
                },
            ));
        }
    }
    created(&state, id, job_id).await
}

async fn repeat(
    state: &AppState,
    earlier: &Earlier,
    hash: &[u8],
) -> Result<(StatusCode, Json<ServerCreated>), Problem> {
    if earlier.request_hash != hash {
        return Err(Problem::new(
            ErrorCode::IdempotencyMismatch,
            "This Idempotency-Key was used for another request.",
        ));
    }
    let answer = created(state, earlier.server_id, earlier.job_id).await?;
    // In case the panel stopped between storing the server and asking for its install.
    supervisor::drive_unsent(state, earlier.server_id, earlier.job_id);
    Ok(answer)
}

async fn created(
    state: &AppState,
    server_id: Uuid,
    job_id: Uuid,
) -> Result<(StatusCode, Json<ServerCreated>), Problem> {
    let row = servers::find(&state.db, server_id).await?;
    let job = servers::job(&state.db, job_id).await?;
    // Only a repeat can find nothing: the server has been deleted since. The key is kept, or
    // a late retry would create a second server.
    let (Some(row), Some(job)) = (row, job) else {
        return Err(conflict(
            "The server that this Idempotency-Key created has been deleted. \
             To create another, use a new key.",
        ));
    };
    let server = view(state, row, &Access::Admin)?;
    Ok((StatusCode::ACCEPTED, Json(ServerCreated { server, job })))
}
