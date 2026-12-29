//! The public keys someone signs in to SFTP with. Behaviour is specified in `docs/api/email.md`.
//! Only with a session: no API key may do any of this.

use axum::{Json, extract::State, http::StatusCode};
use kurogane_core::{ErrorCode, FieldError};
use kurogane_db::{
    DbError, sessions,
    ssh_keys::{self, SshKey as Row},
};
use serde::{Deserialize, Serialize};
use ssh_key::{Algorithm, EcdsaCurve, HashAlg, PublicKey};
use time::OffsetDateTime;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::{
    account::{hold, hold_with_password, wrong},
    servers::Id,
};
use crate::{AppState, Problem, auth::SessionUser, auth::record, extract::ApiJson, supervisor};

const MAX_KEYS: i64 = 20;
const MAX_NAME_CHARS: usize = 64;
/// Far more than any key that is accepted.
const MAX_KEY_CHARS: usize = 4096;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_ssh_keys, add_ssh_key))
        .routes(routes!(delete_ssh_key))
}

#[derive(Serialize, ToSchema)]
pub struct SshKey {
    id: Uuid,
    name: String,
    /// `SHA256:` and base64, as `ssh-keygen -l` shows it.
    fingerprint: String,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    last_used_at: Option<OffsetDateTime>,
}

impl From<Row> for SshKey {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            name: row.name,
            fingerprint: row.fingerprint,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
        }
    }
}

// No `Debug`: it holds a password.
#[derive(Deserialize, ToSchema)]
pub struct AddSshKey {
    #[schema(max_length = 64)]
    name: String,
    /// One line in the OpenSSH format.
    public_key: String,
    #[schema(format = Password)]
    password: String,
}

/// The key as the SSH protocol carries it, without the comment, and its fingerprint.
fn parse(line: &str) -> Result<(Vec<u8>, String), FieldError> {
    let refused = |message: &str| wrong("public_key", message);
    let line = line.trim();
    if line.starts_with("ssh-rsa ") {
        return Err(refused(
            "RSA keys are not accepted. Use an Ed25519 or ECDSA key.",
        ));
    }
    let unreadable = || refused("Paste one public key in the OpenSSH format.");
    if line.len() > MAX_KEY_CHARS || line.contains(['\r', '\n']) {
        return Err(unreadable());
    }
    let key = PublicKey::from_openssh(line).map_err(|_| unreadable())?;
    if !matches!(
        key.algorithm(),
        Algorithm::Ed25519
            | Algorithm::Ecdsa {
                curve: EcdsaCurve::NistP256 | EcdsaCurve::NistP384
            }
    ) {
        return Err(refused("Use an ssh-ed25519, nistp256 or nistp384 key."));
    }
    let bytes = key.to_bytes().map_err(|_| unreadable())?;
    Ok((bytes, key.fingerprint(HashAlg::Sha256).to_string()))
}

/// List your SSH keys.
#[utoipa::path(get, path = "/account/ssh-keys", tag = "account",
    responses((status = 200, body = Vec<SshKey>),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json")
    ))]
async fn list_ssh_keys(
    State(state): State<AppState>,
    SessionUser { user, .. }: SessionUser,
) -> Result<Json<Vec<SshKey>>, Problem> {
    let keys = ssh_keys::list(&state.db, user.id).await?;
    Ok(Json(keys.into_iter().map(SshKey::from).collect()))
}

/// Add an SSH key, which then signs in to SFTP.
#[utoipa::path(post, path = "/account/ssh-keys", tag = "account", request_body = AddSshKey,
    responses((status = 201, body = SshKey),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 408, description = "The body did not arrive in time", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The key is in use, or there are 20 already", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "The body is too large", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "The body is not sent as JSON", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "A field is not accepted", body = Problem, content_type = "application/problem+json"),
        (status = 429, description = "Too many attempts", body = Problem, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait")))
    ))]
async fn add_ssh_key(
    State(state): State<AppState>,
    SessionUser {
        user,
        actor,
        session_id,
        ..
    }: SessionUser,
    ApiJson(request): ApiJson<AddSshKey>,
) -> Result<(StatusCode, Json<SshKey>), Problem> {
    let mut errors = Vec::new();
    let name = request.name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name
            .chars()
            .any(|c| c.is_control() || supervisor::unseen(c))
    {
        errors.push(wrong("name", "Use 1 to 64 visible characters."));
    }
    let parsed = parse(&request.public_key)
        .map_err(|error| errors.push(error))
        .ok();
    let Some((public_key, fingerprint)) = parsed.filter(|_| errors.is_empty()) else {
        return Err(Problem::validation(errors));
    };
    let key = Row {
        id: Uuid::now_v7(),
        name: name.to_owned(),
        fingerprint,
        // To the microsecond, which is all PostgreSQL keeps.
        created_at: OffsetDateTime::now_utc().truncate_to_microsecond(),
        last_used_at: None,
    };

    let (mut tx, _) = hold_with_password(&state, &user, &actor, request.password).await?;
    // An admin may have ended this session while the password was being checked.
    if !sessions::usable(&mut tx, session_id).await? {
        return Err(Problem::new(
            ErrorCode::Unauthenticated,
            "Sign in to continue.",
        ));
    }
    let conflict = |message: &str| Problem::new(ErrorCode::Conflict, message);
    if ssh_keys::count(&mut tx, user.id).await? >= MAX_KEYS {
        return Err(conflict("You have 20 SSH keys already. Delete one first."));
    }
    if !ssh_keys::insert(&mut tx, user.id, &key, &public_key).await? {
        return Err(conflict("You have added that key already."));
    }
    record::ssh_key(&mut tx, &actor, "ssh_key.create", key.id, &key.name).await?;
    tx.commit().await.map_err(DbError::from)?;
    Ok((StatusCode::CREATED, Json(key.into())))
}

/// Delete an SSH key, which ends what is signed in with it.
#[utoipa::path(delete, path = "/account/ssh-keys/{id}", tag = "account", params(("id" = Uuid, Path)),
    responses((status = 204),
        (status = 401, description = "Not signed in, or the session has ended", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Asked with an API key, two-factor is still to be set up, or the request came from another origin", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "There is nothing here", body = Problem, content_type = "application/problem+json")
    ))]
async fn delete_ssh_key(
    State(state): State<AppState>,
    SessionUser { user, actor, .. }: SessionUser,
    Id(id): Id,
) -> Result<StatusCode, Problem> {
    let (mut tx, _) = hold(&state, user.id).await?;
    let name = ssh_keys::delete(&mut tx, user.id, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    record::ssh_key(&mut tx, &actor, "ssh_key.delete", id, &name).await?;
    tx.commit().await.map_err(DbError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::parse;

    const ED25519: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILM+rvN+ot98qgEN796jTiQfZfG1KaT0PtFDJ/XFSqti";

    #[test]
    fn a_key_is_kept_without_its_comment_and_one_line_at_a_time() {
        let (bare, fingerprint) = parse(ED25519).expect("a key");
        let (commented, _) = parse(&format!(" {ED25519} me@home\n")).expect("a key");
        assert_eq!(bare, commented);
        assert!(fingerprint.starts_with("SHA256:"));
        for bad in [
            "",
            "ssh-ed25519 AAAA",
            "hello",
            &format!("{ED25519}\n{ED25519}"),
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let rsa = parse("ssh-rsa AAAA me").expect_err("refused");
        assert!(rsa.message.contains("RSA"));
    }
}
