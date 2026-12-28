use kurogane_proto::v1::ConfigParser::{self, File, Ini, Json, Properties, Xml, Yaml};

use super::{Pairs, edit};

fn pairs(set: &[(&str, &str)]) -> Pairs {
    set.iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn with(parser: ConfigParser, before: &str, set: &[(&str, &str)], booleans: &[&str]) -> String {
    let booleans: Vec<String> = booleans.iter().map(|s| (*s).to_owned()).collect();
    let after = edit(
        parser,
        Some(before.as_bytes()),
        &pairs(set),
        &booleans,
        &|| Ok(()),
    )
    .unwrap_or_else(|e| panic!("{before:?} {set:?}: {e:#}"))
    .expect("a file");
    String::from_utf8(after).expect("utf8")
}

fn run(parser: ConfigParser, before: &str, set: &[(&str, &str)]) -> String {
    with(parser, before, set, &[])
}

fn refused(parser: ConfigParser, before: &str, set: &[(&str, &str)]) -> String {
    match edit(
        parser,
        Some(before.as_bytes()),
        &pairs(set),
        &[],
        &|| Ok(()),
    ) {
        Ok(after) => panic!(
            "{before:?} {set:?} became {:?}",
            after.map(|a| String::from_utf8_lossy(&a).into_owned())
        ),
        Err(error) => format!("{error:#}"),
    }
}

/// Setting what is already there leaves every byte as it was.
fn unchanged(parser: ConfigParser, content: &str, set: &[(&str, &str)]) {
    assert_eq!(run(parser, content, set), content);
}

/// Values that try to be more than a value.
const HOSTILE: &str = "a\"b'c\\d\n[x]\ny: 1 #{}<e a=\"1\">&xxe;</e>\u{2028}$(id)`id`";

// Velocity's and BungeeCord's config, as they ship.
const BUNGEE: &str = r#"# The listeners.
listeners:
- query_port: 25577
  motd: '&1A Bungee'   # shown in the list
  host: 0.0.0.0:25577
  query_enabled: false
servers:
  lobby:
    address: localhost:25565
    restricted: false
ip_forward: false
online_mode: true
groups:
  md_5:
  - admin
"#;

#[test]
fn yaml_changes_only_what_it_is_told_to() {
    unchanged(
        Yaml,
        BUNGEE,
        &[
            ("listeners[0].query_port", "25577"),
            ("listeners[0].host", "0.0.0.0:25577"),
        ],
    );
    let after = with(
        Yaml,
        BUNGEE,
        &[
            ("listeners[0].host", "0.0.0.0:25600"),
            ("listeners[0].query_port", "25600"),
            ("listeners[0].motd", "Hi: #1"),
            ("ip_forward", "true"),
            ("servers.lobby.restricted", "true"),
        ],
        &["ip_forward"],
    );
    let wanted = BUNGEE
        .replace("query_port: 25577", "query_port: 25600")
        .replace("'&1A Bungee'", "\"Hi: #1\"")
        .replace("host: 0.0.0.0:25577", "host: \"0.0.0.0:25600\"")
        .replace("ip_forward: false", "ip_forward: true")
        // Not listed as boolean, but it holds one, so it stays one.
        .replace("    restricted: false", "    restricted: true");
    assert_eq!(after, wanted);
}

#[test]
fn a_whole_number_is_a_number_unless_the_key_holds_a_string() {
    let before = "a: \"1\"\nb: 1\nc: text\nd:\ne: '007'\n";
    let after = run(
        Yaml,
        before,
        &[
            ("a", "2"),
            ("b", "2"),
            ("c", "2"),
            ("d", "2"),
            ("f", "2"),
            ("e", "8"),
        ],
    );
    assert_eq!(after, "a: \"2\"\nb: 2\nc: \"2\"\nd: 2\ne: \"8\"\nf: 2\n");
    // Not canonical, so not a number.
    assert_eq!(run(Yaml, "b: 1\n", &[("b", "007")]), "b: \"007\"\n");
    assert_eq!(
        run(
            Json,
            "{\"a\": \"1\", \"b\": null}",
            &[("a", "2"), ("b", "-3")]
        ),
        "{\"a\": \"2\", \"b\": -3}"
    );
}

#[test]
fn yaml_grows_missing_keys_and_parents() {
    let after = run(
        Yaml,
        BUNGEE,
        &[
            ("servers.lobby.motd", "x"),
            ("forge.enabled", "1"),
            ("listeners[1].host", "h"),
            ("groups.md_5[1]", "mod"),
        ],
    );
    let wanted = BUNGEE
        .replace(
            "  query_enabled: false\n",
            "  query_enabled: false\n- host: \"h\"\n",
        )
        .replace(
            "    restricted: false\n",
            "    restricted: false\n    motd: \"x\"\n",
        )
        .replace(
            "  - admin\n",
            "  - admin\n  - \"mod\"\nforge:\n  enabled: 1\n",
        );
    assert_eq!(after, wanted);
    assert_eq!(
        run(Yaml, "", &[("a.b[0].c", "1")]),
        "a:\n  b:\n    - c: 1\n"
    );
    assert_eq!(run(Yaml, "# only\n", &[("a", "1")]), "# only\na: 1\n");
    assert_eq!(
        run(Yaml, "s:\nt: 1\n", &[("s.k", "1")]),
        "s:\n  k: 1\nt: 1\n"
    );
    assert_eq!(
        run(Yaml, "s: ~ # why\n", &[("s.k", "1")]),
        "s:  # why\n  k: 1\n"
    );
    assert_eq!(
        run(Yaml, "m: {}\nl: []\n", &[("m.a", "1"), ("l[0]", "2")]),
        "m: {a: 1}\nl: [2]\n"
    );
    assert_eq!(
        run(Yaml, "m: {a: 1}\n", &[("m.b.c", "1")]),
        "m: {a: 1, b: {c: 1}}\n"
    );
    assert_eq!(
        run(Yaml, "a: |\n  one\n  two\nb: 1\n", &[("a", "x")]),
        "a: \"x\"\nb: 1\n"
    );
    assert_eq!(run(Yaml, "a: 1\r\n", &[("b", "2")]), "a: 1\r\nb: 2\r\n");
    assert_eq!(
        run(Yaml, "a: &n !!str 5\nb: *n\n", &[("b", "6")]),
        "a: &n !!str 5\nb: \"6\"\n"
    );
}

#[test]
fn yaml_values_stay_values_and_aliases_are_not_written_through() {
    let after = run(Yaml, "a: x\nb: 1\n", &[("a", HOSTILE), ("c.d", HOSTILE)]);
    let read: serde_json::Value = serde_saphyr::from_str(&after).expect("yaml");
    assert_eq!(
        read,
        serde_json::json!({"a": HOSTILE, "b": 1, "c": {"d": HOSTILE}})
    );
    assert_eq!(after.lines().count(), 4);

    for (before, key) in [
        ("x: &x {p: 1}\ny: *x\n", "y.p"),
        ("x: &x\n  p: 1\ny:\n  <<: *x\n", "y.p"),
        ("a: 1\n", "a.b"),
        ("a: {b: 1}\n", "a"),
        ("- 1\n", "a"),
        ("a: [1]\n", "a[5]"),
    ] {
        refused(Yaml, before, &[(key, "2")]);
    }
    let bomb = "a: &a [x,x,x,x,x,x,x,x,x]\nb: &b [*a,*a,*a,*a,*a,*a,*a,*a,*a]\n\
                c: &c [*b,*b,*b,*b,*b,*b,*b,*b,*b]\nd: &d [*c,*c,*c,*c,*c,*c,*c,*c,*c]\n\
                e: &e [*d,*d,*d,*d,*d,*d,*d,*d,*d]\nf: [*e,*e,*e,*e,*e,*e,*e,*e,*e]\n";
    refused(Yaml, bomb, &[("z", "1")]);
    let deep = format!("a: {}{}\n", "[".repeat(10_000), "]".repeat(10_000));
    refused(Yaml, &deep, &[("z", "1")]);
    refused(Yaml, "a: [\n", &[("z", "1")]);
    refused(Yaml, "a: 1\n---\nb: 2\n", &[("z", "1")]);
}

// Factorio's server-settings and a Vintage Story style file with comments.
const JSON: &str = r#"{
  "name": "Name of the game",
  // how many
  "max_players": 0,
  "visibility": { "public": true, "lan": true },
  "tags": ["game", "tags"],
  "game_password": "",
}
"#;

