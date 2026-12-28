//! Community eggs of different kinds, and the whole report of each.

use std::fmt::Write;

use kurogane_template::{Template, egg};

const EGGS: [&str; 10] = [
    "vanilla",
    "paper",
    "bungeecord",
    "nanolimbo",
    "mindustry",
    "necesse",
    "valheim",
    "terraria",
    "teeworlds",
    "openmp",
];

#[test]
fn each_egg_imports_with_its_report() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/eggs");
    let mut changed = Vec::new();
    for name in EGGS {
        let text = std::fs::read_to_string(dir.join(format!("{name}.json"))).expect(name);
        let import = egg::import(&text).expect(name);

        let yaml = import.template.to_yaml().expect(name);
        assert_eq!(Template::from_document(&yaml).expect(name), import.template);
        assert!(!import.template.install.root);

        let mut report = format!("{}\n", import.format);
        for item in &import.report {
            writeln!(
                report,
                "{:?} | {} | {} | {}",
                item.outcome,
                item.field.as_deref().unwrap_or("-"),
                item.title,
                item.detail
            )
            .expect("writes");
        }
        let expected = dir.join(format!("{name}.report.txt"));
        if std::env::var_os("UPDATE_REPORTS").is_some() {
            std::fs::write(&expected, &report).expect(name);
        }
        if std::fs::read_to_string(&expected).unwrap_or_default() != report {
            println!("== {name}\n{report}");
            changed.push(name);
        }
    }
    assert!(
        changed.is_empty(),
        "the reports of {changed:?} are not as expected"
    );
}
