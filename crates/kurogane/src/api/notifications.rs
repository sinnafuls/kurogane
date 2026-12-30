//! Notification targets: the panel's own, for admins, and each person's. As
//! `docs/api/notifications.md` describes them.
//!
//! `owner` is None for the panel's own. A target of another owner is not there, for anyone.

use std::time::Instant;

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{
    ErrorCode, FieldError,
    account::TargetKind,
    notifications::{
        Channel, CreateNotificationTarget, Event, Message, NotificationTarget, NotificationTest,
        UpdateNotificationTarget,
    },
};
use kurogane_db::{
    audit::{Actor, Note},
    email as mail_db,
    notifications::{self as db, TargetRow},
};
use time::OffsetDateTime;
use url::Url;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::servers::Id;
use crate::{
    AppState, Problem,
    auth::{AdminUser, SessionUser},
    email,
    extract::ApiJson,
    notifications::send,
    supervisor,
};

/// How many the panel, and a person, may have.
const PANEL_MOST: i64 = 20;
const OWN_MOST: i64 = 10;
const MAX_ADDRESS_BYTES: usize = 2048;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_targets, create_target))
        .routes(routes!(update_target, delete_target))
        .routes(routes!(test_target))
        .routes(routes!(list_own_targets, create_own_target))
        .routes(routes!(update_own_target, delete_own_target))
        .routes(routes!(test_own_target))
}

fn wrong(field: &str, message: impl Into<String>) -> FieldError {
    FieldError {
        field: field.to_owned(),
        message: message.into(),
    }
}

async fn view(state: &AppState, row: TargetRow) -> Result<NotificationTarget, Problem> {
    let channel = Channel::parse(&row.channel)
        .ok_or_else(|| Problem::internal(&anyhow::anyhow!("a target of an unknown channel")))?;
    let mut hint = row.address_hint;
    // It goes wherever the account's address is now.
    if let (Channel::Email, Some(owner)) = (channel, row.owner_id)
        && let Some((address, _)) = db::mailbox(&state.db, owner).await?
    {
        hint = address;
    }
    Ok(NotificationTarget {
        id: row.id,
        name: row.name,
        channel,
        address_hint: hint,
        events: row
            .events
            .iter()
            .filter_map(|event| Event::parse(event))
            .collect(),
        enabled: row.enabled,
        last_sent_at: row.last_sent_at,
        problem: row.problem,
        secret: None,
    })
}

fn discord_address(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let host = host
        .strip_prefix("ptb.")
        .or_else(|| host.strip_prefix("canary."))
        .unwrap_or(host);
    let path = url.path();
    let rest = path
        .strip_prefix("/api/webhooks/")
        .or_else(|| path.strip_prefix("/api/v10/webhooks/"));
    let sound = |(id, token): (&str, &str)| {
        !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_digit())
            && !token.is_empty()
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    };
    matches!(host, "discord.com" | "discordapp.com")
        && url.port().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && rest
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(sound)
}

/// An address as it is stored, and what is shown of it.
fn parse_address(channel: Channel, text: &str) -> Result<(String, String), &'static str> {
    if channel == Channel::Email {
        let address = email::address(text).ok_or("Enter an email address.")?;
        return Ok((address.to_string(), address.to_string()));
    }
    let say = if channel == Channel::Discord {
        "Enter a Discord webhook address: https://discord.com/api/webhooks/\u{2026}"
    } else {
        "Enter an https address without a user name or password."
    };
    let url = Url::parse(text).ok().filter(|url| {
        text.len() <= MAX_ADDRESS_BYTES
            && url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && (channel != Channel::Discord || discord_address(url))
    });
    let url = url.ok_or(say)?;
    let host = url.host_str().ok_or(say)?;
    let address = url.as_str();
    let last: String = address
        .chars()
        .skip(address.chars().count().saturating_sub(4))
        .collect();
    Ok((address.to_owned(), format!("{host} \u{2026}{last}")))
}

fn seal(state: &AppState, id: Uuid, text: &str) -> Result<Vec<u8>, Problem> {
    state
        .secret_key()
        .and_then(|key| key.seal(id, text.as_bytes()))
        .map_err(|e| Problem::internal(&e))
}

