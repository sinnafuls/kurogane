//! Queueing servers and copying them: a server without an install, `apply`, then `import`.

use std::{
    collections::{BTreeMap, HashMap, HashSet, hash_map::Entry},
    sync::{Arc, PoisonError},
    time::Duration,
};

use kurogane_core::{
    ErrorCode, FieldError, Permission,
    account::ActivityArea,
    api::{JobKind, JobStatus, Limits},
    migration::{CopyServers, CopyStatus, Copying, PersonLink},
};
use kurogane_db::{
    audit::{Actor, Note},
    links,
    migrations::{self as db, Creation, NewCopy, Port, Queued},
    servers,
    users::{self, CreateUserError, NewUser},
};
use kurogane_proto::v1::{self, backup_request::Operation};
use kurogane_template::{check_total, egg};
use serde_json::json;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use tokio::sync::watch;
use uuid::Uuid;

use super::{Running, Session, conflict, gone, host_of, invalid, is_fingerprint, map, source};
use crate::{
    AppState, Problem, admin,
    api::{
        servers::{PROCESS_LIMIT, check_limits},
        templates::{bounded, has_nul, suggested_group},
    },
    auth::{record, secrets},
    email::{self, Letter},
    hub::CommandError,
    supervisor,
};

const MOST_AT_ONCE: usize = 50;
/// How often a running copy is looked at.
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// How long a link to set a password works, as for a reset.
const LINK_LASTS: time::Duration = time::Duration::days(1);

/// The admin who asks.
#[derive(Clone)]
pub(crate) struct Asker {
    pub user_id: Uuid,
    pub actor: Actor,
}

/// Someone of the source, matched here by address.
struct Person {
    username: String,
    email: String,
}

/// A server that has been read and checked, but for the accounts.
struct Plan {
    source_id: String,
    name: String,
    definition: String,
    image: String,
    command: Option<String>,
    variables: Vec<(String, String)>,
    limits: Limits,
    ports: Vec<Port>,
    features: map::Features,
    owner: i64,
    members: Vec<(i64, Vec<String>)>,
    schedules: Vec<kurogane_core::schedules::Schedule>,
    /// The first 8 characters of its UUID are part of its SFTP username.
    uuid: Uuid,
    notes: Vec<String>,
}

fn unread(error: source::SourceError) -> Problem {
    conflict(error.to_string())
}

