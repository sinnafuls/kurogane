//! SQL export and import, from `docs/api/more-tools.md`.
//!
//! The tests with `mysql` in their names need real servers, as `databases.rs` says. The round
//! trip also needs their dump tools: `KUROGANE_TEST_MARIADB_DUMP` and `KUROGANE_TEST_MYSQL_DUMP`
//! hold the command that runs one where its server is, such as `docker exec <name> mariadb-dump`.

use axum::{
    body::{Body, Bytes},
    http::{Method, StatusCode},
};
use futures_util::stream;
use http_body_util::BodyExt as _;
use kurogane_db::PgPool;
use sqlx::{AssertSqlSafe, Connection, mysql::MySqlConnection};
use uuid::Uuid;

use crate::{databases::*, support::*};

fn import_call(world: &World, made: &Made) -> Call {
    let path = format!("/api/v1{}/import", made.path);
    Call::new(Method::POST, &path)
        .origin(ORIGIN)
        .session(&world.fleet.admin.token)
        .header("content-type", "application/sql")
}

async fn import(world: &World, made: &Made, file: &str) -> Reply {
    let call = import_call(world, made).body(file.as_bytes().to_vec());
    world.fleet.panel.send(call).await
}

async fn export(world: &World, made: &Made) -> String {
    let path = format!("/api/v1{}/export", made.path);
    let call = Call::get(&path).session(&world.fleet.admin.token);
    let reply = world.fleet.panel.send(call).await;
    assert_eq!(reply.status, 200, "{reply:?}");
    String::from_utf8(reply.body.to_vec()).expect("text")
}

async fn run(user: &mut MySqlConnection, statement: &str) {
    sqlx::raw_sql(AssertSqlSafe(statement.to_owned()))
        .execute(user)
        .await
        .unwrap_or_else(|error| panic!("{statement}: {error}"));
}

/// A dump by the server's own tool, without the user who made things.
fn dump(engine: Engine, made: &Made) -> String {
    let variable = engine.dump_variable();
    let command = std::env::var(variable).unwrap_or_else(|_| {
        panic!("{variable} is not set: the command that runs the server's dump tool")
    });
    let mut words = command.split_whitespace();
    let out = std::process::Command::new(words.next().expect("a command"))
        .args(words)
        .args([
            "-h127.0.0.1",
            "--single-transaction",
            "--no-tablespaces",
            "--routines",
            "--events",
            "--triggers",
            "--hex-blob",
            "--skip-comments",
        ])
        .arg(format!("-u{}", made.user))
        .arg(format!("-p{}", made.password))
        .arg(&made.name)
        .output()
        .expect("the dump tool runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("text");
    text.replace(&format!("DEFINER=`{}`@`%`", made.user), "")
}

fn assert_same(one: &str, other: &str, what: &str) {
    if one == other {
        return;
    }
    let line = one
        .lines()
        .zip(other.lines())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| one.lines().count().min(other.lines().count()));
    let at = |text: &str| -> String {
        text.lines()
            .nth(line)
            .unwrap_or("(its end)")
            .chars()
            .take(600)
            .collect()
    };
    panic!("{what}, line {line}:\n{}\n{}", at(one), at(other));
}

/// Removes an engine's databases and then its host, or the panel would choose it for the next.
async fn remove(world: &World, host: Uuid, databases: &[Made]) {
    for made in databases {
        assert_eq!(world.delete(made).await.status, 204);
    }
    world.no_rows_left().await;
    let path = format!("/admin/database-hosts/{host}");
    let admin = &world.fleet.admin;
    let reply = world
        .fleet
        .request(Method::DELETE, &path, Some(admin), None)
        .await;
    assert_eq!(reply.status, 204, "{reply:?}");
}

