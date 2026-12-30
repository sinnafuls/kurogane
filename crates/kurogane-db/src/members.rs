//! People a server is shared with.

use std::collections::HashMap;

use kurogane_core::{
    Permission,
    account::{ActivityArea, TargetKind},
};
use serde_json::json;
use sqlx::{PgConnection, Postgres, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::{Actor, Note, Target},
};

fn known(names: &[String]) -> Vec<Permission> {
    names
        .iter()
        .filter_map(|name| Permission::parse(name))
        .collect()
}

/// What `user_id` was granted on a server. `None` when they are not a member of it.
pub async fn permissions(
    pool: &PgPool,
    server_id: Uuid,
    user_id: Uuid,
) -> Result<Option<Vec<Permission>>, DbError> {
    let names: Option<Vec<String>> = sqlx::query_scalar(
        "SELECT permissions FROM server_members WHERE server_id = $1 AND user_id = $2",
    )
    .bind(server_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    Ok(names.as_deref().map(known))
}

/// What `user_id` was granted on each server they are a member of.
pub async fn granted_to(
    pool: &PgPool,
    user_id: Uuid,
) -> Result<HashMap<Uuid, Vec<Permission>>, DbError> {
    let rows: Vec<(Uuid, Vec<String>)> =
        sqlx::query_as("SELECT server_id, permissions FROM server_members WHERE user_id = $1")
            .bind(user_id)
            .fetch_all(pool)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(server_id, names)| (server_id, known(&names)))
        .collect())
}

/// Someone a server is shared with, or its owner.
pub struct MemberRow {
    pub user_id: Uuid,
    pub username: String,
    pub email: String,
    pub avatar_hash: Option<String>,
    pub is_owner: bool,
    /// What was granted. For the owner, what an admin granted beyond what every owner has.
    pub permissions: Vec<Permission>,
    /// Null for the owner.
    pub added_at: Option<OffsetDateTime>,
}

/// The owner first, then members in the order they were added. With `only`, that person.
pub async fn list(
    pool: &PgPool,
    server_id: Uuid,
    only: Option<Uuid>,
) -> Result<Vec<MemberRow>, DbError> {
    let rows = sqlx::query(concat!(
        "SELECT u.id, u.username, u.email, u.id = s.owner_id AS is_owner, \
                coalesce(m.permissions, '{}') AS permissions, \
                CASE WHEN u.id <> s.owner_id THEN m.created_at END AS added_at, ",
        avatar_hash!(),
        " FROM servers s \
         JOIN users u ON u.id = s.owner_id OR u.id IN \
              (SELECT x.user_id FROM server_members x WHERE x.server_id = s.id) \
         LEFT JOIN server_members m ON m.server_id = s.id AND m.user_id = u.id \
         WHERE s.id = $1 AND ($2::uuid IS NULL OR u.id = $2) \
         ORDER BY is_owner DESC, m.created_at, u.id"
    ))
    .bind(server_id)
    .bind(only)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let names: Vec<String> = row.try_get("permissions")?;
            Ok(MemberRow {
                user_id: row.try_get("id")?,
                username: row.try_get("username")?,
                email: row.try_get("email")?,
                avatar_hash: row.try_get("avatar_hash")?,
                is_owner: row.try_get("is_owner")?,
                permissions: known(&names),
                added_at: row.try_get("added_at")?,
            })
        })
        .collect()
}

/// The account that this username or email address names, in any letter case.
pub async fn find_login(pool: &PgPool, login: &str) -> Result<Option<Uuid>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM users WHERE lower(username) = lower($1) OR lower(email) = lower($1)",
    )
    .bind(login)
    .fetch_optional(pool)
    .await?)
}

/// A server's members while they are locked against other changes, so that what is decided
/// from them still holds when it is stored. Dropping it changes nothing.
pub struct Change {
    tx: Transaction<'static, Postgres>,
    server_id: Uuid,
    server_name: String,
    pub owner_id: Uuid,
    pub suspended: bool,
}

/// None when there is no such server.
pub async fn begin(pool: &PgPool, server_id: Uuid) -> Result<Option<Change>, DbError> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT name, owner_id, suspended FROM servers WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(server_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(Change {
        server_id,
        server_name: row.try_get("name")?,
        owner_id: row.try_get("owner_id")?,
        suspended: row.try_get("suspended")?,
        tx,
    }))
}

