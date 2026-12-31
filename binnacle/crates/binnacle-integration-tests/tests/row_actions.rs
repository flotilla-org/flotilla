//! Seam 1 scenarios for Row Actions: a Table Source's catalogue and a
//! host's, availability asked only for the focused row when the row menu
//! opens or Activate is pressed, greyed entries with their reasons, the
//! menu's order and keys, the Activate chain, and `ActionInvoked`; the
//! Confirming prompt's keys and lines, and targets changing under it; the
//! parameter form ahead of the prompt.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use binnacle_core::{
    Action, ActionOrigin, ActionParam, Availability, Axis, AxisConfig, Button, Effect, FocusStep,
    Grid, Key, ParamType, ParamValue, Picks, PointerEvent, Position, RowAction, RowConfirm,
    Viewport,
};
use binnacle_memory::PumpSource;
use binnacle_testkit::{KeyedTable, Scenario, ScenarioSource};

const V: Viewport = Viewport {
    width: 30.0,
    height: 8.0,
};

type Rule = Rc<dyn Fn(Key) -> Vec<(String, Availability)>>;

/// A keyed table with a Row Action catalogue, whose availability for a row
/// `rule` gives; it notes each row it is asked about.
struct ActionTable {
    table: KeyedTable,
    catalogue: Vec<RowAction>,
    rule: Rule,
    asked: Rc<RefCell<Vec<Key>>>,
}

impl ScenarioSource for ActionTable {
    fn window(&mut self, axis: Axis, range: Range<Position>) -> Vec<Key> {
        self.table.window(axis, range)
    }
}

impl PumpSource for ActionTable {
    fn locate(&mut self, axis: Axis, key: Key) -> binnacle_core::Located {
        self.table.locate(axis, key)
    }

    fn row_actions(&mut self, row: Key) -> Vec<(String, Availability)> {
        self.asked.borrow_mut().push(row);
        (self.rule)(row)
    }
}

fn available(ids: &[&str]) -> Vec<(String, Availability)> {
    ids.iter()
        .map(|id| (id.to_string(), Availability::Available))
        .collect()
}

/// Six rows over three columns; rows 1 high under a 1-high header band,
/// columns 8 wide beside a 4-wide row band.
fn table(catalogue: Vec<RowAction>, rule: Rule) -> Scenario<ActionTable> {
    let mut grid = Grid::new(
        AxisConfig::new(6, 1.0).header(1.0),
        AxisConfig::new(3, 8.0).header(4.0),
    );
    let source = ActionTable {
        table: KeyedTable::new(6, 3),
        catalogue,
        rule,
        asked: Rc::default(),
    };
    grid.set_row_actions(ActionOrigin::Source, source.catalogue.clone());
    let mut s = Scenario::new(grid, source);
    s.frame(V);
    s.input(|g| g.set_focus(Key(2), Key(1)));
    s.frame(V);
    s.pump();
    s
}

fn shipments() -> Vec<RowAction> {
    vec![
        RowAction::invoke("track", "Track").key('t'),
        RowAction::open("notes", "Open notes").key('n'),
        RowAction::invoke("abandon", "Abandon")
            .key('a')
            .destructive(true),
        RowAction::invoke("explain", "Explain").key('e'),
    ]
}

fn menu_labels(s: &mut Scenario<ActionTable>) -> Vec<String> {
    let snapshot = s.grid.snapshot();
    let Some(menu) = snapshot.row_menu() else {
        return Vec::new();
    };
    menu.entries.iter().map(|e| e.text()).collect()
}

fn invoked(effects: &[Effect]) -> Vec<(String, Vec<Key>)> {
    (effects.iter())
        .filter_map(|e| match e {
            Effect::ActionInvoked { action, rows, .. } => Some((action.clone(), rows.clone())),
            _ => None,
        })
        .collect()
}

fn activated(effects: &[Effect]) -> usize {
    (effects.iter())
        .filter(|e| matches!(e, Effect::Activated { .. }))
        .count()
}

