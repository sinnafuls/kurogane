//! Templates, servers and their jobs.

use kurogane_core::{
    account::ActivityArea,
    api::{Job, JobKind, JobStatus, Limits},
    budgets::Used,
    domains::DomainKind,
    lifecycle::State,
};
use sqlx::{Acquire, PgConnection, Row, postgres::PgRow};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    DbError, PgPool,
    audit::{Actor, Note},
    budgets::{self, BudgetFull},
    domains,
    nodes::{self, NodeFull},
    template_groups::{self, Placement},
    templates,
};

/// What the user wants of a server.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Desired {
    Offline,
    Running,
    Deleted,
}

impl Desired {
    fn as_str(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Running => "running",
            Self::Deleted => "deleted",
        }
    }
}

/// A server with what is shown beside it.
#[derive(Clone, Debug)]
pub struct ServerRow {
    pub id: Uuid,
    pub name: String,
    pub owner_id: Uuid,
    pub node_id: Uuid,
    pub node_name: String,
    /// What the node is reached at: SFTP and DNS records use it.
    pub public_address: String,
    /// What is shown in its place as the address of the server.
    pub public_ip: Option<String>,
    /// The oldest friendly address that is active.
    pub domain: Option<(String, DomainKind)>,
    pub template_id: Uuid,
    /// Of the template version. The whole definition is read only where it is needed.
    pub template_name: String,
    pub template_symbol: String,
    pub capabilities: Vec<String>,
    /// The server's own startup command. None means the template's.
    pub startup: Option<String>,
    pub image: String,
    pub limits: Limits,
    pub process_limit: i32,
    pub desired: Desired,
    pub state: State,
    pub changed_at: OffsetDateTime,
    pub started_at: Option<OffsetDateTime>,
    pub exit_code: Option<i64>,
    pub out_of_memory: bool,
    pub problem: Option<String>,
    pub suspended: bool,
    pub tags: Vec<String>,
    pub created_at: OffsetDateTime,
    /// The primary port on the node.
    pub port: u16,
    /// Stopped by its node because nobody played, as the node reported it.
    pub asleep: bool,
    /// Of nobody playing before it sleeps. None for never.
    pub sleep_after_minutes: Option<i16>,
}

macro_rules! select_servers {
    ($rest:literal) => {
        concat!(
            "SELECT s.id, s.name, s.owner_id, s.node_id, n.name AS node_name, n.public_address, \
                    host(n.public_ip) AS public_ip, d.hostname, d.kind AS domain_kind, \
                    s.template_id, t.definition->>'name' AS template_name, \
                    t.definition->>'symbol' AS template_symbol, \
                    ARRAY(SELECT jsonb_array_elements_text(t.definition->'capabilities')) \
                        AS capabilities, \
                    s.startup, s.image, s.memory_bytes, \
                    s.cpu_percent, s.disk_bytes, s.process_limit, s.desired_state, \
                    s.observed_state, s.state_changed_at, s.started_at, s.exit_code, \
                    s.out_of_memory, s.problem, s.suspended, s.tags, s.created_at, a.port, \
                    s.asleep, s.sleep_after_minutes \
             FROM servers s \
             JOIN nodes n ON n.id = s.node_id \
             JOIN templates t ON t.id = s.template_id \
             LEFT JOIN allocations a \
               ON a.server_id = s.id AND a.is_primary AND a.protocol = 'tcp' \
             LEFT JOIN LATERAL (SELECT hostname, kind FROM server_domains \
                 WHERE server_id = s.id AND status = 'active' ORDER BY id LIMIT 1) d ON true ",
            $rest
        )
    };
}

pub(crate) fn unreadable(what: &str) -> sqlx::Error {
    sqlx::Error::Decode(format!("unexpected {what} in the database").into())
}

fn server_from_row(row: &PgRow) -> Result<ServerRow, sqlx::Error> {
    let desired = match row.try_get::<&str, _>("desired_state")? {
        "offline" => Desired::Offline,
        "running" => Desired::Running,
        "deleted" => Desired::Deleted,
        _ => return Err(unreadable("desired state")),
    };
    let port: Option<i32> = row.try_get("port")?;
    Ok(ServerRow {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        owner_id: row.try_get("owner_id")?,
        node_id: row.try_get("node_id")?,
        node_name: row.try_get("node_name")?,
        public_address: row.try_get("public_address")?,
        public_ip: row.try_get("public_ip")?,
        domain: row
            .try_get::<Option<String>, _>("hostname")?
            .map(|hostname| {
                let kind = row.try_get("domain_kind")?;
                Ok::<_, sqlx::Error>((hostname, domains::kind_from(kind)?))
            })
            .transpose()?,
        template_id: row.try_get("template_id")?,
        startup: row.try_get("startup")?,
        template_name: row.try_get("template_name")?,
        template_symbol: row.try_get("template_symbol")?,
        capabilities: row.try_get("capabilities")?,
        image: row.try_get("image")?,
        limits: Limits {
            memory_bytes: row.try_get("memory_bytes")?,
            cpu_percent: row.try_get("cpu_percent")?,
            disk_bytes: row.try_get("disk_bytes")?,
        },
        process_limit: row.try_get("process_limit")?,
        desired,
        state: State::parse(row.try_get("observed_state")?)
            .ok_or_else(|| unreadable("observed state"))?,
        changed_at: row.try_get("state_changed_at")?,
        started_at: row.try_get("started_at")?,
        exit_code: row.try_get("exit_code")?,
        out_of_memory: row.try_get("out_of_memory")?,
        problem: row.try_get("problem")?,
        suspended: row.try_get("suspended")?,
        tags: row.try_get("tags")?,
        created_at: row.try_get("created_at")?,
        port: port.and_then(|port| u16::try_from(port).ok()).unwrap_or(0),
        asleep: row.try_get("asleep")?,
        sleep_after_minutes: row.try_get("sleep_after_minutes")?,
    })
}

fn servers_from_rows(rows: &[PgRow]) -> Result<Vec<ServerRow>, DbError> {
    Ok(rows.iter().map(server_from_row).collect::<Result<_, _>>()?)
}

pub async fn find(pool: &PgPool, id: Uuid) -> Result<Option<ServerRow>, DbError> {
    let row = sqlx::query(select_servers!("WHERE s.id = $1"))
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(server_from_row).transpose()?)
}

