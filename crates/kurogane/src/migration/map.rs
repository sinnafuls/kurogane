//! What something of Pterodactyl is here. All of it is untrusted, and what cannot be carried over
//! exactly becomes a sentence for the admin.

use std::collections::{BTreeMap, BTreeSet};

use kurogane_core::{
    FieldError, Permission,
    api::Limits,
    schedules::{Schedule, ScheduleTask, TaskKind, Trigger},
};
use kurogane_db::{migrations::Port, schedules::PER_SERVER};
use kurogane_template::Template;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use super::source;
use crate::{
    admin,
    api::servers::{check_schedule_name, check_tasks, next_time, shows_as_written},
    supervisor,
};

const MIB: i64 = 1 << 20;
const MAX_NAME_CHARS: usize = 64;
const MAX_PORT_NOTE_CHARS: usize = 64;
/// Of extra ports, databases and backups.
const MAX_FEATURE: i64 = 100;
const MAX_TASKS: usize = 20;

/// A name of the other panel, fit for a sentence.
pub(super) fn shown(text: &str) -> String {
    supervisor::clean(text).chars().take(64).collect()
}

/// An address of the other panel, fit to be shown.
pub(super) fn shown_email(text: &str) -> String {
    supervisor::clean(text).chars().take(254).collect()
}

/// The egg as the file that the panel would have exported, which the importer reads.
pub(super) fn egg_file(egg: &source::Egg, features: &[String]) -> String {
    let variables: Vec<Value> = egg
        .relationships
        .variables
        .iter()
        .flat_map(|list| &list.data)
        .map(|one| {
            let v = &one.attributes;
            json!({
                "name": v.name,
                "description": v.description,
                "env_variable": v.env_variable,
                "default_value": v.default_value.as_deref().unwrap_or_default(),
                "user_viewable": v.user_viewable,
                "user_editable": v.user_editable,
                "rules": v.rules,
                "field_type": "text",
            })
        })
        .collect();
    let text = |value: &Value| match value {
        Value::String(text) => text.clone(),
        Value::Null => "{}".to_owned(),
        other => other.to_string(),
    };
    json!({
        "meta": { "version": "PTDL_v2" },
        "name": egg.name,
        "description": egg.description,
        "features": features,
        "docker_images": egg.docker_images,
        "file_denylist": egg.config["file_denylist"],
        "startup": egg.startup,
        "config": {
            "files": text(&egg.config["files"]),
            "startup": text(&egg.config["startup"]),
            "logs": text(&egg.config["logs"]),
            "stop": egg.config["stop"],
        },
        "scripts": { "installation": {
            "script": egg.script["install"],
            "container": egg.script["container"],
            "entrypoint": egg.script["entry"],
        }},
        "variables": variables,
    })
    .to_string()
}

/// The server's name, cut to what a name here may be.
pub(super) fn name(source: &str, notes: &mut Vec<String>) -> String {
    let kept = fitted(source, MAX_NAME_CHARS);
    let kept = if kept.is_empty() {
        "server".to_owned()
    } else {
        kept
    };
    if kept != source.trim() {
        notes.push(format!("The name was changed to {kept}."));
    }
    kept
}

/// What of a text is one visible line of at most `most` characters.
fn fitted(text: &str, most: usize) -> String {
    let visible: String = text
        .chars()
        .filter(|c| !c.is_control() && !supervisor::unseen(*c))
        .collect();
    let cut: String = visible.trim().chars().take(most).collect();
    let cut = cut.trim().to_owned();
    if shows_as_written(&cut) {
        cut
    } else {
        String::new()
    }
}

/// As the source has them. 0 is no limit there.
pub(super) fn limits(source: &source::Limits) -> Limits {
    Limits {
        memory_bytes: source.memory.max(0).saturating_mul(MIB),
        cpu_percent: i32::try_from(source.cpu.max(0)).unwrap_or(i32::MAX),
        disk_bytes: source.disk.max(0).saturating_mul(MIB),
    }
}

