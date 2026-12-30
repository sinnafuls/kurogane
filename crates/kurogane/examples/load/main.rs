//! A load test of the panel: 50 simulated nodes with 1,000 servers, 50 people reading, then
//! a restart. Run it with `tools/load.sh`; see `docs/performance.md`.

mod crowd;
mod node;
mod report;

use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    sync::{Arc, atomic::Ordering::Relaxed},
    time::Duration,
};

use anyhow::{Context, ensure};
use futures_util::{StreamExt, stream};
use kurogane_db::PgPool;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use report::{AFTER_RESTART, MEASURED, Stats, load_average, usage};

const NODES: usize = 50;
const SERVERS_PER_NODE: usize = 20;
/// Of each node's servers, so 800 in all.
const RUNNING_PER_NODE: usize = 16;
const NOISY: usize = 5;
const PEOPLE: usize = 50;
const ADMINS: usize = 15;
const AUDIT_ENTRIES: usize = 100_000;
const PASSWORD: &str = "load-test-password-7Qx";

/// Where the running panel is.
pub struct Panel {
    pub url: String,
    pub origin: String,
}

/// The panel's process, killed if the test gives up.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Setup {
    binary: PathBuf,
    database: String,
    data: tempfile::TempDir,
    log: PathBuf,
    http: u16,
    nodes: u16,
}

impl Setup {
    fn start(&self) -> anyhow::Result<Process> {
        let log = std::fs::File::options()
            .create(true)
            .append(true)
            .open(&self.log)?;
        let child = Command::new(&self.binary)
            .arg("serve")
            .env("DATABASE_URL", &self.database)
            .env("KUROGANE_LISTEN", format!("127.0.0.1:{}", self.http))
            .env(
                "KUROGANE_PUBLIC_URL",
                format!("http://localhost:{}", self.http),
            )
            .env("KUROGANE_NODE_LISTEN", format!("127.0.0.1:{}", self.nodes))
            .env("KUROGANE_DATA_DIR", self.data.path())
            .env_remove("RUST_LOG")
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .context("could not start the panel")?;
        Ok(Process(child))
    }

    fn create_admin(&self) -> anyhow::Result<()> {
        let mut child = Command::new(&self.binary)
            .args(["admin", "create", "--username", "root", "--email"])
            .args(["root@load.test", "--password-stdin"])
            .env("DATABASE_URL", &self.database)
            .stdin(Stdio::piped())
            .spawn()?;
        writeln!(child.stdin.take().context("no input")?, "{PASSWORD}")?;
        ensure!(child.wait()?.success(), "could not create the admin");
        Ok(())
    }
}

fn free_port() -> anyhow::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

/// For setting up, which is not measured.
#[derive(Clone)]
struct Api {
    panel: Arc<Panel>,
    client: reqwest::Client,
    cookie: String,
}

impl Api {
    async fn healthy(panel: &Panel) -> anyhow::Result<()> {
        let client = reqwest::Client::new();
        let started = Instant::now();
        loop {
            let asked = client
                .get(format!("{}/api/v1/health", panel.url))
                .timeout(Duration::from_secs(2))
                .send()
                .await;
            if asked.is_ok_and(|response| response.status() == 200) {
                return Ok(());
            }
            ensure!(
                started.elapsed() < Duration::from_secs(60),
                "the panel did not come up"
            );
            sleep(Duration::from_millis(20)).await;
        }
    }

