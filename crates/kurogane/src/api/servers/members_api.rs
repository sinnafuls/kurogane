//! Who a server is shared with, as `docs/api/members.md` describes it.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{FromRequest, Path, Request, State},
    http::StatusCode,
};
use kurogane_core::{Access, FieldError, Permission, account::Member, avatar_path};
use kurogane_db::members::{self, Change, MemberRow};
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, conflict, forbidden, load, load_for};
use crate::{
    AppState, Problem,
    auth::{Caller, CurrentUser, Reach},
    extract::ApiJson,
};

const MAX_LOGIN_CHARS: usize = 254;
const MISSES: usize = 10;
const MISS_WINDOW: Duration = Duration::from_secs(15 * 60);

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_members, add_member))
        .routes(routes!(update_member, remove_member))
}

#[derive(Deserialize, ToSchema)]
struct AddMember {
    /// An exact username or email address.
    login: String,
    permissions: Vec<Permission>,
}

#[derive(Deserialize, ToSchema)]
struct UpdateMember {
    /// Replaces the whole list.
    permissions: Vec<Permission>,
}

/// When each person named someone who has no account.
static MISSED: LazyLock<Mutex<HashMap<Uuid, Vec<Instant>>>> = LazyLock::new(Mutex::default);

/// A wait as `Retry-After` gives it: rounded up, and never nothing.
fn whole_seconds(wait: Duration) -> u64 {
    (wait.as_secs() + u64::from(wait.subsec_nanos() > 0)).max(1)
}

/// Counts a miss before the account is looked for, so that requests at once cannot pass the
/// limit together. At the limit nothing is looked for.
fn count_miss(user_id: Uuid, now: Instant) -> Result<(), Problem> {
    let mut missed = MISSED.lock().unwrap_or_else(PoisonError::into_inner);
    let times = missed.entry(user_id).or_default();
    times.retain(|at| now.duration_since(*at) < MISS_WINDOW);
    if times.len() >= MISSES {
        let wait = times.first().map_or(MISS_WINDOW, |first| {
            MISS_WINDOW - now.duration_since(*first)
        });
        return Err(Problem::rate_limited(whole_seconds(wait)));
    }
    times.push(now);
    Ok(())
}

/// There was someone of that name after all.
fn not_a_miss(user_id: Uuid, counted: Instant) {
    let mut missed = MISSED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(times) = missed.get_mut(&user_id)
        && let Some(at) = times.iter().position(|at| *at == counted)
    {
        times.remove(at);
    }
}

pub(super) fn invalid(field: &str, message: impl Into<String>) -> Problem {
    Problem::validation(vec![FieldError {
        field: field.to_owned(),
        message: message.into(),
    }])
}

/// In the order of [`Permission::ALL`], each once.
fn listed(permissions: &[Permission]) -> Vec<Permission> {
    Permission::ALL
        .iter()
        .copied()
        .filter(|permission| permissions.contains(permission))
        .collect()
}

/// What a member's list has to be, whoever it is for.
pub(super) fn member_list(permissions: &[Permission]) -> Result<Vec<Permission>, Problem> {
    let permissions = listed(permissions);
    if permissions.is_empty() {
        return Err(invalid("permissions", "Choose at least one."));
    }
    if permissions.contains(&Permission::ServerDelete) {
        return Err(invalid("permissions", "Deleting cannot be granted."));
    }
    Ok(permissions)
}

fn member(row: MemberRow, admin: bool) -> Member {
    let access = if row.is_owner {
        Access::Owner(row.permissions)
    } else {
        Access::Member(row.permissions)
    };
    Member {
        user_id: row.user_id,
        avatar: avatar_path(row.user_id, row.avatar_hash),
        username: row.username,
        email: admin.then_some(row.email),
        is_owner: row.is_owner,
        permissions: Permission::ALL
            .iter()
            .copied()
            .filter(|permission| access.allows(*permission, false))
            .collect(),
        added_at: row.added_at,
    }
}

async fn one(
    state: &AppState,
    server_id: Uuid,
    user_id: Uuid,
    admin: bool,
) -> Result<Member, Problem> {
    members::list(&state.db, server_id, Some(user_id))
        .await?
        .pop()
        .map(|row| member(row, admin))
        .ok_or_else(Problem::not_found)
}

