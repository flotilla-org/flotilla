//! A bar chart through the Chart's public API, fed by a grouped Table
//! Source as a host feeds it.

use binnacle_chart::{
    BarSpec, Chart, ChartDamage, ChartEffect, ChartSpec, EMPTY_LABEL, Paint, Surface, TextMeasure,
    TextStyle,
};
use std::ops::Range;

use binnacle_core::{AggregateValue, Axis, Grouping, Key, Level, StripItem};
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::{ChartFrame, ChartScenario};

const STATE: Key = Key(0);
const STAGE: Key = Key(1);
const SECS: Key = Key(2);

type Job = (&'static str, &'static str, i64);

fn jobs(counts: &[(&'static str, &'static str, usize)]) -> Vec<Job> {
    (counts.iter())
        .flat_map(|&(state, stage, n)| std::iter::repeat_n((state, stage, 10), n))
        .collect()
}

fn source(jobs: &[Job]) -> GroupedMemory<Job> {
    GroupedMemory::new(
        MemorySource::<Job>::new(jobs.len(), 3)
            .bytes_column(STATE, |j: &Job| Some(j.0.as_bytes().into()))
            .text_column(STATE, |j: &Job| Some(j.0.into()))
            .bytes_column(STAGE, |j: &Job| Some(j.1.as_bytes().into()))
            .text_column(STAGE, |j: &Job| Some(j.1.into()))
            .i64_column(SECS, |j: &Job| Some(j.2)),
    )
}

fn scenario(spec: impl Into<ChartSpec>, jobs: Vec<Job>) -> ChartScenario<Job> {
    let source = source(&jobs);
    let surface = Surface::new(40.0, 12.0).dots(1.0, 8.0);
    ChartScenario::new(jobs, source, Chart::new(spec), surface)
}

/// Each band's label and its bars' values, in order.
fn values(frame: &ChartFrame) -> Vec<(String, String, Option<f64>)> {
    (frame.labels.iter().zip(&frame.bars))
        .map(|((band, series), bar)| (band.clone(), series.clone(), bar.value))
        .collect()
}

fn counts(frame: &ChartFrame) -> Vec<(String, f64)> {
    (values(frame).into_iter())
        .map(|(band, _, v)| (band, v.unwrap()))
        .collect()
}

fn named(pairs: &[(&str, f64)]) -> Vec<(String, f64)> {
    pairs.iter().map(|&(s, v)| (s.to_owned(), v)).collect()
}

#[test]
fn the_spec_compiles_to_a_pivot_with_the_category_on_the_rows() {
    let plain = ChartSpec::from(BarSpec::new(STATE)).grouping();
    assert_eq!(plain.row_levels, vec![Level::field(STATE)]);
    assert_eq!(plain.col_levels, vec![Level::Values]);
    assert_eq!(plain.values, vec![AggregateValue::count()]);
    let sums = vec![AggregateValue::count(), AggregateValue::of(SECS, "sum")];
    let split = ChartSpec::from(BarSpec::new(STATE).series(STAGE).y(sums.clone())).grouping();
    let mut want = Grouping::rows_by(STATE);
    want.col_levels = vec![Level::field(STAGE), Level::Values];
    want.values = sums;
    assert_eq!(split, want);
    let one = ChartSpec::from(BarSpec::new(STATE).series(STAGE).y(vec![])).grouping();
    assert_eq!(one.col_levels, vec![Level::field(STAGE)], "no y counts");
    assert_eq!(one.values, vec![AggregateValue::count()]);
}

#[test]
fn a_count_by_state_follows_upserts_and_deletes_with_one_snapshot_a_frame() {
    let mut s = scenario(
        BarSpec::new(STATE),
        jobs(&[("done", "build", 3), ("queued", "build", 2)]),
    );
    let first = s.frame();
    assert_eq!(counts(&first), named(&[("done", 3.0), ("queued", 2.0)]));
    assert_eq!(first.damage, ChartDamage::ALL);
    let same = s.frame();
    assert_eq!(same.generation, first.generation + 1);
    assert_eq!(same.damage, ChartDamage::NONE, "nothing changed");
    // Two jobs start, one queued job leaves, and one finishes.
    s.replace(jobs(&[
        ("done", "build", 4),
        ("queued", "build", 0),
        ("running", "build", 2),
    ]));
    let live = s.frame();
    assert_eq!(counts(&live), named(&[("done", 4.0), ("running", 2.0)]));
    assert!(live.damage.marks && live.damage.layout);
    assert_eq!(live.generation, same.generation + 1);
}