/// Newest first: every server, or those that `user` owns or is a member of, and of those only
/// the ones in `within` when that is given. `tag` keeps those that have it, in any case.
pub async fn list(
    pool: &PgPool,
    user: Option<Uuid>,
    within: Option<&[Uuid]>,
    tag: Option<&str>,
    before: Option<Uuid>,
    rows: i64,
) -> Result<Vec<ServerRow>, DbError> {
    let found = sqlx::query(select_servers!(
        "WHERE ($1::uuid IS NULL OR s.owner_id = $1 OR EXISTS \
                (SELECT 1 FROM server_members m WHERE m.server_id = s.id AND m.user_id = $1)) \
           AND ($2::uuid IS NULL OR s.id < $2) \
           AND ($4::uuid[] IS NULL OR s.id = ANY($4)) \
           AND ($5::text IS NULL OR EXISTS \
                (SELECT 1 FROM unnest(s.tags) AS tag WHERE lower(tag) = lower($5))) \
         ORDER BY s.id DESC LIMIT $3"
    ))
    .bind(user)
    .bind(before)
    .bind(rows)
    .bind(within)
    .bind(tag)
    .fetch_all(pool)
    .await?;
    servers_from_rows(&found)
}

pub async fn list_on_node(pool: &PgPool, node_id: Uuid) -> Result<Vec<ServerRow>, DbError> {
    let found = sqlx::query(select_servers!("WHERE s.node_id = $1 ORDER BY s.id"))
        .bind(node_id)
        .fetch_all(pool)
        .await?;
    servers_from_rows(&found)
}

/// Every server with its node, and what is added to that node's line numbers.
pub async fn placements(pool: &PgPool) -> Result<Vec<(Uuid, Uuid, i64)>, DbError> {
    Ok(
        sqlx::query_as("SELECT id, node_id, console_base FROM servers")
            .fetch_all(pool)
            .await?,
    )
}

pub async fn variables(pool: &PgPool, server_id: Uuid) -> Result<Vec<(String, String)>, DbError> {
    Ok(
        sqlx::query_as("SELECT key, value FROM server_variables WHERE server_id = $1")
            .bind(server_id)
            .fetch_all(pool)
            .await?,
    )
}

/// One port of a server on its node.
pub struct Binding {
    pub ip: String,
    pub port: i32,
    pub udp: bool,
}

/// The primary port first.
pub async fn bindings(pool: &PgPool, server_id: Uuid) -> Result<Vec<Binding>, DbError> {
    let rows = sqlx::query(
        "SELECT host(ip) AS ip, port, protocol = 'udp' AS udp FROM allocations \
         WHERE server_id = $1 ORDER BY is_primary DESC, port, protocol",
    )
    .bind(server_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(Binding {
                ip: row.try_get("ip")?,
                port: row.try_get("port")?,
                udp: row.try_get("udp")?,
            })
        })
        .collect()
}

pub struct TemplateRow {
    pub id: Uuid,
    pub slug: String,
    pub version: i32,
    /// `native`, `egg` or `custom`.
    pub source: String,
    pub definition: String,
    /// Servers on any version of the template.
    pub servers: i64,
    /// Those of them that are not on the latest version.
    pub outdated_servers: i64,
    /// Of the template, whatever the version.
    pub group_id: Option<Uuid>,
}

/// The columns of a [`TemplateRow`], from `templates t`.
const TEMPLATE_COLUMNS: &str = "t.id, t.slug, t.version, t.source, \
     (SELECT count(*) FROM servers s JOIN templates u ON u.id = s.template_id \
      WHERE u.slug = t.slug) AS servers, \
     (SELECT count(*) FROM servers s JOIN templates u ON u.id = s.template_id \
      WHERE u.slug = t.slug \
      AND u.version < (SELECT max(version) FROM templates WHERE slug = t.slug)) AS outdated_servers, \
     (SELECT m.group_id FROM template_group_members m WHERE m.slug = t.slug) AS group_id";

fn template_from_row(row: &PgRow) -> Result<TemplateRow, sqlx::Error> {
    Ok(TemplateRow {
        id: row.try_get("id")?,
        slug: row.try_get("slug")?,
        version: row.try_get("version")?,
        source: row.try_get("source")?,
        definition: row.try_get("definition")?,
        servers: row.try_get("servers")?,
        outdated_servers: row.try_get("outdated_servers")?,
        group_id: row.try_get("group_id")?,
    })
}

/// Adds a version of a bundled template, unless the latest one already says the same. The
/// first version is placed in the group the panel began with under `group`; later ones leave
/// the template where an admin put it.
pub async fn store_template(
    pool: &PgPool,
    id: Uuid,
    slug: &str,
    definition: &str,
    group: Option<&str>,
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    // Two panels starting at once take turns.
    templates::lock_slug(&mut tx, slug, false).await?;
    let added: Option<i32> = sqlx::query_scalar(
        "INSERT INTO templates (id, slug, version, source, definition) \
         SELECT $1, $2, coalesce((SELECT max(version) FROM templates WHERE slug = $2), 0) + 1, \
                'native', $3::jsonb \
         WHERE NOT EXISTS ( \
             SELECT 1 FROM templates t WHERE t.slug = $2 AND t.definition = $3::jsonb \
             AND t.version = (SELECT max(version) FROM templates WHERE slug = $2)) \
         RETURNING version",
    )
    .bind(id)
    .bind(slug)
    .bind(definition)
    .fetch_optional(&mut *tx)
    .await?;
    if added == Some(1) {
        template_groups::place(&mut tx, slug, Placement::Builtin(group)).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// A template version's definition, as JSON.
pub async fn definition(pool: &PgPool, template_id: Uuid) -> Result<Option<String>, DbError> {
    Ok(
        sqlx::query_scalar("SELECT definition::text FROM templates WHERE id = $1")
            .bind(template_id)
            .fetch_optional(pool)
            .await?,
    )
}

/// The latest version of each template, highest ID first. The definitions come without their install scripts and
/// config files, which a list does not show.
pub async fn latest_templates(
    pool: &PgPool,
    before: Option<Uuid>,
    rows: i64,
) -> Result<Vec<TemplateRow>, DbError> {
    let found = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TEMPLATE_COLUMNS}, \
         (jsonb_set(t.definition, '{{install,script}}', '\"\"') - 'config_files')::text \
             AS definition \
         FROM templates t \
         WHERE t.version = (SELECT max(version) FROM templates WHERE slug = t.slug) \
         AND ($1::uuid IS NULL OR t.id < $1) ORDER BY t.id DESC LIMIT $2"
    )))
    .bind(before)
    .bind(rows)
    .fetch_all(pool)
    .await?;
    Ok(found
        .iter()
        .map(template_from_row)
        .collect::<Result<_, _>>()?)
}