async fn begin(state: &AppState, server_id: Uuid) -> Result<Change, Problem> {
    members::begin(&state.db, server_id)
        .await?
        .ok_or_else(Problem::not_found)
}

/// The two IDs of a member's address. One that is not an ID names nothing.
fn pair((server, user): (String, String)) -> Result<(Uuid, Uuid), Problem> {
    match (Uuid::parse_str(&server), Uuid::parse_str(&user)) {
        (Ok(server), Ok(user)) => Ok((server, user)),
        _ => Err(Problem::not_found()),
    }
}

/// The caller's reach as it is under the lock, so that what they lost a moment ago is not
/// theirs to hand on.
pub(super) async fn reach(change: &mut Change, caller: &Caller) -> Result<Reach, Problem> {
    let granted = change.permissions(caller.id()).await?;
    let access = if caller.is_admin() {
        Access::Admin
    } else if change.owner_id == caller.id() {
        Access::Owner(granted.unwrap_or_default())
    } else {
        Access::Member(granted.ok_or_else(Problem::not_found)?)
    };
    Ok(caller.reach(access))
}

pub(super) fn managing(access: &Reach, suspended: bool) -> Result<(), Problem> {
    if access.allows(Permission::MembersManage, suspended) {
        Ok(())
    } else {
        Err(forbidden())
    }
}

/// 422 for what is added and may not be granted.
pub(super) fn check_added(
    access: &Reach,
    suspended: bool,
    before: &[Permission],
    after: &[Permission],
) -> Result<(), Problem> {
    let refused: Vec<_> = after
        .iter()
        .filter(|permission| !before.contains(permission))
        .filter(|permission| !access.may_grant(**permission, suspended))
        .map(|permission| permission.as_str())
        .collect();
    if refused.is_empty() {
        Ok(())
    } else {
        Err(invalid(
            "permissions",
            format!("You cannot grant {}.", refused.join(", ")),
        ))
    }
}

/// 403 for what is taken away and may not be.
fn check_removed(
    access: &Reach,
    suspended: bool,
    before: &[Permission],
    after: &[Permission],
) -> Result<(), Problem> {
    let may = before
        .iter()
        .filter(|permission| !after.contains(permission))
        .all(|permission| access.may_take(*permission, suspended));
    if may { Ok(()) } else { Err(forbidden()) }
}

/// List who a server is shared with, the owner first.
#[utoipa::path(
    get,
    path = "/servers/{id}/members",
    tag = "members",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "The owner and the members", body = Vec<Member>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_members(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<Vec<Member>>, Problem> {
    let (row, _) = load_for(&state, &caller, id, Permission::MembersManage).await?;
    let rows = members::list(&state.db, row.id, None).await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| member(row, caller.is_admin()))
            .collect(),
    ))
}

