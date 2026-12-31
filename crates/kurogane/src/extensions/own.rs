//! The `own.*` and `budget.*` calls of a module, as `docs/api/self-service.md` describes them. They
//! are a person's, without a server, and go through the same code as the requests with that
//! person's own rights.

use kurogane_core::{
    ErrorCode, Permission,
    api::{ConfirmName, CreateServer},
    budgets::{Budget, BudgetInput, ResizeServer},
    extensions::Grant,
};
use kurogane_db::{audit::Actor, budgets as db, template_groups};
use serde_json::{Value, json};
use uuid::Uuid;

use super::host::{Host, Who, forbidden, on_node, refused};
use crate::{
    Problem,
    api::{budgets, servers as server_api},
    auth::Caller,
};

const MAX_KEY_CHARS: usize = 255;

fn json_of(value: impl serde::Serialize) -> Result<Value, Problem> {
    serde_json::to_value(value).map_err(|e| Problem::internal(&e))
}

impl Host {
    /// The person who asks, once the grant and the call itself are in order.
    fn owner(&self) -> Result<(&Caller, &Actor), Problem> {
        self.need(Grant::ServersOwn)?;
        match &self.who {
            Who::Person { caller, actor } if self.server.is_none() => Ok((caller, actor)),
            Who::Person { .. } => Err(forbidden("This call is made without a server.")),
            Who::Schedule { .. } | Who::Nobody => Err(forbidden("Only a person may ask this.")),
        }
    }

    /// As [`Host::owner`], for an admin who is there themselves.
    fn budget_admin(&self) -> Result<(&Caller, &Actor), Problem> {
        let (caller, actor) = self.owner()?;
        if !caller.is_admin() || caller.is_key() {
            return Err(forbidden("Only an admin may manage budgets."));
        }
        Ok((caller, actor))
    }

    /// The budget of the person who asks: without one there is nothing of their own to do.
    async fn budget_of_asker(&self) -> Result<Budget, Problem> {
        let (caller, _) = self.owner()?;
        db::get(&self.state.db, caller.id())
            .await?
            .ok_or_else(|| forbidden("You have no budget."))
    }

    /// A key reads none of this, as with the requests.
    fn in_person(&self) -> Result<Uuid, Problem> {
        let (caller, _) = self.owner()?;
        if caller.is_key() {
            return Err(forbidden("An API key may not ask this."));
        }
        Ok(caller.id())
    }
}

pub(super) async fn budget(host: &Host) -> Result<Value, Problem> {
    let user_id = host.in_person()?;
    json_of(budgets::mine(&host.state, user_id).await?)
}

pub(super) async fn options(host: &Host) -> Result<Value, Problem> {
    host.in_person()?;
    let budget = host.budget_of_asker().await?;
    json_of(budgets::options(&host.state, budget).await?)
}

pub(super) async fn list(host: &Host) -> Result<Value, Problem> {
    let (caller, _) = host.owner()?;
    host.budget_of_asker().await?;
    let mut servers = Vec::new();
    for id in db::owned(&host.state.db, caller.id()).await? {
        // A key for some servers only sees those.
        let (row, access) = match server_api::load(&host.state, caller, id).await {
            Ok(found) => found,
            Err(problem) if problem.code == ErrorCode::NotFound => continue,
            Err(problem) => return Err(problem),
        };
        servers.push(json!({
            "id": row.id,
            "name": row.name,
            "state": server_api::status_of(&host.state, &row).state,
            "limits": row.limits,
            "disk_used_bytes": server_api::disk_used(&host.state, id).await?,
            "may_delete": access.allows(Permission::ServerDelete, row.suspended),
        }));
    }
    Ok(Value::Array(servers))
}

pub(super) async fn create(
    host: &mut Host,
    server: CreateServer,
    key: String,
) -> Result<Value, Problem> {
    host.budget_of_asker().await?;
    let (caller, actor) = host.owner()?;
    if !(1..=MAX_KEY_CHARS).contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(refused(
            ErrorCode::ValidationFailed,
            "A key is 1 to 255 visible ASCII characters.",
        ));
    }
    let (state, caller, actor) = (host.state.clone(), caller.clone(), actor.clone());
    let extension = host.extension.clone();
    let created = on_node(&mut host.waited, async move {
        let (key, extension) = (Some(key.as_str()), Some(extension.as_str()));
        server_api::create(&state, &caller, &actor, key, server, extension).await
    })
    .await?;
    Ok(json!(created.1.server.id))
}

pub(super) async fn resize(
    host: &mut Host,
    id: Uuid,
    limits: ResizeServer,
) -> Result<Value, Problem> {
    let (caller, actor) = host.owner()?;
    let (state, caller, actor) = (host.state.clone(), caller.clone(), actor.clone());
    let extension = host.extension.clone();
    on_node(&mut host.waited, async move {
        server_api::resize(&state, &caller, &actor, id, limits, Some(&extension)).await
    })
    .await?;
    Ok(Value::Null)
}

pub(super) async fn delete(host: &mut Host, id: Uuid, name: String) -> Result<Value, Problem> {
    let (caller, actor) = host.owner()?;
    // Also for an admin, who deletes other servers elsewhere.
    if !db::deletable(&host.state.db, caller.id())
        .await?
        .contains(&id)
    {
        return Err(forbidden("You may not delete this server."));
    }
    let (state, caller, actor) = (host.state.clone(), caller.clone(), actor.clone());
    let extension = host.extension.clone();
    on_node(&mut host.waited, async move {
        let request = ConfirmName { name };
        server_api::delete(&state, &caller, &actor, id, &request, Some(&extension))
            .await
            .map(drop)
    })
    .await?;
    Ok(Value::Null)
}

pub(super) async fn budget_list(host: &Host) -> Result<Value, Problem> {
    host.budget_admin()?;
    // shortcut: every budget in one answer; page it when the answer nears a run's limit of 1 MiB.
    json_of(db::list(&host.state.db).await?)
}

pub(super) async fn budget_set(
    host: &Host,
    user_id: Uuid,
    budget: BudgetInput,
) -> Result<Value, Problem> {
    let (_, actor) = host.budget_admin()?;
    let extension = Some(host.extension.as_str());
    json_of(budgets::set(&host.state, actor, user_id, budget, extension).await?)
}

pub(super) async fn budget_remove(host: &Host, user_id: Uuid) -> Result<Value, Problem> {
    let (_, actor) = host.budget_admin()?;
    budgets::remove(&host.state, actor, user_id, Some(&host.extension)).await?;
    Ok(Value::Null)
}

pub(super) async fn budget_people(host: &Host, search: &str) -> Result<Value, Problem> {
    host.budget_admin()?;
    json_of(budgets::people(&host.state, search).await?)
}

/// The names of what a budget can allow.
pub(super) async fn budget_choices(host: &Host) -> Result<Value, Problem> {
    host.budget_admin()?;
    let groups: Vec<Value> = template_groups::list(&host.state.db)
        .await?
        .into_iter()
        .map(|group| json!({ "id": group.id, "name": group.name }))
        .collect();
    Ok(json!({ "nodes": db::nodes(&host.state.db, None).await?, "groups": groups }))
}