/// Checks everything first, so that a refusal leaves nothing behind.
pub(crate) async fn begin(
    state: &AppState,
    asker: Asker,
    id: Uuid,
    request: CopyServers,
) -> Result<Copying, Problem> {
    let row = db::find(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let session = state.migrations.session(id).ok_or_else(gone)?;
    if !(1..=MOST_AT_ONCE).contains(&request.servers.len()) {
        return Err(invalid("servers", "Choose from 1 to 50 servers."));
    }
    let chosen: HashSet<&str> = request
        .servers
        .iter()
        .map(|s| s.source_id.as_str())
        .collect();
    if chosen.len() != request.servers.len() {
        return Err(invalid("servers", "Choose each server once."));
    }
    if !is_fingerprint(&request.fingerprint) {
        return Err(invalid(
            "fingerprint",
            "Use the host key as SHA256: and base64.",
        ));
    }
    if crate::schedules::times::zone(&request.time_zone).is_none() {
        return Err(invalid(
            "time_zone",
            "Use the name of a time zone, such as Europe/London.",
        ));
    }
    if !servers::node_exists(&state.db, request.node_id).await? {
        return Err(invalid("node_id", "There is no such node."));
    }
    if !state.hub.is_online(request.node_id) {
        return Err(Problem::new(
            ErrorCode::NodeOffline,
            "The node is not connected.",
        ));
    }

    // Read anew: the lists may be hours old.
    let all = session.source.servers().await.map_err(unread)?;
    let people = session.source.users().await.map_err(unread)?;
    let people: HashMap<i64, Person> = people
        .into_iter()
        .map(|user| {
            let person = Person {
                username: user.username,
                email: user.email.trim().to_owned(),
            };
            (user.id, person)
        })
        .collect();

    let mut eggs: HashMap<(i64, i64), source::Egg> = HashMap::new();
    let mut plans = Vec::new();
    let mut errors: Vec<FieldError> = Vec::new();
    let mut source_node = None;
    for (n, asked) in request.servers.iter().enumerate() {
        let field = |name: &str| format!("servers.{n}.{name}");
        let server = all
            .iter()
            .find(|s| s.uuid.to_string() == asked.source_id)
            .ok_or_else(|| invalid(&field("source_id"), "There is no such server there."))?;
        if *source_node.get_or_insert(server.node) != server.node {
            return Err(invalid("servers", "Choose servers of one node at a time."));
        }
        let node = session.nodes.iter().find(|node| node.id == server.node);
        let owner = people.get(&server.user);
        let owner_row = owner.map(|p| source::User {
            id: server.user,
            username: p.username.clone(),
            email: p.email.clone(),
        });
        let shown = map::shown(&server.name);
        if let Some(problem) = super::problems(server, node, owner_row.as_ref()).first() {
            return Err(conflict(format!("{shown} cannot be copied. {problem}")));
        }
        let now_doing = session
            .source
            .resources(server.uuid)
            .await
            .map_err(unread)?;
        if now_doing.current_state != "offline" && !asked.accept_running {
            return Err(conflict(format!(
                "{shown} is not off on the other panel. Stop it there, or copy it anyway."
            )));
        }
        let of = (server.nest, server.egg);
        if let Entry::Vacant(slot) = eggs.entry(of) {
            slot.insert(session.source.egg(of.0, of.1).await.map_err(unread)?);
        }
        let Some(egg) = eggs.get(&of) else {
            return Err(Problem::internal(&"the egg was just read"));
        };
        let features = session
            .source
            .client_server(server.uuid)
            .await
            .map_err(unread)?
            .egg_features
            .unwrap_or_default();
        let schedules = session
            .source
            .schedules(server.uuid)
            .await
            .map_err(unread)?;

        let text = map::egg_file(egg, &features);
        let imported = bounded(state, move || {
            let import = egg::import(&text).map_err(|e| supervisor::clean(&e.to_string()));
            Ok(import.and_then(|import| {
                let value = serde_json::to_value(&import.template).map_err(|e| e.to_string())?;
                if has_nul(&value) {
                    return Err("A text of the egg holds the NUL character.".to_owned());
                }
                let definition =
                    serde_json::to_string(&import.template).map_err(|e| e.to_string())?;
                Ok((import.template, definition))
            }))
        })
        .await?;
        let (template, definition) = match imported {
            Ok(imported) => imported,
            Err(why) => return Err(conflict(format!("{shown} cannot be copied. {why}"))),
        };

        let mut notes = Vec::new();
        let limits = asked.limits.unwrap_or_else(|| map::limits(&server.limits));
        let mut wrong = Vec::new();
        check_limits(limits, &mut wrong);
        errors.extend(wrong.into_iter().map(|e| FieldError {
            field: field(&e.field),
            message: e.message,
        }));
        let name = map::name(&server.name, &mut notes);
        let startup = map::startup(server, egg, &template, &mut notes);
        let mut variables = startup.variables;
        let given: BTreeMap<String, String> = variables.iter().cloned().collect();
        if check_total(&given).is_err() {
            notes.push("Its values are too long together, so the defaults are used.".to_owned());
            variables.clear();
        }
        let ports = map::ports(server, &mut notes);
        let features = map::features(server, &mut notes);
        if server.limits.swap != 0 {
            notes.push("Swap is not carried over.".to_owned());
        }
        if server
            .limits
            .threads
            .as_deref()
            .is_some_and(|t| !t.is_empty())
        {
            notes.push("Pinning to CPU cores is not carried over.".to_owned());
        }
        let inherits = !egg.config["extends"].is_null() || !egg.script["extends"].is_null();
        if inherits {
            notes.push(
                "Its egg takes settings from another, whose list of hidden files cannot be read. \
                 Such files may be missing."
                    .to_owned(),
            );
        }
        if egg.config["file_denylist"]
            .as_array()
            .is_some_and(|list| !list.is_empty())
        {
            notes.push("Files that its egg hides are not copied.".to_owned());
        }
        let schedules = map::schedules(
            &schedules,
            &request.time_zone,
            OffsetDateTime::now_utc().truncate_to_microsecond(),
            &mut notes,
        );
        let members = server
            .subusers()
            .filter(|subuser| subuser.user_id != server.user)
            .filter_map(|subuser| {
                let known = people
                    .get(&subuser.user_id)
                    .is_some_and(|p| admin::check_email(&p.email).is_ok());
                if !known {
                    notes.push(
                        "A member whose email address is not accepted here is left out.".to_owned(),
                    );
                }
                known.then(|| (subuser.user_id, subuser.permissions.clone()))
            })
            .collect();
        plans.push(Plan {
            source_id: asked.source_id.clone(),
            name,
            image: startup.image,
            command: startup.command,
            definition,
            variables,
            limits,
            ports,
            features,
            owner: server.user,
            members,
            schedules,
            uuid: server.uuid,
            notes,
        });
    }
    if !errors.is_empty() {
        return Err(Problem::validation(errors));
    }
    let wanted: usize = plans.iter().map(|plan| plan.ports.len()).sum();
    let free = db::free_ports(&state.db, request.node_id).await?;
    if i64::try_from(wanted).unwrap_or(i64::MAX) > free {
        return Err(Problem::new(
            ErrorCode::PortTaken,
            "The node does not have enough free ports.",
        ));
    }
    let node = session
        .nodes
        .iter()
        .find(|node| Some(node.id) == source_node)
        .ok_or_else(|| conflict("The node is not in the list."))?;
    let endpoint = Endpoint {
        host: host_of(node)
            .ok_or_else(|| conflict("That node has no usable SFTP address."))?
            .to_owned(),
        port: node.daemon_sftp,
        fingerprint: request.fingerprint,
    };
    let from = reqwest::Url::parse(&row.url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default();

    // In its own task, so that accounts are never made for copies that are then not queued.
    let state = state.clone();
    let node_id = request.node_id;
    tokio::spawn(
        async move { queue(&state, asker, id, node_id, endpoint, from, &people, plans).await },
    )
    .await
    .map_err(|e| Problem::internal(&e))?
}

/// Where a source node serves files.
#[derive(Clone)]
struct Endpoint {
    host: String,
    port: u16,
    fingerprint: String,
}

/// Everything a copy needs, once the request is answered.
struct Job {
    item_id: Uuid,
    migration_id: Uuid,
    asker: Asker,
    endpoint: Endpoint,
    from: String,
    server: NewCopy,
    definition: String,
}

#[allow(clippy::too_many_arguments)]
async fn queue(
    state: &AppState,
    asker: Asker,
    migration_id: Uuid,
    node_id: Uuid,
    endpoint: Endpoint,
    from: String,
    people: &HashMap<i64, Person>,
    plans: Vec<Plan>,
) -> Result<Copying, Problem> {
    let _turn = state.migrations.queueing.lock().await;
    let under_way: HashSet<String> = db::items(&state.db, migration_id)
        .await?
        .into_iter()
        .filter(|item| matches!(item.status, CopyStatus::Waiting | CopyStatus::Copying))
        .map(|item| item.source_id)
        .collect();
    if plans.iter().any(|plan| under_way.contains(&plan.source_id)) {
        return Err(conflict("One of these servers is being copied already."));
    }

    // Asked before any account is made, so that no link is lost to a forgotten key.
    let signs_in_as = state
        .migrations
        .session(migration_id)
        .ok_or_else(gone)?
        .username
        .clone();
    let mut accounts: HashMap<String, (Uuid, String)> = HashMap::new();
    let mut links = Vec::new();
    let mut queued = Vec::new();
    let mut jobs = Vec::new();
    for mut plan in plans {
        let (owner_id, _) =
            account(state, &asker, people, plan.owner, &mut accounts, &mut links).await?;
        let mut members: Vec<(Uuid, Vec<Permission>)> = Vec::new();
        for (source_id, names) in &plan.members {
            let (user_id, username) =
                account(state, &asker, people, *source_id, &mut accounts, &mut links).await?;
            if user_id == owner_id || members.iter().any(|(known, _)| *known == user_id) {
                continue;
            }
            let permissions = map::permissions(&username, names, &mut plan.notes);
            if !permissions.is_empty() {
                members.push((user_id, permissions));
            }
        }
        let item_id = Uuid::now_v7();
        queued.push(Queued {
            id: item_id,
            source_id: plan.source_id,
            name: plan.name.clone(),
            notes: plan.notes,
        });
        jobs.push((
            Job {
                item_id,
                migration_id,
                asker: asker.clone(),
                endpoint: endpoint.clone(),
                from: from.clone(),
                definition: plan.definition,
                server: NewCopy {
                    item_id,
                    server_id: Uuid::now_v7(),
                    job_id: Uuid::now_v7(),
                    name: plan.name,
                    owner_id,
                    created_by: asker.user_id,
                    node_id,
                    // Found or added when the copy begins.
                    template_id: Uuid::nil(),
                    image: plan.image,
                    command: plan.command,
                    limits: plan.limits,
                    process_limit: PROCESS_LIMIT,
                    variables: plan.variables,
                    ports: plan.ports,
                    // Known when the copy begins.
                    spared: Vec::new(),
                    database_limit: plan.features.databases,
                    backup_limit: plan.features.backups,
                    port_limit: plan.features.ports,
                    members,
                    schedules: plan.schedules,
                },
            },
            sftp_username(&signs_in_as, plan.uuid),
        ));
    }
    db::queue(&state.db, migration_id, &queued).await?;
    // All of them are known before the first begins and chooses its ports.
    let mut begin = Vec::new();
    {
        let mut running = state
            .migrations
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for (job, username) in jobs {
            let (cancel, cancelled) = watch::channel(false);
            let ports = job.server.ports.iter();
            let copy = Running {
                cancel,
                node_id,
                ports: ports.map(|port| i32::from(port.number)).collect(),
            };
            running.insert(job.item_id, copy);
            begin.push(run(state.clone(), job, username, cancelled));
        }
    }
    for copy in begin {
        tokio::spawn(copy);
    }
    let ids: HashSet<Uuid> = queued.iter().map(|item| item.id).collect();
    let mut all = db::items(&state.db, migration_id).await?;
    all.retain(|item| ids.contains(&item.id));
    Ok(Copying {
        servers: all,
        links,
    })
}

fn sftp_username(username: &str, server: Uuid) -> String {
    let short: String = server.simple().to_string().chars().take(8).collect();
    format!("{username}.{short}")
}

/// The account with this person's address, made when there is none.
async fn account(
    state: &AppState,
    asker: &Asker,
    people: &HashMap<i64, Person>,
    source_id: i64,
    known: &mut HashMap<String, (Uuid, String)>,
    links: &mut Vec<PersonLink>,
) -> Result<(Uuid, String), Problem> {
    let person = people
        .get(&source_id)
        .ok_or_else(|| conflict("Someone is not in the other panel's list of people."))?;
    let key = person.email.to_lowercase();
    if let Some(found) = known.get(&key) {
        return Ok(found.clone());
    }
    let mut connection = state
        .db
        .acquire()
        .await
        .map_err(kurogane_db::DbError::from)?;
    if let Some(found) = users::by_email(&mut connection, &person.email).await? {
        known.insert(key, found.clone());
        return Ok(found);
    }
    drop(connection);
    // A password that nobody knows.
    let secret = secrets::token().map_err(|e| Problem::internal(&e))?;
    let password_hash = state
        .passwords
        .hash(secret)
        .await
        .map_err(|e| Problem::internal(&e))?;
    for n in 1..=1000 {
        let id = Uuid::now_v7();
        let username = map::username(&person.username, n);
        let token = secrets::token().map_err(|e| Problem::internal(&e))?;
        let mut tx = state.db.begin().await.map_err(kurogane_db::DbError::from)?;
        let new = NewUser {
            id,
            username: &username,
            email: &person.email,
            password_hash: &password_hash,
            is_admin: false,
        };
        match users::insert(&mut *tx, &new).await {
            Ok(()) => {}
            Err(CreateUserError::UsernameTaken) => continue,
            Err(CreateUserError::EmailTaken) => {
                drop(tx);
                let mut connection = state
                    .db
                    .acquire()
                    .await
                    .map_err(kurogane_db::DbError::from)?;
                return users::by_email(&mut connection, &person.email)
                    .await?
                    .ok_or_else(|| conflict("An address was taken just now. Try again."));
            }
            Err(CreateUserError::Db(error)) => return Err(error.into()),
        }
        let expires_at = OffsetDateTime::now_utc().truncate_to_microsecond() + LINK_LASTS;
        links::put_reset(&mut tx, id, &Sha256::digest(&token), expires_at, true).await?;
        let about = record::user(id, &username);
        record::admin(
            &mut tx,
            &asker.actor,
            "user.migrate",
            Some(about),
            json!({}),
        )
        .await?;
        tx.commit().await.map_err(kurogane_db::DbError::from)?;

        let url = format!("{}/reset-password#{token}", state.config.origin());
        let mut shown = Some(url.clone());
        if email::set_up(state).await.is_ok()
            && let Some(to) = email::address(&person.email)
            && let Some(place) = state.mail.place()
        {
            let letter = Letter::password_reset(to, &username, url, "one day");
            email::post(state, place, letter);
            shown = None;
        }
        links.push(PersonLink {
            username: username.clone(),
            email: person.email.clone(),
            url: shown,
        });
        known.insert(key, (id, username.clone()));
        return Ok((id, username));
    }
    Err(conflict("No username could be found for someone."))
}

/// How a copy ended that did not work.
enum Stop {
    Cancelled,
    Failed(String),
}

impl<E: std::fmt::Display> From<E> for Stop {
    fn from(error: E) -> Self {
        tracing::warn!(%error, "a copy failed");
        Self::Failed("Something went wrong in the panel. Its log says what.".to_owned())
    }
}

fn failed(why: impl Into<String>) -> Stop {
    Stop::Failed(why.into())
}

/// Returns when the copy is cancelled.
async fn asked_to_stop(cancelled: &mut watch::Receiver<bool>) {
    // The sender outlives the copy. Its guard is not held past this.
    let _ = cancelled.wait_for(|cancelled| *cancelled).await;
}

/// Waits for a turn, copies, and takes the server away again if that did not work.
async fn run(
    state: AppState,
    mut job: Job,
    username: String,
    mut cancelled: watch::Receiver<bool>,
) {
    let places = state.migrations.places.clone();
    let turn = tokio::select! {
        turn = places.acquire_owned() => Result::ok(turn),
        () = asked_to_stop(&mut cancelled) => None,
    };
    let item_id = job.item_id;
    let claimed = match turn {
        Some(_) => db::claim(&state.db, item_id).await,
        None => Ok(false),
    };
    match claimed {
        Ok(true) => {
            let session = state.migrations.session(job.migration_id);
            let outcome = copy(&state, &mut job, session, username, &mut cancelled).await;
            let (status, why) = match outcome {
                Ok(()) => (CopyStatus::Done, None),
                Err(Stop::Cancelled) => (CopyStatus::Cancelled, None),
                Err(Stop::Failed(why)) => (CopyStatus::Failed, Some(why)),
            };
            if status != CopyStatus::Done {
                take_away(&state, job.server.server_id, job.server.job_id, &job.asker).await;
            }
            state.hub.unseal(job.server.server_id, job.server.job_id);
            if let Err(error) = db::end(&state.db, item_id, status, why.as_deref()).await {
                tracing::error!(%item_id, %error, "could not record how a copy ended");
            }
        }
        // Cancelled while it waited, which is recorded already.
        Ok(false) => {}
        Err(error) => tracing::error!(%item_id, %error, "could not begin a copy"),
    }
    state
        .migrations
        .running
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&item_id);
}

/// The template that says the same, or a new one.
async fn template(state: &AppState, definition: &str, asker: &Asker) -> Result<Uuid, Stop> {
    if let Some(id) = db::same_template(&state.db, definition).await? {
        return Ok(id);
    }
    let id = Uuid::now_v7();
    let template = serde_json::from_str(definition)
        .map_err(|_| failed("The template made from the egg cannot be read."))?;
    let group = suggested_group(&template, None);
    kurogane_db::templates::create(
        &state.db,
        id,
        "egg",
        definition,
        None,
        kurogane_db::template_groups::Placement::Builtin(group),
        asker.user_id,
        &asker.actor,
    )
    .await?;
    Ok(id)
}

async fn copy(
    state: &AppState,
    job: &mut Job,
    session: Option<Arc<Session>>,
    username: String,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<(), Stop> {
    let password = session
        .map(|session| session.password.clone())
        .ok_or_else(|| failed("The key and the password are not held any more. Connect again."))?;
    let node_id = job.server.node_id;
    if !state.hub.is_online(node_id) {
        return Err(failed("The node is not connected."));
    }
    // One at a time, so that two copies of one egg make one template.
    job.server.template_id = {
        let _turn = state.migrations.queueing.lock().await;
        template(state, &job.definition, &job.asker).await?
    };
    let (server_id, job_id) = (job.server.server_id, job.server.job_id);
    let note = Note::server(
        &job.asker.actor,
        "server.create",
        Some(ActivityArea::Settings),
        server_id,
        &job.server.name,
    )
    .with("from", job.from.as_str());
    // As for a move, nothing that could change its files or start it is sent meanwhile. The
    // open job says so to requests; this also says it to SFTP, which does not look at jobs.
    state.hub.seal(server_id, job_id);
    job.server.spared = state.migrations.wanted_by_others(job.item_id, node_id);
    let got = match db::create(&state.db, &job.server, &note).await? {
        Creation::Created(got) => got,
        Creation::NoSuchNode => return Err(failed("The node is gone.")),
        Creation::NodeFull(full) => return Err(failed(full.to_string())),
        Creation::BudgetFull(full) => return Err(failed(full.to_string())),
        Creation::NoTemplate => return Err(failed("The template was changed meanwhile.")),
        Creation::NoFreePort => return Err(failed("The node has no free port left.")),
    };
    state.hub.add_server(server_id, node_id);
    for (wanted, got) in job.server.ports.iter().zip(got) {
        if wanted.number != got {
            let note = format!("Port {} is taken here, so it is {got} now.", wanted.number);
            db::add_note(&state.db, job.item_id, &note).await?;
        }
    }

    if *cancelled.borrow() {
        return Err(Stop::Cancelled);
    }
    match supervisor::send_spec(state, server_id, true).await? {
        Ok(()) => {}
        Err(CommandError::Refused { detail, .. }) => {
            let why = supervisor::clean(&detail);
            return Err(failed(format!("The node refused the server: {why}")));
        }
        Err(_) => return Err(failed("The node did not take the server.")),
    }
    if *cancelled.borrow() {
        return Err(Stop::Cancelled);
    }

    let connection = state
        .hub
        .begin_job(server_id, job_id)
        .ok_or_else(|| failed("The node is not connected."))?;
    let import = Operation::Import(v1::ImportFiles {
        host: job.endpoint.host.clone(),
        port: u32::from(job.endpoint.port),
        username,
        password,
        fingerprint: job.endpoint.fingerprint.clone(),
        directory: "/".to_owned(),
        private_allowed: true,
    });
    let answer = state
        .hub
        .backup(node_id, Some(connection), job_id, server_id, import)
        .await;
    match answer {
        // Without an answer it may well be at work, so the job says how it ends.
        Err(CommandError::NoAnswer) => {}
        Err(_) => return Err(failed("The connection to the node was lost.")),
        Ok(answer) => {
            if v1::FileOutcome::try_from(answer.outcome) != Ok(v1::FileOutcome::Ok) {
                let why = supervisor::clean(&answer.detail);
                return Err(failed(format!("The node could not copy the files: {why}")));
            }
        }
    }

    loop {
        tokio::select! {
            () = asked_to_stop(cancelled) => {
                stop_import(state, server_id, job_id).await;
                return Err(Stop::Cancelled);
            }
            () = tokio::time::sleep(LOOK_EVERY) => {}
        }
        match servers::job(&state.db, job_id).await? {
            Some(job) if job.status == JobStatus::Succeeded => return Ok(()),
            Some(job) if job.status == JobStatus::Failed => {
                return Err(failed(
                    job.error.unwrap_or_else(|| "The copy failed.".to_owned()),
                ));
            }
            Some(_) => {}
            None => return Err(failed("The server was deleted.")),
        }
    }
}

async fn stop_import(state: &AppState, server_id: Uuid, job_id: Uuid) {
    let Ok(Some(row)) = servers::find(&state.db, server_id).await else {
        return;
    };
    let cancel = Operation::Cancel(v1::CancelBackup {
        backup_id: job_id.to_string(),
    });
    let asked = state
        .hub
        .backup(row.node_id, None, Uuid::now_v7(), server_id, cancel)
        .await;
    if let Err(error) = asked {
        // The deletion that follows ends it too.
        tracing::warn!(%server_id, %error, "a node did not take the cancelling of a copy");
    }
}

/// Deletes the server of a copy that did not work, as any server is deleted.
async fn take_away(state: &AppState, server_id: Uuid, job_id: Uuid, asker: &Asker) {
    if let Err(error) = delete(state, server_id, job_id, asker).await {
        tracing::error!(%server_id, %error, "could not delete the server of a copy that failed");
    }
}

async fn delete(
    state: &AppState,
    server_id: Uuid,
    job_id: Uuid,
    asker: &Asker,
) -> Result<(), kurogane_db::DbError> {
    let Some(row) = servers::find(&state.db, server_id).await? else {
        return Ok(());
    };
    let note = Note::server(&asker.actor, "server.delete", None, server_id, &row.name);
    let opened = servers::open(
        &state.db,
        Uuid::now_v7(),
        JobKind::Delete,
        server_id,
        asker.user_id,
        &note,
        None,
    )
    .await?;
    // None when it is being deleted already.
    if opened.is_some() {
        state.hub.jobs_over(server_id);
        state.hub.job_over(server_id, job_id);
        // Or the node would not be told to remove it.
        state.hub.unseal(server_id, job_id);
        supervisor::drive(state, server_id);
    }
    Ok(())
}

/// Cancels a copy that waits or runs.
pub(crate) async fn cancel(state: &AppState, id: Uuid, item_id: Uuid) -> Result<(), Problem> {
    db::find(&state.db, id)
        .await?
        .ok_or_else(Problem::not_found)?;
    let items = db::items(&state.db, id).await?;
    if !items.iter().any(|item| item.id == item_id) {
        return Err(Problem::not_found());
    }
    let waited = db::cancel_waiting(&state.db, item_id).await?;
    let running = state
        .migrations
        .running
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&item_id)
        .is_some_and(|copy| copy.cancel.send(true).is_ok());
    if waited || running {
        Ok(())
    } else {
        Err(conflict("This copy is not under way."))
    }
}

/// Ends what a restart of the panel cut off. Runs before nodes can connect.
pub(crate) async fn resume(state: &AppState) -> anyhow::Result<()> {
    for left in db::unfinished(&state.db).await? {
        if left.copied {
            db::end(&state.db, left.id, CopyStatus::Done, None).await?;
            continue;
        }
        if let Some(server_id) = left.server_id
            && let Some(row) = servers::find(&state.db, server_id).await?
        {
            let asker = Asker {
                user_id: left.created_by.unwrap_or(row.owner_id),
                actor: Actor::system(),
            };
            delete(state, server_id, Uuid::nil(), &asker).await?;
        }
        let why = "The panel restarted before the copy was done.";
        db::end(&state.db, left.id, CopyStatus::Failed, Some(why)).await?;
    }
    Ok(())
}
