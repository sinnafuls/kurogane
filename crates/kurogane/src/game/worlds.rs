//! Worlds: directories at the top with a `level.dat`, and where their dimensions are, in the
//! layouts of Vanilla, Paper and 26.x.

use super::nbt::{self, Tag};

pub const OVERWORLD: &str = "minecraft:overworld";
const NETHER: &str = "minecraft:the_nether";
const END: &str = "minecraft:the_end";

/// What Paper puts beside a world for a dimension: the suffix, the dimension and its directory.
pub const BESIDE: [(&str, &str, &str); 2] =
    [("_nether", NETHER, "DIM-1"), ("_the_end", END, "DIM1")];

/// The game version a `level.dat` was saved by.
pub fn version(level_dat: &[u8]) -> Option<String> {
    let level = nbt::read(level_dat)?;
    let name = level.get("Data")?.get("Version")?.get("Name")?;
    name.text().filter(|n| n.len() <= 64).map(ToOwned::to_owned)
}

pub fn dimension_name(id: &str) -> String {
    match id {
        OVERWORLD => "Overworld".into(),
        NETHER => "Nether".into(),
        END => "The End".into(),
        other => other.to_owned(),
    }
}

/// Whether a name can be that of a new world: one directory, not hidden, and one that the game
/// and its commands take as it is.
pub fn name_is_valid(name: &str) -> bool {
    (1..=64).contains(&name.chars().count())
        && !name.starts_with(['.', ' '])
        && !name.ends_with(' ')
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
}

/// The name of the world among `names` that this one is a dimension of, and which.
pub fn beside<'a>(name: &'a str, names: &[String]) -> Option<(&'a str, &'static str)> {
    BESIDE.iter().find_map(|(suffix, id, _)| {
        let world = name.strip_suffix(suffix)?;
        names.iter().any(|n| n == world).then_some((world, *id))
    })
}

/// Reads a `level.dat` for its `LastPlayed`, in milliseconds.
pub fn last_played(level_dat: &[u8]) -> Option<i64> {
    let level = nbt::read(level_dat)?;
    level.get("Data")?.get("LastPlayed").and_then(Tag::int)
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions_and_names() {
        let new = include_bytes!("testdata/java26/level.dat");
        assert_eq!(super::version(new).as_deref(), Some("26.4.1"));
        assert!(super::last_played(new).is_some());
        for bad in ["", ".", "..", ".hidden", "a/b", "a\\b", " a", "a "] {
            assert!(!super::name_is_valid(bad), "{bad:?}");
        }
        assert!(super::name_is_valid("My World_2"));
        let names = ["world".to_owned()];
        assert_eq!(
            super::beside("world_nether", &names).map(|b| b.0),
            Some("world")
        );
        assert_eq!(super::beside("other_nether", &names), None);
    }
}
