//! Invites to one server, by email address. Only the SHA-256 of a link's token reaches this
//! module. Whoever changes a server's invites holds the server, as for its members.

use kurogane_core::{Permission, account::ActivityArea, account::TargetKind};
use serde_json::json;
use sqlx::{PgConnection, Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::{Actor, Note, Target},
};

pub struct MemberInvite {
    pub id: Uuid,
    pub server_id: Uuid,
    pub email: String,
    pub permissions: Vec<Permission>,
    pub created_by: Uuid,
    pub created_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
}

fn from_row(row: &PgRow) -> Result<MemberInvite, sqlx::Error> {
    let names: Vec<String> = row.try_get("permissions")?;
    Ok(MemberInvite {
        id: row.try_get("id")?,
        server_id: row.try_get("server_id")?,
        email: row.try_get("email")?,
        permissions: names
            .iter()
            .filter_map(|name| Permission::parse(name))
            .collect(),
        created_by: row.try_get("created_by")?,
        created_at: row.try_get("created_at")?,
        expires_at: row.try_get("expires_at")?,
    })
}

macro_rules! columns {
    () => {
        "id, server_id, email, permissions, created_by, created_at, expires_at"
    };
}

/// The server's invites that still work, newest first.
pub async fn list(
    pool: &PgPool,
    server_id: Uuid,
    now: OffsetDateTime,
) -> Result<Vec<MemberInvite>, DbError> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM member_invites WHERE server_id = $1 AND expires_at > $2 ORDER BY id DESC"
    ))
    .bind(server_id)
    .bind(now)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(from_row).collect::<Result<_, _>>()?)
}

/// How many invites of the server are open for other addresses than this one.
pub async fn open_beside(
    connection: &mut PgConnection,
    server_id: Uuid,
    email: &str,
    now: OffsetDateTime,
) -> Result<i64, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM member_invites \
         WHERE server_id = $1 AND expires_at > $2 AND lower(email) <> lower($3)",
    )
    .bind(server_id)
    .bind(now)
    .bind(email)
    .fetch_one(connection)
    .await?)
}

/// Stores an invite, replacing one for the same address on the same server.
pub async fn put(
    connection: &mut PgConnection,
    invite: &MemberInvite,
    token_hash: &[u8],
) -> Result<(), DbError> {
    let names: Vec<&str> = invite.permissions.iter().map(|p| p.as_str()).collect();
    sqlx::query(
        "INSERT INTO member_invites \
             (id, server_id, email, permissions, token_hash, created_by, created_at, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (server_id, lower(email)) DO UPDATE \
         SET id = excluded.id, email = excluded.email, permissions = excluded.permissions, \
             token_hash = excluded.token_hash, created_by = excluded.created_by, \
             created_at = excluded.created_at, expires_at = excluded.expires_at",
    )
    .bind(invite.id)
    .bind(invite.server_id)
    .bind(&invite.email)
    .bind(names)
    .bind(token_hash)
    .bind(invite.created_by)
    .bind(invite.created_at)
    .bind(invite.expires_at)
    .execute(connection)
    .await?;
    Ok(())
}

pub async fn find(
    pool: &PgPool,
    token_hash: &[u8],
    now: OffsetDateTime,
) -> Result<Option<MemberInvite>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM member_invites WHERE token_hash = $1 AND expires_at > $2"
    ))
    .bind(token_hash)
    .bind(now)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

/// Spends the invite with this token.
pub async fn take(
    connection: &mut PgConnection,
    token_hash: &[u8],
    now: OffsetDateTime,
) -> Result<Option<MemberInvite>, DbError> {
    let row = sqlx::query(concat!(
        "DELETE FROM member_invites WHERE token_hash = $1 AND expires_at > $2 RETURNING ",
        columns!()
    ))
    .bind(token_hash)
    .bind(now)
    .fetch_optional(connection)
    .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

/// Withdraws an open invite of this server and says which address it was for.
pub async fn delete(
    connection: &mut PgConnection,
    server_id: Uuid,
    id: Uuid,
    now: OffsetDateTime,
) -> Result<Option<String>, DbError> {
    Ok(sqlx::query_scalar(
        "DELETE FROM member_invites WHERE id = $1 AND server_id = $2 AND expires_at > $3 \
         RETURNING email",
    )
    .bind(id)
    .bind(server_id)
    .bind(now)
    .fetch_optional(connection)
    .await?)
}

/// Drops what is open for an address that needs no invite any more.
pub async fn delete_for(
    connection: &mut PgConnection,
    server_id: Uuid,
    email: &str,
) -> Result<(), DbError> {
    sqlx::query("DELETE FROM member_invites WHERE server_id = $1 AND lower(email) = lower($2)")
        .bind(server_id)
        .bind(email)
        .execute(connection)
        .await?;
    Ok(())
}

/// An entry about an invite: its name is the address, which is in no other part of it.
#[must_use]
pub fn note(
    actor: &Actor,
    action: &'static str,
    server_id: Uuid,
    server_name: &str,
    invite_id: Uuid,
    email: &str,
) -> Note {
    let area = Some(ActivityArea::Settings);
    let mut note = Note::server(actor, action, area, server_id, server_name);
    note.entry.target = Some(Target {
        kind: TargetKind::Invite,
        id: Some(invite_id),
        name: Some(email.to_owned()),
    });
    note
}

/// Makes `user_id` a member with `permissions` and records it, unless they own the server or
/// are a member already, whose permissions stay. Says whether they were added.
pub async fn join(
    connection: &mut PgConnection,
    server_id: Uuid,
    user_id: Uuid,
    username: &str,
    permissions: &[Permission],
    actor: &Actor,
) -> Result<bool, DbError> {
    let names: Vec<&str> = permissions.iter().map(|p| p.as_str()).collect();
    let server: Option<String> = sqlx::query_scalar(
        "INSERT INTO server_members (server_id, user_id, permissions) \
         SELECT id, $2, $3 FROM servers WHERE id = $1 AND owner_id <> $2 \
         ON CONFLICT (server_id, user_id) DO NOTHING \
         RETURNING (SELECT name FROM servers WHERE id = $1)",
    )
    .bind(server_id)
    .bind(user_id)
    .bind(&names)
    .fetch_optional(&mut *connection)
    .await?;
    let Some(server) = server else {
        return Ok(false);
    };
    let area = Some(ActivityArea::Settings);
    let mut note = Note::server(actor, "member.add", area, server_id, "")
        .with("server", server)
        .with("added", json!(names));
    note.entry.target = Some(Target {
        kind: TargetKind::User,
        id: Some(user_id),
        name: Some(username.to_owned()),
    });
    note.store(connection).await?;
    Ok(true)
}
