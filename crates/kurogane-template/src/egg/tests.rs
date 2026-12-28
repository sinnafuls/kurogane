use serde_json::{Map, Value, json};

use super::{Import, Outcome, import};
use crate::{ConfigValue, Rules, Signal, Template, Variable};

fn egg() -> Value {
    json!({
        "meta": { "version": "PTDL_v2" },
        "name": "Test Game",
        "startup": "./run -p {{SERVER_PORT}}",
        "docker_images": { "Zulu": "z:1", "Alpha": "a:1" },
        "config": { "files": "{}", "startup": "{\"done\": \"Ready\"}", "stop": "^C", "logs": "{}" },
        "scripts": { "installation": {
            "script": "#!/bin/bash\r\necho ok\r\n", "container": "d:12", "entrypoint": "bash" } },
        "variables": [],
    })
}

fn variable(rules: &str, default: &str) -> Value {
    json!({ "name": "V", "env_variable": "V", "default_value": default, "rules": rules,
            "user_viewable": true, "user_editable": true })
}

fn read(egg: &Value) -> Import {
    let import = import(&egg.to_string()).expect("imports");
    let yaml = import.template.to_yaml().expect("writes");
    assert_eq!(
        Template::from_document(&yaml).expect(&yaml),
        import.template
    );
    import
}

fn refused(egg: &str) -> String {
    import(egg).expect_err("refused").to_string()
}

fn reviews(import: &Import) -> Vec<&str> {
    import
        .report
        .iter()
        .filter(|item| item.outcome == Outcome::Review)
        .map(|item| item.detail.as_str())
        .collect()
}

fn converted(rules: &str, default: &str) -> (Variable, Vec<String>) {
    let mut source = egg();
    source["variables"] = json!([variable(rules, default)]);
    let import = read(&source);
    let problems = reviews(&import).into_iter().map(str::to_owned).collect();
    (import.template.variables[0].clone(), problems)
}

#[test]
fn a_plain_egg_becomes_a_template() {
    let template = read(&egg()).template;
    assert_eq!(template.symbol, "Tg");
    // `json!` sorts keys, and the default image is the first one written.
    let text = egg().to_string().replace(
        r#"{"Alpha":"a:1","Zulu":"z:1"}"#,
        r#"{"Zulu":"z:1","Alpha":"a:1"}"#,
    );
    let images = import(&text).expect("imports").template.images;
    assert_eq!(images.default_image(), "z:1");
    assert_eq!(template.stop.signal, Some(Signal::Int));
    assert_eq!(template.ready.expect("ready").contains, ["Ready"]);
    assert_eq!(template.install.script, "#!/bin/bash\necho ok\n");
    assert!(!template.install.root);
}

#[test]
fn a_filter_that_the_stop_signal_can_end_is_reported() {
    let reported = |startup: &str, stop: &str| {
        let mut source = egg();
        source["startup"] = json!(startup);
        source["config"]["stop"] = json!(stop);
        let import = read(&source);
        assert_eq!(import.template.startup, startup);
        assert_eq!(import.template.stop.timeout.0, 600);
        reviews(&import)
            .iter()
            .any(|detail| detail.contains("quit without saving"))
    };
    assert!(reported("./run > >(sed -u s/a/b/)", "^C"));
    assert!(reported("./run 2>&1 | grep -v noise", "^C"));
    assert!(!reported("./run || ./other", "^C"));
    assert!(!reported("./run | grep -v noise", "stop"));
}

#[test]
fn version_1_and_objects_instead_of_strings_are_read() {
    let mut source = egg();
    source["meta"]["version"] = json!("PTDL_v1");
    source
        .as_object_mut()
        .expect("object")
        .remove("docker_images");
    source["images"] = json!(["b:2", "a:1"]);
    source["config"] = json!({ "startup": { "done": ["one", "regex:t.o"] }, "stop": "^^C",
        "files": null });
    source["scripts"]["installation"]["script"] = Value::Null;
    let import = read(&source);
    assert_eq!(import.format, "PTDL_v1");
    assert_eq!(import.template.images.default_image(), "b:2");
    assert_eq!(
        import.template.ready.as_ref().expect("ready").contains,
        ["one"]
    );
    assert_eq!(import.template.install.script, "");
    assert_eq!(import.template.stop.signal, Some(Signal::Int));
    assert!(reviews(&import).iter().any(|d| d.contains("regex:t.o")));
}

