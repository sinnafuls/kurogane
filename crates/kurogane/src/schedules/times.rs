//! When a cron line comes in a time zone. Nothing here reads a clock.

use jiff::{
    Timestamp,
    civil::DateTime,
    tz::{AmbiguousOffset, TimeZone},
};
use time::OffsetDateTime;

use super::cron::Cron;

/// The calendar repeats after this many years, so what has not come by then never does.
const CYCLE_YEARS: i16 = 400;

/// The zone of an IANA name, from the data that is built into the panel.
pub(crate) fn zone(name: &str) -> Option<TimeZone> {
    TimeZone::get(name).ok().filter(|zone| !zone.is_unknown())
}

/// The first time after `after` that the line comes. `None` when it never does.
pub(crate) fn next_after(
    cron: &Cron,
    zone: &TimeZone,
    after: OffsetDateTime,
) -> Option<OffsetDateTime> {
    let after = Timestamp::from_second(after.unix_timestamp()).ok()?;
    let mut date = zone.to_datetime(after).date();
    let last = date.year().saturating_add(CYCLE_YEARS);
    while date.year() <= last {
        if !cron.has_month(date.month()) {
            date = date.last_of_month().tomorrow().ok()?;
            continue;
        }
        if cron.has_day(date.day(), date.weekday().to_sunday_zero_offset()) {
            // The earliest moment, which is not always that of the earliest time on the clock.
            let first = cron
                .hours()
                .flat_map(|hour| {
                    cron.minutes()
                        .map(move |minute| date.at(hour, minute, 0, 0))
                })
                .flat_map(|at| moments(cron, zone, at))
                .flatten()
                .filter(|moment| *moment > after)
                .min();
            if let Some(first) = first {
                return OffsetDateTime::from_unix_timestamp(first.as_second()).ok();
            }
        }
        date = date.tomorrow().ok()?;
    }
    None
}

/// When a time on the clock comes. A skipped one comes at the first moment after the gap, and a
/// repeated one only the first time, unless the line follows the clock.
fn moments(cron: &Cron, zone: &TimeZone, at: DateTime) -> [Option<Timestamp>; 2] {
    match zone.to_ambiguous_timestamp(at).offset() {
        AmbiguousOffset::Unambiguous { offset } => [offset.to_timestamp(at).ok(), None],
        AmbiguousOffset::Fold { before, after } => {
            let again = after.to_timestamp(at).ok();
            [
                before.to_timestamp(at).ok(),
                again.filter(|_| cron.follows_the_clock()),
            ]
        }
        AmbiguousOffset::Gap { after, .. } => {
            // Read with the later offset it falls before the change, which is the next one.
            let early = after.to_timestamp(at).ok();
            let change = early.and_then(|early| zone.following(early).next());
            [change.map(|change| change.timestamp()), None]
        }
    }
}

