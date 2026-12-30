//! People, invites and the sign-in rules, for signed-in admins. Behaviour is specified in
//! `docs/api/accounts.md`. [`AdminSession`] keeps API keys out.

use axum::{
    Json,
    extract::{FromRequest, Query, Request, State, rejection::QueryRejection},
    http::{StatusCode, header},
};
use kurogane_core::{
    ErrorCode,
    account::{
        CountedPage, Invite, InviteCreated, Link, RequireTwoFactor, SignInRules, TargetKind,
        UserEntry,
    },
};
use kurogane_db::{DbError, api_keys, links, rules, sessions, sftp, ssh_keys, two_factor, users};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use time::{Duration, OffsetDateTime};
use utoipa::{
    IntoParams, ToSchema,
    openapi::schema::{Object, ObjectBuilder, Type},
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{account::wrong, links::tell_old_address, page::PageRequest, servers::Id};
use crate::{
    AppState, Problem, admin,
    auth::{AdminSession, record, secrets},
    email::{self, Letter},
    extract::ApiJson,
};

const RESET_LASTS: Duration = Duration::days(1);
const COUNTED_UP_TO: i64 = 10_000;
const INVITE_DAYS: [i16; 3] = [1, 3, 7];
const MAX_SEARCH_CHARS: usize = 254;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_users))
        .routes(routes!(update_user, delete_user))
        .routes(routes!(create_reset))
        .routes(routes!(remove_two_factor))
        .routes(routes!(end_sessions))
        .routes(routes!(list_invites, create_invite))
        .routes(routes!(withdraw_invite))
        .routes(routes!(get_rules, set_rules))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct UserFilter {
    /// `admin` or `user`.
    role: Option<String>,
    /// Part of a username or email address.
    q: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateUser {
    is_admin: Option<bool>,
    /// Corrects their address, which is unconfirmed then.
    #[schema(max_length = 254)]
    email: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateInvite {
    #[schema(max_length = 254)]
    email: String,
    is_admin: bool,
    /// Send the link to the address instead of showing it.
    #[serde(default)]
    send: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct SendLink {
    /// Send the link to the account's address instead of showing it.
    #[serde(default)]
    send: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateSignInRules {
    #[schema(value_type = RequireTwoFactor)]
    require_two_factor: String,
    #[schema(schema_with = invite_days_schema)]
    invite_days: i64,
}

fn invite_days_schema() -> Object {
    ObjectBuilder::new()
        .schema_type(Type::Integer)
        .enum_values(Some(INVITE_DAYS))
        .build()
}

async fn begin(state: &AppState) -> Result<Transaction<'static, Postgres>, Problem> {
    Ok(state.db.begin().await.map_err(DbError::from)?)
}

async fn commit(tx: Transaction<'static, Postgres>) -> Result<(), Problem> {
    Ok(tx.commit().await.map_err(DbError::from)?)
}

async fn locked(
    tx: &mut Transaction<'static, Postgres>,
    id: Uuid,
) -> Result<users::Locked, Problem> {
    users::lock(tx, id).await?.ok_or_else(Problem::not_found)
}

/// Locks every admin, then the person. Refuses when `takes_admin` would leave none, also
/// against another request that does the same.
async fn lock_for_change(
    tx: &mut Transaction<'static, Postgres>,
    actor_id: Uuid,
    id: Uuid,
    takes_admin: impl Fn(bool) -> bool,
) -> Result<users::Locked, Problem> {
    let admins = users::lock_admins(tx).await?;
    let account = locked(tx, id).await?;
    if takes_admin(account.user.is_admin) && admins == [id] {
        return Err(Problem::new(
            ErrorCode::LastAdmin,
            "The panel needs at least one admin.",
        ));
    }
    // Whoever asks may have lost the role while waiting for the locks.
    if !admins.contains(&actor_id) {
        return Err(Problem::not_found());
    }
    Ok(account)
}

/// List people.
#[utoipa::path(get, path = "/admin/users", tag = "users",
    params(UserFilter, super::page::PageParams),
    responses((status = 200, body = CountedPage<UserEntry>),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json")
    ))]
async fn list_users(
    State(state): State<AppState>,
    _: AdminSession,
    page: PageRequest,
    filter: Result<Query<UserFilter>, QueryRejection>,
) -> Result<Json<CountedPage<UserEntry>>, Problem> {
    let Ok(Query(filter)) = filter else {
        return Err(Problem::new(
            ErrorCode::BadRequest,
            "The query is not in the expected format.",
        ));
    };
    let mut errors = Vec::new();
    let is_admin = match filter.role.as_deref() {
        None | Some("") => None,
        Some("admin") => Some(true),
        Some("user") => Some(false),
        Some(_) => {
            errors.push(wrong("role", "Use admin or user."));
            None
        }
    };
    let text = filter.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    if text.is_some_and(|q| q.chars().count() > MAX_SEARCH_CHARS || q.contains('\0')) {
        errors.push(wrong("q", "Search for a part of a name or email address."));
    }
    if !errors.is_empty() {
        return Err(Problem::validation(errors));
    }
    let filter = users::Filter {
        id: None,
        is_admin,
        text,
        before: page.before,
    };
    let rows = users::entries(&state.db, &filter, page.rows()).await?;
    let total = users::count(&state.db, &filter, COUNTED_UP_TO).await?;
    let page = page.page(rows, |entry| entry.user.id);
    Ok(Json(CountedPage {
        items: page.items,
        next_cursor: page.next_cursor,
        total,
    }))
}

/// Make someone an admin or a user again, or correct their address.
#[utoipa::path(patch, path = "/admin/users/{id}", tag = "users", params(("id" = Uuid, Path)), request_body = UpdateUser,
    responses((status = 200, body = UserEntry),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The panel needs at least one admin, or the address is in use", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json")
    ))]