#[test]
fn images_without_labels_are_reported() {
    for images in [json!("z:1"), json!(["z:1"])] {
        let mut source = egg();
        source["docker_images"] = images;
        let import = read(&source);
        assert_eq!(import.template.images.default_image(), "z:1");
        assert!(reviews(&import).iter().any(|d| d.contains("no labels")));
    }
    assert!(
        !reviews(&read(&egg()))
            .iter()
            .any(|d| d.contains("no labels"))
    );
}

#[test]
fn placeholders_are_renamed_and_never_filled_in() {
    let mut source = egg();
    source["variables"] = json!([{ "env_variable": "maxplayers", "default_value": "8",
        "rules": "required|integer" }]);
    source["startup"] =
        json!("run {{ maxplayers }} {{server.build.default.port}} {{P_UUID}} ${HOME}");
    source["config"]["files"] = json!({ "/a/./b.yml": { "parser": "yml", "find": {
        "port": "{{server.allocations.default.port}}",
        "host": "0:{{server.build.default.port}}",
        "max": "{{server.build.env.maxplayers}}",
        "mem": "{{server.build.memory}}",
        "on": true,
        "bad": "{{config.docker.interface}}",
        "servers.*.address": "x",
        "swap": { "a": "b" },
    } }, "../up": { "parser": "file", "find": { "a": "b" } },
         "c.toml": { "parser": "toml", "find": { "a": "b" } } })
    .to_string()
    .into();
    let import = read(&source);
    assert_eq!(
        import.template.startup,
        "run {{MAXPLAYERS}} {{SERVER_PORT}} ${P_UUID} ${HOME}"
    );
    let files = &import.template.config_files;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "a/b.yml");
    let text = |text: &str| ConfigValue::Text(text.into());
    assert_eq!(
        files[0].set.iter().collect::<Vec<_>>(),
        [
            (&"host".into(), &text("0:{{SERVER_PORT}}")),
            (&"max".into(), &text("{{MAXPLAYERS}}")),
            (&"mem".into(), &text("{{SERVER_MEMORY}}")),
            (&"on".into(), &ConfigValue::Boolean(true)),
            (&"port".into(), &text("{{SERVER_PORT}}")),
        ]
    );
    let all = format!("{:?}", import.report);
    for said in [
        "config.docker.interface",
        "servers.*.address",
        "swap",
        "../up",
        "toml",
        "P_UUID",
    ] {
        assert!(all.contains(said), "{said}: {all}");
    }
}

#[test]
fn every_rule_that_the_kind_does_not_enforce_is_said() {
    for (rules, default, said) in [
        (r"required|boolean|regex:/^1$/", "1", "regex:/^1$/"),
        ("required|boolean|alpha", "1", "alpha"),
        ("required|boolean|url", "1", "url"),
        ("required|boolean|starts_with:1", "1", "starts_with:1"),
        ("required|boolean|ends_with:1", "1", "ends_with:1"),
        ("required|boolean|in:0", "0", "in:0"),
        ("required|boolean|min:2", "1", "min:2"),
        (
            "required|in:a,b|alpha_num|starts_with:a",
            "a",
            "starts_with:a",
        ),
        ("required|in:a1,b|alpha", "b", "alpha"),
        ("required|in:a,b|url", "a", "url"),
        ("required|in:a,b|ends_with:a", "a", "ends_with:a"),
        ("required|in:a,bb|max:1", "a", "max:1"),
        ("required|in:1,2|integer|gt:1", "2", "gt:1"),
        ("required|in:a|in:b", "a", "in:b"),
        ("required|string|in:x,y|boolean", "x", "boolean"),
        (
            r"required|numeric|regex:/^\d{4}$/",
            "1234",
            r"regex:/^\d{4}$/",
        ),
        ("required|integer|alpha", "1", "alpha"),
        ("required|integer|url", "1", "url"),
        ("required|numeric|starts_with:1", "1", "starts_with:1"),
        ("required|integer|ends_with:1", "1", "ends_with:1"),
        ("required|string|gt:3", "abcd", "gt:3"),
        ("required|string|lt:9", "abcd", "lt:9"),
        ("required|string|url", "https://a", "url: only a scheme"),
        ("required|string|digits:2|digits:3", "12", "digits:3"),
    ] {
        let (_, problems) = converted(rules, default);
        assert!(
            problems.iter().any(|p| p.contains(said)),
            "{rules}: {problems:?}"
        );
    }
    let mut source = egg();
    source["variables"] = json!([{ "env_variable": "V", "default_value": "a",
        "rules": ["required", 7, { "max": 1 }] }]);
    let import = read(&source);
    let all = format!("{:?}", reviews(&import));
    assert!(all.contains("not text, 7") && all.contains("max"), "{all}");
}

