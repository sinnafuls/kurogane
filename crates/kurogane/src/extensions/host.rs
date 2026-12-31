//! What a module may ask the panel. A grant is a ceiling: in a person's call what is done also
//! needs that person's permission, decided by the same code as for the panel's own endpoints.

use std::time::{Duration, Instant};

use kurogane_core::{
    ErrorCode, Permission,
    api::{CreateServer, PowerAction},
    budgets::{BudgetInput, ResizeServer},
    extensions::{Grant, QueryProtocol},
    status::IncidentState,
};
use kurogane_db::{
    audit::Actor,
    extensions as db,
    servers::{self, Desired, ServerRow},
    status::Settings,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{git, images, own, status, wipes};
use crate::{AppState, Problem, api::servers as server_api, auth::Caller, supervisor};

const MAX_KEY_CHARS: usize = 200;
const MAX_VALUE: usize = 64 * 1024;
/// What one run waits for nodes, all its calls together. It is less than a run's time, so that
/// a node that is slow is not counted as the extension's failure.
const NODE_WAIT: Duration = Duration::from_secs(5);

/// Who a run is for.
#[derive(Clone)]
pub(crate) enum Who {
    Person {
        caller: Caller,
        actor: Actor,
    },
    /// A schedule, which runs as the panel.
    Schedule {
        name: String,
    },
    /// An event: nobody is acting.
    Nobody,
}

/// What one run may act on.
pub(crate) struct Host {
    pub(crate) state: AppState,
    pub(crate) extension: String,
    pub(crate) grants: Vec<Grant>,
    pub(crate) server: Option<Uuid>,
    pub(crate) who: Who,
    /// The answer of the node in this run, which is not asked twice.
    pub(crate) players: Option<Value>,
    pub(crate) waited: Duration,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    Server,
    Panel,
}

#[derive(Deserialize)]
#[serde(tag = "call", deny_unknown_fields)]
enum Ask {
    #[serde(rename = "storage.get")]
    Get { scope: Scope, key: String },
    #[serde(rename = "storage.set")]
    Set {
        scope: Scope,
        key: String,
        #[serde(default)]
        value: Value,
    },
    #[serde(rename = "storage.list")]
    List {
        scope: Scope,
        #[serde(default)]
        prefix: String,
    },
    #[serde(rename = "console.send")]
    Send { line: String },
    #[serde(rename = "power")]
    Power { action: PowerAction },
    #[serde(rename = "players.list")]
    Players {},
    #[serde(rename = "server.query")]
    Query {
        protocol: QueryProtocol,
        port: Option<u32>,
    },
    #[serde(rename = "votifier.test")]
    Vote {
        port: u32,
        token: String,
        username: String,
        service: String,
    },
    #[serde(rename = "image.list")]
    Images {},
    #[serde(rename = "image.set")]
    SetImage { image: String },
    #[serde(rename = "wipe.preview")]
    Preview { wipe: String },
    #[serde(rename = "wipe.run")]
    Wipe {
        wipe: String,
        /// Of the preview a person saw. A schedule has seen none.
        #[serde(default)]
        digest: Option<String>,
    },
    #[serde(rename = "git.list")]
    Links {},
    #[serde(rename = "git.save")]
    SaveLink { link: git::Input },
    #[serde(rename = "git.confirm_host")]
    ConfirmHost { id: Uuid, host_key: String },
    #[serde(rename = "git.new_secret")]
    NewSecret { id: Uuid },
    #[serde(rename = "git.remove")]
    RemoveLink { id: Uuid },
    #[serde(rename = "git.preview")]
    Pull { id: Uuid },
    #[serde(rename = "git.deploy")]
    Deploy { id: Uuid, digest: String },
    #[serde(rename = "status.get")]
    Status {},
    #[serde(rename = "status.set")]
    SetStatus {
        on: bool,
        title: String,
        text: String,
        show_maintenance: bool,
        indexed: bool,
    },
    #[serde(rename = "status.servers")]
    StatusChoices {
        #[serde(default)]
        search: String,
    },
    #[serde(rename = "status.set_servers")]
    SetStatusServers { servers: Vec<status::Label> },
    #[serde(rename = "status.incident")]
    Incident {
        #[serde(default)]
        id: Option<Uuid>,
        title: String,
        state: IncidentState,
        text: String,
    },
    #[serde(rename = "status.remove_incident")]
    RemoveIncident { id: Uuid },
    #[serde(rename = "own.budget")]
    OwnBudget {},
    #[serde(rename = "own.options")]
    OwnOptions {},
    #[serde(rename = "own.list")]
    OwnServers {},
    #[serde(rename = "own.create")]
    OwnCreate {
        server: Box<CreateServer>,
        key: String,
    },
    #[serde(rename = "own.resize")]
    OwnResize { id: Uuid, limits: ResizeServer },
    #[serde(rename = "own.delete")]
    OwnDelete { id: Uuid, name: String },
    #[serde(rename = "budget.list")]
    Budgets {},
    #[serde(rename = "budget.set")]
    SetBudget {
        user_id: Uuid,
        budget: Box<BudgetInput>,
    },
    #[serde(rename = "budget.remove")]
    RemoveBudget { user_id: Uuid },
    #[serde(rename = "budget.people")]
    BudgetPeople {
        #[serde(default)]
        search: String,
    },
    #[serde(rename = "budget.choices")]
    BudgetChoices {},
}

/// Runs `work` in its own task, which goes on when the run stops waiting: a command must not be
/// left half sent.
pub(super) async fn on_node<T: Send + 'static>(
    waited: &mut Duration,
    work: impl Future<Output = Result<T, Problem>> + Send + 'static,
) -> Result<T, Problem> {
    let began = Instant::now();
    let left = NODE_WAIT.saturating_sub(*waited);
    let late = || refused(ErrorCode::Conflict, "The node did not answer in time.");
    if left.is_zero() {
        return Err(late());
    }
    let done = tokio::time::timeout(left, tokio::spawn(work)).await;
    *waited += began.elapsed();
    match done {
        Ok(done) => done.map_err(|e| Problem::internal(&e))?,
        Err(_) => Err(late()),
    }
}

