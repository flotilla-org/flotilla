//! What a user does to a bar chart and what a host sets on it, through the
//! Chart's public API with the Grid's Actions.

use binnacle_chart::{BarSpec, Chart, ChartEffect, ChartSpec, MarkId, Surface};
use binnacle_core::{
    Action, Axis, Condition, ConditionTree, FilterSpec, FocusStep, Key, TextQuery, Value as Listed,
};
use binnacle_group::GroupedMemory;
use binnacle_memory::MemorySource;
use binnacle_testkit::chart::{ChartFrame, ChartScenario};

const STATE: Key = Key(0);
const STAGE: Key = Key(1);
const HOST: Key = Key(2);

type Job = (&'static str, &'static str, &'static str);

fn jobs(counts: &[(&'static str, &'static str, usize)]) -> Vec<Job> {
    (counts.iter())
        .flat_map(|&(state, stage, n)| {
            (0..n).map(move |i| (state, stage, if i % 2 == 0 { "alpha" } else { "beta" }))
        })
        .collect()
}

fn text(key: Key, f: fn(&Job) -> &'static str) -> impl Fn(MemorySource<Job>) -> MemorySource<Job> {
    move |s: MemorySource<Job>| {
        s.bytes_column(key, move |j: &Job| Some(f(j).as_bytes().into()))
            .text_column(key, move |j: &Job| Some(f(j).into()))
    }
}

fn scenario(spec: impl Into<ChartSpec>, jobs: Vec<Job>) -> ChartScenario<Job> {
    let source = MemorySource::<Job>::new(jobs.len(), 3);
    let source = text(STATE, |j| j.0)(source);
    let source = text(STAGE, |j| j.1)(source);
    let source = text(HOST, |j| j.2)(source);
    let surface = Surface::new(48.0, 12.0).dots(1.0, 8.0);
    ChartScenario::new(jobs, GroupedMemory::new(source), Chart::new(spec), surface)
}

fn moved(axis: Axis, by: FocusStep, forward: bool) -> Action {
    Action::MoveFocus {
        axis,
        by,
        forward,
        extend: false,
    }
}

const RIGHT: Action = Action::MoveFocus {
    axis: Axis::Cols,
    by: FocusStep::Item,
    forward: true,
    extend: false,
};
const LEFT: Action = Action::MoveFocus {
    axis: Axis::Cols,
    by: FocusStep::Item,
    forward: false,
    extend: false,
};
const DOWN: Action = Action::MoveFocus {
    axis: Axis::Rows,
    by: FocusStep::Item,
    forward: true,
    extend: false,
};

fn space() -> Action {
    Action::TypeText(" ".into())
}

fn focused(f: &ChartFrame) -> Vec<(String, String)> {
    f.flagged(|b| b.flags.focused)
}

fn pair(band: &str, series: &str) -> Vec<(String, String)> {
    vec![(band.to_owned(), series.to_owned())]
}

fn four_states() -> Vec<Job> {
    jobs(&[
        ("done", "build", 3),
        ("done", "test", 1),
        ("failed", "test", 2),
        ("queued", "build", 1),
        ("running", "build", 2),
        ("running", "test", 2),
    ])
}

#[test]
fn focus_steps_along_x_between_series_and_to_either_end() {
    let mut s = scenario(BarSpec::new(STATE).series(STAGE), four_states());
    s.frame();
    assert_eq!(s.chart.focus(), None);
    s.act(RIGHT);
    assert_eq!(
        focused(&s.frame()),
        pair("done", "build"),
        "the first move focuses"
    );
    s.act(RIGHT);
    assert_eq!(focused(&s.frame()), pair("failed", "build"));
    s.act(DOWN);
    assert_eq!(focused(&s.frame()), pair("failed", "test"));
    s.act(DOWN);
    assert_eq!(
        focused(&s.frame()),
        pair("failed", "test"),
        "no series past the last"
    );
    s.act(moved(Axis::Rows, FocusStep::Edge, true));
    assert_eq!(focused(&s.frame()), pair("running", "test"), "End");
    s.act(RIGHT);
    assert_eq!(
        focused(&s.frame()),
        pair("running", "test"),
        "no band past the last"
    );
    s.act(moved(Axis::Rows, FocusStep::Edge, false));
    assert_eq!(focused(&s.frame()), pair("done", "test"), "Home");
    s.act(LEFT);
    assert_eq!(focused(&s.frame()), pair("done", "test"));
}

#[test]
fn focus_keeps_its_bar_by_key_through_updates_and_falls_back_to_the_nearest() {
    let mut s = scenario(BarSpec::new(STATE).series(STAGE), four_states());
    s.frame();
    for action in [RIGHT, RIGHT, RIGHT, DOWN] {
        s.act(action);
    }
    assert_eq!(focused(&s.frame()), pair("queued", "test"));
    // A band before it goes and one comes after: focus stays on queued.
    s.replace(jobs(&[
        ("done", "build", 3),
        ("queued", "build", 1),
        ("queued", "test", 4),
        ("running", "build", 2),
        ("zombie", "test", 2),
    ]));
    assert_eq!(focused(&s.frame()), pair("queued", "test"));
    // Queued goes: focus lands on the band now where it was, in its series.
    s.replace(jobs(&[
        ("done", "build", 3),
        ("running", "build", 2),
        ("running", "test", 1),
        ("zombie", "test", 2),
    ]));
    assert_eq!(focused(&s.frame()), pair("running", "test"));
}

#[test]
fn while_focus_waits_for_its_band_enter_and_moves_wait_too() {
    let mut s = scenario(BarSpec::new(STATE).series(STAGE), four_states());
    s.frame();
    for action in [RIGHT, RIGHT, RIGHT] {
        s.act(action);
    }
    let f = s.frame();
    assert_eq!(focused(&f), pair("queued", "build"));
    // A Window that lacks queued but has another band at its Position: the
    // chart asks where queued went, and until the answer Enter would drill
    // into the other band and a step would start from it.
    let mut keys: Vec<Key> = f.bars.iter().map(|b| b.key).collect();
    keys.dedup();
    let at = keys
        .iter()
        .position(|&k| Some(k) == s.chart.focus().map(|m| m.key));
    keys[at.unwrap()] = Key(u64::MAX - 7);
    s.chart.set_window(Axis::Rows, 0, &keys);
    // Labelled in the same frame, as a host labels each Window it sends.
    let labels: Vec<binnacle_format::Value> = (0..keys.len())
        .map(|i| binnacle_format::Value::Text(format!("band {i}")))
        .collect();
    s.chart.set_labels(Axis::Rows, 0, &labels);
    s.act(Action::Activate);
    s.act(RIGHT);
    let effects: Vec<ChartEffect> = std::iter::from_fn(|| s.chart.poll_effect()).collect();
    assert!(
        effects
            .iter()
            .all(|e| !matches!(e, ChartEffect::Activated { .. })),
        "{effects:?}"
    );
    assert!(effects.iter().any(|e| matches!(e, ChartEffect::Locate(_))));
    // A Window that has queued again ends the wait, with no answer: Enter
    // drills into queued.
    let mut back = keys.clone();
    back[at.unwrap()] = f.bar("queued", "build").unwrap().key;
    s.chart.set_window(Axis::Rows, 0, &back);
    s.chart.set_labels(Axis::Rows, 0, &labels);
    s.act(Action::Activate);
    let effects: Vec<ChartEffect> = std::iter::from_fn(|| s.chart.poll_effect()).collect();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, ChartEffect::Activated { .. })),
        "{effects:?}"
    );
    s.chart.set_window(Axis::Rows, 0, &keys);
    // Answered (the made-up Key is gone), focus keeps its Position; once
    // the source's own Window is back, it is on queued, unmoved by the step.
    s.frame();
    s.replace(four_states());
    assert_eq!(focused(&s.frame()), pair("queued", "build"));
}

