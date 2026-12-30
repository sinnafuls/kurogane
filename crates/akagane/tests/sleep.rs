//! Sleeping when empty, with a game of a few lines that answers the server list.

// The fake panel is shared with the other tests, which use more of it.
#[allow(dead_code)]
mod support;

use std::{path::Path, time::Duration};

use kurogane_proto::v1::{Install, PowerAction, ServerSpec, ServerState, Sleep, command::Action};
use support::*;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use uuid::Uuid;

const PORT: u16 = 25620;

/// The "game": it says as many play as the file `players` says.
const GAME: &str = r#"set -e
cd /mnt/server
if [ -f hold ]; then sleep 8; fi
[ -f players ] || echo 1 > players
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
        open my $file, '<', 'players';
        my $online = <$file>;
        chomp $online;
        my $json = qq({"players":{"max":20,"online":$online}});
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

fn game() -> ServerSpec {
    let mut game = spec("unused");
    game.startup = format!("perl game.pl {PORT}");
    game.ports = vec![port(PORT.into())];
    game.install.as_mut().expect("install").script = GAME.into();
    game.sleep = Some(Sleep {
        after_seconds: 3,
        ip: "127.0.0.1".into(),
        port: PORT.into(),
    });
    game
}

fn framed(packet: &[u8]) -> Vec<u8> {
    let mut framed = vec![u8::try_from(packet.len()).expect("a short packet")];
    assert!(packet.len() < 128);
    framed.extend(packet);
    framed
}

fn handshake(next: u8) -> Vec<u8> {
    let mut hello = vec![0x00, 47, 9];
    hello.extend(b"localhost");
    hello.extend(PORT.to_be_bytes());
    hello.push(next);
    framed(&hello)
}

/// What the listener answers to `sent` until it closes. Empty when it just drops it.
async fn exchange(sent: &[u8]) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", PORT))
        .await
        .expect("the daemon listens");
    let _ = stream.write_all(sent).await;
    let mut answer = Vec::new();
    // A dropped connection may be reset.
    let read = stream.read_to_end(&mut answer);
    let _ = timeout(Duration::from_secs(10), read)
        .await
        .expect("closed in time");
    String::from_utf8_lossy(&answer).into_owned()
}

async fn status() -> String {
    let mut asked = handshake(1);
    asked.extend(framed(&[0x00]));
    asked.extend(framed(&[0x01, 1, 2, 3, 4, 5, 6, 7, 8]));
    exchange(&asked).await
}

async fn join(name: &str) -> String {
    let mut asked = handshake(2);
    let mut start = vec![0x00, u8::try_from(name.len()).expect("short")];
    start.extend(name.as_bytes());
    asked.extend(framed(&start));
    exchange(&asked).await
}

async fn asleep(rig: &mut Rig, server: Uuid) {
    rig.wait("asleep", 60, |rig| {
        rig.status(server).is_some_and(|s| s.asleep)
    })
    .await;
    assert_eq!(
        rig.status(server).expect("status").state(),
        ServerState::Offline
    );
}

/// Waits until the daemon listens, which it does a moment after it says it sleeps.
async fn listening(rig: &mut Rig) {
    for _ in 0..150 {
        if TcpListener::bind(("127.0.0.1", PORT)).await.is_err() {
            return;
        }
        rig.pause(Duration::from_millis(100)).await;
    }
    panic!("nothing listens\n{}", rig.log());
}