pub async fn find_template(pool: &PgPool, id: Uuid) -> Result<Option<TemplateRow>, DbError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {TEMPLATE_COLUMNS}, t.definition::text AS definition FROM templates t \
         WHERE t.id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(template_from_row).transpose()?)
}

pub async fn node_exists(pool: &PgPool, id: Uuid) -> Result<bool, DbError> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM nodes WHERE id = $1)")
            .bind(id)
            .fetch_one(pool)
            .await?,
    )
}

/// What an earlier request with the same `Idempotency-Key` made.
pub struct Earlier {
    pub request_hash: Vec<u8>,
    pub server_id: Uuid,
    pub job_id: Uuid,
}

async fn earlier(
    db: &mut PgConnection,
    user_id: Uuid,
    key: &str,
) -> Result<Option<Earlier>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT request_hash, server_id, job_id FROM idempotency_keys \
         WHERE user_id = $1 AND key = $2 AND created_at > now() - interval '1 day'",
    )
    .bind(user_id)
    .bind(key)
    .fetch_optional(db)
    .await?;
    row.map(|row| {
        Ok(Earlier {
            request_hash: row.try_get("request_hash")?,
            server_id: row.try_get("server_id")?,
            job_id: row.try_get("job_id")?,
        })
    })
    .transpose()
}

pub async fn find_earlier(
    pool: &PgPool,
    user_id: Uuid,
    key: &str,
) -> Result<Option<Earlier>, DbError> {
    let mut db = pool.acquire().await?;
    Ok(earlier(&mut db, user_id, key).await?)
}

pub struct NewServer<'a> {
    pub id: Uuid,
    pub job_id: Uuid,
    pub name: &'a str,
    pub owner_id: Uuid,
    pub node_id: Uuid,
    pub template_id: Uuid,
    pub image: &'a str,
    pub limits: Limits,
    pub process_limit: i32,
    /// The lowest free one when `None`.
    pub port: Option<u16>,
    pub variables: &'a [(String, String)],
    /// The `Idempotency-Key` and the hash of the request.
    pub key: Option<(&'a str, &'a [u8])>,
    /// The owner makes it themselves, through their budget.
    pub by_owner: bool,
}

pub enum Creation {
    Created,
    /// The key was used by a request that got there first. Nothing was created.
    Repeated(Earlier),
    NoSuchNode,
    NodeFull(NodeFull),
    BudgetFull(BudgetFull),
    /// They make it themselves and have no budget.
    NoBudget,
    NoSuchTemplate,
    /// A newer version of the template has been added.
    OldTemplate,
    /// The node has no allocation for the port that was asked for.
    NoSuchPort,
    PortTaken,
}

/// Stores a server, its variables, its port and its install job, all or nothing.
pub async fn create(pool: &PgPool, new: &NewServer<'_>, note: &Note) -> Result<Creation, DbError> {
    let mut tx = pool.begin().await?;
    if let Some((key, hash)) = new.key {
        sqlx::query("DELETE FROM idempotency_keys WHERE created_at <= now() - interval '1 day'")
            .execute(&mut *tx)
            .await?;
        // Waits here while another request with this key is still under way.
        let inserted = sqlx::query(
            "INSERT INTO idempotency_keys (user_id, key, request_hash, server_id, job_id) \
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (user_id, key) DO NOTHING",
        )
        .bind(new.owner_id)
        .bind(key)
        .bind(hash)
        .bind(new.id)
        .bind(new.job_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if inserted == 0 {
            return Ok(earlier(&mut tx, new.owner_id, key)
                .await?
                .map(Creation::Repeated)
                .ok_or_else(|| unreadable("idempotency key"))?);
        }
    }
    // Held until the server is stored, so that its version is still the latest one then and
    // the template cannot be deleted in between.
    let slug: Option<String> = sqlx::query_scalar("SELECT slug FROM templates WHERE id = $1")
        .bind(new.template_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(slug) = slug else {
        return Ok(Creation::NoSuchTemplate);
    };
    templates::lock_slug(&mut tx, &slug, true).await?;
    match templates::latest_in(&mut tx, &slug).await? {
        None => return Ok(Creation::NoSuchTemplate),
        Some(latest) if latest != new.template_id => return Ok(Creation::OldTemplate),
        Some(_) => {}
    }
    // Held until the server is stored: every server is counted against its owner's budget,
    // whoever makes it.
    let budget = budgets::lock(&mut tx, new.owner_id).await?;
    if new.by_owner {
        let Some(budget) = &budget else {
            return Ok(Creation::NoBudget);
        };
        if !budget.node_ids.contains(&new.node_id) {
            return Ok(Creation::NoSuchNode);
        }
        // The group and the way of installing, as they are now.
        let allowed: bool = sqlx::query_scalar(
            "SELECT ($2 OR NOT coalesce((t.definition->'install'->>'root')::boolean, false)) \
                AND ($3::uuid[] IS NULL OR EXISTS (SELECT 1 FROM template_group_members m \
                     WHERE m.slug = t.slug AND m.group_id = ANY($3))) \
             FROM templates t WHERE t.id = $1",
        )
        .bind(new.template_id)
        .bind(budget.root_installs)
        .bind(&budget.group_ids)
        .fetch_one(&mut *tx)
        .await?;
        if !allowed {
            return Ok(Creation::NoSuchTemplate);
        }
    }
    if let Some(budget) = &budget {
        let more = added(new.limits);
        if let Err(full) = budgets::fits(&mut tx, new.owner_id, budget, more).await? {
            return Ok(Creation::BudgetFull(full));
        }
    }
    // One create at a time on each node, so that two cannot choose the same port or take the
    // same room.
    let Some(room) = nodes::lock_room(&mut tx, new.node_id).await? else {
        return Ok(Creation::NoSuchNode);
    };
    if let Err(full) = room.take(new.limits.memory_bytes, new.limits.disk_bytes) {
        return Ok(Creation::NodeFull(full));
    }
    let wanted = new.port.map(i32::from);
    let free: Option<(String, i32)> = sqlx::query_as(
        "SELECT host(ip), port FROM allocations \
         WHERE node_id = $1 AND server_id IS NULL AND move_id IS NULL AND ($2::integer IS NULL OR port = $2) \
         GROUP BY ip, port HAVING count(*) = 2 ORDER BY port, ip LIMIT 1",
    )
    .bind(new.node_id)
    .bind(wanted)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((ip, port)) = free else {
        let known: bool = sqlx::query_scalar(
            "SELECT $2::integer IS NULL OR EXISTS \
             (SELECT 1 FROM allocations WHERE node_id = $1 AND port = $2)",
        )
        .bind(new.node_id)
        .bind(wanted)
        .fetch_one(&mut *tx)
        .await?;
        return Ok(if known {
            Creation::PortTaken
        } else {
            Creation::NoSuchPort
        });
    };
    sqlx::query(
        "INSERT INTO servers (id, name, owner_id, node_id, template_id, image, memory_bytes, \
                              cpu_percent, disk_bytes, process_limit, desired_state, made_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'running', \
                 CASE WHEN $11 THEN $3::uuid END)",
    )
    .bind(new.id)
    .bind(new.name)
    .bind(new.owner_id)
    .bind(new.node_id)
    .bind(new.template_id)
    .bind(new.image)
    .bind(new.limits.memory_bytes)
    .bind(new.limits.cpu_percent)
    .bind(new.limits.disk_bytes)
    .bind(new.process_limit)
    .bind(new.by_owner)
    .execute(&mut *tx)
    .await?;
    for (key, value) in new.variables {
        sqlx::query("INSERT INTO server_variables (server_id, key, value) VALUES ($1, $2, $3)")
            .bind(new.id)
            .bind(key)
            .bind(value)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "UPDATE allocations SET server_id = $1, is_primary = true, note = '' \
         WHERE node_id = $2 AND ip = $3::inet AND port = $4 AND server_id IS NULL AND move_id IS NULL",
    )
    .bind(new.id)
    .bind(new.node_id)
    .bind(ip)
    .bind(port)
    .execute(&mut *tx)
    .await?;
    insert_job(
        &mut tx,
        new.job_id,
        JobKind::Install,
        new.id,
        Some(new.owner_id),
        None,
        None,
    )
    .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Creation::Created)
}

/// False when there is no such server. Nothing is recorded when it has the name already.
pub async fn rename(pool: &PgPool, id: Uuid, name: &str, actor: &Actor) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let old: Option<String> =
        sqlx::query_scalar("SELECT name FROM servers WHERE id = $1 FOR NO KEY UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(old) = old else {
        return Ok(false);
    };
    if old != name {
        sqlx::query("UPDATE servers SET name = $2 WHERE id = $1")
            .bind(id)
            .bind(name)
            .execute(&mut *tx)
            .await?;
        let area = Some(ActivityArea::Settings);
        Note::server(actor, "server.rename", area, id, name)
            .with("from", old)
            .store(&mut tx)
            .await?;
        tx.commit().await?;
    }
    Ok(true)
}