/// The latest time from `first`, which is one of them, up to `now`. Found by halving, so that
/// a long absence costs no more than a short one.
pub(crate) fn latest(
    cron: &Cron,
    zone: &TimeZone,
    first: OffsetDateTime,
    now: OffsetDateTime,
) -> OffsetDateTime {
    let (mut found, mut end) = (first, now);
    while let Some(next) = next_after(cron, zone, found).filter(|next| *next <= now) {
        let middle = found + (end - found) / 2;
        match next_after(cron, zone, middle) {
            _ if middle <= next => found = next,
            Some(later) if later <= now => found = later,
            _ => end = middle,
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

    use super::{Cron, latest, next_after, zone};

    fn at(text: &str) -> OffsetDateTime {
        OffsetDateTime::parse(text, &Rfc3339).expect(text)
    }

    /// The times that follow `after`.
    fn times(cron: &str, name: &str, after: &str, count: usize) -> Vec<OffsetDateTime> {
        let cron = Cron::parse(cron).expect("cron");
        let zone = zone(name).expect("zone");
        let mut last = at(after);
        (0..count)
            .map(|_| {
                last = next_after(&cron, &zone, last).expect("a time");
                last
            })
            .collect()
    }

    fn check(cron: &str, name: &str, after: &str, expected: &[&str]) {
        let expected: Vec<_> = expected.iter().map(|text| at(text)).collect();
        let got = times(cron, name, after, expected.len());
        assert_eq!(got, expected, "{cron} in {name} after {after}");
    }

    #[test]
    fn ordinary_days() {
        check(
            "30 4 * * *",
            "UTC",
            "2027-01-01T04:30:00Z",
            &["2027-01-02T04:30:00Z"],
        );
        check(
            "0 0 1 */3 *",
            "UTC",
            "2027-01-01T00:00:00Z",
            &["2027-04-01T00:00:00Z", "2027-07-01T00:00:00Z"],
        );
        check(
            "15 12 29 2 *",
            "UTC",
            "2027-01-01T00:00:00Z",
            &["2028-02-29T12:15:00Z", "2032-02-29T12:15:00Z"],
        );
        check(
            "0 9 * * mon-fri",
            "Asia/Kolkata",
            "2027-01-01T03:30:00Z",
            &["2027-01-04T03:30:00Z"],
        );
    }

    #[test]
    fn clocks_going_forward() {
        // London skips 01:00 to 02:00 at 01:00Z on 28 March 2027.
        check(
            "30 1 * * *",
            "Europe/London",
            "2027-03-27T12:00:00Z",
            &["2027-03-28T01:00:00Z", "2027-03-29T00:30:00Z"],
        );
        // Several skipped fire once, also together with the one right after the gap.
        check(
            "*/20 1,2 * * *",
            "Europe/London",
            "2027-03-28T00:00:00Z",
            &[
                "2027-03-28T01:00:00Z",
                "2027-03-28T01:20:00Z",
                "2027-03-28T01:40:00Z",
                "2027-03-29T00:00:00Z",
            ],
        );
        // New York skips 02:00 to 03:00 at 07:00Z on 14 March 2027.
        check(
            "30 2 * * *",
            "America/New_York",
            "2027-03-13T12:00:00Z",
            &["2027-03-14T07:00:00Z", "2027-03-15T06:30:00Z"],
        );
        check(
            "0 * * * *",
            "America/New_York",
            "2027-03-14T05:30:00Z",
            &[
                "2027-03-14T06:00:00Z",
                "2027-03-14T07:00:00Z",
                "2027-03-14T08:00:00Z",
            ],
        );
        // Lord Howe skips only half an hour, 02:00 to 02:30, at 15:30Z on 2 October 2027.
        check(
            "15 2 * * *",
            "Australia/Lord_Howe",
            "2027-10-02T00:00:00Z",
            &["2027-10-02T15:30:00Z", "2027-10-03T15:15:00Z"],
        );
    }

    #[test]
    fn clocks_going_back() {
        // London goes through 01:00 to 02:00 twice, from 00:00Z on 31 October 2027.
        check(
            "30 1 * * *",
            "Europe/London",
            "2027-10-30T12:00:00Z",
            &["2027-10-31T00:30:00Z", "2027-11-01T01:30:00Z"],
        );
        // Asked between the two, the second is still passed over.
        check(
            "30 1 * * *",
            "Europe/London",
            "2027-10-31T00:30:00Z",
            &["2027-11-01T01:30:00Z"],
        );
        check(
            "30 * * * *",
            "Europe/London",
            "2027-10-31T00:00:00Z",
            &[
                "2027-10-31T00:30:00Z",
                "2027-10-31T01:30:00Z",
                "2027-10-31T02:30:00Z",
            ],
        );
        check(
            "*/30 */1 * * *",
            "America/New_York",
            "2027-11-07T05:00:00Z",
            &[
                "2027-11-07T05:30:00Z",
                "2027-11-07T06:00:00Z",
                "2027-11-07T06:30:00Z",
                "2027-11-07T07:00:00Z",
            ],
        );
        check(
            "30 1 * * *",
            "America/New_York",
            "2027-11-07T00:00:00Z",
            &["2027-11-07T05:30:00Z", "2027-11-08T06:30:00Z"],
        );
        // Lord Howe repeats 01:30 to 02:00, from 14:30Z to 15:30Z on 3 April 2027.
        check(
            "45 1 * * *",
            "Australia/Lord_Howe",
            "2027-04-03T00:00:00Z",
            &["2027-04-03T14:45:00Z", "2027-04-04T15:15:00Z"],
        );
        check(
            "45 * * * *",
            "Australia/Lord_Howe",
            "2027-04-03T14:00:00Z",
            &["2027-04-03T14:45:00Z", "2027-04-03T15:15:00Z"],
        );
    }

    #[test]
    fn a_line_that_never_comes_ends_the_search() {
        for text in ["0 0 30 2 *", "0 0 31 4,6,9,11 *"] {
            let cron = Cron::parse(text).expect("cron");
            let utc = zone("UTC").expect("zone");
            let now = at("2027-01-01T00:00:00Z");
            assert_eq!(next_after(&cron, &utc, now), None, "{text}");
        }
    }

    #[test]
    fn only_names_of_zones_are_zones() {
        for name in ["", "Europe/Nowhere", "+01:00", "Etc/Unknown"] {
            assert!(zone(name).is_none(), "{name}");
        }
        assert!(zone("Europe/London").is_some());
    }

    #[test]
    fn the_latest_of_many_missed_times_is_found() {
        let cron = Cron::parse("* * * * *").expect("cron");
        let utc = zone("UTC").expect("zone");
        let first = at("2027-01-01T00:00:00Z");
        for minutes in [0, 1, 2, 7, 100_000] {
            let last = first + Duration::minutes(minutes);
            let now = last + Duration::seconds(59);
            assert_eq!(latest(&cron, &utc, first, now), last, "{minutes}");
        }
        let daily = Cron::parse("0 0 * * *").expect("cron");
        let now = at("2027-03-05T12:00:00Z");
        assert_eq!(latest(&daily, &utc, first, now), at("2027-03-05T00:00:00Z"));
    }
}