#[test]
fn json_keeps_comments_order_and_layout() {
    unchanged(
        Json,
        JSON,
        &[
            ("name", "Name of the game"),
            ("max_players", "0"),
            ("tags[1]", "tags"),
        ],
    );
    let after = with(
        Json,
        JSON,
        &[
            ("max_players", "10"),
            ("visibility.lan", "false"),
            ("tags[2]", "x"),
            ("afk.kick", "5"),
        ],
        &["visibility.lan"],
    );
    let wanted = JSON
        .replace("\"max_players\": 0", "\"max_players\": 10")
        .replace("\"lan\": true", "\"lan\": false")
        .replace("\"tags\"]", "\"tags\", \"x\"]")
        .replace(
            "  \"game_password\": \"\",\n",
            "  \"game_password\": \"\",\n  \"afk\": {\n    \"kick\": 5\n  }\n",
        );
    assert_eq!(after, wanted);
    assert_eq!(
        run(Json, "{\n  \"a\": 1 // c\n}\n", &[("b", "2")]),
        "{\n  \"a\": 1, // c\n  \"b\": 2\n}\n"
    );
    assert_eq!(
        run(Json, "{}", &[("a.b", "1")]),
        "{\n  \"a\": {\n    \"b\": 1\n  }\n}"
    );
    assert_eq!(run(Json, "", &[("a", "1")]), "{\n  \"a\": 1\n}\n");
}

