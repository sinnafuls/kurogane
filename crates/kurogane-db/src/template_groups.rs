//! The groups that templates are sorted into. A group holds slugs, so that moving a template
//! touches none of its versions.

use kurogane_core::{account::TargetKind, api::TemplateGroup};
use serde_json::{Map, Value};
use sqlx::{PgConnection, Row};
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::{Actor, Entry, Note},
};

/// How many groups there can be.
pub const MOST: usize = 50;

/// Held by whoever adds, removes or orders groups, until the end of the transaction.
async fn lock(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('template_groups', 0))")
        .execute(db)
        .await?;
    Ok(())
}

const GROUPS: &str = "SELECT g.id, g.name, \
     (SELECT count(*) FROM template_group_members m WHERE m.group_id = g.id) AS templates \
     FROM template_groups g";

fn group_from_row(row: &sqlx::postgres::PgRow) -> Result<TemplateGroup, sqlx::Error> {
    Ok(TemplateGroup {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        templates: row.try_get("templates")?,
    })
}

/// Every group, in their order.
pub async fn list(pool: &PgPool) -> Result<Vec<TemplateGroup>, DbError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{GROUPS} ORDER BY g.position, g.id"
    )))
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(group_from_row).collect::<Result<_, _>>()?)
}

fn name_taken(error: &sqlx::Error) -> bool {
    error.as_database_error().and_then(|e| e.constraint()) == Some("template_groups_name_key")
}

#[derive(Debug)]
pub enum Saved {
    Saved(TemplateGroup),
    NameTaken,
    /// There are [`MOST`] groups already.
    Full,
    NotFound,
}

/// Adds a group after the others.
pub async fn create(pool: &PgPool, id: Uuid, name: &str, actor: &Actor) -> Result<Saved, DbError> {
    let mut tx = pool.begin().await?;
    lock(&mut tx).await?;
    let groups: i64 = sqlx::query_scalar("SELECT count(*) FROM template_groups")
        .fetch_one(&mut *tx)
        .await?;
    if usize::try_from(groups).unwrap_or(usize::MAX) >= MOST {
        return Ok(Saved::Full);
    }
    let added = sqlx::query(
        "INSERT INTO template_groups (id, name, position) \
         SELECT $1, $2, coalesce(max(position), -1) + 1 FROM template_groups",
    )
    .bind(id)
    .bind(name)
    .execute(&mut *tx)
    .await;
    match added {
        Ok(_) => {}
        Err(error) if name_taken(&error) => return Ok(Saved::NameTaken),
        Err(error) => return Err(error.into()),
    }
    Note::admin(
        actor,
        "template_group.create",
        TargetKind::Settings,
        id,
        name.to_owned(),
    )
    .store(&mut tx)
    .await?;
    tx.commit().await?;
    Ok(Saved::Saved(TemplateGroup {
        id,
        name: name.to_owned(),
        templates: 0,
    }))
}

pub async fn rename(pool: &PgPool, id: Uuid, name: &str, actor: &Actor) -> Result<Saved, DbError> {
    let mut tx = pool.begin().await?;
    let Some(row) = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{GROUPS} WHERE g.id = $1 FOR UPDATE OF g"
    )))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Saved::NotFound);
    };
    let mut group = group_from_row(&row)?;
    if group.name == name {
        return Ok(Saved::Saved(group));
    }
    let renamed = sqlx::query("UPDATE template_groups SET name = $2 WHERE id = $1")
        .bind(id)
        .bind(name)
        .execute(&mut *tx)
        .await;
    match renamed {
        Ok(_) => {}
        Err(error) if name_taken(&error) => return Ok(Saved::NameTaken),
        Err(error) => return Err(error.into()),
    }
    name.clone_into(&mut group.name);
    Note::admin(
        actor,
        "template_group.update",
        TargetKind::Settings,
        id,
        name.to_owned(),
    )
    .store(&mut tx)
    .await?;
    tx.commit().await?;
    Ok(Saved::Saved(group))
}

