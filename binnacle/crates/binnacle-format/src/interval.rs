//! Intervals over datetimes, in local time in a zone: the ISO 8601
//! durations an `interval` bucket and a chart's live window take, where a
//! bucket starts, and how a bucket's start is named, all in milliseconds
//! since the epoch. Shared by whatever
//! buckets dates (`binnacle-group`) and whatever places buckets on a time
//! axis (`binnacle-chart`), so both read a bucket's name the same way.

use crate::{Timestamp, Zone};

/// An interval's duration: a fixed number of milliseconds, or a count of
/// a calendar unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    Millis(i64),
    Days(i64),
    Weeks(i64),
    Months(i64),
}

const DAY: i64 = 86_400_000;

/// The longest duration a step takes, in milliseconds: 10,000 years, past
/// which stepping a date could overflow.
const MAX_SPAN: i64 = 10_000 * 366 * DAY;

/// Past the widest offset any zone takes (18 hours), with an hour to spare.
const NEAR: i64 = 26 * 3_600_000;

impl Step {
    /// An ISO 8601 duration: either only a time part (`PT1H30M`, `PT15S`,
    /// `PT0.25S`, to the millisecond), a fixed length, or one calendar unit
    /// (`P1D`, `P2W`, `P1M`, `P1Y`).
    /// Anything else, a zero length, or one past 10,000 years, is none.
    pub fn parse(text: &str) -> Option<Step> {
        duration_of(text).filter(|step| step.span().is_some_and(|s| s <= MAX_SPAN))
    }

    /// The step as an ISO 8601 duration that [`Step::parse`] reads back
    /// as it: a fixed length in its largest whole unit (`PT6H`, `PT90M`,
    /// `PT0.25S`, its fraction without trailing zeros), else a calendar
    /// unit (`P1D`, `P2W`, `P3M`).
    pub fn iso(self) -> String {
        match self {
            Step::Millis(n) if n % 3_600_000 == 0 => format!("PT{}H", n / 3_600_000),
            Step::Millis(n) if n % 60_000 == 0 => format!("PT{}M", n / 60_000),
            Step::Millis(n) if n % 1000 == 0 => format!("PT{}S", n / 1000),
            Step::Millis(n) => {
                let fraction = format!("{:03}", n % 1000);
                format!("PT{}.{}S", n / 1000, fraction.trim_end_matches('0'))
            }
            Step::Days(n) => format!("P{n}D"),
            Step::Weeks(n) => format!("P{n}W"),
            Step::Months(n) => format!("P{n}M"),
        }
    }

    /// About how many milliseconds the step spans, a month counted as 31
    /// days; `None` past what an `i64` holds.
    pub fn span(self) -> Option<i64> {
        match self {
            Step::Millis(n) => Some(n),
            Step::Days(n) => n.checked_mul(DAY),
            Step::Weeks(n) => n.checked_mul(7 * DAY),
            Step::Months(n) => n.checked_mul(31 * DAY),
        }
    }

    /// The start of the bucket after the one starting at `start`.
    pub fn next(self, zone: &dyn Zone, start: i64) -> i64 {
        match self {
            Step::Millis(n) => start.saturating_add(n),
            // Past the longest such bucket (a month of 31 days, a day of
            // 25 hours) but short of the one after, whatever the zone.
            _ => {
                let past = self.span().unwrap_or(MAX_SPAN) + 7_200_000;
                interval_start(self, zone, start.saturating_add(past))
            }
        }
    }

    /// The instant one step before `ms`, in local time in `zone`: a
    /// calendar month back keeps the day of the month where it can.
    pub fn back(self, zone: &dyn Zone, ms: i64) -> i64 {
        match self {
            Step::Millis(n) => ms.saturating_sub(n),
            Step::Days(n) => local_start(zone, local(zone, ms) - n * DAY),
            Step::Weeks(n) => local_start(zone, local(zone, ms) - n * 7 * DAY),
            Step::Months(n) => {
                let at = local(zone, ms);
                let (days, of_day) = (at.div_euclid(DAY), at.rem_euclid(DAY));
                let (y, m, d) = civil_from_days(days);
                let month = y * 12 + i64::from(m) - 1 - n;
                let (y, m) = (month.div_euclid(12), month.rem_euclid(12) as u32 + 1);
                let d = d.min(days_in_month(y, m));
                local_start(zone, days_from_civil(y, m, d) * DAY + of_day)
            }
        }
    }
}

