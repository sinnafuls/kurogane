//! Reading the audit log and a server's activity, as `docs/api/members.md` describes them.

use std::{io, sync::Arc};

use axum::{
    Json,
    body::Body,
    extract::{Extension, Query, State, rejection::QueryRejection},
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use kurogane_core::{
    ErrorCode, FieldError, Permission,
    account::{ActivityArea, AuditCategory, AuditEntry, CountedPage},
};
use kurogane_db::{
    DbError,
    audit::{self, Filter},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use tokio::{
    sync::Semaphore,
    time::{Duration, Instant, timeout},
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    AppState, Problem,
    api::{
        page::{PageParams, PageRequest},
        servers::{Id, load_for},
    },
    auth::{AdminUser, Credential, CurrentUser, SessionUser},
    web,
};

const MAX_QUERY_CHARS: usize = 100;
const EXPORTED: i64 = 50_000;
/// How many entries of an export are read at once.
const BATCH: i64 = 1000;
/// How often an export of a server's activity asks whether its reader may still see it.
const CHECK_EVERY: Duration = Duration::from_secs(2);
/// How many queries of the log run at once, so that searches cannot take every connection.
const AT_ONCE: usize = 3;
/// How long a query waits for its turn.
const TURN_WITHIN: Duration = Duration::from_secs(5);
const HEADER: &str =
    "time,category,area,action,actor_kind,actor,api_key,target_kind,target,ip,details\r\n";

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(audit_log))
        .routes(routes!(export_audit_log))
        .routes(routes!(server_activity))
        .routes(routes!(export_server_activity))
        .routes(routes!(account_activity))
        .layer(Extension(Queries(Arc::new(Semaphore::new(AT_ONCE)))))
}

/// The turns to query the log.
#[derive(Clone)]
struct Queries(Arc<Semaphore>);

fn busy() -> Problem {
    Problem::new(
        ErrorCode::Unavailable,
        "The log could not be read in time. Narrow the search or try again.",
    )
}

impl Queries {
    /// Runs a query when there is room for it. It takes its connection only then.
    async fn run<T>(&self, query: impl Future<Output = Result<T, DbError>>) -> Result<T, Problem> {
        let Ok(Ok(_turn)) = timeout(TURN_WITHIN, self.0.acquire()).await else {
            return Err(busy());
        };
        query.await.map_err(|error| {
            if audit::timed_out(&error) {
                busy()
            } else {
                error.into()
            }
        })
    }
}

#[derive(Deserialize)]
struct FilterParams {
    category: Option<String>,
    q: Option<String>,
}

type FilterQuery = Result<Query<FilterParams>, QueryRejection>;

fn params(query: FilterQuery) -> Result<FilterParams, Problem> {
    query.map(|Query(params)| params).map_err(|_| {
        Problem::new(
            ErrorCode::BadRequest,
            "The query is not in the expected format.",
        )
    })
}

fn invalid(field: &str, message: &str) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.to_owned(),
        message: message.to_owned(),
    }])
}

fn category<T: DeserializeOwned>(given: Option<String>) -> Result<Option<T>, Problem> {
    given
        .map(|name| {
            serde_json::from_value(Value::String(name))
                .map_err(|_| invalid("category", "There is no such category."))
        })
        .transpose()
}

fn text(given: Option<String>) -> Result<Option<String>, Problem> {
    let q = given.filter(|q| !q.is_empty());
    if let Some(q) = &q {
        if q.chars().count() > MAX_QUERY_CHARS {
            return Err(invalid("q", "Use at most 100 characters."));
        }
        // PostgreSQL text cannot hold it.
        if q.contains('\0') {
            return Err(invalid("q", "Use text only."));
        }
    }
    Ok(q)
}

fn whole_log(query: FilterQuery) -> Result<Filter, Problem> {
    let params = params(query)?;
    Ok(Filter {
        category: category(params.category)?,
        q: text(params.q)?,
        search_ip: true,
        ..Filter::default()
    })
}