/// The name as it is stored, and the events once each.
fn checked(
    owner: Option<Uuid>,
    name: &str,
    events: &[Event],
    errors: &mut Vec<FieldError>,
) -> (String, Vec<String>) {
    let name = name.trim().to_owned();
    let visible = |c: char| !c.is_control() && !supervisor::unseen(c);
    if !(1..=64).contains(&name.chars().count()) || !name.chars().all(visible) {
        errors.push(wrong("name", "Use 1 to 64 visible characters."));
    }
    let mut named: Vec<String> = events.iter().map(|e| e.as_str().to_owned()).collect();
    named.sort_unstable();
    named.dedup();
    if named.is_empty() {
        errors.push(wrong("events", "Choose at least one."));
    } else if owner.is_some() && events.contains(&Event::NodeOffline) {
        errors.push(wrong(
            "events",
            "Only the panel's notifications hear about nodes.",
        ));
    }
    (name, named)
}

fn note(actor: &Actor, action: &'static str, row: &TargetRow) -> Note {
    let kind = TargetKind::NotificationTarget;
    Note::admin(actor, action, kind, row.id, row.name.clone()).with("channel", row.channel.clone())
}

async fn find(state: &AppState, owner: Option<Uuid>, id: Uuid) -> Result<TargetRow, Problem> {
    db::target(&state.db, id)
        .await?
        .filter(|row| row.owner_id == owner)
        .ok_or_else(Problem::not_found)
}

async fn list(
    state: &AppState,
    owner: Option<Uuid>,
) -> Result<Json<Vec<NotificationTarget>>, Problem> {
    let mut targets = Vec::new();
    for row in db::targets(&state.db, owner).await? {
        targets.push(view(state, row).await?);
    }
    Ok(Json(targets))
}

async fn create(
    state: &AppState,
    owner: Option<Uuid>,
    actor: &Actor,
    request: CreateNotificationTarget,
) -> Result<(StatusCode, Json<NotificationTarget>), Problem> {
    let mut errors = Vec::new();
    let (name, events) = checked(owner, &request.name, &request.events, &mut errors);
    let id = Uuid::now_v7();
    let channel = request.channel;
    if channel == Channel::Email && !mail_db::is_set_up(&state.db).await? {
        errors.push(wrong("channel", "Sending email is not set up."));
    }
    let mut address = None;
    let mut hint = String::new();
    match (channel, owner, request.address.as_deref()) {
        (Channel::Email, Some(owner), given) => {
            if given.is_some() {
                errors.push(wrong("address", "Mail goes to your account's address."));
            }
            match db::mailbox(&state.db, owner).await? {
                Some((own, true)) => hint = own,
                _ => errors.push(wrong("address", "Confirm your account's address first.")),
            }
        }
        (_, _, given) => match parse_address(channel, given.unwrap_or_default()) {
            Ok((stored, shown)) => {
                address = Some(stored);
                hint = shown;
            }
            Err(message) => errors.push(wrong("address", message)),
        },
    }
    if !errors.is_empty() {
        return Err(Problem::validation(errors));
    }
    let secret = (channel == Channel::Webhook)
        .then(send::new_secret)
        .transpose()
        .map_err(|e| Problem::internal(&e))?;
    let row = TargetRow {
        id,
        owner_id: owner,
        name,
        channel: channel.as_str().to_owned(),
        address: address.map(|text| seal(state, id, &text)).transpose()?,
        address_hint: hint,
        secret: secret
            .as_deref()
            .map(|text| seal(state, id, text))
            .transpose()?,
        events,
        enabled: request.enabled,
        last_sent_at: None,
        problem: None,
    };
    let most = if owner.is_some() {
        OWN_MOST
    } else {
        PANEL_MOST
    };
    let note = note(actor, "notification.create", &row);
    if !db::add(&state.db, &row, most, &note).await? {
        return Err(Problem::new(
            ErrorCode::Conflict,
            format!("There are {most} already. Delete one that is not used."),
        ));
    }
    let mut target = view(state, row).await?;
    target.secret = secret;
    Ok((StatusCode::CREATED, Json(target)))
}