#[test]
fn json_values_stay_values_and_broken_files_stay() {
    let after = run(
        Json,
        "{\"a\": \"\", \"b\": 1}",
        &[("a", HOSTILE), ("c", HOSTILE)],
    );
    let read: serde_json::Value = serde_json::from_str(&after).expect("json");
    assert_eq!(
        read,
        serde_json::json!({"a": HOSTILE, "b": 1, "c": HOSTILE})
    );
    for before in ["{", "{\"a\" 1}", "{\"a\": 1} x", "nope", "{\"a\": 01}"] {
        refused(Json, before, &[("a", "2")]);
    }
    refused(Json, &"[".repeat(100_000), &[("a", "2")]);
}

// Space Engineers' dedicated config.
const XML: &str = r#"<?xml version="1.0"?>
<MyConfigDedicated xmlns:xsd="http://www.w3.org/2001/XMLSchema">
  <!-- Session -->
  <SessionSettings>
    <MaxPlayers>4</MaxPlayers>
    <GameMode>Survival</GameMode>
  </SessionSettings>
  <ServerName />
  <Mod>a</Mod>
  <Mod>b</Mod>
</MyConfigDedicated>
"#;

#[test]
fn xml_changes_the_text_of_elements() {
    let root = "MyConfigDedicated";
    let key = |k: &str| format!("{root}.{k}");
    unchanged(Xml, XML, &[(&key("SessionSettings.MaxPlayers"), "4")]);
    let after = run(
        Xml,
        XML,
        &[
            (&key("SessionSettings.MaxPlayers"), "16"),
            (&key("ServerName"), "A <b> & \"c\""),
            (&key("Mod[1]"), "c"),
            (&key("SessionSettings.Extra.Deep"), "1"),
        ],
    );
    let wanted = XML
        .replace(">4<", ">16<")
        .replace(
            "<ServerName />",
            "<ServerName>A &lt;b&gt; &amp; &quot;c&quot;</ServerName>",
        )
        .replace("<Mod>b<", "<Mod>c<")
        .replace(
            "  </SessionSettings>",
            "    <Extra><Deep>1</Deep></Extra>\n  </SessionSettings>",
        );
    assert_eq!(after, wanted);
    let after = run(Xml, "<a><b>x</b></a>", &[("a.b", HOSTILE)]);
    assert!(!after.contains("<e ") && !after.contains('\n'), "{after}");
    assert_eq!(
        run(Xml, "", &[("a.b", "1")]),
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<a><b>1</b></a>\n"
    );
}

#[test]
fn xml_that_cannot_be_edited_safely_is_refused() {
    for (before, key) in [
        ("<a><b></a>", "a.b"),
        ("<a>", "a.b"),
        ("<a/><a/>", "a.b"),
        ("<a><b><c/></b></a>", "a.b"),
        ("<a/>", "z.b"),
        ("<a/>", "a.b c"),
        ("<a/>", "a.x><y"),
    ] {
        refused(Xml, before, &[(key, "1")]);
    }
    refused(Xml, "<a/>", &[("a.b", "\u{0}")]);
    refused(Xml, &"<a>".repeat(100_000), &[("a", "1")]);
    // A DTD's entities are neither read nor expanded.
    let dtd = "<!DOCTYPE a [<!ENTITY x SYSTEM \"file:///etc/passwd\">]><a><b>&x;</b><c>&x;</c></a>";
    assert_eq!(
        run(Xml, dtd, &[("a.b", "1")]),
        dtd.replace("<b>&x;", "<b>1")
    );
}