/// What an admin changes of a server. `None` stays as it is.
#[derive(Default)]
pub struct AdminChange {
    pub owner_id: Option<Uuid>,
    pub memory_bytes: Option<i64>,
    pub cpu_percent: Option<i32>,
    pub disk_bytes: Option<i64>,
    pub tags: Option<Vec<String>>,
    /// Set when the owner changes their own limits through their budget: the change is made
    /// only while they still own the server, it is not suspended and they have a budget.
    pub by_owner: Option<Uuid>,
    /// The extension that asked for it, if one did.
    pub extension: Option<String>,
}

pub enum AdminChanged {
    Done,
    NoServer,
    NoUser,
    /// Asked by an owner who may not: it is suspended, or they have no budget.
    NotAllowed,
    BudgetFull(BudgetFull),
    /// A backup is being written to a storage of the old owner.
    BackupRunning,
    NodeFull(NodeFull),
}

/// What a new server of these limits adds to what its owner has.
pub(crate) fn added(limits: Limits) -> Used {
    Used {
        servers: 1,
        memory_bytes: limits.memory_bytes,
        cpu_percent: limits.cpu_percent.into(),
        disk_bytes: limits.disk_bytes,
    }
}

/// Changes and records only what differs from what is stored.
pub async fn change(
    pool: &PgPool,
    id: Uuid,
    change: AdminChange,
    actor: &Actor,
) -> Result<AdminChanged, DbError> {
    let mut tx = pool.begin().await?;
    // Also what a new backup and a new SFTP password wait for.
    let row = sqlx::query(
        "SELECT name, owner_id, node_id, memory_bytes, cpu_percent, disk_bytes, tags, suspended \
         FROM servers WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(AdminChanged::NoServer);
    };
    let old_owner: Uuid = row.try_get("owner_id")?;
    if let Some(owner) = change.by_owner {
        if old_owner != owner {
            return Ok(AdminChanged::NoServer);
        }
        if row.try_get("suspended")? {
            return Ok(AdminChanged::NotAllowed);
        }
    }
    let name: String = row.try_get("name")?;
    let area = Some(ActivityArea::Settings);
    let mut note = Note::server(actor, "server.settings", area, id, &name);
    if let Some(extension) = &change.extension {
        note = note.with("extension", extension.as_str());
    }
    let mut changed = false;

    let mut limits = serde_json::Map::new();
    let memory = change.memory_bytes.unwrap_or(row.try_get("memory_bytes")?);
    if memory != row.try_get::<i64, _>("memory_bytes")? {
        limits.insert("memory_bytes".into(), memory.into());
    }
    let cpu = change.cpu_percent.unwrap_or(row.try_get("cpu_percent")?);
    if cpu != row.try_get::<i32, _>("cpu_percent")? {
        limits.insert("cpu_percent".into(), cpu.into());
    }
    let disk = change.disk_bytes.unwrap_or(row.try_get("disk_bytes")?);
    if disk != row.try_get::<i64, _>("disk_bytes")? {
        limits.insert("disk_bytes".into(), disk.into());
    }
    // Only what is raised has to fit, on its node and on one it is moving to.
    let more_memory = memory.saturating_sub(row.try_get("memory_bytes")?);
    let more_disk = disk.saturating_sub(row.try_get("disk_bytes")?);
    // The budget before the nodes. A new owner gets the whole server, the old one only what is
    // more than before.
    let owner = change.owner_id.unwrap_or(old_owner);
    let more = if owner == old_owner {
        Used {
            servers: 0,
            memory_bytes: more_memory,
            cpu_percent: i64::from(cpu)
                .saturating_sub(row.try_get::<i32, _>("cpu_percent")?.into()),
            disk_bytes: more_disk,
        }
    } else {
        added(Limits {
            memory_bytes: memory,
            cpu_percent: cpu,
            disk_bytes: disk,
        })
    };
    let budget = budgets::lock(&mut tx, owner).await?;
    if change.by_owner.is_some() && budget.is_none() {
        return Ok(AdminChanged::NotAllowed);
    }
    if let Some(budget) = &budget
        && let Err(full) = budgets::fits(&mut tx, owner, budget, more).await?
    {
        return Ok(AdminChanged::BudgetFull(full));
    }
    if more_memory > 0 || more_disk > 0 {
        let mut on: Vec<Uuid> = sqlx::query_scalar(
            "SELECT m.to_node_id FROM server_moves m JOIN jobs j ON j.id = m.job_id \
             WHERE j.server_id = $1 AND j.status IN ('pending', 'running')",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        on.push(row.try_get("node_id")?);
        on.sort_unstable();
        for node in on {
            let room = nodes::lock_room(&mut tx, node).await?;
            if let Some(Err(full)) = room.map(|room| room.take(more_memory, more_disk)) {
                return Ok(AdminChanged::NodeFull(full));
            }
        }
    }
    if !limits.is_empty() {
        changed = true;
        note = note.with("limits", limits);
    }

    let old_tags: Vec<String> = row.try_get("tags")?;
    let tags = change.tags.unwrap_or_else(|| old_tags.clone());
    if tags != old_tags {
        changed = true;
        note = note.with("tags", tags.clone());
    }

    if owner != old_owner {
        let username: Option<String> =
            sqlx::query_scalar("SELECT username FROM users WHERE id = $1 FOR KEY SHARE")
                .bind(owner)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(username) = username else {
            return Ok(AdminChanged::NoUser);
        };
        let running: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM backups b JOIN backup_storages t ON t.id = b.storage_id \
             WHERE b.server_id = $1 AND b.status = 'running' AND t.owner_id = $2)",
        )
        .bind(id)
        .bind(old_owner)
        .fetch_one(&mut *tx)
        .await?;
        if running {
            return Ok(AdminChanged::BackupRunning);
        }
        sqlx::query(
            "UPDATE servers SET backup_storage_id = NULL WHERE id = $1 AND backup_storage_id IN \
             (SELECT id FROM backup_storages WHERE owner_id = $2)",
        )
        .bind(id)
        .bind(old_owner)
        .execute(&mut *tx)
        .await?;
        // An owner is no member, and the old one keeps nothing.
        sqlx::query("DELETE FROM server_members WHERE server_id = $1 AND user_id IN ($2, $3)")
            .bind(id)
            .bind(old_owner)
            .bind(owner)
            .execute(&mut *tx)
            .await?;
        // An admin's password still opens what it opened. Open sessions end with theirs.
        sqlx::query(
            "DELETE FROM sftp_credentials c USING users u \
             WHERE c.server_id = $1 AND c.user_id = $2 AND u.id = c.user_id AND NOT u.is_admin",
        )
        .bind(id)
        .bind(old_owner)
        .execute(&mut *tx)
        .await?;
        // A private network is its owner's alone.
        crate::private_networks::leave_for_owner(&mut tx, id, &name, actor).await?;
        changed = true;
        note = note.with("owner", username);
    }

    if changed {
        // Who made it may delete it only while it stays theirs.
        sqlx::query(
            "UPDATE servers SET owner_id = $2, memory_bytes = $3, cpu_percent = $4, \
                    disk_bytes = $5, tags = $6, \
                    made_by = CASE WHEN owner_id = $2 THEN made_by END \
             WHERE id = $1",
        )
        .bind(id)
        .bind(owner)
        .bind(memory)
        .bind(cpu)
        .bind(disk)
        .bind(&tags)
        .execute(&mut *tx)
        .await?;
        note.store(&mut tx).await?;
        tx.commit().await?;
    }
    Ok(AdminChanged::Done)
}

