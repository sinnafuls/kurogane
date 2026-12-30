//! A server's schedules, as `docs/api/schedules.md` describes them.

use axum::{
    Json,
    extract::{FromRequestParts, Path, State},
    http::{StatusCode, request::Parts},
};
use kurogane_core::{
    FieldError, Permission,
    account::ActivityArea,
    api::PowerAction,
    schedules::{CreateSchedule, Schedule, ScheduleRun, ScheduleTask, TaskKind, UpdateSchedule},
};
use kurogane_db::{
    PgConnection,
    audit::{Actor, Note},
    schedules::{self, Change, Grants},
    servers::ServerRow,
};
use serde_json::Value;
use time::OffsetDateTime;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, conflict, create::shows_as_written, forbidden, load_for, socket::check_command};
use crate::{
    AppState, Problem,
    auth::{CurrentUser, Reach},
    backups::parse_name,
    extract::ApiJson,
    schedules::{cron::Cron, times},
};

const MAX_NAME_CHARS: usize = 64;
const MAX_TASKS: usize = 20;
const MAX_DELAY_SECONDS: i32 = 3600;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_schedules, create_schedule))
        .routes(routes!(update_schedule, delete_schedule))
        .routes(routes!(run_schedule))
        .routes(routes!(list_runs))
}

/// The two IDs of a schedule's address. One that is not an ID names nothing.
struct Ids(Uuid, Uuid);

impl<S: Send + Sync> FromRequestParts<S> for Ids {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Problem> {
        let Path((server, schedule)) = Path::<(String, String)>::from_request_parts(parts, state)
            .await
            .map_err(|_| Problem::not_found())?;
        match (Uuid::parse_str(&server), Uuid::parse_str(&schedule)) {
            (Ok(server), Ok(schedule)) => Ok(Self(server, schedule)),
            _ => Err(Problem::not_found()),
        }
    }
}

/// As the database keeps it, so that an answer says what a later one will.
fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc().truncate_to_microsecond()
}

fn invalid(field: impl Into<String>, message: &str) -> FieldError {
    FieldError {
        field: field.into(),
        message: message.to_owned(),
    }
}

/// The name, trimmed.
pub(crate) fn check_name(name: &str, errors: &mut Vec<FieldError>) -> String {
    let name = name.trim();
    if name.is_empty() {
        errors.push(invalid("name", "Enter a name."));
    } else if name.chars().count() > MAX_NAME_CHARS {
        errors.push(invalid("name", "Use at most 64 characters."));
    } else if !shows_as_written(name) {
        errors.push(invalid("name", "Use one line of visible characters."));
    }
    name.to_owned()
}

fn power_action(value: &str) -> Option<PowerAction> {
    serde_json::from_value(Value::String(value.to_owned())).ok()
}

pub(crate) fn check_tasks(tasks: &[ScheduleTask], errors: &mut Vec<FieldError>) {
    if tasks.is_empty() || tasks.len() > MAX_TASKS {
        errors.push(invalid("tasks", "Use from 1 to 20 tasks."));
        return;
    }
    for (n, task) in tasks.iter().enumerate() {
        let value = task.value.as_str();
        let wrong = match task.kind {
            TaskKind::Command => check_command(value),
            TaskKind::Power => power_action(value)
                .is_none()
                .then_some("Use start, stop, restart or kill."),
            // By the rules of backups, so that what is saved can be made.
            TaskKind::Backup => parse_name(value)
                .is_err()
                .then_some("Name the backup, in 1 to 64 visible characters."),
            // Whether it is there is looked up by `extension_steps`.
            TaskKind::Extension => value
                .split_once('/')
                .is_none()
                .then_some("There is no such action."),
        };
        if let Some(message) = wrong {
            errors.push(invalid(format!("tasks.{n}.value"), message));
        }
        if !(0..=MAX_DELAY_SECONDS).contains(&task.delay_seconds) {
            let field = format!("tasks.{n}.delay_seconds");
            errors.push(invalid(field, "Use from 0 to 3600 seconds."));
        }
    }
}

/// The next time of a line in a zone, or what is wrong with them.
pub(crate) fn next_time(
    cron: &str,
    time_zone: &str,
    now: OffsetDateTime,
    errors: &mut Vec<FieldError>,
) -> Option<OffsetDateTime> {
    let zone = times::zone(time_zone);
    if zone.is_none() {
        let message = "Use the name of a time zone, such as Europe/London.";
        errors.push(invalid("time_zone", message));
    }
    match Cron::parse(cron) {
        Err(message) => errors.push(invalid("cron", message)),
        Ok(cron) => {
            // Whether it ever comes does not depend on the zone.
            let next = times::next_after(&cron, &zone.unwrap_or(jiff::tz::TimeZone::UTC), now);
            if next.is_none() {
                errors.push(invalid("cron", "This time never comes."));
            }
            return next;
        }
    }
    None
}

fn needs(task: &ScheduleTask) -> Option<Permission> {
    match task.kind {
        TaskKind::Command => Some(Permission::ConsoleWrite),
        TaskKind::Power => power_action(&task.value).map(PowerAction::permission),
        TaskKind::Backup => Some(Permission::BackupsCreate),
        TaskKind::Extension => None,
    }
}

