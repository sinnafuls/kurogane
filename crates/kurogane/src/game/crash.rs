//! Crash reports of Minecraft and the Java machine, and which mods or plugins they point at.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use utoipa::ToSchema;

const MAX_STACK: usize = 200;
const MAX_LINE: usize = 1_024;
const MAX_SUSPECTS: usize = 20;
/// Of the class names one jar is known by.
const MAX_PACKAGES: usize = 20_000;

/// What is never a suspect: the game, Java, the loaders, server software and their libraries.
const PACKAGES: &[&str] = &[
    "java.",
    "javax.",
    "jdk.",
    "sun.",
    "com.sun.",
    "net.minecraft.",
    "com.mojang.",
    "net.minecraftforge.",
    "net.neoforged.",
    "net.fabricmc.",
    "org.spongepowered.",
    "cpw.mods.",
    "org.bukkit.",
    "org.spigotmc.",
    "io.papermc.",
    "com.destroystokyo.",
    "co.aikar.",
    "org.apache.",
    "org.slf4j.",
    "io.netty.",
    "com.google.",
    "it.unimi.",
    "org.objectweb.",
    "oshi.",
];
const IDS: &[&str] = &[
    "minecraft",
    "forge",
    "neoforge",
    "fml",
    "fabricloader",
    "fabric",
    "java",
    "mixin",
    "mixinextras",
];

#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
pub struct Suspect {
    pub name: String,
    pub mod_id: Option<String>,
    pub file: Option<String>,
    pub why: String,
}

#[derive(Debug, Default)]
pub struct Report {
    pub description: Option<String>,
    pub exception: Option<String>,
    pub stack: Vec<String>,
    pub suspects: Vec<Suspect>,
    /// Classes of the stack that nothing in the report gives to a mod: jars may tell.
    pub unowned: Vec<String>,
}

fn cut(line: &str) -> String {
    line.chars().take(MAX_LINE).collect()
}

/// The line that says what happened, for a list of crashes.
pub fn description(text: &str) -> Option<String> {
    let mut lines = text.lines();
    if let Some(found) = lines.clone().find_map(|l| l.strip_prefix("Description: ")) {
        return Some(cut(found));
    }
    // Of the Java machine: the first line after its banner that says something.
    lines
        .find(|l| l.contains("detected by the Java Runtime") || l.contains("insufficient memory"))
        .and_then(|first| {
            if first.contains("insufficient memory") {
                return Some(cut(first.trim_start_matches(['#', ' '])));
            }
            lines
                .map(|l| l.trim_start_matches('#').trim())
                .find(|l| !l.is_empty())
                .map(cut)
        })
}

/// A mod or plugin as the report's own list has it.
struct Listed {
    name: String,
    file: Option<String>,
}

/// The mod lists of Forge, NeoForge and Fabric, by id.
fn mods(text: &str) -> BTreeMap<String, Listed> {
    let mut mods = BTreeMap::new();
    let mut fabric = None;
    for line in text.lines() {
        let depth = line.len() - line.trim_start_matches('\t').len();
        let body = line.trim();
        if body.starts_with("Fabric Mods:") {
            fabric = Some(depth);
            continue;
        }
        if let Some(at) = fabric {
            if depth <= at {
                fabric = None;
            } else if let Some((id, rest)) = body.split_once(": ") {
                let name = rest.rsplit_once(' ').map_or(rest, |r| r.0);
                mods.insert(
                    id.to_owned(),
                    Listed {
                        name: cut(name),
                        file: None,
                    },
                );
            }
            continue;
        }
        let mut columns = body.split('|').map(str::trim);
        if let (Some(file), Some(name), Some(id)) = (columns.next(), columns.next(), columns.next())
            && file.ends_with(".jar")
            && !id.is_empty()
        {
            mods.insert(
                id.to_owned(),
                Listed {
                    name: cut(name),
                    file: Some(cut(file)),
                },
            );
        }
    }
    mods
}

