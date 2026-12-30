//! Databases and their hosts, from `docs/api/databases.md`.
//!
//! The tests with `mysql` in their names need real servers and are ignored without
//! `-- --ignored`. `KUROGANE_TEST_MARIADB` and `KUROGANE_TEST_MYSQL` hold their addresses, as
//! `mysql://root:<password>@<address>:<port>`. Each test takes both servers in turn.

use std::{
    io,
    net::Ipv4Addr,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use axum::http::Method;
use kurogane::secret_key;
use kurogane_db::PgPool;
use serde_json::{Value, json};
use sqlx::{
    AssertSqlSafe, ConnectOptions, Connection,
    mysql::{MySqlConnectOptions, MySqlConnection, MySqlSslMode},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{MutexGuard, watch},
    time::Instant,
};
use tracing_subscriber::fmt::MakeWriter;
use uuid::Uuid;

use crate::{fleet::*, people::*, support::*};

// ---------------------------------------------------------------- real servers

#[derive(Clone, Copy, Debug)]
pub struct Engine {
    variable: &'static str,
    /// What the panel uses to reach it. MySQL accounts need TLS until their password is cached.
    pub tls: &'static str,
}

pub const MARIADB: Engine = Engine {
    variable: "KUROGANE_TEST_MARIADB",
    tls: "off",
};
pub const MYSQL: Engine = Engine {
    variable: "KUROGANE_TEST_MYSQL",
    tls: "required",
};
pub const ENGINES: [Engine; 2] = [MARIADB, MYSQL];

impl Engine {
    pub fn dump_variable(self) -> &'static str {
        if self.variable == MYSQL.variable {
            "KUROGANE_TEST_MYSQL_DUMP"
        } else {
            "KUROGANE_TEST_MARIADB_DUMP"
        }
    }
}

/// Users, grants and databases of a server.
type Snapshot = [Vec<String>; 3];

/// One of the servers, held by one test at a time, with an account for the panel.
pub struct Server {
    pub engine: Engine,
    pub address: String,
    pub port: u16,
    pub root: MySqlConnection,
    pub account: String,
    pub password: String,
    before: Snapshot,
    _turn: MutexGuard<'static, ()>,
}

fn secret() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("random bytes");
    u128::from_le_bytes(bytes).to_string()
}

fn literal(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
}

impl Server {
    pub async fn claim(engine: Engine) -> Self {
        static TURNS: [LazyLock<tokio::sync::Mutex<()>>; 2] = [
            LazyLock::new(Default::default),
            LazyLock::new(Default::default),
        ];
        let turn = TURNS[usize::from(engine.variable == MYSQL.variable)]
            .lock()
            .await;
        let url = std::env::var(engine.variable).unwrap_or_else(|_| {
            panic!(
                "{} is not set. This test needs a real server: \
                 mysql://root:<password>@<address>:<port>",
                engine.variable
            )
        });
        let url = url::Url::parse(&url).expect("a mysql:// address");
        let address = url.host_str().expect("an address").to_owned();
        let port = url.port().unwrap_or(3306);
        let options = MySqlConnectOptions::new()
            .host(&address)
            .port(port)
            .username(url.username())
            .password(url.password().unwrap_or_default())
            // The tests search the log for passwords, which this connection's statements hold.
            .disable_statement_logging();
        let root = MySqlConnection::connect_with(&options)
            .await
            .unwrap_or_else(|error| panic!("no server at {}: {error}", engine.variable));
        let account = format!("kg_panel_{}", &secret()[..12]);
        let password = secret();
        let mut server = Self {
            engine,
            address,
            port,
            root,
            account,
            password,
            before: Snapshot::default(),
            _turn: turn,
        };
        // As `docs/install.md` says to make it.
        let account = literal(&server.account);
        server
            .run(&format!(
                "CREATE USER {account}@'%' IDENTIFIED BY '{}'",
                server.password
            ))
            .await;
        server
            .run(&format!(
                "GRANT ALL PRIVILEGES ON *.* TO {account}@'%' WITH GRANT OPTION"
            ))
            .await;
        // Signing in once with TLS lets a MySQL account do it without, which the proxy needs.
        server
            .sign_in(&server.account.clone(), &server.password.clone())
            .await
            .expect("the panel's account signs in")
            .close()
            .await
            .expect("close");
        server.before = server.snapshot().await;
        server
    }

    pub async fn run(&mut self, statement: &str) {
        sqlx::raw_sql(AssertSqlSafe(statement.to_owned()))
            .execute(&mut self.root)
            .await
            .unwrap_or_else(|error| panic!("{statement}: {error}"));
    }

    pub async fn texts(&mut self, query: &str) -> Vec<String> {
        sqlx::query_scalar(AssertSqlSafe(query.to_owned()))
            .fetch_all(&mut self.root)
            .await
            .unwrap_or_else(|error| panic!("{query}: {error}"))
    }

    pub async fn sign_in(&self, user: &str, password: &str) -> sqlx::Result<MySqlConnection> {
        let options = MySqlConnectOptions::new()
            .host(&self.address)
            .port(self.port)
            .ssl_mode(MySqlSslMode::Required)
            .username(user)
            .password(password);
        MySqlConnection::connect_with(&options).await
    }