/// `text` as an ISO 8601 duration a step takes, however long.
fn duration_of(text: &str) -> Option<Step> {
    let rest = text.strip_prefix('P')?;
    let (date, time) = match rest.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (rest, None),
    };
    // Each part's count in thousandths, so seconds may take a fraction
    // to the millisecond; a whole count has none.
    let parts = |s: &str| -> Option<Vec<(i64, char, bool)>> {
        let mut out = Vec::new();
        let (mut n, mut fraction) = (String::new(), None::<String>);
        for c in s.chars() {
            let unfinished = fraction.as_ref().is_some_and(|f| f.is_empty());
            match (c, &mut fraction) {
                ('0'..='9', None) => n.push(c),
                ('0'..='9', Some(f)) if f.len() < 3 => f.push(c),
                ('.' | ',', None) if !n.is_empty() => fraction = Some(String::new()),
                ('0'..='9' | '.' | ',', _) => return None,
                _ if n.is_empty() || unfinished => return None,
                _ => {
                    let whole: i64 = std::mem::take(&mut n).parse().ok()?;
                    let f = fraction.take();
                    let thousandths = match &f {
                        Some(f) => format!("{f:0<3}").parse::<i64>().ok()?,
                        None => 0,
                    };
                    out.push((whole.checked_mul(1000)? + thousandths, c, f.is_some()));
                }
            }
        }
        (n.is_empty() && fraction.is_none()).then_some(out)
    };
    let (date, time) = (parts(date)?, parts(time.unwrap_or(""))?);
    match (date.as_slice(), time.as_slice()) {
        ([], []) => None,
        ([], time) => {
            let mut ms: i64 = 0;
            let mut last = 0;
            for &(n, unit, fraction) in time {
                let (rank, scale) = match unit {
                    'H' => (1, 3600),
                    'M' => (2, 60),
                    'S' => (3, 1),
                    _ => return None,
                };
                if rank <= last || (fraction && unit != 'S') {
                    return None;
                }
                last = rank;
                ms = ms.checked_add(n.checked_mul(scale)?)?;
            }
            (ms > 0).then_some(Step::Millis(ms))
        }
        // A calendar unit's count is whole.
        (&[(thousandths, unit, false)], []) if thousandths > 0 => {
            let n = thousandths / 1000;
            match unit {
                'D' => Some(Step::Days(n)),
                'W' => Some(Step::Weeks(n)),
                'M' => Some(Step::Months(n)),
                'Y' => Some(Step::Months(n.checked_mul(12)?)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// A built-in zone's offset in seconds east of UTC: `UTC`, `Z`, or
/// `±HH:MM`, `±HHMM` or `±HH`, at most 18 hours.
pub fn fixed_offset(name: &str) -> Option<i32> {
    if name == "UTC" || name == "Z" {
        return Some(0);
    }
    let (sign, rest) = match name.as_bytes().first()? {
        b'+' => (1, &name[1..]),
        b'-' => (-1, &name[1..]),
        _ => return None,
    };
    fn digits(s: &str) -> Option<&str> {
        (s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit())).then_some(s)
    }
    let (h, m) = match rest.len() {
        2 => (rest, "00"),
        4 => rest.split_at(2),
        5 if rest.as_bytes()[2] == b':' => (&rest[..2], &rest[3..]),
        _ => return None,
    };
    let (h, m): (i32, i32) = (digits(h)?.parse().ok()?, digits(m)?.parse().ok()?);
    (h <= 18 && m < 60).then_some(sign * (h * 3600 + m * 60))
}

/// The offset of `zone` at the instant `ms`, in milliseconds.
fn offset(zone: &dyn Zone, ms: i64) -> i64 {
    i64::from(zone.offset_at(Timestamp::from_unix_millis(ms))) * 1000
}

/// Local milliseconds since the epoch of the instant `ms` in `zone`.
pub fn local(zone: &dyn Zone, ms: i64) -> i64 {
    ms + offset(zone, ms)
}

/// The start of the bucket holding the instant `ms`: the first instant
/// whose local date-time in `zone` falls in the bucket that `ms`'s local
/// date-time falls in.
pub fn interval_start(step: Step, zone: &dyn Zone, ms: i64) -> i64 {
    let floor = local_floor(step, local(zone, ms));
    first_at_or_after(zone, floor, ms)
}

/// The first instant whose local time in `zone` is at or after the local
/// time `at` (milliseconds since the local epoch).
pub fn local_start(zone: &dyn Zone, at: i64) -> i64 {
    // No offset passes 18 hours, so this instant reads past `at`.
    first_at_or_after(zone, at, at.saturating_add(NEAR))
}

/// The local start of the bucket of the local time `at` (milliseconds
/// since the local epoch): fixed lengths and days from 1970-01-01, weeks
/// from a Monday, months from January of year 0.
fn local_floor(step: Step, at: i64) -> i64 {
    let floor = |x: i64, n: i64| x.div_euclid(n) * n;
    let day = at.div_euclid(DAY);
    match step {
        Step::Millis(n) => floor(at, n),
        Step::Days(n) => floor(day, n) * DAY,
        // 1970-01-05 was a Monday.
        Step::Weeks(n) => (floor(day - 4, 7 * n) + 4) * DAY,
        Step::Months(n) => {
            let (y, m, _) = civil_from_days(day);
            let month = floor(y * 12 + i64::from(m) - 1, n);
            let (y, m) = (month.div_euclid(12), month.rem_euclid(12) as u32 + 1);
            days_from_civil(y, m, 1) * DAY
        }
    }
}

/// The first instant whose local time in `zone` is at or after the local
/// time `floor`, where `ms`, at or after it, is one such instant.
fn first_at_or_after(zone: &dyn Zone, floor: i64, ms: i64) -> i64 {
    // Each instant that reads exactly `floor`, by an offset in force near
    // it; the earliest is the start. A skipped local time has none. This
    // assumes no zone changes its offset twice within a day of `floor`,
    // which holds for real zones.
    let near = [ms, floor, floor - NEAR, floor + NEAR];
    let mut offsets: Vec<i64> = Vec::new();
    for at in near {
        let o = offset(zone, at);
        offsets.push(o);
        offsets.push(offset(zone, floor - o));
    }
    let exact = (offsets.iter())
        .map(|o| floor - o)
        .filter(|&s| s <= ms && local(zone, s) == floor)
        .min();
    if let Some(start) = exact {
        return start;
    }
    // Skipped (the clocks went forward over it): the first instant past
    // the gap, found by halving between the instants either side.
    let (mut lo, mut hi) = (floor - offsets.iter().max().unwrap(), ms);
    lo = lo.min(hi);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if local(zone, mid) >= floor {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    hi
}

/// A bucket's start (`ms`) as its group is named: its local date-time at
/// `offset` (seconds east of UTC), to the minute, with the seconds where
/// they are not zero and the milliseconds where those are not.
pub fn bucket_label(ms: i64, offset: i32) -> String {
    let at = ms + i64::from(offset) * 1000;
    let (days, of_day) = (at.div_euclid(DAY), at.rem_euclid(DAY));
    let (y, m, d) = civil_from_days(days);
    let (secs, milli) = (of_day / 1000, of_day % 1000);
    let (h, min, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    match (s, milli) {
        (0, 0) => format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}"),
        (s, 0) => format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}"),
        (s, milli) => format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}.{milli:03}"),
    }
}

/// A bucket's name, as [`bucket_label`] writes it, read back as the local
/// time it names (milliseconds since the local epoch).
pub fn parse_bucket_label(text: &str) -> Option<i64> {
    let (date, time) = text.split_once(' ')?;
    let mut date = date.splitn(3, '-');
    let y: i64 = date.next()?.parse().ok()?;
    let m: u32 = date.next()?.parse().ok()?;
    let d: u32 = date.next()?.parse().ok()?;
    let mut time = time.splitn(3, ':');
    let h: i64 = time.next()?.parse().ok()?;
    let min: i64 = time.next()?.parse().ok()?;
    let (s, milli) = match time.next() {
        None => (0, 0),
        Some(s) => match s.split_once('.') {
            Some((s, f)) if f.len() == 3 => (s.parse().ok()?, f.parse().ok()?),
            Some(_) => return None,
            None => (s.parse().ok()?, 0),
        },
    };
    let valid = (1..=12).contains(&m)
        && (1..=days_in_month(y, m)).contains(&d)
        && (0..24).contains(&h)
        && (0..60).contains(&min)
        && (0..60).contains(&s);
    let secs = h * 3600 + min * 60 + s;
    valid.then(|| days_from_civil(y, m, d) * DAY + secs * 1000 + milli)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    (days_from_civil(ny, nm, 1) - days_from_civil(y, m, 1)) as u32
}

/// Days since 1970-01-01 of a date (Hinnant's `days_from_civil`).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date `days` after 1970-01-01 (Hinnant's `civil_from_days`).
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}
