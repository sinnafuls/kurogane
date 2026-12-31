//! The one stream to the panel.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use bollard::query_parameters::StatsOptionsBuilder;
use futures_util::{StreamExt, future::join_all};
use kurogane_proto::v1::{
    ConsoleBatch, Heartbeat, Hello, NodeMessage, NodeSystem, ServerState, ServerStats, Welcome,
    node_gateway_client::NodeGatewayClient, node_message, panel_message,
};
use tokio::{
    process::Command,
    sync::{Semaphore, mpsc, oneshot},
    task::JoinSet,
};
use tokio_stream::wrappers::ReceiverStream;
use tonic::Code;
use uuid::Uuid;

use crate::{
    backups,
    console::Console,
    identity::Identity,
    node::{FileReply, Leaving, Node, Queues},
    query, requests, transfer, update,
};

const HEARTBEAT: Duration = Duration::from_secs(10);
const BATCH_LINES: usize = 200;
/// A refused certificate or version does not mend itself quickly.
const REFUSED_DELAY: Duration = Duration::from_secs(60);

fn message(message: node_message::Message) -> NodeMessage {
    NodeMessage {
        message: Some(message),
    }
}

/// 1 to 30 seconds, doubling, with jitter so that nodes do not come back all at once.
fn delay(failures: u32, random: u8) -> Duration {
    let full = (1000 * (1_u64 << failures.min(5))).min(30_000);
    let jittered = full / 2 + full / 2 * u64::from(random) / 255;
    Duration::from_millis(jittered.max(1000))
}

pub async fn keep_connected(node: Arc<Node>, identity: Arc<Identity>, panel: String) {
    let mut failures = 0_u32;
    loop {
        let started = Instant::now();
        let ended = session(&node, &identity, &panel).await;
        node.shared().disconnect();
        if started.elapsed() > Duration::from_secs(60) {
            failures = 0;
        }
        let mut random = [0];
        // Without randomness the delay is only less spread out.
        let _ = getrandom::fill(&mut random);
        let mut wait = delay(failures, random[0]);
        match ended {
            Ok(()) => tracing::warn!("the panel closed the connection"),
            Err(error) => match error
                .downcast_ref::<tonic::Status>()
                .map(tonic::Status::code)
            {
                Some(Code::Unauthenticated) => {
                    tracing::error!(
                        "the panel does not accept this node's certificate; was the node \
                         revoked? Enrol it again with a new token"
                    );
                    wait = REFUSED_DELAY;
                }
                Some(Code::FailedPrecondition) => {
                    tracing::error!(%error, "the panel refused this daemon's version");
                    wait = REFUSED_DELAY;
                }
                _ => tracing::warn!(error = %format!("{error:#}"), "not connected to the panel"),
            },
        }
        failures = failures.saturating_add(1);
        tracing::debug!(?wait, "reconnecting");
        tokio::time::sleep(wait).await;
    }
}