    async fn snapshot(&mut self) -> Snapshot {
        let users = "SELECT CAST(CONCAT(user, '@', host) AS CHAR) FROM mysql.user ORDER BY 1";
        let grants =
            "SELECT CAST(CONCAT(user, '@', host, ' ', db) AS CHAR) FROM mysql.db ORDER BY 1";
        let databases = "SELECT CAST(schema_name AS CHAR) FROM information_schema.schemata \
                         ORDER BY 1";
        [
            self.texts(users).await,
            self.texts(grants).await,
            self.texts(databases).await,
        ]
    }

    /// Nothing the panel made is left.
    pub async fn assert_as_before(&mut self) {
        let now = self.snapshot().await;
        assert_eq!(now, self.before, "{:?}", self.engine);
    }

    /// Removes the panel's account. What a failed test leaves stays, to be looked at.
    pub async fn release(mut self) {
        self.assert_as_before().await;
        let account = literal(&self.account);
        self.run(&format!("DROP USER {account}@'%'")).await;
    }

    /// The body that registers this server, reached at `port`.
    pub fn host_body(&self, name: &str, port: u16, tls: &str) -> Value {
        json!({
            "name": name, "address": self.address, "port": port, "tls": tls,
            "username": self.account, "password": self.password,
        })
    }
}

// ---------------------------------------------------------------- a proxy to break

#[derive(Clone, Copy, Debug, Default)]
pub enum Rule {
    #[default]
    Pass,
    /// Every connection is closed at once.
    Down,
    /// The statement that holds this is not passed on, and the host is down from then on.
    CutAt(&'static str),
    /// The statement that holds this is not passed on and its connection stays open, as when
    /// the panel is gone while the host still waits. Later connections pass.
    HoldAt(&'static str),
}

/// Stands between the panel and a server.
pub struct Proxy {
    pub port: u16,
    rule: Arc<Mutex<Rule>>,
    cut: watch::Sender<u64>,
    /// Turns true once a statement was held or cut.
    hit: watch::Sender<bool>,
}

impl Proxy {
    pub async fn start(server: &Server) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("listen");
        let port = listener.local_addr().expect("address").port();
        let upstream = (server.address.clone(), server.port);
        let rule = Arc::new(Mutex::new(Rule::Pass));
        let cut = watch::Sender::new(0);
        let hit = watch::Sender::new(false);
        let (rules, cuts, hits) = (rule.clone(), cut.clone(), hit.clone());
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                if matches!(*rules.lock().expect("rule"), Rule::Down) {
                    continue;
                }
                let Ok(server) = TcpStream::connect((upstream.0.as_str(), upstream.1)).await else {
                    continue;
                };
                tokio::spawn(forward(
                    client,
                    server,
                    rules.clone(),
                    cuts.clone(),
                    hits.clone(),
                ));
            }
        });
        Self {
            port,
            rule,
            cut,
            hit,
        }
    }

    pub fn set(&self, rule: Rule) {
        self.hit.send_replace(false);
        *self.rule.lock().expect("rule") = rule;
    }

    /// Closes what is open and refuses what comes.
    pub fn down(&self) {
        self.set(Rule::Down);
        self.cut.send_modify(|n| *n += 1);
    }

    pub fn up(&self) {
        self.set(Rule::Pass);
    }

    async fn hit(&self) {
        let mut hit = self.hit.subscribe();
        tokio::time::timeout(SOON, hit.wait_for(|hit| *hit))
            .await
            .expect("the statement was sent")
            .expect("the proxy runs");
    }
}

async fn forward(
    client: TcpStream,
    server: TcpStream,
    rule: Arc<Mutex<Rule>>,
    cut: watch::Sender<u64>,
    hit: watch::Sender<bool>,
) {
    let (mut from_client, mut to_client) = client.into_split();
    let (mut from_server, mut to_server) = server.into_split();
    let mut cuts = cut.subscribe();
    let (mut asked, mut answered) = (vec![0; 16 * 1024], vec![0; 16 * 1024]);
    let mut held = false;
    loop {
        tokio::select! {
            _ = cuts.changed() => return,
            read = from_client.read(&mut asked), if !held => {
                let Ok(n @ 1..) = read else { return };
                let holds = |marker: &str| {
                    asked[..n].windows(marker.len()).any(|w| w == marker.as_bytes())
                };
                let now = *rule.lock().expect("rule");
                match now {
                    Rule::CutAt(marker) if holds(marker) => {
                        *rule.lock().expect("rule") = Rule::Down;
                        cut.send_modify(|n| *n += 1);
                        hit.send_replace(true);
                        return;
                    }
                    Rule::HoldAt(marker) if holds(marker) => {
                        *rule.lock().expect("rule") = Rule::Pass;
                        held = true;
                        hit.send_replace(true);
                    }
                    _ => {
                        if to_server.write_all(&asked[..n]).await.is_err() { return }
                    }
                }
            }
            read = from_server.read(&mut answered) => {
                let Ok(n @ 1..) = read else { return };
                if to_client.write_all(&answered[..n]).await.is_err() { return }
            }
        }
    }
}

// ---------------------------------------------------------------- a panel