/// Suspends a server, which also makes off what is wanted of it, or lifts that. Returns
/// whether anything changed, and `None` when there is no such server.
pub async fn set_suspended(
    pool: &PgPool,
    id: Uuid,
    suspended: bool,
    actor: &Actor,
) -> Result<Option<bool>, DbError> {
    let mut tx = pool.begin().await?;
    let row: Option<(String, bool)> =
        sqlx::query_as("SELECT name, suspended FROM servers WHERE id = $1 FOR NO KEY UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((name, was)) = row else {
        return Ok(None);
    };
    if was == suspended {
        return Ok(Some(false));
    }
    sqlx::query(
        "UPDATE servers SET suspended = $2, desired_state = CASE \
             WHEN $2 AND desired_state <> 'deleted' THEN 'offline' ELSE desired_state END \
         WHERE id = $1",
    )
    .bind(id)
    .bind(suspended)
    .execute(&mut *tx)
    .await?;
    let action = if suspended {
        "server.suspend"
    } else {
        "server.unsuspend"
    };
    let area = Some(ActivityArea::Settings);
    Note::server(actor, action, area, id, &name)
        .store(&mut tx)
        .await?;
    tx.commit().await?;
    Ok(Some(true))
}

/// Records a wish to have the server running or off, with the entry for the action that
/// wishes it. A deletion is never taken back.
pub async fn set_desired(
    pool: &PgPool,
    id: Uuid,
    desired: Desired,
    note: Option<&Note>,
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE servers SET desired_state = $2 WHERE id = $1 AND desired_state <> 'deleted'",
    )
    .bind(id)
    .bind(desired.as_str())
    .execute(&mut *tx)
    .await?;
    if let Some(note) = note {
        note.store(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// What a node reported about a server.
pub struct Observed<'a> {
    pub state: State,
    pub changed_at: OffsetDateTime,
    pub started_at: Option<OffsetDateTime>,
    pub exit_code: Option<i64>,
    pub out_of_memory: bool,
    pub problem: Option<&'a str>,
    pub asleep: bool,
}

/// Turns sleep on, off or to another time. Turning it off ends a sleep: the server is then
/// plainly off, and wanted so.
pub async fn set_sleep(
    pool: &PgPool,
    id: Uuid,
    after_minutes: Option<i16>,
    note: &Note,
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE servers SET sleep_after_minutes = $2, \
             asleep = asleep AND $2::smallint IS NOT NULL, \
             desired_state = CASE WHEN asleep AND $2::smallint IS NULL AND desired_state = 'running' \
                                  THEN 'offline' ELSE desired_state END \
         WHERE id = $1",
    )
    .bind(id)
    .bind(after_minutes)
    .execute(&mut *tx)
    .await?;
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

/// `note` is for a change that is worth an entry. What the node says is stored even if the entry
/// cannot be, and why it could not is returned.
pub async fn record_status(
    pool: &PgPool,
    id: Uuid,
    seen: &Observed<'_>,
    note: Option<&Note>,
) -> Result<Option<DbError>, DbError> {
    let mut tx = pool.begin().await?;
    // The lock makes a second report wait, so that one change makes one mark.
    let before: Option<String> =
        sqlx::query_scalar("SELECT observed_state FROM servers WHERE id = $1 FOR NO KEY UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(before) = before.as_deref().and_then(State::parse) {
        crate::history::mark(&mut tx, id, before, seen).await?;
    }
    if seen.state == State::Crashed {
        crate::notifications::crashed(&mut tx, id, seen.exit_code, seen.out_of_memory).await?;
    }
    sqlx::query(
        "UPDATE servers SET observed_state = $2, state_changed_at = $3, started_at = $4, \
                            exit_code = $5, out_of_memory = $6, problem = $7, asleep = $8, \
             desired_state = CASE WHEN asleep AND NOT $8 AND desired_state = 'running' \
                     AND $2 IN ('created', 'installing', 'install_failed', 'offline') \
                 THEN 'offline' ELSE desired_state END \
         WHERE id = $1",
    )
    .bind(id)
    .bind(seen.state.as_str())
    .bind(seen.changed_at)
    .bind(seen.started_at)
    .bind(seen.exit_code)
    .bind(seen.out_of_memory)
    .bind(seen.problem)
    .bind(seen.asleep)
    .execute(&mut *tx)
    .await?;
    let mut lost = None;
    if let Some(note) = note {
        let mut savepoint = tx.begin().await?;
        match note.store(&mut savepoint).await {
            Ok(()) => savepoint.commit().await?,
            // Fails when the database is gone, and then the whole report is tried again.
            Err(error) => {
                savepoint.rollback().await?;
                lost = Some(error);
            }
        }
    }
    tx.commit().await?;
    Ok(lost)
}

macro_rules! job_columns {
    () => {
        "id, kind, server_id, status, progress, error, created_at, finished_at"
    };
}

fn kind_name(kind: JobKind) -> &'static str {
    match kind {
        JobKind::Install => "install",
        JobKind::Reinstall => "reinstall",
        JobKind::Delete => "delete",
        JobKind::Compress => "compress",
        JobKind::Extract => "extract",
        JobKind::Backup => "backup",
        JobKind::Restore => "restore",
        JobKind::Move => "move",
        JobKind::Clone => "clone",
        JobKind::Import => "import",
    }
}

