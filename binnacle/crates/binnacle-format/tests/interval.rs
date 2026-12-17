//! Intervals: durations, stepping a calendar back and on, and a bucket's
//! name read back as the local time it names.

use binnacle_format::FixedOffset;
use binnacle_format::interval::{
    Step, bucket_label, days_from_civil, interval_start, local_start, parse_bucket_label,
};
use hegel::TestCase;
use hegel::generators as gs;

fn ms(y: i64, m: u32, d: u32, h: i64) -> i64 {
    (days_from_civil(y, m, d) * 86_400 + h * 3600) * 1000
}

#[test]
fn durations_read_as_fixed_lengths_or_one_calendar_unit() {
    assert_eq!(Step::parse("PT1H30M"), Some(Step::Millis(5_400_000)));
    assert_eq!(Step::parse("P2W"), Some(Step::Weeks(2)));
    assert_eq!(Step::parse("P1Y"), Some(Step::Months(12)));
    assert_eq!(Step::parse("PT0.25S"), Some(Step::Millis(250)));
    assert_eq!(Step::parse("PT1M0,5S"), Some(Step::Millis(60_500)));
    for bad in [
        "",
        "P",
        "PT0S",
        "P1DT1H",
        "PT1M1H",
        "1H",
        "PT0.0001S",
        "PT1.5M",
        "P1.5D",
        "PT.5S",
        "PT1.S",
        "PT0.000S",
    ] {
        assert_eq!(Step::parse(bad), None, "{bad}");
    }
}

#[test]
fn a_month_back_keeps_the_day_where_the_month_has_it() {
    let utc = FixedOffset(0);
    let back = |at: i64| Step::Months(1).back(&utc, at);
    assert_eq!(back(ms(2026, 3, 15, 10)), ms(2026, 2, 15, 10));
    assert_eq!(back(ms(2026, 3, 31, 10)), ms(2026, 2, 28, 10));
    assert_eq!(back(ms(2026, 1, 10, 0)), ms(2025, 12, 10, 0));
    assert_eq!(
        Step::Days(1).back(&utc, ms(2026, 3, 1, 5)),
        ms(2026, 2, 28, 5)
    );
}

#[test]
fn the_next_bucket_after_a_month_is_the_first_of_the_next() {
    let utc = FixedOffset(0);
    let start = interval_start(Step::Months(1), &utc, ms(2026, 1, 20, 7));
    assert_eq!(start, ms(2026, 1, 1, 0));
    assert_eq!(Step::Months(1).next(&utc, start), ms(2026, 2, 1, 0));
    assert_eq!(Step::Millis(300_000).next(&utc, 600_000), 900_000);
}

#[hegel::test(test_cases = 200)]
fn a_bucket_name_reads_back_as_its_start(tc: TestCase) {
    let at = tc.draw(
        gs::integers::<i64>()
            .min_value(-4_000_000_000_000)
            .max_value(4_000_000_000_000),
    );
    let offset = tc.draw(gs::integers::<i32>().min_value(-50_400).max_value(50_400));
    let zone = FixedOffset(offset / 60 * 60);
    let step = tc.draw(gs::sampled_from(vec![
        Step::Millis(1),
        Step::Millis(250),
        Step::Millis(1000),
        Step::Millis(900_000),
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

#[hegel::test(test_cases = 300)]
fn a_step_writes_as_a_duration_that_reads_back_as_it(tc: TestCase) {
    let n = |max| tc.draw(gs::integers::<i64>().min_value(1).max_value(max));
    let step = match tc.draw(gs::integers::<u8>().max_value(3)) {
        0 => Step::Millis(n(10_000 * 365 * 86_400_000)),
        1 => Step::Days(n(3_650_000)),
        2 => Step::Weeks(n(520_000)),
        _ => Step::Months(n(100_000)),
    };
    assert_eq!(Step::parse(&step.iso()), Some(step), "{}", step.iso());
}

#[test]
fn a_step_writes_in_its_largest_whole_unit() {
    let iso = |s: &str| Step::parse(s).unwrap().iso();
    assert_eq!(iso("PT6H"), "PT6H");
    assert_eq!(iso("PT1H30M"), "PT90M");
    assert_eq!(iso("PT0.25S"), "PT0.25S");
    assert_eq!(iso("PT1.005S"), "PT1.005S");
    assert_eq!(iso("P1Y"), "P12M");
    assert_eq!(iso("P2W"), "P2W");
}