    async fn sign_in(panel: &Arc<Panel>, login: &str) -> anyhow::Result<Self> {
        let client = reqwest::Client::new();
        let response = client
            .post(format!("{}/api/v1/auth/login", panel.url))
            .header("origin", &panel.origin)
            .header("content-type", "application/json")
            .body(json!({ "login": login, "password": PASSWORD }).to_string())
            .send()
            .await?;
        ensure!(
            response.status() == 200,
            "sign-in of {login}: {} {}",
            response.status(),
            response.text().await?
        );
        let cookie = response
            .headers()
            .get("set-cookie")
            .context("no cookie")?
            .to_str()?
            .split(';')
            .next()
            .context("no cookie")?
            .to_owned();
        Ok(Self {
            panel: panel.clone(),
            client,
            cookie,
        })
    }

    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> anyhow::Result<Value> {
        let mut request = self
            .client
            .request(method.clone(), format!("{}/api/v1{path}", self.panel.url))
            .header("cookie", &self.cookie)
            .header("origin", &self.panel.origin);
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let response = request.send().await?;
        let status = response.status();
        let text = response.text().await?;
        ensure!(status.is_success(), "{method} {path}: {status} {text}");
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str) -> anyhow::Result<Value> {
        self.call(reqwest::Method::GET, path, None).await
    }

    async fn post(&self, path: &str, body: Value) -> anyhow::Result<Value> {
        self.call(reqwest::Method::POST, path, Some(body)).await
    }
}

fn id_of(value: &Value) -> anyhow::Result<Uuid> {
    Ok(value
        .as_str()
        .with_context(|| format!("not an ID: {value}"))?
        .parse()?)
}