/// The activity of a server as this caller may see it: the filter, and whether with addresses.
async fn of_server(
    state: &AppState,
    current: &CurrentUser,
    id: Uuid,
    query: FilterQuery,
) -> Result<(Filter, bool), Problem> {
    let (row, access) = load_for(state, &current.caller, id, Permission::ActivityRead).await?;
    let addresses = access.is_admin() || access.is_owner();
    let params = params(query)?;
    let filter = Filter {
        server_id: Some(row.id),
        area: category(params.category)?,
        q: text(params.q)?,
        search_ip: addresses,
        ..Filter::default()
    };
    Ok((filter, addresses))
}

async fn page_of(
    state: &AppState,
    queries: &Queries,
    filter: &Filter,
    page: PageRequest,
    addresses: bool,
) -> Result<CountedPage<AuditEntry>, Problem> {
    let found = audit::list(&state.db, filter, page.before, page.rows());
    let mut entries = queries.run(found).await?;
    if !addresses {
        entries.iter_mut().for_each(|entry| entry.ip = None);
    }
    let total = queries.run(audit::count(&state.db, filter)).await?;
    let page = page.page(entries, |entry| entry.id);
    Ok(CountedPage {
        items: page.items,
        next_cursor: page.next_cursor,
        total,
    })
}

/// Read the audit log, newest first.
#[utoipa::path(
    get,
    path = "/admin/audit-log",
    tag = "audit",
    params(
        PageParams,
        ("category" = Option<AuditCategory>, Query, description = "Entries of one kind"),
        ("q" = Option<String>, Query, description = "Part of a name, action, target or address, 100 characters at most"),
    ),
    responses(
        (status = 200, description = "One page of entries", body = CountedPage<AuditEntry>),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key that may not do this", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad limit, cursor, category or q", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The query took too long, or too many are running", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn audit_log(
    State(state): State<AppState>,
    Extension(queries): Extension<Queries>,
    _: AdminUser,
    page: PageRequest,
    query: FilterQuery,
) -> Result<Json<CountedPage<AuditEntry>>, Problem> {
    let filter = whole_log(query)?;
    Ok(Json(page_of(&state, &queries, &filter, page, true).await?))
}

