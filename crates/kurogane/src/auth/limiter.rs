//! Counts failed sign-ins per account and per client address, in memory.
//!
//! An attempt is counted when it is reserved, before the password is checked, and taken
//! back only if it succeeds. A live count is never evicted to make room, so inventing names
//! cannot reset anyone's count. Names that nobody has are limited like accounts, or the answer
//! would show which names exist: beyond the entries they may take, they share a fixed number of
//! counts, so that they neither grow without bound nor crowd out real accounts. When the
//! address table is full, new addresses go uncounted, since refusing them would let whoever
//! fills it shut everyone out. The limits per account and name still hold.
//!
//! One difference remains, and is accepted: once the names' own entries are taken, a shared count
//! may refuse an unknown name before its tenth try, which never happens to an account. Getting
//! there takes over 100,000 hashed tries in 15 minutes, and the alternative would let real
//! accounts be locked out.

use std::hash::{BuildHasher, RandomState};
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
/// How many counts the names that nobody has share once their own entries are taken.
const SHARED: u64 = 1 << 16;
/// How many tries at names that nobody has are recorded in one window.
const UNKNOWN_RECORDED: usize = 1_000;
/// How often the same warning is logged.
const WARN_EVERY: Duration = Duration::from_secs(60);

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
    accounts: Names<(Account, IpAddr)>,
    totals: Names<Account>,
    /// Wrong two-factor codes, wherever they come from.
    codes: Table<Uuid>,
    addresses: Table<IpAddr>,
    /// Networks whose try at an unknown name is in the audit log.
    unknown_recorded: Table<IpAddr>,
    full: Warning,
    left_out: Warning,
}

/// Lets a warning through once a minute.
#[derive(Default)]
struct Warning(Option<Instant>);

impl Warning {
    fn due(&mut self, now: Instant) -> bool {
        let due = self
            .0
            .is_none_or(|at| now.saturating_duration_since(at) >= WARN_EVERY);
        if due {
            self.0 = Some(now);
        }
        due
    }
}

impl Tables {
    /// As [`Table::check`] for an address, saying so when there is no room to count it.
    fn address(&mut self, ip: IpAddr, now: Instant) -> Result<bool, Duration> {
        let checked = self.addresses.check(ip, IP_LIMIT, now);
        if checked == Ok(false) && self.full.due(now) {
            tracing::warn!(
                "too many addresses to count them all; new ones are not limited for now"
            );
        }
        checked
    }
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
        let live = |at: &Instant| live(*at, now);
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

/// Counts by account or name. Real accounts are as many as the users table holds, so each has
/// an entry of its own. Names that nobody has are as many as anyone likes to make up: they have
/// a bounded number of entries of their own, and beyond those share a fixed number of counts, so
/// that they are limited like real accounts and do not show which names exist.
struct Names<K> {
    real: Table<K>,
    unknown: Table<K>,
    shared: Table<u64>,
    /// Says which shared count a key falls in.
    hash: Box<dyn Fn(K) -> u64 + Send + Sync>,
}

impl<K: Eq + Hash + Copy + 'static> Names<K> {
    fn new(capacity: usize, hasher: impl BuildHasher + Send + Sync + 'static) -> Self {
        Self {
            real: Table::new(capacity),
            unknown: Table::new(capacity),
            shared: Table::new(usize::try_from(SHARED).unwrap_or(usize::MAX)),
            hash: Box::new(move |key| hasher.hash_one(key)),
        }
    }

    /// The shared count that a name nobody has is kept in, or `None` for one of its own. A name
    /// stays with a shared count while that holds anything, so that room in the table does not
    /// start it afresh.
    fn shared_by(&mut self, key: K, limit: usize, now: Instant) -> Option<u64> {
        if self.unknown.entries.contains_key(&key) {
            return None;
        }
        let shared = (self.hash)(key) % SHARED;
        let in_use = self
            .shared
            .entries
            .get(&shared)
            .is_some_and(|times| times.iter().any(|at| live(*at, now)));
        (in_use || self.unknown.check(key, limit, now) != Ok(true)).then_some(shared)
    }

