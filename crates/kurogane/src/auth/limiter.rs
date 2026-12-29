//! Counts failed sign-ins per account and per client address, in memory.
//!
//! An attempt is counted when it is reserved, before the password is checked, and taken
//! back only if it succeeds. A live count is never evicted to make room, so inventing names
//! cannot reset anyone's count. When the account table is full, real accounts are still
//! counted, and unknown names go uncounted: no password opens them, and refusing them would
//! show which names exist. When the address table is full, new addresses are refused.

use std::{
    collections::HashMap,
    hash::Hash,
    net::{IpAddr, Ipv6Addr},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use uuid::Uuid;

const WINDOW: Duration = Duration::from_secs(15 * 60);
/// For one account from one network, so that a stranger elsewhere cannot lock someone out.
const ACCOUNT_LIMIT: usize = 10;
/// For one account from everywhere.
const ACCOUNT_TOTAL_LIMIT: usize = 100;
const IP_LIMIT: usize = 30;
const MAX_KEYS: usize = 100_000;
/// How long to wait when a table is full.
const FULL_RETRY: Duration = Duration::from_secs(60);

/// Whose failures are counted.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub enum Account {
    User(Uuid),
    /// Hashed so that every entry has the same small size.
    Unknown([u8; 32]),
}

impl Account {
    /// A name that belongs to nobody, already trimmed and lower-cased.
    #[must_use]
    pub fn unknown(name: &str) -> Self {
        Self::Unknown(Sha256::digest(name.as_bytes()).into())
    }
}

/// A counted attempt. Dropping it leaves it counted as a failure.
#[must_use]
pub struct Attempt {
    account: Account,
    ip: IpAddr,
    /// The network the account's count is kept for.
    network: IpAddr,
    at: Instant,
}

pub struct RateLimiter {
    tables: Mutex<Tables>,
}

