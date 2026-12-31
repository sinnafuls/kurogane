//! Git deploy's links, the files their deploys wrote, and the pushes they got.

use std::collections::BTreeMap;

use kurogane_core::git::{After, Link, OnPush};
use sqlx::{PgConnection, Row, postgres::PgRow};
use uuid::Uuid;

use crate::{DbError, PgPool, audit::Note, servers::unreadable};

/// The most links a server has.
pub const MOST_LINKS: usize = 5;

#[derive(Clone)]
pub struct LinkRow {
    pub shown: Link,
    pub server_id: Uuid,
    /// Sealed.
    pub private_key: Option<Vec<u8>>,
    /// Sealed.
    pub hook_secret: Option<Vec<u8>>,
}

/// What is written of a link when it is saved.
pub struct Saved<'a> {
    pub url: &'a str,
    pub branch: &'a str,
    pub folder: &'a str,
    pub subfolder: &'a str,
    pub on_push: OnPush,
    pub after: Option<&'a After>,
    pub public_key: Option<&'a str>,
    pub private_key: Option<&'a [u8]>,
    pub hook_secret: Option<&'a [u8]>,
}

pub enum Added {
    Stored,
    TooMany,
    /// The folder is inside another link's, or around it.
    Overlaps,
    NoServer,
}

/// A file that a deploy wrote or means to write.
#[derive(Clone, Copy, Debug, Default)]
pub struct Written {
    pub hash: Option<[u8; 32]>,
    pub pending: Option<[u8; 32]>,
}

macro_rules! select {
    ($rest:literal) => {
        concat!(
            "SELECT id, server_id, url, branch, folder, subfolder, on_push, after::text AS after, \
                    public_key, private_key, hook_secret, host_key, host_confirmed, commit, \
                    deployed_at, waiting, problem \
             FROM git_links ",
            $rest
        )
    };
}

fn from_row(row: &PgRow) -> Result<LinkRow, sqlx::Error> {
    let after: Option<String> = row.try_get("after")?;
    let after = after
        .map(|after| serde_json::from_str(&after).map_err(|_| unreadable("what follows a deploy")))
        .transpose()?;
    Ok(LinkRow {
        shown: Link {
            id: row.try_get("id")?,
            url: row.try_get("url")?,
            branch: row.try_get("branch")?,
            folder: row.try_get("folder")?,
            subfolder: row.try_get("subfolder")?,
            on_push: match row.try_get::<&str, _>("on_push")? {
                "check" => OnPush::Check,
                "deploy" => OnPush::Deploy,
                _ => OnPush::Nothing,
            },
            after,
            public_key: row.try_get("public_key")?,
            host_key: row.try_get("host_key")?,
            host_confirmed: row.try_get("host_confirmed")?,
            commit: row.try_get("commit")?,
            deployed_at: row.try_get("deployed_at")?,
            waiting: row.try_get("waiting")?,
            problem: row.try_get("problem")?,
        },
        server_id: row.try_get("server_id")?,
        private_key: row.try_get("private_key")?,
        hook_secret: row.try_get("hook_secret")?,
    })
}

pub async fn find(pool: &PgPool, id: Uuid) -> Result<Option<LinkRow>, DbError> {
    let row = sqlx::query(select!("WHERE id = $1"))
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(from_row).transpose()?)
}

pub async fn list(pool: &PgPool, server_id: Uuid) -> Result<Vec<Link>, DbError> {
    let rows = sqlx::query(select!("WHERE server_id = $1 ORDER BY id"))
        .bind(server_id)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .iter()
        .map(|row| from_row(row).map(|row| row.shown))
        .collect::<Result<_, _>>()?)
}

