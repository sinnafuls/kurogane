//! How the caller reaches a server's files over SFTP. Behaviour is specified in
//! `docs/api/files.md`.

use std::time::Instant;

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{
    ErrorCode, FieldError, Permission, User,
    account::ActivityArea,
    files::{SetSftpPassword, SftpDetails, SftpPassword},
};
use kurogane_db::{
    audit::{Actor, Note},
    nodes,
    servers::ServerRow,
    sftp::{self, Stored},
    users,
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, forbidden, load_for};
use crate::{
    AppState, Problem,
    auth::{Caller, CurrentUser, SessionUser},
    extract::ApiJson,
};

const PASSWORD_CHARS: usize = 32;
const MIN_CHOSEN: usize = 12;
/// The daemon turns away anything longer.
const MAX_CHOSEN: usize = 128;
const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(sftp_details))
        .routes(routes!(
            create_sftp_password,
            set_sftp_password,
            delete_sftp_password
        ))
}

/// Letters and digits, each as likely as any other.
fn new_password() -> Result<String, getrandom::Error> {
    // The bytes above the last whole multiple of the alphabet would favour its start.
    let limit = 256 - 256 % ALPHABET.len();
    let mut password = String::with_capacity(PASSWORD_CHARS);
    let mut bytes = [0; 2 * PASSWORD_CHARS];
    while password.len() < PASSWORD_CHARS {
        getrandom::fill(&mut bytes)?;
        password.extend(
            bytes
                .iter()
                .map(|byte| usize::from(*byte))
                .filter(|byte| *byte < limit)
                .map(|byte| char::from(ALPHABET[byte % ALPHABET.len()]))
                .take(PASSWORD_CHARS - password.len()),
        );
    }
    Ok(password)
}

/// What is wrong with a password that someone chose. Only printable ASCII, because SFTP
/// programs do not agree on how to send the rest.
fn check_chosen(password: &str) -> Result<(), Problem> {
    let message = if !password.chars().all(|c| matches!(c, ' '..='~')) {
        "Use only unaccented letters, digits, spaces and common symbols.".to_owned()
    } else if password.len() < MIN_CHOSEN {
        format!("Use at least {MIN_CHOSEN} characters.")
    } else if password.len() > MAX_CHOSEN {
        format!("Use at most {MAX_CHOSEN} characters.")
    } else {
        return Ok(());
    };
    Err(refused(message))
}

fn refused(message: String) -> Problem {
    Problem::validation(vec![FieldError {
        field: "password".to_owned(),
        message,
    }])
}

fn note(actor: &Actor, action: &'static str, row: &ServerRow) -> Note {
    let area = Some(ActivityArea::Files);
    Note::server(actor, action, area, row.id, &row.name)
}

/// Hashes and stores the caller's password for the server.
async fn store(
    state: &AppState,
    user: &User,
    session_id: Uuid,
    actor: &Actor,
    row: &ServerRow,
    password: String,
) -> Result<(), Problem> {
    let hash = state
        .sftp_passwords
        .hash(password)
        .await
        .map_err(|e| Problem::internal(&e))?;
    let note = note(actor, "sftp.password", row);
    let id = Uuid::now_v7();
    match sftp::set_password(&state.db, id, row.id, user.id, session_id, &hash, &note).await? {
        Stored::Done => Ok(()),
        Stored::SessionGone => Err(Problem::new(
            ErrorCode::Unauthenticated,
            "Sign in to continue.",
        )),
        Stored::NotTheirs => Err(forbidden()),
    }
}

/// The username, a dot, and the last 12 hex digits of the server's ID.
fn sftp_username(username: &str, server_id: Uuid) -> String {
    let id = server_id.simple().to_string();
    format!("{username}.{}", &id[id.len() - 12..])
}