pub(super) fn refused(code: ErrorCode, message: &str) -> Problem {
    Problem::new(code, message)
}

pub(super) fn forbidden(message: &str) -> Problem {
    refused(ErrorCode::Forbidden, message)
}

/// Whether a JSON value has a NUL, which the database cannot hold.
fn has_nul(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(has_nul),
        Value::Object(map) => map.iter().any(|(k, v)| k.contains('\0') || has_nul(v)),
        _ => false,
    }
}

fn check_key(key: &str) -> Result<(), Problem> {
    if key.is_empty() || key.chars().count() > MAX_KEY_CHARS || key.contains('\0') {
        return Err(refused(
            ErrorCode::ValidationFailed,
            "A key has 1 to 200 characters.",
        ));
    }
    Ok(())
}

impl Host {
    /// The answer to one question, as the module reads it.
    pub(crate) async fn answer(&mut self, question: &[u8]) -> Value {
        let done = match serde_json::from_slice::<Ask>(question) {
            Ok(ask) => self.act(ask).await,
            Err(_) => self.banners(question).await,
        };
        match done {
            Ok(value) => json!({ "ok": value }),
            Err(problem) => {
                let mut message = problem.detail;
                for error in problem.errors {
                    message = format!("{message} {}", error.message);
                }
                json!({ "error": { "code": problem.code.as_str(), "message": message } })
            }
        }
    }

    pub(super) fn need(&self, grant: Grant) -> Result<(), Problem> {
        if self.grants.contains(&grant) {
            Ok(())
        } else {
            Err(forbidden(&format!(
                "The extension has no grant {}.",
                grant.as_str()
            )))
        }
    }

    /// How long this run may still wait for others.
    pub(super) fn wait_left(&self) -> Duration {
        NODE_WAIT.saturating_sub(self.waited)
    }

