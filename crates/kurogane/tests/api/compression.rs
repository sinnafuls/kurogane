//! What a browser gets over a real connection when it says which encodings it takes. `curl` is the
//! client: it decodes, and it fails on an answer that breaks off.

use std::{net::SocketAddr, process::Command};

use kurogane_db::PgPool;
use uuid::Uuid;

use crate::{filenode::World, socket, support::*};

const BROWSER: &str = "gzip, deflate, br, zstd";
/// More than the export reads at once, so that it is sent in several parts.
const ENTRIES: i64 = 2500;

struct Fetched {
    /// Why `curl` failed, if it did.
    error: Option<String>,
    status: u16,
    encoding: Option<String>,
    length: Option<usize>,
    /// Decoded.
    body: Vec<u8>,
}

async fn fetch(address: SocketAddr, path: &str, token: &str, accept: Option<&str>) -> Fetched {
    let url = format!("http://{address}{path}");
    let cookie = format!("cookie: {COOKIE}={token}");
    let accept = accept.map(|encodings| format!("accept-encoding: {encodings}"));
    // The panel answers on this runtime, which waiting for `curl` must not hold up.
    tokio::task::spawn_blocking(move || {
        let into = tempfile::tempdir().expect("a directory");
        let (head, body) = (into.path().join("head"), into.path().join("body"));
        let mut curl = Command::new("curl");
        curl.args(["-sS", "--max-time", "30", "-H", &cookie, "-D"])
            .arg(&head)
            .arg("-o")
            .arg(&body);
        if let Some(accept) = &accept {
            curl.args(["--compressed", "-H", accept]);
        }
        let done = curl.arg(&url).output().expect("curl is installed");
        let head = std::fs::read_to_string(head)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let header = |name: &str| {
            head.lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix(": "))
                .map(|value| value.trim().to_owned())
        };
        Fetched {
            error: (!done.status.success()).then(|| {
                let message = String::from_utf8_lossy(&done.stderr);
                format!("{}: {}", done.status, message.trim())
            }),
            status: head
                .split_whitespace()
                .nth(1)
                .and_then(|status| status.parse().ok())
                .unwrap_or_default(),
            encoding: header("content-encoding"),
            length: header("content-length").and_then(|length| length.parse().ok()),
            body: std::fs::read(body).unwrap_or_default(),
        }
    })
    .await
    .expect("curl")
}

/// The answer without compression, which everything else is compared with.
async fn plain(address: SocketAddr, path: &str, token: &str) -> Vec<u8> {
    let got = fetch(address, path, token, None).await;
    assert_eq!(got.error, None, "{path}");
    assert_eq!(got.status, 200, "{path}");
    assert_eq!(got.encoding, None, "{path}");
    got.body
}

/// What is wrong with the same answer for each way of asking for it compressed.
async fn differences(address: SocketAddr, path: &str, token: &str, plain: &[u8]) -> Vec<String> {
    let mut wrong = Vec::new();
    for accept in ["gzip", "br", BROWSER] {
        let got = fetch(address, path, token, Some(accept)).await;
        let what = format!("{path} with {accept:?} ({:?})", got.encoding);
        if let Some(error) = got.error {
            wrong.push(format!("{what}: {error}; {} bytes came", got.body.len()));
        } else if got.status != 200 {
            wrong.push(format!("{what}: {}", got.status));
        } else if got.body != plain {
            wrong.push(format!(
                "{what}: {} bytes, {} without compression",
                got.body.len(),
                plain.len()
            ));
        }
    }
    wrong
}

/// Entries written straight into the log, of a key or of a server.
async fn entries(pool: &PgPool, server: Option<Uuid>) {
    let (first, category, area) = match server {
        Some(_) => (100_000, "server", Some("power")),
        None => (0, "key", None),
    };
    sqlx::query(
        "INSERT INTO audit_log (id, category, area, action, actor_kind, target_kind, \
                                target_name, server_id) \
         SELECT lpad(to_hex($1 + n), 32, '0')::uuid, $2, $3, 'power.start', 'system', 'server', \
                'row-' || n || ';', $4 \
         FROM generate_series(1, $5::bigint) AS n",
    )
    .bind(first)
    .bind(category)
    .bind(area)
    .bind(server)
    .bind(ENTRIES)
    .execute(pool)
    .await
    .expect("insert entries");
}

/// The export of `path`, whole and the same however it is asked for, with entries and without.
async fn export_is_whole(address: SocketAddr, path: &str, token: &str) {
    let whole = plain(address, path, token).await;
    let text = String::from_utf8_lossy(&whole);
    let rows = text.matches(";\"").count();
    assert_eq!(rows, usize::try_from(ENTRIES).expect("fits"), "{path}");
    let mut wrong = differences(address, path, token, &whole).await;

    let none = format!("{path}?q=nothing-is-called-this");
    let header = plain(address, &none, token).await;
    assert_eq!(header.iter().filter(|byte| **byte == b'\n').count(), 1);
    wrong.extend(differences(address, &none, token, &header).await);

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_audit_export_is_whole_however_it_is_compressed(pool: PgPool) {
    let world = World::new(&pool).await;
    entries(&world.fleet.pool, None).await;
    let web = socket::listen(&world.fleet).await;

    export_is_whole(
        web.address,
        "/api/v1/admin/audit-log/export",
        &world.fleet.admin.token,
    )
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn the_activity_export_is_whole_however_it_is_compressed(pool: PgPool) {
    let world = World::new(&pool).await;
    entries(&world.fleet.pool, Some(world.server)).await;
    let web = socket::listen(&world.fleet).await;

    export_is_whole(
        web.address,
        &world.at("/activity/export"),
        &world.owner.token,
    )
    .await;
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_large_list_is_the_same_however_it_is_compressed(pool: PgPool) {
    let world = World::new(&pool).await;
    entries(&world.fleet.pool, None).await;
    let web = socket::listen(&world.fleet).await;
    let path = "/api/v1/admin/audit-log?category=key&limit=100";
    let token = &world.fleet.admin.token;

    let whole = plain(web.address, path, token).await;
    assert!(whole.len() > 10_000, "{} bytes", whole.len());
    // The list is compressed, which shows that the panel was asked for it.
    for (accept, encoding) in [("gzip", "gzip"), ("br", "br")] {
        let got = fetch(web.address, path, token, Some(accept)).await;
        assert_eq!(got.encoding.as_deref(), Some(encoding));
    }
    let wrong = differences(web.address, path, token, &whole).await;

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_download_keeps_its_bytes_and_its_length(pool: PgPool) {
    let world = World::new(&pool).await;
    let file = "a line that would compress well\n".repeat(32 * 1024);
    world.node.put("a.txt", file.clone());
    let web = socket::listen(&world.fleet).await;
    let path = world.content("/a.txt");
    let token = &world.owner.token;

    for accept in [None, Some("gzip"), Some("br"), Some(BROWSER)] {
        let got = fetch(web.address, &path, token, accept).await;
        assert_eq!(got.error, None, "{accept:?}");
        assert_eq!(got.status, 200, "{accept:?}");
        assert_eq!(got.encoding, None, "{accept:?}");
        assert_eq!(got.length, Some(file.len()), "{accept:?}");
        assert!(got.body == file.as_bytes(), "other bytes with {accept:?}");
    }
}