async fn update(
    state: &AppState,
    owner: Option<Uuid>,
    actor: &Actor,
    id: Uuid,
    request: UpdateNotificationTarget,
) -> Result<Json<NotificationTarget>, Problem> {
    let mut row = find(state, owner, id).await?;
    let mut errors = Vec::new();
    let events: Vec<Event> = request.events.clone().unwrap_or_else(|| {
        row.events
            .iter()
            .filter_map(|event| Event::parse(event))
            .collect()
    });
    let name = request.name.as_deref().unwrap_or(&row.name);
    let (name, events) = checked(owner, name, &events, &mut errors);
    let channel = Channel::parse(&row.channel);
    if request.channel.is_some() && request.channel != channel {
        errors.push(wrong("channel", "It cannot be changed. Make a new one."));
    }
    let mut secret = None;
    if let (Some(text), Some(channel)) = (request.address.as_deref(), channel) {
        if channel == Channel::Email && owner.is_some() {
            errors.push(wrong("address", "Mail goes to your account's address."));
        } else {
            match parse_address(channel, text) {
                Ok((stored, shown)) => {
                    row.address = Some(seal(state, id, &stored)?);
                    row.address_hint = shown;
                    // The old one was lost with the key.
                    if channel == Channel::Webhook && row.secret.is_none() {
                        let made = send::new_secret().map_err(|e| Problem::internal(&e))?;
                        row.secret = Some(seal(state, id, &made)?);
                        secret = Some(made);
                    }
                }
                Err(message) => errors.push(wrong("address", message)),
            }
        }
    }
    if !errors.is_empty() {
        return Err(Problem::validation(errors));
    }
    row.name = name;
    row.events = events;
    row.enabled = request.enabled.unwrap_or(row.enabled);
    row.problem = None;
    let note = note(actor, "notification.update", &row);
    if !db::update(&state.db, &row, &note).await? {
        return Err(Problem::not_found());
    }
    let mut target = view(state, row).await?;
    target.secret = secret;
    Ok(Json(target))
}

async fn delete(
    state: &AppState,
    owner: Option<Uuid>,
    actor: &Actor,
    id: Uuid,
) -> Result<StatusCode, Problem> {
    let row = find(state, owner, id).await?;
    let note = note(actor, "notification.delete", &row);
    if db::delete(&state.db, id, &note).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Problem::not_found())
    }
}

