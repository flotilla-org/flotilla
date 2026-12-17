//! Seam 1 properties for Action Marks: whatever the Table Source sets and
//! clears, and however it sorts, filters or resets the rows in between, the
//! Grid holds each row's mark by Key, as a naive map does; Cancel on a row
//! marked Failed reports the dismissal and clears nothing itself.

use std::collections::HashMap;

use binnacle_core::{
    Action, ActionMark, Axis, AxisConfig, ChangeNotice, Effect, Grid, Key, Located, Viewport,
};
use hegel::TestCase;
use hegel::generators as gs;

const ROWS: u64 = 8;

#[derive(Clone, Debug)]
enum Step {
    Mark(u64, Option<ActionMark>),
    /// A sort: the rows shown, in this order.
    Sort(Vec<Key>),
    /// A filter: some of the rows, in some order.
    Filter(Vec<Key>),
    /// A Resync's page too big to diff, as one Reset.
    Resync(Vec<Key>),
    /// Cancel with focus on the row with this Key, if it is shown.
    Dismiss(u64),
}

#[hegel::composite]
fn mark(tc: &TestCase) -> Option<ActionMark> {
    match tc.draw(gs::integers::<u8>().max_value(2)) {
        0 => None,
        1 => Some(ActionMark::Pending {
            progress: tc.draw(gs::optional(gs::sampled_from(vec!["1/3".to_string()]))),
        }),
        _ => Some(ActionMark::Failed {
            reason: tc.draw(gs::sampled_from(vec![
                "refused".into(),
                "lost contact".into(),
            ])),
        }),
    }
}

#[hegel::composite]
fn step(tc: &TestCase) -> Step {
    let keys: Vec<Key> = (0..ROWS).map(Key).collect();
    match tc.draw(gs::integers::<u8>().max_value(4)) {
        0 => Step::Mark(tc.draw(gs::integers().max_value(ROWS - 1)), tc.draw(mark())),
        1 => Step::Sort(tc.draw(gs::permutations(keys))),
        2 => {
            let mut keys = tc.draw(gs::permutations(keys));
            keys.truncate(tc.draw(gs::integers::<usize>().max_value(ROWS as usize)));
            Step::Filter(keys)
        }
        3 => Step::Resync(tc.draw(gs::permutations(keys))),
        _ => Step::Dismiss(tc.draw(gs::integers().max_value(ROWS - 1))),
    }
}

fn frame(grid: &mut Grid, rows: &[Key]) {
    for (axis, range) in grid.begin_frame(Viewport::new(20.0, 20.0)) {
        match axis {
            Axis::Rows => {
                let end = (range.end as usize).min(rows.len());
                grid.set_window(axis, range.start, &rows[range.start as usize..end]);
            }
            Axis::Cols => grid.set_window(axis, 0, &[Key(0)]),
        }
    }
    grid.snapshot();
}

/// Drains the Effects, answering each `Locate` from `rows`.
fn drain(grid: &mut Grid, rows: &[Key]) -> Vec<Effect> {
    let mut effects = Vec::new();
    while let Some(stamped) = grid.poll_effect() {
        if let Effect::Locate { axis, key } = stamped.effect {
            let found = match axis {
                Axis::Rows => rows.iter().position(|&k| k == key),
                Axis::Cols => (key == Key(0)).then_some(0),
            };
            let answer = match found {
                Some(at) => Located::Found(at as u64),
                None => Located::Gone { suggest: None },
            };
            grid.located(axis, key, answer);
        }
        effects.push(stamped.effect);
    }
    effects
}

#[hegel::test(test_cases = 300)]
fn marks_follow_their_keys_until_the_source_clears_them(tc: TestCase) {
    let steps: Vec<Step> = tc.draw(gs::vecs(step()).max_size(20));
    let mut rows: Vec<Key> = (0..ROWS).map(Key).collect();
    let mut grid = Grid::new(AxisConfig::new(ROWS, 1.0), AxisConfig::new(1, 4.0));
    let mut model: HashMap<Key, ActionMark> = HashMap::new();
    frame(&mut grid, &rows);
    for step in steps {
        drain(&mut grid, &rows);
        match step {
            Step::Mark(row, mark) => {
                match &mark {
                    Some(m) => model.insert(Key(row), m.clone()),
                    None => model.remove(&Key(row)),
                };
                grid.set_action_mark(Key(row), mark);
            }
            Step::Sort(keys) => {
                rows = keys.into_iter().filter(|k| rows.contains(k)).collect();
                grid.notify(Axis::Rows, ChangeNotice::Reordered);
            }
            Step::Filter(keys) => {
                rows = keys;
                grid.notify(Axis::Rows, ChangeNotice::Refiltered(rows.len() as u64));
            }
            Step::Resync(keys) => {
                rows = keys;
                grid.notify(Axis::Rows, ChangeNotice::Reset(rows.len() as u64));
            }
            Step::Dismiss(row) => {
                if !rows.contains(&Key(row)) {
                    continue;
                }
                grid.set_focus(Key(row), Key(0));
                frame(&mut grid, &rows);
                drain(&mut grid, &rows);
                grid.action(Action::Cancel);
                let dismissed = drain(&mut grid, &rows)
                    .into_iter()
                    .filter(|e| matches!(e, Effect::ActionMarkDismissed { .. }))
                    .collect::<Vec<_>>();
                let failed = matches!(model.get(&Key(row)), Some(ActionMark::Failed { .. }));
                let want = match failed {
                    true => vec![Effect::ActionMarkDismissed { row: Key(row) }],
                    false => vec![],
                };
                assert_eq!(
                    dismissed, want,
                    "Cancel on {row} reports only a Failed mark"
                );
            }
        }
        frame(&mut grid, &rows);
        let snapshot = grid.snapshot();
        for k in (0..ROWS).map(Key) {
            assert_eq!(snapshot.action_mark(k), model.get(&k), "the mark of {k:?}");
        }
    }
}