/// Download the audit log as CSV.
#[utoipa::path(
    get,
    path = "/admin/audit-log/export",
    tag = "audit",
    params(
        ("category" = Option<AuditCategory>, Query, description = "Entries of one kind"),
        ("q" = Option<String>, Query, description = "Part of a name, action, target or address, 100 characters at most"),
    ),
    responses(
        (status = 200, description = "The newest 50,000 entries that match", body = String, content_type = "text/csv"),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "An API key that may not do this", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad category or q", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The query took too long, or too many are running", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn export_audit_log(
    State(state): State<AppState>,
    Extension(queries): Extension<Queries>,
    _: AdminUser,
    current: CurrentUser,
    query: FilterQuery,
) -> Result<Response, Problem> {
    let filter = whole_log(query)?;
    let reader = Reader::Admin(current.credential);
    export(state, queries, filter, true, reader, "audit-log.csv")
}

/// Read what was done to a server, newest first.
#[utoipa::path(
    get,
    path = "/servers/{id}/activity",
    tag = "audit",
    params(
        ("id" = Uuid, Path, description = "The server"),
        PageParams,
        ("category" = Option<ActivityArea>, Query, description = "Entries of one area"),
        ("q" = Option<String>, Query, description = "Part of a name, action or target, 100 characters at most"),
    ),
    responses(
        (status = 200, description = "One page of entries. Addresses are for the owner and admins", body = CountedPage<AuditEntry>),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad limit, cursor, category or q", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The query took too long, or too many are running", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn server_activity(
    State(state): State<AppState>,
    Extension(queries): Extension<Queries>,
    current: CurrentUser,
    Id(id): Id,
    page: PageRequest,
    query: FilterQuery,
) -> Result<Json<CountedPage<AuditEntry>>, Problem> {
    let (filter, addresses) = of_server(&state, &current, id, query).await?;
    Ok(Json(
        page_of(&state, &queries, &filter, page, addresses).await?,
    ))
}

/// Download what was done to a server as CSV.
#[utoipa::path(
    get,
    path = "/servers/{id}/activity/export",
    tag = "audit",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("category" = Option<ActivityArea>, Query, description = "Entries of one area"),
        ("q" = Option<String>, Query, description = "Part of a name, action or target, 100 characters at most"),
    ),
    responses(
        (status = 200, description = "The newest 50,000 entries that match", body = String, content_type = "text/csv"),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad category or q", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The query took too long, or too many are running", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn export_server_activity(
    State(state): State<AppState>,
    Extension(queries): Extension<Queries>,
    current: CurrentUser,
    Id(id): Id,
    query: FilterQuery,
) -> Result<Response, Problem> {
    let (filter, addresses) = of_server(&state, &current, id, query).await?;
    export(
        state,
        queries,
        filter,
        addresses,
        Reader::Server(current.credential, id),
        "activity.csv",
    )
}

/// Read what you did yourself, and the failed sign-ins to your account, newest first.
#[utoipa::path(
    get,
    path = "/account/activity",
    tag = "account",
    params(PageParams),
    responses(
        (status = 200, description = "One page of entries", body = CountedPage<AuditEntry>),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or two-factor is still to be set up", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad limit or cursor", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The query took too long, or too many are running", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn account_activity(
    State(state): State<AppState>,
    Extension(queries): Extension<Queries>,
    SessionUser { user, .. }: SessionUser,
    page: PageRequest,
) -> Result<Json<CountedPage<AuditEntry>>, Problem> {
    let filter = Filter {
        of_account: Some(user.id),
        ..Filter::default()
    };
    Ok(Json(page_of(&state, &queries, &filter, page, true).await?))
}

/// What an export was allowed by, to be asked again while it is read.
#[derive(Clone, Copy)]
enum Reader {
    /// The whole log: an admin, as [`AdminUser`] takes one.
    Admin(Credential),
    /// The activity of one server.
    Server(Credential, Uuid),
}

/// Whether the reader may still see what is being exported, and as much of it.
async fn still_reads(state: &AppState, reader: Reader, addresses: bool) -> Result<bool, Problem> {
    let (Reader::Admin(credential) | Reader::Server(credential, _)) = reader;
    let Some(caller) = credential.current(&state.db).await? else {
        return Ok(false);
    };
    match reader {
        Reader::Admin(_) => Ok(caller.is_admin() && caller.server_limit().is_none()),
        Reader::Server(_, server_id) => {
            let (_, access) = load_for(state, &caller, server_id, Permission::ActivityRead).await?;
            Ok(!addresses || access.is_admin() || access.is_owner())
        }
    }
}

struct Export {
    state: AppState,
    queries: Queries,
    filter: Filter,
    addresses: bool,
    reader: Reader,
    checked: Instant,
    before: Option<Uuid>,
    left: i64,
}

impl Export {
    /// The lines of the next entries, or `None` at the end.
    async fn batch(&mut self) -> Result<Option<String>, Problem> {
        if self.left == 0 {
            return Ok(None);
        }
        if self.checked.elapsed() >= CHECK_EVERY {
            if !still_reads(&self.state, self.reader, self.addresses).await? {
                return Err(Problem::new(ErrorCode::Forbidden, "Access has ended."));
            }
            self.checked = Instant::now();
        }
        let wanted = self.left.min(BATCH);
        let found = audit::list(&self.state.db, &self.filter, self.before, wanted);
        let entries = self.queries.run(found).await?;
        let Some(last) = entries.last() else {
            return Ok(None);
        };
        self.before = Some(last.id);
        let found = i64::try_from(entries.len()).unwrap_or(wanted);
        // A batch that is not full is the last one.
        self.left = if found < wanted { 0 } else { self.left - found };
        let mut lines = String::new();
        for mut entry in entries {
            if !self.addresses {
                entry.ip = None;
            }
            line(&mut lines, &entry)?;
        }
        Ok(Some(lines))
    }
}

/// The entries are read as the download goes, so that they are never all in memory and no
/// connection to the database waits for a slow reader.
fn export(
    state: AppState,
    queries: Queries,
    filter: Filter,
    addresses: bool,
    reader: Reader,
    file: &'static str,
) -> Result<Response, Problem> {
    let mut policy = web::content_security_policy().as_bytes().to_vec();
    policy.extend_from_slice(b"; sandbox");
    let policy = HeaderValue::from_bytes(&policy).map_err(|e| Problem::internal(&e))?;
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{file}\""))
        .map_err(|e| Problem::internal(&e))?;
    let export = Export {
        state,
        queries,
        filter,
        addresses,
        reader,
        checked: Instant::now(),
        before: None,
        left: EXPORTED,
    };
    let first = Some((HEADER.to_owned(), export));
    let lines = stream::unfold((first, None), |(first, rest)| async move {
        if let Some((header, export)) = first {
            return Some((Ok(header), (None, Some(export))));
        }
        let mut export: Export = rest?;
        match export.batch().await {
            Ok(Some(lines)) => Some((Ok(lines), (None, Some(export)))),
            Ok(None) => None,
            // Cuts the download off, so that it never looks complete.
            Err(problem) => Some((Err(io::Error::other(problem.detail)), (None, None))),
        }
    });
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/csv; charset=utf-8"),
            ),
            (header::CONTENT_DISPOSITION, disposition),
            (header::CONTENT_SECURITY_POLICY, policy),
        ],
        // Compression asks again after the end, which `unfold` alone answers with a panic.
        Body::from_stream(lines.fuse()),
    )
        .into_response())
}

