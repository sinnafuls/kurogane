//! The `status.*` calls of a module, as `docs/api/status-page.md` describes them. Only an
//! admin's own call without a server may make them.

use std::collections::HashSet;

use kurogane_core::{ErrorCode, extensions::Grant, status::IncidentState};
use kurogane_db::{
    audit::Note,
    extensions,
    status::{self as db, Posted, Settings},
};
use serde::Deserialize;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use super::{
    host::{Host, Who},
    note,
};
use crate::{Problem, api::servers::shows_as_written, status};

const MAX_SERVERS: usize = 50;
const MAX_LABEL_CHARS: usize = 64;
const MAX_UPDATE_CHARS: usize = 2000;
/// What `status.get` answers of the incidents, so that it stays within a run's limit.
const SHOWN_INCIDENTS: usize = 20;
const SHOWN_UPDATES: usize = 5;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Label {
    id: Uuid,
    label: String,
}

fn invalid(message: &str) -> Problem {
    Problem::new(ErrorCode::ValidationFailed, message)
}

fn time(at: OffsetDateTime) -> Value {
    at.format(&Rfc3339).map_or(Value::Null, Value::String)
}

/// A title, and a text that may have several lines.
fn check(title: &str, text: &str, text_chars: usize) -> Result<(), Problem> {
    if title.trim().is_empty() || title.chars().count() > 100 || title.contains(char::is_control) {
        return Err(invalid("A title has 1 to 100 characters on one line."));
    }
    let strange = |c: char| c.is_control() && c != '\n' && c != '\t';
    if text.chars().count() > text_chars || text.contains(strange) {
        return Err(invalid(&format!(
            "A text has at most {text_chars} characters."
        )));
    }
    Ok(())
}

/// The labels, trimmed. Each server and each label once.
fn labels(servers: Vec<Label>) -> Result<Vec<(Uuid, String)>, Problem> {
    if servers.len() > MAX_SERVERS {
        return Err(invalid("At most 50 servers can be shown."));
    }
    let mut ids = HashSet::new();
    let mut taken = HashSet::new();
    let mut chosen = Vec::with_capacity(servers.len());
    for Label { id, label } in servers {
        let label = label.trim().to_owned();
        if label.is_empty()
            || label.chars().count() > MAX_LABEL_CHARS
            || !shows_as_written(&label)
        {
            return Err(invalid(
                "A label has 1 to 64 visible characters on one line.",
            ));
        }
        if !ids.insert(id) || !taken.insert(label.to_lowercase()) {
            return Err(invalid("Choose each server once, each with its own label."));
        }
        chosen.push((id, label));
    }
    Ok(chosen)
}

impl Host {
    /// Checks the grant and who asks, and gives the audit entry for a change.
    async fn status_note(&self, action: &'static str) -> Result<Note, Problem> {
        self.need(Grant::Status)?;
        let refused = || {
            Problem::new(
                ErrorCode::Forbidden,
                "Only an admin may set up the status page.",
            )
        };
        let Who::Person { caller, actor } = &self.who else {
            return Err(refused());
        };
        if self.server.is_some() || !caller.is_admin() || caller.is_key() {
            return Err(refused());
        }
        // The page belongs to one extension.
        if self.extension != db::EXTENSION {
            return Err(Problem::new(
                ErrorCode::Forbidden,
                "Only the extension status-page may set up the status page.",
            ));
        }
        let name = extensions::find(&self.state.db, &self.extension)
            .await?
            .and_then(|row| serde_json::from_str::<Value>(&row.manifest).ok())
            .and_then(|manifest| manifest["name"].as_str().map(str::to_owned));
        Ok(note(
            actor,
            action,
            &self.extension,
            name.as_deref().unwrap_or(&self.extension),
        ))
    }
}

