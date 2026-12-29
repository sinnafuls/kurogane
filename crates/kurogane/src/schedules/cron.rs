//! The five fields of a cron line, as `docs/api/schedules.md` describes them. No clock, no zone.

/// Longer than any line that says something sensible.
const MAX_CHARS: usize = 256;
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// Which numbers each field takes, one bit for each.
#[derive(Debug)]
pub(crate) struct Cron {
    minutes: u64,
    hours: u64,
    days: u64,
    months: u64,
    /// Sunday is bit 0.
    weekdays: u64,
    any_hour: bool,
    any_day: bool,
    any_weekday: bool,
}

impl Cron {
    pub(crate) fn parse(text: &str) -> Result<Self, &'static str> {
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields[..] else {
            return Err("Use five fields: minute, hour, day of month, month and day of week.");
        };
        if text.len() > MAX_CHARS {
            return Err("Use at most 256 characters.");
        }
        Ok(Self {
            minutes: field(minute, 0, 59, &[]).ok_or("The minute is from 0 to 59.")?,
            hours: field(hour, 0, 23, &[]).ok_or("The hour is from 0 to 23.")?,
            days: field(day, 1, 31, &[]).ok_or("The day of the month is from 1 to 31.")?,
            months: field(month, 1, 12, &MONTHS).ok_or("The month is from 1 to 12, or jan.")?,
            weekdays: field(weekday, 0, 7, &WEEKDAYS)
                // 7 is Sunday too.
                .map(|days| (days | days >> 7) & 0x7f)
                .ok_or("The day of the week is from 0 to 7, or mon.")?,
            any_hour: hour.starts_with('*'),
            any_day: day.starts_with('*'),
            any_weekday: weekday.starts_with('*'),
        })
    }

    pub(crate) fn hours(&self) -> impl Iterator<Item = i8> {
        (0..24).filter(|n| self.hours & (1 << n) != 0)
    }

    pub(crate) fn minutes(&self) -> impl Iterator<Item = i8> {
        (0..60).filter(|n| self.minutes & (1 << n) != 0)
    }

    pub(crate) fn has_month(&self, month: i8) -> bool {
        self.months & (1 << month) != 0
    }

    /// Whether it comes on this day of a month it has. When both days are restricted, either
    /// one is enough; a field that begins with `*` is not a restriction of that kind.
    pub(crate) fn has_day(&self, day: i8, weekday: i8) -> bool {
        let day = self.days & (1 << day) != 0;
        let weekday = self.weekdays & (1 << weekday) != 0;
        if self.any_day || self.any_weekday {
            day && weekday
        } else {
            day || weekday
        }
    }

    /// Whether it follows the clock as it runs, and so comes in both of a repeated hour.
    pub(crate) fn follows_the_clock(&self) -> bool {
        self.any_hour
    }
}

/// One field: a list of `*`, numbers and ranges, the first and last kind with a step.
fn field(text: &str, min: u32, max: u32, names: &[&str]) -> Option<u64> {
    let number = |text: &str| {
        let named = names
            .iter()
            .position(|name| name.eq_ignore_ascii_case(text))
            .and_then(|at| u32::try_from(at).ok())
            .map(|at| at + min);
        named
            .or_else(|| digits(text))
            .filter(|n| (min..=max).contains(n))
    };
    let mut bits = 0;
    for item in text.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((range, step)) => (range, Some(digits(step).filter(|step| *step > 0)?)),
            None => (item, None),
        };
        let (from, to) = if range == "*" {
            (min, max)
        } else if let Some((from, to)) = range.split_once('-') {
            let from = number(from)?;
            // `fri-sun` ends at the Sunday after, which is 7.
            let to = if max == 7 && from > 0 && to.eq_ignore_ascii_case("sun") {
                7
            } else {
                number(to)?
            };
            (from, to)
        } else if step.is_none() {
            let one = number(range)?;
            (one, one)
        } else {
            return None;
        };
        if from > to {
            return None;
        }
        let step = usize::try_from(step.unwrap_or(1)).ok()?;
        for n in (from..=to).step_by(step) {
            bits |= 1 << n;
        }
    }
    Some(bits)
}

fn digits(text: &str) -> Option<u32> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::Cron;

    #[test]
    fn each_kind_of_item_is_read() {
        let minutes = |text: &str| {
            let cron = Cron::parse(&format!("{text} * * * *")).expect(text);
            cron.minutes().collect::<Vec<_>>()
        };
        for (text, expected) in [
            ("5", vec![5]),
            ("1,3,59", vec![1, 3, 59]),
            ("10-13", vec![10, 11, 12, 13]),
            ("10-20/5", vec![10, 15, 20]),
            ("*/20", vec![0, 20, 40]),
            ("*/90", vec![0]),
            ("0,30-31,*/45", vec![0, 30, 31, 45]),
        ] {
            assert_eq!(minutes(text), expected, "{text}");
        }
    }

    #[test]
    fn names_and_both_sundays_are_read() {
        let days = |text: &str| {
            let cron = Cron::parse(&format!("0 0 * * {text}")).expect(text);
            (0..7).filter(|d| cron.has_day(1, *d)).collect::<Vec<_>>()
        };
        assert_eq!(days("sun"), [0]);
        assert_eq!(days("7"), [0]);
        assert_eq!(days("0"), [0]);
        assert_eq!(days("MON-wed"), [1, 2, 3]);
        assert_eq!(days("fri-sun"), [0, 5, 6]);
        assert_eq!(days("5-7"), [0, 5, 6]);
        let cron = Cron::parse("0 0 * Jan-Mar,dec *").expect("months");
        let months: Vec<_> = (1..=12).filter(|m| cron.has_month(*m)).collect();
        assert_eq!(months, [1, 2, 3, 12]);
    }

    #[test]
    fn either_day_is_enough_only_when_both_are_restricted() {
        let has = |day: &str, weekday: &str, on: (i8, i8)| {
            let cron = Cron::parse(&format!("0 0 {day} * {weekday}")).expect("cron");
            cron.has_day(on.0, on.1)
        };
        // The 13th is a Monday, the 14th a Friday.
        assert!(has("13", "fri", (13, 1)) && has("13", "fri", (14, 5)));
        assert!(!has("13", "fri", (15, 6)));
        assert!(has("13", "*", (13, 1)) && !has("13", "*", (14, 5)));
        assert!(has("*", "fri", (14, 5)) && !has("*", "fri", (13, 1)));
        // `*/2` begins with `*`, so both have to hold.
        assert!(has("*/2", "fri", (15, 5)) && !has("*/2", "fri", (14, 5)));
    }

    #[test]
    fn what_is_not_a_cron_line_is_refused() {
        for text in [
            "",
            "* * * *",
            "* * * * * *",
            "@daily",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * 32 * *",
            "* * * 13 *",
            "* * * * 8",
            "5-1 * * * *",
            "* * * * sat-mon",
            "*/0 * * * *",
            "5/10 * * * *",
            "+5 * * * *",
            "1,,2 * * * *",
            "- * * * *",
            "* * * january *",
            "* * mon * *",
        ] {
            assert!(Cron::parse(text).is_err(), "{text}");
        }
    }
}
