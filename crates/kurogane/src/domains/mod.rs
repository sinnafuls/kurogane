//! Friendly addresses: the DNS records of servers at Cloudflare, and the worker that keeps them.
//! Their rows are in `kurogane_db::domains`.
//!
//! A record is changed or removed only after it was read and found to be the one that was made:
//! the same ID, name, type and comment. Anything else is left as it is and forgotten.

mod cloudflare;

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use kurogane_core::domains::DomainKind;
use kurogane_db::{
    DbError,
    domains::{self as db, Credential, Domain, Record, Status},
};
use tokio::sync::{Notify, OwnedMutexGuard};
use uuid::Uuid;

pub(crate) use self::cloudflare::{Api, Cloudflare, Fault, Wanted, Zone};
use crate::{AppState, auth::limiter::Quota};

/// How often the records are compared with what they should be.
const EVERY: Duration = Duration::from_secs(3);
/// What did not work is tried less and less often, down to this.
const RETRY_AT_MOST: f64 = 60.0 * 60.0;

/// What a name says once one of its records was changed by someone else.
const NOT_OURS: &str = "A record of this name was changed at Cloudflare. It was left as it is, \
     and the panel no longer looks after it.";
const NO_TOKEN: &str = "The Cloudflare token has to be entered again.";

/// What the panel is doing about names right now. Lost when it stops, and nothing depends on
/// that.
#[derive(Default)]
pub(crate) struct Work {
    pub(crate) cloudflare: Cloudflare,
    /// Who works on which name.
    turns: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    wake: Notify,
    /// How often each person has had a token checked.
    pub(crate) tests: Quota,
}

impl Work {
    pub(crate) fn on_localhost(port: u16) -> Self {
        Self {
            cloudflare: Cloudflare::on_localhost(port),
            ..Self::default()
        }
    }

    fn of(&self, domain: Uuid) -> Arc<tokio::sync::Mutex<()>> {
        let mut all = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
        // What nobody holds or waits for is forgotten.
        all.retain(|id, turn| *id == domain || Arc::strong_count(turn) > 1);
        all.entry(domain).or_default().clone()
    }

    /// Waits until nothing else works on this name.
    pub(crate) async fn take(&self, domain: Uuid) -> OwnedMutexGuard<()> {
        self.of(domain).lock_owned().await
    }

    /// There may be something to do.
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }
}

/// The token of a credential in the clear. None once it was forgotten.
pub(crate) fn token_of(
    state: &AppState,
    credential: &Credential,
) -> anyhow::Result<Option<String>> {
    credential
        .token
        .as_deref()
        .map(|sealed| {
            let opened = state.secret_key()?.open(credential.id, sealed)?;
            Ok(String::from_utf8(opened)?)
        })
        .transpose()
}

/// The records a name is to have: the address record, and for Minecraft the `SRV` record. Each
/// is `(type, name, content, port)`.
pub(crate) fn wanted(
    hostname: &str,
    kind: DomainKind,
    target: &str,
    port: u16,
) -> Vec<(&'static str, String, String, Option<u16>)> {
    let record = match target.parse::<IpAddr>() {
        Ok(IpAddr::V4(_)) => "A",
        Ok(IpAddr::V6(_)) => "AAAA",
        Err(_) => "CNAME",
    };
    let mut all = vec![(record, hostname.to_owned(), target.to_owned(), None)];
    if kind == DomainKind::Minecraft {
        // An `SRV` record must not lead to a `CNAME`.
        let to = if record == "CNAME" { target } else { hostname };
        let name = format!("_minecraft._tcp.{hostname}");
        all.push(("SRV", name, to.to_owned(), Some(port)));
    }
    all
}

/// Whether a record there would stand in the way of one of this type and name.
pub(crate) async fn in_the_way(
    api: &Api<'_>,
    zone: &str,
    kind: &str,
    name: &str,
) -> Result<bool, Fault> {
    let there = api.records(zone, "name.exact", name).await?;
    let clashes: &[&str] = if kind == "SRV" {
        &["SRV", "CNAME"]
    } else {
        &["A", "AAAA", "CNAME"]
    };
    Ok(there
        .iter()
        .any(|record| clashes.contains(&record.kind.as_str())))
}

/// Why work on a name stopped.
pub(crate) enum Trouble {
    Cloudflare(Fault),
    /// A record that the panel did not make is where one was to be made.
    Taken,
    /// The token was forgotten or cannot be read.
    NoToken,
    Db(DbError),
}