    /// Whether another attempt fits under `limit`, and if not, how long until one does.
    fn check(&mut self, key: K, real: bool, limit: usize, now: Instant) -> Result<(), Duration> {
        let checked = if real {
            self.real.check(key, limit, now)
        } else if let Some(shared) = self.shared_by(key, limit, now) {
            self.shared.check(shared, limit, now)
        } else {
            self.unknown.check(key, limit, now)
        };
        checked.map(drop)
    }

    fn record(&mut self, key: K, real: bool, limit: usize, now: Instant) {
        if real {
            self.real.record(key, now);
        } else if let Some(shared) = self.shared_by(key, limit, now) {
            self.shared.record(shared, now);
        } else {
            self.unknown.record(key, now);
        }
    }

    fn take_back(&mut self, key: K, at: Instant) {
        if self.real.entries.contains_key(&key) {
            self.real.take_back(key, at);
        } else if self.unknown.entries.contains_key(&key) {
            self.unknown.take_back(key, at);
        } else {
            let shared = (self.hash)(key) % SHARED;
            self.shared.take_back(shared, at);
        }
    }

    /// Forgets what the key counts for itself. A shared count is others' too, so it stays.
    fn forget(&mut self, key: K) {
        self.real.entries.remove(&key);
        self.unknown.entries.remove(&key);
    }
}

fn live(at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(at) < WINDOW
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::with_capacity(MAX_KEYS)
    }
}

impl RateLimiter {
    fn with_capacity(capacity: usize) -> Self {
        // Keyed at random, so that nobody can pick names that share a count.
        Self::with_hashers(capacity, RandomState::new(), RandomState::new())
    }

    fn with_hashers(
        capacity: usize,
        accounts: impl BuildHasher + Send + Sync + 'static,
        totals: impl BuildHasher + Send + Sync + 'static,
    ) -> Self {
        Self {
            tables: Mutex::new(Tables {
                accounts: Names::new(capacity, accounts),
                totals: Names::new(capacity, totals),
                codes: Table::new(capacity),
                addresses: Table::new(capacity),
                unknown_recorded: Table::new(capacity.min(UNKNOWN_RECORDED)),
                full: Warning::default(),
                left_out: Warning::default(),
            }),
        }
    }

    fn tables(&self) -> std::sync::MutexGuard<'_, Tables> {
        self.tables.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts an attempt against both `account` and `ip`.
    /// At either limit nothing is counted and the error is the seconds to wait.
    pub fn reserve(&self, account: Account, ip: IpAddr, now: Instant) -> Result<Attempt, u64> {
        self.count(account, ip, network_of(ip), true, now)
    }

    /// As [`RateLimiter::reserve`], without the limit for the account from everywhere: for a
    /// network that it has signed in from lately.
    pub fn reserve_known(
        &self,
        account: Account,
        ip: IpAddr,
        now: Instant,
    ) -> Result<Attempt, u64> {
        self.count(account, ip, network_of(ip), false, now)
    }

    /// Whether only the account's limit from everywhere refuses an attempt from `ip`.
    pub fn only_the_total_refuses(&self, account: Account, ip: IpAddr, now: Instant) -> bool {
        let network = network_of(ip);
        let mut tables = self.tables();
        let real = matches!(account, Account::User(_));
        tables
            .totals
            .check(account, real, ACCOUNT_TOTAL_LIMIT, now)
            .is_err()
            && tables
                .accounts
                .check((account, network), real, ACCOUNT_LIMIT, now)
                .is_ok()
            && tables.address(network, now).is_ok()
    }

    /// Whether a failed try at a name that nobody has goes into the audit log: one from each
    /// network and 1,000 in all per window.
    pub fn records_unknown(&self, ip: IpAddr, now: Instant) -> bool {
        let ip = network_of(ip);
        let mut tables = self.tables();
        let recorded = tables.unknown_recorded.check(ip, 1, now) == Ok(true);
        if recorded {
            tables.unknown_recorded.record(ip, now);
        } else if tables.left_out.due(now) {
            tracing::warn!("some sign-ins with unknown names are left out of the audit log");
        }
        recorded
    }

    /// As [`RateLimiter::reserve`], with one count for the account wherever the attempts come
    /// from, so that ten from anywhere reach the limit. SFTP counts like this.
    pub fn reserve_from_anywhere(
        &self,
        account: Account,
        ip: IpAddr,
        now: Instant,
    ) -> Result<Attempt, u64> {
        self.count(account, ip, IpAddr::V6(Ipv6Addr::UNSPECIFIED), true, now)
    }