pub(super) async fn get(host: &Host) -> Result<Value, Problem> {
    host.status_note("status.settings").await?;
    let pool = &host.state.db;
    let settings = db::settings(pool).await?;
    let servers: Vec<Value> = db::chosen(pool)
        .await?
        .into_iter()
        .map(|one| json!({ "id": one.server_id, "name": one.name, "label": one.label }))
        .collect();
    let since = OffsetDateTime::now_utc() - Duration::days(90);
    let mut incidents = db::incidents(pool, since).await?;
    // Those not over are never the ones left out.
    incidents.sort_by_key(|incident| incident.ended_at.is_some());
    let incidents: Vec<Value> = incidents
        .into_iter()
        .take(SHOWN_INCIDENTS)
        .map(|incident| {
            let updates: Vec<Value> = incident
                .updates
                .into_iter()
                .take(SHOWN_UPDATES)
                .map(|update| {
                    json!({ "state": update.state, "text": update.text, "at": time(update.at) })
                })
                .collect();
            json!({
                "id": incident.id,
                "title": incident.title,
                "state": incident.state,
                "began_at": time(incident.began_at),
                "ended_at": incident.ended_at.map(time),
                "updates": updates,
            })
        })
        .collect();
    Ok(json!({
        "on": settings.on,
        "title": settings.title,
        "text": settings.text,
        "show_maintenance": settings.show_maintenance,
        "indexed": settings.indexed,
        "servers": servers,
        "incidents": incidents,
    }))
}

pub(super) async fn set(host: &Host, new: Settings) -> Result<Value, Problem> {
    let note = host.status_note("status.settings").await?;
    let new = Settings {
        title: new.title.trim().to_owned(),
        text: new.text.replace("\r\n", "\n"),
        ..new
    };
    check(&new.title, &new.text, 1000)?;
    let note = note.with("on", new.on);
    db::set_settings(&host.state.db, &new, &note).await?;
    status::changed(&host.state);
    Ok(Value::Null)
}

pub(super) async fn servers(host: &Host, search: &str) -> Result<Value, Problem> {
    host.status_note("status.servers").await?;
    if search.chars().count() > MAX_LABEL_CHARS || search.contains('\0') {
        return Ok(json!([]));
    }
    Ok(db::search(&host.state.db, search)
        .await?
        .into_iter()
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect())
}

pub(super) async fn set_servers(host: &Host, servers: Vec<Label>) -> Result<Value, Problem> {
    let note = host.status_note("status.servers").await?;
    let chosen = labels(servers)?;
    let note = note.with("servers", chosen.len());
    if !db::set_servers(&host.state.db, &chosen, &note).await? {
        return Err(invalid("There is no such server."));
    }
    status::changed(&host.state);
    Ok(Value::Null)
}

pub(super) async fn incident(
    host: &Host,
    id: Option<Uuid>,
    title: &str,
    state: IncidentState,
    text: &str,
) -> Result<Value, Problem> {
    let note = host.status_note("status.incident").await?;
    let title = title.trim();
    let text = text.replace("\r\n", "\n");
    check(title, &text, MAX_UPDATE_CHARS)?;
    if text.trim().is_empty() {
        return Err(invalid("An update needs a text."));
    }
    let new = id.is_none();
    let id = id.unwrap_or_else(Uuid::now_v7);
    let note = note.with("incident", title).with("state", state.as_str());
    let pool = &host.state.db;
    match db::post_incident(pool, id, new, title, state.as_str(), &text, &note).await? {
        Posted::Done => {
            status::changed(&host.state);
            Ok(json!(id))
        }
        Posted::NotFound => Err(Problem::not_found()),
        Posted::Full => Err(Problem::new(
            ErrorCode::Conflict,
            "The incident has 100 updates already.",
        )),
    }
}

pub(super) async fn remove_incident(host: &Host, id: Uuid) -> Result<Value, Problem> {
    let note = host.status_note("status.incident_remove").await?;
    if !db::remove_incident(&host.state.db, id, note).await? {
        return Err(Problem::not_found());
    }
    status::changed(&host.state);
    Ok(Value::Null)
}