impl Trouble {
    /// Whether trying to make the record again cannot help for now.
    pub(crate) fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Taken | Self::Cloudflare(Fault::Refused | Fault::Rejected(_) | Fault::Gone)
        )
    }

    fn say(&self) -> String {
        match self {
            Self::Cloudflare(fault) => fault.say(),
            Self::Taken => "Another record of this name is at Cloudflare.".to_owned(),
            Self::NoToken => NO_TOKEN.to_owned(),
            Self::Db(_) => "The panel could not finish this. It is tried again.".to_owned(),
        }
    }
}

impl From<Fault> for Trouble {
    fn from(fault: Fault) -> Self {
        if fault.is_clash() {
            Self::Taken
        } else {
            Self::Cloudflare(fault)
        }
    }
}

impl From<DbError> for Trouble {
    fn from(error: DbError) -> Self {
        Self::Db(error)
    }
}

/// One name and the token to work on it with.
struct Task<'a> {
    state: &'a AppState,
    api: Api<'a>,
    domain: &'a Domain,
}

impl Task<'_> {
    fn comment(record: &Record) -> String {
        format!("kurogane:{}", record.id)
    }

    fn matches(record: &Record, found: &cloudflare::Record) -> bool {
        found.kind == record.kind
            && found
                .name
                .trim_end_matches('.')
                .eq_ignore_ascii_case(&record.name)
            && found.comment.as_deref() == Some(&Self::comment(record))
    }

    /// Gives up a record that someone else changed.
    async fn forget(&self, record: &Record) -> Result<(), Trouble> {
        tracing::warn!(
            domain = %self.domain.id,
            record = %record.kind,
            "a DNS record was changed at Cloudflare; it is left as it is"
        );
        db::drop_record(&self.state.db, record.id).await?;
        Ok(())
    }

    /// The record that carries this one's comment, when the answer to making it was lost.
    async fn by_comment(&self, record: &Record) -> Result<Option<cloudflare::Record>, Trouble> {
        let comment = Self::comment(record);
        let found = self
            .api
            .records(&self.domain.zone_id, "comment.exact", &comment)
            .await?;
        // Nothing but the comment counts as found, whatever the filter let through.
        Ok(found
            .into_iter()
            .find(|found| found.comment.as_deref() == Some(&comment)))
    }

    /// Whether the record at Cloudflare is still the one that was made.
    async fn ours(&self, record: &Record, id: &str) -> Result<bool, Trouble> {
        match self.api.record(&self.domain.zone_id, id).await {
            Ok(found) => Ok(found.id == id && Self::matches(record, &found)),
            Err(Fault::Gone) => Ok(false),
            Err(fault) => Err(fault.into()),
        }
    }

    /// Changes a record that was made to what it should be.
    async fn change(
        &self,
        mut record: Record,
        content: &str,
        port: Option<u16>,
    ) -> Result<(), Trouble> {
        let Some(id) = record.record_id.clone() else {
            return Ok(());
        };
        if !self.ours(&record, &id).await? {
            return self.forget(&record).await;
        }
        let comment = Self::comment(&record);
        let wanted = Wanted {
            kind: &record.kind,
            name: &record.name,
            content,
            port,
            comment: &comment,
        };
        self.api.update(&self.domain.zone_id, &id, &wanted).await?;
        content.clone_into(&mut record.content);
        record.port = port;
        db::set_record(&self.state.db, &record).await?;
        Ok(())
    }

    async fn make(
        &self,
        mut record: Record,
        content: &str,
        port: Option<u16>,
    ) -> Result<(), Trouble> {
        if let Some(found) = self.by_comment(&record).await? {
            if !Self::matches(&record, &found) {
                return self.forget(&record).await;
            }
            record.record_id = Some(found.id);
            db::set_record(&self.state.db, &record).await?;
            return self.change(record, content, port).await;
        }
        let zone = &self.domain.zone_id;
        if in_the_way(&self.api, zone, &record.kind, &record.name).await? {
            return Err(Trouble::Taken);
        }
        content.clone_into(&mut record.content);
        record.port = port;
        db::set_record(&self.state.db, &record).await?;
        let comment = Self::comment(&record);
        let wanted = Wanted {
            kind: &record.kind,
            name: &record.name,
            content,
            port,
            comment: &comment,
        };
        record.record_id = Some(self.api.create(zone, &wanted).await?.id);
        db::set_record(&self.state.db, &record).await?;
        Ok(())
    }

    /// Removes a record from Cloudflare, if it is still the one that was made. Its row stays,
    /// without an ID.
    async fn unmake(&self, record: &mut Record) -> Result<(), Trouble> {
        let id = match &record.record_id {
            Some(id) => id.clone(),
            None => match self.by_comment(record).await? {
                Some(found) => found.id,
                None => return Ok(()),
            },
        };
        match self.api.record(&self.domain.zone_id, &id).await {
            Ok(found) if found.id == id && Self::matches(record, &found) => {
                match self.api.delete(&self.domain.zone_id, &id).await {
                    Ok(()) | Err(Fault::Gone) => {}
                    Err(fault) => return Err(fault.into()),
                }
            }
            Ok(_) => return self.forget(record).await,
            // Someone removed it already.
            Err(Fault::Gone) => {}
            Err(fault) => return Err(fault.into()),
        }
        record.record_id = None;
        db::set_record(&self.state.db, record).await?;
        Ok(())
    }

    async fn remove(&self) -> Result<(), Trouble> {
        for mut record in db::records(&self.state.db, Some(self.domain.id)).await? {
            self.unmake(&mut record).await?;
            db::drop_record(&self.state.db, record.id).await?;
        }
        db::remove(&self.state.db, self.domain.id).await?;
        Ok(())
    }

    /// Makes and changes records until they are what they should be.
    async fn keep(&self) -> Result<(), Trouble> {
        let Some((node, port)) = &self.domain.server else {
            return Ok(());
        };
        let target = self.domain.target.as_deref().unwrap_or(node);
        let wanted = wanted(&self.domain.hostname, self.domain.kind, target, *port);
        let pool = &self.state.db;
        let mut records = db::records(pool, Some(self.domain.id)).await?;

        // An address record of another type is replaced: the new one is stored first.
        let (address, name, content, _) = &wanted[0];
        let (mut old, kept): (Vec<Record>, Vec<Record>) = records
            .into_iter()
            .partition(|record| record.kind != "SRV" && record.kind != *address);
        records = kept;
        if !old.is_empty() {
            if !records.iter().any(|record| record.kind == *address) {
                let new = Record {
                    id: Uuid::now_v7(),
                    domain_id: self.domain.id,
                    record_id: None,
                    kind: (*address).to_owned(),
                    name: name.clone(),
                    content: content.clone(),
                    port: None,
                };
                db::add_record(pool, &new).await?;
                records.insert(0, new);
            }
            for record in &mut old {
                self.unmake(record).await?;
                // One that was changed by someone else is gone by now, and nothing takes its
                // place.
                let taken_over = db::records(pool, Some(self.domain.id))
                    .await?
                    .iter()
                    .all(|row| row.id != record.id);
                db::drop_record(pool, record.id).await?;
                if taken_over {
                    for new in records.iter().filter(|new| new.kind == *address) {
                        db::drop_record(pool, new.id).await?;
                    }
                    records.retain(|record| record.kind != *address);
                }
            }
        }

        for record in records {
            let Some((_, _, content, port)) = wanted.iter().find(|(kind, ..)| *kind == record.kind)
            else {
                continue;
            };
            if record.record_id.is_none() {
                if let Err(trouble) = self.make(record, content, *port).await {
                    // A name is not left with only some of its records.
                    if trouble.is_final() {
                        for mut made in db::records(pool, Some(self.domain.id)).await? {
                            if made.record_id.is_some() {
                                self.unmake(&mut made).await?;
                            }
                        }
                    }
                    return Err(trouble);
                }
            } else if record.content != *content || record.port != *port {
                self.change(record, content, *port).await?;
            }
        }
        Ok(())
    }
}

