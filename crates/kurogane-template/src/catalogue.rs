//! The templates an admin can add with one click: the community eggs that `tools/e2e-eggs.sh`
//! installs and runs, built in from where the importer's tests read them. None of them was found
//! to need a root install.

use crate::{
    Template,
    egg::{self, EggError, Outcome},
};

pub struct Entry {
    /// Stored with the template made from the entry, so it never changes.
    pub id: &'static str,
    pub group: &'static str,
    egg: &'static str,
    /// Where the startup command is cut off for the server to work as tested, and what to say
    /// about that.
    cut: Option<(&'static str, &'static str)>,
}

macro_rules! entry {
    ($id:literal, $group:literal) => {
        Entry {
            id: $id,
            group: $group,
            egg: include_str!(concat!("../tests/eggs/", $id, ".json")),
            cut: None,
        }
    };
}

pub const CATALOGUE: &[Entry] = &[
    entry!("vanilla", "Minecraft"),
    entry!("bungeecord", "Minecraft"),
    entry!("nanolimbo", "Minecraft"),
    entry!("mindustry", "Games"),
    entry!("necesse", "Games"),
    Entry {
        // The stop signal ends the filter first, and the server then quits without saving.
        cut: Some((
            " > >(sed",
            "Changed from the egg: the output filter was taken out of the startup command, because \
             with it the world is not saved when the server stops. CONSOLE_FILTER has no effect.",
        )),
        ..entry!("valheim", "Games")
    },
    entry!("terraria", "Games"),
    entry!("teeworlds", "Games"),
    entry!("openmp", "Games"),
];

impl Entry {
    /// The template the entry adds, and what an admin should know about it.
    pub fn template(&self) -> Result<(Template, Vec<String>), EggError> {
        let import = egg::import(self.egg)?;
        let mut template = import.template;
        let mut review = import.report;
        review.retain(|item| item.outcome == Outcome::Review);
        let mut notes = Vec::new();
        if let Some((from, note)) = self.cut
            && let Some(end) = template.startup.find(from)
        {
            template.startup.truncate(end);
            // What the importer says about the command no longer holds.
            review.retain(|item| item.field.as_deref() != Some("startup"));
            notes.push(note.to_owned());
        }
        notes.extend(review.into_iter().map(|item| {
            let field = item.field.as_deref();
            match field.and_then(|field| field.strip_prefix("variables.")) {
                Some(key) => format!("{key}: {}. {}", item.title, item.detail),
                None => format!("{}. {}", item.title, item.detail),
            }
        }));
        Ok((template, notes))
    }
}

#[cfg(test)]
mod tests {
    use super::CATALOGUE;
    use crate::{Template, egg};

    #[test]
    fn every_entry_is_its_egg_but_for_the_change_it_names() {
        for entry in CATALOGUE {
            let (template, notes) = entry.template().expect(entry.id);
            let yaml = template.to_yaml().expect(entry.id);
            assert_eq!(Template::from_document(&yaml).expect(entry.id), template);
            let mut egg = egg::import(entry.egg).expect(entry.id).template;
            let changed = template.startup != egg.startup;
            assert_eq!(changed, entry.id == "valheim", "{}", entry.id);
            let said = notes.iter().any(|note| note.starts_with("Changed from"));
            assert_eq!(said, changed, "{}", entry.id);
            if changed {
                assert!(egg.startup.starts_with(&template.startup));
                assert!(
                    template.startup.ends_with("-crossplay \")"),
                    "{}",
                    template.startup
                );
                egg.startup.clone_from(&template.startup);
            }
            assert_eq!(template, egg, "{}", entry.id);
        }
    }
}