#[test]
fn rules_that_every_value_keeps_are_not_reported() {
    for (rules, default) in [
        ("required|boolean|max:5", "1"),
        ("required|boolean|integer|between:0,1", "0"),
        ("required|numeric|in:1,2,3|min:1|max:3", "1"),
        ("required|string|in:ab,cd|alpha|max:2", "ab"),
    ] {
        let (_, problems) = converted(rules, default);
        assert!(problems.is_empty(), "{rules}: {problems:?}");
    }
    let (variable, _) = converted("required|integer|min:0.5|max:2.5", "1");
    assert_eq!(variable.rules, Rules::Integer { min: 1, max: 2 });
}

#[test]
fn classes_without_the_u_flag_stay_ascii() {
    let matches = |pattern: &str, value: &str| {
        let (variable, problems) = converted(&format!("required|regex:{pattern}"), "");
        assert!(
            !problems.iter().any(|p| p.contains("Not checked")),
            "{pattern}: {problems:?}"
        );
        variable.check(value).is_ok()
    };
    for (pattern, taken, refused) in [
        (r"/^\d+$/", "12", "١٢"),
        (r"/^\D+$/", "١٢", "1"),
        (r"/^\w+$/", "a_1", "é"),
        (r"/^\W+$/", "é-", "a"),
        (r"/^a\sb$/", "a b", "a\u{a0}b"),
        (r"/^a\Sb$/", "a\u{a0}b", "a b"),
        (r"/^[\w.-]+$/", "a.b-c", "é"),
        (r"/^[^\W\d]+$/", "ab_", "é"),
        (r"/^[^\s]+$/x", "a\u{a0}", "a b"),
        (r"/^[]\d]+$/", "]1", "١"),
        (r"/a\b/", "aé", "ab"),
        (r"/^\d+$/u", "١٢", "a"),
        (r"/^\\d$/", r"\d", "1"),
    ] {
        assert!(matches(pattern, taken), "{pattern} takes {taken}");
        assert!(!matches(pattern, refused), "{pattern} refuses {refused}");
    }
    let (_, problems) = converted(r"required|regex:/^[\b]$/", "a");
    assert!(problems.iter().any(|p| p.contains(r"[\b]")), "{problems:?}");
}

#[test]
fn commands_and_scripts_keep_nothing_that_cannot_be_seen() {
    for hidden in [
        '\0', '\u{8}', '\u{b}', '\u{1b}', '\r', '\u{7f}', '\u{85}', '\u{61c}', '\u{200b}',
        '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}', '\u{2028}', '\u{2029}', '\u{202e}',
        '\u{2060}', '\u{2066}', '\u{feff}',
    ] {
        let mut source = egg();
        source["startup"] = json!(format!("./run\t-a{hidden}b"));
        source["scripts"]["installation"]["script"] = json!(format!("echo\ta{hidden}b\r\n"));
        source["scripts"]["installation"]["entrypoint"] = json!(format!("ba{hidden}sh"));
        source["config"]["stop"] = json!(format!("qu{hidden}it"));
        let import = read(&source);
        assert_eq!(import.template.startup, "./run\t-ab", "{hidden:?}");
        assert_eq!(import.template.install.script, "echo\tab\n", "{hidden:?}");
        let changed = reviews(&import);
        let changed = changed.iter().filter(|d| d.starts_with("Removed")).count();
        assert_eq!(changed, 4, "{hidden:?}");
    }
    let report = format!("{:?}", read(&egg()).report);
    assert!(!report.contains("Removed"), "{report}");
}