async fn update_user(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    Id(id): Id,
    ApiJson(request): ApiJson<UpdateUser>,
) -> Result<Json<UserEntry>, Problem> {
    let email = request.email.as_deref().map(str::trim);
    if request.is_admin.is_none() && email.is_none() {
        return Err(Problem::validation(vec![wrong(
            "email",
            "Give an address or a role.",
        )]));
    }
    if email.is_some_and(|email| admin::check_email(email).is_err()) {
        return Err(Problem::validation(vec![wrong(
            "email",
            "Enter an email address.",
        )]));
    }
    let mut tx = begin(&state).await?;
    let account = lock_for_change(&mut tx, admin.user.id, id, |was| {
        was && request.is_admin == Some(false)
    })
    .await?;
    let is_admin = request.is_admin.unwrap_or(account.user.is_admin);
    if account.user.is_admin != is_admin {
        users::set_admin(&mut tx, id, is_admin).await?;
        // Someone who must use two-factor from now on is asked at once, and someone who no
        // longer must is not asked any more.
        if account.totp_secret.is_none() {
            let must = rules::get(&mut *tx)
                .await?
                .require_two_factor
                .applies_to(is_admin);
            if must == is_admin {
                sessions::set_two_factor_setup_required(&mut tx, id, must).await?;
            }
        }
        let about = record::user(id, &account.user.username);
        let details = json!({ "is_admin": is_admin });
        record::admin(&mut tx, &admin.actor, "user.update", Some(about), details).await?;
    }
    let email = email.filter(|email| *email != account.user.email);
    if let Some(email) = email {
        users::set_email(&mut tx, id, email, false)
            .await
            .map_err(|error| match error {
                users::CreateUserError::EmailTaken => {
                    Problem::new(ErrorCode::Conflict, "Another account has this address.")
                }
                users::CreateUserError::UsernameTaken => Problem::internal(&error),
                users::CreateUserError::Db(error) => error.into(),
            })?;
        links::delete_resets(&mut tx, id).await?;
        links::delete_confirmation(&mut tx, id).await?;
        let about = record::user(id, &account.user.username);
        record::admin(&mut tx, &admin.actor, "user.email", Some(about), json!({})).await?;
    }
    let filter = users::Filter {
        id: Some(id),
        ..Default::default()
    };
    let entry = users::entries(&mut *tx, &filter, 1)
        .await?
        .pop()
        .ok_or_else(Problem::not_found)?;
    commit(tx).await?;
    if email.is_some_and(|new| new.to_lowercase() != account.user.email.to_lowercase())
        && account.email_confirmed
    {
        tell_old_address(&state, &account.user.email, &account.user.username).await;
    }
    Ok(Json(entry))
}

/// Delete an account.
#[utoipa::path(delete, path = "/admin/users/{id}", tag = "users", params(("id" = Uuid, Path)),
    responses((status = 204),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The last admin, or someone who still owns servers", body = Problem, content_type = "application/problem+json")
    ))]
