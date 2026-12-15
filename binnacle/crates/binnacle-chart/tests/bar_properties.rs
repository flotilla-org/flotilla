//! Whatever the rows and the surface, a bar chart's marks stay inside what
//! its plot allows.

use binnacle_chart::{BarSpec, Chart, ChartSpec, Surface};
use binnacle_core::Key;
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::ChartScenario;
use hegel::TestCase;
use hegel::generators as gs;

type Row = (i64, i64);

#[hegel::test(test_cases = 150)]
fn marks_never_exceed_the_plot_whatever_the_row_count(tc: TestCase) {
    let categories = tc.draw(gs::integers::<i64>().min_value(1).max_value(400));
    let series = tc.draw(gs::integers::<i64>().min_value(1).max_value(8));
    let n = tc.draw(gs::integers::<usize>().min_value(0).max_value(600));
    let rows: Vec<Row> = (0..n)
        .map(|i| {
            let i = i as i64;
            (i * 7919 % categories, i * 31 % series)
        })
        .collect();
    let width = tc.draw(gs::integers::<u16>().min_value(0).max_value(240));
    let height = tc.draw(gs::integers::<u16>().min_value(0).max_value(60));
    let dots = tc.draw(gs::sampled_from(vec![(1.0, 1.0), (1.0, 8.0), (2.0, 2.0)]));
    let split = tc.draw(gs::booleans());
    let source = GroupedMemory::new(
        MemorySource::<Row>::new(rows.len(), 2)
            .i64_column(Key(0), |r: &Row| Some(r.0))
            .i64_column(Key(1), |r: &Row| Some(r.1)),
    );
    let spec = match split {
        true => BarSpec::new(Key(0)).series(Key(1)),
        false => BarSpec::new(Key(0)),
    };
    let surface = Surface::new(width.into(), height.into()).dots(dots.0, dots.1);
    let mut s = ChartScenario::new(rows, source, Chart::new(ChartSpec::from(spec)), surface);
    s.frame();
    let f = s.frame();
    let p = f.plot;
    let dot = 1.0 / dots.0;
    let columns = (p.width * dots.0).round() as usize;
    assert!(
        f.bars.len() <= columns,
        "{} bars in {columns} dots",
        f.bars.len()
    );
    let mut bars = f.bars.clone();
    bars.sort_by(|a, b| a.rect.x.total_cmp(&b.rect.x));
    for bar in &bars {
        let r = bar.rect;
        assert!(r.width >= dot - 1e-3, "{r:?} thinner than a dot");
        assert!(
            r.x >= p.x && r.x + r.width <= p.x + p.width + 1e-3,
            "{r:?} outside {p:?}"
        );
        assert!(
            r.y >= p.y - 1e-3 && r.y + r.height <= p.y + p.height + 1e-3,
            "{r:?} outside {p:?}"
        );
        assert!(!bar.flags.pending, "every value came");
    }
    // Every band but those cut by the plot's edges shows all its bars.
    let columns = s.chart.columns().min(binnacle_chart::MAX_SERIES) as usize;
    let mut bands: Vec<(Key, usize)> = Vec::new();
    for bar in &bars {
        match bands.last_mut() {
            Some((key, n)) if *key == bar.key => *n += 1,
            _ => bands.push((bar.key, 1)),
        }
    }
    let inner = bands.len().saturating_sub(1);
    for (key, n) in bands.iter().take(inner).skip(1) {
        assert_eq!(*n, columns, "band {key:?} lacks bars");
    }
    for pair in bars.windows(2) {
        let (a, b) = (pair[0].rect, pair[1].rect);
        assert!(a.x + a.width <= b.x + 1e-3, "{a:?} overlaps {b:?}");
    }
    assert!(p.x >= 0.0 && p.y >= 0.0);
    if f.plot.width > 0.0 {
        let on_dot = |v: f32, d: f32| ((v * d).round() - v * d).abs() < 1e-3;
        assert!(
            on_dot(p.x, dots.0) && on_dot(p.x + p.width, dots.0),
            "{p:?} off the dots"
        );
        assert!(
            on_dot(p.y, dots.1) && on_dot(p.y + p.height, dots.1),
            "{p:?} off the dots"
        );
    }
    // Room for one band of bars at a dot each shows bars.
    let shown = match split {
        true => (s.rows.iter().map(|r| r.1))
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        false => 1,
    };
    if n > 0 && p.width * dots.0 >= (shown as f32 / 0.8).ceil() + 2.0 {
        assert!(!f.bars.is_empty(), "no bars in {p:?}");
    }
    assert!(p.x + p.width <= f32::from(width) + 1e-3 && p.y + p.height <= f32::from(height) + 1e-3);
}

/// Whatever moves focus makes along a band axis wider than the plot, the
/// focused bar is drawn inside the plot at the bars' one width.
#[hegel::test(test_cases = 100)]
fn focus_anywhere_on_a_scrolling_axis_stays_drawn_at_the_fixed_width(tc: TestCase) {
    use binnacle_core::{Action, Axis, FocusStep};
    let categories = tc.draw(gs::integers::<i64>().min_value(1).max_value(400));
    let rows: Vec<Row> = (0..categories).map(|i| (i, 0)).collect();
    let width = tc.draw(gs::integers::<u16>().min_value(8).max_value(120));
    let source = GroupedMemory::new(
        MemorySource::<Row>::new(rows.len(), 2)
            .i64_column(Key(0), |r: &Row| Some(r.0))
            .i64_column(Key(1), |r: &Row| Some(r.1)),
    );
    let spec = ChartSpec::from(BarSpec::new(Key(0)));
    let surface = Surface::new(width.into(), 10.0).dots(1.0, 8.0);
    let mut s = ChartScenario::new(rows, source, Chart::new(spec), surface);
    s.frame();
    let moves = tc.draw(
        gs::vecs(gs::sampled_from(vec![
            (FocusStep::Item, true),
            (FocusStep::Item, false),
            (FocusStep::Page, true),
            (FocusStep::Page, false),
            (FocusStep::Edge, true),
            (FocusStep::Edge, false),
        ]))
        .min_size(1)
        .max_size(30),
    );
    for (by, forward) in moves {
        s.act(Action::MoveFocus {
            axis: Axis::Cols,
            by,
            forward,
            extend: false,
        });
        s.frame();
        let f = s.frame();
        let p = f.plot;
        let focused: Vec<_> = f.bars.iter().filter(|b| b.flags.focused).collect();
        assert_eq!(focused.len(), 1, "one focused bar drawn");
        let r = focused[0].rect;
        assert!(
            r.x >= p.x && r.x + r.width <= p.x + p.width + 1e-3,
            "{r:?} outside {p:?}"
        );
        let sizes: Vec<f32> = f.bands.iter().map(|b| b.size).collect();
        assert!(sizes.windows(2).all(|w| w[0] == w[1]), "{sizes:?}");
    }
}
