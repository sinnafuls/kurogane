//! The daemon against a fake panel and the real Docker engine. Needs root and Docker:
//! `cargo test -p akagane --test docker`.

// Each test binary uses its own part of the support code.
#[allow(dead_code)]
mod support;

use std::{
    collections::HashSet,
    os::unix::fs::PermissionsExt,
    process::{Child, Command as Command_, Stdio},
    time::Duration,
};

use kurogane_proto::v1::{
    CommandOutcome, ConsoleSource, Delete, Install, Mount, PowerAction, ServerState as S,
    command::Action, stop_method::Method,
};
use support::*;
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
async fn enrolment_keeps_the_token_and_key_private() {
    let rig = Rig::new("enrol").await;
    let mode = std::fs::metadata(rig.data.join("identity"))
        .expect("identity")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    // A panel whose authority does not match the token's fingerprint is never told the token.
    let wrong = format!("{}{}", &rig.token[..rig.token.len() - 64], "0".repeat(64));
    let (ok, log) = rig.enroll(&wrong).await;
    assert!(!ok && log.contains("fingerprint"), "{log}");
    assert!(!log.contains(&wrong) && !rig.log().contains(&rig.token));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_is_installed_run_restarted_stopped_and_deleted() {
    let mut rig = Rig::new("life").await;
    let mut wanted = spec("echo");
    wanted.ports = vec![port(25600)];
    wanted.config_files = vec![properties("config/server.properties", &[("port", "25600")])];
    let server = rig.apply(&wanted).await;
    rig.state(server, S::Created, 10).await;
    // Nothing is installed yet.
    assert_eq!(
        rig.power(server, PowerAction::Start).await,
        CommandOutcome::Conflict
    );

    rig.accept(server, Action::Install(Install {})).await;
    rig.state(server, S::Offline, 120).await;
    assert_eq!(rig.states(server), [S::Created, S::Installing, S::Offline]);
    rig.line(server, "installing", 10).await;
    assert!(
        rig.lines(server)
            .iter()
            .any(|l| l.source() == ConsoleSource::Install && l.text == "installing")
    );
    assert!(rig.containers().is_empty(), "the install container stays");

    let start = new_id().to_string();
    rig.send_command(&start, server, Action::Power(PowerAction::Start.into()));
    assert_eq!(
        rig.result_of(&start).await.outcome(),
        CommandOutcome::Accepted
    );
    let status = rig.state(server, S::Running, 60).await;
    assert!(status.started_at_ms.is_some());
    assert_eq!(
        rig.power(server, PowerAction::Start).await,
        CommandOutcome::Conflict
    );
    rig.input(server, "echo $GREETING $HOME; cat config/server.properties")
        .await;
    rig.line(server, "hello /home/container", 10).await;
    rig.line(server, "port=25600", 10).await;

    wait_for_stats(&mut rig, server).await;

    let first = rig.containers();
    assert_eq!(
        rig.power(server, PowerAction::Restart).await,
        CommandOutcome::Accepted
    );
    rig.wait("restart", 60, |rig| {
        rig.states(server)
            .ends_with(&[S::Stopping, S::Offline, S::Starting, S::Running])
    })
    .await;
    assert_ne!(rig.containers(), first);

    assert_eq!(
        rig.power(server, PowerAction::Stop).await,
        CommandOutcome::Accepted
    );
    let status = rig.state(server, S::Offline, 30).await;
    assert_eq!(status.exit_code, Some(0));
    rig.line(server, "bye", 10).await;
    assert_eq!(
        rig.power(server, PowerAction::Stop).await,
        CommandOutcome::Conflict
    );
    // The same command again is not run again.
    rig.send_command(&start, server, Action::Power(PowerAction::Start.into()));
    assert_eq!(
        rig.result_of(&start).await.outcome(),
        CommandOutcome::Accepted
    );
    rig.pause(Duration::from_secs(1)).await;
    assert_eq!(rig.status(server).map(|s| s.state()), Some(S::Offline));

    let seqs: Vec<u64> = rig.lines(server).iter().map(|l| l.seq).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());

    rig.delete(server).await;
    assert!(rig.containers().is_empty());
    assert!(!rig.server_dir(server).exists());
    assert_eq!(
        rig.command(new_id(), Action::Delete(Delete {})).await,
        CommandOutcome::UnknownServer
    );
}

