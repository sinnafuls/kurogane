//! Self-service servers: a person's page to make and resize servers within their budget, and the
//! admins' page for the budgets.
//!
//! The panel decides who may do what; the module only turns what was typed into its calls, GB into
//! bytes and cores into percent. What is wrong with a field comes back under `errors`, by the
//! field's name.

#[cfg(test)]
mod tests;
#[cfg(target_arch = "wasm32")]
mod wasm;

use serde::Deserialize;
use serde_json::{Map, Value, json};

/// The panel, seen from the module: one `kurogane_v1.call`.
pub trait Host {
    /// The value of `ok`, or the message of `error`.
    fn call(&mut self, request: Value) -> Result<Value, String>;
}

const GIB: f64 = (1u64 << 30) as f64;
/// Far above what the panel allows, and still exact as a whole number.
const MOST: f64 = 1e15;

#[derive(Deserialize)]
struct Request {
    kind: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    server: Option<Value>,
}

/// Answers one request: the whole of `handle`.
pub fn answer(request: &[u8], host: &mut dyn Host) -> Vec<u8> {
    let result = serde_json::from_slice::<Request>(request)
        .map_err(|_| "The request could not be read.".to_owned())
        .and_then(|request| run(&request, host));
    let answer = match result {
        Ok(ok) => json!({ "ok": ok }),
        Err(error) => json!({ "error": error }),
    };
    answer.to_string().into_bytes()
}

fn run(request: &Request, host: &mut dyn Host) -> Result<Value, String> {
    if request.kind != "call" || request.server.is_some() {
        return Err("Self-service has its own pages only.".into());
    }
    let input = &request.input;
    match request.method.as_str() {
        "mine" => mine(host),
        "options" => host.call(json!({ "call": "own.options" })),
        "create" => create(input, host),
        "resize" => resize(input, host),
        "delete" => {
            host.call(json!({
                "call": "own.delete",
                "id": text(input, "id"),
                "name": text(input, "name"),
            }))?;
            Ok(json!({}))
        }
        "budgets" => Ok(json!({
            "budgets": host.call(json!({ "call": "budget.list" }))?,
            "choices": host.call(json!({ "call": "budget.choices" }))?,
        })),
        "people" => host.call(json!({ "call": "budget.people", "search": text(input, "search") })),
        "save" => save(input, host),
        "remove" => {
            host.call(json!({ "call": "budget.remove", "user_id": text(input, "user_id") }))?;
            Ok(json!({}))
        }
        _ => Err("Self-service has no such method.".into()),
    }
}

fn text<'a>(input: &'a Value, name: &str) -> &'a str {
    input[name].as_str().unwrap_or_default().trim()
}

/// The budget, and with one the servers.
fn mine(host: &mut dyn Host) -> Result<Value, String> {
    let mut mine = host.call(json!({ "call": "own.budget" }))?;
    let servers = if mine["budget"].is_null() {
        Value::Array(Vec::new())
    } else {
        host.call(json!({ "call": "own.list" }))?
    };
    mine["servers"] = servers;
    Ok(mine)
}

/// A number as typed, with `.` or `,`, times `unit`, or what is wrong with it.
fn amount(typed: &str, unit: f64) -> Option<i64> {
    let number: f64 = typed.trim().replace(',', ".").parse().ok()?;
    let whole = (number * unit).round();
    (number >= 0.0 && whole <= MOST).then_some(whole as i64)
}

/// The three limits of a server that were typed, by the panel's names. Nothing is "no limit".
fn limits(input: &Value, all: bool, errors: &mut Map<String, Value>) -> Map<String, Value> {
    let fields = [
        (
            "memory",
            "memory_bytes",
            GIB,
            "Enter the memory in GB, such as 4 or 0.5.",
        ),
        (
            "cpu",
            "cpu_percent",
            100.0,
            "Enter the processor in cores, such as 2 or 0.5.",
        ),
        (
            "disk",
            "disk_bytes",
            GIB,
            "Enter the disk space in GB, such as 20.",
        ),
    ];
    let mut limits = Map::new();
    for (field, name, unit, ask) in fields {
        if !all && input.get(field).is_none() {
            continue;
        }
        match amount(text(input, field), unit).filter(|n| *n > 0) {
            Some(value) => {
                limits.insert(name.into(), value.into());
            }
            None => {
                errors.insert(field.into(), ask.into());
            }
        }
    }
    limits
}

fn create(input: &Value, host: &mut dyn Host) -> Result<Value, String> {
    let mut errors = Map::new();
    if text(input, "name").is_empty() {
        errors.insert("name".into(), "Give the server a name.".into());
    }
    if text(input, "template_id").is_empty() {
        errors.insert("template_id".into(), "Choose a template.".into());
    }
    if text(input, "node_id").is_empty() {
        errors.insert("node_id".into(), "Choose a node.".into());
    }
    let limits = limits(input, true, &mut errors);
    if !errors.is_empty() {
        return Ok(json!({ "errors": errors }));
    }
    let mut server = json!({
        "name": text(input, "name"),
        "template_id": text(input, "template_id"),
        "node_id": text(input, "node_id"),
        "limits": limits,
        "variables": input.get("variables").cloned().unwrap_or_else(|| json!({})),
    });
    if !text(input, "image").is_empty() {
        server["image"] = text(input, "image").into();
    }
    let id =
        host.call(json!({ "call": "own.create", "server": server, "key": text(input, "key") }))?;
    Ok(json!({ "id": id }))
}

/// Only the fields that are in the input change.
fn resize(input: &Value, host: &mut dyn Host) -> Result<Value, String> {
    let mut errors = Map::new();
    let limits = limits(input, false, &mut errors);
    if !errors.is_empty() {
        return Ok(json!({ "errors": errors }));
    }
    if !limits.is_empty() {
        host.call(json!({ "call": "own.resize", "id": text(input, "id"), "limits": limits }))?;
    }
    Ok(json!({}))
}

/// A budget as the form has it. A total is either "no limit", which is its own box, or a number.
fn save(input: &Value, host: &mut dyn Host) -> Result<Value, String> {
    let mut errors = Map::new();
    let servers = text(input, "servers")
        .parse::<i64>()
        .ok()
        .filter(|n| (0..=100).contains(n));
    if servers.is_none() {
        errors.insert("servers".into(), "Use from 0 to 100 servers.".into());
    }
    let mut total = |field: &str, unit: f64| {
        if input[format!("{field}_unlimited")].as_bool() == Some(true) {
            return Value::Null;
        }
        match amount(text(input, field), unit) {
            Some(value) => value.into(),
            None => {
                errors.insert(field.into(), "Enter a total, or tick No limit.".into());
                Value::Null
            }
        }
    };
    let memory = total("memory", GIB);
    let cpu = total("cpu", 100.0);
    let disk = total("disk", GIB);
    if input["node_ids"].as_array().is_none_or(Vec::is_empty) {
        errors.insert("node_ids".into(), "Choose at least one node.".into());
    }
    if !errors.is_empty() {
        return Ok(json!({ "errors": errors }));
    }
    host.call(json!({
        "call": "budget.set",
        "user_id": text(input, "user_id"),
        "budget": {
            "servers": servers,
            "memory_bytes": memory,
            "cpu_percent": cpu,
            "disk_bytes": disk,
            "node_ids": input["node_ids"],
            // Null is every group, which the form says with a box of its own.
            "group_ids": input["group_ids"],
            "root_installs": input["root_installs"].as_bool() == Some(true),
            "may_delete": input["may_delete"].as_bool() == Some(true),
        },
    }))?;
    Ok(json!({}))
}