#[test]
fn bars_keep_their_paint_by_key_and_the_domain_follows_each_batch() {
    let mut s = scenario(
        BarSpec::new(STATE).series(STAGE),
        jobs(&[("done", "build", 1), ("done", "test", 2)]),
    );
    let before = s.frame();
    let paint = |f: &ChartFrame, series| f.bar("done", series).map(|b| b.paint);
    assert_eq!(paint(&before, "build"), Some(Paint::Series(0)));
    assert_eq!(paint(&before, "test"), Some(Paint::Series(1)));
    fn top(f: &ChartFrame) -> Vec<&str> {
        f.texts(TextStyle::Tick)
    }
    assert!(top(&before).contains(&"2"));
    // The build jobs go, so test is the only column; it keeps its colour.
    s.replace(jobs(&[("done", "test", 40), ("failed", "test", 1)]));
    let after = s.frame();
    assert_eq!(paint(&after, "test"), Some(Paint::Series(1)));
    assert_eq!(after.bar("done", "build"), None);
    assert_eq!(
        values(&after),
        vec![
            ("done".into(), "test".into(), Some(40.0)),
            ("failed".into(), "test".into(), Some(1.0)),
        ]
    );
    assert!(top(&after).contains(&"40"), "{:?}", top(&after));
    assert!(!top(&after).contains(&"2"));
    let done = after.bar("done", "test").unwrap().rect;
    assert_eq!(done.y, after.plot.y, "the tallest bar reaches the top");
}

#[test]
fn a_legend_names_the_series_and_a_single_series_has_none() {
    let mut split = scenario(
        BarSpec::new(STATE).series(STAGE),
        jobs(&[("done", "build", 1), ("done", "test", 2)]),
    );
    let f = split.frame();
    assert_eq!(f.texts(TextStyle::Legend), ["build", "test"]);
    assert_eq!(f.legend.len(), 2);
    assert!(f.plot.y >= 1.0, "the legend sits above the plot");
    let mut plain = scenario(BarSpec::new(STATE), jobs(&[("done", "build", 1)]));
    let f = plain.frame();
    assert!(f.legend.is_empty() && f.texts(TextStyle::Legend).is_empty());
    let sums = vec![AggregateValue::count(), AggregateValue::of(SECS, "sum")];
    let mut two = scenario(BarSpec::new(STATE).y(sums), jobs(&[("done", "build", 2)]));
    let f = two.frame();
    assert_eq!(f.texts(TextStyle::Legend), ["Count", "sum of #2"]);
    assert_eq!(
        values(&f).iter().map(|v| v.2).collect::<Vec<_>>(),
        [Some(2.0), Some(20.0)]
    );
}

fn measure_requests(s: &mut ChartScenario<Job>) -> Vec<String> {
    let mut texts = Vec::new();
    while let Some(effect) = s.chart.poll_effect() {
        if let ChartEffect::MeasureText(asked) = effect {
            texts.extend(asked.into_iter().map(|(t, _)| t));
        }
    }
    texts
}

fn answer(s: &mut ChartScenario<Job>, texts: &[String], style: TextStyle, char_width: f32) {
    let widths: Vec<_> = (texts.iter())
        .map(|t| (t.clone(), style, t.chars().count() as f32 * char_width))
        .collect();
    s.chart.measured(&widths);
}

#[test]
fn texts_are_measured_once_and_the_answers_kept() {
    let mut s = scenario(
        BarSpec::new(STATE),
        jobs(&[("done", "build", 3), ("queued", "build", 2)]),
    );
    s.chart.set_text_measure(TextMeasure::Host {
        line_height: 1.0,
        char_width: 1.0,
    });
    s.surface = Surface::new(80.0, 12.0);
    s.frame();
    let asked = measure_requests(&mut s);
    assert!(asked.contains(&"done".to_owned()) && asked.contains(&"queued".to_owned()));
    let mut unique = asked.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(asked.len(), unique.len(), "each text once");
    answer(&mut s, &asked, TextStyle::Tick, 2.0);
    s.frame();
    assert_eq!(
        measure_requests(&mut s),
        Vec::<String>::new(),
        "all measured"
    );
    s.replace(jobs(&[
        ("done", "build", 3),
        ("queued", "build", 2),
        ("zombie", "build", 1),
    ]));
    s.frame();
    assert_eq!(measure_requests(&mut s), ["zombie"], "only the new text");
}

