//! Creating a server.

use axum::{
    Json,
    extract::{FromRequestParts, State},
    http::{HeaderMap, StatusCode, request::Parts},
};
use kurogane_core::{
    ErrorCode, FieldError,
    api::{CreateServer, Limits, ServerCreated},
    budgets::{Budget, KeyScope},
};
use kurogane_db::{
    DbError,
    audit::{Actor, Note},
    budgets,
    servers::{self, Creation, Earlier, NewServer},
    templates,
};
use kurogane_template::VariableError;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{
    conflict, load, node_offline,
    startup::{MAX_ERRORS, variable_field},
    view,
};
use crate::{
    AppState, Problem,
    api::templates::template_of,
    auth::{Caller, CurrentUser},
    extract::ApiJson,
    supervisor,
};

pub(super) const MAX_NAME_CHARS: usize = 64;
const MAX_KEY_CHARS: usize = 255;
pub(crate) const PROCESS_LIMIT: i32 = 1024;
const MIB: i64 = 1024 * 1024;
const GIB: i64 = 1024 * MIB;
const MEMORY_BYTES: (i64, i64) = (128 * MIB, 1024 * GIB);
const DISK_BYTES: (i64, i64) = (256 * MIB, 100 * 1024 * GIB);
/// Percent of one core.
const CPU_PERCENT: (i32, i32) = (10, 512 * 100);

pub(super) fn field(field: &str, message: impl Into<String>) -> FieldError {
    FieldError {
        field: field.to_owned(),
        message: message.into(),
    }
}

fn old_template() -> FieldError {
    field(
        "template_id",
        "This template has a newer version. Use the latest one.",
    )
}

pub(crate) fn check_limits(limits: Limits, errors: &mut Vec<FieldError>) {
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
pub(crate) fn shows_as_written(name: &str) -> bool {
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
            other => other.is_control() || supervisor::unseen(other),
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

pub(super) fn idempotency_key(headers: &HeaderMap) -> Result<Option<&str>, Problem> {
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

/// Create a server and install it. Someone who is no admin needs a budget, and is its owner.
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
        (status = 403, description = "A port without being an admin, an API key without `servers.create`, or another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Neither an admin nor a person with a budget", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`budget_full`, `node_full`, `port_taken`, `idempotency_mismatch`, or `conflict` for a repeat whose server was deleted", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is invalid", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "More than 5 a minute by one person who is no admin", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
        (status = 503, description = "The node is not connected", body = Problem, content_type = "application/problem+json"),
    )
)]
pub(super) async fn create_server(
    State(state): State<AppState>,
    Maker(CurrentUser { caller, actor, .. }): Maker,
    headers: HeaderMap,
    ApiJson(request): ApiJson<CreateServer>,
) -> Result<(StatusCode, Json<ServerCreated>), Problem> {
    let key = idempotency_key(&headers)?;
    create(&state, &caller, &actor, key, request, None).await
}

/// The budget that someone who is no admin makes a server through, once they may make one at all.
async fn may_create(state: &AppState, caller: &Caller) -> Result<Option<Budget>, Problem> {
    let budget = if caller.is_admin() {
        None
    } else {
        let budget = budgets::get(&state.db, caller.id())
            .await?
            .ok_or_else(Problem::not_found)?;
        if !caller.may(KeyScope::ServersCreate) {
            return Err(Problem::new(
                ErrorCode::Forbidden,
                "This API key may not make servers.",
            ));
        }
        Some(budget)
    };
    if caller.server_limit().is_some() {
        return Err(Problem::new(
            ErrorCode::Forbidden,
            "A key that is limited to some servers may not do this.",
        ));
    }
    Ok(budget)
}

/// Someone who may make a server. Asked before the body is read, so that anyone else learns
/// nothing from how it is answered.
pub(super) struct Maker(CurrentUser);

impl FromRequestParts<AppState> for Maker {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        let current = CurrentUser::from_request_parts(parts, state).await?;
        may_create(state, &current.caller).await?;
        Ok(Self(current))
    }
}