/// A panel with one server on a node.
pub struct World {
    pub fleet: Fleet,
    pub node: FakeNode,
    pub server: Uuid,
}

impl World {
    pub async fn new(pool: &PgPool) -> Self {
        let fleet = Fleet::start(pool).await;
        let node = fleet.node("london-01").await;
        let server = fleet.offline(&node, "smp").await.server;
        Self {
            fleet,
            node,
            server,
        }
    }

    /// Lets the server have more databases than it gets by default.
    pub async fn allow(&self, limit: u32) {
        let path = format!("/servers/{}/database-settings", self.server);
        let body = json!({ "limit": limit });
        assert_status(
            &patch(&self.fleet, &self.fleet.admin, &path, &body).await,
            200,
        );
    }

    pub fn databases(&self) -> String {
        format!("/servers/{}/databases", self.server)
    }

    pub async fn add_host(&self, body: &Value) -> Uuid {
        let reply = self
            .fleet
            .post(&self.fleet.admin, "/admin/database-hosts", body)
            .await;
        assert_eq!(reply.status, 201, "add a host: {reply:?}");
        uuid(&reply.json()["id"])
    }

    pub async fn make(&self, path: &str, name: &str) -> Reply {
        let body = json!({ "name": name, "connect_from": "%" });
        self.fleet.post(&self.fleet.admin, path, &body).await
    }

    pub async fn made(&self, path: &str, name: &str) -> Made {
        let reply = self.make(path, name).await;
        assert_eq!(reply.status, 201, "make {name}: {reply:?}");
        let body = reply.json();
        let id = uuid(&body["id"]);
        let password = self.fleet.read(&format!("{path}/{id}/password")).await;
        Made {
            path: format!("{path}/{id}"),
            name: body["name"].as_str().expect("name").to_owned(),
            user: body["username"].as_str().expect("user").to_owned(),
            password: password["password"].as_str().expect("password").to_owned(),
        }
    }

    pub async fn delete(&self, made: &Made) -> Reply {
        let body = json!({ "name": made.name });
        self.fleet
            .request(
                Method::DELETE,
                &made.path,
                Some(&self.fleet.admin),
                Some(&body),
            )
            .await
    }

    pub async fn rows(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM databases")
            .fetch_one(&self.fleet.pool)
            .await
            .expect("count")
    }