#[test]
fn availability_is_asked_only_for_the_focused_row_when_the_menu_opens() {
    let mut s = table(
        shipments(),
        Rc::new(|_| available(&["track", "notes", "abandon", "explain"])),
    );
    let asked = s.source.asked.clone();
    for _ in 0..3 {
        s.input(|g| {
            g.action(Action::MoveFocus {
                axis: Axis::Rows,
                by: FocusStep::Item,
                forward: true,
                extend: false,
            })
        });
        s.frame(V);
    }
    s.input(|g| g.action(Action::Scroll { dx: 0.0, dy: 1.0 }));
    s.frame(V);
    assert!(
        asked.borrow().is_empty(),
        "moving and scrolling ask nothing"
    );
    assert!(s.grid.snapshot().row_menu().is_none());

    s.input(|g| g.action(Action::OpenRowMenu));
    let effects = s.effects();
    assert!(effects.contains(&Effect::RowActionsRequested { rows: vec![Key(5)] }));
    assert_eq!(*asked.borrow(), vec![Key(5)], "only the focused row");
    s.frame(V);
    s.frame(V);
    assert_eq!(asked.borrow().len(), 1, "an open menu asks no more");
    let snapshot = s.grid.snapshot();
    let menu = snapshot.row_menu().expect("the menu is open");
    assert_eq!(menu.row, Key(5));
    assert!(menu.answered);
}

#[test]
fn without_a_catalogue_the_menu_does_not_open() {
    let mut s = table(Vec::new(), Rc::new(|_| Vec::new()));
    assert!(s.grid.refuses(&Action::OpenRowMenu));
    s.input(|g| g.action(Action::OpenRowMenu));
    assert_eq!(s.effects(), vec![]);
    assert!(s.grid.snapshot().row_menu().is_none());
    assert!(s.source.asked.borrow().is_empty());
}

#[test]
fn greyed_entries_carry_their_condition_or_why_they_are_broken() {
    let mut catalogue = shipments();
    catalogue.push(RowAction::invoke("resume", "Resume").broken("no such verb"));
    let condition = "state is running".to_string();
    let rule: Rule = Rc::new(move |_| {
        let mut a = available(&["track", "resume"]);
        a.insert(
            1,
            (
                "abandon".into(),
                Availability::Inapplicable {
                    condition: condition.clone(),
                },
            ),
        );
        a
    });
    let mut s = table(catalogue, rule);
    s.input(|g| g.action(Action::OpenRowMenu));
    s.frame(V);
    assert_eq!(
        menu_labels(&mut s),
        [
            "Track",
            "Abandon (state is running)",
            "Resume (broken: no such verb)",
        ],
        "notes and explain, which the row doesn't take, are left out"
    );

    // A greyed entry's key runs nothing and leaves the menu open.
    s.input(|g| g.action(Action::TypeText("a".into())));
    assert_eq!(invoked(&s.effects()), vec![]);
    assert!(s.grid.snapshot().row_menu().is_some());
}

#[test]
fn the_menu_lists_open_actions_then_the_sources_then_the_hosts() {
    let mut s = table(
        shipments(),
        Rc::new(|_| available(&["track", "notes", "abandon", "explain"])),
    );
    let host = vec![
        RowAction::invoke("copy-link", "Copy link").key('c'),
        RowAction::open("browser", "Open in browser").key('b'),
    ];
    s.grid.set_row_actions(ActionOrigin::Host, host);

    s.input(|g| g.action(Action::OpenRowMenu));
    let effects = s.effects();
    s.frame(V);
    let snapshot = s.grid.snapshot();
    assert!(
        !snapshot.row_menu().unwrap().answered,
        "the host's part is still due"
    );
    assert!(snapshot.row_menu().unwrap().entries.is_empty());
    assert!(effects.contains(&Effect::RowActionsRequested { rows: vec![Key(2)] }));
    s.grid.row_actions_answered(
        ActionOrigin::Host,
        Key(2),
        available(&["copy-link", "browser"]),
    );
    assert_eq!(
        menu_labels(&mut s),
        [
            "Open notes",
            "Open in browser",
            "Track",
            "Abandon",
            "Explain",
            "Copy link"
        ]
    );

    // Host actions run by their keys as the source's do.
    s.input(|g| g.action(Action::TypeText("c".into())));
    assert_eq!(
        invoked(&s.effects()),
        [("copy-link".to_string(), vec![Key(2)])]
    );
}

