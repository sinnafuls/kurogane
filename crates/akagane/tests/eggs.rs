//! What community eggs need from the daemon: installs as root, values that stay values, and
//! config files. Needs root, Docker and network access:
//! `cargo test -p akagane --test eggs`.

// Each test binary uses its own part of the support code.
#[allow(dead_code)]
mod support;

use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    time::Duration,
};

use kurogane_proto::v1::{
    ConfigFile, ConfigParser, ConsoleSource, Install, PowerAction, ServerSpec, ServerState as S,
    StopMethod, command::Action, stop_method::Method,
};
use support::*;
use uuid::Uuid;

const DEBIAN: &str = "debian:bookworm-slim";

/// A server whose install runs `script` as root.
fn as_root(mode: &str, image: &str, script: &str) -> ServerSpec {
    let mut wanted = spec(mode);
    let install = wanted.install.as_mut().expect("install");
    install.image = image.into();
    install.script = script.to_owned();
    install.root = true;
    install.timeout_seconds = 300;
    wanted.limits.as_mut().expect("limits").disk_bytes = 500 * MIB;
    wanted
}

async fn install(rig: &mut Rig, wanted: &ServerSpec, end: S) -> Uuid {
    let server = rig.apply(wanted).await;
    rig.accept(server, Action::Install(Install {})).await;
    rig.state(server, end, 300).await;
    server
}

fn installed_text(rig: &Rig, server: Uuid) -> String {
    rig.lines(server)
        .iter()
        .filter(|l| l.source() == ConsoleSource::Install)
        .map(|l| l.text.clone() + "\n")
        .collect()
}