struct Frame<'a> {
    /// The module of `TRANSFORMER/id@version/…`.
    module: Option<&'a str>,
    class: &'a str,
    method: &'a str,
    jar: Option<&'a str>,
}

fn frame(line: &str) -> Option<Frame<'_>> {
    let rest = line.trim_start().strip_prefix("at ")?;
    let (call, after) = rest.split_once('(')?;
    let (mut module, mut path) = (None, call);
    while let Some((part, tail)) = path.split_once('/') {
        // A lambda's class ends in `/0x…`.
        if tail.starts_with("0x") {
            break;
        }
        if let Some((name, _)) = part.split_once('@') {
            module = Some(name);
        }
        path = tail;
    }
    let (class, method) = path.rsplit_once('.')?;
    // `~[file.jar%2383!/:?]` or `[file.jar:?]`.
    let jar = after.split_once('[').and_then(|(_, tail)| {
        let end = tail.find(".jar")?;
        let name = &tail[..end + 4];
        (!name.contains([']', ' '])).then_some(name)
    });
    Some(Frame {
        module,
        class,
        method,
        jar,
    })
}

fn known(class: &str) -> bool {
    PACKAGES.iter().any(|p| class.starts_with(p))
}

/// Ids in `handler$abc000$modid$name`, as mixins name what they add.
fn mixin_of(method: &str) -> Option<&str> {
    let mut parts = method.split('$');
    let kind = parts.next()?;
    let handler = matches!(
        kind,
        "handler" | "redirect" | "modify" | "wrapOperation" | "wrapWithCondition" | "localvar"
    );
    let _ = parts.next()?;
    let id = parts.next()?;
    parts.next()?;
    (handler && !id.is_empty()).then_some(id)
}