    pub(super) fn server(&self) -> Result<Uuid, Problem> {
        self.server
            .ok_or_else(|| refused(ErrorCode::Conflict, "There is no server in this call."))
    }

    fn scope(&self, scope: Scope) -> Result<Option<Uuid>, Problem> {
        match scope {
            Scope::Server => self.server().map(Some),
            Scope::Panel => Ok(None),
        }
    }

    /// For what a schedule does: what rules it out for anyone.
    pub(super) async fn unattended(&self, id: Uuid) -> Result<ServerRow, Problem> {
        let row = servers::find(&self.state.db, id)
            .await?
            .ok_or_else(Problem::not_found)?;
        if row.suspended {
            return Err(refused(ErrorCode::Conflict, "The server is suspended."));
        }
        if row.desired == Desired::Deleted {
            return Err(refused(ErrorCode::Conflict, "The server is being deleted."));
        }
        Ok(row)
    }

    async fn act(&mut self, ask: Ask) -> Result<Value, Problem> {
        match ask {
            Ask::Get { scope, key } => {
                self.need(Grant::Storage)?;
                check_key(&key)?;
                let at = self.scope(scope)?;
                let found = db::get(&self.state.db, &self.extension, at, &key).await?;
                Ok(found
                    .and_then(|value| serde_json::from_str(&value).ok())
                    .unwrap_or(Value::Null))
            }
            Ask::Set { scope, key, value } => {
                self.need(Grant::Storage)?;
                check_key(&key)?;
                let at = self.scope(scope)?;
                if at.is_none()
                    && let Who::Person { caller, .. } = &self.who
                    && !(caller.is_admin() && caller.server_limit().is_none())
                {
                    return Err(forbidden(
                        "Only an admin may change what is kept for the panel.",
                    ));
                }
                let nul = has_nul(&value);
                let value = (!value.is_null()).then(|| value.to_string());
                if nul || value.as_ref().is_some_and(|value| value.len() > MAX_VALUE) {
                    return Err(refused(
                        ErrorCode::ValidationFailed,
                        "A value has at most 64 KiB and no NUL character.",
                    ));
                }
                let stored =
                    db::set(&self.state.db, &self.extension, at, &key, value.as_deref()).await?;
                if stored {
                    Ok(Value::Null)
                } else {
                    Err(refused(ErrorCode::Conflict, "There are 1000 keys already."))
                }
            }
            Ask::List { scope, prefix } => {
                self.need(Grant::Storage)?;
                if prefix.chars().count() > MAX_KEY_CHARS || prefix.contains('\0') {
                    return Ok(json!([]));
                }
                let at = self.scope(scope)?;
                let keys = db::keys(&self.state.db, &self.extension, at, &prefix).await?;
                Ok(json!(keys))
            }
            Ask::Send { line } => self.send(line).await,
            Ask::Power { action } => self.power(action).await,
            Ask::Players {} => self.players().await,
            Ask::Query { protocol, port } => self.query(protocol, port).await,
            Ask::Vote {
                port,
                token,
                username,
                service,
            } => self.vote(port, token, username, service).await,
            Ask::Images {} => images::list(self).await,
            Ask::SetImage { image } => images::set(self, image).await,
            Ask::Preview { wipe } => wipes::preview(self, &wipe).await,
            Ask::Wipe { wipe, digest } => wipes::run(self, &wipe, digest).await,
            Ask::Status {} => status::get(self).await,
            Ask::SetStatus {
                on,
                title,
                text,
                show_maintenance,
                indexed,
            } => {
                let new = Settings {
                    on,
                    title,
                    text,
                    show_maintenance,
                    indexed,
                };
                status::set(self, new).await
            }
            Ask::StatusChoices { search } => status::servers(self, &search).await,
            Ask::SetStatusServers { servers } => status::set_servers(self, servers).await,
            Ask::Incident {
                id,
                title,
                state,
                text,
            } => status::incident(self, id, &title, state, &text).await,
            Ask::RemoveIncident { id } => status::remove_incident(self, id).await,
            Ask::OwnBudget {} => own::budget(self).await,
            Ask::OwnOptions {} => own::options(self).await,
            Ask::OwnServers {} => own::list(self).await,
            Ask::OwnCreate { server, key } => own::create(self, *server, key).await,
            Ask::OwnResize { id, limits } => own::resize(self, id, limits).await,
            Ask::OwnDelete { id, name } => own::delete(self, id, name).await,
            Ask::Budgets {} => own::budget_list(self).await,
            Ask::SetBudget { user_id, budget } => own::budget_set(self, user_id, *budget).await,
            Ask::RemoveBudget { user_id } => own::budget_remove(self, user_id).await,
            Ask::BudgetPeople { search } => own::budget_people(self, &search).await,
            Ask::BudgetChoices {} => own::budget_choices(self).await,
            Ask::Links {} => git::list(self).await,
            Ask::SaveLink { link } => git::save(self, link).await,
            Ask::ConfirmHost { id, host_key } => git::confirm_host(self, id, &host_key).await,
            Ask::NewSecret { id } => git::new_secret(self, id).await,
            Ask::RemoveLink { id } => git::remove(self, id).await,
            Ask::Pull { id } => git::preview(self, id).await,
            Ask::Deploy { id, digest } => git::deploy(self, id, digest).await,
        }
    }

