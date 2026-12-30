use serde_json::{Value, json};

use super::*;

const FILES: &[(&str, &str)] = &[
    (
        "paper-global.yml",
        include_str!("../testdata/config/paper-global.yml"),
    ),
    (
        "paper-world-defaults.yml",
        include_str!("../testdata/config/paper-world-defaults.yml"),
    ),
    ("spigot.yml", include_str!("../testdata/config/spigot.yml")),
    ("bukkit.yml", include_str!("../testdata/config/bukkit.yml")),
    (
        "lp-config.yml",
        include_str!("../testdata/config/lp-config.yml"),
    ),
    (
        "forge-server.toml",
        include_str!("../testdata/config/forge-server.toml"),
    ),
    (
        "neoforge-server.toml",
        include_str!("../testdata/config/neoforge-server.toml"),
    ),
    (
        "neoforge-common.toml",
        include_str!("../testdata/config/neoforge-common.toml"),
    ),
    ("fml.toml", include_str!("../testdata/config/fml.toml")),
    (
        "PalWorldSettings.ini",
        include_str!("../testdata/config/PalWorldSettings.ini"),
    ),
    (
        "GameUserSettings.ini",
        include_str!("../testdata/config/GameUserSettings.ini"),
    ),
    (
        "server.properties",
        include_str!("../testdata/config/server.properties"),
    ),
    (
        "crlf.properties",
        include_str!("../testdata/config/crlf.properties"),
    ),
];

/// Other values of the same kind.
fn others(value: &Value) -> Vec<Value> {
    match value {
        Value::Bool(b) => vec![json!(!b)],
        Value::Number(n) => match n.as_i64() {
            Some(i) => vec![json!(i.wrapping_add(7))],
            None => vec![json!(n.as_f64().unwrap_or(0.0) + 1.5), json!(3)],
        },
        Value::String(_) => vec![
            json!("plain"),
            json!(""),
            json!("yes"),
            json!("12"),
            json!("a: b # c"),
            json!("it's \\ here"),
            json!("é ☃"),
            json!(" [x], {y} "),
        ],
        Value::Array(items) => {
            let one = items.first().cloned().unwrap_or(json!("x"));
            let mut longer = items.clone();
            longer.push(one.clone());
            longer.push(one.clone());
            let mut shorter = items.clone();
            shorter.pop();
            let changed: Vec<Value> = items.iter().map(|i| others(i).swap_remove(0)).collect();
            vec![
                json!(longer),
                json!(shorter),
                json!(changed),
                json!([]),
                json!([one]),
            ]
        }
        other => panic!("{other}"),
    }
}

/// Each value of each real file is changed in turn, and every byte outside it stays.
#[test]
fn each_value_of_real_files_changes_alone() {
    for (name, text) in FILES {
        let format = Format::of(name).expect("a format");
        let fields = parse(format, text).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(fields.len() > 3, "{name}: {}", fields.len());
        let editable = fields.iter().filter(|f| !f.fixed).count();
        assert!(
            editable * 10 >= fields.len() * 8,
            "{name}: {editable} of {}",
            fields.len()
        );
        for field in fields.iter().filter(|f| !f.fixed) {
            for new in others(&field.value) {
                let change = [(field.key.clone(), new.clone())];
                let out = match edit(format, text, &change) {
                    Ok(out) => out,
                    // Palworld's members cannot hold what ends one.
                    Err(Refused::Change(_)) if format == Format::Palworld => continue,
                    Err(error) => panic!("{name} {:?} = {new}: {error:?}", field.key),
                };
                let read = parse(format, &out).expect("the result");
                let now = read.iter().find(|f| f.key == field.key).expect("the key");
                let expected = wanted(format, field, &new).expect("a value");
                assert!(same(&now.value, &expected), "{name} {:?}: {new}", field.key);
                // Everything before the value and after it is as it was. A block list may
                // change its lines, and `key:` with them.
                let start = if field.items.is_empty() {
                    field.span.start
                } else {
                    text[..field.span.start].rfind(':').map_or(0, |i| i)
                };
                let line_end = text[field.span.end..]
                    .find('\n')
                    .map_or(text.len(), |i| field.span.end + i);
                let (head, tail) = if field.items.is_empty() {
                    (&text[..start], &text[field.span.end..])
                } else {
                    (&text[..start], &text[line_end..])
                };
                assert!(out.starts_with(head), "{name} {:?}: {new}", field.key);
                assert!(out.ends_with(tail), "{name} {:?}: {new}\n{out}", field.key);
            }
        }
        // Nothing to change is nothing changed.
        let same: Vec<_> = fields
            .iter()
            .filter(|f| !f.fixed)
            .map(|f| (f.key.clone(), f.value.clone()))
            .collect();
        assert_eq!(edit(format, text, &same).as_deref(), Ok(*text), "{name}");
    }
}

fn set(format: Format, text: &str, key: &[&str], value: Value) -> Result<String, Refused> {
    let key = key.iter().map(ToString::to_string).collect();
    edit(format, text, &[(key, value)])
}