struct Tables {
    accounts: Table<(Account, IpAddr)>,
    totals: Table<Account>,
    /// Wrong two-factor codes, wherever they come from.
    codes: Table<Uuid>,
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
    /// `Ok(false)` means it does, but the table has no room for this new key.
    fn check(&mut self, key: K, limit: usize, now: Instant) -> Result<bool, Duration> {
        let live = |at: &Instant| now.saturating_duration_since(*at) < WINDOW;
        if let Some(times) = self.entries.get_mut(&key) {
            times.retain(live);
            return match times.iter().min() {
                Some(oldest) if times.len() >= limit => {
                    Err(WINDOW - now.saturating_duration_since(*oldest))
                }
                _ => Ok(true),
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
        Ok(self.entries.len() < self.capacity)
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
                totals: Table::new(capacity),
                codes: Table::new(capacity),
                addresses: Table::new(capacity),
            }),
        }
    }

    fn tables(&self) -> std::sync::MutexGuard<'_, Tables> {
        self.tables.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts an attempt against both `account` and `ip`.
    /// At either limit nothing is counted and the error is the seconds to wait.
    pub fn reserve(&self, account: Account, ip: IpAddr, now: Instant) -> Result<Attempt, u64> {
        self.count(account, ip, network_of(ip), now)
    }

    /// As [`RateLimiter::reserve`], with one count for the account wherever the attempts come
    /// from, so that ten from anywhere reach the limit. SFTP counts like this.
    pub fn reserve_from_anywhere(
        &self,
        account: Account,
        ip: IpAddr,
        now: Instant,
    ) -> Result<Attempt, u64> {
        self.count(account, ip, IpAddr::V6(Ipv6Addr::UNSPECIFIED), now)
    }

    fn count(
        &self,
        account: Account,
        ip: IpAddr,
        network: IpAddr,
        now: Instant,
    ) -> Result<Attempt, u64> {
        let attempt = Attempt {
            account,
            ip: network_of(ip),
            network,
            at: now,
        };
        let mut tables = self.tables();
        let here = (attempt.account, attempt.network);
        let by_account = tables.accounts.check(here, ACCOUNT_LIMIT, now);
        let by_total = tables
            .totals
            .check(attempt.account, ACCOUNT_TOTAL_LIMIT, now);
        let by_ip = match tables.addresses.check(attempt.ip, IP_LIMIT, now) {
            Ok(false) => Err(FULL_RETRY),
            checked => checked,
        };
        if let Some(wait) = by_account.err().max(by_total.err()).max(by_ip.err()) {
            return Err(whole_seconds(wait));
        }
        // Real accounts are as many as the users table holds, so they always get a place.
        let real = matches!(account, Account::User(_));
        if by_account == Ok(true) || real {
            tables.accounts.record(here, now);
        }
        if by_total == Ok(true) || real {
            tables.totals.record(attempt.account, now);
        }
        tables.addresses.record(attempt.ip, now);
        Ok(attempt)
    }

    /// Whether the address is under its limit, for what only counts by address and only when it
    /// fails. The error is the seconds to wait.
    pub fn address_allowed(&self, ip: IpAddr, now: Instant) -> Result<(), u64> {
        match self.tables().addresses.check(network_of(ip), IP_LIMIT, now) {
            Ok(_) => Ok(()),
            Err(wait) => Err(whole_seconds(wait)),
        }
    }

    /// Counts a failure against an address.
    pub fn address_failed(&self, ip: IpAddr, now: Instant) {
        let ip = network_of(ip);
        let mut tables = self.tables();
        if tables.addresses.check(ip, IP_LIMIT, now) == Ok(true) {
            tables.addresses.record(ip, now);
        }
    }

    /// Counts a two-factor code against the account and the address before it is looked at.
    /// Unless [`RateLimiter::code_accepted`] follows, it stays counted as a wrong one.
    pub fn reserve_code(&self, user: Uuid, ip: IpAddr, now: Instant) -> Result<Attempt, u64> {
        let attempt = Attempt {
            account: Account::User(user),
            ip: network_of(ip),
            network: network_of(ip),
            at: now,
        };
        let mut tables = self.tables();
        let by_account = tables.codes.check(user, ACCOUNT_LIMIT, now);
        let by_ip = match tables.addresses.check(attempt.ip, IP_LIMIT, now) {
            Ok(false) => Err(FULL_RETRY),
            checked => checked,
        };
        if let Some(wait) = by_account.err().max(by_ip.err()) {
            return Err(whole_seconds(wait));
        }
        tables.codes.record(user, now);
        tables.addresses.record(attempt.ip, now);
        Ok(attempt)
    }

    /// The code was right: forgets the account's wrong codes and this attempt.
    pub fn code_accepted(&self, attempt: Attempt) {
        let mut tables = self.tables();
        if let Account::User(user) = attempt.account {
            tables.codes.entries.remove(&user);
        }
        tables.addresses.take_back(attempt.ip, attempt.at);
    }

    /// The password was right: forgets the account's failures and this attempt.
    pub fn succeeded(&self, attempt: Attempt) {
        let mut tables = self.tables();
        tables
            .accounts
            .entries
            .remove(&(attempt.account, attempt.network));
        tables.totals.entries.remove(&attempt.account);
        tables.addresses.take_back(attempt.ip, attempt.at);
    }

    /// Forgets the failures of an account that has now signed in from `ip`.
    pub fn signed_in(&self, account: Account, ip: IpAddr) {
        let mut tables = self.tables();
        tables.accounts.entries.remove(&(account, network_of(ip)));
        tables.totals.entries.remove(&account);
    }

    /// The panel could not decide, so this attempt is not a failure.
    pub fn abandoned(&self, attempt: Attempt) {
        let mut tables = self.tables();
        tables
            .accounts
            .take_back((attempt.account, attempt.network), attempt.at);
        tables.totals.take_back(attempt.account, attempt.at);
        tables.addresses.take_back(attempt.ip, attempt.at);
    }
}

/// Counts what each person does, however it turns out, to the same limit and window as a
/// sign-in name.
pub struct Quota(Mutex<Table<Uuid>>);

