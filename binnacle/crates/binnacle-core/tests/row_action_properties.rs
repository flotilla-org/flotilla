//! Seam 1 properties for Row Actions: over any Table Source and host
//! catalogues and any availability the row has, the row menu lists exactly
//! the actions the row takes, Open first, then the source's, then the
//! host's, each greyed as answered or as its catalogue breaks it; and
//! Activate runs what a naive reading of the chain picks.

use binnacle_core::{
    Action, ActionKind, ActionOrigin, Availability, AxisConfig, Effect, Grid, Key, RowAction,
    Viewport,
};
use hegel::TestCase;
use hegel::generators as gs;

const ROW: Key = Key(1);

/// One drawn catalogue entry with how the row answers for it, if at all.
#[derive(Clone, Debug)]
struct Drawn {
    origin: ActionOrigin,
    action: RowAction,
    answer: Option<Availability>,
}

#[hegel::composite]
fn availability(tc: &TestCase) -> Availability {
    tc.draw(gs::sampled_from(vec![
        Availability::Available,
        Availability::Inapplicable {
            condition: "state is done".into(),
        },
        Availability::Broken {
            reason: "bad".into(),
        },
    ]))
}

#[hegel::composite]
fn drawn(tc: &TestCase) -> Drawn {
    // Few ids, so the two origins share some.
    let id = tc.draw(gs::integers::<u8>().max_value(5));
    let origin = tc.draw(gs::sampled_from(vec![
        ActionOrigin::Source,
        ActionOrigin::Host,
    ]));
    let open = tc.draw(gs::booleans());
    let label = format!("{id}");
    let mut action = match open {
        true => RowAction::open(format!("a{id}"), label),
        false => RowAction::invoke(format!("a{id}"), label),
    };
    action = action.default_action(tc.draw(gs::weighted_booleans(0.3)));
    if tc.draw(gs::weighted_booleans(0.2)) {
        action = action.broken("gone");
    }
    let answer = tc.draw(gs::optional(availability()));
    Drawn {
        origin,
        action,
        answer,
    }
}

/// The Grid with the drawn catalogues, focused on `ROW`, answered.
fn grid(entries: &[Drawn]) -> Grid {
    let mut grid = Grid::new(AxisConfig::new(3, 1.0), AxisConfig::new(2, 4.0));
    for origin in ActionOrigin::ALL {
        let catalogue = (entries.iter())
            .filter(|d| d.origin == origin)
            .map(|d| d.action.clone())
            .collect();
        grid.set_row_actions(origin, catalogue);
    }
    grid.begin_frame(Viewport::new(20.0, 5.0));
    grid.set_window(binnacle_core::Axis::Rows, 0, &[Key(0), Key(1), Key(2)]);
    grid.set_window(binnacle_core::Axis::Cols, 0, &[Key(0), Key(1)]);
    grid.set_focus(ROW, Key(0));
    grid.snapshot();
    while grid.poll_effect().is_some() {}
    grid
}

fn answer(grid: &mut Grid, entries: &[Drawn]) {
    for origin in ActionOrigin::ALL {
        let answers = (entries.iter())
            .filter(|d| d.origin == origin)
            .filter_map(|d| Some((d.action.id.clone(), d.answer.clone()?)))
            .collect();
        grid.row_actions_answered(origin, ROW, answers);
    }
}

/// The menu a naive reading gives: each id once (the first from the
/// source, else the host's first), where the row answers for it, in the
/// order of kind, origin and catalogue.
fn model(entries: &[Drawn]) -> Vec<(String, ActionOrigin, Availability, bool, ActionKind)> {
    let mut chosen: Vec<&Drawn> = Vec::new();
    for origin in ActionOrigin::ALL {
        for d in entries.iter().filter(|d| d.origin == origin) {
            if !chosen.iter().any(|c| c.action.id == d.action.id) {
                chosen.push(d);
            }
        }
    }
    let mut menu = Vec::new();
    for kind in [ActionKind::Open, ActionKind::Invoke] {
        for origin in ActionOrigin::ALL {
            for d in &chosen {
                if d.action.kind != kind || d.origin != origin {
                    continue;
                }
                // The row answers by id: the first answer its origin gives.
                let Some(answer) = (entries.iter())
                    .filter(|e| e.origin == origin && e.action.id == d.action.id)
                    .find_map(|e| e.answer.clone())
                else {
                    continue;
                };
                let availability = match &d.action.broken {
                    Some(reason) => Availability::Broken {
                        reason: reason.clone(),
                    },
                    None => answer,
                };
                menu.push((
                    d.action.id.clone(),
                    origin,
                    availability,
                    d.action.default,
                    kind,
                ));
            }
        }
    }
    menu
}

#[hegel::test(test_cases = 500)]
fn the_menu_lists_what_the_row_takes_in_menu_order(tc: TestCase) {
    let entries: Vec<Drawn> = tc.draw(gs::vecs(drawn()).max_size(10));
    let mut grid = grid(&entries);
    grid.action(Action::OpenRowMenu);
    answer(&mut grid, &entries);
    let want = model(&entries);
    let snapshot = grid.snapshot();
    let Some(menu) = snapshot.row_menu() else {
        assert!(entries.is_empty(), "a catalogue opens the menu");
        return;
    };
    let got: Vec<_> = (menu.entries.iter())
        .map(|e| {
            let a = e.action;
            (
                a.id.clone(),
                e.origin,
                e.availability.clone(),
                a.default,
                a.kind,
            )
        })
        .collect();
    assert_eq!(got, want);
    let first = want.iter().position(|m| m.2.is_available());
    assert_eq!(
        menu.cursor,
        first.unwrap_or(0),
        "the cursor starts on the first available"
    );
}

#[hegel::test(test_cases = 500)]
fn activate_runs_the_available_default_else_open_else_activates(tc: TestCase) {
    let entries: Vec<Drawn> = tc.draw(gs::vecs(drawn()).max_size(10));
    let mut grid = grid(&entries);
    grid.action(Action::Activate);
    answer(&mut grid, &entries);
    let effects: Vec<Effect> = std::iter::from_fn(|| grid.poll_effect())
        .map(|s| s.effect)
        .filter(|e| !matches!(e, Effect::RowActionsRequested { .. }))
        .collect();
    let menu = model(&entries);
    let mut available = menu.iter().filter(|m| m.2.is_available());
    let want =
        (available.clone().find(|m| m.3)).or_else(|| available.find(|m| m.4 == ActionKind::Open));
    let expected = match want {
        Some((id, ..)) => Effect::ActionInvoked {
            action: id.clone(),
            rows: vec![ROW],
        },
        None => Effect::Activated {
            row: ROW,
            col: Key(0),
            drill_down: None,
        },
    };
    assert_eq!(effects, [expected]);
}
