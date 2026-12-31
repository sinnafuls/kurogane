//! The rules that keep game servers away from link-local addresses, where clouds serve
//! machine credentials.
//!
//! `DOCKER-USER` covers what the host forwards, and Docker leaves that chain alone. `INPUT`
//! covers addresses on the host itself. Both match only this daemon's own bridges. From a
//! private network's bridge nothing reaches the host at all.

use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::process::Command;

const BLOCKED: &str = "169.254.0.0/16";
const CHAINS: [&str; 2] = ["DOCKER-USER", "INPUT"];
/// How long iptables waits for another program's lock, and how long it has in all. Starting a
/// server waits for these rules.
const LOCK_WAIT_SECS: &str = "5";
const TIMEOUT: Duration = Duration::from_secs(10);

/// The interface of the game servers' network, the same after every restart and different for
/// each network name.
pub fn bridge_name(network: &str) -> String {
    let digest = Sha256::digest(network.as_bytes());
    let hex: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    format!("ak-{hex}")
}

/// Returns what iptables printed.
async fn iptables(args: Vec<String>) -> Result<String, String> {
    let mut command = Command::new("iptables");
    command
        .args(["-w", LOCK_WAIT_SECS])
        .args(args)
        .kill_on_drop(true);
    let output = tokio::time::timeout(TIMEOUT, command.output())
        .await
        .map_err(|_| format!("iptables did not finish within {} s", TIMEOUT.as_secs()))?
        .map_err(|e| format!("iptables could not be run: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// Adds whichever rule is missing, and moves one back that others have got ahead of. One
/// chain that fails does not keep the other from being looked after.
pub async fn ensure(network: &str) -> Result<(), String> {
    ensure_with(network, iptables).await
}

/// As [`ensure`], and nothing from this network's bridge reaches an address of the host, so
/// that it is no way to what listens there.
pub async fn ensure_private(network: &str) -> Result<(), String> {
    ensure(network).await?;
    let bridge = bridge_name(network);
    let comment = format!("akagane:{network}:host");
    let moving = format!("{comment}:moving");
    let (ours, stand_in) = (host_rule(&bridge, &comment), host_rule(&bridge, &moving));
    ensure_chain(&ours, &stand_in, "INPUT", &iptables)
        .await
        .map_err(|problem| format!("could not close the host to {bridge}: {problem}"))
}

/// Takes away the rules of a private network that is gone.
pub async fn remove_private(network: &str) -> Result<(), String> {
    let bridge = bridge_name(network);
    let blocked = format!("akagane:{network}");
    let host = format!("akagane:{network}:host");
    let rules = [
        ("DOCKER-USER", rule(&bridge, &blocked).to_vec()),
        ("INPUT", rule(&bridge, &blocked).to_vec()),
        ("INPUT", host_rule(&bridge, &host).to_vec()),
    ];
    for (chain, rule) in rules {
        let args = |action: &str, rule: &[&str]| {
            [&[action, chain], rule]
                .concat()
                .into_iter()
                .map(str::to_owned)
                .collect()
        };
        let listing = iptables(args("-S", &[])).await?;
        for _ in 0..place(&listing, &rule).0 {
            iptables(args("-D", &rule)).await?;
        }
    }
    Ok(())
}

async fn ensure_with<R, F>(network: &str, run: R) -> Result<(), String>
where
    R: Fn(Vec<String>) -> F,
    F: Future<Output = Result<String, String>>,
{
    let bridge = bridge_name(network);
    let comment = format!("akagane:{network}");
    // Stands in while the rule is moved. Rules are removed by what they say, never by their
    // number, which another program can change at any moment.
    let moving = format!("{comment}:moving");
    let (ours, stand_in) = (rule(&bridge, &comment), rule(&bridge, &moving));
    let mut problems = Vec::new();
    for chain in CHAINS {
        if let Err(problem) = ensure_chain(&ours, &stand_in, chain, &run).await {
            problems.push(format!("could not block {BLOCKED} in {chain}: {problem}"));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

fn rule<'a>(bridge: &'a str, comment: &'a str) -> [&'a str; 10] {
    [
        "-i",
        bridge,
        "-d",
        BLOCKED,
        "-m",
        "comment",
        "--comment",
        comment,
        "-j",
        "DROP",
    ]
}

fn host_rule<'a>(bridge: &'a str, comment: &'a str) -> [&'a str; 8] {
    [
        "-i",
        bridge,
        "-m",
        "comment",
        "--comment",
        comment,
        "-j",
        "DROP",
    ]
}

/// How often our rule is in a chain as `-S` lists it, and whether nothing that could accept
/// the traffic comes before it.
fn place(listing: &str, rule: &[&str]) -> (usize, bool) {
    let (mut copies, mut first, mut passable) = (0, false, false);
    for line in listing.lines() {
        let words: Vec<&str> = line
            .split_whitespace()
            .map(|w| w.trim_matches('"'))
            .collect();
        if words.first() != Some(&"-A") {
            continue;
        }
        let words = &words[2.min(words.len())..];
        // iptables lists the parts of a rule in an order of its own.
        if words.len() == rule.len() && rule.iter().all(|word| words.contains(word)) {
            copies += 1;
            first |= !passable;
        } else {
            // Everything but a refusal: an accept, a return, or a chain that may do either.
            let target = words.iter().rposition(|w| *w == "-j");
            let target = target.and_then(|at| words.get(at + 1));
            passable |= !matches!(target, Some(&("DROP" | "REJECT")));
        }
    }
    (copies, first)
}

async fn ensure_chain<R, F>(
    ours: &[&str],
    stand_in: &[&str],
    chain: &str,
    run: &R,
) -> Result<(), String>
where
    R: Fn(Vec<String>) -> F,
    F: Future<Output = Result<String, String>>,
{
    let act = |action: &str, rule: &[&str]| {
        run([&[action, chain], rule]
            .concat()
            .into_iter()
            .map(str::to_owned)
            .collect())
    };

    let listing = act("-S", &[]).await?;
    let (copies, first) = place(&listing, ours);
    let (stand_ins, _) = place(&listing, stand_in);
    if !first {
        if copies > 0 {
            act("-I", stand_in).await?;
            for _ in 0..copies {
                act("-D", ours).await?;
            }
        }
        act("-I", ours).await?;
        if copies > 0 {
            act("-D", stand_in).await?;
        }
        // The second word of a rule is its bridge.
        tracing::info!(chain, bridge = ours[1], moved = copies > 0, "added a rule");
    }
    // Left behind if the daemon stopped in the middle of a move.
    for _ in 0..stand_ins {
        act("-D", stand_in).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Mutex};

    use super::{BLOCKED, bridge_name, ensure_with};

    /// Chains as lists of rules, first rule first.
    #[derive(Default)]
    struct Fake(Mutex<HashMap<String, Vec<String>>>);

    impl Fake {
        fn run(&self, args: &[String]) -> String {
            let mut chains = self.0.lock().expect("lock");
            let rules = chains.entry(args[1].clone()).or_default();
            let spec = args[2..].join(" ");
            let guarded = rules.iter().any(|r| r.contains(BLOCKED));
            match args[0].as_str() {
                "-S" => {}
                "-I" => rules.insert(0, spec),
                "-D" => {
                    let at = rules.iter().position(|r| *r == spec).expect("such a rule");
                    rules.remove(at);
                }
                other => panic!("{other}"),
            }
            assert!(
                !guarded || rules.iter().any(|r| r.contains(BLOCKED)),
                "left without a rule"
            );
            rules
                .iter()
                .map(|r| format!("-A {} {r}\n", args[1]))
                .collect()
        }

        fn chain(&self, name: &str) -> Vec<String> {
            self.0.lock().expect("lock")[name].clone()
        }

        fn set(&self, name: &str, rules: &[&str]) {
            let rules = rules.iter().map(|r| (*r).to_owned()).collect();
            self.0.lock().expect("lock").insert(name.into(), rules);
        }
    }

    async fn ensure(fake: &Fake) -> Result<(), String> {
        ensure_with("games", |args| async move { Ok(fake.run(&args)) }).await
    }

    fn ours(comment: &str) -> String {
        let bridge = bridge_name("games");
        format!("-i {bridge} -d {BLOCKED} -m comment --comment {comment} -j DROP")
    }

    #[tokio::test]
    async fn a_rule_others_got_ahead_of_is_moved_back_without_a_gap() {
        let fake = Fake::default();
        let rule = ours("akagane:games");
        ensure(&fake).await.expect("added");
        assert_eq!(fake.chain("INPUT"), [rule.as_str()]);
        // Refusals ahead of it change nothing.
        let refusal = "-s 10.0.0.1/32 -j DROP";
        fake.set("INPUT", &[refusal, &rule]);
        ensure(&fake).await.expect("kept");
        assert_eq!(fake.chain("INPUT"), [refusal, &rule]);
        for accepting in ["-j ACCEPT", "-j RETURN", "-j ufw-before-input", "-g other"] {
            // The last was left by a move that was cut short.
            fake.set("INPUT", &[accepting, &rule, &ours("akagane:games:moving")]);
            ensure(&fake).await.expect("moved");
            assert_eq!(fake.chain("INPUT"), [rule.as_str(), accepting]);
        }
    }

    #[tokio::test]
    async fn a_chain_that_fails_does_not_keep_the_other_from_its_rule() {
        let fake = &Fake::default();
        let result = ensure_with("games", |args| async move {
            if args[1] == "DOCKER-USER" {
                Err("No chain".to_owned())
            } else {
                Ok(fake.run(&args))
            }
        })
        .await;
        assert!(result.is_err_and(|e| e.contains("DOCKER-USER") && e.contains("No chain")));
        assert_eq!(fake.chain("INPUT"), [ours("akagane:games")]);
        let both = ensure_with("games", |_| async { Err("locked".to_owned()) }).await;
        assert!(both.is_err_and(|e| e.contains("DOCKER-USER") && e.contains("INPUT")));
    }
}