async fn delete_user(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    let mut tx = begin(&state).await?;
    let account = lock_for_change(&mut tx, admin.user.id, id, |was| was).await?;
    // Before the deletion, which takes the admin's own session along when it is their account.
    let about = record::user(id, &account.user.username);
    record::admin(&mut tx, &admin.actor, "user.delete", Some(about), json!({})).await?;
    users::delete(&mut tx, id)
        .await
        .map_err(|error| match error {
            users::DeleteUserError::OwnsServers => Problem::new(
                ErrorCode::UserInUse,
                "This person still owns servers. Delete them first.",
            ),
            users::DeleteUserError::HasStorage => Problem::new(
                ErrorCode::UserInUse,
                "This person still has backup storage. They have to delete it first.",
            ),
            users::DeleteUserError::HasTokens => Problem::new(
                ErrorCode::UserInUse,
                "This person still has Cloudflare tokens. They have to delete them first.",
            ),
            users::DeleteUserError::Db(error) => error.into(),
        })?;
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A link under the public address. The part after `#` never reaches a server.
fn link(state: &AppState, page: &str, token: &str) -> String {
    format!("{}/{page}#{token}", state.config.origin())
}

fn now() -> OffsetDateTime {
    // To the microsecond, which is all PostgreSQL keeps.
    OffsetDateTime::now_utc().truncate_to_microsecond()
}

/// Make a link that sets a new password. An earlier one stops working.
#[utoipa::path(post, path = "/admin/users/{id}/password-reset", tag = "users", params(("id" = Uuid, Path)),
    request_body = Option<SendLink>,
    responses((status = 201, body = Link),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Email is not set up, or the address cannot be used", body = Problem, content_type = "application/problem+json")
    ))]
async fn create_reset(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    Id(id): Id,
    body: Request,
) -> Result<(StatusCode, Json<Link>), Problem> {
    // The body may be null, or left out altogether.
    let send = if body.headers().contains_key(header::CONTENT_TYPE) {
        ApiJson::<Option<SendLink>>::from_request(body, &state)
            .await?
            .0
            .is_some_and(|link| link.send)
    } else {
        false
    };
    let place = if send {
        Some(email::reserve(&state).await?)
    } else {
        None
    };
    let token = secrets::token().map_err(|e| Problem::internal(&e))?;
    let expires_at = now() + RESET_LASTS;
    let mut tx = begin(&state).await?;
    let account = locked(&mut tx, id).await?;
    links::put_reset(&mut tx, id, &Sha256::digest(&token), expires_at, true).await?;
    let about = record::user(id, &account.user.username);
    record::admin(
        &mut tx,
        &admin.actor,
        "user.reset_link",
        Some(about),
        json!({}),
    )
    .await?;
    let url = link(&state, "reset-password", &token);
    let letter = match &place {
        Some(_) => {
            let to = email::address(&account.user.email).ok_or_else(|| {
                Problem::new(
                    ErrorCode::Conflict,
                    "This account's address cannot be used in an email.",
                )
            })?;
            let username = &account.user.username;
            Some(Letter::password_reset(to, username, url.clone(), "one day"))
        }
        None => None,
    };
    commit(tx).await?;
    let mut shown = Some(url);
    if let Some((place, letter)) = place.zip(letter) {
        email::post(&state, place, letter);
        shown = None;
    }
    let link = Link {
        url: shown,
        expires_at,
    };
    Ok((StatusCode::CREATED, Json(link)))
}

/// Remove someone's two-factor sign-in, which ends their sessions.
#[utoipa::path(delete, path = "/admin/users/{id}/two-factor", tag = "users", params(("id" = Uuid, Path)),
    responses((status = 204),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json")
    ))]
async fn remove_two_factor(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    let mut tx = begin(&state).await?;
    let account = locked(&mut tx, id).await?;
    let on = account.totp_secret.is_some();
    if on || account.pending.is_some() {
        two_factor::remove(&mut tx, id).await?;
    }
    // Only turning it off ends sessions and is recorded; a setup under way is just dropped.
    if on {
        let about = record::user(id, &account.user.username);
        record::admin(
            &mut tx,
            &admin.actor,
            "user.two_factor_remove",
            Some(about),
            json!({}),
        )
        .await?;
        sessions::delete_of(&mut tx, id, None).await?;
    }
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// End all of someone's sessions, revoke their API keys and delete their SFTP passwords and SSH
/// keys.
#[utoipa::path(delete, path = "/admin/users/{id}/sessions", tag = "users", params(("id" = Uuid, Path)),
    responses((status = 204),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json")
    ))]
async fn end_sessions(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    let mut tx = begin(&state).await?;
    let account = locked(&mut tx, id).await?;
    let signed_in = sessions::delete_of(&mut tx, id, None).await?;
    let had_keys = api_keys::delete_of(&mut tx, id).await?;
    let had_sftp = sftp::delete_passwords_of(&mut tx, id).await?;
    let had_ssh = ssh_keys::delete_of(&mut tx, id).await?;
    if signed_in || had_keys || had_sftp || had_ssh {
        let about = record::user(id, &account.user.username);
        record::admin(
            &mut tx,
            &admin.actor,
            "user.sessions_end",
            Some(about),
            json!({}),
        )
        .await?;
    }
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// List the invites that still work.
#[utoipa::path(get, path = "/admin/invites", tag = "users",
    responses((status = 200, body = Vec<Invite>),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json")
    ))]
async fn list_invites(
    State(state): State<AppState>,
    _: AdminSession,
) -> Result<Json<Vec<Invite>>, Problem> {
    Ok(Json(
        links::invites(&state.db, OffsetDateTime::now_utc()).await?,
    ))
}