#[test]
fn keys_cursor_and_cancel_in_the_menu() {
    let mut s = table(
        shipments(),
        Rc::new(|_| available(&["track", "notes", "abandon", "explain"])),
    );
    s.input(|g| g.action(Action::OpenRowMenu));
    s.frame(V);
    assert_eq!(s.grid.snapshot().row_menu().unwrap().cursor, 0);

    // Keys other than the entries' do nothing, and focus moves are the
    // cursor's while the menu is open.
    s.input(|g| g.action(Action::TypeText("z".into())));
    let down = Action::MoveFocus {
        axis: Axis::Rows,
        by: FocusStep::Item,
        forward: true,
        extend: false,
    };
    s.input(|g| g.action(down.clone()));
    s.input(|g| g.action(down.clone()));
    let effects = s.effects();
    assert!(!effects.iter().any(|e| matches!(
        e,
        Effect::FocusChanged { .. } | Effect::TextTyped { .. } | Effect::ActionInvoked { .. }
    )));
    let snapshot = s.grid.snapshot();
    assert_eq!(snapshot.focus(Axis::Rows).unwrap().key, Some(Key(2)));
    let menu = snapshot.row_menu().unwrap();
    assert_eq!(menu.cursor, 2);
    assert_eq!(menu.entries[2].action.id, "abandon");

    // Activate runs the entry under the cursor and closes the menu.
    s.input(|g| g.action(Action::Activate));
    let effects = s.effects();
    assert_eq!(invoked(&effects), [("abandon".to_string(), vec![Key(2)])]);
    assert_eq!(activated(&effects), 0);
    assert!(s.grid.snapshot().row_menu().is_none());

    // A key runs its entry.
    s.input(|g| g.action(Action::OpenRowMenu));
    s.frame(V);
    s.input(|g| g.action(Action::TypeText("e".into())));
    assert_eq!(
        invoked(&s.effects()),
        [("explain".to_string(), vec![Key(2)])]
    );

    // Cancel, or the menu key again, closes it running nothing.
    for close in [Action::Cancel, Action::OpenRowMenu] {
        s.input(|g| g.action(Action::OpenRowMenu));
        s.frame(V);
        s.input(|g| g.action(close));
        assert_eq!(invoked(&s.effects()), vec![]);
        assert!(s.grid.snapshot().row_menu().is_none());
    }

    // A click on an entry runs it.
    s.input(|g| g.action(Action::OpenRowMenu));
    s.frame(V);
    s.input(|g| g.choose_row_action(1));
    assert_eq!(invoked(&s.effects()), [("track".to_string(), vec![Key(2)])]);
}

#[test]
fn the_menu_closes_when_focus_leaves_its_row() {
    let mut s = table(shipments(), Rc::new(|_| available(&["track"])));
    s.input(|g| g.action(Action::OpenRowMenu));
    s.frame(V);
    assert!(s.grid.snapshot().row_menu().is_some());
    let removed = s.source.table.remove(Axis::Rows, 2, 1);
    s.input(|g| g.notify(Axis::Rows, removed));
    s.frame(V);
    assert!(s.grid.snapshot().row_menu().is_none());
}

#[test]
fn activate_runs_the_default_else_the_first_open_action_else_activates() {
    let catalogue = vec![
        RowAction::invoke("track", "Track"),
        RowAction::open("notes", "Open notes"),
        RowAction::invoke("explain", "Explain").default_action(true),
    ];
    // Row 0 takes the default; row 1 has it greyed; row 2 takes nothing.
    let rule: Rule = Rc::new(|row| match row.0 {
        0 => available(&["track", "notes", "explain"]),
        1 => {
            let mut a = available(&["track", "notes"]);
            let condition = "no".to_string();
            a.push(("explain".into(), Availability::Inapplicable { condition }));
            a
        }
        _ => Vec::new(),
    });
    let mut s = table(catalogue, rule);
    let activate = |s: &mut Scenario<ActionTable>, row: u64| {
        s.input(|g| g.set_focus(Key(row), Key(1)));
        s.frame(V);
        s.pump();
        s.input(|g| g.action(Action::Activate));
        s.effects()
    };

    let effects = activate(&mut s, 0);
    assert_eq!(invoked(&effects), [("explain".to_string(), vec![Key(0)])]);
    assert_eq!(activated(&effects), 0);
    let effects = activate(&mut s, 1);
    assert_eq!(invoked(&effects), [("notes".to_string(), vec![Key(1)])]);
    let effects = activate(&mut s, 2);
    assert_eq!(invoked(&effects), vec![]);
    assert!(effects.contains(&Effect::Activated {
        row: Key(2),
        col: Key(1),
        drill_down: None
    }));
    assert_eq!(
        *s.source.asked.borrow(),
        [Key(0), Key(1), Key(2)],
        "each Activate asks once, for its row"
    );
}

