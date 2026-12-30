//! Names and help for the settings of `server.properties` and Palworld.

use super::Format;

#[derive(Clone, Copy)]
pub(super) struct Known {
    pub label: &'static str,
    pub help: &'static str,
    pub options: Option<&'static [&'static str]>,
    /// Free text, even where it looks like a number or a boolean.
    pub text: bool,
}

const fn setting(label: &'static str, help: &'static str) -> Known {
    Known {
        label,
        help,
        options: None,
        text: false,
    }
}

const fn choice(
    label: &'static str,
    help: &'static str,
    options: &'static [&'static str],
) -> Known {
    Known {
        options: Some(options),
        ..setting(label, help)
    }
}

const fn free(label: &'static str, help: &'static str) -> Known {
    Known {
        text: true,
        ..setting(label, help)
    }
}

const PROPERTIES: &[(&str, Known)] = &[
    (
        "allow-flight",
        setting(
            "Allow flight",
            "Lets players fly with mods instead of being kicked.",
        ),
    ),
    (
        "allow-nether",
        setting("Allow the Nether", "Whether portals lead to the Nether."),
    ),
    (
        "difficulty",
        choice(
            "Difficulty",
            "How hard the game is.",
            &["peaceful", "easy", "normal", "hard"],
        ),
    ),
    (
        "enable-command-block",
        setting("Command blocks", "Whether command blocks run."),
    ),
    (
        "enforce-whitelist",
        setting(
            "Enforce the whitelist",
            "Kicks players who are taken off the whitelist.",
        ),
    ),
    (
        "force-gamemode",
        setting(
            "Force game mode",
            "Puts players into the default game mode when they join.",
        ),
    ),
    (
        "gamemode",
        choice(
            "Game mode",
            "The mode new players start in.",
            &["survival", "creative", "adventure", "spectator"],
        ),
    ),
    (
        "generate-structures",
        setting(
            "Generate structures",
            "Villages and other structures in new terrain.",
        ),
    ),
    (
        "hardcore",
        setting("Hardcore", "A death ends the game for that player."),
    ),
    (
        "level-name",
        free("World", "The directory of the world that is played."),
    ),
    ("level-seed", free("Seed", "Used when a new world is made.")),
    (
        "level-type",
        free("World type", "The kind of terrain of a new world."),
    ),
    (
        "max-players",
        setting("Most players", "How many can be online at once."),
    ),
    (
        "max-world-size",
        setting(
            "World border limit",
            "The farthest the world border can be, in blocks.",
        ),
    ),
    (
        "motd",
        free("Message of the day", "Shown in the server list."),
    ),
    (
        "online-mode",
        setting("Online mode", "Checks each player's account with Mojang."),
    ),
    (
        "op-permission-level",
        choice(
            "Operator level",
            "What operators may do.",
            &["1", "2", "3", "4"],
        ),
    ),
    (
        "player-idle-timeout",
        setting(
            "Idle timeout",
            "Minutes after which an idle player is kicked; 0 never.",
        ),
    ),
    (
        "pvp",
        setting(
            "Player versus player",
            "Whether players can hurt each other.",
        ),
    ),
    (
        "resource-pack",
        free("Resource pack", "The address of a pack offered to players."),
    ),
    (
        "server-port",
        setting("Port", "The port the game listens on."),
    ),
    (
        "simulation-distance",
        setting(
            "Simulation distance",
            "How far around a player things move, in chunks.",
        ),
    ),
    (
        "spawn-protection",
        setting(
            "Spawn protection",
            "Blocks around the spawn that only operators change.",
        ),
    ),
    (
        "view-distance",
        setting("View distance", "How far players see, in chunks."),
    ),
    (
        "white-list",
        setting("Whitelist", "Only listed players can join."),
    ),
];

const PALWORLD: &[(&str, Known)] = &[
    (
        "BaseCampWorkerMaxNum",
        setting("Workers at a base", "The most Pals that work at one base."),
    ),
    (
        "BuildObjectDeteriorationDamageRate",
        setting("Building decay", "How fast buildings decay."),
    ),
    (
        "CollectionDropRate",
        setting("Gathered items", "How much gathering gives."),
    ),
    (
        "DayTimeSpeedRate",
        setting("Day speed", "How fast the day passes."),
    ),
    (
        "DeathPenalty",
        choice(
            "Death penalty",
            "What a player drops on death.",
            &["None", "Item", "ItemAndEquipment", "All"],
        ),
    ),
    (
        "Difficulty",
        choice(
            "Difficulty",
            "A preset of the settings.",
            &["None", "Casual", "Normal", "Hard"],
        ),
    ),
    (
        "EnemyDropItemRate",
        setting("Dropped items", "How much enemies drop."),
    ),
    (
        "ExpRate",
        setting("Experience", "How fast players and Pals gain experience."),
    ),
    (
        "NightTimeSpeedRate",
        setting("Night speed", "How fast the night passes."),
    ),
    (
        "PalCaptureRate",
        setting("Capture rate", "How easily Pals are caught."),
    ),
    (
        "PalEggDefaultHatchingTime",
        setting("Egg hatching", "Hours to hatch the largest eggs."),
    ),
    (
        "PalSpawnNumRate",
        setting("Pal numbers", "How many Pals appear."),
    ),
    (
        "RCONEnabled",
        setting("RCON", "Lets tools give commands to the server."),
    ),
    (
        "RCONPort",
        setting("RCON port", "The port RCON listens on."),
    ),
    (
        "ServerDescription",
        free("Description", "Shown in the server list."),
    ),
    (
        "ServerName",
        free("Server name", "Shown in the server list."),
    ),
    (
        "ServerPassword",
        free("Password", "Asked of players who join."),
    ),
    (
        "AdminPassword",
        free("Admin password", "Gives the rights of an administrator."),
    ),
    (
        "ServerPlayerMaxNum",
        setting("Most players", "How many can be online at once."),
    ),
    (
        "WorkSpeedRate",
        setting("Work speed", "How fast Pals work."),
    ),
    (
        "bEnableFriendlyFire",
        setting(
            "Friendly fire",
            "Whether players of one guild can hurt each other.",
        ),
    ),
    (
        "bIsPvP",
        setting(
            "Player versus player",
            "Whether players can hurt each other.",
        ),
    ),
];

pub(super) fn of(format: Format, key: &str) -> Option<Known> {
    let table = match format {
        Format::Properties => PROPERTIES,
        Format::Palworld => PALWORLD,
        _ => return None,
    };
    table.iter().find(|(name, _)| *name == key).map(|(_, k)| *k)
}
