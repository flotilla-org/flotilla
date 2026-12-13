//! Intervals: durations, stepping a calendar back and on, and a bucket's
//! name read back as the local time it names.

use binnacle_format::FixedOffset;
use binnacle_format::interval::{
    Step, bucket_label, days_from_civil, interval_start, local_start, parse_bucket_label,
};
use hegel::TestCase;
use hegel::generators as gs;

fn secs(y: i64, m: u32, d: u32, h: i64) -> i64 {
    days_from_civil(y, m, d) * 86_400 + h * 3600
}

#[test]
fn durations_read_as_fixed_lengths_or_one_calendar_unit() {
    assert_eq!(Step::parse("PT1H30M"), Some(Step::Seconds(5400)));
    assert_eq!(Step::parse("P2W"), Some(Step::Weeks(2)));
    assert_eq!(Step::parse("P1Y"), Some(Step::Months(12)));
    for bad in ["", "P", "PT0S", "P1DT1H", "PT1M1H", "1H"] {
        assert_eq!(Step::parse(bad), None, "{bad}");
    }
}

#[test]
fn a_month_back_keeps_the_day_where_the_month_has_it() {
    let utc = FixedOffset(0);
    let back = |at: i64| Step::Months(1).back(&utc, at);
    assert_eq!(back(secs(2026, 3, 15, 10)), secs(2026, 2, 15, 10));
    assert_eq!(back(secs(2026, 3, 31, 10)), secs(2026, 2, 28, 10));
    assert_eq!(back(secs(2026, 1, 10, 0)), secs(2025, 12, 10, 0));
    assert_eq!(
        Step::Days(1).back(&utc, secs(2026, 3, 1, 5)),
        secs(2026, 2, 28, 5)
    );
}

#[test]
fn the_next_bucket_after_a_month_is_the_first_of_the_next() {
    let utc = FixedOffset(0);
    let start = interval_start(Step::Months(1), &utc, secs(2026, 1, 20, 7));
    assert_eq!(start, secs(2026, 1, 1, 0));
    assert_eq!(Step::Months(1).next(&utc, start), secs(2026, 2, 1, 0));
    assert_eq!(Step::Seconds(300).next(&utc, 600), 900);
}

#[hegel::test(test_cases = 200)]
fn a_bucket_name_reads_back_as_its_start(tc: TestCase) {
    let at = tc.draw(
        gs::integers::<i64>()
            .min_value(-4_000_000_000)
            .max_value(4_000_000_000),
    );
    let offset = tc.draw(gs::integers::<i32>().min_value(-50_400).max_value(50_400));
    let zone = FixedOffset(offset / 60 * 60);
    let step = tc.draw(gs::sampled_from(vec![
        Step::Seconds(1),
        Step::Seconds(900),
        Step::Days(1),
        Step::Weeks(1),
        Step::Months(3),
    ]));
    let start = interval_start(step, &zone, at);
    assert!(start <= at && at < step.next(&zone, start));
    let name = bucket_label(start, zone.0);
    let local = parse_bucket_label(&name).expect("a name reads back");
    assert_eq!(local_start(&zone, local), start, "{name}");
}
