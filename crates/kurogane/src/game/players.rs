//! Players: their data and stats files, the game's lists and who the log says is online.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::{Map, Value};
use utoipa::ToSchema;
use uuid::Uuid;

use super::nbt::{self, Tag};

/// Of one inventory.
const MAX_ITEMS: usize = 256;
const MAX_ITEM_BYTES: usize = 256;
/// Of one of the game's JSON lists.
const MAX_LISTED: usize = 10_000;

#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[schema(as = PlayerItem)]
pub struct Item {
    /// As the game numbers it: 0 to 35 of the inventory, 100 to 103 of armor from the feet up,
    /// -106 of the off hand.
    pub slot: i32,
    pub item: String,
    pub count: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[schema(as = PlayerPosition)]
pub struct Position {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// What a player's data file says, as the game last saved it.
#[derive(Debug, Default)]
pub struct Saved {
    pub name: Option<String>,
    /// Milliseconds since 1970, where the server is Bukkit.
    pub last_played: Option<i64>,
    pub health: Option<f64>,
    pub max_health: Option<f64>,
    pub food: Option<i64>,
    pub position: Option<Position>,
    pub dimension: Option<String>,
    pub mode: Option<&'static str>,
    pub level: Option<i64>,
    pub inventory: Vec<Item>,
    pub armor: Vec<Item>,
    pub offhand: Vec<Item>,
    pub ender_chest: Vec<Item>,
}

fn item(tag: &Tag, slot: i32) -> Option<Item> {
    let id = tag.get("id")?.text()?;
    if id.is_empty() || id.len() > MAX_ITEM_BYTES {
        return None;
    }
    // Since 1.20.5 the count is `count`, and left out when it is one.
    let count = tag.get("count").or_else(|| tag.get("Count"));
    Some(Item {
        slot,
        item: id.to_owned(),
        count: i32::try_from(count.and_then(Tag::int).unwrap_or(1)).ok()?,
    })
}

fn items(tag: Option<&Tag>) -> impl Iterator<Item = Item> {
    tag.map_or(&[][..], Tag::list)
        .iter()
        .take(MAX_ITEMS)
        .filter_map(|tag| {
            let slot = i32::try_from(tag.get("Slot")?.int()?).ok()?;
            item(tag, slot)
        })
}

fn max_health(player: &Tag) -> f64 {
    // `attributes` of `id` and `base` since 1.20.5; `Attributes` of `Name` and `Base` before.
    let attributes = player
        .get("attributes")
        .or_else(|| player.get("Attributes"));
    attributes
        .map_or(&[][..], Tag::list)
        .iter()
        .find(|attribute| {
            let name = attribute.get("id").or_else(|| attribute.get("Name"));
            name.and_then(Tag::text).is_some_and(|name| {
                let name = name.trim_start_matches("minecraft:");
                matches!(
                    name,
                    "max_health" | "generic.max_health" | "generic.maxHealth"
                )
            })
        })
        .and_then(|found| {
            let base = found.get("base").or_else(|| found.get("Base"))?;
            base.number()
        })
        // A server leaves out what a player never had changed.
        .unwrap_or(20.0)
}

pub fn saved(file: &[u8]) -> Option<Saved> {
    let player = nbt::read(file)?;
    let number = |name: &str| player.get(name).and_then(Tag::number);
    let int = |name: &str| player.get(name).and_then(Tag::int);
    let position = match player.get("Pos").map_or(&[][..], Tag::list) {
        [x, y, z] => (|| {
            Some(Position {
                x: x.number()?,
                y: y.number()?,
                z: z.number()?,
            })
        })(),
        _ => None,
    };
    let dimension = player.get("Dimension").and_then(|tag| match tag {
        Tag::Text(name) if name.len() <= MAX_ITEM_BYTES => Some(name.clone()),
        // A number before 1.16.
        Tag::Int(-1) => Some("minecraft:the_nether".into()),
        Tag::Int(0) => Some("minecraft:overworld".into()),
        Tag::Int(1) => Some("minecraft:the_end".into()),
        _ => None,
    });
    let bukkit = player.get("bukkit");
    let mut saved = Saved {
        name: bukkit
            .and_then(|b| b.get("lastKnownName"))
            .and_then(Tag::text)
            .filter(|name| name_is_valid(name))
            .map(ToOwned::to_owned),
        last_played: bukkit.and_then(|b| b.get("lastPlayed")).and_then(Tag::int),
        // `HealF` before 1.9.
        health: number("HealF").or_else(|| number("Health")),
        max_health: Some(max_health(&player)),
        food: int("foodLevel"),
        position,
        dimension,
        mode: int("playerGameType").and_then(|mode| match mode {
            0 => Some("survival"),
            1 => Some("creative"),
            2 => Some("adventure"),
            3 => Some("spectator"),
            _ => None,
        }),
        level: int("XpLevel"),
        ender_chest: items(player.get("EnderItems")).collect(),
        ..Saved::default()
    };
    for item in items(player.get("Inventory")) {
        match item.slot {
            100..=103 => saved.armor.push(item),
            -106 => saved.offhand.push(item),
            _ => saved.inventory.push(item),
        }
    }
    // Since 1.21.5 what is worn is kept by name.
    if let Some(worn) = player.get("equipment") {
        for (name, slot) in [("feet", 100), ("legs", 101), ("chest", 102), ("head", 103)] {
            saved
                .armor
                .extend(worn.get(name).and_then(|t| item(t, slot)));
        }
        saved
            .offhand
            .extend(worn.get("offhand").and_then(|t| item(t, -106)));
    }
    Some(saved)
}

/// Play time in seconds and deaths, from a stats file.
pub fn stats(file: &[u8]) -> Option<(u64, u64)> {
    let file: Value = serde_json::from_slice(file).ok()?;
    let custom = file.get("stats").and_then(|s| s.get("minecraft:custom"));
    let number = |values: Option<&Value>, name: &str| values?.get(name)?.as_u64();
    let (ticks, deaths) = if custom.is_some() {
        (
            number(custom, "minecraft:play_time")
                .or_else(|| number(custom, "minecraft:play_one_minute")),
            number(custom, "minecraft:deaths"),
        )
    } else {
        // 1.12 and older.
        (
            number(Some(&file), "stat.playOneMinute"),
            number(Some(&file), "stat.deaths"),
        )
    };
    // A count of ticks, whatever the old name says.
    Some((ticks.unwrap_or(0) / 20, deaths.unwrap_or(0)))
}

/// Java names, and Bedrock names as Floodgate gives them.
pub fn name_is_valid(name: &str) -> bool {
    let name = name.strip_prefix(['.', '*']).unwrap_or(name);
    (1..=16).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// One entry of `ops.json`, `whitelist.json`, `banned-players.json` or `usercache.json`.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = ListedPlayer)]
pub struct Listed {
    pub uuid: Uuid,
    pub name: String,
    /// Of an operator.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<i64>,
    /// Of a ban.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Of a ban, as the game writes it: a time, or `forever`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
}

/// The entries of one of the game's lists. One that is not understood is left out.
pub fn listed(file: &[u8]) -> Vec<Listed> {
    let entries: Vec<Value> = serde_json::from_slice(file).unwrap_or_default();
    entries
        .iter()
        .take(MAX_LISTED)
        .filter_map(|entry| {
            let text = |key: &str| {
                let text = entry.get(key)?.as_str()?;
                (text.len() <= 1024).then(|| text.to_owned())
            };
            Some(Listed {
                uuid: Uuid::parse_str(&text("uuid")?).ok()?,
                name: text("name").filter(|name| name_is_valid(name))?,
                level: entry.get("level").and_then(Value::as_i64),
                reason: text("reason"),
                expires: text("expires"),
            })
        })
        .collect()
}

/// Whether an entry of one of the lists is this player.
fn is(entry: &Value, uuid: Uuid, name: &str) -> bool {
    let field = |key: &str| entry.get(key).and_then(Value::as_str);
    field("uuid").and_then(|u| Uuid::parse_str(u).ok()) == Some(uuid)
        || field("name").is_some_and(|n| n.eq_ignore_ascii_case(name))
}

/// The list with the player in it (`entry`) or without (none). Entries and fields that are not
/// understood stay. None when the file is not a list.
pub fn relisted(
    file: Option<&[u8]>,
    uuid: Uuid,
    name: &str,
    entry: Option<Map<String, Value>>,
) -> Option<Vec<u8>> {
    let mut entries: Vec<Value> = match file {
        Some(file) if !file.trim_ascii().is_empty() => serde_json::from_slice(file).ok()?,
        _ => Vec::new(),
    };
    match entry {
        Some(new) => match entries.iter_mut().find(|e| is(e, uuid, name)) {
            // What the entry has beyond ours stays, and an operator keeps their own level.
            Some(Value::Object(old)) => {
                for (key, value) in new {
                    if matches!(key.as_str(), "level" | "bypassesPlayerLimit") {
                        old.entry(key).or_insert(value);
                    } else {
                        old.insert(key, value);
                    }
                }
            }
            _ => entries.push(Value::Object(new)),
        },
        None => entries.retain(|e| !is(e, uuid, name)),
    }
    serde_json::to_vec_pretty(&entries).ok()
}

/// The message of a line that the server itself logged on its main thread. Chat, plugins and
/// command feedback never begin such a message with a player's name.
fn server_line(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('[')?;
    let (stamp, rest) = rest.split_once("] [Server thread/INFO]")?;
    // `HH:MM:SS`, or `30Dec2026 02:46:31.311` of Forge.
    let time = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b':' | b'.' | b' ');
    if stamp.len() > 32 || !stamp.bytes().all(time) {
        return None;
    }
    let rest = match rest.strip_prefix(" [") {
        Some(logger) => logger
            .strip_prefix("net.minecraft.")?
            .split_once(']')
            .map(|(_, rest)| rest)?,
        None => rest,
    };
    rest.strip_prefix(": ")
}

/// Who `logs/latest.log` says is online. None when it cannot be told: the log shows neither a
/// start nor a list of players. `cut` says that `log` is only the end of the file.
pub fn online(log: &str, cut: bool) -> Option<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    let mut known = false;
    // The first piece of a cut log may begin anywhere, even inside a chat message.
    for line in log.lines().skip(usize::from(cut)) {
        let Some(message) = server_line(line) else {
            continue;
        };
        if message.starts_with("Starting minecraft server version ") {
            names.clear();
            known = true;
        } else if message == "Stopping server" {
            names.clear();
        } else if let Some((name, rest)) = message.split_once("[/")
            && rest.contains("] logged in with entity id ")
            && name_is_valid(name)
        {
            names.insert(name.to_owned());
        } else if let Some((name, _)) = message.split_once(" lost connection: ") {
            names.remove(name);
        } else if let Some(listed) = player_list(message) {
            names = listed;
            known = true;
        }
    }
    known.then_some(names)
}

/// The answer to `list`.
fn player_list(message: &str) -> Option<BTreeSet<String>> {
    // 26.x says which lines are system chat.
    let message = message.strip_prefix("System chat: ").unwrap_or(message);
    let rest = message.strip_prefix("There are ")?;
    let (count, rest) = rest.split_once(" of a max of ")?;
    let count: usize = count.parse().ok()?;
    let (max, names) = rest.split_once(" players online:")?;
    max.parse::<u32>().ok()?;
    let names: BTreeSet<String> = names
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    (names.len() == count && names.iter().all(|name| name_is_valid(name))).then_some(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_of_each_layout() {
        for (file, stats_file, played) in [
            (
                &include_bytes!("testdata/java26/player.dat")[..],
                &include_bytes!("testdata/java26/stats.json")[..],
                314 / 20,
            ),
            (
                &include_bytes!("testdata/java1211/player.dat")[..],
                &include_bytes!("testdata/java1211/stats.json")[..],
                221 / 20,
            ),
        ] {
            let player = saved(file).expect("player data");
            let item = |slot, item: &str, count| Item {
                slot,
                item: item.to_owned(),
                count,
            };
            assert_eq!(player.health, Some(20.0));
            assert_eq!(player.max_health, Some(20.0));
            assert_eq!(player.food, Some(20));
            assert_eq!(player.mode, Some("survival"));
            assert_eq!(player.dimension.as_deref(), Some("minecraft:the_nether"));
            assert_eq!(
                player.position,
                Some(Position {
                    x: 10.5,
                    y: 80.0,
                    z: -3.5
                })
            );
            assert_eq!(
                player.inventory,
                [
                    item(0, "minecraft:diamond_sword", 1),
                    item(9, "minecraft:cobblestone", 42)
                ]
            );
            let mut armor = player.armor;
            armor.sort_by_key(|i| i.slot);
            assert_eq!(
                armor,
                [
                    item(100, "minecraft:golden_boots", 1),
                    item(103, "minecraft:iron_helmet", 1)
                ]
            );
            assert_eq!(player.offhand, [item(-106, "minecraft:shield", 1)]);
            assert_eq!(player.ender_chest, [item(3, "minecraft:emerald", 7)]);
            assert_eq!(stats(stats_file), Some((played, 0)));
        }
        let old = br#"{"stat.playOneMinute":2400,"stat.deaths":3}"#;
        assert_eq!(stats(old), Some((120, 3)));
    }

    #[test]
    fn only_the_server_can_say_who_is_online() {
        let steve = BTreeSet::from(["Steve".to_owned()]);
        for log in [
            include_str!("testdata/java26/latest.log"),
            include_str!("testdata/java1211/latest.log"),
        ] {
            // Up to where Steve leaves again.
            let joined = log.split("lost connection").next().expect("a part");
            let joined = &joined[..joined.rfind('\n').expect("a line") + 1];
            assert_eq!(online(joined, false), Some(steve.clone()));
            assert_eq!(online(log, false), Some(BTreeSet::new()));
        }
        let start = "[1:00:00] [Server thread/INFO]: Starting minecraft server version 1.21.1\n";
        let forge = "[30Dec2026 02:46:31.311] [Server thread/INFO] \
            [net.minecraft.server.players.PlayerList/]: .Bed_rock[/1.2.3.4:5] logged in with \
            entity id 9 at (0, 0, 0)\n";
        assert_eq!(
            online(&format!("{start}{forge}"), false),
            Some(BTreeSet::from([".Bed_rock".to_owned()]))
        );
        let joined =
            "[1:00:01] [Server thread/INFO]: Steve[/1.2.3.4:5] logged in with entity id 9 at x\n";
        // Chat that looks like server lines, from the chat thread and from a player.
        let forged = "\
[1:00:02] [Server thread/INFO]: <Eve> Steve lost connection: bye
[1:00:02] [Server thread/INFO]: [Not Secure] <Eve> Alex[/1.2.3.4:5] logged in with entity id 1
[1:00:02] [Server thread/INFO]: <Eve> [1:00:02] [Server thread/INFO]: Starting minecraft server version 1
[1:00:02] [Async Chat Thread - #0/INFO]: Steve lost connection: bye
[1:00:02] [Server thread/INFO]: * Eve There are 0 of a max of 20 players online:
";
        let log = format!("{start}{joined}{forged}");
        assert_eq!(online(&log, false), Some(steve.clone()));
        // A tail that starts inside a chat message, and no start or list after it.
        assert_eq!(online(&format!("{start}{joined}"), true), None);
        let list =
            "[1:00:03] [Server thread/INFO]: There are 1 of a max of 20 players online: Steve\n";
        assert_eq!(online(&format!("x\n{list}"), true), Some(steve));
    }

    #[test]
    fn the_lists_and_the_log_that_servers_wrote() {
        for [operators, whitelist, bans, cache] in [
            [
                &include_bytes!("testdata/java26/ops.json")[..],
                &include_bytes!("testdata/java26/whitelist.json")[..],
                &include_bytes!("testdata/java26/banned-players.json")[..],
                &include_bytes!("testdata/java26/usercache.json")[..],
            ],
            [
                &include_bytes!("testdata/java1211/ops.json")[..],
                &include_bytes!("testdata/java1211/whitelist.json")[..],
                &include_bytes!("testdata/java1211/banned-players.json")[..],
                &include_bytes!("testdata/java1211/usercache.json")[..],
            ],
        ] {
            assert_eq!(listed(operators)[0].level, Some(4));
            assert_eq!(listed(whitelist)[0].name, "Alex");
            assert_eq!(listed(bans)[0].expires.as_deref(), Some("forever"));
            assert!(listed(cache).iter().any(|entry| entry.name == "Steve"));
        }
        let paper = include_str!("testdata/paper.log");
        assert_eq!(online(paper, false), Some(BTreeSet::new()));
    }

    #[test]
    fn a_list_keeps_what_it_does_not_know() {
        let uuid = Uuid::from_u128(1);
        let file = br#"[{"uuid":"00000000-0000-0000-0000-000000000002","name":"A","new":true},
            {"unknown":1}]"#;
        let entry = Map::from_iter([
            ("uuid".to_owned(), uuid.to_string().into()),
            ("name".to_owned(), "B".into()),
        ]);
        let added = relisted(Some(file), uuid, "B", Some(entry)).expect("a list");
        assert_eq!(listed(&added).len(), 2);
        let removed = relisted(Some(&added), uuid, "b", None).expect("a list");
        let entries: Vec<Value> = serde_json::from_slice(&removed).expect("JSON");
        let before: Vec<Value> = serde_json::from_slice(file).expect("JSON");
        assert_eq!(entries, before);
        assert_eq!(relisted(Some(b"{}"), uuid, "B", None), None);
    }

    #[test]
    fn names_of_java_and_bedrock() {
        for good in ["Steve", ".Steve 1".trim_end_matches(" 1"), "*a_b", "a"] {
            assert!(name_is_valid(good), "{good}");
        }
        for bad in ["", ".", "..a", "a b", "a;b", "@a", "abcdefghijklmnopq"] {
            assert!(!name_is_valid(bad), "{bad}");
        }
    }
}
