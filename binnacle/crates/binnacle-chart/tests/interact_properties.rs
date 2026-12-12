//! Focus, slices and row picks follow their Keys through any upserts and
//! deletes that keep those Keys.

use binnacle_chart::{BarSpec, Chart, ChartSpec, Surface};
use binnacle_core::{Action, Axis, FocusStep, Key, Value as Listed};
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::ChartScenario;
use hegel::TestCase;
use hegel::generators as gs;

type Row = (i64, i64);

fn rows(tc: &TestCase, categories: i64, series: i64) -> Vec<Row> {
    let row = || {
        let c = gs::integers::<i64>().min_value(0).max_value(categories - 1);
        let s = gs::integers::<i64>().min_value(0).max_value(series - 1);
        gs::tuples2(c, s)
    };
    tc.draw(gs::vecs(row()).min_size(1).max_size(80))
}

fn label(s: &ChartScenario<Row>, key: Key) -> Option<String> {
    match s.source.path(key)?.last()?.1.clone() {
        Listed::Text(t) => Some(t),
        Listed::Blank => None,
    }
}

#[hegel::test(test_cases = 100)]
fn focus_slices_and_picks_survive_updates_that_keep_their_keys(tc: TestCase) {
    let categories = tc.draw(gs::integers::<i64>().min_value(1).max_value(60));
    let series = tc.draw(gs::integers::<i64>().min_value(1).max_value(4));
    let first = rows(&tc, categories, series);
    let source = GroupedMemory::new(
        MemorySource::<Row>::new(first.len(), 2)
            .i64_column(Key(0), |r: &Row| Some(r.0))
            .i64_column(Key(1), |r: &Row| Some(r.1)),
    );
    let width = tc.draw(gs::integers::<u16>().min_value(8).max_value(120));
    let surface = Surface::new(width.into(), 10.0).dots(1.0, 8.0);
    let spec = ChartSpec::from(BarSpec::new(Key(0)).series(Key(1)));
    let mut s = ChartScenario::new(first, source, Chart::new(spec), surface);
    s.frame();
    let moves = tc.draw(
        gs::vecs(gs::integers::<u8>().max_value(5))
            .min_size(1)
            .max_size(30),
    );
    for m in moves {
        let (axis, by, forward) = match m {
            0 => (Axis::Cols, FocusStep::Item, true),
            1 => (Axis::Cols, FocusStep::Item, false),
            2 => (Axis::Rows, FocusStep::Item, true),
            3 => (Axis::Rows, FocusStep::Item, false),
            4 => (Axis::Rows, FocusStep::Edge, true),
            _ => (Axis::Rows, FocusStep::Edge, false),
        };
        s.act(Action::MoveFocus {
            axis,
            by,
            forward,
            extend: false,
        });
        s.frame();
    }
    s.frame();
    let mark = s.chart.focus().expect("a move focuses a mark");
    let want = (label(&s, mark.key), label(&s, mark.series));
    assert!(want.0.is_some() && want.1.is_some(), "{want:?}");
    s.act(Action::TypeText(" ".into()));
    let picks: Vec<Key> = tc
        .draw(gs::vecs(gs::integers::<u64>().max_value(1000)).max_size(5))
        .into_iter()
        .map(Key)
        .collect();
    s.chart.set_picks(picks.clone());
    let kept: Row = (
        want.0.as_ref().unwrap().parse().unwrap(),
        want.1.as_ref().unwrap().parse().unwrap(),
    );
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(5)) {
        let mut next = rows(&tc, categories, series);
        let at = tc.draw(gs::integers::<usize>().max_value(next.len()));
        next.insert(at, kept);
        s.replace(next);
        s.frame();
        let f = s.frame();
        let now = s.chart.focus().expect("focus kept");
        assert_eq!((label(&s, now.key), label(&s, now.series)), want);
        assert_eq!(now, mark, "the same Keys");
        assert_eq!(s.chart.slices(), [mark]);
        assert_eq!(s.chart.picks(), picks);
        if let Some(bar) = f.bars.iter().find(|b| b.id() == mark) {
            // Picked as a Slice; the row picks never shade a bar.
            assert!(bar.flags.focused && bar.flags.picked, "{bar:?}");
        }
        assert!(f.bars.iter().filter(|b| b.flags.focused).count() <= 1);
    }
}