    fn count(
        &self,
        account: Account,
        ip: IpAddr,
        network: IpAddr,
        total: bool,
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
        let real = matches!(account, Account::User(_));
        let by_account = tables.accounts.check(here, real, ACCOUNT_LIMIT, now);
        let by_total = tables
            .totals
            .check(attempt.account, real, ACCOUNT_TOTAL_LIMIT, now);
        let by_ip = tables.address(attempt.ip, now);
        let over_total = by_total.err().filter(|_| total);
        if let Some(wait) = by_account.err().max(over_total).max(by_ip.err()) {
            return Err(whole_seconds(wait));
        }
        tables.accounts.record(here, real, ACCOUNT_LIMIT, now);
        tables
            .totals
            .record(attempt.account, real, ACCOUNT_TOTAL_LIMIT, now);
        if by_ip == Ok(true) {
            tables.addresses.record(attempt.ip, now);
        }
        Ok(attempt)
    }

    /// Whether the address is under its limit, for what only counts by address and only when it
    /// fails. The error is the seconds to wait.
    pub fn address_allowed(&self, ip: IpAddr, now: Instant) -> Result<(), u64> {
        match self.tables().address(network_of(ip), now) {
            Ok(_) => Ok(()),
            Err(wait) => Err(whole_seconds(wait)),
        }
    }