fn put(directory: &Path, name: &str, content: &str) {
    std::fs::write(directory.join(name), content).expect("write");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_server_sleeps_and_joining_wakes_it() {
    let mut rig = Rig::new("sleep").await;
    let server = rig.installed(&game()).await;
    let files = rig.server_dir(server);
    put(
        &files,
        "server.properties",
        "white-list=true\nmax-players=7\n",
    );
    put(
        &files,
        "whitelist.json",
        r#"[{"name":"Alex"},{"name":"Bob"}]"#,
    );
    put(&files, "banned-players.json", r#"[{"name":"Bob"}]"#);
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, ServerState::Running, 60).await;

    // Somebody plays.
    rig.pause(Duration::from_secs(10)).await;
    let status_now = rig.status(server).expect("status");
    assert_eq!(status_now.state(), ServerState::Running, "{}", rig.log());
    put(&files, "players", "0\n");
    asleep(&mut rig, server).await;
    listening(&mut rig).await;

    // Asking for the list, rubbish and those who may not do not wake it.
    let listed = status().await;
    for wanted in ["\"online\":0", "\"max\":7", "\"protocol\":47", "asleep"] {
        assert!(listed.contains(wanted), "{listed:?}");
    }
    assert!(listed.ends_with("\u{1}\u{1}\u{2}\u{3}\u{4}\u{5}\u{6}\u{7}\u{8}"));
    assert_eq!(exchange(&[0xff; 16]).await, "");
    // A packet that says it is 200 MiB long.
    assert_eq!(exchange(&[0x80, 0x80, 0x80, 0x64]).await, "");
    for name in ["Bob", "Steve", "Al ex"] {
        assert!(join(name).await.contains("cannot wake"), "{name}");
    }
    assert!(exchange(&[0xfe, 0x01]).await.starts_with('\u{fffd}'));
    rig.pause(Duration::from_secs(1)).await;
    assert!(rig.status(server).expect("status").asleep);

    // A restart of the daemon keeps it asleep. Then it answers ten times a minute.
    rig.stop_daemon();
    rig.start_daemon().await;
    let hello = rig.hellos.last().expect("hello");
    assert!(hello.servers[0].asleep, "{:?}", hello.servers);
    listening(&mut rig).await;
    // `listening` does not connect, so all ten are left.
    for _ in 0..10 {
        assert!(status().await.contains("asleep"));
    }
    assert_eq!(status().await, "");

    // A port that is taken is said, and tried again.
    rig.stop_daemon();
    let taken = TcpListener::bind(("127.0.0.1", PORT)).await.expect("free");
    rig.start_daemon().await;
    rig.line(server, "Cannot listen", 15).await;
    drop(taken);
    rig.pause(Duration::from_secs(6)).await;
    assert!(status().await.contains("asleep"), "{}", rig.log());

    // While an install holds it, one who joins is told to try later.
    put(&files, "hold", "");
    rig.accept(server, Action::Install(Install {})).await;
    rig.state(server, ServerState::Installing, 30).await;
    listening(&mut rig).await;
    assert!(join("alex").await.contains("Try again later"));
    rig.state(server, ServerState::Offline, 60).await;
    asleep(&mut rig, server).await;
    std::fs::remove_file(files.join("hold")).expect("remove");
    listening(&mut rig).await;

    // Joining wakes it, and Docker gets the port back.
    put(&files, "players", "1\n");
    let told = join("alex").await;
    assert!(told.contains("is starting"), "{told:?}");
    let woken = rig.state(server, ServerState::Running, 60).await;
    assert!(!woken.asleep);

    // It sleeps again, and a stop makes it plainly offline.
    put(&files, "players", "0\n");
    asleep(&mut rig, server).await;
    listening(&mut rig).await;
    assert_eq!(
        rig.power(server, PowerAction::Stop).await,
        kurogane_proto::v1::CommandOutcome::Accepted
    );
    rig.wait("awake", 10, |rig| {
        rig.status(server).is_some_and(|s| !s.asleep)
    })
    .await;
    drop(TcpListener::bind(("127.0.0.1", PORT)).await.expect("free"));

    // A start wakes it too, and turning sleep off while it sleeps ends the listening.
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, ServerState::Running, 60).await;
    asleep(&mut rig, server).await;
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, ServerState::Running, 60).await;
    asleep(&mut rig, server).await;
    listening(&mut rig).await;
    let mut never = game();
    never.sleep = None;
    rig.accept(server, Action::Apply(never)).await;
    rig.wait("awake", 10, |rig| {
        rig.status(server).is_some_and(|s| !s.asleep)
    })
    .await;
    rig.pause(Duration::from_millis(500)).await;
    drop(TcpListener::bind(("127.0.0.1", PORT)).await.expect("free"));

    // And turning it on again for a running one takes effect at once.
    rig.accept(server, Action::Power(PowerAction::Start.into()))
        .await;
    rig.state(server, ServerState::Running, 60).await;
    rig.accept(server, Action::Apply(game())).await;
    asleep(&mut rig, server).await;
    listening(&mut rig).await;
    rig.delete(server).await;
    drop(TcpListener::bind(("127.0.0.1", PORT)).await.expect("free"));
}
