//! The standard buckets a level groups by: `interval` over datetimes, in
//! local time in a zone, and `width` over numbers. A group is named by its
//! bucket's start.

use std::fmt;
use std::rc::Rc;

use binnacle_core::{Bucket, Scalar, Value};
use binnacle_format::interval::{Step, bucket_label, fixed_offset, interval_start};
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
        if let Some(offset) = fixed_offset(name) {
            return Some(Rc::new(FixedOffset(offset)));
        }
        self.resolver.as_ref().and_then(|r| r(name))
    }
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
                step: Step::parse(step)?,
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
                Value::Text(bucket_label(
                    start,
                    zone.offset_at(Timestamp::from_unix_secs(start)),
                ))
            }
            _ => Value::Blank,
        }
    }
}
