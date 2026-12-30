//! Servers: listing, finding one by ID or name, and power.

use std::time::Duration;

use anyhow::{anyhow, bail};
use clap::ValueEnum;
use kurogane_core::api::{PowerAction, PowerRequest, Server, ServerState, ServerStatus};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{
    api::{self, Panel},
    text,
};

const POLL_EVERY: Duration = Duration::from_secs(1);

/// The one item that `wanted` names, by ID or exact name.
pub fn pick<T>(
    what: &str,
    wanted: &str,
    items: Vec<T>,
    id_and_name: impl Fn(&T) -> (Uuid, &str),
) -> anyhow::Result<T> {
    let id = Uuid::parse_str(wanted).ok();
    let by_id = |item: &T| Some(id_and_name(item).0) == id;
    let by_name = !items.iter().any(by_id);
    let mut found: Vec<T> = items
        .into_iter()
        .filter(|item| {
            if by_name {
                id_and_name(item).1 == wanted
            } else {
                by_id(item)
            }
        })
        .collect();
    if found.len() > 1 {
        let candidates: Vec<String> = found
            .iter()
            .map(|item| {
                let (id, name) = id_and_name(item);
                format!("  {id}  {}", text::clean(name))
            })
            .collect();
        bail!(
            "more than one {what} is named {}; give its ID:\n{}",
            text::clean(wanted),
            candidates.join("\n")
        );
    }
    found
        .pop()
        .ok_or_else(|| anyhow!("there is no {what} {}", text::clean(wanted)))
}

async fn all(panel: &Panel) -> anyhow::Result<Vec<Server>> {
    panel.all("servers").await
}

/// The server that `wanted` names.
pub async fn find(panel: &Panel, wanted: &str) -> anyhow::Result<Server> {
    if let Ok(id) = Uuid::parse_str(wanted) {
        match panel.get(&format!("servers/{id}")).await {
            Ok(server) => return Ok(server),
            // A name that looks like an ID.
            Err(error) if is_not_found(&error) => {}
            Err(error) => return Err(error),
        }
    }
    pick("server", wanted, all(panel).await?, |server| {
        (server.id, &server.name)
    })
}

pub fn is_not_found(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<api::Refused>()
        .is_some_and(|refused| refused.status.as_u16() == 404)
}

/// The API's own word for a value, such as `install_failed`.
pub fn word(value: &impl serde::Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(word)) => word,
        _ => "unknown".into(),
    }
}

fn state_of(status: &ServerStatus) -> String {
    if status.asleep {
        "asleep".into()
    } else {
        word(&status.state)
    }
}

pub async fn list(panel: &Panel, json: bool) -> anyhow::Result<()> {
    let servers = all(panel).await?;
    if json {
        return text::print_json(&servers);
    }
    let rows: Vec<_> = servers
        .into_iter()
        .map(|server| {
            let state = state_of(&server.status);
            [server.name, state, server.address, server.id.to_string()]
        })
        .collect();
    text::table(["NAME", "STATE", "ADDRESS", "ID"], &rows)?;
    Ok(())
}

