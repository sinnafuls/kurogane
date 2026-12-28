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
    ConfigFile, ConfigParser, ConsoleSource, CreateDirectory, Delete, FileOutcome, FileRequest,
    Install, PowerAction, ServerSpec, ServerState as S, StopMethod, command::Action,
    file_request::Operation, panel_message, stop_method::Method,
};
use support::*;
use tokio::{
    net::{UnixListener, UnixStream},
    sync::watch,
};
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
    handed_over_to(rig, server, (988, 988));
}

fn handed_over_to(rig: &Rig, server: Uuid, user: (u32, u32)) {
    let mut left = vec![rig.server_dir(server)];
    while let Some(path) = left.pop() {
        let data = std::fs::symlink_metadata(&path).expect("there");
        assert_eq!((data.uid(), data.gid()), user, "{path:?}");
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
    ] {
        let mut full = as_root("x", DEBIAN, &format!("{leave}{script}"));
        full.limits.as_mut().expect("limits").disk_bytes = 50 * MIB;
        full.limits.as_mut().expect("limits").memory_bytes = 512 * MIB;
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

#[tokio::test(flavor = "multi_thread")]
async fn another_install_making_a_million_files_does_not_fail_this_one() {
    let mut rig = Rig::new("kg-m4-daemon-others").await;
    let waiting = "while [ ! -e /mnt/server/go ]; do sleep 1; done\n";
    let mut bystander = as_root("x", DEBIAN, waiting);
    bystander.install.as_mut().expect("install").timeout_seconds = 900;
    bystander.limits.as_mut().expect("limits").disk_bytes = 50 * MIB;
    let bystander = rig.apply(&bystander).await;
    rig.accept(bystander, Action::Install(Install {})).await;

    let mut many = as_root(
        "x",
        DEBIAN,
        "seq 1100000 | (mkdir /var/many && cd /var/many && xargs touch); sleep 600\n",
    );
    many.install.as_mut().expect("install").timeout_seconds = 600;
    many.limits.as_mut().expect("limits").disk_bytes = 50 * MIB;
    // Enough that the empty files are not stopped by memory before they are counted.
    many.limits.as_mut().expect("limits").memory_bytes = 4096 * MIB;
    let server = rig.apply(&many).await;
    rig.accept(server, Action::Install(Install {})).await;
    rig.state(server, S::InstallFailed, 600).await;
    let problem = rig.status(server).expect("status").problem.clone();
    assert!(problem.contains("files and folders"), "{problem}");

    assert_eq!(
        rig.status(bystander).map(|s| s.state()),
        Some(S::Installing)
    );
    std::fs::write(rig.server_dir(bystander).join("go"), "").expect("go");
    rig.state(bystander, S::Offline, 60).await;
}

/// A file that takes no space, has a setuid bit and lies outside every server's directory.
fn planted_outside(rig: &Rig) -> std::path::PathBuf {
    let outside = rig.data.join("outside");
    std::fs::File::create(&outside)
        .and_then(|file| file.set_len(500 * MIB))
        .expect("sparse");
    std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o4755)).expect("chmod");
    outside
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hand_over_that_fails_keeps_its_marker_and_the_server_does_not_start() {
    let mut rig = Rig::new("kg-m4-daemon-kept").await;
    let outside = planted_outside(&rig);
    let marker = |rig: &Rig, server: Uuid| rig.data.join(format!("install/{server}.root"));

    // An install whose script succeeds.
    let mut wanted = as_root("x", DEBIAN, "echo ready; sleep 6\n");
    wanted.limits.as_mut().expect("limits").disk_bytes = 100 * MIB;
    let server = rig.apply(&wanted).await;
    rig.accept(server, Action::Install(Install {})).await;
    rig.line(server, "ready", 60).await;
    std::fs::hard_link(&outside, rig.server_dir(server).join("linked")).expect("link");
    rig.state(server, S::InstallFailed, 60).await;
    let problem = rig.status(server).expect("status").problem.clone();
    assert!(problem.contains("disk limit"), "{problem}");
    assert!(marker(&rig, server).exists());
    rig.delete(server).await;

    let mut wanted = spec("echo");
    wanted.limits.as_mut().expect("limits").disk_bytes = 100 * MIB;
    let server = rig.installed(&wanted).await;
    let linked = rig.server_dir(server).join("linked");
    std::fs::hard_link(&outside, &linked).expect("link");
    std::fs::write(marker(&rig, server), "").expect("marker");
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.wait("refused start", 60, |rig| {
        rig.status(server)
            .is_some_and(|s| s.problem.contains("disk limit") && s.state() != S::Starting)
    })
    .await;
    assert!(rig.containers().is_empty());
    assert!(marker(&rig, server).exists());
    let data = std::fs::metadata(&outside).expect("outside");
    assert_eq!((data.uid(), data.mode() & 0o7777), (0, 0o4755));

    std::fs::remove_file(linked).expect("unlink");
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, S::Running, 60).await;
    assert!(!marker(&rig, server).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delete_and_the_disk_watcher_end_an_install() {
    let mut rig = Rig::new("kg-m4-daemon-cancel").await;
    let leave = "cd /mnt/server; cp /bin/true suid; chmod 4755 suid; echo left\n";

    let long = as_root("x", DEBIAN, &format!("{leave}sleep 600\n"));
    let server = rig.apply(&long).await;
    rig.accept(server, Action::Install(Install {})).await;
    rig.line(server, "left", 60).await;
    rig.delete(server).await;
    assert!(rig.containers().is_empty());
    assert!(!rig.server_dir(server).exists());
    assert!(!rig.data.join(format!("install/{server}.root")).exists());

    // Not as root, so that only the node's own watch of the disk can stop it.
    let mut full = as_root(
        "x",
        DEBIAN,
        "head -c 40000000 /dev/urandom > /mnt/server/big; sleep 600\n",
    );
    full.install.as_mut().expect("install").root = false;
    full.limits.as_mut().expect("limits").disk_bytes = 20 * MIB;
    let server = install(&mut rig, &full, S::InstallFailed).await;
    let problem = rig.status(server).expect("status").problem.clone();
    assert!(problem.contains("more than its limit"), "{problem}");
    assert!(rig.containers().is_empty());
}

/// Docker's socket through a door that can be shut.
fn door(path: &std::path::Path) -> watch::Sender<bool> {
    let listener = UnixListener::bind(path).expect("listen");
    let open = watch::Sender::new(true);
    let state = open.clone();
    tokio::spawn(async move {
        while let Ok((mut from, _)) = listener.accept().await {
            let mut open = state.subscribe();
            if !*open.borrow() {
                continue;
            }
            tokio::spawn(async move {
                let Ok(mut to) = UnixStream::connect("/var/run/docker.sock").await else {
                    return;
                };
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut from, &mut to) => {}
                    _ = open.wait_for(|open| !*open) => {}
                }
            });
        }
    });
    open
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_install_found_without_docker_stays_installing_until_it_is_gone() {
    let mut rig = Rig::new("kg-m4-daemon-docker").await;
    rig.stop_daemon();
    let socket = rig.data.join("docker.sock");
    let docker = door(&socket);
    let host = format!("unix://{}", socket.display()).leak();
    rig.env.push(("DOCKER_HOST", host));
    rig.start_daemon().await;

    let long = as_root(
        "x",
        DEBIAN,
        "cd /mnt/server; cp /bin/true suid; chmod 4755 suid; echo left; sleep 600\n",
    );
    let mut servers = Vec::new();
    for _ in 0..2 {
        let server = rig.apply(&long).await;
        rig.accept(server, Action::Install(Install {})).await;
        rig.line(server, "left", 60).await;
        servers.push(server);
    }
    let [kept, deleted] = servers[..] else {
        unreachable!()
    };

    rig.kill_daemon();
    docker.send_replace(false);
    rig.start_daemon().await;
    rig.pause(Duration::from_secs(8)).await;
    for server in [kept, deleted] {
        assert_eq!(rig.status(server).map(|s| s.state()), Some(S::Installing));
    }
    assert_eq!(rig.containers().len(), 2);
    let id = new_id().to_string();
    rig.send(panel_message::Message::File(FileRequest {
        id: id.clone(),
        server_id: kept.to_string(),
        operation: Some(Operation::CreateDirectory(CreateDirectory {
            path: "d".into(),
        })),
    }));
    rig.wait("file response", 30, |rig| rig.responses.contains_key(&id))
        .await;
    assert_eq!(rig.responses[&id].outcome(), FileOutcome::Busy);
    rig.accept(deleted, Action::Delete(Delete {})).await;
    rig.pause(Duration::from_secs(3)).await;
    assert!(rig.server_dir(deleted).exists());

    docker.send_replace(true);
    rig.state(kept, S::InstallFailed, 60).await;
    handed_over(&rig, kept);
    rig.wait("removal", 60, |rig| {
        !rig.server_dir(deleted).exists() && rig.containers().is_empty()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hand_over_gives_the_group_as_well_as_the_user() {
    let mut rig = Rig::new("kg-m4-daemon-group").await;
    rig.stop_daemon();
    rig.env.push(("AKAGANE_CONTAINER_USER", "988:987"));
    rig.start_daemon().await;
    let mut wanted = as_root(
        "x",
        DEBIAN,
        "cd /mnt/server; cp /bin/true suid; chmod 6755 suid; mkdir d; ln -s d l; \\
         echo 'id -u; id -g; echo READY; sleep 600' > run.sh\n",
    );
    wanted.stop.as_mut().expect("stop").method = Some(Method::Signal("SIGKILL".into()));
    let server = install(&mut rig, &wanted, S::Offline).await;
    handed_over_to(&rig, server, (988, 987));
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, S::Running, 60).await;
    rig.line(server, "987", 10).await;
    assert_eq!(
        rig.inspect(&rig.container(server))["Config"]["User"],
        "988:987"
    );
}

/// Its process can be on the way out while Docker still calls it running.
#[tokio::test(flavor = "multi_thread")]
async fn an_install_as_root_that_ends_at_once_succeeds_every_time() {
    let mut rig = Rig::new("kg-m4-daemon-quick").await;
    let server = rig.apply(&as_root("x", DEBIAN, "true\n")).await;
    for round in 0..40 {
        rig.statuses.clear();
        rig.accept(server, Action::Install(Install {})).await;
        rig.wait("end of the install", 120, |rig| {
            rig.status(server)
                .is_some_and(|s| matches!(s.state(), S::Offline | S::InstallFailed))
                && rig.statuses.iter().any(|s| s.state() == S::Installing)
        })
        .await;
        let status = rig.status(server).expect("status");
        assert_eq!(
            status.state(),
            S::Offline,
            "round {round}: {}",
            status.problem
        );
    }
}