    async fn send(&mut self, line: String) -> Result<Value, Problem> {
        self.need(Grant::ConsoleWrite)?;
        let id = self.server()?;
        let mut schedule = None;
        let actor = match &self.who {
            Who::Person { caller, actor } => {
                server_api::load_for(&self.state, caller, id, Permission::ConsoleWrite).await?;
                actor.clone()
            }
            Who::Schedule { name } => {
                self.unattended(id).await?;
                schedule = Some(name.clone());
                Actor::system()
            }
            Who::Nobody => return Err(forbidden("Nobody is acting in an event.")),
        };
        if let Some(wrong) = server_api::check_command(&line) {
            return Err(refused(ErrorCode::ValidationFailed, wrong));
        }
        let state = self.state.clone();
        let extension = self.extension.clone();
        on_node(&mut self.waited, async move {
            let (schedule, extension) = (schedule.as_deref(), Some(extension.as_str()));
            server_api::run_command(&state, id, &actor, line, schedule, extension).await
        })
        .await?;
        Ok(Value::Null)
    }

    async fn power(&mut self, action: PowerAction) -> Result<Value, Problem> {
        self.need(Grant::Power)?;
        let id = self.server()?;
        // Before the permission is looked at, so that a suspension after that overtakes it.
        let ticket = supervisor::Ticket::take(id).await;
        let (actor, schedule) = match &self.who {
            Who::Person { caller, actor } => {
                server_api::load_for(&self.state, caller, id, action.permission()).await?;
                (actor.clone(), None)
            }
            Who::Schedule { name } => {
                self.unattended(id).await?;
                (Actor::system(), Some(name.clone()))
            }
            Who::Nobody => return Err(forbidden("Nobody is acting in an event.")),
        };
        let state = self.state.clone();
        let extension = Some(self.extension.clone());
        let sent = server_api::send_power(state, id, action, ticket, actor, schedule, extension);
        on_node(&mut self.waited, sent).await?;
        Ok(Value::Null)
    }

    async fn players(&mut self) -> Result<Value, Problem> {
        self.need(Grant::PlayersRead)?;
        let id = self.server()?;
        let row = match &self.who {
            Who::Person { caller, .. } => {
                server_api::load_for(&self.state, caller, id, Permission::FilesRead)
                    .await?
                    .0
            }
            Who::Schedule { .. } => self.unattended(id).await?,
            Who::Nobody => return Err(forbidden("Nobody is acting in an event.")),
        };
        if let Some(known) = &self.players {
            return Ok(known.clone());
        }
        let state = self.state.clone();
        let asked = async move { server_api::online_players(&state, &row).await };
        let found = json!(on_node(&mut self.waited, asked).await?);
        self.players = Some(found.clone());
        Ok(found)
    }
}
