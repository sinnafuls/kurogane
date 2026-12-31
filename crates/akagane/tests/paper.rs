//! The bundled Minecraft (Paper) template for real. It accepts the Minecraft EULA for a
//! throwaway server, downloads Paper and needs 2 GiB of memory, so it runs only when asked:
//! `cargo test -p akagane --test paper -- --ignored --nocapture`.

// The fake panel is shared with the other tests, which use more of it.
#[allow(dead_code)]
mod support;

use std::time::{Duration, Instant};

use kurogane_proto::v1::{
    InstallSpec, Limits, PowerAction, ServerSpec, ServerState, Sleep, StopMethod, command::Action,
    stop_method::Method,
};
use kurogane_template::{BUNDLED, ConfigValue, ServerValues};
use support::*;

const PORT: u16 = 25605;

fn paper() -> ServerSpec {
    let template = BUNDLED[0].template().expect("template");
    let variables = template
        .variable_values(&[("EULA".to_owned(), "true".to_owned())].into())
        .expect("variables");
    let memory_bytes = 2048 * MIB;
    let resolved = template.resolve(
        &variables,
        &ServerValues {
            memory_bytes,
            ip: "127.0.0.1",
            port: PORT,
        },
    );
    ServerSpec {
        mounts: Vec::new(),
        sleep: None,
        private_network: None,
        image: template.images.default_image().into(),
        startup: template.startup,
        environment: resolved.environment.into_iter().collect(),
        ports: vec![port(PORT.into())],
        limits: Some(Limits {
            memory_bytes,
            cpu_percent: 400,
            disk_bytes: 5120 * MIB,
            processes: 512,
        }),
        ready_contains: template.ready.map(|r| r.contains).unwrap_or_default(),
        stop: Some(StopMethod {
            method: template.stop.command.map(Method::Command),
            timeout_seconds: template.stop.timeout.0,
        }),
        install: Some(InstallSpec {
            image: template.install.image,
            entrypoint: template.install.entrypoint,
            script: template.install.script,
            timeout_seconds: template.install.timeout.0,
            root: template.install.root,
        }),
        config_files: template
            .config_files
            .iter()
            .zip(resolved.config_values)
            .map(|(file, set)| {
                let pairs: Vec<(&str, &str)> = set
                    .iter()
                    .map(|(key, value)| match value {
                        ConfigValue::Text(text) => (key.as_str(), text.as_str()),
                        ConfigValue::Boolean(_) => panic!("{key} is not text"),
                    })
                    .collect();
                properties(&file.path, &pairs)
            })
            .collect(),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "accepts the Minecraft EULA and downloads a server"]
async fn paper_installs_starts_answers_and_stops() {
    let mut rig = Rig::new("paper").await;
    let began = Instant::now();
    let server = rig.apply(&paper()).await;
    rig.accept(server, Action::Install(Default::default()))
        .await;
    rig.state(server, ServerState::Offline, 600).await;
    println!("installed after {:?}", began.elapsed());
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, ServerState::Running, 600).await;
    println!("ready after {:?}", began.elapsed());
    tokio::net::TcpStream::connect(("127.0.0.1", PORT))
        .await
        .expect("the game port");
    rig.input(server, "list").await;
    rig.line(server, "players online", 30).await;
    rig.wait("stats", 30, |rig| {
        rig.heartbeats
            .last()
            .is_some_and(|b| b.servers.iter().any(|s| s.cpu_percent > 0.0))
    })
    .await;
    println!("{:?}", rig.heartbeats.last());
    assert_eq!(
        rig.power(server, PowerAction::Stop).await,
        kurogane_proto::v1::CommandOutcome::Accepted
    );
    let status = rig.state(server, ServerState::Offline, 90).await;
    assert_eq!(status.exit_code, Some(0), "{status:?}");
    rig.pause(Duration::from_secs(1)).await;
    for line in rig.lines(server) {
        if ["Done (", "players online", "Stopping server", "Downloading"]
            .iter()
            .any(|wanted| line.text.contains(wanted))
        {
            println!("console {}: {}", line.seq, line.text);
        }
    }

    // Nobody plays on it, which is read from the real server's answer.
    let mut sleepy = paper();
    sleepy.sleep = Some(Sleep {
        after_seconds: 10,
        ip: "127.0.0.1".into(),
        port: PORT.into(),
    });
    rig.accept(server, Action::Apply(sleepy)).await;
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, ServerState::Running, 600).await;
    rig.wait("asleep", 120, |rig| {
        rig.status(server).is_some_and(|s| s.asleep)
    })
    .await;
    println!("asleep after {:?}", began.elapsed());
    rig.delete(server).await;
}
