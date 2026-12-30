//! What was measured, and how it is printed.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use tokio::time::Instant;

/// A read whose p95 reaches this fails the run.
pub const TARGET: Duration = Duration::from_millis(100);

#[derive(Default)]
struct Endpoint {
    latencies: Vec<Duration>,
    errors: usize,
}

#[derive(Default)]
struct Window {
    bounds: Option<(Instant, Instant)>,
    endpoints: BTreeMap<&'static str, Endpoint>,
}

/// Two windows of time. A request counts in the one in which it was due.
#[derive(Default)]
pub struct Stats {
    windows: Mutex<[Window; 2]>,
    first_errors: Mutex<HashMap<&'static str, String>>,
}

pub const MEASURED: usize = 0;
pub const AFTER_RESTART: usize = 1;

impl Stats {
    fn windows(&self) -> MutexGuard<'_, [Window; 2]> {
        self.windows.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn open(&self, window: usize, from: Instant, length: Duration) {
        self.windows()[window].bounds = Some((from, from + length));
    }

    pub fn record(
        &self,
        label: &'static str,
        due: Instant,
        latency: Duration,
        error: Option<String>,
    ) {
        for window in self.windows().iter_mut() {
            if !window
                .bounds
                .is_some_and(|(from, to)| due >= from && due < to)
            {
                continue;
            }
            let endpoint = window.endpoints.entry(label).or_default();
            endpoint.latencies.push(latency);
            if let Some(error) = &error {
                endpoint.errors += 1;
                self.first_errors
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .entry(label)
                    .or_insert_with(|| error.chars().take(300).collect());
            }
        }
    }

    /// Prints a table and says what failed. `judge` holds reads to the target.
    pub fn print(&self, window: usize, judge: bool) -> Vec<String> {
        let mut windows = self.windows();
        let mut failures = Vec::new();
        println!("| Read | Count | Errors | p50 ms | p95 ms | p99 ms | Worst ms |");
        println!("| --- | ---: | ---: | ---: | ---: | ---: | ---: |");
        for (label, endpoint) in &mut windows[window].endpoints {
            endpoint.latencies.sort_unstable();
            let all = &endpoint.latencies;
            let at = |percent: usize| {
                let rank = (all.len() * percent).div_ceil(100).max(1);
                all.get(rank - 1).copied().unwrap_or_default()
            };
            let ms = |d: Duration| d.as_secs_f64() * 1000.0;
            println!(
                "| {label} | {} | {} | {:.1} | {:.1} | {:.1} | {:.1} |",
                all.len(),
                endpoint.errors,
                ms(at(50)),
                ms(at(95)),
                ms(at(99)),
                ms(at(100)),
            );
            if endpoint.errors > 0 {
                let first = self
                    .first_errors
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(label)
                    .cloned()
                    .unwrap_or_default();
                failures.push(format!(
                    "{label}: {} errors, first: {first}",
                    endpoint.errors
                ));
            }
            if judge && at(95) >= TARGET && !label.contains("not judged") {
                failures.push(format!("{label}: p95 {:.1} ms", ms(at(95))));
            }
        }
        if windows[window].endpoints.is_empty() {
            failures.push("nothing was measured".into());
        }
        failures
    }
}

/// The panel's memory and processor time, from `/proc`.
pub struct Usage {
    pub resident_mib: f64,
    pub cpu_seconds: f64,
}

pub fn usage(pid: u32) -> Option<Usage> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let resident: f64 = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .trim()
        .trim_end_matches(" kB")
        .parse()
        .ok()?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // After the name, which may hold spaces. Times are in hundredths of a second.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let ticks = fields.get(11)?.parse::<f64>().ok()? + fields.get(12)?.parse::<f64>().ok()?;
    Some(Usage {
        resident_mib: resident / 1024.0,
        cpu_seconds: ticks / 100.0,
    })
}

pub fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap_or_default()
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Microseconds in which some task on this machine has waited for `what`: `cpu` or `io`.
/// The load average says how much wants to run; this says whether anything was held up.
fn waited(what: &str) -> Option<u64> {
    let pressure = std::fs::read_to_string(format!("/proc/pressure/{what}")).ok()?;
    let some = pressure.lines().find(|line| line.starts_with("some "))?;
    some.rsplit_once("total=")?.1.parse().ok()
}

/// Watches the panel once a second while `length` passes, and prints what it used.
pub async fn follow(pid: u32, length: Duration) {
    let started = Instant::now();
    let Some(first) = usage(pid) else { return };
    let waits = ["cpu", "io"].map(|what| (what, waited(what)));
    let mut last = first.cpu_seconds;
    let mut last_at = started;
    let (mut peak_cpu, mut peak_memory) = (0.0_f64, first.resident_mib);
    let mut series = vec![format!("0s {:.0}", first.resident_mib)];
    let mut every = tokio::time::interval(Duration::from_secs(1));
    every.tick().await;
    let mut second = 0;
    let mut now_used = first.resident_mib;
    while started.elapsed() < length {
        every.tick().await;
        second += 1;
        let Some(now) = usage(pid) else { break };
        peak_cpu = peak_cpu.max((now.cpu_seconds - last) / last_at.elapsed().as_secs_f64() * 100.0);
        peak_memory = peak_memory.max(now.resident_mib);
        last = now.cpu_seconds;
        last_at = Instant::now();
        now_used = now.resident_mib;
        if second % 30 == 0 {
            series.push(format!("{second}s {:.0}", now.resident_mib));
        }
    }
    println!(
        "Panel memory, resident MiB: start {:.0}, end {now_used:.0}, peak {peak_memory:.0} ({})",
        first.resident_mib,
        series.join(", ")
    );
    println!(
        "Panel CPU, percent of one core: mean {:.0}, peak second {peak_cpu:.0}",
        (last - first.cpu_seconds) / started.elapsed().as_secs_f64() * 100.0
    );
    let shares: Vec<String> = waits
        .into_iter()
        .filter_map(|(what, before)| {
            let spent = waited(what)?.saturating_sub(before?);
            let share = spent as f64 / started.elapsed().as_micros() as f64 * 100.0;
            Some(format!("{what} {share:.1} %"))
        })
        .collect();
    println!(
        "Time in which something on the machine waited: {}",
        shares.join(", ")
    );
}