const SCHEMA: &[&str] = &[
    "SET SESSION sql_mode = ''",
    "CREATE TABLE parent (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(200), note TEXT NULL)",
    "CREATE TABLE a_child (id INT PRIMARY KEY, parent_id INT, n INT, \
     FOREIGN KEY (parent_id) REFERENCES parent (id))",
    "CREATE TABLE `od``d ta'ble` (`ü col` INT PRIMARY KEY, `select` INT)",
    "CREATE TABLE kinds (id INT PRIMARY KEY, b BINARY(4), vb VARBINARY(16), bl BLOB, \
     bits BIT(12), g GEOMETRY NULL, p POINT NULL, d DATE, dt DATETIME(6), \
     ts TIMESTAMP(3) NULL, t TIME, y YEAR, f FLOAT, db DOUBLE, num DECIMAL(30,10), \
     e ENUM('a','b''c'), s SET('x','y'), j JSON, gen INT AS (id * 2) VIRTUAL, \
     kept INT AS (id * 3) STORED, made TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP)",
    "INSERT INTO parent VALUES (1, 'it''s \\\\ \"q\" ;; -- # /* 中😀 \\0 \\n \\r \\Z end', NULL), \
     (2, '', 'DELIMITER $$\\nUSE x;')",
    "INSERT INTO a_child VALUES (1, 2, 5), (2, 1, NULL)",
    "INSERT INTO `od``d ta'ble` VALUES (7, 8)",
    "INSERT INTO kinds (id, b, vb, bl, bits, g, p, d, dt, ts, t, y, f, db, num, e, s, j) VALUES \
     (1, X'00ff2700', X'', X'5c270a003b', b'101000000001', \
      ST_GeomFromText('LINESTRING(0 0,1 2)'), ST_GeomFromText('POINT(1.5 -2)'), '0000-00-00', \
      '2024-02-29 23:59:59.123456', '2001-09-09 01:46:40.5', '-838:59:59', 2155, 3.14159, \
      2.718281828459045, -12345678901234567890.0123456789, 'b''c', 'x,y', '{\"a\": \"\\\\u00e9;\"}'), \
     (2, NULL, NULL, NULL, NULL, NULL, NULL, '2024-00-10', '0000-00-00 00:00:00', NULL, NULL, \
      0, -1e-7, NULL, NULL, NULL, '', NULL)",
    "CREATE TABLE big (id INT AUTO_INCREMENT PRIMARY KEY, v VARCHAR(600))",
    "INSERT INTO big (v) VALUES (REPEAT('y', 500))",
    "CREATE FUNCTION twice(x INT) RETURNS INT DETERMINISTIC RETURN x * 2",
    "CREATE PROCEDURE `two words`() BEGIN SELECT 'a;;b' AS `;;`; SELECT 2; END",
    "CREATE VIEW z_view AS SELECT id, twice(id) AS doubled FROM parent",
    "CREATE VIEW a_view AS SELECT z.id, z.doubled, p.name FROM z_view z JOIN parent p USING (id)",
    "CREATE TRIGGER bump BEFORE INSERT ON a_child FOR EACH ROW \
     BEGIN SET NEW.n = IFNULL(NEW.n, 0) + 1; END",
    "CREATE EVENT tidy ON SCHEDULE EVERY 1 DAY STARTS '2037-01-01 00:00:00' \
     DO BEGIN DELETE FROM big WHERE id < 0; END",
];

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
#[ignore = "needs MariaDB and MySQL"]
async fn mysql_an_export_comes_back_as_the_servers_own_dump_does(pool: PgPool) {
    let world = World::new(&pool).await;
    world.allow(10).await;
    for (nth, engine) in ENGINES.into_iter().enumerate() {
        let mut server = Server::claim(engine).await;
        if engine.dump_variable() == MYSQL.dump_variable() {
            // Or with its binary log MySQL lets no user of a database make functions.
            server
                .run("SET GLOBAL log_bin_trust_function_creators = 1")
                .await;
        }
        let host = server.host_body(&format!("db{nth}"), server.port, engine.tls);
        let host = world.add_host(&host).await;
        let path = world.databases();
        let source = world.made(&path, "source").await;
        let copy = world.made(&path, "copy").await;
        let dumped = world.made(&path, "dumped").await;

        let mut user = server
            .sign_in(&source.user, &source.password)
            .await
            .expect("sign in");
        run(&mut user, &format!("USE `{}`", source.name)).await;
        for statement in SCHEMA {
            run(&mut user, statement).await;
        }
        for _ in 0..12 {
            run(&mut user, "INSERT INTO big (v) SELECT v FROM big").await;
        }
        if engine.dump_variable() == MARIADB.dump_variable() {
            run(&mut user, "CREATE SEQUENCE numbers START WITH 5").await;
            run(&mut user, "SELECT NEXTVAL(numbers)").await;
        }

        let file = export(&world, &source).await;
        assert!(file.ends_with("-- Complete\n"));
        assert!(!file.contains("DEFINER="), "made by nobody in particular");
        assert!(!file.contains(&source.user) && !file.contains(&source.password));
        let reply = import(&world, &copy, &file).await;
        assert_eq!(reply.status, 200, "{reply:?}");
        assert!(reply.json()["statements"].as_u64() > Some(20));
        // Over a database that has it all already, which the file drops first.
        let reply = import(&world, &copy, &file).await;
        assert_eq!(reply.status, 200, "{reply:?}");

        let original = dump(engine, &source);
        let reply = import(&world, &dumped, &original).await;
        assert_eq!(reply.status, 200, "{reply:?}");
        let by_dump = dump(engine, &dumped);
        assert_same(&original, &by_dump, "the server's dump does not come back");
        assert_same(&by_dump, &dump(engine, &copy), "the export differs");

        remove(&world, host, &[source, copy, dumped]).await;
        server.release().await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
#[ignore = "needs MariaDB and MySQL"]
async fn mysql_an_imported_file_cannot_reach_another_database(pool: PgPool) {
    let world = World::new(&pool).await;
    world.allow(10).await;
    for (nth, engine) in ENGINES.into_iter().enumerate() {
        let mut server = Server::claim(engine).await;
        let host = server.host_body(&format!("db{nth}"), server.port, engine.tls);
        let host = world.add_host(&host).await;
        let path = world.databases();
        let mine = world.made(&path, "mine").await;
        let other = world.made(&path, "other").await;
        let (near, far) = (&mine.name, &other.name);
        server
            .run(&format!("CREATE TABLE `{far}`.secret (a int)"))
            .await;
        server
            .run(&format!("INSERT INTO `{far}`.secret VALUES (7)"))
            .await;

        for file in [
            format!("CREATE TABLE `{far}`.t (a int);"),
            format!("DROP TABLE `{far}`.secret;"),
            format!("UPDATE `{far}`.secret SET a = 0;"),
            format!("CREATE TABLE stolen AS SELECT * FROM `{far}`.secret;"),
            format!("USE `{far}`;\nDROP TABLE secret;"),
            format!("/*!40000 USE `{far}` */;\nDROP TABLE secret;"),
            format!("DROP DATABASE `{far}`;"),
            "CREATE DATABASE kg_more;".to_owned(),
            "CREATE USER 'kg_more'@'%';".to_owned(),
            "SELECT * FROM mysql.user;".to_owned(),
            "LOAD DATA LOCAL INFILE '/etc/hostname' INTO TABLE t;".to_owned(),
            format!("SELECT a INTO OUTFILE '/tmp/{near}' FROM `{far}`.secret;"),
        ] {
            let reply = import(&world, &mine, &file).await;
            assert_problem(&reply, 422, "validation_failed");
        }
        // What comes before the first that fails stays done, and nothing after it is run.
        let reply = import(
            &world,
            &mine,
            "CREATE TABLE first (a int);\nNOT SQL;\nCREATE TABLE third (a int);",
        )
        .await;
        let problem = reply.json();
        let message = problem["errors"][0]["message"].as_str().expect("a message");
        assert!(message.starts_with("Statement 2: "), "{message}");
        let tables = server
            .texts(&format!(
                "SELECT CAST(table_name AS CHAR) FROM information_schema.tables \
                 WHERE table_schema = '{near}'"
            ))
            .await;
        assert_eq!(tables, ["first"]);
        let left = server
            .texts(&format!("SELECT CAST(a AS CHAR) FROM `{far}`.secret"))
            .await;
        assert_eq!(left, ["7"]);

        // The driver does not offer to send files, whatever a statement says.
        let mut user = server
            .sign_in(&mine.user, &mine.password)
            .await
            .expect("sign in");
        let load = format!("LOAD DATA LOCAL INFILE 'Cargo.toml' INTO TABLE `{near}`.first");
        let loaded = sqlx::raw_sql(AssertSqlSafe(load)).execute(&mut user).await;
        assert!(loaded.is_err(), "{loaded:?}");
        drop(user);

        // Only one at a time.
        let (more, rest) = tokio::sync::oneshot::channel::<()>();
        let body = Body::from_stream(stream::once(async move {
            let _ = rest.await;
            Ok::<_, std::io::Error>(Bytes::from_static(b"SELECT 1;"))
        }));
        let call = import_call(&world, &mine).stream(body);
        let panel = &world.fleet.panel;
        let first = panel.send(call);
        let second = async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let reply = import(&world, &mine, "SELECT 1;").await;
            more.send(()).expect("the first still reads");
            reply
        };
        let (first, second) = tokio::join!(first, second);
        assert_eq!(first.status, 200, "{first:?}");
        assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS, "{second:?}");

        remove(&world, host, &[mine, other]).await;
        server.release().await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
#[ignore = "needs MariaDB and MySQL"]
async fn mysql_an_export_that_breaks_off_does_not_look_complete(pool: PgPool) {
    let world = World::new(&pool).await;
    for (nth, engine) in ENGINES.into_iter().enumerate() {
        let mut server = Server::claim(engine).await;
        let proxy = Proxy::start(&server).await;
        let host = server.host_body(&format!("db{nth}"), proxy.port, "off");
        let host = world.add_host(&host).await;
        let made = world.made(&world.databases(), "cut").await;
        server
            .run(&format!("CREATE TABLE `{}`.zz (a int)", made.name))
            .await;

        // A MySQL account signs in without TLS once it has signed in with it.
        let signed = server.sign_in(&made.user, &made.password).await;
        signed.expect("sign in").close().await.expect("close");
        proxy.set(Rule::CutAt("FROM `zz`"));
        let path = format!("/api/v1{}/export", made.path);
        let call = Call::get(&path).session(&world.fleet.admin.token);
        let response = world.fleet.panel.open(call).await;
        assert_eq!(response.status(), 200);
        let collected = response.into_body().collect().await;
        assert!(collected.is_err(), "the download ends as if it were whole");
        proxy.up();
        remove(&world, host, &[made]).await;
        server.release().await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_is_refused_before_a_host_is_asked(pool: PgPool) {
    let world = World::new(&pool).await;
    let admin = world.fleet.admin.clone();
    let host = dead_host(&world.fleet, "db", None).await;
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO databases (id, server_id, host_id, name, username, password, connect_from, \
                                status) \
         VALUES ($1, $2, $3, 'd', 'u', NULL, '%', 'ready')",
    )
    .bind(id)
    .bind(world.server)
    .bind(host)
    .execute(&world.fleet.pool)
    .await
    .expect("insert a database");
    let path = format!("{}/{id}", world.databases());
    let lost = world.fleet.get(&admin, &format!("{path}/export")).await;
    assert_problem(&lost, 409, "conflict");
    let call = Call::new(Method::POST, &format!("/api/v1{path}/import"))
        .origin(ORIGIN)
        .session(&admin.token)
        .header("content-length", &(256 * 1024 * 1024 + 1).to_string());
    assert_eq!(world.fleet.panel.send(call).await.status, 413);

    let sealed = world
        .fleet
        .state
        .secret_key()
        .expect("key")
        .seal(id, b"the-password")
        .expect("sealed");
    sqlx::query("UPDATE databases SET password = $1 WHERE id = $2")
        .bind(sealed)
        .bind(id)
        .execute(&world.fleet.pool)
        .await
        .expect("a password");
    let reply = world.fleet.get(&admin, &format!("{path}/export")).await;
    assert_problem(&reply, 503, "node_offline");
}