/// Whether the name has all the records it was given. One is missing when someone else changed
/// it.
fn complete(domain: &Domain, records: &[Record]) -> bool {
    records.iter().any(|record| record.kind != "SRV")
        && (domain.kind == DomainKind::Address || records.iter().any(|record| record.kind == "SRV"))
}

/// How long to wait after `attempts` failures in a row.
fn pause(attempts: i32) -> f64 {
    2_f64.powi(attempts.min(20)).min(RETRY_AT_MOST)
}

/// Does what is left to do for one name, and stores how it went. The caller holds its turn.
pub(crate) async fn reconcile(state: &AppState, id: Uuid) -> Result<(), Trouble> {
    let Some(domain) = db::domain(&state.db, id).await? else {
        return Ok(());
    };
    let done = work(state, &domain).await;
    match &done {
        Ok(()) if domain.status != Status::Deleting => {
            let records = db::records(&state.db, Some(id)).await?;
            let (status, problem) = if complete(&domain, &records) {
                (Status::Active, None)
            } else {
                (Status::Failed, Some(NOT_OURS))
            };
            db::settle(&state.db, id, status, problem, 0, 0.0).await?;
        }
        Ok(()) => {}
        Err(trouble) => {
            let attempts = domain.attempts.saturating_add(1);
            let wait = match trouble {
                Trouble::Cloudflare(Fault::Busy(wait)) => wait.as_secs_f64(),
                _ => pause(attempts),
            };
            let status = if trouble.is_final() || matches!(trouble, Trouble::NoToken) {
                Status::Failed
            } else {
                Status::Updating
            };
            let cause = match trouble {
                Trouble::Db(error) => error.to_string(),
                trouble => trouble.say(),
            };
            tracing::warn!(domain = %id, %cause, "DNS records are behind");
            db::settle(&state.db, id, status, Some(&trouble.say()), attempts, wait).await?;
        }
    }
    done
}