#[test]
fn quotes_spellings_comments_and_line_ends_stay() {
    let yaml = "a:\r\n  b: \"x\" # keep\r\n  c: 'y'\r\n  d: yes\r\n  e: True\r\n  f: 1.0\r\nl:\r\n  - one # first\r\n  # between\r\n  - 'two'\r\nx.y: z";
    let y = |key: &[&str], value| set(Format::Yaml, yaml, key, value).expect("an edit");
    assert_eq!(
        y(&["a", "b"], json!("q\"")),
        yaml.replace("\"x\"", "\"q\\\"\"")
    );
    assert_eq!(
        y(&["a", "c"], json!("it's")),
        yaml.replace("'y'", "'it''s'")
    );
    assert_eq!(
        y(&["a", "d"], json!(false)),
        yaml.replace("d: yes", "d: no")
    );
    assert_eq!(y(&["a", "e"], json!(false)), yaml.replace("True", "False"));
    assert_eq!(y(&["a", "f"], json!(2)), yaml.replace("1.0", "2.0"));
    assert_eq!(
        y(&["x.y"], json!("true")),
        yaml.replace("x.y: z", "x.y: \"true\"")
    );
    assert_eq!(
        y(&["l"], json!(["1", "two", "three"])),
        yaml.replace("- one", "- \"1\"")
            .replace("'two'", "'two'\r\n  - 'three'")
    );
    // A list is one value: its items have no keys of their own.
    assert_eq!(
        set(Format::Yaml, yaml, &["l", "0"], json!("x")),
        Err(Refused::Change("a key that is not in the file"))
    );
}

#[test]
fn what_cannot_be_edited_is_fixed_or_refused() {
    let yaml = "a: &x 1\nb: *x\nc: |\n  text\nd:\ne: {}\nf: [ {g: 1} ]\nh: !!str 1\n";
    let form = form(Format::Yaml, yaml).expect("a form");
    assert_eq!(form.len(), 7, "{form:?}");
    assert!(form.iter().all(|e| e.kind == Kind::Fixed), "{form:?}");
    // An alias that explodes, and nesting past the limit.
    let bomb = "a: &a [1,1,1,1,1,1,1,1,1]\nb: &b [*a,*a,*a,*a,*a,*a,*a,*a,*a]\nc: &c [*b,*b,*b,*b,*b,*b,*b,*b,*b]\nd: &d [*c,*c,*c,*c,*c,*c,*c,*c,*c]\ne: [*d,*d,*d,*d,*d,*d,*d,*d,*d]\n";
    assert_eq!(
        parse(Format::Yaml, bomb).map(|_| ()),
        Err(Refused::Unreadable)
    );
    let deep = format!("a: {}{}", "[".repeat(100), "]".repeat(100));
    assert_eq!(
        parse(Format::Yaml, &deep).map(|_| ()),
        Err(Refused::Unreadable)
    );
    let twice = "a=1\na=2\n";
    assert!(matches!(
        set(Format::Properties, twice, &["a"], json!(3)),
        Err(Refused::Change(_))
    ));
    assert!(matches!(
        set(Format::Toml, "a = 1", &["a"], json!("x")),
        Err(Refused::Change(_))
    ));
}

#[test]
fn toml_tables_and_palworld_tuples() {
    let toml =
        "[[t]]\nn = 'a' # c\n[[t]]\nn = \"b\"\n[s]\ni = { x = 1, y = [\n  1, # one\n  2,\n] }\n";
    let out = set(Format::Toml, toml, &["t", "1", "n"], json!("z"));
    assert_eq!(out.as_deref(), Ok(toml.replace("\"b\"", "\"z\"").as_str()));
    let out = set(Format::Toml, toml, &["s", "i", "y"], json!([1, 3, 4]));
    let out = out.expect("an edit");
    assert!(
        out.contains("# one") && out.starts_with("[[t]]\nn = 'a' # c\n"),
        "{out}"
    );

    let pal = include_str!("../testdata/config/PalWorldSettings.ini");
    let key = |name| ["/Script/Pal.PalGameWorldSettings", "OptionSettings", name];
    let out = set(Format::Palworld, pal, &key("ExpRate"), json!(2)).expect("an edit");
    assert_eq!(out, pal.replace("ExpRate=1.000000", "ExpRate=2.000000"));
    let out = set(
        Format::Palworld,
        pal,
        &key("CrossplayPlatforms"),
        json!("(Steam)"),
    );
    assert_eq!(
        out.expect("an edit"),
        pal.replace("(Steam,Xbox,PS5,Mac)", "(Steam)")
    );
    for bad in ["a,b", "(x"] {
        assert!(set(Format::Palworld, pal, &key("Difficulty"), json!(bad)).is_err());
    }
    let form = form(Format::Palworld, pal).expect("a form");
    let difficulty = form
        .iter()
        .find(|e| e.key.ends_with(&["Difficulty".into()]));
    assert_eq!(difficulty.map(|e| e.kind), Some(Kind::Choice));
}

#[test]
fn unicode_escapes_of_properties() {
    let text = include_str!("../testdata/config/crlf.properties");
    let form = form(Format::Properties, text).expect("a form");
    let motd = form.iter().find(|e| e.key == ["motd"]).expect("motd");
    assert_eq!(motd.value, json!("§aHello§r — 日本\nSecond"));
    let out = set(Format::Properties, text, &["motd"], json!("§b日\nx")).expect("an edit");
    assert!(out.contains("motd=\\u00A7b\\u65E5\\nx\r\n"), "{out}");
    let out = set(
        Format::Properties,
        text,
        &["level-type"],
        json!("minecraft:flat"),
    );
    assert!(
        out.expect("an edit")
            .contains("level-type=minecraft\\:flat")
    );
}