pub async fn show(panel: &Panel, wanted: &str, json: bool) -> anyhow::Result<()> {
    let server = find(panel, wanted).await?;
    if json {
        return text::print_json(&server);
    }
    let gib = |bytes: i64| format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64);
    let mut facts = vec![
        ("Name", server.name.clone()),
        ("ID", server.id.to_string()),
        ("State", state_of(&server.status)),
        ("Address", server.address.clone()),
        ("Domain", server.domain.clone().unwrap_or_default()),
        ("Node", server.node.name.clone()),
        ("Template", server.template.name.clone()),
        ("Image", server.image.clone()),
        ("Memory limit", gib(server.limits.memory_bytes)),
        ("Disk limit", gib(server.limits.disk_bytes)),
        ("CPU limit", format!("{} %", server.limits.cpu_percent)),
        (
            "Suspended",
            if server.suspended { "yes" } else { "" }.into(),
        ),
        ("Problem", server.status.problem.clone().unwrap_or_default()),
    ];
    facts.retain(|(_, value)| !value.is_empty());
    for (label, value) in facts {
        text::line(&format!(
            "{:14}{}",
            format!("{label}:"),
            text::clean(&value)
        ))?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Action {
    Start,
    Stop,
    Restart,
    Kill,
}

impl From<Action> for PowerAction {
    fn from(action: Action) -> Self {
        match action {
            Action::Start => Self::Start,
            Action::Stop => Self::Stop,
            Action::Restart => Self::Restart,
            Action::Kill => Self::Kill,
        }
    }
}

/// Whether the server has got where `action` leads. `Err` when it will not.
fn reached(action: PowerAction, before: &ServerStatus, now: &ServerStatus) -> Result<bool, String> {
    let changed = now.changed_at != before.changed_at;
    match action {
        PowerAction::Start | PowerAction::Restart => {
            if changed && matches!(now.state, ServerState::Crashed | ServerState::InstallFailed) {
                return Err(format!("the server is {}", word(&now.state)));
            }
            // A restart begins as running; only a new start counts.
            Ok(now.state == ServerState::Running
                && (matches!(action, PowerAction::Start) || now.started_at != before.started_at))
        }
        // Stopping a crashed server cancels its restart and leaves it crashed.
        PowerAction::Stop | PowerAction::Kill => Ok(!now.asleep
            && (now.state == ServerState::Offline
                || (now.state == ServerState::Crashed && before.state == ServerState::Crashed))),
    }
}

pub async fn power(
    panel: &Panel,
    wanted: &str,
    action: Action,
    wait: Option<Duration>,
    json: bool,
) -> anyhow::Result<()> {
    let server = find(panel, wanted).await?;
    let action = PowerAction::from(action);
    let path = format!("servers/{}", server.id);
    let request = panel.posting(&format!("{path}/power"), &PowerRequest { action })?;
    panel.send(request).await?;
    let name = text::clean(&server.name);
    let Some(limit) = wait else {
        eprintln!("{name}: {} accepted.", word(&action));
        return Ok(());
    };
    let deadline = Instant::now() + limit;
    let mut last = server.status.state;
    loop {
        match tokio::time::timeout_at(deadline, panel.get::<Server>(&path)).await {
            Ok(Ok(now)) => {
                last = now.status.state;
                if reached(action, &server.status, &now.status).map_err(|e| anyhow!(e))? {
                    if json {
                        return text::print_json(&now);
                    }
                    eprintln!("{name} is {}.", state_of(&now.status));
                    return Ok(());
                }
            }
            Ok(Err(error)) if api::is_passing(&error) => {}
            Ok(Err(error)) => return Err(error),
            Err(_) => {}
        }
        if Instant::now() >= deadline {
            bail!(
                "gave up after {} s; the server is {}",
                limit.as_secs(),
                word(&last)
            );
        }
        tokio::time::sleep_until(deadline.min(Instant::now() + POLL_EVERY)).await;
    }
}

#[cfg(test)]
mod tests {
    use kurogane_core::api::{PowerAction, ServerState, ServerStatus};
    use time::{Duration, OffsetDateTime};
    use uuid::Uuid;

    use super::{pick, reached};

    fn named(wanted: &str, items: &[(u128, &str)]) -> anyhow::Result<u128> {
        let items: Vec<(Uuid, &str)> = items
            .iter()
            .map(|(id, name)| (Uuid::from_u128(*id), *name))
            .collect();
        Ok(pick("server", wanted, items, |item| (item.0, item.1))?
            .0
            .as_u128())
    }

    #[test]
    fn a_server_is_named_by_its_id_or_exact_name() {
        let items = [(1, "lobby"), (2, "survival"), (3, "lobby")];
        assert_eq!(named("survival", &items).ok(), Some(2));
        assert_eq!(named(&Uuid::from_u128(3).to_string(), &items).ok(), Some(3));
        for unknown in ["Survival", "surv", ""] {
            assert!(named(unknown, &items).is_err(), "{unknown}");
        }
        let error = named("lobby", &items).expect_err("ambiguous").to_string();
        for id in [1, 3] {
            assert!(error.contains(&Uuid::from_u128(id).to_string()), "{error}");
        }
        assert!(!error.contains("survival"), "{error}");
        // A name that reads like another server's ID does not take its place.
        let other = Uuid::from_u128(1).to_string();
        assert_eq!(named(&other, &[(1, "a"), (2, &other)]).ok(), Some(1));
    }

    #[test]
    fn power_waits_for_the_state_that_follows_the_action() {
        let then = OffsetDateTime::UNIX_EPOCH;
        let later = then + Duration::seconds(5);
        let status = |state, at: OffsetDateTime| ServerStatus {
            state,
            changed_at: at,
            started_at: (state == ServerState::Running).then_some(at),
            exit_code: None,
            out_of_memory: false,
            problem: None,
            asleep: false,
        };
        let running = status(ServerState::Running, then);
        let restart = PowerAction::Restart;
        assert_eq!(reached(restart, &running, &running), Ok(false));
        let again = status(ServerState::Running, later);
        assert_eq!(reached(restart, &running, &again), Ok(true));
        let off = status(ServerState::Offline, later);
        assert_eq!(reached(PowerAction::Stop, &running, &off), Ok(true));
        assert_eq!(reached(PowerAction::Start, &off, &off), Ok(false));
        let crashed = status(ServerState::Crashed, then);
        // Still the crash from before the start.
        assert_eq!(reached(PowerAction::Start, &crashed, &crashed), Ok(false));
        assert_eq!(reached(PowerAction::Stop, &crashed, &crashed), Ok(true));
        let again = status(ServerState::Crashed, later);
        assert!(reached(PowerAction::Start, &crashed, &again).is_err());
    }
}