async fn work(state: &AppState, domain: &Domain) -> Result<(), Trouble> {
    // Without records there is nothing to ask Cloudflare for.
    if domain.status == Status::Deleting
        && db::records(&state.db, Some(domain.id)).await?.is_empty()
    {
        db::remove(&state.db, domain.id).await?;
        return Ok(());
    }
    let credential = db::credential(&state.db, domain.credential_id).await?;
    let token = match credential.map(|credential| token_of(state, &credential)) {
        Some(Ok(Some(token))) => token,
        _ => return Err(Trouble::NoToken),
    };
    let task = Task {
        state,
        api: state.domains.cloudflare.with(&token),
        domain,
    };
    if domain.status == Status::Deleting {
        task.remove().await
    } else {
        task.keep().await
    }
}

/// Whether the records as stored are not what the name should have now.
fn behind(domain: &Domain, records: &[Record]) -> bool {
    let Some((node, port)) = &domain.server else {
        return false;
    };
    let target = domain.target.as_deref().unwrap_or(node);
    let wanted = wanted(&domain.hostname, domain.kind, target, *port);
    records.iter().any(|record| {
        let same = wanted.iter().any(|(kind, _, content, port)| {
            *kind == record.kind && *content == record.content && *port == record.port
        });
        record.record_id.is_none() || !same
    })
}

/// Looks at every name and starts on those that need work.
// shortcut: reads every name each round; upgrade when a panel has thousands.
async fn round(state: &AppState) -> Result<(), DbError> {
    db::mark_orphans(&state.db).await?;
    let mut records: HashMap<Uuid, Vec<Record>> = HashMap::new();
    for record in db::records(&state.db, None).await? {
        records.entry(record.domain_id).or_default().push(record);
    }
    for domain in db::all(&state.db).await? {
        let records = records.remove(&domain.id).unwrap_or_default();
        let deleting = domain.status == Status::Deleting;
        if deleting || behind(&domain, &records) {
            if !domain.due {
                continue;
            }
            let Ok(turn) = state.domains.of(domain.id).try_lock_owned() else {
                continue;
            };
            // Each in its own task, so that a slow answer holds up no other.
            let state = state.clone();
            tokio::spawn(async move {
                // What went wrong is stored and logged there.
                let _ = reconcile(&state, domain.id).await;
                drop(turn);
            });
        } else if domain.status != Status::Active && complete(&domain, &records) {
            db::settle(&state.db, domain.id, Status::Active, None, 0, 0.0).await?;
        }
    }
    Ok(())
}

/// Keeps the records of all names from now on. Run before the panel serves.
pub fn start(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(EVERY);
        loop {
            tokio::select! {
                _ = every.tick() => {}
                () = state.domains.wake.notified() => {}
            }
            if let Err(error) = round(&state).await {
                tracing::warn!(%error, "could not look for DNS records to keep");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use kurogane_core::domains::DomainKind;

    use super::{pause, wanted};

    #[test]
    fn an_srv_record_never_leads_to_a_cname() {
        let name = "smp.example.com";
        let srv = |target: &str| {
            let all = wanted(name, DomainKind::Minecraft, target, 25570);
            (all[0].0, all[1].2.clone())
        };
        assert_eq!(srv("203.0.113.10"), ("A", name.to_owned()));
        assert_eq!(srv("2001:db8::1"), ("AAAA", name.to_owned()));
        assert_eq!(
            srv("node.example.net"),
            ("CNAME", "node.example.net".to_owned())
        );
        assert_eq!(
            wanted(name, DomainKind::Address, "203.0.113.10", 1).len(),
            1
        );
        assert!(pause(1) < pause(2));
        assert!(pause(i32::MAX) <= 3600.0);
    }
}