impl Change {
    /// For what else has to happen under the lock.
    pub fn connection(&mut self) -> &mut PgConnection {
        &mut self.tx
    }

    pub async fn commit(self) -> Result<(), DbError> {
        Ok(self.tx.commit().await?)
    }

    /// As [`permissions`], read under the lock.
    pub async fn permissions(&mut self, user_id: Uuid) -> Result<Option<Vec<Permission>>, DbError> {
        let names: Option<Vec<String>> = sqlx::query_scalar(
            "SELECT permissions FROM server_members WHERE server_id = $1 AND user_id = $2",
        )
        .bind(self.server_id)
        .bind(user_id)
        .fetch_optional(&mut *self.tx)
        .await?;
        Ok(names.as_deref().map(known))
    }

    /// Makes `permissions` what `user_id` has been granted, and records it as `action` with
    /// what that adds and takes. An empty list removes the row.
    pub async fn set(
        mut self,
        user_id: Uuid,
        permissions: &[Permission],
        action: &'static str,
        actor: &Actor,
    ) -> Result<(), DbError> {
        let before = self.permissions(user_id).await?.unwrap_or_default();
        let beyond = |from: &[Permission], other: &[Permission]| {
            from.iter()
                .filter(|permission| !other.contains(permission))
                .map(|permission| permission.as_str())
                .collect::<Vec<_>>()
        };
        let added = beyond(permissions, &before);
        let removed = beyond(&before, permissions);
        if added.is_empty() && removed.is_empty() {
            return Ok(());
        }
        let mut note = self.note(user_id, action, actor).await?;
        for (key, names) in [("added", added), ("removed", removed)] {
            if !names.is_empty() {
                note = note.with(key, json!(names));
            }
        }
        if permissions.is_empty() {
            self.delete(user_id).await?;
        } else {
            let names: Vec<&str> = permissions.iter().map(|p| p.as_str()).collect();
            sqlx::query(
                "INSERT INTO server_members (server_id, user_id, permissions) \
                 VALUES ($1, $2, $3) ON CONFLICT (server_id, user_id) DO UPDATE \
                 SET permissions = excluded.permissions",
            )
            .bind(self.server_id)
            .bind(user_id)
            .bind(names)
            .execute(&mut *self.tx)
            .await?;
        }
        note.store(&mut self.tx).await?;
        self.tx.commit().await?;
        Ok(())
    }

    /// Takes a member off the server, with their SFTP password for it.
    pub async fn remove(mut self, user_id: Uuid, actor: &Actor) -> Result<(), DbError> {
        let before = self.permissions(user_id).await?.unwrap_or_default();
        let removed: Vec<&str> = before.iter().map(|p| p.as_str()).collect();
        let note = self
            .note(user_id, "member.remove", actor)
            .await?
            .with("removed", json!(removed));
        self.delete(user_id).await?;
        sqlx::query("DELETE FROM sftp_credentials WHERE server_id = $1 AND user_id = $2")
            .bind(self.server_id)
            .bind(user_id)
            .execute(&mut *self.tx)
            .await?;
        // An invite to their address that is still open would let them back in.
        sqlx::query(
            "DELETE FROM member_invites i USING users u \
             WHERE i.server_id = $1 AND u.id = $2 AND lower(i.email) = lower(u.email)",
        )
        .bind(self.server_id)
        .bind(user_id)
        .execute(&mut *self.tx)
        .await?;
        note.store(&mut self.tx).await?;
        self.tx.commit().await?;
        Ok(())
    }

    async fn delete(&mut self, user_id: Uuid) -> Result<(), DbError> {
        sqlx::query("DELETE FROM server_members WHERE server_id = $1 AND user_id = $2")
            .bind(self.server_id)
            .bind(user_id)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    /// An entry about a person on this server.
    async fn note(
        &mut self,
        user_id: Uuid,
        action: &'static str,
        actor: &Actor,
    ) -> Result<Note, DbError> {
        let username: String = sqlx::query_scalar("SELECT username FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&mut *self.tx)
            .await?;
        let area = Some(ActivityArea::Settings);
        let mut note = Note::server(actor, action, area, self.server_id, "")
            .with("server", self.server_name.clone());
        note.entry.target = Some(Target {
            kind: TargetKind::User,
            id: Some(user_id),
            name: Some(username),
        });
        Ok(note)
    }
}