/// Reads a report. `jars` are the files in `mods` and `plugins`, as paths.
pub fn read(text: &str, jars: &[String]) -> Report {
    let mods = mods(text);
    let file_of = |jar: &str| {
        jars.iter()
            .find(|path| path.rsplit('/').next() == Some(jar))
            .cloned()
    };
    let mut report = Report {
        description: description(text),
        ..Report::default()
    };
    let mut seen = BTreeSet::new();
    let mut suspect = |report: &mut Report, id: Option<&str>, jar: Option<String>, why: &str| {
        if id.is_some_and(|id| IDS.contains(&id)) || report.suspects.len() >= MAX_SUSPECTS {
            return;
        }
        let listed = id.and_then(|id| mods.get(id));
        let file = jar.or_else(|| {
            let file = listed?.file.as_deref()?;
            file_of(file).or_else(|| Some(file.to_owned()))
        });
        let id = id.map(ToOwned::to_owned).or_else(|| {
            let name = file.as_deref()?.rsplit('/').next()?;
            let found = mods.iter().find(|(_, l)| l.file.as_deref() == Some(name));
            found.map(|(id, _)| id.clone())
        });
        let name = listed
            .or_else(|| mods.get(id.as_deref()?))
            .map(|l| l.name.clone())
            .or_else(|| id.clone())
            .or_else(|| {
                let file = file.as_deref()?.rsplit('/').next()?;
                Some(file.trim_end_matches(".jar").to_owned())
            });
        let Some(name) = name else { return };
        let key = (id.clone(), if id.is_some() { None } else { file.clone() });
        if seen.insert(key) {
            report.suspects.push(Suspect {
                name,
                mod_id: id,
                file,
                why: why.to_owned(),
            });
        }
    };

    // The report's own list: `Suspected Mods:` and the lines below it that are indented more.
    let mut listing = None;
    for line in text.lines() {
        let depth = line.len() - line.trim_start().len();
        let body = line.trim();
        let entry = if let Some(rest) = body.strip_prefix("Suspected Mod") {
            listing = Some(depth);
            rest.split_once(':').map(|r| r.1.trim())
        } else if listing.is_some_and(|at| depth > at) {
            Some(body)
        } else {
            listing = None;
            None
        };
        if let Some((_, rest)) = entry.and_then(|e| e.split_once(" ("))
            && let Some((id, _)) = rest.split_once(')')
            && !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            suspect(&mut report, Some(id), None, "The report names it.");
        }
    }

    // The exception and the frames of the first trace; `Caused by` belongs to it.
    let java = text.contains("Java Runtime Environment");
    let mut lines = text.lines();
    if java {
        report.exception = lines
            .by_ref()
            .skip_while(|l| !l.starts_with("# Problematic frame:"))
            .nth(1)
            .map(|l| cut(l.trim_start_matches(['#', ' '])));
        report.stack = text
            .lines()
            .skip_while(|l| !l.starts_with("Java frames:") && !l.starts_with("Native frames:"))
            .skip(1)
            .take_while(|l| !l.trim().is_empty())
            .take(MAX_STACK)
            .map(cut)
            .collect();
    } else {
        let start = text.lines().position(|l| l.starts_with("Description: "));
        let trace = text
            .lines()
            .skip(start.map_or(0, |i| i + 1))
            .skip_while(|l| l.trim().is_empty())
            .take_while(|l| !l.trim().is_empty());
        for line in trace {
            if report.exception.is_none() {
                report.exception = Some(cut(line));
            } else if report.stack.len() < MAX_STACK {
                report.stack.push(cut(line.trim_start_matches('\t')));
            }
        }
    }

    let mut unowned = BTreeSet::new();
    for line in &report.stack.clone() {
        // Frames of the report have had their indent taken off; a JVM's say `j  pkg.Class.m()V`.
        let line = match line.split_once("  ") {
            Some(("j" | "J", call)) => {
                let call = call.split_once(' ').filter(|c| c.0.parse::<u32>().is_ok());
                call.map_or_else(|| line.clone(), |c| format!("at {}", c.1))
            }
            _ => line.clone(),
        };
        let Some(frame) = frame(&line) else {
            continue;
        };
        if let Some(id) = mixin_of(frame.method) {
            suspect(
                &mut report,
                Some(id),
                None,
                "A change it makes to the game is in the stack.",
            );
        }
        let jar = frame.jar.and_then(file_of);
        match frame.module {
            // Plain modules of Java and libraries have dots; mods do not.
            Some(id) if !id.contains('.') && !known(frame.class) => {
                suspect(&mut report, Some(id), jar, "Its code is in the stack.");
            }
            _ if known(frame.class) => {}
            _ => match jar {
                Some(jar) => suspect(&mut report, None, Some(jar), "Its code is in the stack."),
                None if frame.jar.is_none() => {
                    unowned.insert(frame.class.to_owned());
                }
                None => {}
            },
        }
    }
    // Mixins are also named beside frames: `from mod create`, `APP:create.mixins.json`.
    for line in &report.stack.clone() {
        for part in line.split("from mod ").skip(1) {
            let id: &str = part.split([',', '}', ' ', ')']).next().unwrap_or_default();
            if !id.is_empty() && id != "(unknown)" {
                suspect(
                    &mut report,
                    Some(id),
                    None,
                    "A change it makes to the game is in the stack.",
                );
            }
        }
    }
    report.unowned = unowned.into_iter().collect();
    report
}

/// The classes that the end of a jar names, from as much of its directory as `tail` holds.
pub fn classes(tail: &[u8]) -> BTreeSet<String> {
    let mut classes = BTreeSet::new();
    let mut at = 0;
    while let Some(found) = tail[at..].windows(4).position(|w| w == b"PK\x01\x02") {
        let header = at + found;
        let length = |i: usize| {
            let bytes = tail.get(header + i..header + i + 2)?;
            Some(usize::from(u16::from_le_bytes(bytes.try_into().ok()?)))
        };
        let (Some(name), Some(extra), Some(comment)) = (length(28), length(30), length(32)) else {
            break;
        };
        let Some(path) = tail.get(header + 46..header + 46 + name) else {
            break;
        };
        if let Some(class) = std::str::from_utf8(path)
            .ok()
            .and_then(|p| p.strip_suffix(".class"))
        {
            classes.insert(class.replace('/', "."));
        }
        if classes.len() >= MAX_PACKAGES {
            break;
        }
        at = header + 46 + name + extra + comment;
        at = at.min(tail.len());
    }
    classes
}