fn job_from_row(row: &PgRow) -> Result<Job, sqlx::Error> {
    let kind = match row.try_get::<&str, _>("kind")? {
        "install" => JobKind::Install,
        "reinstall" => JobKind::Reinstall,
        "delete" => JobKind::Delete,
        "compress" => JobKind::Compress,
        "extract" => JobKind::Extract,
        "backup" => JobKind::Backup,
        "restore" => JobKind::Restore,
        "move" => JobKind::Move,
        "clone" => JobKind::Clone,
        "import" => JobKind::Import,
        _ => return Err(unreadable("job kind")),
    };
    let status = match row.try_get::<&str, _>("status")? {
        "pending" => JobStatus::Pending,
        "running" => JobStatus::Running,
        "succeeded" => JobStatus::Succeeded,
        "failed" => JobStatus::Failed,
        _ => return Err(unreadable("job status")),
    };
    Ok(Job {
        id: row.try_get("id")?,
        kind,
        server_id: row.try_get("server_id")?,
        status,
        progress: row.try_get("progress")?,
        error: row.try_get("error")?,
        created_at: row.try_get("created_at")?,
        finished_at: row.try_get("finished_at")?,
    })
}

fn optional_job(row: Option<PgRow>) -> Result<Option<Job>, DbError> {
    Ok(row.as_ref().map(job_from_row).transpose()?)
}

pub async fn job(pool: &PgPool, id: Uuid) -> Result<Option<Job>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT ",
        job_columns!(),
        " FROM jobs WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    optional_job(row)
}

/// The job that holds the whole server, that is not finished: an install, a reinstall, a
/// deletion or a restore. There is at most one.
pub async fn open_job(pool: &PgPool, server_id: Uuid) -> Result<Option<Job>, DbError> {
    let mut connection = pool.acquire().await?;
    open_job_in(&mut connection, server_id).await
}

/// [`open_job`] on a connection, for a caller that holds the server's row.
pub(crate) async fn open_job_in(
    connection: &mut sqlx::PgConnection,
    server_id: Uuid,
) -> Result<Option<Job>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT ",
        job_columns!(),
        " FROM jobs WHERE server_id = $1 AND status IN ('pending', 'running') \
           AND kind IN ('install', 'reinstall', 'delete', 'restore', 'move', 'import', 'clone')"
    ))
    .bind(server_id)
    .fetch_optional(connection)
    .await?;
    optional_job(row)
}

/// The latest job on the server as a whole, not on some of its files.
pub async fn latest_job(pool: &PgPool, server_id: Uuid) -> Result<Option<Job>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT ",
        job_columns!(),
        " FROM jobs WHERE server_id = $1 \
         AND kind IN ('install', 'reinstall', 'delete', 'move', 'import', 'clone') \
         ORDER BY id DESC LIMIT 1"
    ))
    .bind(server_id)
    .fetch_optional(pool)
    .await?;
    optional_job(row)
}

