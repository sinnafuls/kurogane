//! Counts failed sign-ins per account name and per client address, in memory.
//!
//! An attempt is counted when it is reserved, before the password is checked, and taken
//! back only if it succeeds. A live count is never evicted to make room: when a table is
//! full, names and addresses not already in it are refused until old entries run out.
//! Inventing names therefore cannot reset anyone's count, or grow memory without bound.

use std::{
    collections::HashMap,
    hash::Hash,
    net::{IpAddr, Ipv6Addr},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};

const WINDOW: Duration = Duration::from_secs(15 * 60);
const ACCOUNT_LIMIT: usize = 10;
const IP_LIMIT: usize = 30;
const MAX_KEYS: usize = 100_000;
/// How long to wait when a table is full.
const FULL_RETRY: Duration = Duration::from_secs(60);

/// A counted attempt. Dropping it leaves it counted as a failure.
#[must_use]
pub struct Attempt {
    account: [u8; 32],
    ip: IpAddr,
    at: Instant,
}

pub struct RateLimiter {
    tables: Mutex<Tables>,
}

struct Tables {
    accounts: Table<[u8; 32]>,
    addresses: Table<IpAddr>,
}

struct Table<K> {
    entries: HashMap<K, Vec<Instant>>,
    capacity: usize,
    swept_at: Option<Instant>,
}

impl<K: Eq + Hash + Copy> Table<K> {
    fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            capacity,
            swept_at: None,
        }
    }

    /// Whether another attempt fits under `limit`, and if not, how long until one does.
    fn check(&mut self, key: K, limit: usize, now: Instant) -> Result<(), Duration> {
        let live = |at: &Instant| now.saturating_duration_since(*at) < WINDOW;
        if let Some(times) = self.entries.get_mut(&key) {
            times.retain(live);
            return match times.iter().min() {
                Some(oldest) if times.len() >= limit => {
                    Err(WINDOW - now.saturating_duration_since(*oldest))
                }
                _ => Ok(()),
            };
        }
        // Sweeping reads the whole table, so a flood must not trigger it on every request.
        if self.entries.len() >= self.capacity
            && self
                .swept_at
                .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(1))
        {
            self.entries.retain(|_, times| times.iter().any(live));
            self.swept_at = Some(now);
        }
        if self.entries.len() >= self.capacity {
            return Err(FULL_RETRY);
        }
        Ok(())
    }

    fn record(&mut self, key: K, at: Instant) {
        self.entries.entry(key).or_default().push(at);
    }

    fn take_back(&mut self, key: K, at: Instant) {
        if let Some(times) = self.entries.get_mut(&key) {
            if let Some(index) = times.iter().position(|t| *t == at) {
                times.swap_remove(index);
            }
            if times.is_empty() {
                self.entries.remove(&key);
            }
        }
    }
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::with_capacity(MAX_KEYS)
    }
}

impl RateLimiter {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            tables: Mutex::new(Tables {
                accounts: Table::new(capacity),
                addresses: Table::new(capacity),
            }),
        }
    }

    fn tables(&self) -> std::sync::MutexGuard<'_, Tables> {
        self.tables.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts an attempt against both `account`, already trimmed and lower-cased, and `ip`.
    /// At either limit nothing is counted and the error is the seconds to wait.
    pub fn reserve(&self, account: &str, ip: IpAddr, now: Instant) -> Result<Attempt, u64> {
        // Hashed so that every entry has the same small size.
        let attempt = Attempt {
            account: Sha256::digest(account.as_bytes()).into(),
            ip: network_of(ip),
            at: now,
        };
        let mut tables = self.tables();
        let by_account = tables.accounts.check(attempt.account, ACCOUNT_LIMIT, now);
        let by_ip = tables.addresses.check(attempt.ip, IP_LIMIT, now);
        if let Some(wait) = by_account.err().max(by_ip.err()) {
            let secs = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
            return Err(secs.max(1));
        }
        tables.accounts.record(attempt.account, now);
        tables.addresses.record(attempt.ip, now);
        Ok(attempt)
    }

    /// The password was right: forgets the account's failures and this attempt.
    pub fn succeeded(&self, attempt: Attempt) {
        let mut tables = self.tables();
        tables.accounts.entries.remove(&attempt.account);
        tables.addresses.take_back(attempt.ip, attempt.at);
    }

    /// The panel could not decide, so this attempt is not a failure.
    pub fn abandoned(&self, attempt: Attempt) {
        let mut tables = self.tables();
        tables.accounts.take_back(attempt.account, attempt.at);
        tables.addresses.take_back(attempt.ip, attempt.at);
    }
}

