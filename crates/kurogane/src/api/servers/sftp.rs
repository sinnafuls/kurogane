//! How the caller reaches a server's files over SFTP. Behaviour is specified in
//! `docs/api/files.md`.

use std::time::Instant;

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{
    Permission,
    files::{SftpDetails, SftpPassword},
};
use kurogane_db::{nodes, sftp};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{Id, load_for};
use crate::{AppState, Problem, auth::CurrentUser};

const PASSWORD_CHARS: usize = 32;
const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(sftp_details))
        .routes(routes!(create_sftp_password, delete_sftp_password))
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
    CurrentUser { user, .. }: CurrentUser,
    Id(id): Id,
) -> Result<Json<SftpDetails>, Problem> {
    let (row, _) = load_for(&state, &user, id, Permission::FilesSftp).await?;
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
    CurrentUser { user, .. }: CurrentUser,
    Id(id): Id,
) -> Result<(StatusCode, Json<SftpPassword>), Problem> {
    let (row, _) = load_for(&state, &user, id, Permission::FilesSftp).await?;
    state
        .sftp_made
        .take(user.id, Instant::now())
        .map_err(Problem::rate_limited)?;
    let password = new_password().map_err(|e| Problem::internal(&e))?;
    let hash = state
        .sftp_passwords
        .hash(password.clone())
        .await
        .map_err(|e| Problem::internal(&e))?;
    sftp::set_password(&state.db, Uuid::now_v7(), row.id, user.id, &hash).await?;
    Ok((StatusCode::CREATED, Json(SftpPassword { password })))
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
    CurrentUser { user, .. }: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    let (row, _) = load_for(&state, &user, id, Permission::FilesSftp).await?;
    sftp::delete_password(&state.db, row.id, user.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::{new_password, sftp_username};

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
