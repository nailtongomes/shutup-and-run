//! A cron expression (0.3.1) for a server's `repeat.cron`: when a repeat
//! is due, read on the server's clock like `night_hours`. Five fields,
//! `minute hour day-of-month month day-of-week`, each `*`, a number, a
//! range `a-b`, a list `a,b` and a step `/n` of any of those; months and
//! days may be named (`jan`, `mon`), Sunday is 0 or 7. When both day
//! fields are restricted a day matches either, as in Vixie cron. `@hourly`,
//! `@daily` (`@midnight`), `@weekly`, `@monthly` and `@yearly`
//! (`@annually`) are the usual shorthands. Seconds, years, `L`, `W`, `#`
//! and `?` are not cron here: they are refused, never guessed.

/// The longest text taken.
pub const MAX_LEN: usize = 100;
/// How far ahead the next start is looked for: past a 29 February.
const SEARCH_DAYS: i64 = 8 * 366;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u32,
    days: u32,
    months: u16,
    /// Sunday is bit 0.
    weekdays: u8,
    /// Both day fields restricted: a day matches either.
    either_day: bool,
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

impl Cron {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.len() > MAX_LEN {
            return Err(format!("repeat.cron is longer than {MAX_LEN} characters"));
        }
        let text = match text.to_ascii_lowercase().as_str() {
            "@hourly" => "0 * * * *".to_string(),
            "@daily" | "@midnight" => "0 0 * * *".to_string(),
            "@weekly" => "0 0 * * 0".to_string(),
            "@monthly" => "0 0 1 * *".to_string(),
            "@yearly" | "@annually" => "0 0 1 1 *".to_string(),
            other => other.to_string(),
        };
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields[..] else {
            return Err(format!(
                "repeat.cron {text:?} needs five fields: minute hour day-of-month month day-of-week"
            ));
        };
        let cron = Cron {
            minutes: field(minute, "minute", 0, 59, &[])?,
            hours: field(hour, "hour", 0, 23, &[])? as u32,
            days: field(day, "day-of-month", 1, 31, &[])? as u32,
            months: field(month, "month", 1, 12, &MONTHS)? as u16,
            weekdays: {
                let bits = field(weekday, "day-of-week", 0, 7, &WEEKDAYS)?;
                // 7 is Sunday too.
                ((bits | (bits >> 7)) & 0x7f) as u8
            },
            either_day: !day.starts_with('*') && !weekday.starts_with('*'),
        };
        // A date that never comes, `0 0 30 2 *`, would wait forever.
        if cron.next_after(0, |_| 0).is_none() {
            return Err(format!("repeat.cron {text:?} never comes"));
        }
        Ok(cron)
    }

    fn day_matches(&self, day: u32, weekday: u32) -> bool {
        let dom = self.days & (1 << day) != 0;
        let dow = self.weekdays & (1 << weekday) != 0;
        if self.either_day {
            dom || dow
        } else {
            dom && dow
        }
    }

    /// The first minute after `after` (Unix seconds) that matches, on the
    /// clock `offset` gives for a time (`lending::offset_secs`). None when
    /// nothing matches for years.
    pub fn next_after(&self, after: i64, offset: impl Fn(i64) -> i64) -> Option<i64> {
        let first = after.div_euclid(60) * 60 + 60;
        let base = offset(first);
        let mut local = (first + base) / 60;
        let end = local + SEARCH_DAYS * 1440;
        while local < end {
            let days = local.div_euclid(1440);
            let (_, month, day) = civil(days);
            let weekday = (days + 4).rem_euclid(7) as u32;
            if self.months & (1 << month) == 0 || !self.day_matches(day, weekday) {
                local = (days + 1) * 1440;
                continue;
            }
            let minute_of_day = local.rem_euclid(1440);
            let (hour, minute) = (minute_of_day / 60, minute_of_day % 60);
            if self.hours & (1 << hour) == 0 {
                local = days * 1440 + (hour + 1) * 60;
                continue;
            }
            if self.minutes & (1 << minute) == 0 {
                local += 1;
                continue;
            }
            let at = local * 60 - base;
            // Across a change of the clock's offset (summer time), the same
            // local minute on the offset of that moment.
            let at = local * 60 - offset(at);
            return Some(at.max(first));
        }
        None
    }
}

