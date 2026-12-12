//! The standard buckets a level groups by: `interval` over datetimes, in
//! local time in a zone, and `width` over numbers. A group is named by its
//! bucket's start.

use std::fmt;
use std::rc::Rc;

use binnacle_core::{Bucket, Scalar, Value};
use binnacle_format::{FixedOffset, Timestamp, Zone};

/// A host's lookup from a zone's name to the Zone it names.
type Resolver = Rc<dyn Fn(&str) -> Option<Rc<dyn Zone>>>;

/// Resolves a zone's name to the Zone it names. `UTC` and fixed offsets
/// (`+01:00`, `-0530`) are built in; any other name goes to the host's
/// resolver, if it set one.
#[derive(Clone, Default)]
pub struct Zones {
    resolver: Option<Resolver>,
}

impl fmt::Debug for Zones {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Zones")
            .field("resolver", &self.resolver.is_some())
            .finish()
    }
}

impl Zones {
    /// The built-in zones, and those `resolver` names.
    pub fn new(resolver: impl Fn(&str) -> Option<Rc<dyn Zone>> + 'static) -> Self {
        Zones {
            resolver: Some(Rc::new(resolver)),
        }
    }

    /// The Zone `name` names, if a built-in or the resolver knows it.
    pub fn resolve(&self, name: &str) -> Option<Rc<dyn Zone>> {
        if let Some(offset) = fixed(name) {
            return Some(Rc::new(FixedOffset(offset)));
        }
        self.resolver.as_ref().and_then(|r| r(name))
    }
}

/// A built-in zone's offset in seconds east of UTC: `UTC`, `Z`, or
/// `±HH:MM`, `±HHMM` or `±HH`, at most 18 hours.
fn fixed(name: &str) -> Option<i32> {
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

/// Whether `bucket` is one this crate buckets by, its parameters valid and
/// its zone, if it names one, resolved by `zones`; `dates` says whether the
/// field it buckets holds datetimes (else numbers).
pub fn buckets_by(bucket: &Bucket, dates: bool, zones: &Zones) -> bool {
    match Bucketing::parse(bucket, zones) {
        Some(Bucketing::Interval { .. }) => dates,
        Some(Bucketing::Width { .. }) => !dates,
        None => false,
    }
}

/// A bucket parsed and its zone resolved: what a level's values are
/// bucketed by.
#[derive(Clone)]
pub(crate) enum Bucketing {
    /// Numbers, by `width` from `origin`.
    Width { width: f64, origin: f64 },
    /// Datetimes, by `step` in local time in `zone`.
    Interval { step: Step, zone: Rc<dyn Zone> },
}

/// An interval's duration: a fixed number of seconds, or a count of a
/// calendar unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Seconds(i64),
    Days(i64),
    Weeks(i64),
    Months(i64),
}

/// An ISO 8601 duration a bucket takes: either only a time part
/// (`PT1H30M`, `PT15S`), a fixed length, or one calendar unit (`P1D`,
/// `P2W`, `P1M`, `P1Y`). Anything else, or a zero length, is none.
pub(crate) fn duration(text: &str) -> Option<Step> {
    duration_of(text).filter(|step| step.span().is_some_and(|s| s <= MAX_SPAN))
}

/// The longest duration a bucket takes, in seconds: 10,000 years, past
/// which bucketing a date's seconds could overflow.
const MAX_SPAN: i64 = 10_000 * 366 * 86_400;

impl Step {
    /// About how many seconds the step spans, a month counted as 31 days;
    /// `None` past what an `i64` holds.
    fn span(self) -> Option<i64> {
        match self {
            Step::Seconds(n) => Some(n),
            Step::Days(n) => n.checked_mul(86_400),
            Step::Weeks(n) => n.checked_mul(7 * 86_400),
            Step::Months(n) => n.checked_mul(31 * 86_400),
        }
    }
}

/// `text` as an ISO 8601 duration a bucket takes, however long.
fn duration_of(text: &str) -> Option<Step> {
    let rest = text.strip_prefix('P')?;
    let (date, time) = match rest.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (rest, None),
    };
    let parts = |s: &str| -> Option<Vec<(i64, char)>> {
        let mut out = Vec::new();
        let mut n = String::new();
        for c in s.chars() {
            match c {
                '0'..='9' => n.push(c),
                _ if n.is_empty() => return None,
                _ => out.push((std::mem::take(&mut n).parse().ok()?, c)),
            }
        }
        n.is_empty().then_some(out)
    };
    let (date, time) = (parts(date)?, parts(time.unwrap_or(""))?);
    match (date.as_slice(), time.as_slice()) {
        ([], []) => None,
        ([], time) => {
            let mut secs: i64 = 0;
            let mut last = 0;
            for &(n, unit) in time {
                let (rank, scale) = match unit {
                    'H' => (1, 3600),
                    'M' => (2, 60),
                    'S' => (3, 1),
                    _ => return None,
                };
                if rank <= last {
                    return None;
                }
                last = rank;
                secs = secs.checked_add(n.checked_mul(scale)?)?;
            }
            (secs > 0).then_some(Step::Seconds(secs))
        }
        (&[(n, unit)], []) if n > 0 => match unit {
            'D' => Some(Step::Days(n)),
            'W' => Some(Step::Weeks(n)),
            'M' => Some(Step::Months(n)),
            'Y' => Some(Step::Months(n.checked_mul(12)?)),
            _ => None,
        },
        _ => None,
    }
}