#[test]
fn hover_and_focus_give_the_same_tooltip() {
    let mut s = scenario(BarSpec::new(STATE).series(STAGE), four_states());
    let f = s.frame();
    let bar = *f.bar("failed", "test").unwrap();
    let (x, y) = (
        bar.rect.x + bar.rect.width / 2.0,
        bar.rect.y + bar.rect.height - 0.5,
    );
    assert_eq!(s.chart.hit(x, y), Some(bar.id()));
    s.chart.hover(Some((x, y)));
    let hovered = s.frame();
    assert_eq!(hovered.flagged(|b| b.flags.hovered), pair("failed", "test"));
    assert!(hovered.damage.overlay && !hovered.damage.marks);
    let tip = hovered.tooltip.clone().expect("a tooltip");
    assert_eq!(tip.title, "failed");
    assert_eq!(tip.rows.len(), 1);
    assert_eq!(
        (tip.rows[0].title.as_str(), tip.rows[0].value.as_str()),
        ("test", "2")
    );
    assert_eq!(tip.rows[0].paint, bar.paint);
    s.chart.hover(None);
    assert_eq!(s.frame().tooltip, None);
    for action in [RIGHT, RIGHT, DOWN] {
        s.act(action);
    }
    assert_eq!(s.frame().tooltip, Some(tip), "focus gives the same model");
    // The pointer wins over focus while it hovers another bar.
    let other = *s.frame().bar("done", "build").unwrap();
    s.chart
        .hover(Some((other.rect.x, other.rect.y + other.rect.height - 0.5)));
    let over = s.frame().tooltip.unwrap();
    assert_eq!((over.mark, over.title.as_str()), (other.id(), "done"));
    // Outside the plot nothing is hit.
    assert_eq!(s.chart.hit(-1.0, 0.0), None);
}

