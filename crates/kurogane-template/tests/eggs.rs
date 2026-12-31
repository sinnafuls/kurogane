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

#[test]
fn an_egg_of_the_game_rust_is_suggested_its_plugins() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/eggs");
    let text = std::fs::read_to_string(dir.join("teeworlds.json")).expect("the egg");
    let takes = |change: &dyn Fn(&mut serde_json::Value)| {
        let mut egg: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        change(&mut egg);
        let import = egg::import(&egg.to_string()).expect("an import");
        import.template.capabilities.iter().any(|c| c == "rust")
    };
    assert!(takes(
        &|egg| egg["startup"] = "./RustDedicated -batchmode".into()
    ));
    assert!(takes(&|egg| {
        egg["scripts"]["installation"]["script"] = "steamcmd +app_update 258550 validate".into();
    }));
    assert!(!takes(&|egg| {
        egg["scripts"]["installation"]["script"] = "steamcmd +app_update 2585500".into();
    }));
    assert!(takes(&|egg| {
        egg["variables"] = serde_json::json!([{
            "name": "App", "env_variable": "SRCDS_APPID", "default_value": "258550",
            "user_viewable": false, "user_editable": false, "rules": "required|string"
        }]);
    }));
    assert!(!takes(&|_| {}));
}

#[test]
fn the_program_an_egg_starts_suggests_how_its_game_is_asked_who_plays() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/eggs");
    let text = std::fs::read_to_string(dir.join("teeworlds.json")).expect("the egg");
    for (startup, wanted) in [
        ("./bedrock_server", Some("query-bedrock")),
        (
            "./srcds_run -game garrysmod -port {{SERVER_PORT}}",
            Some("query-source"),
        ),
        (
            "$(pwd)/alpine/opt/cfx-server/FXServer +exec server.cfg",
            Some("query-fivem"),
        ),
        ("./teeworlds_srv", None),
    ] {
        let mut egg: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        egg["startup"] = startup.into();
        let import = egg::import(&egg.to_string()).expect(startup);
        let found: Vec<_> = import
            .template
            .capabilities
            .iter()
            .filter(|capability| capability.starts_with("query-"))
            .map(String::as_str)
            .collect();
        assert_eq!(found, Vec::from_iter(wanted), "{startup}");
    }
}