/// Every name in the server's directory is the container user's, without setuid or setgid.
fn handed_over(rig: &Rig, server: Uuid) {
    let mut left = vec![rig.server_dir(server)];
    while let Some(path) = left.pop() {
        let data = std::fs::symlink_metadata(&path).expect("there");
        assert_eq!((data.uid(), data.gid()), (988, 988), "{path:?}");
        if data.is_symlink() {
            continue;
        }
        assert_eq!(data.mode() & 0o6000, 0, "{path:?} {:o}", data.mode());
        if data.is_dir() {
            left.extend(
                std::fs::read_dir(&path)
                    .expect("read")
                    .map(|e| e.expect("entry").path()),
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_install_as_root_installs_packages_and_hands_everything_over() {
    let mut rig = Rig::new("kg-m4-daemon-root").await;
    let script = r#"set -e
id -u
grep -E '^(CapEff|CapBnd|NoNewPrivs|Seccomp):' /proc/self/status
apt-get update
apt-get install -y --no-install-recommends less adduser
command -v less
ls /var/run/docker.sock 2>/dev/null && echo SOCKET
mount -t tmpfs none /opt 2>/dev/null && echo MOUNTED
mknod /tmp/disk b 8 0 2>/dev/null && echo DEVICE
cd /mnt/server
cp /bin/true suid; chmod 4755 suid
mkdir -p deep/sgid; chmod 2775 deep/sgid
echo secret > deep/kept; chmod 600 deep/kept; ln deep/kept deep/again
ln -s /etc/shadow shadow
ln -s / root-link
ln /etc/hostname hard 2>/dev/null && echo CROSSED
ln /mnt/install/install.sh script 2>/dev/null && echo CROSSED
mkfifo pipe
echo READY > run.sh
echo 'id -u; grep CapEff /proc/self/status; echo READY; sleep 600' > run.sh
"#;
    let shadow = std::fs::metadata("/etc/shadow").expect("shadow");
    let mut wanted = as_root("x", DEBIAN, script);
    wanted.stop.as_mut().expect("stop").method = Some(Method::Signal("SIGKILL".into()));
    let mut slow = wanted.clone();
    slow.install.as_mut().expect("install").script = format!("sleep 5\n{script}");
    let server = rig.apply(&slow).await;
    rig.accept(server, Action::Install(Install {})).await;
    let container = format!("{}-install", rig.container(server));
    rig.wait("install container", 60, |rig| !rig.containers().is_empty())
        .await;
    let found = rig.inspect(&container);
    let host = &found["HostConfig"];
    assert_eq!(found["Config"]["User"], "0:0");
    assert_eq!(host["ReadonlyRootfs"], false);
    assert_eq!(host["Privileged"], false);
    assert_eq!(host["CapDrop"], serde_json::json!(["ALL"]));
    let mut added: Vec<String> = serde_json::from_value(host["CapAdd"].clone()).expect("list");
    for name in &mut added {
        *name = name.trim_start_matches("CAP_").to_owned();
    }
    added.sort();
    assert_eq!(
        added,
        ["CHOWN", "DAC_OVERRIDE", "FOWNER", "SETGID", "SETUID"]
    );
    assert_eq!(
        host["SecurityOpt"],
        serde_json::json!(["no-new-privileges"])
    );
    assert_eq!(host["PidsLimit"], 128);
    assert_eq!(host["Memory"], 256 * MIB);
    assert_eq!(host["MemorySwap"], 256 * MIB);
    assert_eq!(found["Mounts"].as_array().map(Vec::len), Some(2));
    rig.state(server, S::Offline, 300).await;
    let text = installed_text(&rig, server);
    // CHOWN, DAC_OVERRIDE, FOWNER, SETGID, SETUID are bits 0, 1, 3, 6 and 7.
    for wanted in [
        "\n0\n",
        "CapEff:\t00000000000000cb",
        "CapBnd:\t00000000000000cb",
        "NoNewPrivs:\t1",
        "Seccomp:\t2",
        "/usr/bin/less",
    ] {
        assert!(format!("\n{text}").contains(wanted), "{wanted:?}\n{text}");
    }
    for wanted in ["SOCKET", "MOUNTED", "DEVICE", "CROSSED", "W: ", "E: "] {
        assert!(!text.contains(wanted), "{wanted:?}\n{text}");
    }
    handed_over(&rig, server);
    let after = std::fs::metadata("/etc/shadow").expect("shadow");
    assert_eq!(
        (after.uid(), after.gid(), after.mode()),
        (shadow.uid(), shadow.gid(), shadow.mode())
    );
    assert!(!rig.data.join(format!("install/{server}.root")).exists());

    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, S::Running, 60).await;
    let found = rig.inspect(&rig.container(server));
    assert_eq!(found["Config"]["User"], "988:988");
    assert_eq!(found["HostConfig"]["ReadonlyRootfs"], true);
    assert!(found["HostConfig"]["CapAdd"].is_null());
    rig.line(server, "988", 10).await;
    rig.line(server, "CapEff:\t0000000000000000", 10).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_install_as_root_is_held_to_the_disk_limit_wherever_it_writes() {
    let mut rig = Rig::new("kg-m4-daemon-full").await;
    let leave = "cd /mnt/server; cp /bin/true suid; chmod 4755 suid\n";
    // Under the limit, and counted once: the install finishes.
    let mut under = as_root(
        "x",
        DEBIAN,
        "dd if=/dev/zero of=/root/a bs=1M count=35 status=none; sleep 5\n",
    );
    under.limits.as_mut().expect("limits").disk_bytes = 50 * MIB;
    let server = install(&mut rig, &under, S::Offline).await;
    rig.delete(server).await;
    for (what, script, wanted) in [
        (
            "one file in the image, over the limit",
            "dd if=/dev/zero of=/var/big bs=1M count=100; stat -c size=%s /var/big\n",
            "more than its limit",
        ),
        (
            "many files in the image, and it goes on",
            "i=0; while [ $i -lt 8 ]; do dd if=/dev/zero of=/var/big$i bs=1M count=10 status=none; \
             i=$((i+1)); done; sleep 600\n",
            "more than its limit",
        ),
        (
            "the files Docker keeps on the host, and it ends at once",
            "for f in /etc/hosts /etc/hostname /etc/resolv.conf; do \
             dd if=/dev/zero of=$f bs=1M count=40 status=none; done\n",
            "more than its limit",
        ),
        (
            "half in the server's directory, half outside",
            "dd if=/dev/zero of=/mnt/server/a bs=1M count=35 status=none; \
             dd if=/dev/zero of=/root/b bs=1M count=35 status=none; sleep 600\n",
            "more than its limit",
        ),
        (
            "empty files outside",
            "seq 1100000 | (mkdir /var/many && cd /var/many && xargs touch); sleep 600\n",
            "files and folders",
        ),
    ] {
        let mut full = as_root("x", DEBIAN, &format!("{leave}{script}"));
        full.limits.as_mut().expect("limits").disk_bytes = 50 * MIB;
        // Enough that the empty files are not stopped by memory before they are counted.
        full.limits.as_mut().expect("limits").memory_bytes = 4096 * MIB;
        let server = install(&mut rig, &full, S::InstallFailed).await;
        let problem = rig.status(server).expect("status").problem.clone();
        assert!(problem.contains(wanted), "{what}: {problem}");
        assert!(rig.containers().is_empty(), "{what}");
        if what.starts_with("one file") {
            // It could not grow past the limit even before anything looked at it.
            let size = format!("size={}", 50 * MIB);
            assert!(installed_text(&rig, server).contains(&size), "{what}");
        }
        handed_over(&rig, server);
        rig.delete(server).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_handed_over_however_an_install_as_root_ends() {
    let mut rig = Rig::new("kg-m4-daemon-ends").await;
    let leave = "cd /mnt/server; cp /bin/true suid; chmod 6755 suid; echo left\n";

    let failed = as_root("x", DEBIAN, &format!("{leave}exit 3\n"));
    let server = install(&mut rig, &failed, S::InstallFailed).await;
    handed_over(&rig, server);

    let mut slow = as_root("x", DEBIAN, &format!("{leave}sleep 600\n"));
    slow.install.as_mut().expect("install").timeout_seconds = 5;
    let server = install(&mut rig, &slow, S::InstallFailed).await;
    assert!(rig.status(server).expect("status").problem.contains("5 s"));
    handed_over(&rig, server);

    let long = as_root("x", DEBIAN, &format!("{leave}sleep 600\n"));
    let server = rig.apply(&long).await;
    rig.accept(server, Action::Install(Install {})).await;
    rig.line(server, "left", 60).await;
    assert_eq!(
        std::fs::metadata(rig.server_dir(server).join("suid"))
            .expect("suid")
            .mode()
            & 0o6000,
        0o6000
    );
    rig.kill_daemon();
    rig.start_daemon().await;
    rig.state(server, S::InstallFailed, 60).await;
    assert!(rig.containers().is_empty());
    handed_over(&rig, server);

    // A marker left by a hand-over that could not be done is acted on before a start.
    let fine = spec("echo");
    let server = rig.installed(&fine).await;
    let planted = rig.server_dir(server).join("planted");
    std::fs::write(&planted, "x").expect("write");
    std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o4755)).expect("chmod");
    std::fs::write(rig.data.join(format!("install/{server}.root")), "").expect("marker");
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, S::Running, 60).await;
    handed_over(&rig, server);
}

#[tokio::test(flavor = "multi_thread")]
async fn values_run_nothing_under_the_entrypoints_eggs_use() {
    let mut rig = Rig::new("kg-m4-daemon-values").await;
    let hostile = [
        ("SEMI", "x; touch /home/container/pwned"),
        ("SUB", "$(touch /home/container/pwned)"),
        ("TICK", "`touch /home/container/pwned`"),
        ("AND", "x && touch /home/container/pwned"),
        ("QUOTE", "\"; touch /home/container/pwned; \""),
        ("NESTED", "${SUB} {{SEMI}}"),
    ];
    let names: Vec<String> = hostile
        .iter()
        .map(|(k, _)| format!("{{{{{k}}}}}"))
        .collect();
    for image in [
        "ghcr.io/pterodactyl/yolks:java_21",
        "ghcr.io/parkervcp/steamcmd:debian",
        "ghcr.io/parkervcp/yolks:debian",
        "ghcr.io/pelican-eggs/yolks:java_21",
    ] {
        let mut wanted = spec("x");
        wanted.image = image.into();
        // Bare and quoted, as eggs write them. One command, which is all that some of these
        // entrypoints run.
        wanted.startup = format!(
            "bash show.sh {} \"{}\"",
            names.join(" "),
            names.join("\" \""),
        );
        wanted.install.as_mut().expect("install").script =
            "printf '%s\\n' 'printf \"<%s>\\n\" \"$@\"; echo READY; sleep 600' > /mnt/server/show.sh"
                .to_owned();
        wanted.environment = hostile
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        wanted.stop.as_mut().expect("stop").method = Some(Method::Signal("SIGKILL".into()));
        wanted.limits.as_mut().expect("limits").memory_bytes = 1024 * MIB;
        let server = rig.running(&wanted).await;
        rig.pause(Duration::from_secs(1)).await;
        let found = rig.inspect(&rig.container(server));
        let environment = found["Config"]["Env"].as_array().expect("env").clone();
        assert!(
            environment.contains(&serde_json::json!(format!("STARTUP={}", wanted.startup))),
            "{image}"
        );
        assert!(!rig.server_dir(server).join("pwned").exists(), "{image}");
        let console: Vec<&str> = rig.lines(server).iter().map(|l| l.text.as_str()).collect();
        // Quoted, each value arrives whole and as it was written. But this image takes the
        // quotes away itself and splits at spaces: more words, and still nothing runs.
        for (_, value) in hostile {
            let wanted = if image.starts_with("ghcr.io/pterodactyl/") {
                value.split(' ').next().unwrap_or_default()
            } else {
                value
            };
            assert!(
                console.contains(&format!("<{wanted}>").as_str()),
                "{image}: {value}\n{console:#?}"
            );
        }
        rig.delete(server).await;
    }
}

fn file(path: &str, parser: ConfigParser, set: &[(&str, &str)]) -> ConfigFile {
    ConfigFile {
        parser: parser.into(),
        ..properties(path, set)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn config_files_are_set_before_each_start_and_a_broken_one_stops_it() {
    let mut rig = Rig::new("kg-m4-daemon-config").await;
    let mut wanted = spec("echo");
    wanted.install.as_mut().expect("install").script = format!(
        "{INSTALL}\nprintf '# kept\\nport: 1\\n' > a.yml; echo '{{' > broken.json; \
         printf 'sv x\\n' > s.cfg"
    );
    wanted.config_files = vec![
        file(
            "a.yml",
            ConfigParser::Yaml,
            &[("port", "25720"), ("new.key", "v")],
        ),
        file("b.json", ConfigParser::Json, &[("a.b", "1")]),
        file("c.xml", ConfigParser::Xml, &[("a.b", "<&>")]),
        file("d.ini", ConfigParser::Ini, &[("s.k", "v")]),
        file("s.cfg", ConfigParser::File, &[("sv", "sv y")]),
        file("missing.cfg", ConfigParser::File, &[("sv", "sv y")]),
    ];
    let server = rig.running(&wanted).await;
    let read = |name: &str| std::fs::read_to_string(rig.server_dir(server).join(name));
    assert_eq!(
        read("a.yml").expect("yml"),
        "# kept\nport: 25720\nnew:\n  key: \"v\"\n"
    );
    assert_eq!(
        read("b.json").expect("json"),
        "{\n  \"a\": {\n    \"b\": 1\n  }\n}\n"
    );
    assert!(
        read("c.xml")
            .expect("xml")
            .contains("<a><b>&lt;&amp;&gt;</b></a>")
    );
    assert_eq!(read("d.ini").expect("ini"), "[s]\nk=v\n");
    assert_eq!(read("s.cfg").expect("cfg"), "sv y\n");
    assert!(read("missing.cfg").is_err());
    assert_eq!(
        std::fs::metadata(rig.server_dir(server).join("b.json"))
            .expect("json")
            .uid(),
        988
    );

    let mut broken = wanted.clone();
    broken.config_files = vec![file("broken.json", ConfigParser::Json, &[("a", "1")])];
    rig.accept(server, Action::Apply(broken)).await;
    rig.accept(server, Action::Power(PowerAction::Restart.into()))
        .await;
    rig.wait("failed start", 60, |rig| {
        rig.status(server)
            .is_some_and(|s| s.state() == S::Crashed && s.problem.contains("broken.json"))
    })
    .await;
    assert_eq!(
        std::fs::read_to_string(rig.server_dir(server).join("broken.json")).expect("kept"),
        "{\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_applied_while_running_are_used_from_the_next_start_also_after_a_crash() {
    let mut rig = Rig::new("kg-m4-daemon-apply").await;
    let mut wanted = spec("x");
    wanted.startup = "bash first.sh".into();
    wanted.install.as_mut().expect("install").script = r#"cd /mnt/server
echo 'echo "first $GREETING"; echo READY; read -r line; exit 3' > first.sh
echo 'echo "second $GREETING"; cat server.properties; echo READY; sleep 600' > second.sh
"#
    .into();
    wanted.config_files = vec![properties("server.properties", &[("motd", "first")])];
    let server = rig.running(&wanted).await;
    rig.line(server, "first hello", 10).await;
    let container = rig.containers();

    let mut later = wanted.clone();
    later.image = "ghcr.io/pterodactyl/yolks:java_21".into();
    later.startup = "bash second.sh".into();
    later.environment = [("GREETING".to_owned(), "changed".to_owned())].into();
    later.config_files = vec![properties("server.properties", &[("motd", "second")])];
    rig.accept(server, Action::Apply(later)).await;
    rig.pause(Duration::from_secs(2)).await;
    assert_eq!(rig.containers(), container, "apply disturbed the server");
    assert_eq!(rig.status(server).map(|s| s.state()), Some(S::Running));
    assert_eq!(
        std::fs::read_to_string(rig.server_dir(server).join("server.properties")).expect("read"),
        "motd=first\n"
    );

    // The game ends by itself, and the daemon's own restart takes the new settings.
    rig.input(server, "crash").await;
    rig.state(server, S::Crashed, 30).await;
    rig.line(server, "second changed", 90).await;
    rig.line(server, "motd=second", 10).await;
    rig.state(server, S::Running, 30).await;
    let found = rig.inspect(&rig.container(server));
    assert_eq!(
        found["Config"]["Image"],
        "ghcr.io/pterodactyl/yolks:java_21"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_signal_reaches_the_game_under_the_entrypoints_and_one_it_ignores_ends_in_a_kill() {
    let mut rig = Rig::new("kg-m4-daemon-signal").await;
    for image in [
        "ghcr.io/pterodactyl/yolks:java_21",
        "ghcr.io/parkervcp/steamcmd:debian",
        "ghcr.io/parkervcp/yolks:debian",
        "ghcr.io/pelican-eggs/yolks:java_21",
    ] {
        for (trap, wanted) in [("echo GOT-INT; exit 0", true), ("", false)] {
            let mut spec = spec("x");
            spec.image = image.into();
            spec.startup = "bash game.sh".into();
            spec.install.as_mut().expect("install").script = format!(
                "printf '%s\\n' 'trap \"{trap}\" INT; echo READY; while :; do sleep 1; done' \
                 > /mnt/server/game.sh"
            );
            spec.stop = Some(StopMethod {
                method: Some(Method::Signal("SIGINT".into())),
                timeout_seconds: 8,
            });
            spec.limits.as_mut().expect("limits").memory_bytes = 1024 * MIB;
            let server = rig.running(&spec).await;
            let asked = std::time::Instant::now();
            rig.accept(server, Action::Power(PowerAction::Stop.into()))
                .await;
            rig.state(server, S::Offline, 30).await;
            let took = asked.elapsed();
            if wanted {
                rig.line(server, "GOT-INT", 5).await;
                assert!(took < Duration::from_secs(7), "{image}: {took:?}");
            } else {
                assert!(took >= Duration::from_secs(8), "{image}: {took:?}");
            }
            // The stopped container stays until the next start. How it ended tells who did it.
            let ended = rig.inspect(&rig.container(server));
            assert_eq!(ended["State"]["Running"], false, "{image}");
            assert_eq!(
                ended["State"]["ExitCode"],
                if wanted { 0 } else { 137 },
                "{image}"
            );
            rig.delete(server).await;
        }
    }
}
