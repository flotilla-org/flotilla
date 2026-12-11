//! Seam 1 properties for Row Actions: over any Table Source and host
//! catalogues and any availability the row has, the row menu lists exactly
//! the actions the row takes, Open first, then the source's, then the
//! host's, each greyed as answered or as its catalogue breaks it; and
//! Activate runs what a naive reading of the chain picks. Over any picks
//! and filter, the menu acts on the picks the view shows, else the focused
//! row, and runs an action only on the targets it applies to. Over any
//! parameters and any text typed, the form opens with the defaults and
//! submits only values of each parameter's type, a subject's text as
//! typed. Only a subject field offering the Subject Picker asks for a
//! pick, carrying the invoking row's subject when there is one target, and
//! a pending pick holds the form until it is filled or cancelled.

use binnacle_core::{
    Action, ActionKind, ActionOrigin, ActionParam, Availability, Axis, AxisConfig, ChangeNotice,
    Effect, Grid, Key, Located, ParamType, ParamValue, Picks, RowAction, Viewport,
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
            values: Vec::new(),
        },
        None => Effect::Activated {
            row: ROW,
            col: Key(0),
            drill_down: None,
        },
    };
    assert_eq!(effects, [expected]);
}

const ROWS: u64 = 8;

/// A catalogue action's availability for each row that takes it.
#[derive(Clone, Debug)]
struct Taken {
    action: RowAction,
    rows: Vec<Option<Availability>>,
}

#[hegel::composite]
fn taken(tc: &TestCase) -> Taken {
    let picks = tc.draw(gs::sampled_from(vec![Picks::One, Picks::Each, Picks::Set]));
    let mut action = RowAction::invoke("", "Go").picks(picks);
    if tc.draw(gs::weighted_booleans(0.1)) {
        action = action.broken("gone");
    }
    let rows = tc.draw(
        gs::vecs(gs::optional(availability()))
            .min_size(ROWS as usize)
            .max_size(ROWS as usize),
    );
    Taken { action, rows }
}