#[test]
fn activate_without_a_catalogue_emits_activated_at_once() {
    let mut s = table(Vec::new(), Rc::new(|_| Vec::new()));
    s.input(|g| g.action(Action::Activate));
    let queued: Vec<Effect> = std::iter::from_fn(|| s.grid.poll_effect())
        .map(|e| e.effect)
        .collect();
    assert_eq!(
        queued,
        [Effect::Activated {
            row: Key(2),
            col: Key(1),
            drill_down: None
        }]
    );
}

#[test]
fn a_double_click_runs_the_activate_chain() {
    let catalogue = vec![RowAction::open("notes", "Open notes")];
    let mut s = table(catalogue, Rc::new(|_| available(&["notes"])));
    // Row 3's middle column: past the 4-wide band, under the 1-high header.
    s.input(|g| {
        g.pointer(PointerEvent::down(15.0, 4.5));
        g.pointer(PointerEvent::up(15.0, 4.5));
        g.pointer(PointerEvent::down(15.0, 4.5).clicks(2));
        g.pointer(PointerEvent::up(15.0, 4.5));
    });
    let effects = s.effects();
    assert_eq!(invoked(&effects), [("notes".to_string(), vec![Key(3)])]);
    assert_eq!(activated(&effects), 0);
}

#[test]
fn a_right_click_focuses_the_cell_and_opens_its_rows_menu() {
    let mut s = table(shipments(), Rc::new(|_| available(&["track"])));
    s.input(|g| g.pointer(PointerEvent::down(15.0, 5.5).button(Button::Secondary)));
    let effects = s.effects();
    assert!(effects.contains(&Effect::RowActionsRequested { rows: vec![Key(4)] }));
    s.frame(V);
    let snapshot = s.grid.snapshot();
    assert_eq!(snapshot.focus(Axis::Rows).unwrap().key, Some(Key(4)));
    assert_eq!(snapshot.row_menu().unwrap().row, Key(4));

    // A press anywhere closes it.
    s.input(|g| g.pointer(PointerEvent::down(15.0, 3.5)));
    s.input(|g| g.pointer(PointerEvent::up(15.0, 3.5)));
    s.frame(V);
    assert!(s.grid.snapshot().row_menu().is_none());
}

#[test]
fn an_activate_left_unanswered_is_dropped_by_cancel_or_a_focus_move() {
    let mut s = table(shipments(), Rc::new(|_| available(&["notes"])));
    let host = vec![RowAction::invoke("copy-link", "Copy link")];
    s.grid.set_row_actions(ActionOrigin::Host, host);
    // The host never answers, so Activate waits.
    s.input(|g| g.action(Action::Activate));
    assert_eq!(invoked(&s.effects()), vec![]);
    s.input(|g| g.action(Action::Cancel));
    s.input(|g| g.row_actions_answered(ActionOrigin::Host, Key(2), Vec::new()));
    let effects = s.effects();
    assert_eq!((invoked(&effects), activated(&effects)), (vec![], 0));

    s.input(|g| g.action(Action::Activate));
    s.effects();
    // Answered before any Snapshot has seen focus move.
    s.input(|g| {
        g.set_focus(Key(4), Key(1));
        g.row_actions_answered(ActionOrigin::Host, Key(2), Vec::new());
    });
    let effects = s.effects();
    assert_eq!((invoked(&effects), activated(&effects)), (vec![], 0));
}