/// One cell, quoted, and kept from being run as a formula by a spreadsheet.
fn cell(lines: &mut String, value: &str) {
    lines.push('"');
    if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        lines.push('\'');
    }
    for c in value.chars() {
        if c == '"' {
            lines.push('"');
        }
        lines.push(c);
    }
    lines.push('"');
}

/// The name that the API uses.
fn name(value: impl serde::Serialize) -> Result<String, Problem> {
    match serde_json::to_value(value).map_err(|e| Problem::internal(&e))? {
        Value::String(name) => Ok(name),
        _ => Ok(String::new()),
    }
}

fn line(lines: &mut String, entry: &AuditEntry) -> Result<(), Problem> {
    let at = entry
        .created_at
        .format(&Rfc3339)
        .map_err(|e| Problem::internal(&e))?;
    let target = entry.target.as_ref();
    let details = if entry.details.is_empty() {
        String::new()
    } else {
        Value::Object(entry.details.clone()).to_string()
    };
    let cells = [
        at,
        name(entry.category)?,
        name(entry.area)?,
        entry.action.clone(),
        name(entry.actor.kind)?,
        entry.actor.name.clone().unwrap_or_default(),
        entry.actor.api_key_name.clone().unwrap_or_default(),
        target.map_or_else(|| Ok(String::new()), |target| name(target.kind))?,
        target.and_then(|t| t.name.clone()).unwrap_or_default(),
        entry.ip.clone().unwrap_or_default(),
        details,
    ];
    for (index, value) in cells.iter().enumerate() {
        if index > 0 {
            lines.push(',');
        }
        cell(lines, value);
    }
    lines.push_str("\r\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::cell;

    #[test]
    fn cells_are_quoted_and_never_formulas() {
        let written = |value: &str| {
            let mut out = String::new();
            cell(&mut out, value);
            out
        };
        assert_eq!(written("a, \"b\"\r\nc"), "\"a, \"\"b\"\"\r\nc\"");
        for formula in ["=1+1", "+1", "-1", "@a", "\tx", "\rx"] {
            assert_eq!(written(formula), format!("\"'{formula}\""), "{formula:?}");
        }
        assert_eq!(written("a=1"), "\"a=1\"");
    }
}