#[hegel::test(test_cases = 500)]
fn the_menu_acts_on_the_picks_the_view_shows_else_the_focused_row(tc: TestCase) {
    let mut catalogue: Vec<Taken> = tc.draw(gs::vecs(taken()).min_size(1).max_size(4));
    for (i, t) in catalogue.iter_mut().enumerate() {
        t.action.id = format!("a{i}");
    }
    let picked: Vec<bool> = tc.draw(gs::vecs(gs::booleans()).min_size(8).max_size(8));
    let hidden: Vec<bool> = tc.draw(gs::vecs(gs::booleans()).min_size(8).max_size(8));
    let located: Vec<bool> = tc.draw(gs::vecs(gs::booleans()).min_size(8).max_size(8));
    let refilter = tc.draw(gs::booleans());
    let hidden = |k: u64| refilter && hidden[k as usize];
    let Some(focus) = (0..ROWS).find(|&k| !hidden(k)) else {
        return;
    };

    let mut grid = Grid::new(AxisConfig::new(ROWS, 1.0), AxisConfig::new(2, 4.0));
    let actions = catalogue.iter().map(|t| t.action.clone()).collect();
    grid.set_row_actions(ActionOrigin::Source, actions);
    grid.begin_frame(Viewport::new(20.0, 10.0));
    let keys: Vec<Key> = (0..ROWS).map(Key).collect();
    grid.set_window(Axis::Rows, 0, &keys);
    grid.set_window(Axis::Cols, 0, &[Key(0), Key(1)]);
    grid.set_focus(Key(focus), Key(0));
    for k in (0..ROWS).filter(|&k| picked[k as usize]) {
        grid.pick(Axis::Rows, Key(k));
    }
    grid.snapshot();
    while grid.poll_effect().is_some() {}
    if refilter {
        let shown: Vec<u64> = (0..ROWS).filter(|&k| !hidden(k)).collect();
        grid.notify(Axis::Rows, ChangeNotice::Refiltered(shown.len() as u64));
        // Picks not located yet may have left, so they are not shown.
        let locates: Vec<Key> = std::iter::from_fn(|| grid.poll_effect())
            .filter_map(|s| match s.effect {
                Effect::Locate { key, .. } => Some(key),
                _ => None,
            })
            .collect();
        // Focus is always located, and its pick with it.
        for key in locates {
            if key.0 != focus && !located[key.0 as usize] {
                continue;
            }
            let answer = match shown.iter().position(|&k| k == key.0) {
                Some(p) => Located::Found(p as u64),
                None => Located::Gone { suggest: None },
            };
            grid.located(Axis::Rows, key, answer);
        }
    }
    let shown_picks: Vec<Key> = (0..ROWS)
        .filter(|&k| picked[k as usize] && !hidden(k))
        .filter(|&k| !refilter || located[k as usize] || k == focus)
        .map(Key)
        .collect();
    let targets = match shown_picks.is_empty() {
        true => vec![Key(focus)],
        false => shown_picks,
    };

    grid.action(Action::OpenRowMenu);
    let asked: Vec<Vec<Key>> = std::iter::from_fn(|| grid.poll_effect())
        .filter_map(|s| match s.effect {
            Effect::RowActionsRequested { rows } => Some(rows),
            _ => None,
        })
        .collect();
    assert_eq!(
        asked,
        std::slice::from_ref(&targets),
        "availability is asked for the targets"
    );
    for &row in &targets {
        let answer = (catalogue.iter())
            .filter_map(|t| Some((t.action.id.clone(), t.rows[row.0 as usize].clone()?)))
            .collect();
        grid.row_actions_answered(ActionOrigin::Source, row, answer);
    }

    // Each action some target takes, with the split, a `one` action greyed
    // while there are several targets.
    let mut want = Vec::new();
    for t in &catalogue {
        let answers: Vec<&Availability> = (targets.iter())
            .filter_map(|r| t.rows[r.0 as usize].as_ref())
            .collect();
        let Some(&first) = answers.first() else {
            continue;
        };
        let applying: Vec<Key> = (targets.iter().copied())
            .filter(|r| {
                t.rows[r.0 as usize]
                    .as_ref()
                    .is_some_and(Availability::is_available)
            })
            .collect();
        let availability = match &t.action.broken {
            Some(reason) => Availability::Broken {
                reason: reason.clone(),
            },
            None if t.action.picks == Picks::One && targets.len() > 1 => {
                Availability::Inapplicable {
                    condition: "acts on one row".into(),
                }
            }
            None if !applying.is_empty() => Availability::Available,
            None => first.clone(),
        };
        want.push((t.action.id.clone(), availability, applying));
    }
    let snapshot = grid.snapshot();
    let menu = snapshot.row_menu().expect("the menu is open");
    let got: Vec<_> = (menu.entries.iter())
        .map(|e| {
            (
                e.action.id.clone(),
                e.availability.clone(),
                e.applies,
                e.targets,
            )
        })
        .collect();
    let model: Vec<_> = (want.iter())
        .map(|(id, a, applying)| (id.clone(), a.clone(), applying.len(), targets.len()))
        .collect();
    assert_eq!(got, model);

    let Some(index) = (want.iter()).position(|(_, a, _)| a.is_available()) else {
        return;
    };
    grid.choose_row_action(index);
    let invoked: Vec<Effect> = std::iter::from_fn(|| grid.poll_effect())
        .map(|s| s.effect)
        .filter(|e| matches!(e, Effect::ActionInvoked { .. }))
        .collect();
    assert_eq!(
        invoked,
        [Effect::ActionInvoked {
            action: want[index].0.clone(),
            rows: want[index].2.clone(),
            values: Vec::new(),
        }],
        "only the targets it applies to"
    );
}

/// Texts a field may hold: empty, of some type, or of none.
const TEXTS: [&str; 9] = [
    "", "x", "low", "true", "false", "2", " 2.5 ", "1e400", "nan",
];