#[test]
fn a_catalogue_change_drops_a_waiting_activate_and_asks_an_open_menu_again() {
    let mut s = table(shipments(), Rc::new(|_| available(&["notes"])));
    let host = vec![RowAction::invoke("copy-link", "Copy link")];
    // The host never answers, so Activate waits until its catalogue changes.
    s.grid.set_row_actions(ActionOrigin::Host, host.clone());
    s.input(|g| g.action(Action::Activate));
    s.effects();
    s.input(|g| g.set_row_actions(ActionOrigin::Host, Vec::new()));
    s.input(|g| g.row_actions_answered(ActionOrigin::Source, Key(2), available(&["notes"])));
    let effects = s.effects();
    assert_eq!((invoked(&effects), activated(&effects)), (vec![], 0));

    s.grid.set_row_actions(ActionOrigin::Host, host.clone());
    s.input(|g| g.action(Action::OpenRowMenu));
    s.frame(V);
    s.effects();
    s.input(|g| g.set_row_actions(ActionOrigin::Host, host));
    assert!(
        s.effects().is_empty(),
        "the same catalogue again asks nothing"
    );
    let share = vec![RowAction::invoke("share", "Share")];
    s.input(|g| g.set_row_actions(ActionOrigin::Host, share));
    let effects = s.effects();
    assert!(effects.contains(&Effect::RowActionsRequested { rows: vec![Key(2)] }));
    s.input(|g| g.row_actions_answered(ActionOrigin::Host, Key(2), available(&["share"])));
    s.frame(V);
    assert_eq!(
        menu_labels(&mut s),
        ["Open notes", "Share"],
        "the menu shows the new catalogue"
    );

    s.input(|g| {
        g.set_row_actions(ActionOrigin::Host, Vec::new());
        g.set_row_actions(ActionOrigin::Source, Vec::new());
    });
    assert!(s.grid.snapshot().row_menu().is_none(), "no catalogue left");
    // The keys are the grid's again.
    s.input(|g| {
        g.action(Action::MoveFocus {
            axis: Axis::Rows,
            by: FocusStep::Item,
            forward: true,
            extend: false,
        })
    });
    let snapshot = s.grid.snapshot();
    assert_eq!(snapshot.focus(Axis::Rows).unwrap().key, Some(Key(3)));
}

/// Abandon (destructive) and Retry (not), each taking each row and asking
/// first; rows 1, 3 and 4 picked, row 2 focused.
fn confirming(rule: Rule) -> Scenario<ActionTable> {
    let catalogue = vec![
        RowAction::invoke("abandon", "Abandon")
            .key('a')
            .picks(Picks::Each)
            .destructive(true)
            .confirm("Abandon {name}"),
        RowAction::invoke("retry", "Retry")
            .key('r')
            .picks(Picks::Each)
            .confirm("Retry {name}"),
    ];
    let mut s = table(catalogue, rule);
    s.input(|g| {
        for k in [1, 3, 4] {
            g.pick(Axis::Rows, Key(k));
        }
    });
    s.frame(V);
    s
}

fn picked() -> Vec<Key> {
    vec![Key(1), Key(3), Key(4)]
}

#[test]
fn y_confirms_n_and_esc_cancel_and_enter_cancels_only_a_destructive_action() {
    let both = || -> Rule { Rc::new(|_| available(&["abandon", "retry"])) };
    let cases = [
        ('a', Action::TypeText("y".into()), true),
        ('a', Action::TypeText("n".into()), false),
        ('a', Action::Cancel, false),
        ('a', Action::Activate, false),
        ('r', Action::Activate, true),
        ('r', Action::Cancel, false),
    ];
    for (key, answer, runs) in cases {
        let mut s = confirming(both());
        s.input(|g| g.action(Action::OpenRowMenu));
        s.frame(V);
        s.input(|g| g.action(Action::TypeText(key.into())));
        assert!(invoked(&s.effects()).is_empty(), "it asks first");
        let snapshot = s.frame(V);
        let prompt = snapshot.row_confirm().expect("the prompt is open");
        assert_eq!(prompt.targets, picked());

        // The prompt holds the keys.
        s.input(|g| {
            g.action(Action::MoveFocus {
                axis: Axis::Rows,
                by: FocusStep::Item,
                forward: true,
                extend: false,
            });
            g.action(Action::TypeText("a".into()));
        });
        assert_eq!(
            s.frame(V).focus(Axis::Rows).and_then(|f| f.key),
            Some(Key(2))
        );

        s.input(|g| g.action(answer.clone()));
        let effects = s.effects();
        let id = if key == 'a' { "abandon" } else { "retry" };
        let want = match runs {
            true => vec![(id.to_string(), picked())],
            false => Vec::new(),
        };
        assert_eq!(invoked(&effects), want, "{key} then {answer:?}");
        let asked_again = effects.contains(&Effect::RowActionsRequested { rows: picked() });
        assert_eq!(asked_again, runs, "a confirmed action looks again");
        assert!(s.frame(V).row_confirm().is_none());
    }
}