// Astroneer's and Don't Starve Together's shapes.
const INI: &str = "; Server\r\nTopLevel=1\r\n\r\n[/Script/Astro.AstroServerSettings]\r\nServerName = Old\r\nPublicIP=\r\n\r\n[NETWORK]\r\nport=1\r\n";

#[test]
fn ini_edits_one_line() {
    unchanged(Ini, INI, &[("NETWORK.port", "1"), ("TopLevel", "1")]);
    let section = "[/Script/Astro.AstroServerSettings]";
    let after = run(
        Ini,
        INI,
        &[
            (&format!("{section}.ServerName"), "New; one"),
            (&format!("{section}.Extra"), "2"),
            ("NETWORK.port", "25600"),
            ("Other.key", "v"),
            ("Added", "3"),
        ],
    );
    let wanted = INI
        .replace("TopLevel=1\r\n", "TopLevel=1\r\nAdded=3\r\n")
        .replace("Old", "New; one")
        .replace("PublicIP=\r\n", "PublicIP=\r\nExtra=2\r\n")
        .replace("port=1\r\n", "port=25600\r\n\r\n[Other]\r\nkey=v\r\n");
    assert_eq!(after, wanted);
    assert_eq!(run(Ini, "", &[("a.b", "1")]), "[a]\nb=1\n");
    for (key, value) in [
        ("a.b", "1\n[evil]"),
        ("a.b", "1\r"),
        ("a.b\nc", "1"),
        ("a].b", "1"),
        ("a.b=c", "1"),
        ("a.[b", "1"),
    ] {
        refused(Ini, INI, &[(key, value)]);
    }
}