impl Bucketing {
    /// `bucket` as this source buckets values, if it knows its name, its
    /// parameters make sense and its zone resolves.
    pub(crate) fn parse(bucket: &Bucket, zones: &Zones) -> Option<Bucketing> {
        match (bucket.name.as_str(), bucket.params.as_slice()) {
            ("width", [width, origin @ ..]) if origin.len() <= 1 => {
                let width: f64 = width.parse().ok()?;
                let origin: f64 = match origin {
                    [o] => o.parse().ok()?,
                    _ => 0.0,
                };
                (width.is_finite() && width > 0.0 && origin.is_finite())
                    .then_some(Bucketing::Width { width, origin })
            }
            ("interval", [step, zone]) => Some(Bucketing::Interval {
                step: duration(step)?,
                zone: zones.resolve(zone)?,
            }),
            _ => None,
        }
    }

    /// The group a value of `scalar` falls in, named by its bucket's start;
    /// a blank, or a value of the other kind, is the blank group.
    /// A width's start is written as the shortest decimal that reads back
    /// as that float, so a fractional width may name a group `0.30000000000000004`.
    pub(crate) fn group(&self, scalar: Option<Scalar>) -> Value {
        match (self, scalar) {
            (Bucketing::Width { width, origin }, Some(Scalar::Number(x))) if x.is_finite() => {
                let k = ((x - origin) / width).floor();
                let start = origin + k * width;
                Value::Text(format!("{}", start + 0.0))
            }
            (Bucketing::Interval { step, zone }, Some(Scalar::Date(ms))) => {
                let start = interval_start(*step, &**zone, ms.div_euclid(1000));
                Value::Text(label(
                    start,
                    zone.offset_at(Timestamp::from_unix_secs(start)),
                ))
            }
            _ => Value::Blank,
        }
    }
}

/// Local seconds since the epoch of the instant `secs` in `zone`.
fn local(zone: &dyn Zone, secs: i64) -> i64 {
    secs + i64::from(zone.offset_at(Timestamp::from_unix_secs(secs)))
}

/// The start of the bucket holding the instant `secs`: the first instant
/// whose local date-time in `zone` falls in the bucket that `secs`'s local
/// date-time falls in.
pub(crate) fn interval_start(step: Step, zone: &dyn Zone, secs: i64) -> i64 {
    let floor = local_floor(step, local(zone, secs));
    first_at_or_after(zone, floor, secs)
}

/// The local start of the bucket of the local time `at` (seconds since the
/// local epoch): fixed lengths and days from 1970-01-01, weeks from a
/// Monday, months from January of year 0.
fn local_floor(step: Step, at: i64) -> i64 {
    let floor = |x: i64, n: i64| x.div_euclid(n) * n;
    let day = at.div_euclid(86_400);
    match step {
        Step::Seconds(n) => floor(at, n),
        Step::Days(n) => floor(day, n) * 86_400,
        // 1970-01-05 was a Monday.
        Step::Weeks(n) => (floor(day - 4, 7 * n) + 4) * 86_400,
        Step::Months(n) => {
            let (y, m, _) = civil_from_days(day);
            let month = floor(y * 12 + i64::from(m) - 1, n);
            let (y, m) = (month.div_euclid(12), month.rem_euclid(12) as u32 + 1);
            days_from_civil(y, m, 1) * 86_400
        }
    }
}

/// The first instant whose local time in `zone` is at or after the local
/// time `floor`, where `secs`, at or after it, is one such instant.
fn first_at_or_after(zone: &dyn Zone, floor: i64, secs: i64) -> i64 {
    // Each instant that reads exactly `floor`, by an offset in force near
    // it; the earliest is the start. A skipped local time has none. This
    // assumes no zone changes its offset twice within a day of `floor`,
    // which holds for real zones.
    let near = [secs, floor, floor - 93_600, floor + 93_600];
    let mut offsets: Vec<i64> = Vec::new();
    for at in near {
        let o = i64::from(zone.offset_at(Timestamp::from_unix_secs(at)));
        offsets.push(o);
        offsets.push(i64::from(
            zone.offset_at(Timestamp::from_unix_secs(floor - o)),
        ));
    }
    let exact = (offsets.iter())
        .map(|o| floor - o)
        .filter(|&s| s <= secs && local(zone, s) == floor)
        .min();
    if let Some(start) = exact {
        return start;
    }
    // Skipped (the clocks went forward over it): the first instant past
    // the gap, found by halving between the instants either side.
    let (mut lo, mut hi) = (floor - offsets.iter().max().unwrap(), secs);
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

/// A bucket's start as its group's label: its local date-time at `offset`,
/// to the minute, with the seconds where they are not zero.
fn label(secs: i64, offset: i32) -> String {
    let at = secs + i64::from(offset);
    let (days, of_day) = (at.div_euclid(86_400), at.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    let (h, min, s) = (of_day / 3600, of_day % 3600 / 60, of_day % 60);
    match s {
        0 => format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}"),
        s => format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}"),
    }
}

/// Days since 1970-01-01 of a date (Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date `days` after 1970-01-01 (Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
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