/// Share a server with someone who has an account.
#[utoipa::path(
    post,
    path = "/servers/{id}/members",
    tag = "members",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = AddMember,
    responses(
        (status = 201, description = "Added", body = Member),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The owner, or a member already", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Nobody has that name, or a permission that cannot be granted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many names that nobody has", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn add_member(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    body: Request,
) -> Result<(StatusCode, Json<Member>), Problem> {
    let (row, access) = load_for(&state, &caller, id, Permission::MembersManage).await?;
    let ApiJson(request) = ApiJson::<AddMember>::from_request(body, &state).await?;
    let permissions = member_list(&request.permissions)?;
    check_added(&access, row.suspended, &[], &permissions)?;
    let now = Instant::now();
    count_miss(caller.id(), now)?;
    let login = request.login.trim();
    let found = if login.chars().count() > MAX_LOGIN_CHARS || login.contains('\0') {
        None
    } else {
        members::find_login(&state.db, login).await?
    };
    let user_id = found.ok_or_else(|| invalid("login", "Nobody has that username or email."))?;
    not_a_miss(caller.id(), now);

    let mut change = begin(&state, row.id).await?;
    let access = reach(&mut change, &caller).await?;
    let suspended = change.suspended;
    managing(&access, suspended)?;
    if user_id == change.owner_id {
        return Err(conflict("That is the owner of this server."));
    }
    if change.permissions(user_id).await?.is_some() {
        return Err(conflict("They are a member already."));
    }
    check_added(&access, suspended, &[], &permissions)?;
    change
        .set(user_id, &permissions, "member.add", &actor)
        .await?;
    let added = one(&state, row.id, user_id, caller.is_admin()).await?;
    Ok((StatusCode::CREATED, Json(added)))
}

/// Change what a member may do, or grant the owner the startup command.
#[utoipa::path(
    patch,
    path = "/servers/{id}/members/{user_id}",
    tag = "members",
    params(("id" = Uuid, Path, description = "The server"), ("user_id" = Uuid, Path, description = "The member")),
    request_body = UpdateMember,
    responses(
        (status = 200, description = "Stored", body = Member),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or member", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "An empty list, or a permission that cannot be granted", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_member(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Path(path): Path<(String, String)>,
    body: Request,
) -> Result<Json<Member>, Problem> {
    let (id, user_id) = pair(path)?;
    let (row, _) = load_for(&state, &caller, id, Permission::MembersManage).await?;
    let ApiJson(request) = ApiJson::<UpdateMember>::from_request(body, &state).await?;

    let mut change = begin(&state, row.id).await?;
    let access = reach(&mut change, &caller).await?;
    let suspended = change.suspended;
    managing(&access, suspended)?;
    let before = change.permissions(user_id).await?;
    let (before, after) = if user_id == change.owner_id {
        if !access.is_admin() {
            return Err(forbidden());
        }
        let after = listed(&request.permissions);
        if after.iter().any(|p| *p != Permission::StartupCommand) {
            return Err(invalid(
                "permissions",
                "The owner can only be granted startup.command.",
            ));
        }
        (before.unwrap_or_default(), after)
    } else {
        let before = before.ok_or_else(Problem::not_found)?;
        if user_id == caller.id() && !access.is_admin() {
            return Err(forbidden());
        }
        (before, member_list(&request.permissions)?)
    };
    check_added(&access, suspended, &before, &after)?;
    check_removed(&access, suspended, &before, &after)?;
    change.set(user_id, &after, "member.update", &actor).await?;
    Ok(Json(one(&state, row.id, user_id, caller.is_admin()).await?))
}

/// Take a member off a server. Members may also leave.
#[utoipa::path(
    delete,
    path = "/servers/{id}/members/{user_id}",
    tag = "members",
    params(("id" = Uuid, Path, description = "The server"), ("user_id" = Uuid, Path, description = "The member")),
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or member", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The owner cannot be removed", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn remove_member(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Path(path): Path<(String, String)>,
) -> Result<StatusCode, Problem> {
    let (id, user_id) = pair(path)?;
    let (row, _) = load(&state, &caller, id).await?;
    let mut change = begin(&state, row.id).await?;
    let access = reach(&mut change, &caller).await?;
    let suspended = change.suspended;
    let leaving = user_id == caller.id();
    if leaving {
        // Leaving takes no permission, but a key still has to be made for members. An admin's
        // access holds everything, so this asks about the key alone.
        if !caller
            .reach(Access::Admin)
            .allows(Permission::MembersManage, false)
        {
            return Err(forbidden());
        }
    } else {
        managing(&access, suspended)?;
    }
    if user_id == change.owner_id {
        return Err(conflict("The owner cannot be removed."));
    }
    let before = change
        .permissions(user_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    if !leaving {
        check_removed(&access, suspended, &before, &[])?;
    }
    change.remove(user_id, &actor).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
#[path = "members_tests.rs"]
mod http_tests;

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use uuid::Uuid;

    use super::{MISS_WINDOW, count_miss, not_a_miss};

    #[test]
    fn ten_unknown_names_in_a_quarter_hour() {
        let user = Uuid::now_v7();
        let start = Instant::now();
        // Names that are found do not add up.
        for _ in 0..30 {
            assert!(count_miss(user, start).is_ok());
            not_a_miss(user, start);
        }
        for _ in 0..10 {
            assert!(count_miss(user, start).is_ok());
        }
        let later = start + Duration::from_millis(500);
        let refused = count_miss(user, later).expect_err("at the limit");
        assert_eq!(refused.retry_after_secs, Some(900));
        assert!(count_miss(user, start + MISS_WINDOW).is_ok());
    }
}