impl Default for Quota {
    fn default() -> Self {
        Self(Mutex::new(Table::new(MAX_KEYS)))
    }
}

impl Quota {
    /// Counts one more. At the limit nothing is counted and the error is the seconds to wait.
    pub fn take(&self, user: Uuid, now: Instant) -> Result<(), u64> {
        let mut table = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // People are as many as the users table holds, so a full table still takes them.
        table
            .check(user, ACCOUNT_LIMIT, now)
            .map_err(whole_seconds)?;
        table.record(user, now);
        Ok(())
    }
}

/// A wait as `Retry-After` gives it: rounded up, and never nothing.
fn whole_seconds(wait: Duration) -> u64 {
    (wait.as_secs() + u64::from(wait.subsec_nanos() > 0)).max(1)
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

    use uuid::Uuid;

    use super::{Account, Quota, RateLimiter, WINDOW};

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
            assert!(
                limiter
                    .reserve(Account::unknown("alice"), address(99), at)
                    .is_ok()
            );
        }
        let later = start + Duration::from_millis(100_500);
        assert_eq!(
            limiter
                .reserve(Account::unknown("alice"), address(99), later)
                .err(),
            Some(800)
        );
        assert!(
            limiter
                .reserve(Account::unknown("bob"), address(99), later)
                .is_ok()
        );
        let just_before = start + WINDOW - Duration::from_millis(1);
        assert_eq!(
            limiter
                .reserve(Account::unknown("alice"), address(99), just_before)
                .err(),
            Some(1)
        );
        // Only the oldest has left the window, so exactly one more fits.
        assert!(
            limiter
                .reserve(Account::unknown("alice"), address(99), start + WINDOW)
                .is_ok()
        );
        assert!(
            limiter
                .reserve(Account::unknown("alice"), address(99), start + WINDOW)
                .is_err()
        );
    }

    #[test]
    fn thirty_per_address_counting_ipv6_by_network() {
        let limiter = RateLimiter::default();
        let now = Instant::now();
        for n in 0..30 {
            let from = ip(&format!("2001:db8:1:2::{n:x}"));
            assert!(
                limiter
                    .reserve(Account::unknown(&format!("name{n}")), from, now)
                    .is_ok()
            );
        }
        assert!(
            limiter
                .reserve(Account::unknown("x"), ip("2001:db8:1:2:ffff::1"), now)
                .is_err()
        );
        assert!(
            limiter
                .reserve(Account::unknown("x"), ip("2001:db8:1:3::1"), now)
                .is_ok()
        );
        for n in 0..30 {
            assert!(
                limiter
                    .reserve(Account::unknown(&format!("v4-{n}")), ip("192.0.2.1"), now)
                    .is_ok()
            );
        }
        assert!(
            limiter
                .reserve(Account::unknown("y"), ip("192.0.2.2"), now)
                .is_ok()
        );
        let just_before = now + WINDOW - Duration::from_secs(1);
        assert_eq!(
            limiter
                .reserve(Account::unknown("z"), ip("192.0.2.1"), just_before)
                .err(),
            Some(1)
        );
        assert!(
            limiter
                .reserve(Account::unknown("z"), ip("192.0.2.1"), now + WINDOW)
                .is_ok()
        );
    }

    #[test]
    fn success_clears_the_account_and_does_not_count_for_the_address() {
        let limiter = RateLimiter::default();
        let now = Instant::now();
        let from = address(1);
        for _ in 0..9 {
            let _failed = limiter
                .reserve(Account::unknown("alice"), from, now)
                .expect("fits");
        }
        for _ in 0..50 {
            limiter.succeeded(
                limiter
                    .reserve(Account::unknown("alice"), from, now)
                    .expect("fits"),
            );
        }
        for n in 0..21 {
            assert!(
                limiter
                    .reserve(Account::unknown(&format!("n{n}")), from, now)
                    .is_ok(),
                "{n}"
            );
        }
        assert!(
            limiter
                .reserve(Account::unknown("alice"), from, now)
                .is_err()
        );
    }

    #[test]
    fn a_quota_is_ten_each_and_says_how_long_to_wait() {
        let quota = Quota::default();
        let start = Instant::now();
        let [one, other] = [1, 2].map(Uuid::from_u128);
        for _ in 0..10 {
            assert_eq!(quota.take(one, start), Ok(()));
        }
        let later = start + Duration::from_millis(100_500);
        assert_eq!(quota.take(one, later), Err(800));
        assert_eq!(quota.take(other, later), Ok(()));
        assert_eq!(quota.take(one, start + WINDOW), Ok(()));
    }

    #[test]
    fn a_stranger_elsewhere_does_not_lock_an_account_but_a_hundred_tries_do() {
        let limiter = RateLimiter::default();
        let now = Instant::now();
        let account = Account::User(Uuid::from_u128(1));
        for network in 0..10 {
            for _ in 0..10 {
                assert!(limiter.reserve(account, address(network), now).is_ok());
            }
            assert!(limiter.reserve(account, address(network), now).is_err());
            if network < 9 {
                let other = address(1000 + network);
                limiter.abandoned(limiter.reserve(account, other, now).expect("fits"));
            }
        }
        assert!(limiter.reserve(account, address(2000), now).is_err());
    }

    #[test]
    fn wrong_codes_count_for_the_account_from_everywhere() {
        let limiter = RateLimiter::default();
        let now = Instant::now();
        let user = Uuid::from_u128(1);
        for n in 0..9 {
            assert!(limiter.reserve_code(user, address(n), now).is_ok());
        }
        limiter.code_accepted(limiter.reserve_code(user, address(20), now).expect("fits"));
        for n in 0..10 {
            assert!(limiter.reserve_code(user, address(n), now).is_ok(), "{n}");
        }
        assert!(limiter.reserve_code(user, address(30), now).is_err());
        let other = Uuid::from_u128(2);
        assert!(limiter.reserve_code(other, address(30), now).is_ok());
    }

    #[test]
    fn abandoned_attempts_do_not_count() {
        let limiter = RateLimiter::default();
        let now = Instant::now();
        for _ in 0..100 {
            limiter.abandoned(
                limiter
                    .reserve(Account::unknown("alice"), address(1), now)
                    .expect("fits"),
            );
        }
    }

    #[test]
    fn a_full_account_table_keeps_old_counts_and_still_counts_real_accounts() {
        let limiter = RateLimiter::with_capacity(3);
        // Real addresses never fill up here; only names do.
        limiter.tables().addresses.capacity = 1000;
        let now = Instant::now();
        let [victim, late] = [1, 2].map(|n| Account::User(Uuid::from_u128(n)));
        for _ in 0..10 {
            assert!(limiter.reserve(victim, address(50), now).is_ok());
        }
        for n in 0..200 {
            let name = Account::unknown(&format!("junk{n}"));
            assert!(limiter.reserve(name, address(100 + n), now).is_ok(), "{n}");
        }
        assert_eq!(limiter.tables().accounts.entries.len(), 3);
        assert_eq!(
            limiter.reserve(victim, address(50), now).err(),
            Some(WINDOW.as_secs())
        );
        // An account first tried during the flood can sign in, and has the usual limit.
        for n in 0..10 {
            assert!(limiter.reserve(late, address(50), now).is_ok(), "{n}");
        }
        assert!(limiter.reserve(late, address(50), now).is_err());
    }

    #[test]
    fn a_full_address_table_refuses_new_addresses_until_old_ones_expire() {
        let limiter = RateLimiter::with_capacity(3);
        let now = Instant::now();
        let account = Account::User(Uuid::from_u128(1));
        for n in 0..3 {
            assert!(limiter.reserve(account, address(n), now).is_ok());
        }
        for n in 3..100 {
            assert_eq!(limiter.reserve(account, address(n), now).err(), Some(60));
        }
        assert!(limiter.reserve(account, address(0), now).is_ok());
        assert!(limiter.reserve(account, address(9), now + WINDOW).is_ok());
    }
}