/// What `POST /servers` does, for the request and for extensions that ask for their user.
pub(crate) async fn create(
    state: &AppState,
    caller: &Caller,
    actor: &Actor,
    key: Option<&str>,
    request: CreateServer,
    extension: Option<&str>,
) -> Result<(StatusCode, Json<ServerCreated>), Problem> {
    let user_id = caller.id();
    let budget = may_create(state, caller).await?;
    if budget.is_some() && request.port.is_some() {
        return Err(Problem::new(
            ErrorCode::Forbidden,
            "Only admins choose the port.",
        ));
    }
    // Of the request as understood, so that spacing does not make it another one.
    let hash = Sha256::digest(serde_json::to_vec(&request).map_err(|e| Problem::internal(&e))?);
    // Before anything else, so that a repeat is answered even when a new create could not be.
    if let Some(key) = key
        && let Some(earlier) = servers::find_earlier(&state.db, user_id, key).await?
    {
        return repeat(state, caller, &earlier, &hash).await;
    }
    if budget.is_some() {
        state
            .creates
            .take(user_id, std::time::Instant::now())
            .map_err(Problem::rate_limited)?;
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
    // What they may not choose looks as if it did not exist.
    let node_allowed = budget
        .as_ref()
        .is_none_or(|budget| budget.node_ids.contains(&request.node_id));
    if !node_allowed || !servers::node_exists(&state.db, request.node_id).await? {
        errors.push(field("node_id", "There is no such node."));
    }
    let mut image = String::new();
    let mut variables = Vec::new();
    let found = servers::find_template(&state.db, request.template_id)
        .await?
        .filter(|row| {
            budget
                .as_ref()
                .and_then(|budget| budget.group_ids.as_ref())
                .is_none_or(|only| row.group_id.is_some_and(|id| only.contains(&id)))
        });
    let found = match (found, &budget) {
        (Some(row), Some(budget)) if !budget.root_installs => {
            (!template_of(&row.definition)?.install.root).then_some(row)
        }
        (found, _) => found,
    };
    match found {
        None => errors.push(field("template_id", "There is no such template.")),
        Some(row) => {
            if templates::latest(&state.db, &row.slug).await? != Some(row.id) {
                errors.push(old_template());
            }
            let asked = request.image.clone();
            let given = request.variables.clone();
            let by_owner = budget.is_some();
            // Checking a value may compile a pattern.
            let (chosen, checked, fits) = tokio::task::spawn_blocking(move || {
                let template = template_of(&row.definition)?;
                let image = asked.unwrap_or_else(|| template.images.default_image().to_owned());
                let listed = template.images.contains(&image);
                // Not looked through one by one when there are very many.
                let values = if given.len() > template.variables.len() {
                    Err(vec![VariableError {
                        key: String::new(),
                        message: "There are more values than this template has variables.".into(),
                    }])
                } else {
                    template.variable_values(&given)
                };
                let fits = values.as_ref().map_or(true, |v| template.config_fits(v));
                // Someone who is no admin sets what people may change, and of the rest
                // learns nothing.
                let theirs = |key: &str| {
                    template
                        .variables
                        .iter()
                        .any(|v| v.key == key && v.editable && !v.hidden)
                };
                let values = if by_owner && !given.keys().all(|key| theirs(key)) {
                    Err(given
                        .keys()
                        .filter(|key| !theirs(key))
                        .map(|key| VariableError {
                            key: key.clone(),
                            message: "This template has no such variable.".into(),
                        })
                        .collect())
                } else {
                    values.map_err(|mut refused| {
                        if by_owner {
                            for error in &mut refused {
                                if !error.key.is_empty() && !theirs(&error.key) {
                                    error.key.clear();
                                    error.message =
                                        "This template cannot be used. Ask an admin.".into();
                                }
                            }
                        }
                        refused
                    })
                };
                Ok::<_, Problem>(((image, listed), values, fits))
            })
            .await
            .map_err(|e| Problem::internal(&e))??;
            image = chosen.0;
            if !chosen.1 {
                errors.push(field("image", "Choose one of the template's images."));
            }
            if !fits {
                errors.push(field(
                    "variables",
                    "With these values the config files get too large.",
                ));
            }
            match checked {
                Ok(values) => variables = values.into_iter().collect(),
                Err(refused) => errors.extend(
                    refused
                        .into_iter()
                        .map(|e| variable_field(&e.key, e.message)),
                ),
            }
        }
    }
    errors.truncate(MAX_ERRORS);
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
    let by_owner = budget.is_some();
    let storing = tokio::spawn({
        let state = state.clone();
        let actor = actor.clone();
        let extension = extension.map(str::to_owned);
        let name = name.to_owned();
        let key = key.map(str::to_owned);
        async move {
            let new = NewServer {
                id,
                job_id,
                name: &name,
                owner_id: user_id,
                node_id: request.node_id,
                template_id: request.template_id,
                image: &image,
                limits: request.limits,
                process_limit: PROCESS_LIMIT,
                port: request.port,
                variables: &variables,
                key: key.as_deref().map(|key| (key, hash.as_slice())),
                by_owner,
            };
            let mut note = Note::server(&actor, "server.create", None, id, new.name);
            if let Some(extension) = extension {
                note = note.with("extension", extension);
            }
            let creation = servers::create(&state.db, &new, &note).await?;
            if matches!(creation, Creation::Created) {
                state.hub.add_server(id, new.node_id);
                supervisor::drive_unsent(&state, id, job_id);
            }
            Ok::<_, DbError>(creation)
        }
    });
    match storing.await.map_err(|e| Problem::internal(&e))?? {
        Creation::Created => {}
        Creation::Repeated(earlier) => return repeat(state, caller, &earlier, &hash).await,
        Creation::NoBudget => return Err(Problem::not_found()),
        Creation::BudgetFull(full) => {
            return Err(Problem::new(ErrorCode::BudgetFull, full.to_string()));
        }
        Creation::NoSuchNode => {
            return Err(Problem::validation(vec![field(
                "node_id",
                "There is no such node.",
            )]));
        }
        Creation::NodeFull(full) => {
            return Err(Problem::new(ErrorCode::NodeFull, full.to_string()));
        }
        Creation::NoSuchTemplate => {
            return Err(Problem::validation(vec![field(
                "template_id",
                "There is no such template.",
            )]));
        }
        Creation::OldTemplate => return Err(Problem::validation(vec![old_template()])),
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
    created(state, caller, id, job_id).await
}

async fn repeat(
    state: &AppState,
    caller: &Caller,
    earlier: &Earlier,
    hash: &[u8],
) -> Result<(StatusCode, Json<ServerCreated>), Problem> {
    if earlier.request_hash != hash {
        return Err(Problem::new(
            ErrorCode::IdempotencyMismatch,
            "This Idempotency-Key was used for another request.",
        ));
    }
    let answer = created(state, caller, earlier.server_id, earlier.job_id).await?;
    // In case the panel stopped between storing the server and asking for its install.
    supervisor::drive_unsent(state, earlier.server_id, earlier.job_id);
    Ok(answer)
}

async fn created(
    state: &AppState,
    caller: &Caller,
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
    // A repeat by someone whose server was given away since finds nothing.
    let (_, access) = load(state, caller, server_id).await?;
    let server = view(state, row, &access);
    Ok((StatusCode::ACCEPTED, Json(ServerCreated { server, job })))
}
