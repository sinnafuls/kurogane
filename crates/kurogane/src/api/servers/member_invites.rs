//! Invites to one server, by email, as `docs/api/email.md` describes them. The link goes to the
//! address alone, and what it gives is what the inviter may still grant when it is accepted.

use std::{net::IpAddr, time::Instant};

use axum::{
    Json,
    extract::{FromRequest, Path, Request, State},
    http::{HeaderMap, StatusCode},
};
use kurogane_core::{Access, ErrorCode, Permission, User};
use kurogane_db::{
    audit::Actor,
    member_invites::{self, MemberInvite},
    members::{self, Change},
    rules,
    users::{self, CreateUserError, NewUser},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{
    Id, conflict, load_for,
    members_api::{check_added, invalid, managing, member_list, reach},
};
use crate::{
    AppState, Problem, admin,
    api::links::joined,
    auth::{CurrentUser, secrets, session},
    email::{self, Letter},
    extract::ApiJson,
};

const MAX_OPEN: i64 = 20;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_member_invites, create_member_invite))
        .routes(routes!(withdraw_member_invite))
}

#[derive(Deserialize, ToSchema)]
struct CreateMemberInvite {
    #[schema(max_length = 254)]
    email: String,
    permissions: Vec<Permission>,
}

/// An invite that was not accepted yet.
#[derive(Serialize, ToSchema)]
struct ServerInvite {
    id: Uuid,
    email: String,
    permissions: Vec<Permission>,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
}