async fn wait_for_stats(rig: &mut Rig, server: Uuid) {
    let id = server.to_string();
    rig.wait("stats", 30, |rig| {
        rig.heartbeats.iter().any(|beat| {
            beat.servers
                .iter()
                .any(|s| s.server_id == id && s.memory_bytes > 0)
        })
    })
    .await;
    assert!(rig.heartbeats.iter().all(|b| b.memory_used_bytes > 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn containers_are_locked_down() {
    let mut rig = Rig::new("lock").await;
    let mut wanted = spec("echo");
    wanted.ports = vec![port(25601)];
    let server = rig.apply(&wanted).await;
    let mut slow = wanted.clone();
    if let Some(install) = slow.install.as_mut() {
        install.script = "sleep 5\n".to_owned() + INSTALL;
    }
    rig.accept(server, Action::Apply(slow)).await;
    rig.accept(server, Action::Install(Install {})).await;
    let install = format!("{}-install", rig.container(server));
    rig.wait("install container", 60, |rig| !rig.containers().is_empty())
        .await;
    restricted(&rig, &install, &["/mnt/server", "/mnt/install/install.sh"]);
    rig.state(server, S::Offline, 120).await;

    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, S::Running, 60).await;
    let found = restricted(&rig, &rig.container(server), &["/home/container"]);
    let binding = &found["HostConfig"]["PortBindings"]["25601/tcp"][0];
    assert_eq!(binding["HostIp"], "127.0.0.1");
    assert_eq!(binding["HostPort"], "25601");

    // The same from inside.
    rig.input(
        server,
        "id -u; id -g; grep -E '^(CapEff|CapBnd|NoNewPrivs|Seccomp):' /proc/self/status",
    )
    .await;
    rig.line(server, "Seccomp:\t2", 10).await;
    for wanted in [
        "988",
        "CapEff:\t0000000000000000",
        "CapBnd:\t0000000000000000",
        "NoNewPrivs:\t1",
    ] {
        rig.line(server, wanted, 10).await;
    }
    rig.input(
        server,
        "for f in /x /etc/x /var/tmp/x /dev/shm/x; do touch $f 2>/dev/null && echo WROTE $f; done; \
         touch /tmp/x x && ls /var/run/docker.sock 2>/dev/null; echo checked",
    )
    .await;
    rig.line(server, "checked", 10).await;
    assert!(
        !rig.lines(server)
            .iter()
            .any(|l| l.text.starts_with("WROTE") || l.text.ends_with("docker.sock")),
    );
    // Every directory and file on a disk or in memory that the server's user can write to.
    rig.input(
        server,
        "find / \\( -path /proc -o -path /sys -o -path $HOME \\) -prune -o \\( -type d -o -type f \\) \
         -writable -print 2>/dev/null | sed 's/^/writable /'; echo listed",
    )
    .await;
    rig.line(server, "listed", 30).await;
    let writable: Vec<&str> = rig
        .lines(server)
        .iter()
        .filter_map(|l| l.text.strip_prefix("writable "))
        .collect();
    assert_eq!(writable, ["/tmp", "/tmp/x"]);
    // Reloading systemd must not loosen a running server's limits.
    if std::path::Path::new("/run/systemd/system").is_dir() {
        run("systemctl", &["daemon-reload"]);
    }
    rig.input(
        server,
        "cd /sys/fs/cgroup; echo limits $(cat memory.max memory.swap.max pids.max); cd ~",
    )
    .await;
    rig.line(server, &format!("limits {} 0 128", 256 * MIB), 10)
        .await;
    rig.delete(server).await;
}

fn restricted(rig: &Rig, container: &str, targets: &[&str]) -> serde_json::Value {
    let found = rig.inspect(container);
    let host = &found["HostConfig"];
    assert_eq!(found["Config"]["User"], "988:988");
    assert_eq!(host["CapDrop"], serde_json::json!(["ALL"]));
    assert!(host["CapAdd"].is_null());
    assert_eq!(
        host["SecurityOpt"],
        serde_json::json!(["no-new-privileges"])
    );
    assert_eq!(host["Privileged"], false);
    assert_eq!(host["ReadonlyRootfs"], true);
    assert_eq!(host["IpcMode"], "none");
    assert_eq!(host["Memory"], 256 * MIB);
    assert_eq!(host["MemorySwap"], 256 * MIB);
    assert_eq!(host["NanoCpus"], 1_000_000_000_u64);
    assert_eq!(host["PidsLimit"], 128);
    assert_eq!(host["NetworkMode"], rig.namespace.as_str());
    let parent = host["CgroupParent"].as_str().expect("parent");
    assert!(
        parent.starts_with("akagane-") && parent.ends_with(".slice"),
        "{parent}"
    );
    assert_eq!(host["RestartPolicy"]["Name"], "no");
    assert_eq!(host["LogConfig"]["Config"]["max-size"], "10m");
    assert_eq!(host["LogConfig"]["Config"]["max-file"], "3");
    assert!(
        host["Tmpfs"]["/tmp"]
            .as_str()
            .is_some_and(|t| t.contains("size=100m"))
    );
    assert!(
        host["Tmpfs"]["/dev/mqueue"]
            .as_str()
            .is_some_and(|t| t.starts_with("ro,"))
    );
    for empty in ["Binds", "Devices", "VolumesFrom"] {
        assert!(
            host[empty].as_array().is_none_or(Vec::is_empty),
            "{empty}: {}",
            host[empty]
        );
    }
    let mounts = found["Mounts"].as_array().expect("mounts");
    let mut seen: Vec<&str> = mounts
        .iter()
        .filter(|m| m["Type"] != "tmpfs")
        .map(|m| m["Destination"].as_str().expect("destination"))
        .collect();
    seen.sort_unstable();
    let mut targets = targets.to_vec();
    targets.sort_unstable();
    assert_eq!(seen, targets);
    for mount in mounts.iter().filter(|m| m["Type"] == "bind") {
        let source = mount["Source"].as_str().expect("source");
        assert!(
            source.starts_with(rig.data.to_str().expect("path")),
            "{source}"
        );
        assert_eq!(
            mount["RW"],
            mount["Destination"] != "/mnt/install/install.sh"
        );
    }
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn a_planted_link_cannot_reach_outside_the_server() {
    let mut rig = Rig::new("link").await;
    let canary = rig.data.join("canary");
    std::fs::write(&canary, "keep=me\n").expect("canary");
    let mut wanted = spec("echo");
    wanted.config_files = vec![properties("server.properties", &[("keep", "no")])];
    if let Some(install) = wanted.install.as_mut() {
        install.script = format!(
            "{INSTALL}\nln -s {} /mnt/server/server.properties\n",
            canary.display()
        );
    }
    let server = rig.installed(&wanted).await;
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.wait("refusal", 30, |rig| {
        rig.status(server)
            .is_some_and(|s| s.state() == S::Crashed && !s.problem.is_empty())
    })
    .await;
    assert_eq!(
        std::fs::read_to_string(&canary).expect("canary"),
        "keep=me\n"
    );
    assert!(rig.containers().is_empty());
    rig.delete(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn installs_fail_time_out_and_are_interrupted() {
    let mut rig = Rig::new("inst").await;
    let script = |script: &str, timeout| {
        let mut wanted = spec("echo");
        if let Some(install) = wanted.install.as_mut() {
            install.script = script.into();
            install.timeout_seconds = timeout;
        }
        wanted
    };

    let failing = rig.apply(&script("echo no luck\nexit 7\n", 60)).await;
    rig.accept(failing, Action::Install(Install {})).await;
    let status = rig.state(failing, S::InstallFailed, 60).await;
    assert!(status.problem.contains('7'), "{status:?}");
    rig.line(failing, "no luck", 10).await;
    assert_eq!(
        rig.power(failing, PowerAction::Start).await,
        CommandOutcome::Conflict
    );
    // Reinstalling with a script that works recovers it.
    rig.accept(failing, Action::Apply(spec("echo"))).await;
    rig.accept(failing, Action::Install(Install {})).await;
    rig.state(failing, S::Offline, 60).await;

    let slow = rig.apply(&script("sleep 600\n", 3)).await;
    rig.accept(slow, Action::Install(Install {})).await;
    let status = rig.state(slow, S::InstallFailed, 60).await;
    assert!(status.problem.contains("3 seconds"), "{status:?}");

    let cut = rig.apply(&script("sleep 600\n", 600)).await;
    let gone = rig.apply(&script("sleep 600\n", 600)).await;
    for server in [cut, gone] {
        rig.accept(server, Action::Install(Install {})).await;
    }
    rig.wait("install containers", 60, |rig| rig.containers().len() == 2)
        .await;
    assert_eq!(
        rig.command(cut, Action::Install(Install {})).await,
        CommandOutcome::Conflict
    );
    // Delete interrupts an install.
    rig.delete(gone).await;
    assert!(!rig.server_dir(gone).exists());

    rig.stop_daemon();
    rig.start_daemon().await;
    let status = rig.state(cut, S::InstallFailed, 30).await;
    assert!(status.problem.contains("restarted"), "{status:?}");
    assert!(rig.containers().is_empty());
    let held: Vec<String> = rig.hellos[1]
        .servers
        .iter()
        .map(|s| s.server_id.clone())
        .collect();
    assert!(!held.contains(&gone.to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_loop_backs_off_and_then_stays_down() {
    let mut rig = Rig::new("crash").await;
    let server = rig.installed(&spec("crash")).await;
    let cancelled = rig.installed(&spec("crash")).await;
    let started = std::time::Instant::now();
    for server in [server, cancelled] {
        rig.accept(server, Action::Power(PowerAction::Start.into()))
            .await;
    }
    let status = rig.state(cancelled, S::Crashed, 60).await;
    assert_eq!(status.exit_code, Some(3));
    assert_eq!(
        rig.power(cancelled, PowerAction::Stop).await,
        CommandOutcome::Accepted
    );

    rig.line(server, "keeps crashing", 150).await;
    // 5, 15 and 60 seconds.
    assert!(started.elapsed() >= Duration::from_secs(80));
    let starts = |rig: &Rig, server| {
        rig.states(server)
            .iter()
            .filter(|s| **s == S::Starting)
            .count()
    };
    assert_eq!(starts(&rig, server), 4);
    assert_eq!(starts(&rig, cancelled), 1);
    assert_eq!(rig.status(cancelled).map(|s| s.state()), Some(S::Crashed));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_crash_report_makes_exit_code_0_a_crash() {
    let mut rig = Rig::new("reported").await;
    let server = rig.installed(&spec("reported")).await;
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    let status = rig.state(server, S::Crashed, 60).await;
    assert_eq!(status.exit_code, Some(0));
    rig.line(server, "wrote a crash report. Starting again", 10)
        .await;
    assert_eq!(
        rig.power(server, PowerAction::Stop).await,
        CommandOutcome::Accepted
    );

    // One from before says nothing about this end.
    let server = rig.running(&spec("echo")).await;
    let line = "mkdir crash-reports; touch -d '1 hour ago' crash-reports/old.txt; exit 0";
    rig.accept(server, Action::Input(line.into())).await;
    rig.state(server, S::Offline, 30).await;
    assert!(!rig.states(server).contains(&S::Crashed));
}

#[tokio::test(flavor = "multi_thread")]
async fn running_out_of_memory_is_reported() {
    let mut rig = Rig::new("oom").await;
    let mut wanted = spec("oom");
    if let Some(limits) = wanted.limits.as_mut() {
        limits.memory_bytes = 128 * MIB;
    }
    let server = rig.running(&wanted).await;
    let status = rig.state(server, S::Crashed, 90).await;
    assert!(status.out_of_memory, "{status:?}");
    rig.line(server, "Stopped: out of memory", 10).await;
    // Kill while the restart is pending cancels it.
    assert_eq!(
        rig.power(server, PowerAction::Kill).await,
        CommandOutcome::Accepted
    );
    rig.pause(Duration::from_secs(8)).await;
    assert_eq!(rig.status(server).map(|s| s.state()), Some(S::Crashed));
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_escalates_and_kill_goes_through() {
    let mut rig = Rig::new("stop").await;
    let mut wanted = spec("stubborn");
    if let Some(stop) = wanted.stop.as_mut() {
        stop.method = Some(Method::Signal("SIGINT".into()));
        stop.timeout_seconds = 4;
    }
    let server = rig.running(&wanted).await;
    let started = std::time::Instant::now();
    assert_eq!(
        rig.power(server, PowerAction::Stop).await,
        CommandOutcome::Accepted
    );
    assert_eq!(
        rig.power(server, PowerAction::Stop).await,
        CommandOutcome::Conflict
    );
    assert_eq!(
        rig.power(server, PowerAction::Start).await,
        CommandOutcome::Conflict
    );
    let status = rig.state(server, S::Offline, 30).await;
    assert!(started.elapsed() >= Duration::from_secs(4));
    assert_eq!(status.exit_code, Some(137));

    if let Some(stop) = wanted.stop.as_mut() {
        stop.timeout_seconds = 300;
    }
    rig.accept(server, Action::Apply(wanted)).await;
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, S::Running, 60).await;
    rig.accept(server, Action::Power(PowerAction::Stop.into()))
        .await;
    rig.state(server, S::Stopping, 10).await;
    assert_eq!(
        rig.power(server, PowerAction::Kill).await,
        CommandOutcome::Accepted
    );
    rig.state(server, S::Offline, 30).await;
    assert_eq!(
        rig.power(server, PowerAction::Kill).await,
        CommandOutcome::Conflict
    );
    // Delete takes a running server with it.
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, S::Running, 60).await;
    rig.delete(server).await;
    assert!(rig.containers().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_daemon_picks_a_running_server_up() {
    let mut rig = Rig::new("again").await;
    let server = rig.running(&spec("count")).await;
    rig.line(server, "n 20", 30).await;
    let before = rig.containers();
    let took = rig.stop_daemon();
    assert!(took < Duration::from_secs(5), "{took:?}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        rig.inspect(&rig.container(server))["State"]["Running"],
        true
    );

    rig.start_daemon().await;
    let status = rig.hellos[1].servers[0].clone();
    assert_eq!(status.state(), S::Running);
    assert_eq!(rig.containers(), before);
    rig.line(server, "n 140", 30).await;
    rig.input(server, "still here").await;
    rig.line(server, "got still here", 10).await;

    let numbers: Vec<u64> = rig
        .lines(server)
        .iter()
        .filter_map(|l| l.text.strip_prefix("n ")?.parse().ok())
        .collect();
    assert_eq!(
        numbers,
        (0..numbers.len() as u64).collect::<Vec<_>>(),
        "a line was lost or repeated"
    );
    let seqs: Vec<u64> = rig.lines(server).iter().map(|l| l.seq).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());

    // A server that dies while the daemon is away is found dead, not running.
    rig.stop_daemon();
    run("docker", &["kill", &rig.container(server)]);
    rig.start_daemon().await;
    let status = rig.state(server, S::Crashed, 30).await;
    assert_eq!(status.exit_code, Some(137));
    assert_eq!(
        rig.power(server, PowerAction::Stop).await,
        CommandOutcome::Accepted
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_output_is_bounded() {
    let mut rig = Rig::new("hostile").await;
    let server = rig.running(&spec("hostile")).await;
    rig.line(server, "after-long", 60).await;
    rig.line(server, "after-flood", 120).await;
    rig.line(server, "last words", 60).await;
    rig.state(server, S::Offline, 60).await;
    let lines = rig.lines(server);
    assert!(lines.iter().all(|l| l.text.len() <= 4096));
    assert!(lines.iter().any(|l| l.text == "bad\u{fffd}\u{fffd}utf"));
    assert!(lines.iter().any(|l| l.text == "a".repeat(4096)));
    assert!(lines.iter().any(|l| l.text.starts_with("partialbbb")));
    assert!(lines.iter().any(|l| l.text == "after-endless"));
    let seqs: Vec<u64> = lines.iter().map(|l| l.seq).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]));
    // Far fewer arrived than were printed, and the gap shows it.
    let spam = lines.iter().filter(|l| l.text == "spam").count();
    assert!(spam < 200_000, "{spam}");
    assert!(seqs.last().is_some_and(|last| *last > seqs.len() as u64));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_over_its_disk_limit_is_stopped_and_not_started() {
    let mut rig = Rig::new("disk").await;
    let mut wanted = spec("echo");
    if let Some(limits) = wanted.limits.as_mut() {
        limits.disk_bytes = 20 * MIB;
    }
    let server = rig.running(&wanted).await;
    rig.input(server, "head -c 40000000 /dev/urandom > big")
        .await;
    let status = rig.state(server, S::Offline, 40).await;
    assert!(status.problem.contains("disk"), "{status:?}");
    let ids: HashSet<String> = rig.containers().into_iter().collect();
    assert_eq!(
        rig.power(server, PowerAction::Start).await,
        CommandOutcome::Failed
    );
    assert_eq!(rig.containers().into_iter().collect::<HashSet<_>>(), ids);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_over_its_limit_is_killed_soon_if_it_does_not_stop() {
    let mut rig = Rig::new("disk-kill").await;
    let mut wanted = spec("echo");
    if let Some(limits) = wanted.limits.as_mut() {
        limits.disk_bytes = 20 * MIB;
    }
    // A stop command the game does not heed, with a minute to heed it in.
    if let Some(stop) = wanted.stop.as_mut() {
        stop.method = Some(Method::Command("true".into()));
        stop.timeout_seconds = 60;
    }
    let server = rig.running(&wanted).await;
    rig.input(server, "head -c 40000000 /dev/urandom > big")
        .await;
    // At most 10 s until it is measured and 10 s of grace, well short of the minute.
    let status = rig.state(server, S::Offline, 35).await;
    assert_eq!(status.exit_code, Some(137), "{status:?}");
    assert!(status.problem.contains("disk"), "{status:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_left_on_an_earlier_network_stays_covered() {
    let mut rig = Rig::new("moved").await;
    let server = rig.running(&spec("echo")).await;
    // How many rules carry exactly this network's comment.
    let rules = |network: &str| {
        let comment = format!("akagane:{network}");
        run("iptables", &["-S"])
            .lines()
            .filter(|l| {
                l.split_whitespace()
                    .any(|word| word.trim_matches('"') == comment)
            })
            .count()
    };
    rig.stop_daemon();
    rig.network = format!("{}-b", rig.namespace);
    for chain in ["DOCKER-USER", "INPUT"] {
        let listed = run("iptables", &["-S", chain]);
        let rule = listed
            .lines()
            .find(|l| l.contains(&format!("akagane:{}", rig.namespace)))
            .expect("rule");
        let mut args: Vec<&str> = rule
            .split_whitespace()
            .map(|a| a.trim_matches('"'))
            .collect();
        args[0] = "-D";
        run("iptables", &args);
    }
    rig.start_daemon().await;
    let (old, new) = (rig.namespace.clone(), rig.network.clone());
    rig.wait("rules for both networks", 20, |_| {
        rules(&old) == 2 && rules(&new) == 2
    })
    .await;
    rig.delete(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_cannot_be_read_does_not_take_the_others_with_it() {
    let mut rig = Rig::new("broken").await;
    let good = rig.installed(&spec("echo")).await;
    let bad = rig.installed(&spec("echo")).await;
    rig.stop_daemon();
    let db = sqlx::SqlitePool::connect(&format!("sqlite:{}", rig.data.join("state.db").display()))
        .await
        .expect("database");
    let changed = sqlx::query("UPDATE servers SET record = 'nonsense' WHERE id = ?")
        .bind(bad.to_string())
        .execute(&db)
        .await
        .expect("update");
    assert_eq!(changed.rows_affected(), 1);
    db.close().await;
    rig.start_daemon().await;

    // It is still listed, with no state, so the panel does not take it for gone.
    let hello = rig.hellos.last().expect("hello");
    let listed = hello
        .servers
        .iter()
        .find(|s| s.server_id == bad.to_string())
        .expect("listed");
    assert_eq!(listed.state(), S::Unspecified);
    for action in [
        Action::Power(PowerAction::Start.into()),
        Action::Delete(Delete {}),
    ] {
        assert_eq!(rig.command(bad, action).await, CommandOutcome::Failed);
    }
    assert!(rig.data.join("servers").join(bad.to_string()).exists());
    assert_eq!(
        rig.power(good, PowerAction::Start).await,
        CommandOutcome::Accepted
    );
    rig.state(good, S::Running, 60).await;

    // A command ID that is not a UUID is not stored, let alone run.
    rig.send_command("again", good, Action::Power(PowerAction::Kill.into()));
    assert_eq!(
        rig.result_of("again").await.outcome(),
        CommandOutcome::Invalid
    );
    rig.delete(good).await;
}

/// A network namespace beyond the host, and addresses to reach it and the host by.
struct Neighbour {
    name: String,
    listeners: Vec<Child>,
}

impl Neighbour {
    fn new() -> Self {
        let name = format!("kgd{}", &new_id().to_string()[..6]);
        let (out, inside) = (format!("{name}o"), format!("{name}i"));
        let neighbour = Self {
            name,
            listeners: Vec::new(),
        };
        let ns = neighbour.name.as_str();
        run("ip", &["netns", "add", ns]);
        run(
            "ip",
            &["link", "add", &out, "type", "veth", "peer", "name", &inside],
        );
        run("ip", &["link", "set", &inside, "netns", ns]);
        run("ip", &["addr", "add", "10.213.77.1/30", "dev", &out]);
        run("ip", &["link", "set", &out, "up"]);
        let within = |args: &[&str]| run("ip", &[&["-n", ns], args].concat());
        within(&["addr", "add", "10.213.77.2/30", "dev", &inside]);
        within(&["addr", "add", "169.254.169.254/32", "dev", &inside]);
        within(&["link", "set", &inside, "up"]);
        within(&["route", "add", "default", "via", "10.213.77.1"]);
        run(
            "ip",
            &["route", "add", "169.254.169.254/32", "via", "10.213.77.2"],
        );
        run("ip", &["addr", "add", "169.254.77.1/32", "dev", "lo"]);
        neighbour
    }

    /// An HTTP server on every address, in the namespace or on the host.
    fn listen(&mut self, namespace: bool, port: u16) {
        let port = port.to_string();
        let mut command = if namespace {
            let mut command = Command_::new("ip");
            command.args(["netns", "exec", &self.name, "python3"]);
            command
        } else {
            Command_::new("python3")
        };
        let child = command
            .args(["-m", "http.server", &port, "--directory", "/var/empty"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("python3");
        self.listeners.push(child);
    }
}

impl Drop for Neighbour {
    fn drop(&mut self) {
        for child in &mut self.listeners {
            let _ = child.kill();
            let _ = child.wait();
        }
        // Removing the namespace takes the link and its routes with it.
        for args in [
            &["netns", "del", &self.name][..],
            &["addr", "del", "169.254.77.1/32", "dev", "lo"],
        ] {
            let _ = Command_::new("ip").args(args).output();
        }
    }
}

/// Asks from inside the server's container whether `url` answers.
async fn reaches(rig: &mut Rig, server: Uuid, url: &str) -> bool {
    let tag = new_id().to_string();
    rig.input(
        server,
        &format!("curl -s -o /dev/null -m 4 {url} && echo {tag} yes || echo {tag} no"),
    )
    .await;
    let answers = [format!("{tag} yes"), format!("{tag} no")];
    rig.wait(url, 20, |rig| {
        rig.lines(server).iter().any(|l| answers.contains(&l.text))
    })
    .await;
    rig.lines(server).iter().any(|l| l.text == answers[0])
}

#[tokio::test(flavor = "multi_thread")]
async fn link_local_addresses_and_other_servers_are_out_of_reach() {
    let mut rig = Rig::new("net").await;
    let server = rig.running(&spec("echo")).await;
    let other = rig.running(&spec("echo")).await;
    let mut neighbour = Neighbour::new();
    neighbour.listen(true, 25610);
    neighbour.listen(false, 25611);
    // Python can take a while to listen on a busy machine.
    for address in ["10.213.77.2:25610", "127.0.0.1:25611"] {
        let address = address.parse().expect("address");
        rig.wait("listener", 60, |_| {
            std::net::TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok()
        })
        .await;
    }
    let gateway = rig.inspect(&rig.container(server))["NetworkSettings"]["Networks"]
        [&rig.namespace]["Gateway"]
        .as_str()
        .expect("gateway")
        .to_owned();

    assert!(
        reaches(&mut rig, server, "https://fill.papermc.io").await,
        "no internet"
    );
    // Forwarded by the host: the same machine answers on its other address.
    assert!(reaches(&mut rig, server, "http://10.213.77.2:25610").await);
    assert!(!reaches(&mut rig, server, "http://169.254.169.254:25610").await);
    // On the host itself: the same listener answers on the bridge's address.
    assert!(reaches(&mut rig, server, &format!("http://{gateway}:25611")).await);
    assert!(!reaches(&mut rig, server, "http://169.254.77.1:25611").await);
    // And the rules are what keeps them apart.
    let comment = format!("akagane:{}", rig.namespace);
    let bridge_rules = || {
        run("iptables", &["-S"])
            .lines()
            .filter(|l| l.contains(&comment))
            .count()
    };
    assert_eq!(bridge_rules(), 2);
    for chain in ["DOCKER-USER", "INPUT"] {
        let rule = run("iptables", &["-S", chain]);
        let rule = rule.lines().find(|l| l.contains(&comment)).expect("rule");
        let mut args: Vec<&str> = rule
            .split_whitespace()
            .map(|a| a.trim_matches('"'))
            .collect();
        args[0] = "-D";
        run("iptables", &args);
    }
    rig.wait("rules back", 20, |_| bridge_rules() == 2).await;
    // No IPv6 on the game network, so there is no second way to a link-local address.
    let ipv6 = run(
        "docker",
        &[
            "network",
            "inspect",
            "-f",
            "{{.EnableIPv6}}",
            &rig.namespace,
        ],
    );
    assert_eq!(ipv6.trim(), "false");

    // A rule that would accept the traffic gets ahead of ours, which is moved back.
    let bridge = run("iptables", &["-S", "INPUT"]);
    let bridge = bridge
        .lines()
        .find(|l| l.contains(&comment))
        .and_then(|l| l.split_whitespace().skip_while(|w| *w != "-i").nth(1))
        .expect("bridge")
        .to_owned();
    let other_comment = format!("{comment}:test");
    let accept = ["-i", &bridge, "-m", "comment", "--comment", &other_comment];
    for chain in ["DOCKER-USER", "INPUT"] {
        run(
            "iptables",
            &[&["-I", chain], &accept[..], &["-j", "ACCEPT"]].concat(),
        );
    }
    let ahead = |chain: &str| {
        let rules = run("iptables", &["-S", chain]);
        let mut ours = rules.lines().filter(|l| l.contains(&comment));
        ours.next().is_some_and(|l| l.contains("DROP"))
    };
    rig.wait("rules ahead again", 20, |_| {
        ahead("DOCKER-USER") && ahead("INPUT")
    })
    .await;
    assert!(!reaches(&mut rig, server, "http://169.254.77.1:25611").await);
    for chain in ["DOCKER-USER", "INPUT"] {
        run(
            "iptables",
            &[&["-D", chain], &accept[..], &["-j", "ACCEPT"]].concat(),
        );
    }
    assert_eq!(bridge_rules(), 2);

    let listen = "perl -MIO::Socket::INET -e '$s = IO::Socket::INET->new(LocalPort => 8000, \
                  Listen => 5) or die; while ($c = $s->accept) { sysread $c, $r, 999; \
                  print $c \"HTTP/1.0 200 OK\\r\\n\\r\\n\"; close $c }' & echo listening";
    rig.input(other, listen).await;
    rig.line(other, "listening", 10).await;
    let address = rig.inspect(&rig.container(other))["NetworkSettings"]["Networks"][&rig.namespace]
        ["IPAddress"]
        .as_str()
        .expect("address")
        .to_owned();
    let url = format!("http://{address}:8000");
    assert!(reaches(&mut rig, other, "http://127.0.0.1:8000").await);
    assert!(
        !reaches(&mut rig, server, &url).await,
        "reached another server"
    );
    rig.delete(server).await;
    rig.delete(other).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_starting_server_can_be_stopped_or_killed_and_reinstalled() {
    let mut rig = Rig::new("early").await;
    let mut wanted = spec("echo");
    // Never printed, so the server stays starting.
    wanted.ready_contains = vec!["never printed".into()];
    let server = rig.installed(&wanted).await;
    for action in [PowerAction::Stop, PowerAction::Kill] {
        assert_eq!(
            rig.power(server, PowerAction::Start).await,
            CommandOutcome::Accepted
        );
        rig.state(server, S::Starting, 30).await;
        rig.wait("container", 30, |rig| !rig.containers().is_empty())
            .await;
        assert_eq!(rig.power(server, action).await, CommandOutcome::Accepted);
        rig.state(server, S::Offline, 30).await;
    }
    // Reinstall from offline, then from crashed.
    rig.accept(server, Action::Install(Install {})).await;
    rig.state(server, S::Installing, 10).await;
    rig.state(server, S::Offline, 60).await;
    rig.accept(server, Action::Apply(spec("crash"))).await;
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, S::Crashed, 60).await;
    rig.accept(server, Action::Install(Install {})).await;
    rig.state(server, S::Offline, 60).await;
    // The pending restart went with the reinstall.
    rig.pause(Duration::from_secs(7)).await;
    assert_eq!(rig.status(server).map(|s| s.state()), Some(S::Offline));
    rig.delete(server).await;
}

/// Docker's own flag misses about one such kill in a few hundred. `KG_OOM_ROUNDS=100` runs
/// enough to meet that.
#[tokio::test(flavor = "multi_thread")]
async fn a_killed_child_is_never_missed_and_a_clean_exit_never_blamed() {
    const SERVERS: usize = 8;
    let rounds: usize = std::env::var("KG_OOM_ROUNDS")
        .ok()
        .and_then(|rounds| rounds.parse().ok())
        .unwrap_or(3);
    let mut rig = Rig::new("oomchild").await;
    let mut wanted = spec("oomchild");
    wanted.ready_contains = Vec::new();
    if let Some(limits) = wanted.limits.as_mut() {
        limits.memory_bytes = 128 * MIB;
    }
    let mut servers = Vec::new();
    for _ in 0..SERVERS {
        servers.push(rig.installed(&wanted).await);
    }
    for round in 0..rounds {
        rig.statuses.clear();
        for &server in &servers {
            rig.accept(server, Action::Power(PowerAction::Start.into()))
                .await;
        }
        for &server in &servers {
            let status = rig.state(server, S::Crashed, 120).await;
            assert!(status.out_of_memory, "missed in round {round}: {status:?}");
            // Cancels the automatic restart, while there are any left.
            let expected = if round < 3 {
                CommandOutcome::Accepted
            } else {
                CommandOutcome::Conflict
            };
            assert_eq!(rig.power(server, PowerAction::Kill).await, expected);
        }
    }
    // The same servers, with kills already counted against them, now end well.
    let mut clean = wanted.clone();
    clean.startup = "bash run.sh clean".into();
    for &server in &servers {
        rig.accept(server, Action::Apply(clean.clone())).await;
        rig.statuses.clear();
        rig.accept(server, Action::Power(PowerAction::Start.into()))
            .await;
        let status = rig.state(server, S::Offline, 60).await;
        assert!(!status.out_of_memory, "{status:?}");
        assert_eq!(status.exit_code, Some(0));
    }
    println!(
        "{} kills, {} of them missed by Docker",
        rounds * SERVERS,
        rig.log().matches("Docker missed").count()
    );
    for server in servers {
        rig.delete(server).await;
        assert!(
            !std::path::Path::new("/sys/fs/cgroup/akagane.slice")
                .join(format!("akagane-{}.slice", server.simple()))
                .exists()
        );
    }
}

/// A directory of the machine that the servers' user can write to.
fn shared_directory() -> (tempfile::TempDir, String) {
    let temp = tempfile::tempdir().expect("a directory");
    let path = std::fs::canonicalize(temp.path()).expect("real");
    let path = path.to_str().expect("text").to_owned();
    run("chown", &["988:988", &path]);
    (temp, path)
}

fn mount(source: &str, target: &str, read_only: bool) -> Mount {
    Mount {
        source: source.into(),
        target: target.into(),
        read_only,
    }
}

/// A daemon that allows these directories to be mounted.
async fn allowing(name: &str, directories: &[&str]) -> Rig {
    let mut rig = Rig::new(name).await;
    rig.stop_daemon();
    rig.env = vec![("AKAGANE_MOUNTS", directories.join(",").leak())];
    rig.start_daemon().await;
    rig
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_gets_its_mounts_and_an_install_none() {
    let (_maps, maps) = shared_directory();
    let (_shared, shared) = shared_directory();
    std::fs::write(format!("{maps}/one"), "a map\n").expect("write");
    let mut rig = allowing("mounts", &[&maps, &shared]).await;
    let listed = rig.hellos.last().expect("Hello").mounts.clone();
    assert_eq!(listed, [maps.clone(), shared.clone()]);

    let mut wanted = spec("echo");
    wanted.mounts = vec![
        mount(&maps, "/maps", true),
        mount(&shared, "/data/shared", false),
    ];
    if let Some(install) = wanted.install.as_mut() {
        install.script = "test ! -e /maps && test ! -e /data || exit 9\n".to_owned() + INSTALL;
    }
    let server = rig.running(&wanted).await;
    rig.input(
        server,
        "cat /maps/one; touch /maps/new 2>/dev/null || echo cannot-write; \
         echo from-the-server > /data/shared/out; echo checked",
    )
    .await;
    rig.line(server, "checked", 10).await;
    rig.line(server, "a map", 10).await;
    rig.line(server, "cannot-write", 10).await;
    let written = std::fs::read_to_string(format!("{shared}/out")).expect("written");
    assert_eq!(written, "from-the-server\n");
    assert!(!std::path::Path::new(&format!("{maps}/new")).exists());

    let found = rig.inspect(&rig.container(server));
    let mounts = found["Mounts"].as_array().expect("mounts");
    for (target, writable) in [("/maps", false), ("/data/shared", true)] {
        let made = mounts.iter().find(|m| m["Destination"] == target);
        let made = made.expect("mounted");
        assert_eq!(made["RW"], writable, "{target}");
        assert_eq!(made["Propagation"], "rprivate", "{target}");
    }
    // Nothing else is loosened.
    assert_eq!(found["Config"]["User"], "988:988");
    assert_eq!(found["HostConfig"]["CapDrop"], serde_json::json!(["ALL"]));
    assert_eq!(found["HostConfig"]["ReadonlyRootfs"], true);
    rig.delete(server).await;
    // What is mounted is not the server's, so it stays.
    assert!(std::path::Path::new(&format!("{maps}/one")).exists());
    assert!(std::path::Path::new(&format!("{shared}/out")).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mount_the_node_does_not_allow_fails_the_start() {
    let (_maps, maps) = shared_directory();
    std::fs::create_dir(format!("{maps}/inner")).expect("mkdir");
    let (_other, other) = shared_directory();
    let link = format!("{other}/link");
    std::os::unix::fs::symlink(&maps, &link).expect("link");
    let mut rig = allowing("mounts-no", &[&maps]).await;
    let server = rig.installed(&spec("echo")).await;
    for (source, target, why) in [
        (other.as_str(), "/maps", "does not allow"),
        (&format!("{maps}/inner"), "/maps", "does not allow"),
        (&link, "/maps", "does not allow"),
        ("/var/run/docker.sock", "/maps", "does not allow"),
        (&maps, "/etc", "because of /etc"),
        (&maps, "/home/container/maps", "because of /home/container"),
        (&maps, "/maps/../etc", "not a path"),
    ] {
        let mut wanted = spec("echo");
        wanted.mounts = vec![mount(source, target, true)];
        rig.accept(server, Action::Apply(wanted)).await;
        // The state of the attempt before this one says nothing about it.
        let seen = rig.statuses.len();
        rig.accept(server, Action::Power(PowerAction::Start.into()))
            .await;
        rig.wait(why, 30, |rig| {
            rig.statuses[seen..]
                .iter()
                .any(|s| s.state() == S::Crashed && s.problem.contains(why))
        })
        .await;
        assert!(rig.containers().is_empty(), "{source} {target}");
    }
    rig.delete(server).await;

    // And the daemon does not start with a list that names what must stay out of reach.
    rig.stop_daemon();
    for bad in ["/etc", link.as_str(), rig.data.to_str().expect("text")] {
        let out = Command_::new("timeout")
            .args(["20", env!("CARGO_BIN_EXE_akagane"), "run"])
            .env("AKAGANE_DATA_DIR", &rig.data)
            .env("AKAGANE_NAMESPACE", &rig.namespace)
            .env("AKAGANE_DOCKER_NETWORK", &rig.network)
            .env("AKAGANE_SFTP_LISTEN", "")
            .env("AKAGANE_MOUNTS", bad)
            .output()
            .expect("akagane");
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{bad}: {said}");
        assert!(said.contains("AKAGANE_MOUNTS"), "{bad}: {said}");
    }
}