/// What the extension steps among `tasks` take: the permissions of every grant that their
/// extensions have, and those grants to keep with the steps. A step whose action is not there
/// gets an error in `errors`, when that is given.
async fn extension_steps(
    state: &AppState,
    db: &mut PgConnection,
    tasks: &[ScheduleTask],
    mut errors: Option<&mut Vec<FieldError>>,
) -> Result<(Vec<Permission>, Grants), Problem> {
    let mut needed = Vec::new();
    let mut grants = Grants::new();
    for (n, task) in tasks.iter().enumerate() {
        if task.kind != TaskKind::Extension {
            continue;
        }
        // Those of one that is off count too: it may be switched on again.
        let (found, there) = crate::extensions::step(state, db, &task.value).await?;
        needed.extend(crate::extensions::permissions_of(&found));
        if there {
            let names = found.iter().map(|grant| grant.as_str().to_owned());
            grants.insert(task.value.clone(), names.collect());
        } else if let Some(errors) = errors.as_deref_mut() {
            let field = format!("tasks.{n}.value");
            // `check_tasks` has named the badly formed ones already.
            if errors.iter().all(|error| error.field != field) {
                errors.push(invalid(field, "There is no such action."));
            }
        }
    }
    Ok((needed, grants))
}

/// A schedule runs without anyone, so whoever saves or runs it must be able to do by hand all
/// that it does.
fn may_do(
    access: &Reach,
    row: &ServerRow,
    tasks: &[ScheduleTask],
    extensions: &[Permission],
) -> Result<(), Problem> {
    let all = tasks
        .iter()
        .filter_map(needs)
        .chain(extensions.iter().copied())
        .all(|permission| access.allows(permission, row.suspended));
    if all { Ok(()) } else { Err(forbidden()) }
}

fn note(actor: &Actor, action: &'static str, row: &ServerRow, name: &str) -> Note {
    let area = Some(ActivityArea::Settings);
    Note::server(actor, action, area, row.id, &row.name).with("name", name)
}

async fn begin(state: &AppState, server_id: Uuid, id: Uuid) -> Result<Change, Problem> {
    schedules::begin(&state.db, server_id, id)
        .await?
        .ok_or_else(Problem::not_found)
}

/// List a server's schedules, oldest first.
#[utoipa::path(
    get,
    path = "/servers/{id}/schedules",
    tag = "schedules",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The schedules", body = Vec<Schedule>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_schedules(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<Vec<Schedule>>, Problem> {
    load_for(&state, &caller, id, Permission::SchedulesRead).await?;
    Ok(Json(schedules::list(&state.db, id).await?))
}

