//! Bucketed levels and the order-dependent aggregates of `GroupedMemory`
//! against a naive model. Rows hold a date (ms since the epoch), a number
//! and a category. Grouped by an `interval` over the date, in a zone with a
//! daylight-saving change at local midnight each way, a fixed offset or
//! UTC, each group is named by the first instant whose local time falls in
//! its bucket, found by scanning minute by minute, and only buckets with
//! rows show. Grouped by a `width` over the number, each group is named by
//! the start of the bucket holding its values. Each group, its Subtotal
//! and the Grand Total carry the count, sum, median, a percentile and the
//! first and last number by date of their rows.

use std::rc::Rc;

use binnacle_core::{
    AggregateValue, Axis, Bucket, BucketKind, Depth, Expand, Grouping, ItemKind, Key, Level,
    Placement, Value, ViewSpec,
};
use binnacle_format::{Timestamp, Zone};
use binnacle_group::{Figure, GroupedMemory, Zones};
use binnacle_memory::MemorySource;
use hegel::TestCase;
use hegel::generators as gs;

/// A date (ms), a number, a category.
type Record = (Option<i64>, Option<i64>, Option<i64>);

const DATE: Key = Key(0);
const NUMBER: Key = Key(1);
const CATEGORY: Key = Key(2);

/// Days since 1970-01-01 of a date.
fn days(y: i64, m: i64, d: i64) -> i64 {
    let (y, m) = if m <= 2 { (y - 1, m + 12) } else { (y, m) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m - 3) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// The date `days` after 1970-01-01, by counting from it.
fn date(mut days: i64) -> (i64, i64, i64) {
    let leap = |y: i64| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let mut y = 1970;
    loop {
        let len = if leap(y) { 366 } else { 365 };
        if days < 0 {
            y -= 1;
            days += if leap(y) { 366 } else { 365 };
        } else if days >= len {
            days -= len;
            y += 1;
        } else {
            break;
        }
    }
    let lens = [
        31,
        if leap(y) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut m = 0;
    while days >= lens[m] {
        days -= lens[m];
        m += 1;
    }
    (y, m as i64 + 1, days + 1)
}

/// Standard time an hour east of UTC, summer time two: the clocks go from
/// 00:00 to 01:00 on 29 March 2026, skipping midnight, and from 01:00 back
/// to 00:00 on 25 October, repeating it.
fn shifting(at: Timestamp) -> i32 {
    let spring = days(2026, 3, 29) * 86_400 - 3600;
    let autumn = days(2026, 10, 25) * 86_400 - 3600;
    match (spring..autumn).contains(&at.unix_secs()) {
        true => 7200,
        false => 3600,
    }
}

fn zones() -> Zones {
    Zones::new(|name| match name {
        "Test/Shifting" => Some(Rc::new(shifting) as Rc<dyn Zone>),
        _ => None,
    })
}

/// The zone's offset in seconds at the instant `secs`.
fn offset(zone: &str, secs: i64) -> i64 {
    let at = Timestamp::from_unix_secs(secs);
    i64::from(match zone {
        "Test/Shifting" => shifting(at),
        "+05:30" => 19_800,
        _ => 0,
    })
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Minutes(i64),
    Days(i64),
    Weeks,
    Months(i64),
}

impl Step {
    fn iso(self) -> String {
        match self {
            Step::Minutes(m) if m % 60 == 0 => format!("PT{}H", m / 60),
            Step::Minutes(m) => format!("PT{m}M"),
            Step::Days(n) => format!("P{n}D"),
            Step::Weeks => "P1W".into(),
            Step::Months(n) => format!("P{n}M"),
        }
    }

    /// The local start of the bucket holding the local time `local`.
    fn floor(self, local: i64) -> i64 {
        let day = local.div_euclid(86_400);
        match self {
            Step::Minutes(m) => local - local.rem_euclid(m * 60),
            Step::Days(n) => (day - day.rem_euclid(n)) * 86_400,
            Step::Weeks => {
                // 1970-01-01 was a Thursday.
                let mut d = day;
                while (d + 3).rem_euclid(7) != 0 {
                    d -= 1;
                }
                d * 86_400
            }
            Step::Months(n) => {
                let (mut y, mut m, _) = date(day);
                while (y * 12 + m - 1).rem_euclid(n) != 0 {
                    m -= 1;
                    if m == 0 {
                        (y, m) = (y - 1, 12);
                    }
                }
                days(y, m, 1) * 86_400
            }
        }
    }

    /// The local start of the bucket after the one starting at `floor`.
    fn next(self, floor: i64) -> i64 {
        match self {
            Step::Minutes(m) => floor + m * 60,
            Step::Days(n) => floor + n * 86_400,
            Step::Weeks => floor + 7 * 86_400,
            Step::Months(n) => {
                let (y, m, _) = date(floor.div_euclid(86_400));
                let month = y * 12 + m - 1 + n;
                days(month.div_euclid(12), month.rem_euclid(12) + 1, 1) * 86_400
            }
        }
    }
}

/// The local date-time of `local` seconds: `2026-03-29 01:00`.
fn written(local: i64) -> String {
    let (y, m, d) = date(local.div_euclid(86_400));
    let of_day = local.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        of_day / 3600,
        of_day % 3600 / 60
    )
}

/// The label of the group holding the instant `secs`: the first instant,
/// minute by minute, whose local time falls in its bucket, as local time.
fn interval_label(step: Step, zone: &str, secs: i64) -> (i64, String) {
    let local = |s: i64| s + offset(zone, s);
    let floor = step.floor(local(secs));
    let next = step.next(floor);
    let mut s = floor - 6 * 3600;
    while !(floor..next).contains(&local(s)) {
        s += 60;
    }
    (floor, written(local(s)))
}

#[hegel::composite]
fn record(tc: &TestCase) -> Record {
    // Around both changes of the clocks, a minute apart at most, with a
    // few far off.
    let near = tc.draw(gs::sampled_from(vec![
        days(2026, 3, 28) * 86_400,
        days(2026, 10, 24) * 86_400,
        days(2026, 1, 1) * 86_400,
    ]));
    let secs = near + tc.draw(gs::integers::<i64>().min_value(-200_000).max_value(200_000));
    let ms = secs * 1000 + tc.draw(gs::integers::<i64>().min_value(0).max_value(999));
    let number = || gs::optional(gs::integers::<i64>().min_value(-20).max_value(40));
    (
        tc.draw(gs::optional(gs::just(ms))),
        tc.draw(number()),
        tc.draw(number()),
    )
}

fn source(rows: usize) -> GroupedMemory<Record> {
    let memory = MemorySource::<Record>::new(rows, 3)
        .date_column(DATE, |r: &Record| r.0)
        .i64_column(NUMBER, |r: &Record| r.1)
        .i64_column(CATEGORY, |r: &Record| r.2);
    let mut source = GroupedMemory::new(memory);
    source.set_zones(zones());
    source.set_time_field(Some(DATE));
    source
}

fn values(p: f64) -> Vec<AggregateValue> {
    vec![
        AggregateValue::count(),
        AggregateValue::of(NUMBER, "sum"),
        AggregateValue::of(NUMBER, "median"),
        AggregateValue::of(NUMBER, "percentile").with_params(vec![p.to_string()]),
        AggregateValue::of(NUMBER, "first"),
        AggregateValue::of(NUMBER, "last"),
        AggregateValue::of(NUMBER, "first").with_params(vec![CATEGORY.0.to_string()]),
        AggregateValue::of(NUMBER, "last").with_params(vec![CATEGORY.0.to_string()]),
    ]
}

/// The figures of `rows` the values ask for, worked out naively.
fn figures(rows: &[&Record], p: f64) -> Vec<Figure> {
    let numbers: Vec<f64> = rows.iter().filter_map(|r| r.1.map(|n| n as f64)).collect();
    let mut sorted = numbers.clone();
    sorted.sort_by(f64::total_cmp);
    let pct = |p: f64| match sorted.len() {
        0 => Figure::Blank,
        n => {
            let rank = p / 100.0 * (n - 1) as f64;
            let (lo, hi) = (rank.floor() as usize, rank.ceil() as usize);
            Figure::Number(sorted[lo] + (sorted[hi] - sorted[lo]) * (rank - lo as f64))
        }
    };
    // The number of the row first (or last) by `by`, ties by row order.
    let by = |key: fn(&Record) -> Option<i64>, last: bool| {
        let with: Vec<(i64, f64)> = (rows.iter())
            .filter_map(|r| Some((key(r)?, r.1? as f64)))
            .collect();
        let pick = match last {
            false => with.iter().min_by_key(|(k, _)| *k),
            true => with.iter().max_by_key(|(k, _)| *k),
        };
        pick.map_or(Figure::Blank, |(_, n)| Figure::Number(*n))
    };
    vec![
        Figure::Count(rows.len() as u64),
        match numbers.is_empty() {
            true => Figure::Blank,
            false => Figure::Number(numbers.iter().sum()),
        },
        pct(50.0),
        pct(p),
        by(|r| r.0, false),
        by(|r| r.0, true),
        by(|r| r.2, false),
        by(|r| r.2, true),
    ]
}

/// Each item shown: a Group or Subtotal by its label and figures, the
/// Grand Total by its figures, a Leaf by its row.
#[derive(Debug, PartialEq)]
enum Item {
    Summary(ItemKind, Value, Vec<Figure>),
    Leaf(Key),
}

fn shown(source: &mut GroupedMemory<Record>, rows: &[Record]) -> Vec<Item> {
    let count = source.count(Axis::Rows);
    let window = source.window(rows, Axis::Rows, 0..count);
    let outlines = window.outlines.expect("grouped rows have outlines");
    (window.keys.iter().zip(&outlines))
        .map(|(&key, outline)| match outline.kind {
            ItemKind::Leaf => Item::Leaf(key),
            kind => {
                let summary = source.summary(key).expect("a Summary Item");
                let label = (summary.path.last()).map_or(Value::Blank, |(_, v)| v.clone());
                Item::Summary(kind, label, summary.aggregates.to_vec())
            }
        })
        .collect()
}

fn spec(level: Level, p: f64) -> ViewSpec {
    let mut grouping = Grouping::rows_by(DATE);
    grouping.row_levels = vec![level];
    grouping.values = values(p);
    grouping.rows.grand_total = Placement::After;
    grouping.rows.expand = Expand::to(Depth::All);
    ViewSpec::default().with_grouping(Some(grouping))
}

/// A group's order among its siblings and its label.
type Named = (i64, Value);

/// What the model shows for `rows` grouped by `group` (a group's order
/// and label, or none for the blank group), the rows in the order `by`
/// gives (nulls first), then row order: each group in order, its Leaves,
/// its Subtotal after, then the Grand Total.
fn model(
    rows: &[Record],
    p: f64,
    by: impl Fn(&Record) -> [Option<i64>; 2],
    group: impl Fn(&Record) -> Option<Named>,
) -> Vec<Item> {
    let mut keyed: Vec<(Option<Named>, usize)> =
        (0..rows.len()).map(|i| (group(&rows[i]), i)).collect();
    keyed.sort_by_key(|&(_, i)| (by(&rows[i]), i));
    let mut groups: Vec<(Option<Named>, Vec<usize>)> = Vec::new();
    for (g, i) in keyed {
        match groups.iter_mut().find(|(h, _)| *h == g) {
            Some((_, members)) => members.push(i),
            None => groups.push((g, vec![i])),
        }
    }
    let mut out = Vec::new();
    for (g, members) in &groups {
        let label = g.as_ref().map_or(Value::Blank, |(_, l)| l.clone());
        let of: Vec<&Record> = members.iter().map(|&i| &rows[i]).collect();
        out.push(Item::Summary(
            ItemKind::Group,
            label.clone(),
            figures(&of, p),
        ));
        out.extend(members.iter().map(|&i| Item::Leaf(Key(i as u64))));
        out.push(Item::Summary(ItemKind::Subtotal, label, figures(&of, p)));
    }
    // In the rows' order, which breaks ties in `first` and `last`.
    let all: Vec<&Record> = (groups.iter())
        .flat_map(|(_, members)| members.iter().map(|&i| &rows[i]))
        .collect();
    out.push(Item::Summary(
        ItemKind::GrandTotal,
        Value::Blank,
        figures(&all, p),
    ));
    out
}

#[hegel::test(test_cases = 300)]
fn an_interval_groups_by_the_first_instant_of_each_local_bucket(tc: TestCase) {
    let rows = tc.draw(gs::vecs(record()).max_size(40));
    let step = tc.draw(gs::sampled_from(vec![
        Step::Minutes(15),
        Step::Minutes(60),
        Step::Minutes(90),
        Step::Days(1),
        Step::Days(2),
        Step::Weeks,
        Step::Months(1),
        Step::Months(3),
    ]));
    let zone = tc.draw(gs::sampled_from(vec!["Test/Shifting", "+05:30", "UTC"]));
    let p = tc.draw(gs::sampled_from(vec![0.0, 25.0, 90.0, 100.0]));
    let mut source = source(rows.len());
    let level = Level::Field {
        field: DATE,
        subtotal: Placement::After,
        bucket: Some(Bucket::interval(step.iso(), zone)),
    };
    let spec = spec(level, p);
    let viewed = source.view(&rows, &spec);
    assert_eq!(viewed.applied.grouping, spec.grouping, "applied whole");
    let want = model(
        &rows,
        p,
        |r| [r.0, None],
        |r| {
            let (floor, label) = interval_label(step, zone, r.0?.div_euclid(1000));
            Some((floor, Value::Text(label)))
        },
    );
    assert_eq!(shown(&mut source, &rows), want);
}

#[hegel::test(test_cases = 200)]
fn a_width_groups_numbers_by_the_start_of_their_bucket(tc: TestCase) {
    let rows = tc.draw(gs::vecs(record()).max_size(40));
    let width = tc.draw(gs::sampled_from(vec![1.0, 2.5, 4.0, 10.0]));
    let origin = tc.draw(gs::sampled_from(vec![None, Some(0.5), Some(-3.0)]));
    let p = tc.draw(gs::sampled_from(vec![10.0, 50.0]));
    let mut source = source(rows.len());
    let level = Level::Field {
        field: NUMBER,
        subtotal: Placement::After,
        bucket: Some(Bucket::width(width, origin)),
    };
    let mut spec = spec(level, p);
    // The rows come by date within a bucket, as the model orders them.
    spec.rows.sort = binnacle_core::SortSpec::new(vec![binnacle_core::SortColumn::ascending(DATE)]);
    let viewed = source.view(&rows, &spec);
    assert_eq!(viewed.applied.grouping, spec.grouping, "applied whole");
    let o = origin.unwrap_or(0.0);
    // The rows come by their number, then by date.
    let want = model(
        &rows,
        p,
        |r| [r.1, r.0],
        |r| {
            let x = r.1? as f64;
            let k = ((x - o) / width).floor();
            let start = o + k * width;
            assert!(start <= x && x < start + width);
            Some((k as i64, Value::Text(format!("{}", start + 0.0))))
        },
    );
    assert_eq!(shown(&mut source, &rows), want);
}

/// A source over rows at these local times in `Test/Shifting`.
fn at(local: &[(i64, i64, i64, i64, i64)]) -> Vec<Record> {
    (local.iter())
        .map(|&(y, m, d, h, min)| {
            let local = days(y, m, d) * 86_400 + h * 3600 + min * 60;
            // The earlier instant reading `local`.
            let secs = [local - 7200, local - 3600]
                .into_iter()
                .find(|&s| s + offset("Test/Shifting", s) == local)
                .expect("a local time that exists");
            (Some(secs * 1000), Some(1), None)
        })
        .collect()
}

fn labels(level: Level, rows: &[Record]) -> Vec<Value> {
    let mut source = source(rows.len());
    source.view(rows, &spec(level, 50.0));
    (shown(&mut source, rows).into_iter())
        .filter_map(|i| match i {
            Item::Summary(ItemKind::Group, v, _) => Some(v),
            _ => None,
        })
        .collect()
}

#[test]
fn a_day_whose_midnight_is_skipped_starts_when_the_clocks_reach_one() {
    let rows = at(&[
        (2026, 3, 28, 23, 30),
        (2026, 3, 29, 1, 0),
        (2026, 3, 29, 23, 0),
    ]);
    let level = Level::bucketed(DATE, Bucket::interval("P1D", "Test/Shifting"));
    let text = |s: &str| Value::Text(s.into());
    assert_eq!(
        labels(level, &rows),
        [text("2026-03-28 00:00"), text("2026-03-29 01:00")]
    );
}

#[test]
fn a_repeated_hour_is_one_bucket_named_by_its_first_instant() {
    // 00:30 comes twice on 25 October; both are the day's and the hour's.
    let first = days(2026, 10, 24) * 86_400 + 22 * 3600 + 1800;
    let second = first + 3600;
    assert_eq!(offset("Test/Shifting", first), 7200);
    assert_eq!(offset("Test/Shifting", second), 3600);
    let rows = vec![
        (Some(first * 1000), Some(1), None),
        (Some(second * 1000), Some(2), None),
    ];
    let text = |s: &str| Value::Text(s.into());
    for step in ["PT1H", "P1D"] {
        let level = Level::bucketed(DATE, Bucket::interval(step, "Test/Shifting"));
        let want = match step {
            "PT1H" => text("2026-10-25 00:00"),
            _ => text("2026-10-25 00:00"),
        };
        assert_eq!(labels(level, &rows), [want], "{step}");
    }
}

#[test]
fn a_week_starts_on_monday_and_a_month_on_its_first() {
    // Thursday 1 January 2026.
    let rows = at(&[(2026, 1, 1, 12, 0), (2026, 1, 5, 0, 0), (2026, 2, 3, 9, 0)]);
    let text = |s: &str| Value::Text(s.into());
    let week = Level::bucketed(DATE, Bucket::interval("P1W", "Test/Shifting"));
    assert_eq!(
        labels(week, &rows),
        [
            text("2025-12-29 00:00"),
            text("2026-01-05 00:00"),
            text("2026-02-02 00:00")
        ]
    );
    let month = Level::bucketed(DATE, Bucket::interval("P1M", "Test/Shifting"));
    assert_eq!(
        labels(month, &rows),
        [text("2026-01-01 00:00"), text("2026-02-01 00:00")]
    );
}

#[test]
fn buckets_and_aggregates_the_source_cannot_take_are_not_applied() {
    let rows = vec![(Some(0), Some(1), Some(2))];
    let mut source = source(1);
    let interval = |d: &str, z: &str| Level::bucketed(DATE, Bucket::interval(d, z));
    for level in [
        interval("PT1H", "Mars/Olympus"),
        interval("P1D1M", "UTC"),
        interval("PT0S", "UTC"),
        interval("hourly", "UTC"),
        // Durations too long to bucket a date by, rather than a panic.
        interval("P9999999999999D", "UTC"),
        interval("P9999999999999W", "UTC"),
        interval("P999999999999M", "UTC"),
        interval("P10001Y", "UTC"),
        Level::bucketed(NUMBER, Bucket::width(0.0, None)),
        Level::bucketed(NUMBER, Bucket::interval("PT1H", "UTC")),
        Level::bucketed(DATE, Bucket::width(1.0, None)),
        Level::bucketed(NUMBER, Bucket::new("log", vec!["2".into()])),
    ] {
        let viewed = source.view(&rows, &spec(level.clone(), 50.0));
        let applied = viewed.applied.grouping.map(|g| g.row_levels);
        assert_ne!(applied, Some(vec![level.clone()]), "{level:?} not applied");
    }
    let mut grouping = Grouping::rows_by(CATEGORY);
    let p = |p: &str| AggregateValue::of(NUMBER, "percentile").with_params(vec![p.into()]);
    grouping.values = vec![
        AggregateValue::count(),
        p("101"),
        p("x"),
        AggregateValue::of(NUMBER, "first").with_params(vec!["99".into()]),
        AggregateValue::of(DATE, "median"),
    ];
    let viewed = source.view(&rows, &ViewSpec::default().with_grouping(Some(grouping)));
    let values = viewed.applied.grouping.unwrap().values;
    assert_eq!(values, [AggregateValue::count()]);
    // Without a time field, `first` needs its order named.
    source.set_time_field(None);
    let mut grouping = Grouping::rows_by(CATEGORY);
    grouping.values = vec![AggregateValue::count(), AggregateValue::of(NUMBER, "first")];
    let viewed = source.view(&rows, &ViewSpec::default().with_grouping(Some(grouping)));
    assert_eq!(
        viewed.applied.grouping.unwrap().values,
        [AggregateValue::count()]
    );
}

#[test]
fn the_source_declares_interval_over_dates_and_width_over_numbers() {
    let source = source(0);
    assert_eq!(source.buckets(Axis::Rows, DATE), [BucketKind::interval()]);
    assert_eq!(source.buckets(Axis::Rows, NUMBER), [BucketKind::width()]);
    assert_eq!(source.buckets(Axis::Cols, DATE), Vec::<BucketKind>::new());
}

#[test]
fn utc_and_fixed_offsets_resolve_without_a_resolver() {
    let zones = Zones::default();
    let at = Timestamp::from_unix_secs(0);
    for (name, want) in [
        ("UTC", 0),
        ("Z", 0),
        ("+01:00", 3600),
        ("-0530", -19_800),
        ("+14", 50_400),
    ] {
        assert_eq!(
            zones.resolve(name).map(|z| z.offset_at(at)),
            Some(want),
            "{name}"
        );
    }
    for name in ["Europe/London", "+19:00", "+1:00", "01:00", "+01:60", ""] {
        assert!(zones.resolve(name).is_none(), "{name}");
    }
    assert!(self::zones().resolve("Test/Shifting").is_some());
}