fn feature(value: Option<i64>, what: &str, notes: &mut Vec<String>) -> i16 {
    let value = value.unwrap_or(0).max(0);
    if value > MAX_FEATURE {
        notes.push(format!("The limit on {what} was lowered to {MAX_FEATURE}."));
    }
    i16::try_from(value.min(MAX_FEATURE)).unwrap_or(0)
}

pub(super) struct Features {
    pub databases: i16,
    pub backups: i16,
    pub ports: i16,
}

pub(super) fn features(server: &source::Server, notes: &mut Vec<String>) -> Features {
    let of = &server.feature_limits;
    Features {
        databases: feature(of.databases, "databases", notes),
        backups: feature(of.backups, "backups", notes),
        // Pterodactyl counts the primary port against its limit, and Kurogane does not.
        ports: feature(of.allocations.map(|limit| limit - 1), "ports", notes),
    }
}

/// The primary port first.
pub(super) fn ports(server: &source::Server, notes: &mut Vec<String>) -> Vec<Port> {
    let mut all: Vec<&source::Allocation> = server.allocations().collect();
    all.sort_by_key(|a| (a.id != server.allocation, a.port));
    if all.len() > MAX_FEATURE as usize + 1 {
        notes.push("Only 101 of its ports are carried over.".to_owned());
        all.truncate(MAX_FEATURE as usize + 1);
    }
    all.iter()
        .map(|allocation| {
            let written = allocation.notes.as_deref().unwrap_or_default().trim();
            let note = fitted(written, MAX_PORT_NOTE_CHARS);
            if note != written {
                notes.push(format!("The note of port {} was changed.", allocation.port));
            }
            Port {
                number: allocation.port,
                note,
            }
        })
        .collect()
}

pub(super) struct Startup {
    pub image: String,
    /// None means the template's.
    pub command: Option<String>,
    pub variables: Vec<(String, String)>,
}

/// The image, command and values, each only as the template allows it.
pub(super) fn startup(
    server: &source::Server,
    egg: &source::Egg,
    template: &Template,
    notes: &mut Vec<String>,
) -> Startup {
    let image = if template.images.contains(&server.container.image) {
        server.container.image.clone()
    } else {
        notes.push(format!(
            "The image {} is not one of the template's, so the default one is used.",
            shown(&server.container.image)
        ));
        template.images.default_image().to_owned()
    };
    let written = server.container.startup_command.trim();
    let own = !written.is_empty()
        && written != egg.startup.as_deref().unwrap_or_default().trim()
        && written != template.startup.trim();
    let command = own.then(|| written.to_owned()).filter(|command| {
        let checked = template.check_startup(command);
        if checked.is_err() {
            notes.push(
                "The server's own startup command is not accepted here, so the template's is used."
                    .to_owned(),
            );
        }
        checked.is_ok()
    });

    let given: BTreeMap<&str, &str> = server
        .variables()
        .filter_map(|v| {
            let value = v.server_value.as_ref().or(v.default_value.as_ref())?;
            Some((v.env_variable.as_str(), value.as_str()))
        })
        .collect();
    let mut variables = Vec::new();
    for variable in &template.variables {
        let Some(value) = given.get(variable.key.as_str()) else {
            if variable.check(&variable.default).is_err() {
                notes.push(format!(
                    "Set {} in the server's settings before you start it.",
                    variable.key
                ));
            }
            continue;
        };
        if variable.check(value).is_ok() {
            variables.push((variable.key.clone(), (*value).to_owned()));
        } else {
            notes.push(format!(
                "The value of {} is not accepted here, so the default is used.",
                variable.key
            ));
        }
    }
    for key in given.keys() {
        if !template.variables.iter().any(|v| v.key == *key) {
            notes.push(format!("The variable {} is not carried over.", shown(key)));
        }
    }
    Startup {
        image,
        command,
        variables,
    }
}