/// Puts the groups in the order of `ids`. False, with nothing changed, unless they are every
/// group once.
pub async fn order(pool: &PgPool, ids: &[Uuid], actor: &Actor) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    lock(&mut tx).await?;
    let now: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM template_groups ORDER BY position, id")
        .fetch_all(&mut *tx)
        .await?;
    let sorted = |ids: &[Uuid]| {
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids
    };
    if sorted(ids) != sorted(&now) {
        return Ok(false);
    }
    if ids == now {
        return Ok(true);
    }
    sqlx::query(
        "UPDATE template_groups g SET position = o.position - 1 \
         FROM unnest($1::uuid[]) WITH ORDINALITY AS o (id, position) WHERE g.id = o.id",
    )
    .bind(ids)
    .execute(&mut *tx)
    .await?;
    Note {
        actor: actor.clone(),
        entry: Entry {
            category: kurogane_core::account::AuditCategory::Admin,
            area: None,
            action: "template_group.order",
            target: None,
            server_id: None,
            details: Map::new(),
        },
    }
    .store(&mut tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Deletes a group. Its templates stay, in no group. False if there is no such group.
pub async fn remove(pool: &PgPool, id: Uuid, actor: &Actor) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    lock(&mut tx).await?;
    let Some(name) =
        sqlx::query_scalar::<_, String>("DELETE FROM template_groups WHERE id = $1 RETURNING name")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
    else {
        return Ok(false);
    };
    Note::admin(
        actor,
        "template_group.delete",
        TargetKind::Settings,
        id,
        name,
    )
    .store(&mut tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Where a new template goes.
#[derive(Clone, Copy, Debug)]
pub enum Placement<'a> {
    /// The group the panel began with under this key, if it is still there, or none.
    Builtin(Option<&'a str>),
    /// What an admin chose.
    Chosen(Option<Uuid>),
}

/// Places a template that is being made. False if the chosen group does not exist.
pub(crate) async fn place(
    db: &mut PgConnection,
    slug: &str,
    placement: Placement<'_>,
) -> Result<bool, sqlx::Error> {
    // The row is locked, so that the group cannot be deleted before the transaction ends.
    let (query, chosen) = match placement {
        Placement::Builtin(None) | Placement::Chosen(None) => return Ok(true),
        Placement::Builtin(Some(key)) => (
            sqlx::query(
                "INSERT INTO template_group_members (slug, group_id) \
                 SELECT $1, id FROM template_groups WHERE builtin = $2 FOR KEY SHARE",
            )
            .bind(slug)
            .bind(key),
            false,
        ),
        Placement::Chosen(Some(id)) => (
            sqlx::query(
                "INSERT INTO template_group_members (slug, group_id) \
                 SELECT $1, id FROM template_groups WHERE id = $2 FOR KEY SHARE",
            )
            .bind(slug)
            .bind(id),
            true,
        ),
    };
    let done = query.execute(db).await?;
    Ok(!chosen || done.rows_affected() == 1)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Move {
    Moved,
    NoSuchTemplate,
    NoSuchGroup,
}

/// Moves the template that `template_id` is a version of into a group, or out of every group.
pub async fn move_template(
    pool: &PgPool,
    template_id: Uuid,
    group_id: Option<Uuid>,
    actor: &Actor,
) -> Result<Move, DbError> {
    let mut tx = pool.begin().await?;
    let Some(slug) = sqlx::query_scalar::<_, String>("SELECT slug FROM templates WHERE id = $1")
        .bind(template_id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Move::NoSuchTemplate);
    };
    crate::templates::lock_slug(&mut tx, &slug, false).await?;
    // Gone if it was deleted while the lock was waited for.
    let Some(name) = sqlx::query_scalar::<_, String>(
        "SELECT coalesce(definition->>'name', '') FROM templates WHERE slug = $1 \
         ORDER BY version DESC LIMIT 1",
    )
    .bind(&slug)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Move::NoSuchTemplate);
    };
    let group = match group_id {
        Some(id) => {
            let Some(group) = sqlx::query_scalar::<_, String>(
                "SELECT name FROM template_groups WHERE id = $1 FOR KEY SHARE",
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            else {
                return Ok(Move::NoSuchGroup);
            };
            Some(group)
        }
        None => None,
    };
    let before: Option<Uuid> =
        sqlx::query_scalar("SELECT group_id FROM template_group_members WHERE slug = $1")
            .bind(&slug)
            .fetch_optional(&mut *tx)
            .await?;
    if before == group_id {
        return Ok(Move::Moved);
    }
    sqlx::query("DELETE FROM template_group_members WHERE slug = $1")
        .bind(&slug)
        .execute(&mut *tx)
        .await?;
    place(&mut tx, &slug, Placement::Chosen(group_id)).await?;
    Note::admin(
        actor,
        "template.group",
        TargetKind::Template,
        template_id,
        name,
    )
    .with("group", group.map_or(Value::Null, Value::from))
    .store(&mut tx)
    .await?;
    tx.commit().await?;
    Ok(Move::Moved)
}

#[cfg(test)]
mod tests {
    use sqlx::{AssertSqlSafe, PgPool, Row};
    use uuid::Uuid;

    use crate::MIGRATOR;

    /// The migration that brought the groups.
    const GROUPS: i64 = 23;

    async fn apply(pool: &PgPool, which: impl Fn(i64) -> bool) {
        for migration in MIGRATOR.iter().filter(|m| which(m.version)) {
            sqlx::raw_sql(AssertSqlSafe(migration.sql.as_str().to_owned()))
                .execute(pool)
                .await
                .expect("a migration applies");
        }
    }

    #[sqlx::test(migrations = false)]
    async fn the_templates_there_already_are_sorted_once(pool: PgPool) {
        apply(&pool, |version| version < GROUPS).await;
        // What each is, and the group it belongs in. The second version of one is what counts.
        let templates = [
            (
                "paper",
                1,
                r#"{"capabilities":["minecraft-java"],"startup":"java -jar x.jar"}"#,
                None,
            ),
            (
                "hl",
                1,
                r#"{"capabilities":[],"startup":"./srcds_run -game tf"}"#,
                None,
            ),
            (
                "gmod",
                1,
                r#"{"capabilities":[],"startup":"srcds -game garrysmod"}"#,
                None,
            ),
            (
                "proxy",
                1,
                r#"{"capabilities":[],"startup":"java -jar p.jar"}"#,
                Some("bungeecord"),
            ),
            (
                "terraria",
                1,
                r#"{"capabilities":[],"startup":"./TerrariaServer"}"#,
                Some("terraria"),
            ),
            (
                "bot",
                1,
                r#"{"capabilities":[],"startup":"node index.js {{SRCDS_APPID}}"}"#,
                None,
            ),
            (
                "changed",
                1,
                r#"{"capabilities":["minecraft-java"],"startup":"x"}"#,
                None,
            ),
            (
                "changed",
                2,
                r#"{"capabilities":[],"startup":"node bot.js"}"#,
                None,
            ),
        ];
        for (slug, version, definition, catalogue) in templates {
            sqlx::query(
                "INSERT INTO templates (id, slug, version, source, definition, catalogue_id) \
                 VALUES ($1, $2, $3, 'custom', $4::jsonb, $5)",
            )
            .bind(Uuid::now_v7())
            .bind(slug)
            .bind(version)
            .bind(definition)
            .bind(catalogue)
            .execute(&pool)
            .await
            .expect("a template");
        }

        apply(&pool, |version| version == GROUPS).await;

        let placed: Vec<(String, String)> = sqlx::query(
            "SELECT m.slug, g.name FROM template_group_members m \
             JOIN template_groups g ON g.id = m.group_id ORDER BY m.slug",
        )
        .fetch_all(&pool)
        .await
        .expect("members")
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect();
        let expected = [
            ("gmod", "Source engine"),
            ("hl", "Source engine"),
            ("paper", "Minecraft"),
            ("proxy", "Minecraft"),
            ("terraria", "Other games"),
        ]
        .map(|(slug, group)| (slug.to_owned(), group.to_owned()));
        assert_eq!(placed, expected);
        let names: Vec<String> =
            sqlx::query_scalar("SELECT name FROM template_groups ORDER BY position")
                .fetch_all(&pool)
                .await
                .expect("groups");
        assert_eq!(
            names,
            ["Minecraft", "Source engine", "Other games", "Applications"]
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_new_bundled_version_leaves_the_template_where_it_is(pool: PgPool) {
        let store = async |definition: &str| {
            crate::servers::store_template(
                &pool,
                Uuid::now_v7(),
                "game",
                definition,
                Some("minecraft"),
            )
            .await
            .expect("stored");
        };
        let group = async || -> Option<String> {
            sqlx::query_scalar(
                "SELECT g.builtin FROM template_group_members m \
                 JOIN template_groups g ON g.id = m.group_id WHERE m.slug = 'game'",
            )
            .fetch_optional(&pool)
            .await
            .expect("the group")
        };
        store(r#"{"name":"one"}"#).await;
        assert_eq!(group().await.as_deref(), Some("minecraft"));
        sqlx::query(
            "UPDATE template_group_members SET group_id = \
             (SELECT id FROM template_groups WHERE builtin = 'apps')",
        )
        .execute(&pool)
        .await
        .expect("moved");
        store(r#"{"name":"two"}"#).await;
        assert_eq!(group().await.as_deref(), Some("apps"));
        sqlx::query("DELETE FROM template_group_members")
            .execute(&pool)
            .await
            .expect("taken out");
        store(r#"{"name":"three"}"#).await;
        assert_eq!(group().await, None);
    }
}