async fn session(node: &Arc<Node>, identity: &Arc<Identity>, panel: &str) -> anyhow::Result<()> {
    let channel = identity.connect(panel).await?;
    let (outbound, requests) = mpsc::channel::<(NodeMessage, Leaving)>(16);
    // Tonic takes a message when it can send it, and what the message held is free then.
    let requests = ReceiverStream::new(requests).map(|(message, _)| message);
    let system = system(node).await;
    let Queues {
        controls,
        replies,
        full,
    } = {
        // Held so that no change of state falls between the snapshot and the outbox.
        let mut shared = node.shared();
        let hello = Hello {
            version: env!("CARGO_PKG_VERSION").into(),
            system: Some(system),
            servers: shared.statuses(),
            sftp: shared.sftp.clone(),
            file_jobs: shared.jobs.statuses(),
            mounts: node.engine.settings.mounts.0.clone(),
            build_sha256: node.build.clone(),
            private_networks: true,
        };
        let queue = shared.connect();
        shared.tell(node_message::Message::Hello(hello));
        queue
    };
    // Only what waits for the panel is given up when the queue is full: a command that is
    // being taken in is never cut off halfway.
    let behind = || {
        anyhow::anyhow!("gave up the connection: the panel is not reading, or Hello has changed")
    };
    // Aborted when this connection ends.
    let mut tasks = JoinSet::new();
    let (welcome, welcomed) = oneshot::channel();
    tasks.spawn(write(node.clone(), controls, replies, outbound, welcomed));
    let mut client = NodeGatewayClient::new(channel);
    let mut inbound = tokio::select! {
        () = full.cancelled() => return Err(behind()),
        connected = client.connect(requests) => connected?.into_inner(),
    };
    let mut welcome = Some(welcome);
    loop {
        let received = tokio::select! {
            () = full.cancelled() => return Err(behind()),
            received = inbound.message() => received?,
        };
        let Some(received) = received else { break };
        while tasks.try_join_next().is_some() {}
        match received.message {
            Some(panel_message::Message::Welcome(received)) => {
                if let Some(welcome) = welcome.take() {
                    tracing::info!(panel_version = ?received.version, "connected to the panel");
                    // For an `akagane update` that waits to hear of it.
                    let data_dir = &node.engine.settings.data_dir;
                    if let Err(error) = update::welcomed(data_dir, &node.build) {
                        tracing::warn!(%error, "could not record that the panel welcomed it");
                    }
                    let _ = welcome.send(received);
                    tasks.spawn(heartbeat(node.clone()));
                }
            }
            Some(panel_message::Message::SftpAccess(access)) => node.shared().answer(access),
            Some(panel_message::Message::Command(command)) => {
                let answer = node.dispatch(command).await;
                let node = node.clone();
                tasks.spawn(async move {
                    node.send(node_message::Message::Result(answer.await));
                });
            }
            // Both outlive this connection: a change or a file half moved is not cut off.
            Some(panel_message::Message::File(request)) => {
                requests::accept(node, request);
            }
            Some(panel_message::Message::Transfer(open)) => {
                // Taken now: an upload that was asked for before a move must not outlast it.
                let server = Uuid::parse_str(&open.server_id).ok();
                let files = server.and_then(|server| node.files(server));
                let (node, identity) = (node.clone(), identity.clone());
                tokio::spawn(transfer::run(node, identity, panel.to_owned(), open, files));
            }
            Some(panel_message::Message::Backup(request)) => {
                backups::accept(node, request);
            }
            Some(panel_message::Message::BackupUrl(url)) => node.shared().answer_url(url),
            Some(panel_message::Message::HostKey(request)) => backups::host_key(node, request),
            Some(panel_message::Message::Port(request)) => query::accept(node, request),
            None => {}
        }
    }
    Ok(())
}

fn plain(message: NodeMessage) -> (NodeMessage, Leaving) {
    (message, Leaving::default())
}