/// Whether one folder is the other, or inside it. Case is ignored, as some disks do.
fn overlaps(one: &str, other: &str) -> bool {
    let (one, other) = (one.to_lowercase(), other.to_lowercase());
    let inside = |inner: &str, outer: &str| {
        outer.is_empty()
            || inner == outer
            || inner
                .strip_prefix(outer)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    inside(&one, &other) || inside(&other, &one)
}

/// Locks the server, so that two saves cannot both find room.
async fn room(
    db: &mut PgConnection,
    server_id: Uuid,
    id: Uuid,
    folder: &str,
    new: bool,
) -> Result<Added, sqlx::Error> {
    let server = sqlx::query("SELECT 1 FROM servers WHERE id = $1 FOR NO KEY UPDATE")
        .bind(server_id)
        .fetch_optional(&mut *db)
        .await?;
    if server.is_none() {
        return Ok(Added::NoServer);
    }
    let folders: Vec<String> =
        sqlx::query_scalar("SELECT folder FROM git_links WHERE server_id = $1 AND id <> $2")
            .bind(server_id)
            .bind(id)
            .fetch_all(db)
            .await?;
    Ok(if new && folders.len() >= MOST_LINKS {
        Added::TooMany
    } else if folders.iter().any(|other| overlaps(folder, other)) {
        Added::Overlaps
    } else {
        Added::Stored
    })
}

fn after_text(after: Option<&After>) -> Option<String> {
    after.and_then(|after| serde_json::to_string(after).ok())
}

pub async fn insert(
    pool: &PgPool,
    id: Uuid,
    server_id: Uuid,
    new: &Saved<'_>,
    note: &Note,
) -> Result<Added, DbError> {
    let mut tx = pool.begin().await?;
    match room(&mut tx, server_id, id, new.folder, true).await? {
        Added::Stored => {}
        other => return Ok(other),
    }
    sqlx::query(
        "INSERT INTO git_links (id, server_id, url, branch, folder, subfolder, on_push, after, \
             public_key, private_key, hook_secret) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8::jsonb, $9, $10, $11)",
    )
    .bind(id)
    .bind(server_id)
    .bind(new.url)
    .bind(new.branch)
    .bind(new.folder)
    .bind(new.subfolder)
    .bind(new.on_push.as_str())
    .bind(after_text(new.after))
    .bind(new.public_key)
    .bind(new.private_key)
    .bind(new.hook_secret)
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Added::Stored)
}