/// Make a schedule.
#[utoipa::path(
    post,
    path = "/servers/{id}/schedules",
    tag = "schedules",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = CreateSchedule,
    responses(
        (status = 201, description = "The schedule", body = Schedule),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, also to do one of its tasks, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The server has 50 already", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Something about it is wrong", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create_schedule(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    ApiJson(request): ApiJson<CreateSchedule>,
) -> Result<(StatusCode, Json<Schedule>), Problem> {
    let (row, access) = load_for(&state, &caller, id, Permission::SchedulesWrite).await?;
    let now = now();
    let mut errors = Vec::new();
    let name = check_name(&request.name, &mut errors);
    let cron = request.cron.trim().to_owned();
    let next = next_time(&cron, &request.time_zone, now, &mut errors);
    check_tasks(&request.tasks, &mut errors);
    let (needed, grants) = {
        let mut db = state
            .db
            .acquire()
            .await
            .map_err(|e| Problem::internal(&e))?;
        extension_steps(&state, &mut db, &request.tasks, Some(&mut errors)).await?
    };
    if !errors.is_empty() {
        return Err(Problem::validation(errors));
    }
    may_do(&access, &row, &request.tasks, &needed)?;
    let schedule = Schedule {
        id: Uuid::now_v7(),
        name,
        cron,
        time_zone: request.time_zone,
        enabled: request.enabled,
        tasks: request.tasks,
        next_at: next.filter(|_| request.enabled),
        last_run: None,
        created_at: now,
    };
    let note = note(&actor, "schedule.create", &row, &schedule.name);
    if !schedules::create(&state.db, id, &schedule, &grants, &note).await? {
        return Err(conflict("A server has at most 50 schedules."));
    }
    Ok((StatusCode::CREATED, Json(schedule)))
}

/// Change a schedule. What is left out stays as it is.
#[utoipa::path(
    patch,
    path = "/servers/{id}/schedules/{schedule}",
    tag = "schedules",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("schedule" = Uuid, Path, description = "The schedule"),
    ),
    request_body = UpdateSchedule,
    responses(
        (status = 200, description = "The schedule", body = Schedule),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, also to do one of its tasks, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or schedule, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Something about it is wrong", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_schedule(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Ids(server_id, id): Ids,
    ApiJson(request): ApiJson<UpdateSchedule>,
) -> Result<Json<Schedule>, Problem> {
    let (row, access) = load_for(&state, &caller, server_id, Permission::SchedulesWrite).await?;
    let pausing = matches!(
        request,
        UpdateSchedule {
            enabled: Some(false),
            name: None,
            cron: None,
            time_zone: None,
            tasks: None,
        }
    );
    let mut change = begin(&state, server_id, id).await?;
    let before = change.schedule.clone();
    let mut errors = Vec::new();
    let schedule = &mut change.schedule;
    if let Some(name) = &request.name {
        schedule.name = check_name(name, &mut errors);
    }
    if let Some(cron) = request.cron {
        cron.trim().clone_into(&mut schedule.cron);
    }
    if let Some(time_zone) = request.time_zone {
        schedule.time_zone = time_zone;
    }
    if let Some(enabled) = request.enabled {
        schedule.enabled = enabled;
    }
    let new_tasks = request.tasks.is_some();
    if let Some(tasks) = request.tasks {
        check_tasks(&tasks, &mut errors);
        schedule.tasks = tasks;
    }
    // A new name or new tasks leave a time that is due still due.
    let moved = schedule.cron != before.cron
        || schedule.time_zone != before.time_zone
        || schedule.enabled != before.enabled;
    if moved {
        let now = OffsetDateTime::now_utc();
        let next = if pausing {
            None
        } else {
            next_time(&schedule.cron, &schedule.time_zone, now, &mut errors)
        };
        schedule.next_at = next.filter(|_| schedule.enabled);
    }
    // Pausing saves nothing anew, so it leaves what the steps were saved with.
    let mut grants = Grants::new();
    let mut needed = (Vec::new(), Vec::new());
    if !pausing {
        // Steps that were saved before may name what has gone since.
        let tasks = change.schedule.tasks.clone();
        let checked = new_tasks.then_some(&mut errors);
        let (after, kept) = extension_steps(&state, change.connection(), &tasks, checked).await?;
        needed = (
            extension_steps(&state, change.connection(), &before.tasks, None)
                .await?
                .0,
            after,
        );
        grants = kept;
    }
    if !errors.is_empty() {
        return Err(Problem::validation(errors));
    }
    let schedule = &change.schedule;
    if !pausing {
        may_do(&access, &row, &before.tasks, &needed.0)?;
        may_do(&access, &row, &schedule.tasks, &needed.1)?;
    }
    if !moved && schedule.name == before.name && schedule.tasks == before.tasks {
        return Ok(Json(before));
    }
    let mut note = note(&actor, "schedule.update", &row, &schedule.name);
    if schedule.enabled != before.enabled {
        note = note.with("enabled", schedule.enabled);
    }
    Ok(Json(change.save(&grants, &note).await?))
}

/// Delete a schedule and its runs.
#[utoipa::path(
    delete,
    path = "/servers/{id}/schedules/{schedule}",
    tag = "schedules",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("schedule" = Uuid, Path, description = "The schedule"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or schedule, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_schedule(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Ids(server_id, id): Ids,
) -> Result<StatusCode, Problem> {
    let (row, _) = load_for(&state, &caller, server_id, Permission::SchedulesWrite).await?;
    let change = begin(&state, server_id, id).await?;
    let note = note(&actor, "schedule.delete", &row, &change.schedule.name);
    change.delete(&note).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Run a schedule now.
#[utoipa::path(
    post,
    path = "/servers/{id}/schedules/{schedule}/run",
    tag = "schedules",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("schedule" = Uuid, Path, description = "The schedule"),
    ),
    responses(
        (status = 202, description = "The run has begun", body = ScheduleRun),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, also to do one of its tasks, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or schedule, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "It is running", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn run_schedule(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Ids(server_id, id): Ids,
) -> Result<(StatusCode, Json<ScheduleRun>), Problem> {
    let (row, access) = load_for(&state, &caller, server_id, Permission::SchedulesWrite).await?;
    let mut change = begin(&state, server_id, id).await?;
    let tasks = change.schedule.tasks.clone();
    let (needed, _) = extension_steps(&state, change.connection(), &tasks, None).await?;
    may_do(&access, &row, &change.schedule.tasks, &needed)?;
    let note = note(&actor, "schedule.run", &row, &change.schedule.name);
    let run = change
        .run(now(), &note)
        .await?
        .ok_or_else(|| conflict("This schedule is running."))?;
    Ok((StatusCode::ACCEPTED, Json(run)))
}

/// The latest 20 runs of a schedule, newest first.
#[utoipa::path(
    get,
    path = "/servers/{id}/schedules/{schedule}/runs",
    tag = "schedules",
    params(
        ("id" = Uuid, Path, description = "The server"),
        ("schedule" = Uuid, Path, description = "The schedule"),
    ),
    responses(
        (status = 200, description = "The runs", body = Vec<ScheduleRun>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or schedule, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_runs(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Ids(server_id, id): Ids,
) -> Result<Json<Vec<ScheduleRun>>, Problem> {
    load_for(&state, &caller, server_id, Permission::SchedulesRead).await?;
    let runs = schedules::runs(&state.db, server_id, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok(Json(runs))
}
