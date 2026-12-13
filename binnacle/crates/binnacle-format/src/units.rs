//! The small UCUM registry: the codes the formatter scales or writes out its
//! own way (any other code is a literal suffix), the unit an aggregate
//! keeps, and which units convert to which, so series in compatible units
//! share an axis. Conversion knows only the table's codes and those per a
//! time (`By/s`, `{requests}/min`): `1/s` does not convert to `Hz`, which
//! the table does not hold, and an unknown code converts only to itself.

use crate::format::{fewest_decimals, number, one_line};

/// A number as it came: integers stay exact.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Num {
    Int(i128),
    Float(f64),
}

impl Num {
    fn as_f64(self) -> f64 {
        match self {
            Num::Int(i) => i as f64,
            Num::Float(x) => x,
        }
    }

    /// Integers as digits; floats to `decimals`, or as few as show them.
    pub(crate) fn digits(self, decimals: Option<u8>) -> String {
        match self {
            Num::Int(i) => i.to_string(),
            Num::Float(x) => number(x, decimals.unwrap_or_else(|| fewest_decimals([x]))),
        }
    }
}

/// `n` written with `unit`, a UCUM code.
pub(crate) fn with_unit(n: Num, unit: &str, decimals: Option<u8>) -> String {
    match unit {
        "By" => bytes(n.as_f64()),
        "s" => duration(n.as_f64(), n.as_f64() * 1000.0),
        "ms" => duration(n.as_f64() / 1000.0, n.as_f64()),
        "%" => format!("{}%", n.digits(decimals)),
        "1" | "" => n.digits(decimals),
        // A UCUM annotation, `{widgets}`, shows as its text.
        _ => {
            let label = unit
                .strip_prefix('{')
                .and_then(|u| u.strip_suffix('}'))
                .unwrap_or(unit);
            format!("{} {}", n.digits(decimals), one_line(label))
        }
    }
}

const BYTE_UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];

/// A size in bytes, scaled by 1024 up to TiB: `512 B`, `1.5 KiB`. A size
/// that rounds up to 1024 of one unit shows as 1 of the next.
pub(crate) fn bytes(n: f64) -> String {
    if !n.is_finite() {
        return format!("{} B", number(n, 0));
    }
    let sign = if n < 0.0 { "-" } else { "" };
    let (mut v, mut unit) = (n.abs(), 0);
    loop {
        let decimals = if unit == 0 { fewest_decimals([v]) } else { 1 };
        let text = number(v, decimals);
        if unit == BYTE_UNITS.len() - 1 || text.parse::<f64>().is_ok_and(|r| r < 1024.0) {
            return format!("{sign}{text} {}", BYTE_UNITS[unit]);
        }
        v /= 1024.0;
        unit += 1;
    }
}

/// A duration of `secs` seconds, which is `ms` milliseconds: `350 ms`,
/// `4.2 s`, `1m 2s`, `1h 2m`, `2d 3h`. Each form reads the unit it came in,
/// so `3.97 ms` does not pass through seconds and pick up float noise, and
/// milliseconds from seconds are rounded past the noise of the product.
pub(crate) fn duration(secs: f64, ms: f64) -> String {
    if !secs.is_finite() {
        return format!("{} s", number(secs, 0));
    }
    let sign = if secs < 0.0 { "-" } else { "" };
    let (s, ms) = (secs.abs(), (ms.abs() * 1e6).round() / 1e6);
    // Each form is chosen by its rounded text, so 59.96 s is `1m 0s`.
    let ms = number(ms, fewest_decimals([ms]));
    if ms.parse::<f64>().is_ok_and(|r| r < 1000.0) {
        return format!("{sign}{ms} ms");
    }
    let secs = number(s, fewest_decimals([s]).min(1));
    if secs.parse::<f64>().is_ok_and(|r| r < 60.0) {
        return format!("{sign}{secs} s");
    }
    // Saturates for durations past u64 seconds, which still draw. Under 60
    // here only when it rounded up to 60, as 59.96 s does: `1m 0s`.
    let whole = (s as u64).max(60);
    let (big, small, units) = match whole {
        0..3600 => (whole / 60, whole % 60, ["m", "s"]),
        3600..86_400 => (whole / 3600, whole % 3600 / 60, ["h", "m"]),
        _ => (whole / 86_400, whole % 86_400 / 3600, ["d", "h"]),
    };
    format!("{sign}{big}{} {small}{}", units[0], units[1])
}