/// A drawn parameter, and the text typed into its field, if any.
#[hegel::composite]
fn param(tc: &TestCase) -> (ActionParam, Option<String>) {
    let ty = tc.draw(gs::sampled_from(vec![
        ParamType::Text,
        ParamType::Number,
        ParamType::Boolean,
        ParamType::Enum(vec!["low".into(), "high".into()]),
        ParamType::Subject {
            kind: "vessel".into(),
            view: None,
            where_: Some("convoy == row.subject".into()),
        },
    ]));
    let text = || gs::sampled_from(TEXTS.iter().map(|t| t.to_string()).collect::<Vec<_>>());
    let mut param = ActionParam::new("", "Field", ty).required(tc.draw(gs::booleans()));
    if let Some(default) = tc.draw(gs::optional(text())) {
        param = param.default_text(default);
    }
    (param, tc.draw(gs::optional(text())))
}

/// What a naive reading of the types makes of `text`: no value when it is
/// empty and not required, else a value, else none at all.
fn value(param: &ActionParam, text: &str) -> Result<Option<ParamValue>, ()> {
    if text.is_empty() {
        return if param.required { Err(()) } else { Ok(None) };
    }
    let value = match &param.ty {
        ParamType::Text | ParamType::Subject { .. } => ParamValue::Text(text.into()),
        ParamType::Number => match text.trim().parse::<f64>() {
            Ok(n) if n.is_finite() => ParamValue::Number(n),
            _ => return Err(()),
        },
        ParamType::Boolean if text == "true" || text == "false" => {
            ParamValue::Boolean(text == "true")
        }
        ParamType::Enum(options) if options.iter().any(|o| o == text) => {
            ParamValue::Text(text.into())
        }
        _ => return Err(()),
    };
    Ok(Some(value))
}

#[hegel::test(test_cases = 500)]
fn the_form_opens_with_the_defaults_and_submits_only_values_of_each_type(tc: TestCase) {
    let drawn: Vec<(ActionParam, Option<String>)> =
        tc.draw(gs::vecs(param()).min_size(1).max_size(4));
    let mut action = RowAction::invoke("act", "Act");
    for (i, (param, _)) in drawn.iter().enumerate() {
        let mut param = param.clone();
        param.name = format!("p{i}");
        action = action.param(param);
    }
    let entries = [Drawn {
        origin: ActionOrigin::Source,
        action: action.clone(),
        answer: Some(Availability::Available),
    }];
    let mut grid = grid(&entries);
    grid.action(Action::OpenRowMenu);
    answer(&mut grid, &entries);
    grid.choose_row_action(0);
    let defaults: Vec<String> = (action.params.iter())
        .map(|p| p.default.clone().unwrap_or_default())
        .collect();
    assert_eq!(grid.snapshot().row_form().unwrap().fields, defaults);

    let mut texts = defaults;
    for (i, (_, typed)) in drawn.iter().enumerate() {
        if let Some(text) = typed {
            grid.fill_param(i, text.clone());
            texts[i] = text.clone();
        }
    }
    while grid.poll_effect().is_some() {}
    grid.action(Action::Activate);
    // Submitted, it asks its target again first.
    answer(&mut grid, &entries);
    let checked: Result<Vec<_>, ()> = (action.params.iter().zip(&texts))
        .map(|(p, t)| Ok(value(p, t)?.map(|v| (p.name.clone(), v))))
        .collect();
    let invoked: Vec<Effect> = std::iter::from_fn(|| grid.poll_effect())
        .map(|s| s.effect)
        .filter(|e| !matches!(e, Effect::RowActionsRequested { .. }))
        .collect();
    match checked {
        Ok(values) => {
            let values = values.into_iter().flatten().collect();
            let want = Effect::ActionInvoked {
                action: "act".into(),
                rows: vec![ROW],
                values,
            };
            assert_eq!(invoked, [want], "fields {texts:?}");
            assert!(grid.snapshot().row_form().is_none());
        }
        Err(()) => {
            assert_eq!(invoked, [], "fields {texts:?} hold no values");
            assert!(grid.snapshot().row_form().is_some(), "the form stays open");
        }
    }
}

