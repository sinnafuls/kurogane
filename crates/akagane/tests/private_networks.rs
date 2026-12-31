//! Private networks against the real Docker engine. Needs root and Docker:
//! `cargo test -p akagane --test private_networks`.

// The fake panel is shared with the other tests, which use more of it.
#[allow(dead_code)]
mod support;

use std::{io::Write as _, net::Ipv4Addr, time::Duration};

use kurogane_proto::v1::{
    Install, PowerAction, PrivateNetwork, ServerSpec, ServerState as S, command::Action,
};
use support::*;
use uuid::Uuid;

/// Listened on inside the servers, and published nowhere.
const PORT: u16 = 7000;

fn member(network: Uuid, alias: &str) -> ServerSpec {
    ServerSpec {
        private_network: Some(PrivateNetwork {
            network_id: network.to_string(),
            alias: alias.into(),
        }),
        ..spec("echo")
    }
}

fn network_name(rig: &Rig, network: Uuid) -> String {
    format!("{}-pn-{}", rig.namespace, network.simple())
}

async fn applied(rig: &mut Rig, server: Uuid) {
    rig.wait("the server to be on its network", 30, |rig| {
        rig.status(server)
            .and_then(|status| status.private_network.as_ref())
            .is_some_and(|private| private.applied)
    })
    .await;
}

/// The names of the Docker networks the server's container is on.
fn networks(rig: &Rig, server: Uuid) -> Vec<String> {
    let found = rig.inspect(&rig.container(server));
    let networks = found["NetworkSettings"]["Networks"].as_object();
    networks.expect("networks").keys().cloned().collect()
}

fn address(rig: &Rig, server: Uuid, network: &str) -> String {
    let found = rig.inspect(&rig.container(server));
    let at = &found["NetworkSettings"]["Networks"][network]["IPAddress"];
    at.as_str().expect("an address").to_owned()
}

async fn until(rig: &mut Rig, what: &str, done: impl Fn(&Rig) -> bool) {
    for _ in 0..150 {
        if done(rig) {
            return;
        }
        rig.pause(Duration::from_millis(200)).await;
    }
    panic!("waited too long for {what}: {}", rig.log());
}

/// What the server prints for `command`, on one line.
async fn output(rig: &mut Rig, server: Uuid, command: &str) -> String {
    let tag = format!("{}=", &new_id().simple().to_string()[..12]);
    rig.input(
        server,
        &format!("echo \"{tag}$({command} | tr '\\n' ' ')\""),
    )
    .await;
    let found = |rig: &Rig| {
        rig.lines(server)
            .iter()
            .find_map(|line| line.text.strip_prefix(&tag).map(str::to_owned))
    };
    rig.wait("the output", 20, |rig| found(rig).is_some()).await;
    found(rig).expect("output").trim().to_owned()
}

/// What `host` says to `from` at `port`. Empty when it is not reached.
async fn heard(rig: &mut Rig, from: Uuid, host: &str, port: u16) -> String {
    let command = format!("timeout 3 bash -c 'cat </dev/tcp/{host}/{port}' 2>/dev/null");
    output(rig, from, &command).await
}

/// Listens in the server, saying its name to whoever connects.
async fn listen(rig: &mut Rig, server: Uuid, name: &str) {
    let script = format!(
        "perl -MIO::Socket::INET -e '$| = 1; $s = IO::Socket::INET->new(LocalPort => {PORT}, \
         Listen => 8, ReuseAddr => 1) or die; print \"LISTENING\\n\"; while ($c = $s->accept) \
         {{ print $c \"I am {name}\\n\"; close $c }}' &"
    );
    rig.input(server, &script).await;
    rig.line(server, "LISTENING", 10).await;
}

fn rules(chain: &str, network: &str) -> usize {
    let listing = run("iptables", &["-w", "-S", chain]);
    let ours = format!("akagane:{network}");
    listing.lines().filter(|rule| rule.contains(&ours)).count()
}

