use std::{net::IpAddr, time::Duration};

use tokio::{io::AsyncWriteExt as _, net::TcpListener, time::Instant};

use super::{
    Fields, Rate, bad, empty_for, framed, json_packet, may_wake, packet, players, put_varint, valid,
};

fn ip(text: &str) -> IpAddr {
    text.parse().expect("address")
}

fn allowed(files: &[(&str, &str)], name: &str) -> bool {
    let read = |path: &str| match files.iter().find(|(p, _)| *p == path) {
        Some((_, "unreadable")) => Err(()),
        found => Ok(found.map(|(_, content)| content.as_bytes().to_vec())),
    };
    may_wake(&read, name, ip("192.0.2.1"))
}

#[test]
fn the_games_lists_say_who_wakes_it() {
    let on = ("server.properties", "#x\nwhite-list = TRUE\n");
    let list = ("whitelist.json", r#"[{"uuid":"x","name":"Alex"}]"#);
    let banned = ("banned-players.json", r#"[{"name":"Alex","reason":"x"}]"#);
    let address = ("banned-ips.json", r#"[{"ip":"192.0.2.1"}]"#);
    let broken = ("banned-ips.json", "{");
    assert!(allowed(&[], "anyone"));
    assert!(allowed(&[on, list], "alex"));
    assert!(!allowed(&[on, list], "Steve"));
    assert!(!allowed(&[on], "Alex"));
    assert!(!allowed(&[banned], "aLEX"));
    assert!(allowed(&[banned], "Steve"));
    assert!(!allowed(&[address], "Steve"));
    // What cannot be read stops everyone only while the whitelist is on.
    assert!(allowed(&[broken], "Alex"));
    assert!(!allowed(&[on, list, broken], "Alex"));
    assert!(!allowed(&[on, ("whitelist.json", "unreadable")], "Alex"));
    assert!(!allowed(
        &[("server.properties", "unreadable"), list],
        "Alex"
    ));
}

#[test]
fn names_are_those_players_can_have() {
    for name in ["a", "Alex_1", "sixteen_letters_", ".Alex", "*Alex"] {
        assert!(valid(name), "{name}");
    }
    for name in [
        "",
        ".",
        "..Alex",
        "Al ex",
        "seventeen_letters",
        "Aléx",
        "a\0",
    ] {
        assert!(!valid(name), "{name}");
    }
}

#[test]
fn an_address_is_answered_ten_times_a_minute() {
    let mut rate = Rate::default();
    let began = Instant::now();
    for _ in 0..10 {
        assert!(rate.allow(ip("192.0.2.1"), began));
    }
    assert!(!rate.allow(ip("192.0.2.1"), began));
    assert!(rate.allow(ip("192.0.2.2"), began));
    assert!(rate.allow(ip("192.0.2.1"), began + Duration::from_secs(60)));
}

#[tokio::test]
async fn packets_are_bounded() {
    let read = |bytes: Vec<u8>| async move { packet(&mut bytes.as_slice(), 8).await };
    assert_eq!(read(framed(b"12345678")).await.expect("read"), b"12345678");
    for bytes in [framed(b"123456789"), vec![0], vec![5, 1], vec![0xff; 6]] {
        assert!(read(bytes).await.is_err());
    }
    let mut minus = Vec::new();
    put_varint(&mut minus, -1);
    assert_eq!(minus.len(), 5);
    assert_eq!(Fields(&minus).varint().expect("varint"), -1);
    assert!(Fields(&[9, 1]).bytes().is_err());
}

#[tokio::test]
async fn the_game_is_asked_how_many_play() {
    for (answer, wanted) in [
        (
            serde_json::json!({"players": {"online": 3, "max": 20}}),
            Some(3),
        ),
        (serde_json::json!({"description": "no players"}), None),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
        let port = listener.local_addr().expect("address").port();
        let game = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let hello = packet(&mut stream, 512).await.expect("handshake");
            assert_eq!(hello.last(), Some(&1));
            assert_eq!(packet(&mut stream, 512).await.expect("request"), [0]);
            stream
                .write_all(&json_packet(&answer))
                .await
                .expect("answer");
        });
        assert_eq!(players(ip("127.0.0.1"), port).await.ok(), wanted);
        game.await.expect("game");
    }
}

#[tokio::test(start_paused = true)]
async fn a_game_that_does_not_answer_counts_as_in_use() {
    let mut since = None;
    assert_eq!(empty_for(&mut since, Some(Ok(0))), Some(Duration::ZERO));
    tokio::time::advance(Duration::from_secs(60)).await;
    assert_eq!(
        empty_for(&mut since, Some(Ok(0))),
        Some(Duration::from_secs(60))
    );
    // No address, or too late, and then an answer that could not be read.
    for silence in [None, Some(Err(bad()))] {
        assert_eq!(empty_for(&mut since, silence), None);
        // The time it was empty before does not count again.
        assert_eq!(empty_for(&mut since, Some(Ok(0))), Some(Duration::ZERO));
    }
}
