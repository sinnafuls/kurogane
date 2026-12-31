//! Asking a running game in its container, at one of the server's own ports.

// The fake panel is shared with the other tests, which use more of it.
#[allow(dead_code)]
mod support;

use kurogane_proto::v1::{
    GameProtocol, GameQuery, PortAnswer, PortRequest, PowerAction, PrivateNetwork, panel_message,
    port_request::Ask,
};
use support::*;
use uuid::Uuid;

const PORT: u32 = 25640;

/// A "game" of a few lines that answers a server list.
const GAME: &str = r#"set -e
cd /mnt/server
cat > game.pl <<'GAME'
use IO::Socket::INET;
$| = 1;
my $listener = IO::Socket::INET->new(LocalPort => $ARGV[0], Listen => 8, ReuseAddr => 1)
    or die "cannot listen: $!";
my $child = fork;
if (!$child) {
    while (my $client = $listener->accept) {
        my $asked = '';
        while (sysread($client, $asked, 512, length $asked)) { last if $asked =~ /\x01\x00$/ }
        my $json = qq({"players":{"max":20,"online":4}});
        my $packet = "\x00" . chr(length $json) . $json;
        print $client chr(length $packet) . $packet;
        close $client;
    }
    exit;
}
print "READY\n";
while (my $line = <STDIN>) { last if $line =~ /^stop/ }
kill 'KILL', $child;
GAME
"#;

async fn ask(rig: &mut Rig, server: Uuid, port: u32, protocol: GameProtocol) -> PortAnswer {
    let id = new_id().to_string();
    rig.send(panel_message::Message::Port(PortRequest {
        id: id.clone(),
        server_id: server.to_string(),
        port,
        ask: Some(Ask::Query(GameQuery {
            protocol: protocol.into(),
        })),
    }));
    let key = id.clone();
    rig.wait("an answer", 15, |rig| rig.port_answers.contains_key(&key))
        .await;
    rig.port_answers.remove(&id).expect("an answer")
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_running_server_is_asked_and_only_at_its_own_ports() {
    let mut rig = Rig::new("query").await;
    let mut game = spec("unused");
    game.startup = format!("perl game.pl {PORT}");
    game.ports = vec![port(PORT)];
    game.install.as_mut().expect("install").script = GAME.into();
    let server = rig.running(&game).await;

    let answer = ask(&mut rig, server, PORT, GameProtocol::Java).await;
    assert_eq!(answer.error, "", "{}", rig.log());
    let status = answer.status.expect("a status");
    assert_eq!((status.online, status.max), (4, 20));

    let not_one = "That is not one of the server's ports.";
    for (at, protocol) in [
        (PORT + 1, GameProtocol::Java),
        // Its port, but TCP.
        (PORT, GameProtocol::Source),
    ] {
        let answer = ask(&mut rig, server, at, protocol).await;
        assert_eq!(answer.error, not_one, "{at} {protocol:?}");
    }
    let answer = ask(&mut rig, new_id(), PORT, GameProtocol::Java).await;
    assert_eq!(answer.error, "The node cannot look at this server now.");

    rig.power(server, PowerAction::Stop).await;
    rig.state(server, kurogane_proto::v1::ServerState::Offline, 60)
        .await;
    let answer = ask(&mut rig, server, PORT, GameProtocol::Java).await;
    assert_eq!(answer.error, "The server is not running.");
}

/// The daemon asks at the game network's address: from a private network's bridge nothing
/// reaches the host, so an answer cannot have come over that.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_in_a_private_network_is_still_asked_on_the_game_network() {
    // A port of its own: the other test runs at the same time.
    const PORT: u32 = 25641;
    let mut rig = Rig::new("querypn").await;
    let mut game = spec("unused");
    game.startup = format!("perl game.pl {PORT}");
    game.ports = vec![port(PORT)];
    game.install.as_mut().expect("install").script = GAME.into();
    game.private_network = Some(PrivateNetwork {
        network_id: new_id().to_string(),
        alias: "game".into(),
    });
    let server = rig.running(&game).await;
    rig.wait("the network", 30, |rig| {
        rig.status(server)
            .and_then(|status| status.private_network.as_ref())
            .is_some_and(|private| private.applied)
    })
    .await;

    // More than once, since which of two addresses came first would be chance.
    for _ in 0..5 {
        let answer = ask(&mut rig, server, PORT, GameProtocol::Java).await;
        assert_eq!(answer.error, "", "{}", rig.log());
        assert_eq!(answer.status.expect("a status").online, 4);
    }
}
