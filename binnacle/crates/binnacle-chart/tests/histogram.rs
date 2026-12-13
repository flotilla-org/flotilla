//! Histograms through the Chart's public API: bins of a width, or about a
//! count over the values' range, zeros across the range, and series side by
//! side.

use binnacle_chart::{Bins, Chart, ChartEffect, HistogramSpec, Surface, TextStyle};
use binnacle_core::{Action, Axis, Bucket, FocusStep, Key, Level};
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::{ChartFrame, ChartScenario};

const SIZE: Key = Key(0);
const KIND: Key = Key(1);

type Item = (f64, &'static str);

fn scenario(spec: HistogramSpec, rows: Vec<Item>) -> ChartScenario<Item> {
    let source = MemorySource::<Item>::new(rows.len(), 2)
        .f64_column(SIZE, |r: &Item| Some(r.0))
        .bytes_column(KIND, |r: &Item| Some(r.1.as_bytes().into()))
        .text_column(KIND, |r: &Item| Some(r.1.into()));
    let surface = Surface::new(60.0, 12.0).dots(1.0, 8.0);
    ChartScenario::new(rows, GroupedMemory::new(source), Chart::new(spec), surface)
}

fn settled(s: &mut ChartScenario<Item>) -> ChartFrame {
    s.frame();
    s.frame();
    s.frame()
}

fn heights(f: &ChartFrame) -> Vec<Option<f64>> {
    f.bars.iter().map(|b| b.value).collect()
}

#[test]
fn bins_of_a_width_count_their_rows_with_zeros_across_the_range() {
    let rows = vec![(1.0, "a"), (2.0, "a"), (3.5, "a"), (7.0, "a")];
    let mut s = scenario(HistogramSpec::new(SIZE).bins(Bins::Width(2.0)), rows);
    let f = settled(&mut s);
    // 0 to 2, 2 to 4, 4 to 6 (none), 6 to 8.
    assert_eq!(heights(&f), [Some(1.0), Some(2.0), Some(0.0), Some(1.0)]);
    // The bins touch, left to right.
    for w in f.bars.windows(2) {
        assert!((w[0].rect.x + w[0].rect.width - w[1].rect.x).abs() < 0.01);
    }
    assert!(f.bars[0].rect.height < f.bars[1].rect.height);
    let summary: Vec<(&str, &str)> = (f.summary.series[0].values.iter())
        .map(|(x, v)| (x.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("0 to 2", "1"),
            ("2 to 4", "2"),
            ("4 to 6", "0"),
            ("6 to 8", "1")
        ]
    );
    let ticks = f.texts(TextStyle::Tick);
    assert!(ticks.contains(&"8"), "{ticks:?}");
}

#[test]
fn a_bin_count_reads_the_range_then_bins_by_a_round_width() {
    let rows: Vec<Item> = (0..=100).map(|i| (f64::from(i), "a")).collect();
    // About 8 bins over 0 to 100: 12.5 rounds up to 20.
    let mut s = scenario(HistogramSpec::new(SIZE).bins(Bins::Count(8)), rows);
    let f = settled(&mut s);
    let views: Vec<_> = (s.effects.iter())
        .filter_map(|e| match e {
            ChartEffect::ViewRequested(v) => v.grouping.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(views.len(), 2, "the range, then the bins");
    assert!(views[0].row_levels.is_empty());
    assert_eq!(
        views[1].row_levels,
        [Level::bucketed(SIZE, Bucket::width(20.0, None))]
    );
    // 0 to 20 holds 0..=19, and 100 alone is the last bin's.
    assert_eq!(f.bars.len(), 6);
    assert_eq!(f.bars[0].value, Some(20.0));
    assert_eq!(f.bars[5].value, Some(1.0));
}

#[test]
fn series_split_each_bin_side_by_side_and_the_tooltip_names_the_bin() {
    let rows = vec![(1.0, "a"), (1.5, "b"), (2.5, "b"), (3.0, "a")];
    let spec = HistogramSpec::new(SIZE).bins(Bins::Width(2.0)).series(KIND);
    let mut s = scenario(spec, rows);
    let f = settled(&mut s);
    assert_eq!(f.bars.len(), 4);
    assert_eq!(f.texts(TextStyle::Legend), ["a", "b"]);
    let (a, b) = (&f.bars[0], &f.bars[2]);
    assert!(a.rect.x + a.rect.width <= b.rect.x + 0.01 && b.rect.x < f.bars[1].rect.x);
    s.act(Action::MoveFocus {
        axis: Axis::Cols,
        by: FocusStep::Item,
        forward: true,
        extend: false,
    });
    let tooltip = s.frame().tooltip.expect("a tooltip on the focused bin");
    assert_eq!(tooltip.title, "0 to 2");
    let rows: Vec<(&str, &str)> = (tooltip.rows.iter())
        .map(|r| (r.title.as_str(), r.value.as_str()))
        .collect();
    assert_eq!(rows, [("a", "1"), ("b", "1")]);
    // A histogram does not zoom.
    s.act(Action::TypeText("+".into()));
    assert!(s.take_effects().is_empty());
}

#[test]
fn degenerate_bins_and_values_still_bin_every_row_in_the_plot() {
    let one_value = vec![(5.0, "a"), (5.0, "a"), (5.0, "a")];
    let spread = vec![(1.0, "a"), (12.0, "a"), (30.0, "a")];
    let cases = [
        // One value: no range to divide, so bins one wide.
        (Bins::Count(10), one_value.clone()),
        (Bins::Count(0), spread.clone()),
        // A width no bin can have bins as the default count does.
        (Bins::Width(0.0), spread.clone()),
        (Bins::Width(-2.0), spread.clone()),
        (Bins::Width(f64::NAN), spread.clone()),
        (Bins::Width(f64::INFINITY), spread.clone()),
        (Bins::Count(10), Vec::new()),
    ];
    for (bins, rows) in cases {
        let total = rows.len() as f64;
        let mut s = scenario(HistogramSpec::new(SIZE).bins(bins), rows);
        let f = settled(&mut s);
        let counted: f64 = heights(&f).iter().flatten().sum();
        assert_eq!(counted, total, "{bins:?}");
        assert!(f.bars.len() <= 12, "{bins:?}: {} bins", f.bars.len());
        let p = f.plot;
        for b in &f.bars {
            let r = b.rect;
            assert!(r.x.is_finite() && r.y.is_finite(), "{bins:?}: {r:?}");
            assert!(r.x >= p.x - 0.01 && r.x + r.width <= p.x + p.width + 0.01);
        }
    }
    let mut s = scenario(HistogramSpec::new(SIZE).bins(Bins::Width(0.0)), spread);
    settled(&mut s);
    let last = (s.effects.iter()).rev().find_map(|e| match e {
        ChartEffect::ViewRequested(v) => v.grouping.clone(),
        _ => None,
    });
    // Width(0) bins as Count(10) does: 2.9 over 1 to 30 rounds to 5.
    assert_eq!(
        last.map(|g| g.row_levels),
        Some(vec![Level::bucketed(SIZE, Bucket::width(5.0, None))])
    );
}