#[test]
fn targets_that_change_while_the_prompt_is_open_are_dropped_on_confirm() {
    let applies = Rc::new(RefCell::new(vec![Key(1), Key(3), Key(4)]));
    let rule: Rule = {
        let applies = applies.clone();
        Rc::new(move |row| match applies.borrow().contains(&row) {
            true => available(&["retry"]),
            false => Vec::new(),
        })
    };
    let mut s = confirming(rule);
    s.input(|g| g.action(Action::OpenRowMenu));
    s.frame(V);
    s.input(|g| g.action(Action::TypeText("r".into())));
    s.frame(V);
    // Row 3 no longer takes it, and row 4 leaves the view.
    applies.borrow_mut().retain(|&k| k != Key(3));
    let removed = s.source.table.remove(Axis::Rows, 4, 1);
    s.input(|g| g.notify(Axis::Rows, removed));
    s.frame(V);
    assert!(
        s.grid.snapshot().row_confirm().is_some(),
        "the prompt stays"
    );
    s.input(|g| g.action(Action::TypeText("y".into())));
    assert_eq!(invoked(&s.effects()), [("retry".to_string(), vec![Key(1)])]);

    // None left runs nothing.
    s.input(|g| g.action(Action::OpenRowMenu));
    s.frame(V);
    s.input(|g| g.action(Action::TypeText("r".into())));
    s.frame(V);
    applies.borrow_mut().clear();
    s.input(|g| g.action(Action::TypeText("y".into())));
    assert!(invoked(&s.effects()).is_empty());
}

#[test]
fn the_prompt_counts_several_targets_then_shows_five_lines() {
    let action = RowAction::invoke("abandon", "Abandon").confirm("{name} on {port} {nope");
    let cell = |row: Key, name: &str| match name {
        "name" => Some(format!("n{}", row.0)),
        "port" => Some(format!("p{}", row.0)),
        _ => None,
    };
    let targets: Vec<Key> = (1..=7).map(Key).collect();
    let several = RowConfirm {
        action: &action,
        targets: &targets,
        questions: &[None, Some("End {it}?".into())],
    };
    assert_eq!(
        several.lines(cell),
        [
            "7 rows",
            "n1 on p1 {nope",
            "End {it}?",
            "n3 on p3 {nope",
            "n4 on p4 {nope",
            "n5 on p5 {nope",
            "…and 2 more",
        ]
    );
    let action = action.confirm("Abandon {name} {other}?");
    let one = RowConfirm {
        action: &action,
        targets: &targets[..1],
        questions: &[],
    };
    assert_eq!(one.lines(cell), ["Abandon n1 {other}?"]);
}