/// The unit of `aggregate` over a field in `unit` (`counter` if it only
/// goes up): `sum`, `average`, `minimum`, `maximum`, `first`, `last`,
/// `percentile` and `median` keep it, `count` has none, and a counter's
/// `rate` is the unit per second. Any other aggregate has none.
pub fn aggregate_unit(aggregate: &str, unit: Option<&str>, counter: bool) -> Option<String> {
    let unit = unit.filter(|u| !u.is_empty())?;
    match aggregate {
        "sum" | "average" | "minimum" | "maximum" | "first" | "last" | "percentile" | "median" => {
            Some(unit.to_owned())
        }
        "rate" if counter => Some(format!("{unit}/s")),
        _ => None,
    }
}

/// What a unit measures, for conversion: values of the same dimension
/// convert by their factors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dimension {
    Time,
    Bytes,
    Bits,
    Ratio,
}

/// The fixed table: each code's dimension and its size in the dimension's
/// base (seconds, bytes, bits, ones).
const TABLE: [(&str, Dimension, f64); 28] = [
    ("ns", Dimension::Time, 1e-9),
    ("us", Dimension::Time, 1e-6),
    ("ms", Dimension::Time, 1e-3),
    ("s", Dimension::Time, 1.0),
    ("min", Dimension::Time, 60.0),
    ("h", Dimension::Time, 3600.0),
    ("d", Dimension::Time, 86_400.0),
    ("wk", Dimension::Time, 604_800.0),
    ("By", Dimension::Bytes, 1.0),
    ("kBy", Dimension::Bytes, 1e3),
    ("MBy", Dimension::Bytes, 1e6),
    ("GBy", Dimension::Bytes, 1e9),
    ("TBy", Dimension::Bytes, 1e12),
    ("KiBy", Dimension::Bytes, 1024.0),
    ("MiBy", Dimension::Bytes, 1_048_576.0),
    ("GiBy", Dimension::Bytes, 1_073_741_824.0),
    ("TiBy", Dimension::Bytes, 1_099_511_627_776.0),
    ("bit", Dimension::Bits, 1.0),
    ("kbit", Dimension::Bits, 1e3),
    ("Mbit", Dimension::Bits, 1e6),
    ("Gbit", Dimension::Bits, 1e9),
    ("Kibit", Dimension::Bits, 1024.0),
    ("Mibit", Dimension::Bits, 1_048_576.0),
    ("Gibit", Dimension::Bits, 1_073_741_824.0),
    ("1", Dimension::Ratio, 1.0),
    ("%", Dimension::Ratio, 0.01),
    ("[ppm]", Dimension::Ratio, 1e-6),
    ("[ppth]", Dimension::Ratio, 1e-3),
];

/// What a quantity counts: a dimension of the table, or a code the table
/// does not know (an annotation such as `{requests}`), which counts only
/// itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Counts<'a> {
    Known(Dimension),
    Other(&'a str),
}

/// What a code measures: what it counts, and whether per time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Measures<'a> {
    counts: Counts<'a>,
    per_time: bool,
}

/// A code's measure and size: one in the table, or one of them (or an
/// unknown code) per one of its times (`By/s`, `{requests}/min`).
fn size(unit: &str) -> Option<(Measures<'_>, f64)> {
    let plain = |u: &str| (TABLE.iter()).find(|(code, _, _)| *code == u);
    if let Some(&(_, dimension, factor)) = plain(unit) {
        let measures = Measures {
            counts: Counts::Known(dimension),
            per_time: false,
        };
        return Some((measures, factor));
    }
    let (top, per) = unit.rsplit_once('/')?;
    let (_, Dimension::Time, per) = *plain(per)? else {
        return None;
    };
    let (counts, factor) = match plain(top) {
        Some(&(_, d, f)) => (Counts::Known(d), f),
        None => (Counts::Other(top), 1.0),
    };
    let measures = Measures {
        counts,
        per_time: true,
    };
    Some((measures, factor / per))
}

/// How many `to` one `from` is, if they measure the same thing: `1000` from
/// `s` to `ms`, `1` from a code to itself (known or not), `None` across
/// dimensions or between unknown codes.
pub fn unit_factor(from: &str, to: &str) -> Option<f64> {
    if from == to {
        return Some(1.0);
    }
    let ((a, fa), (b, fb)) = (size(from)?, size(to)?);
    (a == b).then_some(fa / fb)
}

/// Whether values in `a` and `b` can share an axis: no unit shares only
/// with no unit.
pub fn compatible(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => unit_factor(a, b).is_some(),
        _ => false,
    }
}