    pub async fn no_rows_left(&self) {
        let deadline = Instant::now() + SOON * 2;
        while self.rows().await > 0 {
            assert!(Instant::now() < deadline, "the databases are not deleted");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

pub struct Made {
    pub path: String,
    pub name: String,
    pub user: String,
    pub password: String,
}

async fn works(connection: &mut MySqlConnection, statement: &str) -> bool {
    sqlx::raw_sql(AssertSqlSafe(statement.to_owned()))
        .execute(connection)
        .await
        .is_ok()
}

// ---------------------------------------------------------------- with real servers

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
#[ignore = "needs MariaDB and MySQL"]
async fn mysql_a_database_is_made_for_one_user_and_leaves_nothing(pool: PgPool) {
    let world = World::new(&pool).await;
    world.allow(5).await;
    for engine in ENGINES {
        let mut server = Server::claim(engine).await;
        let host = world
            .add_host(&server.host_body("db", server.port, engine.tls))
            .await;
        let path = world.databases();

        let mine = world.made(&path, "a_b").await;
        let near = world.made(&path, "axb").await;
        let simple = world.server.simple().to_string();
        assert_eq!(mine.name, format!("s{}_a_b", &simple[20..]));
        assert_eq!(mine.user.len(), 16);
        assert_eq!(mine.password.len(), 32);
        // What `_` in a grant would reach, were it not escaped.
        let neighbour = mine.name.replace('_', "x");
        server.run(&format!("CREATE DATABASE `{neighbour}`")).await;

        let mut user = server
            .sign_in(&mine.user, &mine.password)
            .await
            .expect("the user signs in");
        let own = &mine.name;
        assert!(works(&mut user, &format!("CREATE TABLE `{own}`.t (a int)")).await);
        assert!(works(&mut user, &format!("INSERT INTO `{own}`.t VALUES (1)")).await);
        for other in [&near.name, &neighbour] {
            let table = format!("CREATE TABLE `{other}`.t (a int)");
            assert!(!works(&mut user, &table).await, "{other}");
            assert!(
                !works(&mut user, &format!("USE `{other}`")).await,
                "{other}"
            );
        }
        assert!(!works(&mut user, "CREATE USER 'kg_more'@'%'").await);
        let pass_on = format!("GRANT SELECT ON `{own}`.* TO '{}'@'%'", near.user);
        assert!(!works(&mut user, &pass_on).await, "rights were passed on");
        let seen: Vec<String> = sqlx::query_scalar(
            "SELECT CAST(schema_name AS CHAR) FROM information_schema.schemata \
             WHERE schema_name NOT IN ('information_schema', 'performance_schema')",
        )
        .fetch_all(&mut user)
        .await
        .expect("the databases it sees");
        assert_eq!(seen, std::slice::from_ref(own));
        let most = server
            .texts(&format!(
                "SELECT CAST(max_user_connections AS CHAR) FROM mysql.user WHERE user = '{}'",
                mine.user
            ))
            .await;
        assert_eq!(most, ["50"]);

        let list = world.fleet.read(&path).await;
        assert_eq!(list["limit"], 5);
        assert_eq!(list["hosts"][0]["id"], json!(host));
        assert_eq!(list["items"][0]["name"], near.name.as_str());
        assert_eq!(list["items"][1]["status"], "ready");
        assert!(list["items"][1]["size_bytes"].as_i64() > Some(0), "{list}");
        assert!(!list.to_string().contains(&mine.password), "{list}");

        // With a view that runs as the user, which MySQL counts against dropping it.
        let view = format!("CREATE VIEW `{own}`.v AS SELECT a FROM `{own}`.t");
        assert!(works(&mut user, &view).await);
        assert_status(&world.delete(&mine).await, 204);
        assert_status(&world.delete(&near).await, 204);
        world.no_rows_left().await;
        assert!(!works(&mut user, "SELECT 1").await, "still connected");
        server.run(&format!("DROP DATABASE `{neighbour}`")).await;
        server.assert_as_before().await;

        let path = format!("/admin/database-hosts/{host}");
        assert_status(&delete(&world.fleet, &world.fleet.admin, &path).await, 204);
        server.release().await;
    }
}

#[derive(Clone, Default)]
pub struct Log(pub Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Log {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
#[ignore = "needs MariaDB and MySQL"]
async fn mysql_a_new_password_replaces_the_old_and_no_password_is_shown_elsewhere(pool: PgPool) {
    let log = Log::default();
    // Or a test without a subscriber could be first at a place that logs, and have it remembered
    // that nobody listens there.
    let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    // The test's runtime has one thread, so this takes in all that the panel logs.
    let _logging = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(log.clone())
            .finish(),
    );
    let world = World::new(&pool).await;
    world.allow(5).await;
    let admin = &world.fleet.admin;
    for engine in ENGINES {
        let server = Server::claim(engine).await;
        let proxy = Proxy::start(&server).await;
        let body = server.host_body("db", proxy.port, "off");
        let host = world.add_host(&body).await;
        let path = world.databases();
        let made = world.made(&path, "shop").await;

        let reply = world
            .fleet
            .request(
                Method::POST,
                &format!("{}/password", made.path),
                Some(admin),
                None,
            )
            .await;
        assert_status(&reply, 200);
        let renewed = reply.json()["password"].as_str().expect("new").to_owned();
        assert_ne!(renewed, made.password);
        server
            .sign_in(&made.user, &renewed)
            .await
            .expect("the new password works");
        assert!(server.sign_in(&made.user, &made.password).await.is_err());
        let shown = world.fleet.read(&format!("{}/password", made.path)).await;
        assert_eq!(shown["password"], renewed.as_str());

        // Failures too say nothing of them.
        proxy.down();
        let reply = world
            .fleet
            .request(
                Method::POST,
                &format!("{}/password", made.path),
                Some(admin),
                None,
            )
            .await;
        assert_problem(&reply, 503, "unavailable");
        assert!(!reply.text().contains(&renewed), "{reply:?}");
        proxy.up();
        proxy.set(Rule::CutAt("CREATE USER"));
        let reply = world.make(&path, "lost").await;
        assert_problem(&reply, 503, "unavailable");
        proxy.up();

        let mut answers = reply.text();
        for path in [
            path.clone(),
            "/admin/database-hosts".to_owned(),
            "/admin/audit-log".to_owned(),
        ] {
            answers.push_str(&world.fleet.read(&path).await.to_string());
        }
        let stored = dump_all(&world.fleet.pool).await;
        assert_status(&world.delete(&made).await, 204);
        world.no_rows_left().await;
        let logged = String::from_utf8_lossy(&log.0.lock().expect("log")).into_owned();
        assert!(
            logged.contains("could not make a database"),
            "nothing was logged"
        );
        for secret in [&made.password, &renewed, &server.password] {
            assert!(!answers.contains(secret.as_str()), "in an answer");
            assert!(!stored.contains(secret.as_str()), "in the database");
            let line = logged.lines().find(|line| line.contains(secret.as_str()));
            assert!(line.is_none(), "in the log: {line:?}");
        }
        let path = format!("/admin/database-hosts/{host}");
        assert_status(&delete(&world.fleet, admin, &path).await, 204);
        server.release().await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
#[ignore = "needs MariaDB and MySQL"]
async fn mysql_a_host_that_goes_away_keeps_nothing_in_the_end(pool: PgPool) {
    let world = World::new(&pool).await;
    for engine in ENGINES {
        let mut server = Server::claim(engine).await;
        let proxy = Proxy::start(&server).await;
        let host = world
            .add_host(&server.host_body("db", proxy.port, "off"))
            .await;
        let path = world.databases();

        // With the database and the user made and nothing granted yet.
        proxy.set(Rule::CutAt("GRANT ALL"));
        assert_problem(&world.make(&path, "half").await, 503, "unavailable");
        assert_eq!(world.fleet.read(&path).await["items"], json!([]));
        assert_eq!(world.rows().await, 1, "kept until the host confirms");
        proxy.up();
        world.no_rows_left().await;
        server.assert_as_before().await;

        let made = world.made(&path, "full").await;
        proxy.down();
        assert_status(&world.delete(&made).await, 204);
        assert_eq!(world.fleet.read(&path).await["items"], json!([]));
        assert_problem(&world.make(&path, "full").await, 409, "name_taken");
        let host_path = format!("/admin/database-hosts/{host}");
        let admin = &world.fleet.admin;
        assert_problem(
            &delete(&world.fleet, admin, &host_path).await,
            409,
            "host_in_use",
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(world.rows().await, 1);
        proxy.up();
        world.no_rows_left().await;

        // One that hangs does not hang the list.
        let made = world.made(&path, "slow").await;
        proxy.set(Rule::HoldAt("information_schema.tables"));
        let asked = Instant::now();
        let list = world.fleet.read(&path).await;
        assert!(
            asked.elapsed() < Duration::from_secs(5),
            "{:?}",
            asked.elapsed()
        );
        assert_eq!(list["items"][0]["size_bytes"], Value::Null);
        proxy.up();
        assert_status(&world.delete(&made).await, 204);
        world.no_rows_left().await;

        assert_status(&delete(&world.fleet, admin, &host_path).await, 204);
        server.release().await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
#[ignore = "needs MariaDB and MySQL"]
async fn mysql_a_restart_in_the_middle_and_a_deleted_server_leave_nothing(pool: PgPool) {
    let mut world = World::new(&pool).await;
    for engine in ENGINES {
        // Each engine gets a server of its own.
        world.allow(5).await;
        let mut server = Server::claim(engine).await;
        let proxy = Proxy::start(&server).await;
        let host = world
            .add_host(&server.host_body("db", proxy.port, "off"))
            .await;
        let path = world.databases();

        proxy.set(Rule::HoldAt("GRANT ALL"));
        let request = {
            let panel = world.fleet.state.clone();
            let admin = world.fleet.admin.clone();
            let path = path.clone();
            tokio::spawn(async move {
                let body = json!({ "name": "cut", "connect_from": "%" });
                let call = page(Method::POST, &path, Some(&admin)).json(&body);
                Panel::from_state(panel).send(call).await
            })
        };
        proxy.hit().await;
        assert_eq!(world.rows().await, 1);
        // The host still waits for the statement, with the panel's lock held.
        world.fleet.restart().await;
        world.no_rows_left().await;
        server.assert_as_before().await;
        request.abort();

        // The node has to connect to the new panel.
        world.node =
            FakeNode::connect(world.fleet.state.hub.clone(), world.node.id, Vec::new()).await;
        world.made(&path, "one").await;
        world.made(&path, "two").await;
        world.node.accept_deletes(0);
        let reply = world
            .fleet
            .delete_server(&world.fleet.admin, world.server, "smp")
            .await;
        assert_status(&reply, 202);
        world.no_rows_left().await;
        server.assert_as_before().await;

        let admin = &world.fleet.admin;
        let host_path = format!("/admin/database-hosts/{host}");
        assert_status(&delete(&world.fleet, admin, &host_path).await, 204);
        server.release().await;
        world.server = world.fleet.offline(&world.node, "smp").await.server;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
#[ignore = "needs MariaDB and MySQL"]
async fn mysql_hostile_values_and_modes_change_no_statement(pool: PgPool) {
    let world = World::new(&pool).await;
    world.allow(5).await;
    for engine in ENGINES {
        let mut server = Server::claim(engine).await;
        let old_mode = server
            .texts("SELECT CAST(@@global.sql_mode AS CHAR)")
            .await
            .remove(0);
        // What quoting must not depend on.
        server
            .run("SET GLOBAL sql_mode = 'ANSI_QUOTES,NO_BACKSLASH_ESCAPES'")
            .await;
        let partial = engine.variable == MYSQL.variable;
        if partial {
            server.run("SET GLOBAL partial_revokes = ON").await;
        }
        // Root's session is in the same mode, where a backslash is only that.
        server
            .run("SET SESSION sql_mode = 'ANSI_QUOTES,NO_BACKSLASH_ESCAPES'")
            .await;
        // An account whose name and password try to end a statement.
        let account = format!("kg'\\\"` {}", &secret()[..6]);
        let password = "a'\\b\"c`; -- ";
        let quoted = account.replace('\'', "''");
        server
            .run(&format!(
                "CREATE USER '{quoted}'@'%' IDENTIFIED BY '{}'",
                password.replace('\'', "''")
            ))
            .await;
        server
            .run(&format!(
                "GRANT ALL PRIVILEGES ON *.* TO '{quoted}'@'%' WITH GRANT OPTION"
            ))
            .await;
        let mut body = server.host_body("db", server.port, "required");
        body["username"] = json!(account);
        body["password"] = json!(password);
        let host = world.add_host(&body).await;
        let path = world.databases();

        let made = world.made(&path, "Mode_1").await;
        let mut user = server
            .sign_in(&made.user, &made.password)
            .await
            .expect("the user signs in");
        let table = format!("CREATE TABLE `{}`.t (a int)", made.name);
        assert!(works(&mut user, &table).await);
        let neighbour = made.name.replace('_', "x");
        server.run(&format!("CREATE DATABASE `{neighbour}`")).await;
        assert!(!works(&mut user, &format!("USE `{neighbour}`")).await);
        server.run(&format!("DROP DATABASE `{neighbour}`")).await;
        let note = "it's \\ \"here\"; DROP DATABASE x; --";
        let body = json!({ "name": "noted", "note": note, "connect_from": "10.1.%.%" });
        let reply = world.fleet.post(&world.fleet.admin, &path, &body).await;
        assert_status(&reply, 201);
        assert_eq!(reply.json()["note"], note);
        let from = server
            .texts("SELECT CAST(host AS CHAR) FROM mysql.user WHERE host LIKE '10.1.%'")
            .await;
        assert_eq!(from, ["10.1.%.%"]);

        for item in world.fleet.read(&path).await["items"]
            .as_array()
            .expect("items")
        {
            let body = json!({ "name": item["name"] });
            let database = format!("{path}/{}", item["id"].as_str().expect("id"));
            let admin = Some(&world.fleet.admin);
            let reply = world
                .fleet
                .request(Method::DELETE, &database, admin, Some(&body))
                .await;
            assert_status(&reply, 204);
        }
        world.no_rows_left().await;
        let host_path = format!("/admin/database-hosts/{host}");
        assert_status(
            &delete(&world.fleet, &world.fleet.admin, &host_path).await,
            204,
        );
        server.run(&format!("DROP USER '{quoted}'@'%'")).await;
        server
            .run(&format!("SET GLOBAL sql_mode = '{old_mode}'"))
            .await;
        if partial {
            server.run("SET GLOBAL partial_revokes = OFF").await;
        }
        server.release().await;
    }
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
#[ignore = "needs MariaDB and MySQL"]
async fn mysql_a_host_is_stored_only_when_its_account_will_do(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let admin = &fleet.admin;
    for engine in ENGINES {
        let mut server = Server::claim(engine).await;
        let good = server.host_body("db", server.port, engine.tls);
        let weak = format!("kg_weak_{}", &secret()[..8]);
        server
            .run(&format!(
                "CREATE USER '{weak}'@'%' IDENTIFIED BY 'weak-password'"
            ))
            .await;
        server
            .run(&format!(
                "GRANT CREATE USER, PROCESS ON *.* TO '{weak}'@'%'"
            ))
            .await;
        let mut cases = vec![
            ("password", json!({ "password": "wrong" })),
            (
                "username",
                json!({ "username": weak, "password": "weak-password" }),
            ),
            ("address", json!({ "port": 1 })),
        ];
        // A password that MySQL has not cached yet cannot go without TLS.
        if engine.variable == MYSQL.variable {
            server.run("FLUSH PRIVILEGES").await;
            cases.push(("tls", json!({ "tls": "off" })));
        }
        // Nothing signed the certificate that the server made for itself.
        cases.push(("tls", json!({ "tls": "verified" })));
        for (field, change) in cases {
            let mut body = good.clone();
            for (key, value) in change.as_object().expect("an object") {
                body[key] = value.clone();
            }
            let reply = fleet.post(admin, "/admin/database-hosts", &body).await;
            assert_status(&reply, 422);
            assert_invalid_fields(&reply, &[field]);
        }
        assert_eq!(fleet.read("/admin/database-hosts").await, json!([]));
        server.run(&format!("DROP USER '{weak}'@'%'")).await;

        let host = world.add_host(&good).await;
        let path = format!("/admin/database-hosts/{host}");
        let tried = fleet
            .request(Method::POST, &format!("{path}/test"), Some(admin), None)
            .await;
        assert_status(&tried, 200);
        assert_eq!(tried.json()["ok"], true, "{tried:?}");
        assert!(tried.json()["version"].is_string(), "{tried:?}");

        let made = world.made(&world.databases(), "kept").await;
        for change in [json!({ "port": 1 }), json!({ "tls": "verified" })] {
            let reply = patch(fleet, admin, &path, &change).await;
            assert_status(&reply, 422);
            assert_invalid_fields(&reply, &["password"]);
        }
        let moved = json!({ "address": "localhost", "password": server.password });
        assert_problem(
            &patch(fleet, admin, &path, &moved).await,
            409,
            "host_in_use",
        );
        let change = json!({ "name": "renamed", "public_address": "db.example.test" });
        let reply = patch(fleet, admin, &path, &change).await;
        assert_status(&reply, 200);
        assert_eq!(reply.json()["databases"], 1);
        let list = fleet.read(&world.databases()).await;
        assert_eq!(list["items"][0]["host"]["address"], "db.example.test");

        assert_status(&world.delete(&made).await, 204);
        world.no_rows_left().await;
        assert_status(&delete(fleet, admin, &path).await, 204);
        server.release().await;
    }
}

// ---------------------------------------------------------------- without a server

/// A host that nothing answers for, stored as if it once had.
pub async fn dead_host(fleet: &Fleet, name: &str, node: Option<Uuid>) -> Uuid {
    let id = Uuid::now_v7();
    let sealed = fleet
        .state
        .secret_key()
        .expect("key")
        .seal(id, b"host-password")
        .expect("sealed");
    sqlx::query(
        "INSERT INTO database_hosts (id, name, address, port, tls, username, password, node_id) \
         VALUES ($1, $2, '127.0.0.1', 1, 'off', 'panel', $3, $4)",
    )
    .bind(id)
    .bind(name)
    .bind(sealed)
    .bind(node)
    .execute(&fleet.pool)
    .await
    .expect("insert a host");
    id
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn what_is_asked_for_is_checked_before_a_host_is_touched(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let admin = &fleet.admin;
    let path = world.databases();
    assert_problem(&world.make(&path, "one").await, 409, "conflict");

    for name in ["", "a b", "a-b", "a`b", "a'b", "a%", "é", &"a".repeat(33)] {
        let reply = world.make(&path, name).await;
        assert_status(&reply, 422);
        assert_invalid_fields(&reply, &["name"]);
    }
    for (field, value) in [
        ("note", "a\nb".to_owned()),
        ("note", "a\u{202e}b".to_owned()),
        ("note", "a".repeat(101)),
        ("connect_from", "' OR 1=1 --".to_owned()),
        ("connect_from", "localhost".to_owned()),
    ] {
        let mut body = json!({ "name": "ok", "note": "", "connect_from": "%" });
        body[field] = json!(value);
        let reply = fleet.post(admin, &path, &body).await;
        assert_status(&reply, 422);
        assert_invalid_fields(&reply, &[field]);
    }
    let host = json!({
        "name": "a b", "address": "db;x", "port": 0, "public_address": "http://x",
        "public_port": 0, "tls": "off", "username": "a\0", "password": "",
    });
    let reply = fleet.post(admin, "/admin/database-hosts", &host).await;
    assert_status(&reply, 422);
    assert_invalid_fields(
        &reply,
        &[
            "name",
            "address",
            "port",
            "public_address",
            "public_port",
            "username",
            "password",
        ],
    );
    let host = json!({
        "name": "db", "address": "127.0.0.1", "port": 1, "tls": "off",
        "username": "panel", "password": "host-password",
    });
    let reply = fleet.post(admin, "/admin/database-hosts", &host).await;
    assert_status(&reply, 422);
    assert_invalid_fields(&reply, &["address"]);
    assert_eq!(fleet.read("/admin/database-hosts").await, json!([]));

    let elsewhere = uuid(&fleet.new_node("paris-01").await["node"]["id"]);
    let far = dead_host(fleet, "far", Some(elsewhere)).await;
    assert_problem(&world.make(&path, "one").await, 409, "conflict");
    let body = json!({ "name": "one", "connect_from": "%", "host_id": far });
    let reply = fleet.post(admin, &path, &body).await;
    assert_status(&reply, 422);
    assert_invalid_fields(&reply, &["host_id"]);

    let settings = format!("/servers/{}/database-settings", world.server);
    for limit in [-1, 101] {
        let reply = patch(fleet, admin, &settings, &json!({ "limit": limit })).await;
        assert_status(&reply, 422);
    }
    assert_status(
        &patch(fleet, admin, &settings, &json!({ "limit": 0 })).await,
        200,
    );
    assert_problem(&world.make(&path, "one").await, 409, "database_limit");
    assert_eq!(world.rows().await, 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn two_creates_at_once_do_not_pass_the_limit_and_a_dead_host_leaves_a_row_to_undo(
    pool: PgPool,
) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let owner = fleet.user("owner").await;
    fleet.set_owner(world.server, &owner).await;
    let path = world.databases();
    // The default.
    assert_eq!(fleet.read(&path).await["limit"], 1);
    dead_host(fleet, "gone", None).await;
    let settings = format!("/servers/{}/database-settings", world.server);
    assert_status(
        &patch(fleet, &fleet.admin, &settings, &json!({ "limit": 1 })).await,
        200,
    );
    // Both are stored before either host answers: the second finds the first one's row.
    let (first, second) = tokio::join!(world.make(&path, "one"), world.make(&path, "two"));
    let mut statuses = [first.status.as_u16(), second.status.as_u16()];
    statuses.sort_unstable();
    // The one that was let in found no host. Its row does not count while it is undone.
    assert!(
        statuses == [409, 503] || statuses == [503, 503],
        "{first:?} {second:?}"
    );

    // What the host said is for admins.
    let body = json!({ "name": "three", "connect_from": "%" });
    let reply = fleet.post(&owner, &path, &body).await;
    assert_problem(&reply, 503, "unavailable");
    assert!(!reply.text().contains("127.0.0.1"), "{reply:?}");
    assert!(!reply.text().contains("refused"), "{reply:?}");
    assert_eq!(fleet.read(&path).await["items"], json!([]));
    let waiting: i64 =
        sqlx::query_scalar("SELECT count(*) FROM databases WHERE status = 'deleting'")
            .fetch_one(&fleet.pool)
            .await
            .expect("count");
    assert_eq!(waiting, world.rows().await);
    assert!(waiting > 0);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_host_that_is_away_lets_nobody_pile_up_databases_to_delete(pool: PgPool) {
    let world = World::new(&pool).await;
    let path = world.databases();
    dead_host(&world.fleet, "gone", None).await;
    for number in 0..20 {
        let reply = world.make(&path, &format!("d{number}")).await;
        assert_problem(&reply, 503, "unavailable");
    }
    assert_problem(&world.make(&path, "more").await, 409, "conflict");
    assert_eq!(world.rows().await, 20);
}

/// Rows with one sealed value of every kind, as their features store them.
async fn every_secret(fleet: &Fleet) {
    let host = dead_host(fleet, "db", None).await;
    let key = fleet.state.secret_key().expect("key");
    let (database, storage) = (Uuid::now_v7(), Uuid::now_v7());
    sqlx::query(
        "INSERT INTO databases (id, server_id, host_id, name, username, password, connect_from, \
                                status) \
         VALUES ($1, $1, $2, 'd', 'u', $3, '%', 'ready')",
    )
    .bind(database)
    .bind(host)
    .bind(key.seal(database, b"x").expect("sealed"))
    .execute(&fleet.pool)
    .await
    .expect("insert a database");
    sqlx::query(
        "INSERT INTO backup_storages (id, name, endpoint, region, bucket, path_style, \
                                      access_key_id, secret_key) \
         VALUES ($1, 's3', 'https://s3.example.test', 'r', 'b', true, 'a', $2)",
    )
    .bind(storage)
    .bind(key.seal(storage, b"x").expect("sealed"))
    .execute(&fleet.pool)
    .await
    .expect("insert a storage");
}

async fn start_key(pool: &PgPool, data: &std::path::Path) -> anyhow::Result<()> {
    let mut config = config(ORIGIN, &[]);
    config.data_dir = data.to_path_buf();
    secret_key::start(&kurogane::AppState::new(pool.clone(), config)).await
}

async fn sealed_left(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM database_hosts WHERE password IS NOT NULL) \
                + (SELECT count(*) FROM databases WHERE password IS NOT NULL) \
                + (SELECT count(*) FROM backup_storages WHERE secret_key IS NOT NULL)",
    )
    .fetch_one(pool)
    .await
    .expect("count")
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_lost_key_stops_the_panel_until_the_secrets_are_forgotten(pool: PgPool) {
    let fleet = Fleet::start(&pool).await;
    every_secret(&fleet).await;
    enable_two_factor(&fleet, &fleet.user("ada").await).await;
    let data = fleet.data.path();
    let path = data.join("secret.key");
    start_key(&fleet.pool, data).await.expect("the right key");

    let right = std::fs::read(&path).expect("secret.key");
    std::fs::write(&path, [3; 32]).expect("another key");
    let error = format!(
        "{:#}",
        start_key(&fleet.pool, data).await.expect_err("wrong")
    );
    assert!(error.contains("admin forget-secrets"), "{error}");
    std::fs::remove_file(&path).expect("lose the key");
    let error = format!(
        "{:#}",
        start_key(&fleet.pool, data).await.expect_err("gone")
    );
    assert!(error.contains("admin forget-secrets"), "{error}");
    assert!(error.contains("admin reset-two-factor --all"), "{error}");
    assert!(!path.exists());

    let refused = kurogane(&fleet.pool, &["admin", "forget-secrets"], "no\n");
    assert!(!refused.status.success(), "{}", refused.stderr);
    assert_eq!(sealed_left(&fleet.pool).await, 3);
    let done = kurogane(&fleet.pool, &["admin", "forget-secrets"], "yes\n");
    assert!(done.status.success(), "{}", done.stderr);
    assert_eq!(sealed_left(&fleet.pool).await, 0);

    // Two-factor is left to its own command.
    let error = format!("{:#}", start_key(&fleet.pool, data).await.expect_err("2FA"));
    assert!(!error.contains("forget-secrets"), "{error}");
    let done = kurogane(&fleet.pool, &["admin", "reset-two-factor", "--all"], "");
    assert!(done.status.success(), "{}", done.stderr);
    start_key(&fleet.pool, data).await.expect("a new key");
    assert_ne!(std::fs::read(&path).expect("secret.key"), right);
    let done = kurogane(&fleet.pool, &["admin", "forget-secrets", "--yes"], "");
    assert!(done.status.success(), "{}", done.stderr);
}

#[sqlx::test(migrator = "kurogane_db::MIGRATOR")]
async fn a_forgotten_database_password_is_said_to_be_lost(pool: PgPool) {
    let world = World::new(&pool).await;
    let fleet = &world.fleet;
    let host = dead_host(fleet, "db", None).await;
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO databases (id, server_id, host_id, name, username, connect_from, status) \
         VALUES ($1, $2, $3, 'd', 'u', '%', 'ready')",
    )
    .bind(id)
    .bind(world.server)
    .bind(host)
    .execute(&fleet.pool)
    .await
    .expect("insert a database");

    let path = format!("{}/{id}/password", world.databases());
    assert_problem(&fleet.get(&fleet.admin, &path).await, 409, "conflict");
    // The list still comes, without the size.
    let list = fleet.read(&world.databases()).await;
    assert_eq!(list["items"][0]["size_bytes"], Value::Null);
    // Through another server's address it is nothing.
    let other = format!("/servers/{}/databases/{id}/password", Uuid::now_v7());
    assert_problem(&fleet.get(&fleet.admin, &other).await, 404, "not_found");
}