/// One IPv6 customer usually holds a whole /64, so that is what is counted. Expects the
/// canonical address from [`client_ip`](super::client_ip::client_ip), where an IPv4 client
/// never looks like IPv6.
fn network_of(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from_bits(ip.to_bits() & (u128::MAX << 64))),
        ip @ IpAddr::V4(_) => ip,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::IpAddr,
        time::{Duration, Instant},
    };

    use super::{RateLimiter, WINDOW};

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("address")
    }

    fn address(n: usize) -> IpAddr {
        IpAddr::from([10, 0, (n / 256) as u8, (n % 256) as u8])
    }

    #[test]
    fn ten_per_account_over_a_sliding_window() {
        let limiter = RateLimiter::default();
        let start = Instant::now();
        for n in 0..10 {
            let at = start + Duration::from_secs(n);
            assert!(limiter.reserve("alice", address(n as usize), at).is_ok());
        }
        let later = start + Duration::from_millis(100_500);
        assert_eq!(
            limiter.reserve("alice", address(99), later).err(),
            Some(800)
        );
        assert!(limiter.reserve("bob", address(99), later).is_ok());
        let just_before = start + WINDOW - Duration::from_millis(1);
        assert_eq!(
            limiter.reserve("alice", address(99), just_before).err(),
            Some(1)
        );
        // Only the oldest has left the window, so exactly one more fits.
        assert!(
            limiter
                .reserve("alice", address(99), start + WINDOW)
                .is_ok()
        );
        assert!(
            limiter
                .reserve("alice", address(99), start + WINDOW)
                .is_err()
        );
    }

    #[test]
    fn thirty_per_address_counting_ipv6_by_network() {
        let limiter = RateLimiter::default();
        let now = Instant::now();
        for n in 0..30 {
            let from = ip(&format!("2001:db8:1:2::{n:x}"));
            assert!(limiter.reserve(&format!("name{n}"), from, now).is_ok());
        }
        assert!(
            limiter
                .reserve("x", ip("2001:db8:1:2:ffff::1"), now)
                .is_err()
        );
        assert!(limiter.reserve("x", ip("2001:db8:1:3::1"), now).is_ok());
        for n in 0..30 {
            assert!(
                limiter
                    .reserve(&format!("v4-{n}"), ip("192.0.2.1"), now)
                    .is_ok()
            );
        }
        assert!(limiter.reserve("y", ip("192.0.2.2"), now).is_ok());
        let just_before = now + WINDOW - Duration::from_secs(1);
        assert_eq!(
            limiter.reserve("z", ip("192.0.2.1"), just_before).err(),
            Some(1)
        );
        assert!(limiter.reserve("z", ip("192.0.2.1"), now + WINDOW).is_ok());
    }

    #[test]
    fn success_clears_the_account_and_does_not_count_for_the_address() {
        let limiter = RateLimiter::default();
        let now = Instant::now();
        let from = address(1);
        for _ in 0..9 {
            let _failed = limiter.reserve("alice", from, now).expect("fits");
        }
        for _ in 0..50 {
            limiter.succeeded(limiter.reserve("alice", from, now).expect("fits"));
        }
        for n in 0..21 {
            assert!(limiter.reserve(&format!("n{n}"), from, now).is_ok(), "{n}");
        }
        assert!(limiter.reserve("alice", from, now).is_err());
    }

    #[test]
    fn abandoned_attempts_do_not_count() {
        let limiter = RateLimiter::default();
        let now = Instant::now();
        for _ in 0..100 {
            limiter.abandoned(limiter.reserve("alice", address(1), now).expect("fits"));
        }
    }

    #[test]
    fn a_full_table_refuses_new_names_and_keeps_old_counts() {
        let limiter = RateLimiter::with_capacity(3);
        let now = Instant::now();
        for _ in 0..10 {
            let _failed = limiter.reserve("victim", address(1), now).expect("fits");
        }
        for n in 0..2 {
            let _failed = limiter
                .reserve(&format!("junk{n}"), address(1), now)
                .expect("fits");
        }
        for n in 0..100 {
            assert!(
                limiter
                    .reserve(&format!("more{n}"), address(1), now)
                    .is_err()
            );
        }
        assert_eq!(limiter.tables().accounts.entries.len(), 3);
        assert_eq!(
            limiter.reserve("victim", address(1), now).err(),
            Some(WINDOW.as_secs())
        );
        // Room returns once the old entries leave the window.
        assert!(limiter.reserve("new", address(1), now + WINDOW).is_ok());
    }
}
