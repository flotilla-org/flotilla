//! Stats and gauges through the Chart's public API, fed by a grouped Table
//! Source as a host feeds them.

use binnacle_chart::{
    Chart, ChartField, ChartSpec, GaugeSpec, GaugeStyle, StatSpec, Surface, TextStyle,
};
use binnacle_core::{Action, ConditionTree};
use binnacle_core::{AggregateValue, Axis, Condition, FilterSpec, FocusStep, Key, Value as Listed};
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::{ChartFrame, ChartScenario};

const HOST: Key = Key(0);
const LOAD: Key = Key(1);

type Host = (&'static str, f64);

fn hosts(loads: &[(&'static str, f64)]) -> Vec<Host> {
    loads.to_vec()
}

fn scenario(spec: impl Into<ChartSpec>, rows: Vec<Host>, w: f32, h: f32) -> ChartScenario<Host> {
    let source = GroupedMemory::new(
        MemorySource::<Host>::new(rows.len(), 2)
            .bytes_column(HOST, |r: &Host| Some(r.0.as_bytes().into()))
            .text_column(HOST, |r: &Host| Some(r.0.into()))
            .f64_column(LOAD, |r: &Host| Some(r.1)),
    );
    let mut chart = Chart::new(spec);
    chart.set_field(HOST, ChartField::new("Host"));
    chart.set_field(
        LOAD,
        ChartField {
            unit: Some("%".into()),
            ..ChartField::new("Load")
        },
    );
    let surface = Surface::new(w, h).dots(1.0, 8.0);
    ChartScenario::new(rows, source, chart, surface)
}

fn settled(s: &mut ChartScenario<Host>) -> ChartFrame {
    s.frame();
    s.frame()
}

const FLEET: [(&str, f64); 3] = [("alpha", 20.0), ("beta", 50.0), ("gamma", 80.0)];

#[test]
fn a_stat_shows_its_one_aggregate_as_stable_text_and_follows_the_rows() {
    let mut s = scenario(
        StatSpec::new(AggregateValue::count()),
        hosts(&FLEET),
        20.0,
        4.0,
    );
    let f = settled(&mut s);
    assert_eq!(f.texts(TextStyle::Value), vec!["3"]);
    assert_eq!(f.texts(TextStyle::Label), vec!["Count"]);
    assert!(f.bars.is_empty() && f.arcs.is_empty());
    let mut more = hosts(&FLEET);
    more.push(("delta", 10.0));
    s.replace(more);
    assert_eq!(settled(&mut s).texts(TextStyle::Value), vec!["4"]);

    // A sum keeps its field's unit, and the summary carries it as text.
    let sum = StatSpec::new(AggregateValue::of(LOAD, "sum"));
    let mut s = scenario(sum, hosts(&FLEET), 20.0, 4.0);
    let f = settled(&mut s);
    assert_eq!(f.texts(TextStyle::Value), vec!["150%"]);
    assert_eq!(f.texts(TextStyle::Label), vec!["sum of Load"]);
    assert_eq!(
        f.summary.series[0].values,
        vec![(String::new(), "150%".into())]
    );
}

#[test]
fn a_count_stat_shows_the_sources_live_count_only_while_it_counts_every_row() {
    let mut s = scenario(
        StatSpec::new(AggregateValue::count()),
        hosts(&FLEET),
        20.0,
        4.0,
    );
    settled(&mut s);
    // A Described Table holds only its first rows; its Count is the table's.
    s.source_count = Some(12_000);
    assert_eq!(settled(&mut s).texts(TextStyle::Value), vec!["12000"]);
    // A linked filter narrows what the stat counts, so the rows count.
    s.chart.set_linked_filter(vec![Condition::one_of(
        HOST,
        vec![Listed::Text("alpha".into())],
    )]);
    assert_eq!(settled(&mut s).texts(TextStyle::Value), vec!["1"]);
    s.chart.set_linked_filter(vec![]);
    assert_eq!(settled(&mut s).texts(TextStyle::Value), vec!["12000"]);
    // The source's Count goes (a reset, a reconnect): back to the rows'.
    s.source_count = None;
    assert_eq!(settled(&mut s).texts(TextStyle::Value), vec!["3"]);

    // A filter with no conditions is no filter: the Count still shows.
    let none = FilterSpec::default().with_conditions(ConditionTree::from(vec![]));
    let mut s = scenario(
        StatSpec::new(AggregateValue::count()).filter(none),
        hosts(&FLEET),
        20.0,
        4.0,
    );
    s.source_count = Some(12_000);
    assert_eq!(settled(&mut s).texts(TextStyle::Value), vec!["12000"]);

    // So does a filter of the stat's own, or a sum.
    let beta = Condition::one_of(HOST, vec![Listed::Text("beta".into())]);
    let own = FilterSpec::default().with_conditions(ConditionTree::from(vec![beta]));
    let filtered = StatSpec::new(AggregateValue::count()).filter(own);
    let mut s = scenario(filtered, hosts(&FLEET), 20.0, 4.0);
    s.source_count = Some(12_000);
    assert_eq!(settled(&mut s).texts(TextStyle::Value), vec!["1"]);
    let mut s = scenario(
        StatSpec::new(AggregateValue::of(LOAD, "sum")),
        hosts(&FLEET),
        20.0,
        4.0,
    );
    s.source_count = Some(12_000);
    assert_eq!(settled(&mut s).texts(TextStyle::Value), vec!["150%"]);
}

/// Each ring's fill share and its label, left to right.
fn rings(f: &ChartFrame) -> Vec<(f32, String)> {
    let labels = f.texts(TextStyle::Label);
    assert_eq!(labels.len(), f.arcs.len());
    (f.arcs.iter().zip(labels))
        .map(|(a, l)| ((a.fraction * 100.0).round() / 100.0, l.to_owned()))
        .collect()
}

#[test]
fn a_gauge_per_group_fills_its_half_ring_over_the_range_and_follows_the_rows() {
    let spec = GaugeSpec::new(vec![AggregateValue::of(LOAD, "maximum")]).label(HOST);
    let mut s = scenario(spec, hosts(&FLEET), 60.0, 8.0);
    let f = settled(&mut s);
    // A value in % fills to 100 unless the spec says otherwise.
    let want = vec![
        (0.2, "alpha".into()),
        (0.5, "beta".into()),
        (0.8, "gamma".into()),
    ];
    assert_eq!(rings(&f), want);
    assert_eq!(f.texts(TextStyle::Value), vec!["20%", "50%", "80%"]);
    for a in &f.arcs {
        // A half ring, twice as wide as tall in cells, inside the plot.
        assert_eq!(
            (a.start, a.sweep),
            (std::f32::consts::PI, std::f32::consts::PI)
        );
        assert_eq!(a.radius.1, a.radius.0 / 2.0);
        let b = a.bounds();
        assert!(b.x >= 0.0 && b.x + b.width <= 60.0 && b.y >= 0.0 && b.y + b.height <= 8.0);
    }
    s.edit(1, LOAD, |r| r.1 = 95.0);
    assert_eq!(rings(&settled(&mut s))[1], (0.95, "beta".into()));

    // The spec's range: 40 to 60, beyond it clamped.
    let ranged = GaugeSpec::new(vec![AggregateValue::of(LOAD, "maximum")])
        .label(HOST)
        .range(Some(40.0), Some(60.0));
    let mut s = scenario(ranged, hosts(&FLEET), 60.0, 8.0);
    let shares: Vec<f32> = rings(&settled(&mut s)).into_iter().map(|r| r.0).collect();
    assert_eq!(shares, vec![0.0, 0.5, 1.0]);

    // Without a label, one gauge over every row, titled by its value.
    let whole = GaugeSpec::new(vec![AggregateValue::count()]);
    let mut s = scenario(whole, hosts(&FLEET), 30.0, 8.0);
    let f = settled(&mut s);
    assert_eq!(f.arcs.len(), 1);
    // Without a unit the range runs to a round number at or above the
    // greatest value, so the one gauge is more than half full.
    let share = f.arcs[0].fraction;
    assert!(share > 0.5 && share <= 1.0, "{share}");
    assert_eq!(f.texts(TextStyle::Label), vec!["Count"]);
    assert_eq!(f.texts(TextStyle::Value), vec!["3"]);
}

#[test]
fn a_bar_gauge_draws_a_line_per_group_with_its_fill_across_the_track() {
    let spec = GaugeSpec::new(vec![AggregateValue::of(LOAD, "maximum")])
        .label(HOST)
        .style(GaugeStyle::Bar);
    let mut s = scenario(spec, hosts(&FLEET), 40.0, 6.0);
    let f = settled(&mut s);
    assert!(f.vertical && f.arcs.is_empty() && f.scrollbar.is_none());
    assert_eq!(f.tracks.len(), 3);
    assert_eq!(f.texts(TextStyle::Label), vec!["alpha", "beta", "gamma"]);
    assert_eq!(f.texts(TextStyle::Value), vec!["20%", "50%", "80%"]);
    for (i, (bar, track)) in f.bars.iter().zip(&f.tracks).enumerate() {
        // A line each, the fill from the track's start, whole cells wide.
        assert_eq!((track.y, track.height), (i as f32, 1.0));
        assert_eq!((bar.rect.x, bar.rect.y), (track.x, track.y));
        let want = (track.width * [0.2, 0.5, 0.8][i]).round();
        assert_eq!(bar.rect.width, want, "line {i}");
    }
    // Label and value sit either side of the track.
    let label = &f.texts[0];
    let value = &f.texts[1];
    assert!(label.x + label.width <= f.tracks[0].x);
    assert!(f.tracks[0].x + f.tracks[0].width <= value.x);
}

#[test]
fn gauges_past_the_plot_scroll_and_focus_moving_down_reveals_them() {
    let rows: Vec<Host> = (0..40)
        .map(|i| (&*format!("h{i:02}").leak(), f64::from(i)))
        .collect();
    let spec = GaugeSpec::new(vec![AggregateValue::of(LOAD, "maximum")])
        .label(HOST)
        .style(GaugeStyle::Bar);
    let mut s = scenario(spec, rows, 30.0, 5.0);
    let f = settled(&mut s);
    assert_eq!(f.tracks.len(), 5);
    assert!(f.thumb.size < 1.0 && f.scrollbar.is_some());
    // The bands run down, so the Rows move focus along them.
    for _ in 0..7 {
        s.act(Action::MoveFocus {
            axis: Axis::Rows,
            by: FocusStep::Item,
            forward: true,
            extend: false,
        });
        s.frame();
    }
    let f = settled(&mut s);
    let focused: Vec<String> = (f.flagged(|b| b.flags.focused).into_iter())
        .map(|(band, _)| band)
        .collect();
    assert_eq!(focused, vec!["h06"]);
    assert_eq!(f.texts(TextStyle::Label).last(), Some(&"h06"));
}

#[test]
fn a_gauge_is_hovered_anywhere_on_its_ring_or_its_track_and_gives_a_tooltip() {
    let spec = GaugeSpec::new(vec![AggregateValue::of(LOAD, "maximum")]).label(HOST);
    let mut s = scenario(spec, hosts(&FLEET), 60.0, 8.0);
    let f = settled(&mut s);
    // Over the middle ring's left end, where it is filled.
    let ring = f.arcs[1];
    let b = ring.bounds();
    s.chart.hover(Some((b.x + 0.5, b.y + b.height - 0.5)));
    let tip = settled(&mut s).tooltip.expect("a tooltip");
    assert_eq!(tip.mark, ring.id());
    assert_eq!(tip.title, "beta");
    assert_eq!(tip.rows[0].value, "50%");

    // A bar gauge answers over its unfilled track as well as its fill.
    let bars = GaugeSpec::new(vec![AggregateValue::of(LOAD, "maximum")])
        .label(HOST)
        .style(GaugeStyle::Bar);
    let mut s = scenario(bars, hosts(&FLEET), 40.0, 6.0);
    let f = settled(&mut s);
    let track = f.tracks[0];
    s.chart
        .hover(Some((track.x + track.width - 0.5, track.y + 0.5)));
    let tip = settled(&mut s).tooltip.expect("a tooltip");
    assert_eq!(tip.mark, f.bars[0].id());
    assert_eq!(tip.title, "alpha");
}

#[test]
fn a_plot_narrower_than_a_ring_still_shows_one_smaller() {
    // One gauge on 8 characters, below a ring's least width of 10.
    let whole = GaugeSpec::new(vec![AggregateValue::count()]);
    let mut s = scenario(whole, hosts(&FLEET), 8.0, 6.0);
    let f = settled(&mut s);
    assert_eq!(f.arcs.len(), 1);
    assert!(f.scrollbar.is_none(), "one gauge has nothing to scroll");
    let b = f.arcs[0].bounds();
    assert!(b.x >= 0.0 && b.x + b.width <= 8.0, "{b:?}");
    // A gauge per host: one in view at a time, scrolling to the others.
    let spec = GaugeSpec::new(vec![AggregateValue::of(LOAD, "maximum")]).label(HOST);
    let mut s = scenario(spec, hosts(&FLEET), 8.0, 6.0);
    let f = settled(&mut s);
    assert_eq!(rings(&f), vec![(0.2, "alpha".to_owned())]);
    assert!(f.scrollbar.is_some() && f.thumb.size < 1.0);
}