#[test]
fn the_form_comes_before_the_prompt_and_its_values_go_to_every_target() {
    let catalogue = vec![
        RowAction::invoke("abandon", "Abandon")
            .key('a')
            .picks(Picks::Each)
            .confirm("Abandon {name}")
            .param(ActionParam::new("reason", "Reason", ParamType::Text).required(true))
            .param(ActionParam::new("force", "Force", ParamType::Boolean).default_text("false")),
    ];
    let mut s = table(catalogue, Rc::new(|_| available(&["abandon"])));
    s.input(|g| {
        for k in [1, 3, 4] {
            g.pick(Axis::Rows, Key(k));
        }
    });
    s.frame(V);
    let down = |forward| Action::MoveFocus {
        axis: Axis::Rows,
        by: FocusStep::Item,
        forward,
        extend: false,
    };
    let open = |s: &mut Scenario<ActionTable>| {
        s.input(|g| g.action(Action::OpenRowMenu));
        s.frame(V);
        s.input(|g| g.action(Action::TypeText("a".into())));
    };

    open(&mut s);
    s.input(|g| g.action(Action::Cancel));
    assert!(s.frame(V).row_form().is_none(), "Esc cancels the form");

    open(&mut s);
    s.input(|g| {
        g.action(down(true));
        g.action(Action::Activate);
    });
    let snapshot = s.frame(V);
    let form = snapshot.row_form().expect("the reason is required");
    assert_eq!(form.field, 1, "a move along the rows moves between fields");
    assert!(snapshot.row_confirm().is_none());
    s.input(|g| {
        g.action(down(false));
        g.fill_param(0, "stale");
        g.action(Action::Activate);
    });
    assert!(invoked(&s.effects()).is_empty(), "it asks first");
    assert!(s.frame(V).row_confirm().is_some(), "then the prompt");
    s.input(|g| g.action(Action::TypeText("y".into())));
    let values = (s.effects().into_iter())
        .find_map(|e| match e {
            Effect::ActionInvoked { rows, values, .. } => Some((rows, values)),
            _ => None,
        })
        .expect("it runs once confirmed");
    assert_eq!(
        values,
        (
            picked(),
            vec![
                ("reason".into(), ParamValue::Text("stale".into())),
                ("force".into(), ParamValue::Boolean(false)),
            ]
        )
    );
}

#[test]
fn a_form_with_no_prompt_runs_on_the_targets_still_picked_once_submitted() {
    let catalogue = vec![
        RowAction::invoke("note", "Note")
            .picks(Picks::Each)
            .param(ActionParam::new("text", "Text", ParamType::Text)),
    ];
    let mut s = table(catalogue, Rc::new(|_| available(&["note"])));
    s.input(|g| {
        for k in [1, 3, 4] {
            g.pick(Axis::Rows, Key(k));
        }
        g.action(Action::OpenRowMenu);
    });
    s.frame(V);
    s.input(|g| {
        g.choose_row_action(0);
        g.unpick(Axis::Rows, Key(3));
        g.submit_params();
    });
    let effects = s.effects();
    assert_eq!(
        invoked(&effects),
        [(String::from("note"), vec![Key(1), Key(4)])]
    );
}

#[test]
fn a_row_subject_clause_with_several_targets_offers_no_picker_but_takes_typed_text() {
    let vessel = ParamType::Subject {
        kind: "vessel".into(),
        view: None,
        where_: Some("convoy == row.subject".into()),
    };
    let catalogue = vec![
        RowAction::invoke("resume", "Resume")
            .picks(Picks::Each)
            .param(ActionParam::new("vessel", "Vessel", vessel)),
    ];
    let mut s = table(catalogue, Rc::new(|_| available(&["resume"])));
    s.input(|g| {
        for k in [1, 3] {
            g.pick(Axis::Rows, Key(k));
        }
        g.action(Action::OpenRowMenu);
        for k in [1, 3] {
            g.row_subject_answered(Key(k), format!("convoy:c{k}"));
        }
    });
    s.frame(V);
    s.input(|g| g.choose_row_action(0));
    let snapshot = s.grid.snapshot();
    let form = snapshot.row_form().expect("the form opens");
    assert!(!form.offers_picker(0));
    s.input(|g| {
        g.pick_subject(0);
        g.fill_param(0, "work");
        g.submit_params();
    });
    let effects = s.effects();
    assert!(!effects.iter().any(|e| matches!(e, Effect::PickSubject(_))));
    let values = (effects.iter()).find_map(|e| match e {
        Effect::ActionInvoked { rows, values, .. } => Some((rows.clone(), values.clone())),
        _ => None,
    });
    assert_eq!(
        values,
        Some((
            vec![Key(1), Key(3)],
            vec![("vessel".into(), ParamValue::Text("work".into()))]
        ))
    );
}