async fn wait_for(what: &str, mut done: impl AsyncFnMut() -> bool) -> anyhow::Result<()> {
    let started = Instant::now();
    while !done().await {
        ensure!(
            started.elapsed() < Duration::from_secs(180),
            "waited too long for {what}"
        );
        sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

async fn count(db: &PgPool, sql: &'static str) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(db).await?)
}

/// The rows that would take months of use to come about, put in directly.
async fn seed(db: &PgPool) -> anyhow::Result<()> {
    let people: &[&'static str] = &[
        "INSERT INTO users (id, username, email, password_hash, is_admin) \
         SELECT uuidv7(), 'user' || n, 'user' || n || '@load.test', \
                (SELECT password_hash FROM users WHERE username = 'root'), n < 15 \
         FROM generate_series(1, 49) n",
        // Five servers for each who is not an admin.
        "INSERT INTO server_members (server_id, user_id, permissions) \
         SELECT s.id, u.id, ARRAY['console.read', 'backups.read', 'schedules.read', \
                                  'activity.read', 'startup.read'] \
         FROM (SELECT id, row_number() OVER (ORDER BY username) - 1 AS n FROM users \
               WHERE NOT is_admin) u \
         JOIN (SELECT id, row_number() OVER (ORDER BY id) - 1 AS n FROM servers) s \
           ON s.n % 200 = u.n * 5 % 200 OR s.n % 200 = u.n * 5 % 200 + 1 \
              OR s.n % 200 = u.n * 5 % 200 + 2 OR s.n % 200 = u.n * 5 % 200 + 3 \
              OR s.n % 200 = u.n * 5 % 200 + 4 \
         WHERE s.n < 200",
        "INSERT INTO schedules (id, server_id, name, cron, time_zone, enabled, next_at) \
         SELECT uuidv7(), s.id, 'nightly ' || n, '0 4 * * *', 'Europe/London', true, \
                now() + interval '1 day' \
         FROM servers s, generate_series(1, 3) n",
        "INSERT INTO schedule_tasks (schedule_id, position, kind, value, delay_seconds) \
         SELECT id, n, 'command', 'say saving', 0 FROM schedules, generate_series(1, 3) n",
        "INSERT INTO schedule_runs (id, schedule_id, scheduled_for, tasks, tasks_begun, status, \
                                    created_at, finished_at) \
         SELECT uuidv7(-n * interval '1 day'), id, now() - n * interval '1 day', '[]', 3, \
                'succeeded', now() - n * interval '1 day', now() - n * interval '1 day' \
         FROM schedules, generate_series(1, 20) n",
        "INSERT INTO backups (id, server_id, node_id, name, scheduled, status, size_bytes, \
                              sha256, created_at, finished_at) \
         SELECT uuidv7(-n * interval '1 day'), id, node_id, 'backup ' || n, true, 'complete', \
                104857600, decode(repeat('ab', 32), 'hex'), now() - n * interval '1 day', \
                now() - n * interval '1 day' \
         FROM servers, generate_series(1, 10) n",
    ];
    for sql in people {
        sqlx::query(*sql).execute(db).await.context(*sql)?;
    }
    // A month of the log: most of it about servers, and one line in 5,000 that a search finds.
    sqlx::query(
        "WITH s AS (SELECT array_agg(id ORDER BY id) AS ids FROM servers), \
              u AS (SELECT array_agg(id ORDER BY username) AS ids, \
                           array_agg(username ORDER BY username) AS names FROM users) \
         INSERT INTO audit_log (id, created_at, category, area, action, actor_kind, actor_id, \
                                actor_name, target_kind, target_id, target_name, server_id, ip) \
         SELECT uuidv7(-back * interval '26 seconds'), now() - back * interval '26 seconds', \
                CASE WHEN n % 10 < 8 THEN 'server' WHEN n % 10 = 8 THEN 'sign_in' \
                     ELSE 'admin' END, \
                CASE WHEN n % 10 < 8 THEN (ARRAY['power', 'files', 'console', 'settings'])[n % 4 + 1] \
                     END, \
                CASE WHEN n % 10 < 8 THEN 'power.start' WHEN n % 10 = 8 THEN 'auth.login' \
                     ELSE 'node.update' END, \
                'user', u.ids[n % 50 + 1], u.names[n % 50 + 1], \
                CASE WHEN n % 10 < 8 THEN 'server' END, \
                CASE WHEN n % 10 < 8 THEN s.ids[n % 1000 + 1] END, \
                CASE WHEN n % 5000 = 0 THEN 'rare-needle' ELSE 'server ' || n % 1000 END, \
                CASE WHEN n % 10 < 8 THEN s.ids[n % 1000 + 1] END, \
                '192.0.2.' || n % 250 \
         FROM generate_series(1, $1) n CROSS JOIN LATERAL (SELECT $1 - n + 1 AS back) b, s, u",
    )
    .bind(i32::try_from(AUDIT_ENTRIES)?)
    .execute(db)
    .await
    .context("audit entries")?;
    // As autovacuum would have by now.
    sqlx::query("VACUUM ANALYZE").execute(db).await?;
    Ok(())
}

/// Warnings and errors in the panel's log from `offset` on, and how many lines there are.
fn log_since(path: &Path, offset: usize) -> (usize, BTreeMap<String, usize>, usize) {
    let log = std::fs::read_to_string(path).unwrap_or_default();
    let new = log.get(offset..).unwrap_or_default();
    let mut bad = BTreeMap::new();
    for line in new.lines() {
        if line.contains("WARN") || line.contains("ERROR") {
            // Without the time and the colours, and the IDs that make each line its own.
            let text: String = line
                .split_once("Z ")
                .map_or(line, |(_, rest)| rest)
                .chars()
                .take(90)
                .collect();
            *bad.entry(text).or_insert(0) += 1;
        }
    }
    (new.lines().count(), bad, log.len())
}

fn print_log(what: &str, path: &Path, offset: usize) -> usize {
    let (lines, bad, end) = log_since(path, offset);
    let total: usize = bad.values().sum();
    println!("Panel log {what}: {lines} lines, {total} warnings or errors");
    let mut bad: Vec<_> = bad.into_iter().collect();
    bad.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    for (text, count) in bad.into_iter().take(5) {
        println!("  {count} x {text}");
    }
    end
}

fn seconds(name: &str, otherwise: u64) -> Duration {
    let set = std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok());
    Duration::from_secs(set.unwrap_or(otherwise))
}

async fn run() -> anyhow::Result<Vec<String>> {
    let setup = {
        let data = tempfile::tempdir()?;
        Setup {
            binary: std::env::var_os("KUROGANE_BIN")
                .context("set KUROGANE_BIN to a release build of the panel")?
                .into(),
            database: std::env::var("DATABASE_URL").context("set DATABASE_URL")?,
            log: data.path().join("panel.log"),
            data,
            http: free_port()?,
            nodes: free_port()?,
        }
    };
    let measured = seconds("LOAD_SECONDS", 180);
    let warm_up = seconds("LOAD_WARMUP", 40);
    let panel = Arc::new(Panel {
        url: format!("http://127.0.0.1:{}", setup.http),
        origin: format!("http://localhost:{}", setup.http),
    });
    println!("Load average before: {}", load_average());

    setup.create_admin()?;
    let db = kurogane_db::connect(&setup.database).await?;
    // The simulated people have passwords only. Set before the panel makes any session.
    sqlx::query("UPDATE sign_in_rules SET require_two_factor = 'nobody'")
        .execute(&db)
        .await?;
    let mut process = setup.start()?;
    Api::healthy(&panel).await?;
    let admin = Api::sign_in(&panel, "root").await?;

    let preparing = Instant::now();
    let authority = std::fs::read_to_string(setup.data.path().join("node-ca/ca.crt.pem"))?;
    let counts = Arc::new(node::Counts::default());
    let mut nodes = Vec::new();
    for number in 0..NODES {
        let body = json!({ "name": format!("node-{number:02}"), "public_address": "203.0.113.10" });
        let created = admin.post("/admin/nodes", body).await?;
        let id = id_of(&created["node"]["id"])?;
        let ports = json!({ "ip": "127.0.0.1", "ports": "25565-25600" });
        admin
            .post(&format!("/admin/nodes/{id}/allocations"), ports)
            .await?;
        let token = created["enrollment"]["token"]
            .as_str()
            .context("no token")?;
        let address = format!("127.0.0.1:{}", setup.nodes);
        let node = node::enroll(&address, &authority, token, counts.clone()).await?;
        tokio::spawn(node.clone().keep_connected());
        nodes.push(node);
    }
    let all_connected = || nodes.iter().all(|node| node.connected.load(Relaxed));
    wait_for("the nodes", async || all_connected()).await?;

    let templates = admin.get("/admin/templates").await?;
    let template = templates["items"]
        .as_array()
        .context("no templates")?
        .iter()
        .find(|template| template["slug"] == "minecraft-paper")
        .context("no Minecraft template")?["id"]
        .clone();
    // Server `i` is on node `i % NODES`, so that the newest of each node run too.
    let created: Vec<anyhow::Result<Uuid>> = stream::iter(0..NODES * SERVERS_PER_NODE)
        .map(|number| {
            let body = json!({
                "name": format!("server-{number:04}"),
                "template_id": template,
                "node_id": nodes[number % NODES].id,
                "limits": { "memory_bytes": 1_u64 << 30, "cpu_percent": 100,
                            "disk_bytes": 5_u64 << 30 },
                "variables": { "EULA": "true" }
            });
            let admin = &admin;
            async move {
                let reply = admin.post("/servers", body).await?;
                id_of(&reply["server"]["id"])
            }
        })
        .buffered(8)
        .collect()
        .await;
    let servers: Vec<Uuid> = created.into_iter().collect::<anyhow::Result<_>>()?;
    // A new server is wanted running, so the panel starts each one after its install.
    let states = "SELECT count(*) FROM servers WHERE observed_state = 'running'";
    wait_for("the installs and starts", async || {
        count(&db, states)
            .await
            .is_ok_and(|running| running == 1000)
    })
    .await?;
    let stopped: Vec<anyhow::Result<Value>> = stream::iter(&servers[NODES * RUNNING_PER_NODE..])
        .map(|id| {
            let admin = &admin;
            async move {
                admin
                    .post(&format!("/servers/{id}/power"), json!({ "action": "stop" }))
                    .await
            }
        })
        .buffered(8)
        .collect()
        .await;
    stopped.into_iter().collect::<anyhow::Result<Vec<_>>>()?;
    wait_for("the stops", async || {
        count(&db, states).await.is_ok_and(|running| running == 800)
    })
    .await?;
    for number in 0..NOISY {
        nodes[number % NODES].make_noisy(servers[number]);
    }
    seed(&db).await?;
    println!(
        "Set up in {:.0} s: {NODES} nodes, {} servers through the API ({} running, {NOISY} noisy); \
         {AUDIT_ENTRIES} audit entries, 10,000 backups, 3,000 schedules and 60,000 runs \
         inserted directly",
        preparing.elapsed().as_secs_f64(),
        servers.len(),
        NODES * RUNNING_PER_NODE,
    );

    let stats = Arc::new(Stats::default());
    let sockets = Arc::new(crowd::Sockets::default());
    let node_ids: Arc<Vec<Uuid>> = Arc::new(nodes.iter().map(|node| node.id).collect());
    let all_servers = Arc::new(servers.clone());
    for number in 0..PEOPLE {
        let name = match number {
            0 => "root".to_owned(),
            _ => format!("user{number}"),
        };
        let api = Api::sign_in(&panel, &name).await?;
        let is_admin = number < ADMINS;
        let own = if is_admin {
            all_servers.clone()
        } else {
            let list = api.get("/servers?limit=100").await?;
            let own: Vec<Uuid> = list["items"]
                .as_array()
                .context("no servers")?
                .iter()
                .map(|server| id_of(&server["id"]))
                .collect::<anyhow::Result<_>>()?;
            ensure!(!own.is_empty(), "{name} has no servers");
            Arc::new(own)
        };
        // Some consoles are of the noisy servers.
        let watched = if is_admin && number < NOISY {
            servers[number]
        } else {
            own[number % own.len()]
        };
        tokio::spawn(crowd::watch(
            panel.clone(),
            api.cookie.clone(),
            watched,
            sockets.clone(),
        ));
        let person = crowd::Person {
            number,
            admin: is_admin,
            cookie: api.cookie,
            servers: own,
            nodes: node_ids.clone(),
        };
        tokio::spawn(crowd::browse(person, panel.clone(), stats.clone()));
    }

    let from = Instant::now() + warm_up;
    stats.open(MEASURED, from, measured);
    println!("Warming up for {} s", warm_up.as_secs());
    tokio::time::sleep_until(from).await;
    let before = (
        sockets.dropped.load(Relaxed),
        counts.ended.load(Relaxed),
        counts.lines_sent.load(Relaxed),
        sockets.messages.load(Relaxed),
    );
    let log_at = print_log("during set-up and warm-up", &setup.log, 0);
    let load_at_start = load_average();
    println!("Measuring for {} s", measured.as_secs());
    let own = usage(std::process::id()).map_or(0.0, |usage| usage.cpu_seconds);
    report::follow(process.0.id(), measured).await;
    let dropped = sockets.dropped.load(Relaxed) - before.0;
    let lost = counts.ended.load(Relaxed) - before.1;
    let lines = counts.lines_sent.load(Relaxed) - before.2;
    let messages = sockets.messages.load(Relaxed) - before.3;
    println!(
        "Load test's own CPU, percent of one core: {:.0}",
        (usage(std::process::id()).map_or(0.0, |usage| usage.cpu_seconds) - own)
            / measured.as_secs_f64()
            * 100.0
    );
    println!(
        "Load average at start: {load_at_start}; at end: {}",
        load_average()
    );
    // Whatever was due in the window has been answered or given up on by now.
    sleep(Duration::from_secs(11)).await;

    println!("\nReads\n");
    let mut failures = stats.print(MEASURED, true);
    println!(
        "\nConsoles: {} opened, {dropped} dropped, {} messages received; nodes sent {} lines; \
         {lost} node disconnects",
        sockets.opened.load(Relaxed),
        messages,
        lines,
    );
    if sockets.opened.load(Relaxed) < PEOPLE as u64 {
        failures.push("not every console opened".into());
    }
    if dropped > 0 || lost > 0 {
        failures.push(format!("{dropped} consoles and {lost} nodes dropped"));
    }
    let log_at = print_log("while measuring", &setup.log, log_at);

    println!("\nRestart\n");
    let jobs = count(&db, "SELECT count(*) FROM jobs").await?;
    let commands = || {
        [
            &counts.applies,
            &counts.installs,
            &counts.powers,
            &counts.others,
        ]
        .map(|count| count.load(Relaxed))
    };
    let commands_before = commands();
    let welcomes = counts.welcomes.load(Relaxed);
    let asked = Instant::now();
    ensure!(
        Command::new("kill")
            .args(["-TERM", &process.0.id().to_string()])
            .status()?
            .success(),
        "could not stop the panel"
    );
    let status = process.0.wait()?;
    let stopped = asked.elapsed();
    let restarted = Instant::now();
    process = setup.start()?;
    Api::healthy(&panel).await?;
    let answering = restarted.elapsed();
    stats.open(AFTER_RESTART, Instant::now(), Duration::from_secs(40));
    wait_for("the nodes to be back", async || {
        counts.welcomes.load(Relaxed) >= welcomes + NODES as u64 && all_connected()
    })
    .await?;
    let back = restarted.elapsed();
    let overview = admin.get("/admin/overview").await?;
    println!(
        "The panel stopped in {:.2} s ({status}), answered again after {:.2} s, and all {NODES} \
         nodes were back after {:.2} s (overview: {} online)",
        stopped.as_secs_f64(),
        answering.as_secs_f64(),
        back.as_secs_f64(),
        overview["nodes"]["online"],
    );
    if overview["nodes"]["online"] != NODES {
        failures.push("not every node is online after the restart".into());
    }
    report::follow(process.0.id(), Duration::from_secs(40)).await;
    sleep(Duration::from_secs(11)).await;
    println!("\nReads due in the 40 s after the panel answered again (errors fail the run)\n");
    failures.extend(stats.print(AFTER_RESTART, false));
    let after = commands();
    println!(
        "\nSent to nodes because of the restart: {} apply, {} install, {} power, {} other; \
         {} new jobs; {} node connections",
        after[0] - commands_before[0],
        after[1] - commands_before[1],
        after[2] - commands_before[2],
        after[3] - commands_before[3],
        count(&db, "SELECT count(*) FROM jobs").await? - jobs,
        counts.welcomes.load(Relaxed) - welcomes,
    );
    let running = admin.get("/admin/overview").await?["servers"]["running"].clone();
    println!("Servers running after the restart: {running}");
    if running != NODES * RUNNING_PER_NODE {
        failures.push("servers changed state over the restart".into());
    }
    print_log("since the restart", &setup.log, log_at);
    println!("Load average after: {}", load_average());
    if let Some(keep) = std::env::var_os("LOAD_LOG") {
        std::fs::copy(&setup.log, keep)?;
    }
    drop(process);
    Ok(failures)
}

#[tokio::main]
async fn main() -> ExitCode {
    // As the panel does: the workspace is built with ring.
    #[expect(
        deprecated,
        reason = "rustls deprecates ring, which the workspace uses"
    )]
    let provider = rustls::crypto::ring::default_provider();
    let _ = provider.install_default();
    let done = match run().await {
        Ok(failures) if failures.is_empty() => Ok(()),
        Ok(failures) => {
            println!();
            for failure in failures {
                println!("FAILED: {failure}");
            }
            Err(())
        }
        Err(error) => {
            println!("FAILED: {error:#}");
            Err(())
        }
    };
    match done {
        Ok(()) => {
            println!("\nPASSED: every read's p95 is under 100 ms and nothing failed");
            ExitCode::SUCCESS
        }
        Err(()) => ExitCode::FAILURE,
    }
}