/// Stores what was changed. `forget_host` drops the host's key; `forget_files` drops what
/// deploys wrote, for a folder or repository that changed.
pub async fn update(
    pool: &PgPool,
    row: &LinkRow,
    new: &Saved<'_>,
    forget_host: bool,
    forget_files: bool,
    note: &Note,
) -> Result<Added, DbError> {
    let id = row.shown.id;
    let mut tx = pool.begin().await?;
    match room(&mut tx, row.server_id, id, new.folder, false).await? {
        Added::Stored => {}
        other => return Ok(other),
    }
    sqlx::query(
        "UPDATE git_links SET url = $2, branch = $3, folder = $4, subfolder = $5, on_push = $6, \
             after = $7::jsonb, public_key = $8, private_key = $9, hook_secret = $10, \
             host_key = CASE WHEN $11 THEN NULL ELSE host_key END, \
             host_confirmed = host_confirmed AND NOT $11, \
             commit = CASE WHEN $12 THEN NULL ELSE commit END, \
             deployed_at = CASE WHEN $12 THEN NULL ELSE deployed_at END, \
             waiting = NULL, problem = NULL \
         WHERE id = $1",
    )
    .bind(id)
    .bind(new.url)
    .bind(new.branch)
    .bind(new.folder)
    .bind(new.subfolder)
    .bind(new.on_push.as_str())
    .bind(after_text(new.after))
    .bind(new.public_key)
    .bind(new.private_key)
    .bind(new.hook_secret)
    .bind(forget_host)
    .bind(forget_files)
    .execute(&mut *tx)
    .await?;
    if forget_files {
        sqlx::query("DELETE FROM git_files WHERE link_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        // A rollback would bring back what belongs to the old folder.
        sqlx::query("DELETE FROM git_deploys WHERE link_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Added::Stored)
}

pub async fn delete(pool: &PgPool, id: Uuid, note: &Note) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("DELETE FROM git_links WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

/// The host showed a key that is not the confirmed one: it is kept to be confirmed, with why
/// nothing is fetched.
pub async fn saw_host_key(
    pool: &PgPool,
    id: Uuid,
    host_key: &str,
    problem: &str,
) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE git_links SET host_key = $2, host_confirmed = false, problem = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(host_key)
    .bind(problem)
    .execute(pool)
    .await?;
    Ok(())
}

/// False when the key shown is not the one that was last seen.
pub async fn confirm_host(
    pool: &PgPool,
    id: Uuid,
    host_key: &str,
    note: &Note,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query(
        "UPDATE git_links SET host_confirmed = true, problem = NULL \
         WHERE id = $1 AND host_key = $2",
    )
    .bind(id)
    .bind(host_key)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn set_hook_secret(
    pool: &PgPool,
    id: Uuid,
    sealed: &[u8],
    note: &Note,
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE git_links SET hook_secret = $2 WHERE id = $1")
        .bind(id)
        .bind(sealed)
        .execute(&mut *tx)
        .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn set_problem(pool: &PgPool, id: Uuid, problem: Option<&str>) -> Result<(), DbError> {
    sqlx::query("UPDATE git_links SET problem = $2 WHERE id = $1")
        .bind(id)
        .bind(problem)
        .execute(pool)
        .await?;
    Ok(())
}

/// What a look at the repository found that is not deployed.
pub async fn set_waiting(
    pool: &PgPool,
    id: Uuid,
    waiting: Option<&str>,
    problem: Option<&str>,
) -> Result<(), DbError> {
    sqlx::query("UPDATE git_links SET waiting = $2, problem = $3 WHERE id = $1")
        .bind(id)
        .bind(waiting)
        .bind(problem)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn files(pool: &PgPool, id: Uuid) -> Result<BTreeMap<String, Written>, DbError> {
    type Stored = (String, Option<Vec<u8>>, Option<Vec<u8>>);
    let rows: Vec<Stored> =
        sqlx::query_as("SELECT path, hash, pending FROM git_files WHERE link_id = $1")
            .bind(id)
            .fetch_all(pool)
            .await?;
    let hash = |bytes: Option<Vec<u8>>| bytes.and_then(|bytes| bytes.try_into().ok());
    Ok(rows
        .into_iter()
        .map(|(path, written, pending)| {
            let written = Written {
                hash: hash(written),
                pending: hash(pending),
            };
            (path, written)
        })
        .collect())
}

fn columns<'a>(files: &[(&'a str, [u8; 32])]) -> (Vec<&'a str>, Vec<Vec<u8>>) {
    files
        .iter()
        .map(|(path, hash)| (*path, hash.to_vec()))
        .unzip()
}

/// Before a deploy writes anything: keeps the record as it was, for a rollback, and notes what
/// is about to be written, so that a restart in between loses nothing.
pub async fn begin_deploy(
    pool: &PgPool,
    id: Uuid,
    change_id: Uuid,
    ours: &[(&str, [u8; 32])],
    writing: &[(&str, [u8; 32])],
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    // What a deploy that did not finish wrote is as much the link's as what a finished one did.
    confirm(&mut tx, id, ours).await?;
    sqlx::query(
        "INSERT INTO git_deploys (change_id, link_id, before, commit, deployed_at) \
         SELECT $2, l.id, \
                coalesce((SELECT jsonb_agg(jsonb_build_array(f.path, encode(f.hash, 'hex'))) \
                          FROM git_files f WHERE f.link_id = l.id AND f.hash IS NOT NULL), \
                         '[]'::jsonb), \
                l.commit, l.deployed_at \
         FROM git_links l WHERE l.id = $1",
    )
    .bind(id)
    .bind(change_id)
    .execute(&mut *tx)
    .await?;
    let (paths, hashes) = columns(writing);
    sqlx::query(
        "INSERT INTO git_files (link_id, path, pending) \
         SELECT $1, * FROM UNNEST($2::text[], $3::bytea[]) \
         ON CONFLICT (link_id, path) DO UPDATE SET pending = excluded.pending",
    )
    .bind(id)
    .bind(paths)
    .bind(hashes)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Sets the hash of what the record has. A path that is not in it is not added: a file that was
/// there before any deploy wrote it never becomes one that may be removed.
async fn confirm(
    db: &mut PgConnection,
    id: Uuid,
    files: &[(&str, [u8; 32])],
) -> Result<(), sqlx::Error> {
    let (paths, hashes) = columns(files);
    sqlx::query(
        "UPDATE git_files f SET hash = w.hash, pending = NULL \
         FROM UNNEST($2::text[], $3::bytea[]) AS w (path, hash) \
         WHERE f.link_id = $1 AND f.path = w.path",
    )
    .bind(id)
    .bind(paths)
    .bind(hashes)
    .execute(db)
    .await?;
    Ok(())
}

/// The record after the files are in place: what was written or already matched is `written`,
/// what was removed is forgotten.
pub async fn finish_deploy(
    pool: &PgPool,
    id: Uuid,
    commit: &str,
    written: &[(&str, [u8; 32])],
    removed: &[&str],
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    confirm(&mut tx, id, written).await?;
    sqlx::query("DELETE FROM git_files WHERE link_id = $1 AND path = ANY($2)")
        .bind(id)
        .bind(removed)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE git_links SET commit = $2, deployed_at = now(), waiting = NULL, problem = NULL \
         WHERE id = $1",
    )
    .bind(id)
    .bind(commit)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The folder already is as `commit` has it.
pub async fn up_to_date(
    pool: &PgPool,
    id: Uuid,
    commit: &str,
    matching: &[(&str, [u8; 32])],
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    confirm(&mut tx, id, matching).await?;
    sqlx::query("UPDATE git_links SET commit = $2, waiting = NULL, problem = NULL WHERE id = $1")
        .bind(id)
        .bind(commit)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Puts the record back as it was before the change.
pub async fn rolled_back(pool: &PgPool, change_id: Uuid) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    let link: Option<Uuid> = sqlx::query_scalar(
        "UPDATE git_links l SET commit = d.commit, deployed_at = d.deployed_at, waiting = NULL \
         FROM git_deploys d WHERE d.change_id = $1 AND l.id = d.link_id RETURNING l.id",
    )
    .bind(change_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(link) = link else {
        return Ok(());
    };
    sqlx::query("DELETE FROM git_files WHERE link_id = $1")
        .bind(link)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO git_files (link_id, path, hash) \
         SELECT $1, f ->> 0, decode(f ->> 1, 'hex') \
         FROM git_deploys d, jsonb_array_elements(d.before) AS f WHERE d.change_id = $2",
    )
    .bind(link)
    .bind(change_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Counts a delivery and notes the push. False when this one was counted within the last day.
pub async fn delivery(pool: &PgPool, id: Uuid, hash: &[u8]) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM git_deliveries WHERE link_id = $1 AND at < now() - interval '1 day'")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let new = sqlx::query(
        "INSERT INTO git_deliveries (link_id, hash) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(hash)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if new {
        sqlx::query("UPDATE git_links SET pushed = true WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(new)
}

/// Claims the pushes of a link that have not been looked at. False when there are none.
pub async fn take_push(pool: &PgPool, id: Uuid) -> Result<bool, DbError> {
    Ok(
        sqlx::query("UPDATE git_links SET pushed = false WHERE id = $1 AND pushed")
            .bind(id)
            .execute(pool)
            .await?
            .rows_affected()
            == 1,
    )
}

/// The links whose pushes have not been looked at.
pub async fn pushed(pool: &PgPool) -> Result<Vec<Uuid>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT id FROM git_links WHERE pushed ORDER BY id")
            .fetch_all(pool)
            .await?,
    )
}

/// Removes every stored key and secret, for when the key to them is lost. Saving a link again
/// makes new ones.
pub async fn forget_secrets(connection: &mut PgConnection) -> Result<u64, DbError> {
    Ok(sqlx::query(
        "UPDATE git_links SET private_key = NULL, public_key = NULL, hook_secret = NULL \
         WHERE private_key IS NOT NULL OR hook_secret IS NOT NULL",
    )
    .execute(connection)
    .await?
    .rows_affected())
}

#[cfg(test)]
mod tests {
    use super::overlaps;

    #[test]
    fn a_folder_in_another_overlaps_it() {
        assert!(overlaps("", "a"));
        assert!(overlaps("a", "A"));
        assert!(overlaps("a/b", "a"));
        assert!(overlaps("a", "a/b"));
        assert!(!overlaps("ab", "a"));
        assert!(!overlaps("a/b", "a/c"));
    }
}