/// The rights of Kurogane, each with all the rights of Pterodactyl that together cover it.
const RIGHTS: &[(Permission, &[&str])] = {
    use Permission as P;
    &[
        (P::ConsoleRead, &["websocket.connect"]),
        (P::ConsoleWrite, &["control.console"]),
        (P::PowerStart, &["control.start"]),
        (P::PowerStop, &["control.stop"]),
        (P::PowerRestart, &["control.restart"]),
        (P::PowerKill, &["control.stop"]),
        (P::FilesRead, &["file.read", "file.read-content"]),
        (
            P::FilesWrite,
            &["file.create", "file.update", "file.delete", "file.archive"],
        ),
        (P::FilesSftp, &["file.sftp"]),
        (P::StartupRead, &["startup.read"]),
        (P::StartupWrite, &["startup.update", "startup.docker-image"]),
        (P::BackupsRead, &["backup.read"]),
        (P::BackupsCreate, &["backup.create"]),
        (P::BackupsRestore, &["backup.restore"]),
        (P::BackupsDownload, &["backup.download"]),
        (P::BackupsDelete, &["backup.delete"]),
        (P::SchedulesRead, &["schedule.read"]),
        (
            P::SchedulesWrite,
            &["schedule.create", "schedule.update", "schedule.delete"],
        ),
        (P::NetworkRead, &["allocation.read"]),
        (
            P::NetworkWrite,
            &[
                "allocation.create",
                "allocation.update",
                "allocation.delete",
            ],
        ),
        (P::DatabasesRead, &["database.read"]),
        (P::DatabasesWrite, &["database.create", "database.delete"]),
        // It renews passwords too, which there needs `update`.
        (
            P::DatabasesPassword,
            &["database.view_password", "database.update"],
        ),
        (
            P::MembersManage,
            &["user.read", "user.create", "user.update", "user.delete"],
        ),
        (P::ActivityRead, &["activity.read"]),
        (P::ServerRename, &["settings.rename"]),
        (P::ServerReinstall, &["settings.reinstall"]),
    ]
};

/// What a member may do here: never more than there, but that who may stop may also kill.
pub(super) fn permissions(who: &str, names: &[String], notes: &mut Vec<String>) -> Vec<Permission> {
    let held: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    let mut used = BTreeSet::new();
    let mut given = Vec::new();
    for (permission, needed) in RIGHTS {
        if needed.iter().all(|name| held.contains(name)) {
            given.push(*permission);
            used.extend(needed.iter().copied());
        }
    }
    let dropped: Vec<String> = held
        .difference(&used)
        .take(50)
        .map(|name| shown(name))
        .collect();
    if !dropped.is_empty() {
        notes.push(format!(
            "{who} does not get what {} allowed, which has no equal here.",
            dropped.join(", ")
        ));
    }
    given
}