#[tokio::test(flavor = "multi_thread")]
async fn two_servers_in_one_network_reach_each_other_and_nothing_else() {
    let mut rig = Rig::new("pn").await;
    let network = new_id();
    let name = network_name(&rig, network);
    let game = rig.namespace.clone();

    // One starts in the network, one joins it while it runs, and one stays out.
    let alpha = rig.running(&member(network, "alpha")).await;
    let beta = rig.running(&spec("echo")).await;
    let outsider = rig.running(&spec("echo")).await;
    rig.accept(beta, Action::Apply(member(network, "beta")))
        .await;
    applied(&mut rig, alpha).await;
    applied(&mut rig, beta).await;
    assert!(networks(&rig, beta).contains(&name) && networks(&rig, beta).contains(&game));
    assert_eq!(networks(&rig, outsider), std::slice::from_ref(&game));
    for (server, who) in [(alpha, "alpha"), (beta, "beta"), (outsider, "outsider")] {
        listen(&mut rig, server, who).await;
    }

    assert_eq!(heard(&mut rig, alpha, "beta", PORT).await, "I am beta");
    assert_eq!(heard(&mut rig, beta, "alpha", PORT).await, "I am alpha");

    let private = address(&rig, alpha, &name);
    let shared = address(&rig, alpha, &game);
    for at in ["alpha", &private, &shared] {
        assert_eq!(heard(&mut rig, outsider, at, PORT).await, "", "{at}");
    }
    // Nor do the members reach anyone over the game network, each other included.
    for other in [outsider, beta] {
        let at = address(&rig, other, &game);
        assert_eq!(heard(&mut rig, alpha, &at, PORT).await, "", "{at}");
    }

    // The network has no way out, and the server's own way out is as before.
    let found: serde_json::Value =
        serde_json::from_str(&run("docker", &["network", "inspect", &name])).expect("json");
    assert_eq!(found[0]["Internal"], true);
    let gateway =
        rig.inspect(&rig.container(alpha))["NetworkSettings"]["Networks"][&game]["Gateway"]
            .as_str()
            .expect("gateway")
            .to_owned();
    let default = output(&mut rig, alpha, "ip route show default").await;
    assert!(
        default.starts_with(&format!("default via {gateway} "))
            && default.matches("default").count() == 1,
        "{default}"
    );

    // Nothing on the host is reached through it.
    let host = std::net::TcpListener::bind("0.0.0.0:0").expect("listen");
    let port = host.local_addr().expect("address").port();
    std::thread::spawn(move || {
        for connection in host.incoming().flatten() {
            let _ = { connection }.write_all(b"I am the host\n");
        }
    });
    let subnet = found[0]["IPAM"]["Config"][0]["Subnet"]
        .as_str()
        .expect("subnet");
    let first: Ipv4Addr = subnet.split('/').next().expect("base").parse().expect("ip");
    let bridge = Ipv4Addr::from(u32::from(first) + 1).to_string();
    // The listener is there: the game network's side of the host answers, as it always has.
    assert_eq!(
        heard(&mut rig, alpha, &gateway, port).await,
        "I am the host"
    );
    assert_eq!(heard(&mut rig, alpha, &bridge, port).await, "");

    assert_eq!(rules("DOCKER-USER", &name), 1);
    assert_eq!(rules("INPUT", &name), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn membership_is_kept_and_put_right_and_leaving_takes_effect() {
    let mut rig = Rig::new("pnkeep").await;
    let network = new_id();
    let name = network_name(&rig, network);
    let alpha = rig.running(&member(network, "alpha")).await;
    let beta = rig.running(&member(network, "beta")).await;
    applied(&mut rig, alpha).await;
    applied(&mut rig, beta).await;
    listen(&mut rig, beta, "beta").await;

    // Removed by hand while the daemon is down, and put right when it starts.
    rig.stop_daemon();
    run(
        "docker",
        &["network", "disconnect", &name, &rig.container(alpha)],
    );
    rig.start_daemon().await;
    until(&mut rig, "the server to be put back", |rig| {
        networks(rig, alpha).contains(&name)
    })
    .await;
    assert_eq!(heard(&mut rig, alpha, "beta", PORT).await, "I am beta");

    // And while it runs.
    run(
        "docker",
        &["network", "disconnect", &name, &rig.container(alpha)],
    );
    until(&mut rig, "the server to be put back", |rig| {
        networks(rig, alpha).contains(&name)
    })
    .await;
    assert_eq!(heard(&mut rig, alpha, "beta", PORT).await, "I am beta");

    // Leaving takes effect on the running server.
    rig.accept(beta, Action::Apply(spec("echo"))).await;
    until(&mut rig, "the server to leave", |rig| {
        !networks(rig, beta).contains(&name)
    })
    .await;
    assert!(rig.status(beta).expect("status").private_network.is_none());
    assert_eq!(heard(&mut rig, alpha, "beta", PORT).await, "");

    // Nor does it come back with a new container.
    rig.power(beta, PowerAction::Restart).await;
    rig.wait("restart", 60, |rig| {
        rig.states(beta)
            .ends_with(&[S::Stopping, S::Offline, S::Starting, S::Running])
    })
    .await;
    assert_eq!(networks(&rig, beta), [rig.namespace.clone()]);

    // A network that no server is in any more is removed, with its rules.
    rig.accept(alpha, Action::Apply(spec("echo"))).await;
    until(&mut rig, "the network to be removed", |_| {
        !run("docker", &["network", "ls", "--format", "{{.Name}}"])
            .lines()
            .any(|line| line == name)
    })
    .await;
    until(&mut rig, "its rules to be removed", |_| {
        rules("DOCKER-USER", &name) + rules("INPUT", &name) == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_install_container_joins_no_private_network() {
    let mut rig = Rig::new("pninstall").await;
    let network = new_id();
    let mut wanted = member(network, "alpha");
    let install = wanted.install.as_mut().expect("install");
    install.script = "sleep 8\n".to_owned() + INSTALL;
    let server = rig.apply(&wanted).await;
    applied(&mut rig, server).await;
    rig.accept(server, Action::Install(Install {})).await;
    rig.wait("install container", 60, |rig| !rig.containers().is_empty())
        .await;
    // Longer than between two looks at a member's containers, so that one falls in the install.
    rig.pause(Duration::from_secs(6)).await;
    let found = rig.inspect(&format!("{}-install", rig.container(server)));
    let on = found["NetworkSettings"]["Networks"].as_object();
    let on: Vec<&String> = on.expect("networks").keys().collect();
    assert_eq!(on, [&rig.namespace]);
    rig.state(server, S::Offline, 120).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_network_the_daemon_did_not_make_is_never_used() {
    let mut rig = Rig::new("pnforeign").await;
    let network = new_id();
    let name = network_name(&rig, network);
    run("docker", &["network", "create", &name]);
    let server = rig.installed(&member(network, "alpha")).await;
    rig.power(server, PowerAction::Start).await;
    rig.wait("the reason", 60, |rig| {
        rig.status(server).is_some_and(|s| {
            s.problem.contains("not made by this daemon") && s.state() != S::Starting
        })
    })
    .await;
    let status = rig.status(server).expect("status").clone();
    assert!(
        status
            .private_network
            .is_some_and(|private| !private.applied)
    );
    assert!(rig.containers().is_empty(), "it was started anyway");
    // And it is still there.
    run("docker", &["network", "rm", &name]);
}