/// Invite someone. The link is shown only in this answer.
#[utoipa::path(post, path = "/admin/invites", tag = "users", request_body = CreateInvite,
    responses((status = 201, body = InviteCreated),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The address has an account already, or email is not set up", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json")
    ))]
async fn create_invite(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    ApiJson(request): ApiJson<CreateInvite>,
) -> Result<(StatusCode, Json<InviteCreated>), Problem> {
    let email = request.email.trim();
    let bad_address = || Problem::validation(vec![wrong("email", "Enter an email address.")]);
    if admin::check_email(email).is_err() {
        return Err(bad_address());
    }
    let send = if request.send {
        let to = email::address(email).ok_or_else(bad_address)?;
        Some((email::reserve(&state).await?, to))
    } else {
        None
    };
    let token = secrets::token().map_err(|e| Problem::internal(&e))?;
    let created_at = now();
    let mut tx = begin(&state).await?;
    let days = rules::get(&mut *tx).await?.invite_days;
    if users::email_has_account(&mut tx, email).await? {
        return Err(Problem::new(
            ErrorCode::Conflict,
            "Someone with this address already has an account.",
        ));
    }
    let invite = Invite {
        id: Uuid::now_v7(),
        email: email.to_owned(),
        is_admin: request.is_admin,
        created_at,
        expires_at: created_at + Duration::days(days.into()),
    };
    let hash = Sha256::digest(&token);
    links::put_invite(&mut tx, &invite, &hash, admin.user.id, send.is_some()).await?;
    let about = record::target(TargetKind::Invite, Some(invite.id), Some(email));
    let details = json!({ "is_admin": invite.is_admin });
    record::admin(&mut tx, &admin.actor, "user.invite", Some(about), details).await?;
    commit(tx).await?;
    let url = link(&state, "invite", &token);
    let url = match send {
        Some((place, to)) => {
            email::post(&state, place, Letter::invite(to, url));
            None
        }
        None => Some(url),
    };
    let link = Link {
        url,
        expires_at: invite.expires_at,
    };
    Ok((StatusCode::CREATED, Json(InviteCreated { invite, link })))
}

/// Withdraw an invite.
#[utoipa::path(delete, path = "/admin/invites/{id}", tag = "users", params(("id" = Uuid, Path)),
    responses((status = 204),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json")
    ))]
async fn withdraw_invite(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    let mut tx = begin(&state).await?;
    let email = links::delete_invite(&mut tx, id, OffsetDateTime::now_utc())
        .await?
        .ok_or_else(Problem::not_found)?;
    let about = record::target(TargetKind::Invite, Some(id), Some(&email));
    record::admin(
        &mut tx,
        &admin.actor,
        "user.invite_withdraw",
        Some(about),
        json!({}),
    )
    .await?;
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Get the sign-in rules.
#[utoipa::path(get, path = "/admin/sign-in-rules", tag = "users",
    responses((status = 200, body = SignInRules),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_rules(
    State(state): State<AppState>,
    _: AdminSession,
) -> Result<Json<SignInRules>, Problem> {
    Ok(Json(rules::get(&state.db).await?))
}

/// Change the sign-in rules.
#[utoipa::path(put, path = "/admin/sign-in-rules", tag = "users", request_body = UpdateSignInRules,
    responses((status = 200, body = SignInRules),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json")
    ))]
async fn set_rules(
    State(state): State<AppState>,
    AdminSession(admin): AdminSession,
    ApiJson(request): ApiJson<UpdateSignInRules>,
) -> Result<Json<SignInRules>, Problem> {
    let mut errors = Vec::new();
    let require = match request.require_two_factor.as_str() {
        "nobody" => Some(RequireTwoFactor::Nobody),
        "admins" => Some(RequireTwoFactor::Admins),
        "everyone" => Some(RequireTwoFactor::Everyone),
        _ => None,
    };
    if require.is_none() {
        errors.push(wrong(
            "require_two_factor",
            "Use nobody, admins or everyone.",
        ));
    }
    let days = i16::try_from(request.invite_days)
        .ok()
        .filter(|days| INVITE_DAYS.contains(days));
    if days.is_none() {
        errors.push(wrong("invite_days", "Use 1, 3 or 7."));
    }
    let (Some(require_two_factor), Some(invite_days)) = (require, days) else {
        return Err(Problem::validation(errors));
    };
    let new = SignInRules {
        require_two_factor,
        invite_days,
    };
    let mut tx = begin(&state).await?;
    if rules::set(&mut *tx, new).await? {
        let about = record::target(TargetKind::Settings, None, None);
        record::admin(
            &mut tx,
            &admin.actor,
            "settings.sign_in",
            Some(about),
            json!(new),
        )
        .await?;
    }
    commit(tx).await?;
    Ok(Json(new))
}