/// The only writer of the stream. State and results go first; console lines and file
/// replies fill the rest of the time, so a flood of either delays nothing else.
async fn write(
    node: Arc<Node>,
    mut controls: mpsc::Receiver<NodeMessage>,
    mut replies: mpsc::Receiver<FileReply>,
    outbound: mpsc::Sender<(NodeMessage, Leaving)>,
    mut welcomed: oneshot::Receiver<Welcome>,
) {
    // Hello goes before anything else is known.
    let Some(hello) = controls.recv().await else {
        return;
    };
    if outbound.send(plain(hello)).await.is_err() {
        return;
    }
    // The last line sent of each console. A server that was moved away and back has a new
    // console, which counts from the beginning again.
    let mut sent: HashMap<Uuid, (Arc<Console>, u64)> = HashMap::new();
    let mut ready = false;
    let mut changed = node.console_changed.subscribe();
    // One file reply at a time is on its way, so that little is ever ahead of a heartbeat.
    let lane = Arc::new(Semaphore::new(1));
    loop {
        while let Ok(next) = controls.try_recv() {
            if outbound.send(plain(next)).await.is_err() {
                return;
            }
        }
        let mut wrote = false;
        if let Ok(turn) = lane.clone().try_acquire_owned()
            && let Ok((reply, bytes)) = replies.try_recv()
        {
            if outbound.send((reply, [bytes, Some(turn)])).await.is_err() {
                return;
            }
            wrote = true;
        }
        if ready {
            let consoles: HashMap<Uuid, Arc<Console>> = node
                .shared()
                .servers
                .iter()
                .map(|(id, held)| (*id, held.console.clone()))
                .collect();
            sent.retain(|id, (known, _)| {
                let console = consoles.get(id);
                console.is_some_and(|console| Arc::ptr_eq(known, console))
            });
            for (id, console) in consoles {
                let (_, cursor) = sent.entry(id).or_insert_with(|| (console.clone(), 0));
                let lines = console.after(*cursor, BATCH_LINES).await;
                let Some(last) = lines.last() else { continue };
                *cursor = last.seq;
                let batch = ConsoleBatch {
                    server_id: id.to_string(),
                    lines,
                };
                if outbound
                    .send(plain(message(node_message::Message::Console(batch))))
                    .await
                    .is_err()
                {
                    return;
                }
                wrote = true;
            }
        }
        if wrote {
            continue;
        }
        let reply = async {
            let turn = lane.clone().acquire_owned().await.ok();
            (replies.recv().await, turn)
        };
        tokio::select! {
            next = controls.recv() => {
                let Some(next) = next else { return };
                if outbound.send(plain(next)).await.is_err() {
                    return;
                }
            }
            welcome = &mut welcomed, if !ready => {
                let Ok(welcome) = welcome else { return };
                for position in welcome.consoles {
                    let Ok(id) = Uuid::parse_str(&position.server_id) else { continue };
                    let console = node.shared().servers.get(&id).map(|h| h.console.clone());
                    if let Some(console) = console {
                        let last = console.continue_after(position.last_seq).await;
                        sent.insert(id, (console, last));
                    }
                }
                ready = true;
            }
            _ = changed.changed() => {}
            (next, turn) = reply => {
                let Some((next, bytes)) = next else { return };
                if outbound.send((next, [bytes, turn])).await.is_err() {
                    return;
                }
            }
        }
    }
}

async fn system(node: &Node) -> NodeSystem {
    let os = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("PRETTY_NAME="))
                .map(|name| name.trim_matches('"').to_owned())
        })
        .unwrap_or_else(|| "Linux".into());
    NodeSystem {
        os,
        arch: std::env::consts::ARCH.into(),
        cpu_cores: cores(),
        memory_bytes: memory().map_or(0, |(total, _)| total),
        disk_bytes: disk(node).await.map_or(0, |(total, _)| total),
    }
}

fn cores() -> u32 {
    std::thread::available_parallelism().map_or(1, |n| u32::try_from(n.get()).unwrap_or(u32::MAX))
}

/// Total and used memory of the machine.
fn memory() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let field = |name: &str| {
        let line = text.lines().find_map(|l| l.strip_prefix(name))?;
        let kib: u64 = line.trim().strip_suffix(" kB")?.trim().parse().ok()?;
        Some(kib * 1024)
    };
    let total = field("MemTotal:")?;
    Some((total, total.saturating_sub(field("MemAvailable:")?)))
}

/// Total and used space of the file system that holds the servers.
async fn disk(node: &Node) -> Option<(u64, u64)> {
    let output = Command::new("df")
        .args(["-B1", "--output=size,used"])
        .arg(&node.engine.settings.data_dir)
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(3), output)
        .await
        .ok()?
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let mut numbers = text.lines().nth(1)?.split_whitespace().map(str::parse);
    Some((numbers.next()?.ok()?, numbers.next()?.ok()?))
}

/// Busy and total ticks of all processors together.
fn processor_ticks() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    let ticks: Vec<u64> = text
        .lines()
        .next()?
        .split_whitespace()
        .skip(1)
        .take(8)
        .filter_map(|n| n.parse().ok())
        .collect();
    let total: u64 = ticks.iter().sum();
    // Idle and waiting for disk.
    let idle = ticks.get(3)? + ticks.get(4)?;
    Some((total - idle, total))
}