/// The schedules, all of them paused.
pub(super) fn schedules(
    source: &[source::Schedule],
    time_zone: &str,
    now: OffsetDateTime,
    notes: &mut Vec<String>,
) -> Vec<Schedule> {
    let most = usize::try_from(PER_SERVER).unwrap_or(usize::MAX);
    let mut made = Vec::new();
    for schedule in source {
        let shown = shown(&schedule.name);
        let cron = &schedule.cron;
        let cron = format!(
            "{} {} {} {} {}",
            cron.minute, cron.hour, cron.day_of_month, cron.month, cron.day_of_week
        );
        let mut errors: Vec<FieldError> = Vec::new();
        next_time(&cron, time_zone, now, &mut errors);
        if !errors.is_empty() || made.len() >= most {
            notes.push(format!("The schedule {shown} is not carried over."));
            continue;
        }
        let mut name = fitted(&schedule.name, MAX_NAME_CHARS);
        if name.is_empty() {
            "Schedule".clone_into(&mut name);
        }
        let name = check_schedule_name(&name, &mut errors);
        let mut tasks: Vec<&source::Task> = schedule
            .relationships
            .tasks
            .data
            .iter()
            .map(|one| &one.attributes)
            .collect();
        tasks.sort_by_key(|task| task.sequence_id);
        let mut kept = Vec::new();
        let mut lost = BTreeSet::new();
        if schedule.only_when_online {
            lost.insert("\"only when online\"");
        }
        for task in tasks {
            if task.continue_on_failure {
                lost.insert("\"continue on failure\"");
            }
            let (kind, value) = match task.action.as_str() {
                "command" => (TaskKind::Command, task.payload.clone()),
                "power" => (TaskKind::Power, task.payload.clone()),
                "backup" => {
                    if !task.payload.trim().is_empty() {
                        lost.insert("a backup's ignored files");
                    }
                    (TaskKind::Backup, name.clone())
                }
                _ => {
                    lost.insert("a task of an unknown kind");
                    continue;
                }
            };
            let task = ScheduleTask {
                id: None,
                address_hint: None,
                secret: None,
                kind,
                value,
                delay_seconds: i32::try_from(task.time_offset.clamp(0, 3600)).unwrap_or(0),
            };
            let mut wrong = Vec::new();
            check_tasks(std::slice::from_ref(&task), &mut wrong);
            if wrong.is_empty() && kept.len() < MAX_TASKS {
                kept.push(task);
            } else {
                lost.insert("a task that is not accepted here");
            }
        }
        if !lost.is_empty() {
            let lost: Vec<&str> = lost.into_iter().collect();
            notes.push(format!(
                "The schedule {shown} is carried over without {}.",
                lost.join(" and ")
            ));
        }
        if kept.is_empty() {
            notes.push(format!(
                "The schedule {shown} has no task left, so it is left out."
            ));
            continue;
        }
        made.push(Schedule {
            id: Uuid::now_v7(),
            name,
            trigger: Trigger::Time,
            cron: Some(cron),
            time_zone: Some(time_zone.to_owned()),
            conditions: Vec::new(),
            cooldown_seconds: None,
            runs_per_hour: None,
            held: false,
            enabled: false,
            tasks: kept,
            next_at: None,
            last_run: None,
            created_at: now,
        });
    }
    if !made.is_empty() {
        notes.push("Its schedules are paused. Turn them on when the old server is off.".to_owned());
    }
    made
}

/// The username to ask for, the `n`th time: the source's where it is allowed, with a number
/// behind it from the second time on.
pub(super) fn username(source: &str, n: u32) -> String {
    let kept: String = source
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "_.-".contains(*c))
        .skip_while(|c| !c.is_ascii_alphanumeric())
        .collect();
    let suffix = if n > 1 {
        format!("-{n}")
    } else {
        String::new()
    };
    let room = 32 - suffix.len();
    let mut name: String = kept.chars().take(room).collect();
    if admin::check_username(&name).is_err() {
        "user".clone_into(&mut name);
    }
    name + &suffix
}

#[cfg(test)]
mod tests {
    use kurogane_core::Permission as P;

    use super::{RIGHTS, permissions, username};

    fn given(names: &[&str]) -> Vec<P> {
        let names: Vec<String> = names.iter().map(|&n| n.to_owned()).collect();
        permissions("x", &names, &mut Vec::new())
    }

    #[test]
    fn a_right_that_needs_several_is_given_only_with_all_of_them() {
        for (right, needed) in RIGHTS {
            assert!(given(needed).contains(right), "{right:?}");
            for left_out in 0..needed.len() {
                let mut some = needed.to_vec();
                some.remove(left_out);
                assert!(!given(&some).contains(right), "{right:?} from {some:?}");
            }
        }
    }

    #[test]
    fn nothing_gives_what_pterodactyl_has_no_name_for() {
        let all: Vec<&str> = RIGHTS
            .iter()
            .flat_map(|(_, needed)| needed.iter().copied())
            .collect();
        let given = given(&all);
        for never in [P::StartupCommand, P::ServerDelete, P::BackupsSettings] {
            assert!(!given.contains(&never), "{never:?}");
        }
        let mut notes = Vec::new();
        assert!(permissions("x", &["control.*".to_owned()], &mut notes).is_empty());
        assert_eq!(notes.len(), 1);
    }

    #[test]
    fn usernames_are_made_to_fit() {
        assert_eq!(username("ada", 1), "ada");
        assert_eq!(username("ada", 2), "ada-2");
        assert_eq!(username("_Ada Lovelace!", 1), "AdaLovelace");
        assert_eq!(username("éé", 3), "user-3");
        assert_eq!(username(&"a".repeat(40), 12).len(), 32);
    }
}