/// Marks a pending job as running. `None` when it was not pending.
pub async fn start_job(pool: &PgPool, id: Uuid) -> Result<Option<Job>, DbError> {
    let row = sqlx::query(concat!(
        "UPDATE jobs SET status = 'running' WHERE id = $1 AND status = 'pending' RETURNING ",
        job_columns!()
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    optional_job(row)
}

/// Ends an open job, as failed when there is an error. `None` when it had ended already.
pub async fn finish_job(
    pool: &PgPool,
    id: Uuid,
    error: Option<&str>,
) -> Result<Option<Job>, DbError> {
    let row = sqlx::query(concat!(
        "UPDATE jobs SET status = CASE WHEN $2::text IS NULL THEN 'succeeded' ELSE 'failed' END, \
                         error = $2, finished_at = now() \
         WHERE id = $1 AND status IN ('pending', 'running') RETURNING ",
        job_columns!()
    ))
    .bind(id)
    .bind(error)
    .fetch_optional(pool)
    .await?;
    optional_job(row)
}

pub(crate) async fn insert_job(
    db: &mut PgConnection,
    id: Uuid,
    kind: JobKind,
    server_id: Uuid,
    user_id: Option<Uuid>,
    restores: Option<Uuid>,
    change: Option<Uuid>,
) -> Result<Option<Job>, sqlx::Error> {
    // While a change is open, this opens no job but the change's own, and none for a change
    // that is over.
    let row = sqlx::query(concat!(
        "INSERT INTO jobs (id, kind, server_id, created_by, backup_id) \
         SELECT $1::uuid, $2::text, $3::uuid, $4::uuid, $5::uuid \
         WHERE CASE WHEN $6::uuid IS NULL \
                    THEN NOT EXISTS (SELECT 1 FROM server_changes \
                                     WHERE server_id = $3 AND finished_at IS NULL) \
                    ELSE EXISTS (SELECT 1 FROM server_changes \
                                 WHERE server_id = $3 AND finished_at IS NULL AND id = $6) END \
         RETURNING ",
        job_columns!()
    ))
    .bind(id)
    .bind(kind_name(kind))
    .bind(server_id)
    .bind(user_id)
    .bind(restores)
    .bind(change)
    .fetch_optional(db)
    .await?;
    row.as_ref().map(job_from_row).transpose()
}

/// Who opens a job.
#[derive(Clone, Copy, Debug)]
pub struct Opener {
    pub user_id: Uuid,
    /// Only for a server they made through their budget and may delete, asked again once the
    /// server is locked: it may have got another owner since.
    pub only_made: bool,
}

impl From<Uuid> for Opener {
    fn from(user_id: Uuid) -> Self {
        Self {
            user_id,
            only_made: false,
        }
    }
}

/// Opens a reinstall or delete job. A delete ends an install that is under way, and that
/// job is returned beside the new one. `None` when other work is under way, the server's
/// state does not allow it, or it is no longer the opener's. A deletion also becomes the
/// server's desired state.
pub async fn open(
    pool: &PgPool,
    job_id: Uuid,
    kind: JobKind,
    server_id: Uuid,
    by: impl Into<Opener>,
    note: &Note,
    change: Option<Uuid>,
) -> Result<Option<(Job, Option<Job>)>, DbError> {
    let Opener { user_id, only_made } = by.into();
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT desired_state, observed_state FROM servers WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(server_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    // A statement of its own, so that it sees what was stored while the lock was waited for.
    if only_made && !budgets::may_delete(&mut tx, user_id, server_id).await? {
        return Ok(None);
    }
    if kind != JobKind::Delete {
        let allowed = row.try_get::<&str, _>("desired_state")? != "deleted"
            && matches!(
                row.try_get::<&str, _>("observed_state")?,
                "install_failed" | "offline" | "crashed"
            );
        // Both empty the directory that an archive or backup job works in.
        let archiving: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE server_id = $1 \
             AND status IN ('pending', 'running') AND kind IN ('compress', 'extract', 'backup'))",
        )
        .bind(server_id)
        .fetch_one(&mut *tx)
        .await?;
        if !allowed || archiving {
            return Ok(None);
        }
    }
    let interrupted = if kind == JobKind::Delete {
        let row = sqlx::query(concat!(
            "UPDATE jobs SET status = 'failed', finished_at = now(), \
                             error = 'Interrupted because the server is being deleted.' \
             WHERE server_id = $1 AND kind IN ('install', 'reinstall') \
               AND status IN ('pending', 'running') \
             RETURNING ",
            job_columns!()
        ))
        .bind(server_id)
        .fetch_optional(&mut *tx)
        .await?;
        // Nobody is told about these: whoever waits for one asks for it.
        sqlx::query(
            "UPDATE jobs SET status = 'failed', finished_at = now(), \
                             error = 'Interrupted because the server is being deleted.' \
             WHERE server_id = $1 AND kind IN ('compress', 'extract', 'backup', 'restore', 'import') \
               AND status IN ('pending', 'running')",
        )
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE backups SET status = 'failed', finished_at = now(), \
                                log = 'Interrupted because the server is being deleted.' \
             WHERE server_id = $1 AND status = 'running'",
        )
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
        row.as_ref().map(job_from_row).transpose()?
    } else {
        None
    };
    let inserted = insert_job(
        &mut tx,
        job_id,
        kind,
        server_id,
        Some(user_id),
        None,
        change,
    );
    let job = match inserted.await {
        Ok(Some(job)) => job,
        Ok(None) => return Ok(None),
        Err(error)
            if error.as_database_error().and_then(|e| e.constraint()) == Some("jobs_open_key") =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    if kind == JobKind::Delete {
        sqlx::query("UPDATE servers SET desired_state = 'deleted' WHERE id = $1")
            .bind(server_id)
            .execute(&mut *tx)
            .await?;
    }
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Some((job, interrupted)))
}

/// Opens a compress or extract job. `None` when the server has one, or is being installed or
/// deleted. The partial unique index is what allows only one.
pub async fn open_archive(
    pool: &PgPool,
    job_id: Uuid,
    kind: JobKind,
    server_id: Uuid,
    user_id: Uuid,
    note: &Note,
    change: Option<Uuid>,
) -> Result<Option<Job>, DbError> {
    let mut tx = pool.begin().await?;
    // The lock that `open` takes, so that a delete cannot slip in between.
    let free: Option<bool> = sqlx::query_scalar(
        "SELECT desired_state <> 'deleted' AND observed_state <> 'installing' \
         FROM servers WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(server_id)
    .fetch_optional(&mut *tx)
    .await?;
    let installing: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE server_id = $1 \
         AND status IN ('pending', 'running') \
         AND kind IN ('install', 'reinstall', 'delete', 'restore', 'move', 'import', 'clone'))",
    )
    .bind(server_id)
    .fetch_one(&mut *tx)
    .await?;
    if free != Some(true) || installing {
        return Ok(None);
    }
    let inserted = insert_job(
        &mut tx,
        job_id,
        kind,
        server_id,
        Some(user_id),
        None,
        change,
    );
    let job = match inserted.await {
        Ok(Some(job)) => job,
        Ok(None) => return Ok(None),
        Err(error)
            if error.as_database_error().and_then(|e| e.constraint())
                == Some("jobs_open_archive_key") =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    note.store(&mut tx).await?;
    tx.commit().await?;
    Ok(Some(job))
}