#[test]
fn space_toggles_a_slice_esc_clears_and_x_does_nothing_on_a_bar() {
    let mut s = scenario(BarSpec::new(STATE).series(STAGE), four_states());
    s.frame();
    s.act(RIGHT);
    s.act(space());
    let f = s.frame();
    assert_eq!(f.flagged(|b| b.flags.picked), pair("done", "build"));
    let done = f.bar("done", "build").unwrap().id();
    assert_eq!(s.take_effects(), [ChartEffect::SlicesChanged(vec![done])]);
    s.act(Action::OpenRowMenu);
    assert_eq!(
        s.take_effects(),
        [],
        "x opens nothing on an aggregated mark"
    );
    s.act(RIGHT);
    s.act(space());
    let f = s.frame();
    let failed = f.bar("failed", "build").unwrap().id();
    assert_eq!(
        s.take_effects(),
        [ChartEffect::SlicesChanged(vec![done, failed])]
    );
    s.act(space());
    assert_eq!(s.take_effects(), [ChartEffect::SlicesChanged(vec![done])]);
    s.act(Action::Cancel);
    assert_eq!(s.take_effects(), [ChartEffect::SlicesChanged(vec![])]);
    assert!(s.frame().flagged(|b| b.flags.picked).is_empty());
    s.act(Action::Cancel);
    assert_eq!(s.take_effects(), [], "nothing left to clear");
}

#[test]
fn row_picks_round_trip_survive_updates_and_esc_clears_them() {
    let mut s = scenario(BarSpec::new(STATE), four_states());
    s.frame();
    let picks = vec![Key(3), Key(7)];
    s.chart.set_picks(picks.clone());
    assert_eq!(s.chart.picks(), picks);
    assert_eq!(s.take_effects(), [], "the host's own picks are not echoed");
    s.replace(jobs(&[("done", "build", 9)]));
    s.frame();
    assert_eq!(
        s.chart.picks(),
        picks,
        "picks are Keys, kept through updates"
    );
    // Row picks are row Keys: a pick never shades an aggregated bar, even
    // one equal to a band's Key. They show on raw marks (#486).
    let bands: Vec<Key> = s.frame().bars.iter().map(|b| b.key).collect();
    s.chart.set_picks(bands.clone());
    assert!(s.frame().bars.iter().all(|b| !b.flags.picked));
    s.act(Action::Cancel);
    assert_eq!(s.take_effects(), [ChartEffect::PicksChanged(vec![])]);
    assert!(s.chart.picks().is_empty());
}