/// `where` clauses a subject parameter may give: none, ones that name
/// `row.subject`, and ones that only look like they might.
const CLAUSES: [Option<&str>; 5] = [
    None,
    Some("convoy == row.subject"),
    Some("row.subject == convoy && state == 'open'"),
    Some("state == 'open'"),
    Some("narrow.subjects == 1"),
];

/// Whether a naive reading finds `row.subject` in `clause`.
fn names_row_subject(clause: Option<&str>) -> bool {
    clause.is_some_and(|c| c.starts_with("row.subject") || c.ends_with(" row.subject"))
}

/// A drawn parameter: text, or a subject with one of the clauses.
#[hegel::composite]
fn picked_param(tc: &TestCase) -> ActionParam {
    let ty = match tc.draw(gs::sampled_from(vec![
        None,
        Some(0),
        Some(1),
        Some(2),
        Some(3),
        Some(4),
    ])) {
        None => ParamType::Text,
        Some(i) => ParamType::Subject {
            kind: "vessel".into(),
            view: tc.draw(gs::optional(gs::just("vessels".to_string()))),
            where_: CLAUSES[i].map(String::from),
        },
    };
    ActionParam::new("", "Field", ty)
}

/// The Grid with `action` from the source, its form opened on the picks
/// `picked` (else the focused row), each target given a subject if
/// `addressed`; returns the targets.
fn form(action: &RowAction, picked: &[u64], addressed: bool) -> (Grid, Vec<Key>) {
    let entries = [Drawn {
        origin: ActionOrigin::Source,
        action: action.clone(),
        answer: Some(Availability::Available),
    }];
    let mut grid = grid(&entries);
    for &k in picked {
        grid.pick(Axis::Rows, Key(k));
    }
    grid.action(Action::OpenRowMenu);
    let targets: Vec<Key> = match picked.is_empty() {
        true => vec![ROW],
        false => picked.iter().copied().map(Key).collect(),
    };
    for &row in &targets {
        if addressed {
            grid.row_subject_answered(row, format!("convoy:c{}", row.0));
        }
        let answers = vec![(action.id.clone(), Availability::Available)];
        grid.row_actions_answered(ActionOrigin::Source, row, answers);
    }
    grid.choose_row_action(0);
    assert!(grid.snapshot().row_form().is_some(), "the form opens");
    while grid.poll_effect().is_some() {}
    (grid, targets)
}

#[hegel::test(test_cases = 500)]
fn a_pick_comes_only_from_a_subject_field_offering_a_picker(tc: TestCase) {
    let params: Vec<ActionParam> = tc.draw(gs::vecs(picked_param()).min_size(1).max_size(4));
    let mut action = RowAction::invoke("act", "Act").picks(Picks::Each);
    for (i, param) in params.iter().enumerate() {
        let mut param = param.clone();
        param.name = format!("p{i}");
        action = action.param(param);
    }
    let picked: Vec<u64> = tc.draw(gs::vecs(gs::integers::<u64>().max_value(2)).unique(true));
    let addressed = tc.draw(gs::booleans());
    let (mut grid, targets) = form(&action, &picked, addressed);
    let subject = (targets.len() == 1 && addressed).then(|| format!("convoy:c{}", targets[0].0));

    let offered = |i: usize| match &action.params[i].ty {
        ParamType::Subject { where_, .. } => {
            subject.is_some() || !names_row_subject(where_.as_deref())
        }
        _ => false,
    };
    let snapshot = grid.snapshot();
    let form = snapshot.row_form().unwrap();
    for i in 0..params.len() + 1 {
        let want = i < params.len() && offered(i);
        assert_eq!(form.offers_picker(i), want, "field {i}");
    }

    let steps: Vec<(bool, usize)> = tc.draw(gs::vecs(gs::tuples!(
        gs::booleans(),
        gs::integers::<usize>().max_value(params.len())
    )));
    for (pick, i) in steps {
        let step = |forward| Action::MoveFocus {
            axis: Axis::Rows,
            by: binnacle_core::FocusStep::Item,
            forward,
            extend: false,
        };
        match pick {
            true => grid.pick_subject(i),
            false => grid.action(step(i % 2 == 0)),
        }
        let picks: Vec<_> = std::iter::from_fn(|| grid.poll_effect())
            .filter_map(|s| match s.effect {
                Effect::PickSubject(pick) => Some(pick),
                _ => None,
            })
            .collect();
        if !(pick && i < params.len() && offered(i)) {
            assert_eq!(picks, [], "step {pick} {i}");
            continue;
        }
        let ParamType::Subject { kind, view, where_ } = action.params[i].ty.clone() else {
            unreachable!()
        };
        let want = binnacle_core::PickSubject {
            action: "act".into(),
            param: format!("p{i}"),
            kind,
            view,
            where_,
            subject: subject.clone(),
        };
        assert_eq!(picks, [want]);
        assert_eq!(grid.snapshot().row_form().unwrap().field, i);
        grid.pick_cancelled();
    }
}