#[test]
fn the_default_image_is_the_first_written_or_the_report_says_otherwise() {
    // Written as text, because `json!` sorts keys.
    let with_images = |key: &str, images: &str| {
        let mut source = egg();
        source
            .as_object_mut()
            .expect("object")
            .remove("docker_images");
        let text = source.to_string();
        let text = format!("{{\"{key}\":{images},{}", &text[1..]);
        import(&text).expect("imports")
    };
    for key in ["docker_images", "images"] {
        let import = with_images(key, r#"{"Zulu":"z:1","Mike":5,"Alpha":"a:1"}"#);
        assert_eq!(import.template.images.default_image(), "z:1", "{key}");
        assert!(!format!("{:?}", import.report).contains("the default is a:1"));

        let import = with_images(key, r#"{"Zulu":null,"Mike":"m:1","Alpha":"a:1"}"#);
        assert_eq!(import.template.images.default_image(), "m:1", "{key}");
        let said = reviews(&import);
        assert!(
            said.iter().any(|d| d.contains("the default is m:1")),
            "{key}: {said:?}"
        );
    }
}

#[test]
fn variables_that_change_how_programs_run_are_kept_and_pointed_out() {
    for name in [
        "BASH_ENV",
        "ENV",
        "LD_PRELOAD",
        "LD_AUDIT",
        "ld_library_path",
        "PATH",
        "IFS",
    ] {
        for editable in [false, true] {
            let mut source = egg();
            source["variables"] = json!([{ "env_variable": name, "default_value": "x",
                "rules": "string", "user_editable": editable }]);
            let import = read(&source);
            assert_eq!(import.template.variables.len(), 1, "{name}");
            let item = import
                .report
                .iter()
                .find(|item| item.title == "Changes how programs run")
                .unwrap_or_else(|| panic!("{name}: {:?}", import.report));
            assert_eq!(item.outcome, Outcome::Review);
            assert_eq!(item.detail.contains("members may edit"), editable, "{name}");
        }
    }
    let (_, problems) = converted("string", "x");
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn lines_of_a_plain_file_may_be_indented_with_tabs() {
    let mut source = egg();
    source["config"]["files"] = json!({ "a.txt": { "parser": "file",
        "find": { "\tport": "\tport {{server.build.default.port}}" } },
        "b.yml": { "parser": "yaml", "find": { "\tport": "1" } } });
    let files = read(&source).template.config_files;
    assert_eq!(files.len(), 1);
    assert_eq!(
        files[0].set["\tport"],
        ConfigValue::Text("\tport {{SERVER_PORT}}".into())
    );
}

#[test]
fn laravel_rules_are_translated() {
    let text = |min, max, pattern: Option<&str>| Rules::String {
        min,
        max,
        pattern: pattern.map(str::to_owned),
    };
    for (rules, default, expected, optional) in [
        ("required|string|max:20", "a", text(1, 20, None), false),
        ("nullable|string|between:2,5", "", text(2, 5, None), true),
        (
            r"required|regex:/^([\w.-]+)(\.jar|\.zip)$/i|max:80",
            "a.JAR",
            text(1, 80, Some(r"(?i)^([[0-9A-Za-z_].-]+)(\.jar|\.zip)$")),
            false,
        ),
        (
            "nullable|regex:([a-z-0-9]+$)",
            "a",
            text(0, 4096, Some("[a-z-0-9]+$")),
            true,
        ),
        (
            "digits_between:1,5",
            "12",
            text(1, 5, Some("^[0-9]*$")),
            true,
        ),
        (
            "required|numeric|digits_between:1,5",
            "12",
            Rules::Integer { min: 0, max: 99999 },
            false,
        ),
        (
            "required|integer|between:1,10",
            "5",
            Rules::Integer { min: 1, max: 10 },
            false,
        ),
        (
            "required|integer|gt:0|max:9",
            "5",
            Rules::Integer { min: 1, max: 9 },
            false,
        ),
        (
            "required|numeric|min:0.5|max:2",
            "1",
            Rules::Number { min: 0.5, max: 2.0 },
            false,
        ),
        (
            "required|boolean",
            "true",
            Rules::Boolean {
                must_be_true: false,
                digits: false,
            },
            false,
        ),
        (
            "required|boolean|in:0,1",
            "0",
            Rules::Boolean {
                must_be_true: false,
                digits: true,
            },
            false,
        ),
        (
            "required|string|in:easy,\"hard\"",
            "easy",
            Rules::Choice {
                options: vec!["easy".into(), "hard".into()],
            },
            false,
        ),
    ] {
        let (variable, problems) = converted(rules, default);
        assert_eq!(variable.rules, expected, "{rules}");
        assert_eq!(variable.optional, optional, "{rules}");
        assert_eq!(variable.check(default), Ok(()), "{rules}");
        assert!(problems.is_empty(), "{rules}: {problems:?}");
    }
}

#[test]
fn what_cannot_be_checked_is_said() {
    for (rules, default, said) in [
        ("required|regex:/^(?=a)b$/", "b", "regex:/^(?=a)b$/"),
        (r"required|regex:/^(a)\1$/", "aa", r"\1"),
        ("required|regex:/a{1000}{1000}{1000}/", "a", "a{1000}"),
        ("required|regex:unterminated", "a", "unterminated"),
        ("required|string|frobnicate:3", "a", "frobnicate"),
        ("required|string|max:x", "a", "max:x"),
        ("required|integer|between:9,1", "5", "no value"),
        ("required|string|max:3", "too long", "Use at most 3"),
        ("required|numeric", "", "default is empty"),
    ] {
        let (_, problems) = converted(rules, default);
        assert!(
            problems.iter().any(|p| p.contains(said)),
            "{rules}: {problems:?}"
        );
    }
}

#[test]
fn a_rule_that_was_not_converted_is_named_as_the_field() {
    let mut source = egg();
    source["variables"] = json!([variable("required|string|frobnicate:3", "a")]);
    let import = read(&source);
    let item = import
        .report
        .iter()
        .find(|item| item.title == "Rules not fully converted")
        .expect("reported");
    assert_eq!(item.field.as_deref(), Some("variables.V.rules"));
}

#[test]
fn reserved_and_impossible_names_are_left_out() {
    let mut source = egg();
    source["variables"] = json!(
        [
            "SERVER_PORT",
            "STARTUP",
            "home",
            "A-B",
            "1A",
            "",
            "GOOD",
            "good"
        ]
        .map(|name| json!({ "env_variable": name, "rules": "string" }))
    );
    let import = read(&source);
    let keys: Vec<_> = import
        .template
        .variables
        .iter()
        .map(|v| v.key.as_str())
        .collect();
    assert_eq!(keys, ["GOOD"]);
    assert_eq!(reviews(&import).len(), 7, "{:?}", import.report);
}

#[test]
fn scripts_that_may_need_root_are_pointed_out_and_stay_unprivileged() {
    let mut source = egg();
    source["scripts"]["installation"]["script"] =
        json!("# yum is not used\napt-get update && apt-get install -y x\ncurl -o a https://x\n");
    let import = read(&source);
    assert!(!import.template.install.root);
    let reviews = reviews(&import);
    assert!(
        reviews
            .iter()
            .any(|d| d.contains("apt-get") && !d.contains("yum"))
    );
    assert!(reviews.iter().any(|d| d.contains("downloads")));
}

#[test]
fn eggs_that_cannot_be_imported_say_why() {
    let changed = |change: fn(&mut Value)| {
        let mut source = egg();
        change(&mut source);
        source.to_string()
    };
    for (text, why) in [
        ("{".to_owned(), "line 1"),
        ("[]".to_owned(), "not a JSON object"),
        ("{}".to_owned(), "meta.version"),
        ("[".repeat(1 << 19), "cannot be read"),
        ("{\"a\":".repeat(100_000), "cannot be read"),
        ("1e999999".to_owned(), "cannot be read"),
        ("x".repeat(2 << 20), "1 MiB"),
        (
            changed(|e| e["meta"]["version"] = json!("PLCN_v1")),
            "PLCN_v1",
        ),
        (
            changed(|e| e["scripts"]["installation"]["privileged"] = json!(true)),
            "privileged",
        ),
        (
            changed(|e| e["script_is_privileged"] = json!("1")),
            "privileged",
        ),
        (changed(|e| e["startup"] = json!(" \u{0} ")), "startup"),
        (
            changed(|e| e["docker_images"] = json!({ "a": "bad image" })),
            "no image",
        ),
        (changed(|e| e["docker_images"] = json!(5)), "no image"),
        (
            changed(|e| e["scripts"]["installation"]["container"] = json!(null)),
            "no image",
        ),
        (
            changed(|e| e["scripts"]["installation"]["script"] = json!([1])),
            "not text",
        ),
        (
            changed(|e| e["variables"] = json!(vec![json!({}); 300])),
            "variables",
        ),
    ] {
        let said = refused(&text);
        assert!(said.contains(why), "{why}: {said}");
    }
}

#[test]
fn only_a_privileged_flag_that_is_off_is_let_through() {
    for key in ["privileged", "script_is_privileged"] {
        for (value, allowed) in [
            (json!(false), true),
            (json!(null), true),
            (json!(0), true),
            (json!("false"), true),
            (json!(true), false),
            (json!(1), false),
            (json!("1"), false),
            (json!("true"), false),
            (json!("yes"), false),
            (json!([]), false),
        ] {
            let mut top = egg();
            top[key] = value.clone();
            let mut installation = egg();
            installation["scripts"]["installation"][key] = value.clone();
            for source in [top, installation] {
                let result = import(&source.to_string());
                assert_eq!(result.is_ok(), allowed, "{key}: {value}");
            }
        }
    }
}

#[test]
fn hostile_texts_are_cleaned_and_bounded() {
    let nasty = format!("a\u{202e}b\u{0}c\u{1b}[31m\nd{}", "é".repeat(20_000));
    let mut source = egg();
    source["name"] = json!(nasty);
    source["description"] = json!(nasty);
    source["author"] = json!(nasty);
    source["docker_images"] = json!({ (nasty.as_str()): "z:1" });
    source["variables"] = json!([
        { "name": nasty, "description": nasty, "env_variable": "A", "default_value": "x\u{0}\ny",
          "rules": "string", "user_viewable": "yes", "extra": 1e300, "sort": null },
        { "env_variable": nasty, "default_value": [], "rules": {} },
        5,
    ]);
    source["config"]["stop"] = json!(format!("quit\u{0}\nrm{}", "x".repeat(10_000)));
    source["config"]["startup"] = json!("not json");
    source["config"]["files"] = json!("[1]");
    source[nasty.as_str()] = json!(1);
    let import = read(&source);
    let template = &import.template;
    assert!(template.name.starts_with("abc[31m dé"), "{}", template.name);
    assert_eq!(template.name.chars().count(), 100);
    assert_eq!(template.variables[0].default, "xy");
    for item in &import.report {
        for text in [&item.title, &item.detail] {
            assert!(
                !text.chars().any(|c| c.is_control() || c == '\u{202e}'),
                "{item:?}"
            );
            assert!(text.chars().count() <= 600);
        }
    }
    assert!(format!("{:?}", import.report).contains("Unknown fields"));
}

#[test]
fn huge_numbers_stay_within_what_a_template_holds() {
    for rules in [
        "required|integer|min:1e300|max:1e301",
        "required|integer|gt:9223372036854775807|lt:-9223372036854775808",
        "required|numeric|between:-1e308,1e308",
        "required|numeric|max:1e999",
        "required|numeric|digits:4000000000",
        "string|digits_between:1,4294967295",
        "string|min:99999999999999999999|max:18446744073709551616",
    ] {
        let mut source = egg();
        source["variables"] = json!([variable(rules, "1")]);
        read(&source);
    }
}

fn minecraft(variables: Value, files: Value) -> Import {
    let mut source = egg();
    source["features"] = json!(["eula", "java_version"]);
    source["variables"] = variables;
    source["config"]["files"] = files;
    read(&source)
}

fn keys(import: &Import) -> Vec<&str> {
    let variables = &import.template.variables;
    variables.iter().map(|v| v.key.as_str()).collect()
}

fn about_eula(import: &Import) -> Vec<(Outcome, &str)> {
    import
        .report
        .iter()
        .filter(|item| item.field.as_deref() == Some("variables.EULA"))
        .filter(|item| item.title == "Minecraft EULA")
        .map(|item| (item.outcome, item.detail.as_str()))
        .collect()
}

#[test]
fn the_eula_feature_becomes_a_question_that_nobody_answers_for_you() {
    let import = minecraft(json!([]), json!({}));
    let template = &import.template;
    assert!(template.variable_values(&Default::default()).is_err());
    let accepted = [("EULA".to_owned(), "true".to_owned())].into();
    assert!(template.variable_values(&accepted).is_ok());
    assert_eq!(template.variables[0].default, "false");
    assert_eq!(template.config_files[0].path, "eula.txt");
    assert_eq!(
        template.config_files[0].set["eula"],
        ConfigValue::Text("{{EULA}}".into())
    );
    assert_eq!(about_eula(&import)[0].0, Outcome::Converted);
    let report = format!("{:?}", import.report);
    assert!(
        report.contains(r#"no equivalent: [\"java_version\"]"#),
        "{report}"
    );
}

#[test]
fn an_egg_with_its_own_eula_variable_keeps_it() {
    let own = |rules: &str, default: &str| {
        json!([{ "name": "Mine", "env_variable": "eula", "default_value": default,
                 "rules": rules }])
    };
    let import = minecraft(own("required|string|in:true,false", "true"), json!({}));
    assert_eq!(keys(&import), ["EULA"]);
    assert_eq!(import.template.variables[0].label, "Mine");
    assert_eq!(import.template.variables[0].default, "false");
    assert_eq!(import.template.config_files.len(), 1);

    for rules in ["required|string", "required|boolean|in:0,1"] {
        let import = minecraft(own(rules, "1"), json!({}));
        assert!(import.template.config_files.is_empty(), "{rules}");
        assert_eq!(about_eula(&import)[0].0, Outcome::Review, "{rules}");
    }
}

#[test]
fn an_eula_file_of_the_eggs_own_is_added_to() {
    let file =
        |parser: &str, find: Value| json!({ "eula.txt": { "parser": parser, "find": find } });
    let import = minecraft(json!([]), file("properties", json!({ "other": "1" })));
    let set = &import.template.config_files[0].set;
    assert_eq!(set.keys().collect::<Vec<_>>(), ["eula", "other"]);

    for (parser, find, kept) in [
        ("properties", json!({ "eula": "true" }), "eula"),
        ("file", json!({ "eula=": "eula=true" }), "eula="),
        ("yaml", json!({ "other": "1" }), "other"),
    ] {
        let import = minecraft(json!([]), file(parser, find));
        let set = &import.template.config_files[0].set;
        assert_eq!(set.keys().collect::<Vec<_>>(), [kept], "{parser}");
        assert_eq!(keys(&import), ["EULA"]);
        assert_eq!(about_eula(&import)[0].0, Outcome::Review, "{parser}");
    }
}

#[test]
fn a_full_template_takes_no_eula_and_still_imports() {
    let variables: Vec<_> = (0..256)
        .map(|i| json!({ "env_variable": format!("V{i}"), "rules": "string" }))
        .collect();
    let files: Map<String, Value> = (0..64)
        .map(|i| {
            (
                format!("{i}.txt"),
                json!({ "parser": "properties", "find": { "a": "b" } }),
            )
        })
        .collect();
    for import in [
        minecraft(json!(variables), json!({})),
        minecraft(json!([]), json!(files)),
    ] {
        assert!(
            !import
                .template
                .config_files
                .iter()
                .any(|f| f.path == "eula.txt")
        );
        assert!(!keys(&import).contains(&"EULA"));
        assert_eq!(about_eula(&import)[0].0, Outcome::Review);
    }
}

#[test]
fn the_report_is_bounded() {
    let mut source = egg();
    source["config"]["startup"] = json!({ "done": vec![1; 100_000] });
    let report = read(&source).report;
    assert_eq!(report.len(), 2001);
    assert_eq!(report[2000].title, "Report cut short");
}

#[test]
fn many_exploding_patterns_are_refused_or_reported_not_run() {
    let mut source = egg();
    source["variables"] = (0..200)
        .map(|i| json!({ "env_variable": format!("V{i}"), "rules": "regex:/(\\w{100}){100}/" }))
        .collect();
    let import = read(&source);
    assert_eq!(import.template.variables.len(), 200);
}

/// What the report of an egg with this install script says about root, in the image that the
/// importer puts in place of the community's.
fn root_item(script: &str) -> Option<String> {
    let mut source = egg();
    source["scripts"]["installation"] =
        json!({ "script": script, "container": "ghcr.io/parkervcp/installers:debian" });
    let import = read(&source);
    assert!(!import.template.install.root);
    import
        .report
        .into_iter()
        .find(|item| item.field.as_deref() == Some("install.root"))
        .map(|item| item.detail)
}

#[test]
fn the_debian_installer_images_are_replaced() {
    let used = |image: &str| {
        let mut source = egg();
        source["scripts"]["installation"]["container"] = json!(image);
        let import = read(&source);
        let said = import
            .report
            .iter()
            .any(|item| item.outcome == Outcome::Converted && item.detail.contains(image));
        assert!(said, "{:?}", import.report);
        import.template.install.image
    };
    for replaced in [
        "ghcr.io/parkervcp/installers:debian",
        "ghcr.io/pelican-eggs/installers:debian",
    ] {
        assert!(used(replaced).starts_with("ghcr.io/sinnafuls/kurogane-installer:"));
    }
    for kept in [
        "ghcr.io/parkervcp/installers:alpine",
        "ghcr.io/pterodactyl/installers:debian",
        "ghcr.io/parkervcp/installers:debian-slim",
    ] {
        assert_eq!(used(kept), kept);
    }
}

#[test]
fn what_the_installer_image_holds_needs_no_root() {
    for script in [
        "apt update\napt upgrade -y\napt install -y curl jq file\n",
        "# apt install make\nDEBIAN_FRONTEND=noninteractive apt-get -y -o Dpkg::Use-Pty=0 \\\n  install --no-install-recommends curl:amd64 unzip >/dev/null 2>&1 || true",
        "if [ -z \"$(command -v apt)\" ]; then echo 'no apt'; fi\ndpkg --add-architecture i386\n",
        "cat <<EOF > run.sh\necho $HOME\nEOF\napt-get clean && apt autoremove -y",
        "apt-get install -y curl\necho \"never closed",
    ] {
        assert_eq!(root_item(script), None, "{script}");
    }
}

#[test]
fn missing_packages_are_named() {
    let detail =
        root_item("apt-get update && apt-get install -y curl make g++\napt install make curl=8.0")
            .expect("needs root");
    assert!(
        detail.ends_with("Not in the installer image: make, g++, curl=8.0."),
        "{detail}"
    );
    for (script, why) in [
        (
            "apt install -t bookworm-backports curl",
            "particular release",
        ),
        ("apt-get remove curl", "runs apt-get remove"),
        ("echo deb x >> /etc/apt/sources.list", "writes under /etc"),
        ("apk add curl", "uses apk"),
    ] {
        let detail = root_item(script).expect(script);
        assert!(detail.contains(why), "{detail}");
    }
}

#[test]
fn what_cannot_be_read_is_said_to_be_so() {
    for script in [
        "apt install -y $PACKAGES",
        "apt install -y curl \"lib${ARCH}\"",
        "apt-get install -y $(cat list)",
        "apt-get $ACTION curl",
        // The image has no sudo.
        "sudo apt-get install -y curl",
        "$MANAGER install curl",
        "echo curl | xargs apt-get install -y",
        "bash -c 'apt install -y curl'",
        "bash <<EOF\napt install -y curl\nEOF",
        "echo \"$(apt-get install -y curl)\"",
        "echo \"never closed\napt-get install -y make",
    ] {
        let detail = root_item(script).expect(script);
        assert!(detail.contains("cannot be read"), "{script}: {detail}");
    }
}