/// `n` states, `state00` with one job, `state01` with two and so on.
fn many(n: usize) -> Vec<Job> {
    (0..n)
        .flat_map(|i| {
            let state: &'static str = Box::leak(format!("state{i:02}").into_boxed_str());
            std::iter::repeat_n((state, "build", 10), i + 1)
        })
        .collect()
}

#[test]
fn ticks_fit_their_measured_widths() {
    let mut rows = many(30);
    rows.extend(jobs(&[("done", "build", 300)]));
    let mut s = scenario(BarSpec::new(STATE), rows);
    s.chart.set_text_measure(TextMeasure::Host {
        line_height: 10.0,
        char_width: 4.0,
    });
    s.surface = Surface::new(200.0, 120.0);
    s.frame();
    let asked = measure_requests(&mut s);
    // The host's font is wider than the estimate.
    answer(&mut s, &asked, TextStyle::Tick, 9.0);
    let f = s.frame();
    let ticks: Vec<_> = (f.texts.iter())
        .filter(|t| t.style == TextStyle::Tick)
        .collect();
    for tick in &ticks {
        assert_eq!(
            tick.width,
            tick.text.chars().count() as f32 * 9.0,
            "{tick:?}"
        );
        assert!(tick.x >= 0.0 && tick.x + tick.width <= 200.0, "{tick:?}");
        if tick.y < f.plot.y + f.plot.height {
            assert!(tick.x + tick.width <= f.plot.x, "{tick:?} left of the plot");
        }
    }
    let labels: Vec<_> = ticks
        .iter()
        .filter(|t| t.y >= f.plot.y + f.plot.height)
        .collect();
    for pair in labels.windows(2) {
        assert!(pair[0].x + pair[0].width <= pair[1].x, "{pair:?} overlap");
    }
}

#[test]
fn bands_shown_anew_read_their_own_values() {
    let mut s = scenario(BarSpec::new(STATE), many(60));
    let check = |f: &ChartFrame| {
        assert!(!f.bars.is_empty());
        for ((band, _), bar) in f.labels.iter().zip(&f.bars) {
            let n: f64 = band["state".len()..].parse().unwrap();
            assert_eq!(bar.value, Some(n + 1.0), "{band}");
        }
    };
    s.surface = Surface::new(20.0, 12.0).dots(1.0, 8.0);
    let narrow = s.frame();
    check(&narrow);
    s.surface = Surface::new(120.0, 12.0).dots(1.0, 8.0);
    let wide = s.frame();
    check(&wide);
    assert!(wide.bars.len() > narrow.bars.len(), "more bands show");
}

#[test]
fn an_edit_re_reads_the_figures_it_changed() {
    let sum = vec![AggregateValue::of(SECS, "sum")];
    let mut s = scenario(
        BarSpec::new(STATE).y(sum),
        jobs(&[("done", "build", 2), ("queued", "build", 1)]),
    );
    assert_eq!(
        counts(&s.frame()),
        named(&[("done", 20.0), ("queued", 10.0)])
    );
    s.edit(0, SECS, |job| job.2 = 55);
    let f = s.frame();
    assert_eq!(counts(&f), named(&[("done", 65.0), ("queued", 10.0)]));
    assert!(f.damage.marks);
}

#[test]
fn a_window_sent_again_wants_its_values_again() {
    let mut s = scenario(BarSpec::new(STATE), many(5));
    s.frame();
    assert_eq!(s.chart.missing_values(), None, "every value came");
    let window = s.chart.bands().measure().window_start();
    let keys: Vec<Key> = s
        .chart
        .bands()
        .strip()
        .iter()
        .filter_map(|i| i.key)
        .collect();
    s.chart.set_window(Axis::Rows, window, &keys);
    let (rows, cols) = s
        .chart
        .missing_values()
        .expect("the values went with the Window");
    assert_eq!((rows.start, cols), (window, 0..1));
}

#[test]
fn the_columns_are_read_whole_and_a_partial_answer_is_asked_again() {
    let mut s = scenario(
        BarSpec::new(STATE).series(STAGE),
        jobs(&[("done", "build", 1), ("done", "test", 2)]),
    );
    s.settle();
    let surface = Surface::new(40.0, 12.0).dots(1.0, 8.0);
    let asked = s.chart.begin_frame(surface);
    assert_eq!(asked.cols, Some(0..2));
    let keys: Vec<Key> = s.source.window(&s.rows, Axis::Cols, 1..2).keys;
    s.chart.set_window(Axis::Cols, 1, &keys);
    assert!(s.chart.snapshot().bars.is_empty(), "no columns yet");
    assert_eq!(s.chart.begin_frame(surface).cols, Some(0..2), "asked again");
    let f = s.frame();
    assert_eq!(f.texts(TextStyle::Legend), ["build", "test"]);
}