/// The server's compress, extract, backup or restore job that is not finished. There is at most
/// one.
pub async fn open_archive_job(pool: &PgPool, server_id: Uuid) -> Result<Option<Job>, DbError> {
    let row = sqlx::query(concat!(
        "SELECT ",
        job_columns!(),
        " FROM jobs WHERE server_id = $1 AND status IN ('pending', 'running') \
           AND kind IN ('compress', 'extract', 'backup', 'restore', 'import')"
    ))
    .bind(server_id)
    .fetch_optional(pool)
    .await?;
    optional_job(row)
}

/// Marks an open archive, backup or restore job of this server as running, this far along. Progress never goes
/// back.
pub async fn archive_progress(
    pool: &PgPool,
    id: Uuid,
    server_id: Uuid,
    progress: i16,
) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE jobs SET status = 'running', progress = greatest(coalesce(progress, 0), $3) \
         WHERE id = $1 AND server_id = $2 AND status IN ('pending', 'running') \
           AND kind IN ('compress', 'extract', 'backup', 'restore', 'import')",
    )
    .bind(id)
    .bind(server_id)
    .bind(progress.clamp(0, 100))
    .execute(pool)
    .await?;
    Ok(())
}

/// Ends an open archive or restore job of this server, as failed when there is an error. After a
/// restore that worked the server is off, and wanted so: nothing starts it by itself.
pub async fn finish_archive(
    pool: &PgPool,
    id: Uuid,
    server_id: Uuid,
    error: Option<&str>,
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    // The server before its jobs, the order in which `open` locks them.
    sqlx::query("SELECT 1 FROM servers WHERE id = $1 FOR NO KEY UPDATE")
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    let kind: Option<String> = sqlx::query_scalar(
        "UPDATE jobs SET status = CASE WHEN $3::text IS NULL THEN 'succeeded' ELSE 'failed' END, \
                         progress = CASE WHEN $3::text IS NULL THEN 100 ELSE progress END, \
                         error = $3, finished_at = now() \
         WHERE id = $1 AND server_id = $2 AND status IN ('pending', 'running') \
           AND kind IN ('compress', 'extract', 'restore', 'import') RETURNING kind",
    )
    .bind(id)
    .bind(server_id)
    .bind(error)
    .fetch_optional(&mut *tx)
    .await?;
    if matches!(kind.as_deref(), Some("restore" | "import")) && error.is_none() {
        sqlx::query(
            "UPDATE servers SET desired_state = 'offline', observed_state = 'offline', \
                                asleep = false, state_changed_at = now(), started_at = NULL, exit_code = NULL, \
                                out_of_memory = false, problem = NULL \
             WHERE id = $1 AND desired_state <> 'deleted'",
        )
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Opens an import from another host into a server that is off and has no other job. None
/// otherwise.
pub async fn open_import(
    pool: &PgPool,
    job_id: Uuid,
    server_id: Uuid,
    user_id: Uuid,
    note: &Note,
) -> Result<Option<Job>, DbError> {
    let mut tx = pool.begin().await?;
    let off: Option<bool> = sqlx::query_scalar(
        "SELECT desired_state <> 'deleted' \
                AND observed_state IN ('install_failed', 'offline', 'crashed') \
         FROM servers WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(server_id)
    .fetch_optional(&mut *tx)
    .await?;
    let working: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE server_id = $1 AND status IN ('pending', 'running'))",
    )
    .bind(server_id)
    .fetch_one(&mut *tx)
    .await?;
    if off != Some(true) || working {
        return Ok(None);
    }
    let job = insert_job(
        &mut tx,
        job_id,
        JobKind::Import,
        server_id,
        Some(user_id),
        None,
        None,
    )
    .await?;
    if job.is_some() {
        note.store(&mut tx).await?;
        tx.commit().await?;
    }
    Ok(job)
}

/// Forgets a server whose node has removed it, frees its ports and ends its delete job. Its
/// backups and databases are marked, and stay until what they stand for has been removed.
pub async fn remove(pool: &PgPool, server_id: Uuid) -> Result<Option<Job>, DbError> {
    let mut tx = pool.begin().await?;
    // The server before its jobs, the order in which `open` locks them.
    sqlx::query("SELECT 1 FROM servers WHERE id = $1 FOR UPDATE")
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    let row = sqlx::query(concat!(
        "UPDATE jobs SET status = 'succeeded', finished_at = now() \
         WHERE server_id = $1 AND kind IN ('install', 'reinstall', 'delete') \
           AND status IN ('pending', 'running') RETURNING ",
        job_columns!()
    ))
    .bind(server_id)
    .fetch_optional(&mut *tx)
    .await?;
    sqlx::query("UPDATE backups SET status = 'deleting' WHERE server_id = $1")
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE databases SET status = 'deleting' WHERE server_id = $1")
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    // The allocations' foreign key frees the ports.
    sqlx::query("DELETE FROM servers WHERE id = $1")
        .bind(server_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    optional_job(row)
}

/// Servers whose job may need to be sent to the node again: installs the node has not
/// begun, and deletions it has not confirmed.
pub async fn unsent_jobs(pool: &PgPool, older_than: Duration) -> Result<Vec<Uuid>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT server_id FROM jobs \
         WHERE ((status = 'pending' AND kind IN ('install', 'reinstall')) \
                OR (kind = 'delete' AND status IN ('pending', 'running'))) \
         AND created_at <= $1",
    )
    .bind(OffsetDateTime::now_utc() - older_than)
    .fetch_all(pool)
    .await?)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::{latest_templates, store_template};
    use crate::PgPool;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_template_gets_a_version_only_when_it_changed(pool: PgPool) {
        let store = |definition: &'static str| {
            let pool = pool.clone();
            async move {
                store_template(&pool, Uuid::now_v7(), "game", definition, None)
                    .await
                    .expect("stored");
            }
        };
        // At once, as two panels would.
        tokio::join!(store(r#"{"a":1,"b":2}"#), store(r#"{"a":1,"b":2}"#));
        store(r#"{ "b": 2, "a": 1 }"#).await;
        let versions = async || {
            sqlx::query_scalar::<_, i32>("SELECT version FROM templates ORDER BY version")
                .fetch_all(&pool)
                .await
                .expect("versions")
        };
        assert_eq!(versions().await, [1]);
        store(r#"{"a":2}"#).await;
        // Going back is a change too.
        store(r#"{"a":1,"b":2}"#).await;
        assert_eq!(versions().await, [1, 2, 3]);
        let latest = latest_templates(&pool, None, 10).await.expect("latest");
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].version, 3);
    }
}