async fn heartbeat(node: Arc<Node>) {
    let mut every = tokio::time::interval(HEARTBEAT);
    // Processor time each container had used, and when it was read.
    let mut before: HashMap<String, (u64, Instant)> = HashMap::new();
    let mut ticks = processor_ticks();
    loop {
        every.tick().await;
        // A server still being set up is live too, and has no container yet.
        let live: Vec<(Uuid, Option<String>, u64)> = node
            .shared()
            .servers
            .iter()
            .filter(|(_, h)| {
                matches!(
                    h.status.state(),
                    ServerState::Starting | ServerState::Running | ServerState::Stopping
                )
            })
            .map(|(id, h)| (*id, h.container.clone(), h.disk_bytes))
            .collect();
        let readings = join_all(live.into_iter().map(|(id, container, disk_bytes)| {
            let node = node.clone();
            async move {
                let options = StatsOptionsBuilder::default()
                    .stream(false)
                    .one_shot(true)
                    .build();
                let reading = match &container {
                    Some(container) => {
                        let mut stats = node.engine.docker.stats(container, Some(options));
                        tokio::time::timeout(Duration::from_secs(3), stats.next())
                            .await
                            .ok()
                            .flatten()
                            .and_then(Result::ok)
                    }
                    None => None,
                };
                (id, container, disk_bytes, reading)
            }
        }))
        .await;
        let now = Instant::now();
        let mut seen = HashMap::new();
        let servers = readings
            .into_iter()
            .map(|(id, container, disk_bytes, reading)| {
                let mut stats = ServerStats {
                    server_id: id.to_string(),
                    disk_bytes,
                    ..Default::default()
                };
                let (Some(reading), Some(container)) = (reading, container) else {
                    return stats;
                };
                let cpu = reading
                    .cpu_stats
                    .and_then(|c| c.cpu_usage?.total_usage)
                    .unwrap_or(0);
                if let Some((used, at)) = before.get(&container) {
                    let elapsed = now.duration_since(*at).as_nanos().max(1) as f64;
                    stats.cpu_percent = cpu.saturating_sub(*used) as f64 / elapsed * 100.0;
                }
                seen.insert(container, (cpu, now));
                if let Some(memory) = reading.memory_stats {
                    // Cached files that can be dropped are not counted, as `docker stats` does.
                    let cache = memory
                        .stats
                        .as_ref()
                        .and_then(|s| s.get("inactive_file").copied())
                        .unwrap_or(0);
                    stats.memory_bytes = memory.usage.unwrap_or(0).saturating_sub(cache);
                }
                for network in reading.networks.unwrap_or_default().into_values() {
                    stats.network_received_bytes += network.rx_bytes.unwrap_or(0);
                    stats.network_sent_bytes += network.tx_bytes.unwrap_or(0);
                }
                stats
            })
            .collect();
        before = seen;
        let next = processor_ticks();
        let cpu_percent = match (ticks, next) {
            (Some((busy, total)), Some((busy_now, total_now))) if total_now > total => {
                busy_now.saturating_sub(busy) as f64 / (total_now - total) as f64
                    * f64::from(cores())
                    * 100.0
            }
            _ => 0.0,
        };
        ticks = next;
        node.send(node_message::Message::Heartbeat(Heartbeat {
            cpu_percent,
            memory_used_bytes: memory().map_or(0, |(_, used)| used),
            disk_used_bytes: disk(&node).await.map_or(0, |(_, used)| used),
            servers,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::delay;

    #[test]
    fn reconnects_wait_one_to_thirty_seconds() {
        for failures in [0, 1, 3, 5, 100] {
            for random in [0, 128, 255] {
                let seconds = delay(failures, random).as_secs_f64();
                assert!((1.0..=30.0).contains(&seconds), "{failures} {seconds}");
            }
        }
        assert_eq!(delay(100, 255).as_secs(), 30);
        assert_eq!(delay(0, 0).as_secs(), 1);
    }
}