async fn test(
    state: &AppState,
    owner: Option<Uuid>,
    user: Uuid,
    id: Uuid,
) -> Result<Json<NotificationTest>, Problem> {
    let row = find(state, owner, id).await?;
    state
        .notifications
        .tests
        .take(user, Instant::now())
        .map_err(Problem::rate_limited)?;
    let message = Message {
        id: Uuid::now_v7(),
        event: "notification.test".to_owned(),
        at: OffsetDateTime::now_utc().truncate_to_second(),
        subject: None,
        title: "Notifications from your panel work".to_owned(),
        text: "This is the test message that you asked for.".to_owned(),
        url: None,
        of: Vec::new(),
    };
    let problem = match send::send(state, &row, message, None).await {
        Ok(()) => None,
        Err(send::Failure::Later { problem, .. }) => Some(problem),
        Err(send::Failure::Gone(problem)) => {
            db::gone(&state.db, id, &problem).await?;
            Some(problem)
        }
    };
    db::tested(&state.db, id, problem.as_deref()).await?;
    Ok(Json(NotificationTest {
        ok: problem.is_none(),
        problem,
    }))
}
/// List the panel's notification targets.
#[utoipa::path(
    get,
    path = "/admin/notifications",
    tag = "system",
    responses(
        (status = 200, description = "The targets, by name", body = Vec<NotificationTarget>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_targets(
    State(state): State<AppState>,
    _: AdminUser,
) -> Result<Json<Vec<NotificationTarget>>, Problem> {
    list(&state, None).await
}

/// Add the panel's notification target.
#[utoipa::path(
    post,
    path = "/admin/notifications",
    tag = "system",
    request_body = CreateNotificationTarget,
    responses(
        (status = 201, description = "Added. A webhook's secret is only here", body = NotificationTarget),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`: there are as many as there may be", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create_target(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    ApiJson(request): ApiJson<CreateNotificationTarget>,
) -> Result<(StatusCode, Json<NotificationTarget>), Problem> {
    create(&state, None, &actor, request).await
}

/// Change the panel's notification target.
#[utoipa::path(
    patch,
    path = "/admin/notifications/{id}",
    tag = "system",
    params(("id" = Uuid, Path, description = "The target")),
    request_body = UpdateNotificationTarget,
    responses(
        (status = 200, description = "The target as it is now", body = NotificationTarget),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such target, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_target(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    Id(id): Id,
    ApiJson(request): ApiJson<UpdateNotificationTarget>,
) -> Result<Json<NotificationTarget>, Problem> {
    update(&state, None, &actor, id, request).await
}

/// Delete the panel's notification target.
#[utoipa::path(
    delete,
    path = "/admin/notifications/{id}",
    tag = "system",
    params(("id" = Uuid, Path, description = "The target")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such target, or not an admin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_target(
    State(state): State<AppState>,
    AdminUser { actor, .. }: AdminUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    delete(&state, None, &actor, id).await
}

/// Send a test message to the panel's notification target.
#[utoipa::path(
    post,
    path = "/admin/notifications/{id}/test",
    tag = "system",
    params(("id" = Uuid, Path, description = "The target")),
    responses(
        (status = 200, description = "Whether it arrived", body = NotificationTest),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "A key limited to some servers, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such target, or not an admin", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn test_target(
    State(state): State<AppState>,
    AdminUser { user, .. }: AdminUser,
    Id(id): Id,
) -> Result<Json<NotificationTest>, Problem> {
    test(&state, None, user.id, id).await
}

/// List your own notification targets.
#[utoipa::path(
    get,
    path = "/account/notifications",
    tag = "account",
    responses(
        (status = 200, description = "The targets, by name", body = Vec<NotificationTarget>),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn list_own_targets(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
) -> Result<Json<Vec<NotificationTarget>>, Problem> {
    list(&state, Some(user.id)).await
}

/// Add your own notification target.
#[utoipa::path(
    post,
    path = "/account/notifications",
    tag = "account",
    request_body = CreateNotificationTarget,
    responses(
        (status = 201, description = "Added. A webhook's secret is only here", body = NotificationTarget),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "`conflict`: there are as many as there may be", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create_own_target(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    ApiJson(request): ApiJson<CreateNotificationTarget>,
) -> Result<(StatusCode, Json<NotificationTarget>), Problem> {
    create(&state, Some(user.id), &actor, request).await
}

/// Change your own notification target.
#[utoipa::path(
    patch,
    path = "/account/notifications/{id}",
    tag = "account",
    params(("id" = Uuid, Path, description = "The target")),
    request_body = UpdateNotificationTarget,
    responses(
        (status = 200, description = "The target as it is now", body = NotificationTarget),
        (status = 400, description = "Malformed body", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such target of yours", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn update_own_target(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    Id(id): Id,
    ApiJson(request): ApiJson<UpdateNotificationTarget>,
) -> Result<Json<NotificationTarget>, Problem> {
    update(&state, Some(user.id), &actor, id, request).await
}

/// Delete your own notification target.
#[utoipa::path(
    delete,
    path = "/account/notifications/{id}",
    tag = "account",
    params(("id" = Uuid, Path, description = "The target")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such target of yours", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_own_target(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    delete(&state, Some(user.id), &actor, id).await
}

/// Send a test message to your own notification target.
#[utoipa::path(
    post,
    path = "/account/notifications/{id}/test",
    tag = "account",
    params(("id" = Uuid, Path, description = "The target")),
    responses(
        (status = 200, description = "Whether it arrived", body = NotificationTest),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such target of yours", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait"))),
    )
)]
async fn test_own_target(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
    Id(id): Id,
) -> Result<Json<NotificationTest>, Problem> {
    test(&state, Some(user.id), user.id, id).await
}

#[cfg(test)]
mod tests {
    use kurogane_core::notifications::Channel;

    use super::parse_address;

    #[test]
    fn only_a_webhook_of_discord_is_a_discord_address() {
        for (address, fine) in [
            ("https://discord.com/api/webhooks/1/a-b_C", true),
            ("https://ptb.discordapp.com/api/v10/webhooks/12/abc", true),
            ("http://discord.com/api/webhooks/1/abc", false),
            ("https://discord.com.evil.test/api/webhooks/1/abc", false),
            ("https://evil.test/api/webhooks/1/abc", false),
            ("https://discord.com/api/webhooks/1/abc/slack", false),
            ("https://discord.com/api/webhooks/x/abc", false),
            ("https://user@discord.com/api/webhooks/1/abc", false),
        ] {
            let parsed = parse_address(Channel::Discord, address);
            assert_eq!(parsed.is_ok(), fine, "{address}");
        }
        let hint = parse_address(Channel::Webhook, "https://hooks.test/in/s3cretTOKEN");
        assert_eq!(hint.expect("fine").1, "hooks.test \u{2026}OKEN");
    }
}