/// List the invites of a server that still work.
#[utoipa::path(
    get,
    path = "/servers/{id}/member-invites",
    tag = "members",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "Open invites, newest first", body = Vec<ServerInvite>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_member_invites(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<Vec<ServerInvite>>, Problem> {
    let (row, _) = load_for(&state, &caller, id, Permission::MembersManage).await?;
    let open = member_invites::list(&state.db, row.id, OffsetDateTime::now_utc()).await?;
    Ok(Json(
        open.into_iter()
            .map(|invite| ServerInvite {
                id: invite.id,
                email: invite.email,
                permissions: invite.permissions,
                created_at: invite.created_at,
                expires_at: invite.expires_at,
            })
            .collect(),
    ))
}

/// Share a server with an email address.
#[utoipa::path(
    post,
    path = "/servers/{id}/member-invites",
    tag = "members",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = CreateMemberInvite,
    responses(
        (status = 202, description = "Added or invited; which is not said"),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Email is not set up, or there are 20 open invites", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A bad address, or a permission that cannot be granted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many invites", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn create_member_invite(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Id(id): Id,
    body: Request,
) -> Result<StatusCode, Problem> {
    let (row, access) = load_for(&state, &caller, id, Permission::MembersManage).await?;
    let ApiJson(request) = ApiJson::<CreateMemberInvite>::from_request(body, &state).await?;
    let permissions = member_list(&request.permissions)?;
    check_added(&access, row.suspended, &[], &permissions)?;
    let email = request.email.trim();
    let to = email::address(email)
        .filter(|_| admin::check_email(email).is_ok())
        .ok_or_else(|| invalid("email", "Enter an email address."))?;
    let place = email::reserve(&state).await?;
    state
        .mail
        .invites
        .take(caller.id(), Instant::now())
        .map_err(Problem::rate_limited)?;
    let token = secrets::token().map_err(|e| Problem::internal(&e))?;
    let inviter = actor.name.clone().unwrap_or_default();

    let mut change = members::begin(&state.db, row.id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let access = reach(&mut change, &caller).await?;
    let suspended = change.suspended;
    managing(&access, suspended)?;
    check_added(&access, suspended, &[], &permissions)?;
    let now = OffsetDateTime::now_utc().truncate_to_microsecond();
    // Before the account is looked for, so that the limit is the same with one and without.
    let open = member_invites::open_beside(change.connection(), row.id, email, now).await?;
    if open >= MAX_OPEN {
        return Err(conflict(
            "This server has 20 open invites. Withdraw one first.",
        ));
    }
    // The account is not locked: a change of its SFTP password holds it while it waits for the
    // server, which is held here.
    let account = users::by_email(change.connection(), email).await?;
    let letter = if let Some((user_id, username)) = account {
        let added = member_invites::join(
            change.connection(),
            row.id,
            user_id,
            &username,
            &permissions,
            &actor,
        )
        .await?;
        member_invites::delete_for(change.connection(), row.id, email).await?;
        let link = format!("{}/servers/{}", state.config.origin(), row.id);
        added.then(|| Letter::server_shared(to, &inviter, &row.name, link))
    } else {
        let days = rules::get(&mut *change.connection()).await?.invite_days;
        let invite = MemberInvite {
            id: Uuid::now_v7(),
            server_id: row.id,
            email: email.to_owned(),
            permissions,
            created_by: caller.id(),
            created_at: now,
            expires_at: now + Duration::days(days.into()),
        };
        member_invites::put(change.connection(), &invite, &Sha256::digest(&token)).await?;
        let added = serde_json::json!(invite.permissions);
        member_invites::note(&actor, "member.invite", row.id, &row.name, invite.id, email)
            .with("added", added)
            .store(change.connection())
            .await?;
        let link = format!("{}/invite#{token}", state.config.origin());
        Some(Letter::server_invite(to, &inviter, &row.name, link))
    };
    change.commit().await?;
    if let Some(letter) = letter {
        email::post(&state, place, letter);
    }
    Ok(StatusCode::ACCEPTED)
}

/// Withdraw an invite.
#[utoipa::path(
    delete,
    path = "/servers/{id}/member-invites/{invite}",
    tag = "members",
    params(("id" = Uuid, Path, description = "The server"), ("invite" = Uuid, Path, description = "The invite")),
    responses(
        (status = 204, description = "Withdrawn"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server or invite", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn withdraw_member_invite(
    State(state): State<AppState>,
    CurrentUser { caller, actor, .. }: CurrentUser,
    Path((server, invite)): Path<(String, String)>,
) -> Result<StatusCode, Problem> {
    let (Ok(server), Ok(invite)) = (Uuid::parse_str(&server), Uuid::parse_str(&invite)) else {
        return Err(Problem::not_found());
    };
    let (row, _) = load_for(&state, &caller, server, Permission::MembersManage).await?;
    let mut change = members::begin(&state.db, row.id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let access = reach(&mut change, &caller).await?;
    managing(&access, change.suspended)?;
    let now = OffsetDateTime::now_utc();
    let email = member_invites::delete(change.connection(), row.id, invite, now)
        .await?
        .ok_or_else(Problem::not_found)?;
    member_invites::note(
        &actor,
        "member.invite_withdraw",
        row.id,
        &row.name,
        invite,
        &email,
    )
    .store(change.connection())
    .await?;
    change.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// What the inviter may still grant of what the invite names, as of this transaction.
async fn grantable(change: &mut Change, invite: &MemberInvite) -> Result<Vec<Permission>, Problem> {
    let Some(is_admin) = users::is_admin(change.connection(), invite.created_by).await? else {
        return Ok(Vec::new());
    };
    let granted = change.permissions(invite.created_by).await?;
    let access = if is_admin {
        Access::Admin
    } else if change.owner_id == invite.created_by {
        Access::Owner(granted.unwrap_or_default())
    } else if let Some(granted) = granted {
        Access::Member(granted)
    } else {
        return Ok(Vec::new());
    };
    Ok(invite
        .permissions
        .iter()
        .copied()
        .filter(|permission| access.may_grant(*permission, change.suspended))
        .collect())
}

/// The invite with this token, if it would still give something.
pub(crate) async fn open(
    state: &AppState,
    token_hash: &[u8],
) -> Result<Option<MemberInvite>, Problem> {
    let now = OffsetDateTime::now_utc();
    let Some(invite) = member_invites::find(&state.db, token_hash, now).await? else {
        return Ok(None);
    };
    let Some(mut change) = members::begin(&state.db, invite.server_id).await? else {
        return Ok(None);
    };
    let gives = !grantable(&mut change, &invite).await?.is_empty();
    Ok(gives.then_some(invite))
}

/// Who accepted: the account that was made, and its session.
pub(crate) struct Joined {
    pub user: User,
    pub started: session::Started,
    pub setup_required: bool,
}

/// Spends the invite. Makes the account, the membership and a session. None when the link does
/// not work. When the address has an account by now, that account becomes the member, no session
/// is made and the answer is a `409` that says so.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn accept(
    state: &AppState,
    server_id: Uuid,
    token_hash: &[u8],
    username: &str,
    password_hash: &str,
    ip: IpAddr,
    headers: &HeaderMap,
) -> Result<Option<Joined>, Problem> {
    let Some(mut change) = members::begin(&state.db, server_id).await? else {
        return Ok(None);
    };
    let now = OffsetDateTime::now_utc();
    let Some(invite) = member_invites::take(change.connection(), token_hash, now).await? else {
        return Ok(None);
    };
    // Dropping the change leaves the invite as it was.
    let permissions = grantable(&mut change, &invite).await?;
    if permissions.is_empty() {
        return Ok(None);
    }
    let account = users::by_email(change.connection(), &invite.email).await?;
    if let Some((user_id, username)) = account {
        let actor = Actor {
            kind: kurogane_core::account::ActorKind::User,
            id: Some(user_id),
            name: Some(username.clone()),
            api_key: None,
            ip: Some(ip.to_string()),
        };
        member_invites::join(
            change.connection(),
            server_id,
            user_id,
            &username,
            &permissions,
            &actor,
        )
        .await?;
        change.commit().await?;
        return Err(Problem::new(
            ErrorCode::Conflict,
            "You have been added. Sign in to see the server.",
        ));
    }
    let new = NewUser {
        id: Uuid::now_v7(),
        username,
        email: &invite.email,
        password_hash,
        is_admin: false,
    };
    users::insert(&mut *change.connection(), &new)
        .await
        .map_err(|error| match error {
            CreateUserError::UsernameTaken => {
                Problem::new(ErrorCode::NameTaken, "That username is taken.")
            }
            CreateUserError::EmailTaken => {
                conflict("This email address already has an account. Open the link again.")
            }
            CreateUserError::Db(error) => error.into(),
        })?;
    // The link went out by email only.
    users::confirm_email(change.connection(), new.id).await?;
    let setup_required = rules::get(&mut *change.connection())
        .await?
        .require_two_factor
        .applies_to(false);
    let ip_text = ip.to_string();
    let started = session::open(
        change.connection(),
        new.id,
        &ip_text,
        headers,
        setup_required,
    )
    .await?;
    let (user, actor) = joined(change.connection(), new.id, ip).await?;
    member_invites::join(
        change.connection(),
        server_id,
        user.id,
        &user.username,
        &permissions,
        &actor,
    )
    .await?;
    change.commit().await?;
    Ok(Some(Joined {
        user,
        started,
        setup_required,
    }))
}