#[test]
fn enter_on_a_bar_drills_down_through_the_filters_in_force() {
    let alpha = Condition::one_of(HOST, vec![Listed::Text("alpha".into())]);
    // A quick filter is never read: the Drill-Down Spec could not carry it.
    // Read, "beta" would leave no alpha rows to draw.
    let filter = (FilterSpec::default().with_quick(Some(TextQuery::new("beta"))))
        .with_conditions(ConditionTree::from(vec![alpha.clone()]));
    let mut s = scenario(
        BarSpec::new(STATE).series(STAGE).filter(filter),
        four_states(),
    );
    let linked = Condition::one_of(
        STATE,
        vec![Listed::Text("running".into()), Listed::Text("done".into())],
    );
    s.chart.set_linked_filter(vec![linked.clone()]);
    s.frame();
    for action in [RIGHT, RIGHT, DOWN] {
        s.act(action);
    }
    let f = s.frame();
    assert_eq!(focused(&f), pair("running", "test"));
    s.act(Action::Activate);
    let mark = f.bar("running", "test").unwrap().id();
    let want = vec![
        linked,
        alpha,
        Condition::one_of(STATE, vec![Listed::Text("running".into())]),
        Condition::one_of(STAGE, vec![Listed::Text("test".into())]),
    ];
    assert_eq!(
        s.take_effects(),
        [ChartEffect::Activated {
            mark,
            drill_down: binnacle_core::DrillDown::new(want)
        }]
    );
}

fn counts(f: &ChartFrame) -> Vec<(String, f64)> {
    (f.labels.iter().zip(&f.bars))
        .map(|((band, _), b)| (band.clone(), b.value.unwrap()))
        .collect()
}

fn named(pairs: &[(&str, f64)]) -> Vec<(String, f64)> {
    pairs.iter().map(|&(s, v)| (s.to_owned(), v)).collect()
}

#[test]
fn a_linked_filter_narrows_the_chart_anded_with_its_own() {
    let builds = Condition::one_of(STAGE, vec![Listed::Text("build".into())]);
    let filter = FilterSpec::default().with_conditions(ConditionTree::from(vec![builds]));
    let mut s = scenario(BarSpec::new(STATE).filter(filter), four_states());
    assert_eq!(
        counts(&s.frame()),
        named(&[("done", 3.0), ("queued", 1.0), ("running", 2.0)])
    );
    let mut not_done = Condition::one_of(STATE, vec![Listed::Text("done".into())]);
    not_done.not = true;
    s.chart.set_linked_filter(vec![not_done.clone()]);
    assert_eq!(
        counts(&s.frame()),
        named(&[("queued", 1.0), ("running", 2.0)])
    );
    let views = s
        .effects
        .iter()
        .filter(|e| matches!(e, ChartEffect::ViewRequested(_)))
        .count();
    s.chart.set_linked_filter(vec![not_done]);
    s.frame();
    let again = s
        .effects
        .iter()
        .filter(|e| matches!(e, ChartEffect::ViewRequested(_)))
        .count();
    assert_eq!(again, views, "the same filter asks for nothing");
    s.chart.set_linked_filter(Vec::new());
    assert_eq!(
        counts(&s.frame()),
        named(&[("done", 3.0), ("queued", 1.0), ("running", 2.0)])
    );
}