/// Adds the jars that alone hold a class that nothing else explained.
pub fn blame(report: &mut Report, jars: &[(String, BTreeSet<String>)]) {
    for class in &report.unowned {
        let mut holders = jars.iter().filter(|(_, classes)| classes.contains(class));
        if let (Some((jar, _)), None) = (holders.next(), holders.next())
            && report.suspects.len() < MAX_SUSPECTS
            && !report.suspects.iter().any(|s| s.file.as_ref() == Some(jar))
        {
            let name = jar.rsplit('/').next().unwrap_or(jar);
            report.suspects.push(Suspect {
                name: name.trim_end_matches(".jar").to_owned(),
                mod_id: None,
                file: Some(jar.clone()),
                why: format!("It holds {class}, which is in the stack."),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_reports() {
        let watchdog = include_str!("testdata/crash-watchdog.txt");
        let report = read(watchdog, &[]);
        assert_eq!(report.description.as_deref(), Some("Watching Server"));
        assert!(
            report
                .exception
                .is_some_and(|e| e.starts_with("java.lang.Error"))
        );
        assert!(report.stack.len() > 10);
        // Only the game, its loader and libraries are in it.
        assert_eq!(report.suspects, []);
        assert_eq!(report.unowned, [] as [String; 0]);

        let jvm = read(include_str!("testdata/hs_err.log"), &[]);
        assert!(jvm.description.is_some_and(|d| d.starts_with("SIGSEGV")));
        assert_eq!(jvm.exception.as_deref(), Some("C  [libc.so.6+0xac7c0]"));
        assert!(!jvm.stack.is_empty());
    }

    #[test]
    fn mods_under_com_are_suspects_too() {
        let report = "---- Minecraft Crash Report ----\nDescription: Ticking entity\n\n\
java.lang.NullPointerException: x\n\
\tat TRANSFORMER/create@0.5/com.simibubi.create.Thing.tick(Thing.java:1) ~[create-0.5.jar%23!/:?]\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.world.Level.handler$zz$lithium$tick(Level.java)\n\
\tat com.example.plugin.Main.run(Main.java:3) ~[Example-1.jar:?]\n\
\tat com.other.Lib.go(Lib.java:3)\n\
\tat java.base/java.lang.Thread.run(Thread.java:1)\n\n\
Suspected Mods:\n\tJade (jade), Version: 1\n\t\tat x\n\nMod List: \n\
\t\tcreate-0.5.jar |Create |create |0.5 |\n";
        let jars = ["mods/create-0.5.jar", "plugins/Example-1.jar"].map(String::from);
        let mut read = read(report, &jars);
        let found: Vec<_> = read.suspects.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(found, ["jade", "Create", "lithium", "Example-1"]);
        assert_eq!(read.unowned, ["com.other.Lib"]);
        let holder = (
            "mods/other.jar".to_owned(),
            ["com.other.Lib".to_owned()].into(),
        );
        blame(&mut read, &[holder]);
        assert_eq!(
            read.suspects.last().and_then(|s| s.file.as_deref()),
            Some("mods/other.jar")
        );
    }

    #[test]
    fn a_jar_directory() {
        let mut header = b"PK\x01\x02".to_vec();
        header.resize(46, 0);
        header[28] = 9;
        header.extend(b"a/B.class");
        assert_eq!(classes(&header), ["a.B".to_owned()].into());
        assert_eq!(classes(&header[..50]), BTreeSet::new());
    }
}