/// An input a form may get while a pick is pending.
#[derive(Clone, Debug)]
enum Input {
    Act(Action),
    Fill(usize),
    Submit,
    Pick(usize),
}

#[hegel::composite]
fn input(tc: &TestCase) -> Input {
    let actions = vec![
        Action::Activate,
        Action::Cancel,
        Action::OpenRowMenu,
        Action::TypeText("y".into()),
        Action::MoveFocus {
            axis: Axis::Rows,
            by: binnacle_core::FocusStep::Item,
            forward: true,
            extend: false,
        },
    ];
    match tc.draw(gs::integers::<u8>().max_value(3)) {
        0 => Input::Act(tc.draw(gs::sampled_from(actions))),
        1 => Input::Fill(tc.draw(gs::integers::<usize>().min_value(1).max_value(2))),
        2 => Input::Submit,
        _ => Input::Pick(tc.draw(gs::integers::<usize>().max_value(2))),
    }
}

#[hegel::test(test_cases = 300)]
fn a_pending_pick_holds_the_form_until_filled_or_cancelled(tc: TestCase) {
    let subject = ParamType::Subject {
        kind: "vessel".into(),
        view: None,
        where_: None,
    };
    let action = RowAction::invoke("act", "Act")
        .param(ActionParam::new("to", "To", subject.clone()).default_text("vessel:v0"))
        .param(ActionParam::new("note", "Note", ParamType::Text))
        .param(ActionParam::new("also", "Also", subject));
    let (mut grid, _) = form(&action, &[], true);
    grid.pick_subject(0);
    while grid.poll_effect().is_some() {}
    let held = |grid: &mut Grid| {
        let snapshot = grid.snapshot();
        let form = snapshot.row_form().map(|f| (f.fields.to_vec(), f.field));
        form.expect("the form stays open")
    };
    let before = held(&mut grid);
    for input in tc.draw(gs::vecs(input()).max_size(8)) {
        match &input {
            Input::Act(action) => grid.action(action.clone()),
            &Input::Fill(i) => grid.fill_param(i, "typed"),
            Input::Submit => grid.submit_params(),
            &Input::Pick(i) => grid.pick_subject(i),
        }
        assert_eq!(held(&mut grid), before, "after {input:?}");
        let effects: Vec<Effect> = std::iter::from_fn(|| grid.poll_effect())
            .map(|s| s.effect)
            .collect();
        assert_eq!(effects, [], "after {input:?}");
    }
    match tc.draw(gs::booleans()) {
        true => {
            grid.fill_param(0, "vessel:v1");
            assert_eq!(held(&mut grid).0[0], "vessel:v1");
        }
        false => {
            grid.pick_cancelled();
            assert_eq!(held(&mut grid), before);
        }
    }
    // The form takes input again.
    grid.fill_param(1, "typed");
    assert_eq!(held(&mut grid).0[1], "typed");
    grid.pick_subject(2);
    let picks = std::iter::from_fn(|| grid.poll_effect())
        .filter(|s| matches!(s.effect, Effect::PickSubject(_)))
        .count();
    assert_eq!(picks, 1);
}