#[test]
fn an_unbound_variable_makes_the_chart_unavailable_until_bound() {
    let on_host = Condition::one_of(HOST, vec![Listed::Text("bind.host".into())]);
    // Only a whole value is a variable: this text query stays as it is.
    let literal = Condition::text(STATE, TextQuery::new("n"));
    let not_a_variable = Condition::one_of(
        STAGE,
        vec![
            Listed::Text("build".into()),
            Listed::Text("test".into()),
            Listed::Text("x bind.missing".into()),
        ],
    );
    let filter = FilterSpec::default().with_conditions(ConditionTree::from(vec![
        on_host,
        literal,
        not_a_variable,
    ]));
    let mut s = scenario(BarSpec::new(STATE).filter(filter), four_states());
    let f = s.frame();
    assert_eq!(f.unbound, ["host"]);
    assert!(f.bars.is_empty(), "an unavailable chart draws no marks");
    assert!(
        !s.effects
            .iter()
            .any(|e| matches!(e, ChartEffect::ViewRequested(_))),
        "and asks for nothing"
    );
    s.chart
        .set_binding("host", Some(Listed::Text("beta".into())));
    let f = s.frame();
    assert!(f.unbound.is_empty());
    // Beta has every second job of each state and stage: done 1 (of build
    // 3; test 1 has none), failed 1, running 1 + 1, queued none; and only
    // done and running have an "n".
    assert_eq!(counts(&f), named(&[("done", 1.0), ("running", 2.0)]));
    s.act(RIGHT);
    s.frame();
    s.take_effects();
    s.chart.set_binding("host", None);
    let f = s.frame();
    assert_eq!(f.unbound, ["host"]);
    assert!(f.bars.is_empty(), "unbound again, the chart draws nothing");
    // Its last View Spec is no longer in force, so Enter drills nowhere;
    // and with no marks in view, Space picks nothing.
    s.act(Action::Activate);
    s.act(space());
    assert_eq!(s.take_effects(), []);
    assert!(s.chart.slices().is_empty());
}

#[test]
fn every_snapshot_carries_the_data_as_text() {
    let mut s = scenario(BarSpec::new(STATE).series(STAGE), four_states());
    let f = s.frame();
    let series: Vec<(&str, Vec<(String, String)>)> = (f.summary.series.iter())
        .map(|s| (s.title.as_str(), s.values.clone()))
        .collect();
    let v = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|&(a, b)| (a.to_owned(), b.to_owned()))
            .collect()
    };
    assert_eq!(
        series,
        vec![
            (
                "build",
                v(&[
                    ("done", "3"),
                    ("failed", "∅"),
                    ("queued", "1"),
                    ("running", "2")
                ])
            ),
            (
                "test",
                v(&[
                    ("done", "1"),
                    ("failed", "2"),
                    ("queued", "∅"),
                    ("running", "2")
                ])
            ),
        ]
    );
    let _: MarkId = f.bars[0].id();
}

#[test]
fn a_variable_bound_to_a_blank_in_a_text_query_narrows_nothing() {
    let on_state = Condition::text(STATE, TextQuery::new("bind.state"));
    let filter = FilterSpec::default().with_conditions(ConditionTree::from(vec![on_state]));
    let mut s = scenario(BarSpec::new(STATE).filter(filter), four_states());
    s.chart
        .set_binding("state", Some(Listed::Text("run".into())));
    assert_eq!(counts(&s.frame()), named(&[("running", 4.0)]));
    // A blank binding drops the condition: every state, as "any" would.
    s.chart.set_binding("state", Some(Listed::Blank));
    let f = s.frame();
    assert!(f.unbound.is_empty());
    let all = [
        ("done", 4.0),
        ("failed", 2.0),
        ("queued", 1.0),
        ("running", 4.0),
    ];
    assert_eq!(counts(&f), named(&all));
}

#[test]
fn a_slice_whose_band_leaves_stays_picked_and_shows_when_it_returns() {
    let mut s = scenario(BarSpec::new(STATE), four_states());
    s.frame();
    for action in [RIGHT, RIGHT] {
        s.act(action);
    }
    s.frame();
    s.act(space());
    let slice = s.chart.slices().to_vec();
    assert_eq!(s.frame().flagged(|b| b.flags.picked).len(), 1);
    // Failed leaves the data: its Slice is kept, drawn on nothing.
    s.replace(jobs(&[("done", "build", 3), ("running", "build", 2)]));
    let f = s.frame();
    assert_eq!(s.chart.slices(), slice);
    assert!(f.flagged(|b| b.flags.picked).is_empty());
    // Back with the same Key, it shows picked again.
    s.replace(four_states());
    let picked = s.frame().flagged(|b| b.flags.picked);
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].0, "failed");
}