    /// Counts a failure against an address.
    pub fn address_failed(&self, ip: IpAddr, now: Instant) {
        let ip = network_of(ip);
        let mut tables = self.tables();
        if tables.address(ip, now) == Ok(true) {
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
        let by_ip = tables.address(attempt.ip, now);
        if let Some(wait) = by_account.err().max(by_ip.err()) {
            return Err(whole_seconds(wait));
        }
        tables.codes.record(user, now);
        if by_ip == Ok(true) {
            tables.addresses.record(attempt.ip, now);
        }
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

    /// The panel could not decide about a code, so it is not a wrong one.
    pub fn code_abandoned(&self, attempt: Attempt) {
        let mut tables = self.tables();
        if let Account::User(user) = attempt.account {
            tables.codes.take_back(user, attempt.at);
        }
        tables.addresses.take_back(attempt.ip, attempt.at);
    }

    /// The password was right: forgets the account's failures and this attempt.
    pub fn succeeded(&self, attempt: Attempt) {
        let mut tables = self.tables();
        tables.accounts.forget((attempt.account, attempt.network));
        tables.totals.forget(attempt.account);
        tables.addresses.take_back(attempt.ip, attempt.at);
    }

    /// Forgets the failures of an account that has now signed in from `ip`.
    pub fn signed_in(&self, account: Account, ip: IpAddr) {
        let mut tables = self.tables();
        tables.accounts.forget((account, network_of(ip)));
        tables.totals.forget(account);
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
pub(crate) fn network_of(ip: IpAddr) -> IpAddr {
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

    use std::hash::{BuildHasherDefault, DefaultHasher};

    use super::{Account, Quota, RateLimiter, WINDOW, Warning};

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
        assert_eq!(limiter.tables().accounts.unknown.entries.len(), 3);
        assert_eq!(limiter.tables().accounts.real.entries.len(), 1);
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
    fn a_full_address_table_lets_new_addresses_through_and_accounts_stay_limited() {
        let limiter = RateLimiter::with_capacity(3);
        let now = Instant::now();
        let account = Account::User(Uuid::from_u128(1));
        for n in 0..3 {
            let other = Account::User(Uuid::from_u128(100 + n as u128));
            assert!(limiter.reserve(other, address(n), now).is_ok());
        }
        for _ in 0..10 {
            assert!(limiter.reserve(account, address(9), now).is_ok());
        }
        assert!(limiter.reserve(account, address(9), now).is_err());
        assert_eq!(limiter.tables().addresses.entries.len(), 3);
        limiter.address_failed(address(10), now);
        assert_eq!(limiter.address_allowed(address(10), now), Ok(()));
        for _ in 0..10 {
            assert!(
                limiter
                    .reserve_code(Uuid::from_u128(2), address(11), now)
                    .is_ok()
            );
        }
        assert!(
            limiter
                .reserve_code(Uuid::from_u128(2), address(11), now)
                .is_err()
        );
        // Those that are counted keep their limit.
        for _ in 0..40 {
            limiter.address_failed(address(0), now);
        }
        assert!(limiter.address_allowed(address(0), now).is_err());
    }

    #[test]
    fn a_warning_is_due_once_a_minute() {
        let mut warning = Warning::default();
        let start = Instant::now();
        assert!(warning.due(start));
        assert!(!warning.due(start + Duration::from_secs(59)));
        assert!(warning.due(start + Duration::from_secs(60)));
    }

    #[test]
    fn a_known_network_passes_the_total_and_nothing_else() {
        let limiter = RateLimiter::default();
        let now = Instant::now();
        let account = Account::User(Uuid::from_u128(1));
        let home = address(500);
        assert!(!limiter.only_the_total_refuses(account, home, now));
        for n in 0..100 {
            assert!(
                limiter.reserve(account, address(n / 10), now).is_ok(),
                "{n}"
            );
        }
        assert!(limiter.reserve(account, home, now).is_err());
        assert!(limiter.only_the_total_refuses(account, home, now));
        for n in 0..10 {
            assert!(limiter.reserve_known(account, home, now).is_ok(), "{n}");
        }
        assert!(limiter.reserve_known(account, home, now).is_err());
        assert!(!limiter.only_the_total_refuses(account, home, now));
        let later = now + WINDOW;
        assert!(limiter.reserve(account, address(600), later).is_ok());
    }

    #[test]
    fn unknown_names_are_recorded_once_a_network_and_a_thousand_in_all() {
        let limiter = RateLimiter::default();
        let start = Instant::now();
        assert!(limiter.records_unknown(address(0), start));
        assert!(!limiter.records_unknown(address(0), start));
        for n in 1..1000 {
            assert!(limiter.records_unknown(address(n), start), "{n}");
        }
        assert!(!limiter.records_unknown(address(1000), start));
        let later = start + WINDOW;
        assert!(limiter.records_unknown(address(1000), later));
        assert!(limiter.records_unknown(address(0), later));
    }

    #[test]
    fn with_full_tables_an_unknown_name_is_limited_like_an_account() {
        let start = Instant::now();
        for account in [Account::User(Uuid::from_u128(1)), Account::unknown("ghost")] {
            // Fixed, so that whether two of these keys share a count is not left to chance.
            let fixed = BuildHasherDefault::<DefaultHasher>::default;
            let limiter = RateLimiter::with_hashers(3, fixed(), fixed());
            limiter.tables().addresses.capacity = 1000;
            for n in 0..3 {
                let name = Account::unknown(&format!("junk{n}"));
                assert!(limiter.reserve(name, address(100 + n), start).is_ok());
            }
            // Ten from one network, and a hundred from all.
            for network in 0..10 {
                for _ in 0..10 {
                    assert!(limiter.reserve(account, address(network), start).is_ok());
                }
                assert!(limiter.reserve(account, address(network), start).is_err());
            }
            assert!(limiter.reserve(account, address(50), start).is_err());
            // One that the panel could not decide about is given back.
            let other = Account::unknown("another");
            for _ in 0..40 {
                limiter.abandoned(limiter.reserve(other, address(60), start).expect("fits"));
            }
        }
    }

    #[test]
    fn room_in_the_table_does_not_start_a_shared_count_afresh() {
        let limiter = RateLimiter::with_capacity(3);
        limiter.tables().addresses.capacity = 1000;
        let start = Instant::now();
        for n in 0..3 {
            let name = Account::unknown(&format!("junk{n}"));
            assert!(limiter.reserve(name, address(100 + n), start).is_ok());
        }
        let ghost = Account::unknown("ghost");
        let later = start + Duration::from_secs(600);
        for _ in 0..10 {
            assert!(limiter.reserve(ghost, address(1), later).is_ok());
        }
        // The junk has expired, so there is room for new entries.
        assert!(limiter.reserve(ghost, address(1), start + WINDOW).is_err());
        assert!(limiter.reserve(ghost, address(1), later + WINDOW).is_ok());
    }
}