/// Get where to connect over SFTP, and as whom.
#[utoipa::path(
    get,
    path = "/servers/{id}/sftp",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 200, description = "How to connect", body = SftpDetails),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn sftp_details(
    State(state): State<AppState>,
    CurrentUser { caller, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<SftpDetails>, Problem> {
    let (row, _) = load_for(&state, &caller, id, Permission::FilesSftp).await?;
    let user = users::find(&state.db, caller.id())
        .await?
        .ok_or_else(Problem::not_found)?;
    let (host, listening) = nodes::sftp(&state.db, row.node_id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let (port, host_key_fingerprint) = listening.map(|sftp| (sftp.port, sftp.host_key)).unzip();
    Ok(Json(SftpDetails {
        host,
        port,
        username: sftp_username(&user.username, row.id),
        host_key_fingerprint,
        password_created_at: sftp::password_created_at(&state.db, row.id, user.id).await?,
    }))
}

/// Make a new SFTP password, which replaces the one before. It is shown once.
#[utoipa::path(
    post,
    path = "/servers/{id}/sftp/password",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 201, description = "The new password", body = SftpPassword),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many passwords made", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn create_sftp_password(
    State(state): State<AppState>,
    SessionUser {
        user,
        actor,
        session_id,
        ..
    }: SessionUser,
    Id(id): Id,
) -> Result<(StatusCode, Json<SftpPassword>), Problem> {
    let (row, _) = load_for(&state, &Caller::person(&user), id, Permission::FilesSftp).await?;
    state
        .sftp_made
        .take(user.id, Instant::now())
        .map_err(Problem::rate_limited)?;
    let password = new_password().map_err(|e| Problem::internal(&e))?;
    store(&state, &user, session_id, &actor, &row, password.clone()).await?;
    Ok((StatusCode::CREATED, Json(SftpPassword { password })))
}

/// Choose the SFTP password, which replaces the one before.
#[utoipa::path(
    put,
    path = "/servers/{id}/sftp/password",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server")),
    request_body = SetSftpPassword,
    responses(
        (status = 204, description = "The password is set"),
        (status = 400, description = "Not the expected JSON", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body took too long", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Not a password to use here", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many passwords made", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn set_sftp_password(
    State(state): State<AppState>,
    SessionUser {
        user,
        actor,
        session_id,
        ..
    }: SessionUser,
    Id(id): Id,
    ApiJson(SetSftpPassword { password }): ApiJson<SetSftpPassword>,
) -> Result<StatusCode, Problem> {
    let (row, _) = load_for(&state, &Caller::person(&user), id, Permission::FilesSftp).await?;
    check_chosen(&password)?;
    // Before the account's password is compared, so that it cannot be guessed at here.
    state
        .sftp_made
        .take(user.id, Instant::now())
        .map_err(Problem::rate_limited)?;
    let own = users::password_hash(&state.db, user.id).await?;
    let same = state
        .sftp_passwords
        .verify(password.clone(), own)
        .await
        .map_err(|e| Problem::internal(&e))?;
    if same {
        return Err(refused(
            "Choose another password than the one of your account.".to_owned(),
        ));
    }
    store(&state, &user, session_id, &actor, &row, password).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Delete the SFTP password. Succeeds when there is none.
#[utoipa::path(
    delete,
    path = "/servers/{id}/sftp/password",
    tag = "files",
    params(("id" = Uuid, Path, description = "The server")),
    responses(
        (status = 204, description = "There is no password now"),
        (status = 401, description = "Not signed in", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Not allowed, or from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "No such server, or not yours to see", body = Problem, content_type = "application/problem+json"),
    )
)]
async fn delete_sftp_password(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    let (row, _) = load_for(&state, &Caller::person(&user), id, Permission::FilesSftp).await?;
    let note = note(&actor, "sftp.password_delete", &row);
    sftp::delete_password(&state.db, row.id, user.id, &note).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::{check_chosen, new_password, sftp_username};

    #[test]
    fn a_chosen_password_is_12_to_128_printable_ascii_characters() {
        for good in ["a".repeat(12), "~".repeat(128), " spaces  kept ".to_owned()] {
            assert!(check_chosen(&good).is_ok(), "{good:?}");
        }
        for bad in [
            String::new(),
            "a".repeat(11),
            "a".repeat(129),
            "twelve chars\n".to_owned(),
            "twelve\0 chars".to_owned(),
            "twelve ch\u{e0}rs".to_owned(),
        ] {
            assert!(check_chosen(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn passwords_are_32_letters_and_digits_and_not_repeated() {
        let [one, two] = [(); 2].map(|()| new_password().expect("random numbers"));
        for password in [&one, &two] {
            assert_eq!(password.len(), 32);
            assert!(password.bytes().all(|b| b.is_ascii_alphanumeric()));
        }
        assert_ne!(one, two);
        let id = Uuid::from_u128(0x0190_0000_0000_7000_8000_0123_4567_89ab);
        assert_eq!(sftp_username("a.b", id), "a.b.0123456789ab");
    }
}