/// One job in each of `n` states, named `s000`, `s001` and so on.
fn states(n: usize) -> Vec<Job> {
    (0..n)
        .map(|i| (&*format!("s{i:03}").leak(), "build", 10))
        .collect()
}

#[test]
fn three_hundred_bars_scroll_at_a_fixed_width_and_read_only_their_window() {
    let mut s = scenario(BarSpec::new(STATE), states(300));
    s.frame();
    let f = s.frame();
    // Every band the same width, and a bar no thinner than a character.
    let widths: Vec<f32> = f.bands.iter().map(|b| b.size).collect();
    assert!(widths.windows(2).all(|w| w[0] == w[1]), "{widths:?}");
    assert!(f.bars.iter().all(|b| b.rect.width >= 1.0));
    assert!(f.bands.len() < 40, "{} bands in view", f.bands.len());
    assert_eq!(f.bands[0].position, 0);
    // The Snapshot says how far through the axis the view is.
    assert_eq!(f.thumb.fraction, 0.0);
    assert!(f.thumb.size > 0.0 && f.thumb.size < 0.2, "{:?}", f.thumb);
    let bar = f.scrollbar.expect("a scrollbar under the ticks");
    assert_eq!(bar.y, f.plot.y + f.plot.height + 1.0);
    // The bands read are the ones in view and a few either side, never
    // the 300.
    for r in rows(&s.reads) {
        assert!(
            near(&f.bands, &r),
            "read {r:?} with {} in view",
            f.bands.len()
        );
    }
    let read = s.reads.len();

    // Scrolled to the end, the last bands show and the thumb is at the end.
    let end = binnacle_core::Action::MoveFocus {
        axis: Axis::Cols,
        by: binnacle_core::FocusStep::Edge,
        forward: true,
        extend: false,
    };
    s.chart.action(&end);
    s.frame();
    let f = s.frame();
    assert_eq!(f.bands.last().unwrap().position, 299);
    assert_eq!(f.thumb.fraction, 1.0);
    assert_eq!(counts(&f).last().unwrap().0, "s299");
    let late = rows(&s.reads[read..]);
    assert!(!late.is_empty(), "the end's bands were read");
    for r in late {
        assert!(near(&f.bands, &r), "read {r:?} at the end");
    }
}

/// The ranges of bands read.
fn rows(reads: &[(Axis, Range<u64>)]) -> Vec<Range<u64>> {
    (reads.iter())
        .filter(|(axis, _)| *axis == Axis::Rows)
        .map(|(_, r)| r.clone())
        .collect()
}

/// Whether `r` lies within a few bands of the ones in view.
fn near(shown: &[StripItem], r: &Range<u64>) -> bool {
    let (first, last) = (shown[0].position, shown.last().unwrap().position);
    r.start + 4 >= first && r.end <= last + 1 + 4
}

#[test]
fn focus_moving_past_the_visible_bars_scrolls_the_band_axis() {
    let mut s = scenario(BarSpec::new(STATE), states(300));
    s.frame();
    let shown = s.frame().bands.len();
    let right = binnacle_core::Action::MoveFocus {
        axis: Axis::Cols,
        by: binnacle_core::FocusStep::Item,
        forward: true,
        extend: false,
    };
    // The first move focuses the first bar; `shown` more pass the last.
    for _ in 0..=shown {
        s.chart.action(&right);
        s.frame();
    }
    let f = s.frame();
    let focused = f.flagged(|b| b.flags.focused);
    assert_eq!(focused[0].0, format!("s{shown:03}"));
    assert_eq!(f.bands[0].position, 1, "scrolled by one band");
    assert!(f.thumb.fraction > 0.0);
    let bar = f.bars.iter().find(|b| b.flags.focused).unwrap();
    assert!(bar.rect.x + bar.rect.width <= f.plot.x + f.plot.width);
}

#[test]
fn an_empty_category_is_labelled_empty_beside_the_others() {
    let mut s = scenario(
        BarSpec::new(STATE),
        jobs(&[("", "build", 2), ("done", "build", 1)]),
    );
    let f = s.frame();
    // The band's group value is the empty text; the chart labels it.
    assert_eq!(counts(&f), named(&[("", 2.0), ("done", 1.0)]));
    let ticks = f.texts(TextStyle::Tick);
    assert!(
        ticks.contains(&EMPTY_LABEL) && !ticks.contains(&""),
        "{ticks:?}"
    );
}