#[test]
fn utf16_and_byte_order_marks_stay() {
    let utf16: Vec<u8> = [0xff, 0xfe]
        .into_iter()
        .chain("[a]\r\nb=1\r\n".encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let after = edit(Ini, Some(&utf16), &pairs(&[("a.b", "é")]), &[], &|| Ok(()))
        .expect("edited")
        .expect("a file");
    let wanted: Vec<u8> = [0xff, 0xfe]
        .into_iter()
        .chain("[a]\r\nb=é\r\n".encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    assert_eq!(after, wanted);
    assert_eq!(
        run(Json, "\u{feff}{\"a\":1}", &[("a", "2")]),
        "\u{feff}{\"a\":2}"
    );
}

// A Source server.cfg and Minecraft's eula.
#[test]
fn file_replaces_lines_that_are_there_and_makes_nothing() {
    let before = "// cfg\nhostname \"old\"\nhostname_long x\n  hostname indented\r\nsv_password a";
    let after = run(
        File,
        before,
        &[
            ("hostname ", "hostname \"new\""),
            ("sv_password", "sv_password b"),
            ("missing", "x"),
        ],
    );
    assert_eq!(
        after,
        "// cfg\nhostname \"new\"\nhostname_long x\n  hostname indented\r\nsv_password b"
    );
    assert_eq!(
        edit(File, None, &pairs(&[("a", "b")]), &[], &|| Ok(())).expect("ok"),
        None
    );
    refused(File, before, &[("hostname", "a\nquit")]);
    refused(File, before, &[("", "x")]);
}

#[test]
fn a_missing_file_is_made_and_a_properties_value_stays_one_line() {
    let made = edit(Properties, None, &pairs(&[("motd", HOSTILE)]), &[], &|| {
        Ok(())
    })
    .expect("ok")
    .expect("a file");
    assert_eq!(made.iter().filter(|b| **b == b'\n').count(), 1);
}

#[test]
fn a_value_that_is_only_a_tag_or_anchor_at_the_end_is_refused() {
    for before in [
        "a: !x",
        "a: &x",
        "a: !x ",
        "a: &x !y",
        "b: 1\na: !!str",
        "m: {a: !x",
    ] {
        let (done, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(refused(Yaml, before, &[("a", "v")]));
        });
        answer
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap_or_else(|_| panic!("{before:?} was not refused"));
    }
}

#[test]
fn numbers_and_booleans_keep_their_kind() {
    let before = "a: 1.5\nb: true\nc: 3\nd: \"1.5\"\n";
    assert_eq!(
        run(
            Yaml,
            before,
            &[("a", "2.0"), ("b", "false"), ("c", "0.5"), ("d", "2.5")]
        ),
        "a: 2.0\nb: false\nc: 0.5\nd: \"2.5\"\n"
    );
    unchanged(Yaml, "a: 2.0\nb: yes\n", &[("a", "2.0")]);
    assert_eq!(
        run(
            Json,
            "{\"a\": 1.50, \"b\": false}",
            &[("a", "1.5"), ("b", "true")]
        ),
        "{\"a\": 1.50, \"b\": true}"
    );
}

#[test]
fn xml_text_in_pieces_keeps_its_comments() {
    assert_eq!(
        run(Xml, "<a><b>x<!-- why -->y</b></a>", &[("a.b", "z")]),
        "<a><b>z<!-- why --></b></a>"
    );
    assert_eq!(
        run(Xml, "<a><b><![CDATA[<x>]]></b></a>", &[("a.b", "<y>")]),
        "<a><b>&lt;y&gt;</b></a>"
    );
    assert_eq!(
        run(Xml, "<a><b>&amp; &lt; </b></a>", &[("a.b", "v")]),
        "<a><b>v</b></a>"
    );
    assert_eq!(
        run(Xml, "<a><b><!-- only --></b></a>", &[("a.b", "v")]),
        "<a><b><!-- only -->v</b></a>"
    );
}

#[test]
fn no_error_repeats_a_value() {
    for (parser, before, key) in [(Ini, "", "a.b"), (File, "a\n", "a"), (Xml, "<a/>", "a.b")] {
        let error = refused(parser, before, &[(key, "hunter2\u{0}\n")]);
        assert!(!error.contains("hunter2"), "{error}");
    }
}

/// Close to the largest file that is edited, with as many keys as a server may set.
#[test]
fn many_keys_in_a_large_file_are_cheap() {
    let filler = "x".repeat(950);
    let lines = |line: &dyn Fn(usize) -> String| (0..1024).map(line).collect::<String>();
    let keys = |key: &dyn Fn(usize) -> String| -> Vec<(String, String)> {
        (0..1024).map(|n| (key(n), format!("new{n}"))).collect()
    };
    let cases = [
        (
            Yaml,
            lines(&|n| format!("k{n}: {filler}\n")),
            keys(&|n| format!("k{n}")),
        ),
        (
            Json,
            format!(
                "{{\n{}\"end\": 1\n}}\n",
                lines(&|n| format!("\"k{n}\": \"{filler}\",\n"))
            ),
            keys(&|n| format!("k{n}")),
        ),
        (
            Xml,
            format!(
                "<a>\n{}</a>\n",
                lines(&|n| format!("<k{n}>{filler}</k{n}>\n"))
            ),
            keys(&|n| format!("a.k{n}")),
        ),
        (
            Ini,
            lines(&|n| format!("k{n}={filler}\n")),
            keys(&|n| format!("s.k{n}")),
        ),
        (
            File,
            lines(&|n| format!("k{n} {filler}\n")),
            keys(&|n| format!("k{n} ")),
        ),
    ];
    for (parser, before, set) in cases {
        assert!(before.len() > 900_000 && before.len() <= 1 << 20);
        let set: Pairs = set.into_iter().collect();
        let began = std::time::Instant::now();
        let after = edit(parser, Some(before.as_bytes()), &set, &[], &|| Ok(()))
            .unwrap_or_else(|e| panic!("{parser:?}: {e:#}"))
            .expect("a file");
        let took = began.elapsed();
        eprintln!("{parser:?}: {took:?}");
        assert!(took.as_secs() < 30, "{parser:?}: {took:?}");
        assert!(after.windows(7).any(|w| w == b"new1023"), "{parser:?}");
    }
}

#[test]
fn an_edit_ends_between_keys_when_told_to() {
    for (parser, before) in [(Yaml, "a: 1\n"), (Json, "{}"), (Xml, "<r/>")] {
        let set = pairs(&[("r.a", "1"), ("r.b", "2")]);
        let asked = std::cell::Cell::new(0);
        let answer = edit(parser, Some(before.as_bytes()), &set, &[], &|| {
            asked.set(asked.get() + 1);
            anyhow::ensure!(asked.get() < 2, "enough");
            Ok(())
        });
        assert!(
            answer.is_err_and(|e| format!("{e:#}") == "enough"),
            "{parser:?}"
        );
    }
}
