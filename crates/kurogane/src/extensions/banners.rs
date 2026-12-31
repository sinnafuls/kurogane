//! The `banner.*` calls of a module, as `docs/api/extensions.md` describes them.

use kurogane_core::{ErrorCode, banners::BannerKind, extensions::Grant};
use kurogane_db::{
    audit::Note,
    banners::{self as db, BannerRow, Stored},
    extensions,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use super::{
    host::{Host, Who},
    note,
};
use crate::Problem;

#[derive(Deserialize, Serialize)]
#[serde(tag = "to", rename_all = "snake_case", deny_unknown_fields)]
enum Audience {
    All,
    Node { id: Uuid },
    Template { id: Uuid },
}

#[derive(Deserialize)]
#[serde(tag = "call", deny_unknown_fields)]
enum Ask {
    #[serde(rename = "banner.choices")]
    Choices {},
    #[serde(rename = "banner.list")]
    List {},
    #[serde(rename = "banner.set")]
    Set {
        #[serde(default)]
        id: Option<Uuid>,
        audience: Audience,
        kind: BannerKind,
        title: String,
        text: String,
        #[serde(with = "time::serde::rfc3339")]
        from: OffsetDateTime,
        #[serde(with = "time::serde::rfc3339")]
        until: OffsetDateTime,
        notify: bool,
    },
    #[serde(rename = "banner.remove")]
    Remove { id: Uuid },
}

fn invalid(message: &str) -> Problem {
    Problem::new(ErrorCode::ValidationFailed, message)
}

fn time(at: OffsetDateTime) -> Value {
    at.format(&Rfc3339).map_or(Value::Null, Value::String)
}

fn shown(row: BannerRow) -> Value {
    let audience = match (row.node_id, row.template_id) {
        (Some(id), _) => Audience::Node { id },
        (None, Some(id)) => Audience::Template { id },
        (None, None) => Audience::All,
    };
    json!({
        "id": row.id,
        "audience": audience,
        "kind": row.kind,
        "title": row.title,
        "text": row.text,
        "from": time(row.from),
        "until": time(row.until),
        "notify": row.notify,
    })
}

fn named(list: Vec<(Uuid, String)>) -> Value {
    list.into_iter()
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect()
}

/// A title, and a text that may have several lines.
fn check(title: &str, text: &str) -> Result<(), Problem> {
    if title.trim().is_empty() || title.chars().count() > 100 || title.contains(char::is_control) {
        return Err(invalid("A title has 1 to 100 characters on one line."));
    }
    let strange = |c: char| c.is_control() && c != '\n' && c != '\t';
    if text.chars().count() > 1000 || text.contains(strange) {
        return Err(invalid("A text has at most 1000 characters."));
    }
    Ok(())
}

impl Host {
    /// A call that is not one of [`Host::answer`]'s own.
    pub(super) async fn banners(&mut self, question: &[u8]) -> Result<Value, Problem> {
        let ask = serde_json::from_slice::<Ask>(question)
            .map_err(|_| Problem::new(ErrorCode::BadRequest, "There is no such call."))?;
        self.need(Grant::Banners)?;
        let pool = &self.state.db;
        match ask {
            Ask::Choices {} => {
                let [nodes, templates] = db::choices(pool).await?;
                Ok(json!({ "nodes": named(nodes), "templates": named(templates) }))
            }
            Ask::List {} => {
                let rows = db::of_extension(pool, &self.extension).await?;
                Ok(rows.into_iter().map(shown).collect())
            }
            Ask::Set {
                id,
                audience,
                kind,
                title,
                text,
                from,
                until,
                notify,
            } => {
                let new = id.is_none();
                let note = self.banner_note("banner.set").await?;
                let text = text.replace("\r\n", "\n");
                check(&title, &text)?;
                let (from, until) = (from.truncate_to_second(), until.truncate_to_second());
                if until <= from || until > OffsetDateTime::now_utc() + Duration::days(366) {
                    return Err(invalid(
                        "It has to end after it begins, and within a year from now.",
                    ));
                }
                let (node_id, template_id) = match audience {
                    Audience::All => (None, None),
                    Audience::Node { id } => (Some(id), None),
                    Audience::Template { id } => (None, Some(id)),
                };
                let row = BannerRow {
                    id: id.unwrap_or_else(Uuid::now_v7),
                    node_id,
                    template_id,
                    kind: kind.as_str().to_owned(),
                    title,
                    text,
                    from,
                    until,
                    notify,
                };
                let note = note.with("banner", row.title.as_str());
                match db::set(pool, &self.extension, &row, new, &note).await? {
                    Stored::Done => {
                        // The public status page shows maintenance.
                        crate::status::changed(&self.state);
                        Ok(json!(row.id))
                    }
                    Stored::NotFound => Err(Problem::not_found()),
                    Stored::Full => Err(Problem::new(
                        ErrorCode::Conflict,
                        "There are 50 banners already.",
                    )),
                    Stored::NoNode => Err(invalid("There is no such node.")),
                    Stored::NoTemplate => Err(invalid("There is no such template.")),
                }
            }
            Ask::Remove { id } => {
                let note = self.banner_note("banner.remove").await?;
                if db::remove(pool, &self.extension, id, &note).await? {
                    crate::status::changed(&self.state);
                    Ok(Value::Null)
                } else {
                    Err(Problem::not_found())
                }
            }
        }
    }

    /// The audit entry of a change, which only an admin's call without a server may make.
    async fn banner_note(&self, action: &'static str) -> Result<Note, Problem> {
        let Who::Person { caller, actor } = &self.who else {
            return Err(Problem::new(
                ErrorCode::Forbidden,
                "Only an admin may change banners.",
            ));
        };
        if self.server.is_some() || !caller.is_admin() || caller.server_limit().is_some() {
            return Err(Problem::new(
                ErrorCode::Forbidden,
                "Only an admin may change banners.",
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