/// One field as a set of bits, `min..=max`. `names` start at `min`.
fn field(text: &str, name: &str, min: u32, max: u32, names: &[&str]) -> Result<u64, String> {
    let wrong =
        || format!("repeat.cron: {name} {text:?} is not {min}-{max}, a range, a list or a step");
    let value = |part: &str| -> Result<u32, String> {
        if let Some(i) = names.iter().position(|n| *n == part) {
            return Ok(min + i as u32);
        }
        match part.parse::<u32>() {
            Ok(n) if (min..=max).contains(&n) => Ok(n),
            _ => Err(wrong()),
        }
    };
    let mut bits = 0u64;
    for item in text.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((range, step)) => match step.parse::<u32>() {
                Ok(step) if step > 0 && step <= max => (range, step),
                _ => return Err(wrong()),
            },
            None => (item, 1),
        };
        let (from, to) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            (value(a)?, value(b)?)
        } else {
            let a = value(range)?;
            // `5/15` runs from 5 to the end, as in Vixie cron.
            (a, if item.contains('/') { max } else { a })
        };
        if from > to {
            return Err(wrong());
        }
        bits |= (from..=to)
            .step_by(step as usize)
            .fold(0u64, |b, n| b | 1 << n);
    }
    Ok(bits)
}

/// The date of a day counted from 1970-01-01 (Howard Hinnant's
/// `civil_from_days`): year, month 1-12, day 1-31.
pub(crate) fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-07 00:00 UTC, a Monday.
    const MONDAY: i64 = 1_796_601_600;
    const H: i64 = 3600;
    const D: i64 = 86_400;

    fn next(text: &str, after: i64) -> i64 {
        Cron::parse(text).unwrap().next_after(after, |_| 0).unwrap()
    }

    #[test]
    fn the_calendar_is_right() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(MONDAY / D), (2026, 12, 7));
        assert_eq!(civil(11_016), (2000, 2, 29));
        assert_eq!((MONDAY / D + 4) % 7, 1, "Monday");
    }

    #[test]
    fn the_next_start_is_the_first_minute_that_matches() {
        // Every night at 23:00 on weekdays.
        let nights = "0 23 * * 1-5";
        assert_eq!(next(nights, MONDAY), MONDAY + 23 * H);
        assert_eq!(next(nights, MONDAY + 23 * H), MONDAY + D + 23 * H);
        // Friday 23:00, then Monday's.
        assert_eq!(
            next(nights, MONDAY + 4 * D + 23 * H),
            MONDAY + 7 * D + 23 * H
        );
        // Every 15 minutes, never the minute it is asked in.
        assert_eq!(next("*/15 * * * *", MONDAY + 60), MONDAY + 15 * 60);
        assert_eq!(
            next("*/15 * * * *", MONDAY + 14 * 60 + 59),
            MONDAY + 15 * 60
        );
        assert_eq!(next("* * * * *", MONDAY + 30), MONDAY + 60);
        // Names, lists, a step from a value, Sunday as 7.
        assert_eq!(
            next("30 2 * * sat,sun", MONDAY),
            MONDAY + 5 * D + 2 * H + 30 * 60
        );
        assert_eq!(next("0 3 * * 7", MONDAY), MONDAY + 6 * D + 3 * H);
        assert_eq!(next("10/20 8 * * *", MONDAY), MONDAY + 8 * H + 10 * 60);
        assert_eq!(next("0 0 1 jan *", MONDAY), 1_798_761_600, "2027-01-01");
        assert_eq!(next("@monthly", MONDAY), 1_798_761_600);
        assert_eq!(next("@weekly", MONDAY), MONDAY + 6 * D);
        // Both days restricted: the 10th or a Monday.
        assert_eq!(
            next("0 9 10 * mon", MONDAY + 10 * H),
            MONDAY + 3 * D + 9 * H
        );
        assert_eq!(
            next("0 9 10 * mon", MONDAY + 3 * D + 10 * H),
            MONDAY + 7 * D + 9 * H
        );
        // A 29 February, years ahead.
        assert_eq!(civil(next("0 0 29 2 *", MONDAY) / D), (2028, 2, 29));
    }

    #[test]
    fn it_reads_the_servers_clock() {
        // 23:00 on a clock 3 hours behind UTC is 02:00 UTC.
        let cron = Cron::parse("0 23 * * *").unwrap();
        assert_eq!(cron.next_after(MONDAY, |_| -3 * H), Some(MONDAY + 2 * H));
    }

    #[test]
    fn what_is_not_cron_is_refused() {
        for bad in [
            "",
            "* * * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * * 13 *",
            "* * * * 8",
            "5-1 * * * *",
            "*/0 * * * *",
            "L * * * *",
            "0 0 ? * *",
            "0 0 30 2 *",
            "abc * * * *",
        ] {
            assert!(Cron::parse(bad).is_err(), "{bad:?}");
        }
        assert!(Cron::parse(&"1,".repeat(60))
            .unwrap_err()
            .contains("longer"));
        assert!(Cron::parse("0 0 30 2 *").unwrap_err().contains("never"));
    }
}
