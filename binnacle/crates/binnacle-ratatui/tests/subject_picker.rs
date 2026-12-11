//! The Subject Picker in the terminal: Alt+Down on a subject field that
//! offers one asks for it, the form draws its hint, and the modal Grid over
//! an In-Memory Table Source fills the field with the focused row's
//! address on Enter, sorted as the user sorted it and whatever Space
//! picked, or leaves it as it was on Esc.

use std::borrow::Cow;
use std::ops::Range;

use binnacle_core::{
    ActionOrigin, ActionParam, Availability, Axis, AxisConfig, Distinct, DistinctQuery, Effect,
    FindDirection, FindMatch, FindQuery, Grid, Key, Located, ParamType, PickSubject, Position,
    RowAction, Support, TextSupport, ViewSpec, Viewport,
};
use binnacle_format::{Role, Value};
use binnacle_group::Window;
use binnacle_layout::{IdMap, JsonId};
use binnacle_memory::{FindStep, MemorySource, PumpSource, TypedKey, Viewed};
use binnacle_ratatui::cli::{CliTable, SubjectPicker};
use binnacle_ratatui::{Theme, render_row_form, row_menu_key};
use binnacle_testkit::{KeyedTable, Scenario, ScenarioSource};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

const V: Viewport = Viewport {
    width: 40.0,
    height: 12.0,
};
const AREA: Rect = Rect::new(0, 0, 48, 14);

/// Six convoys, each taking `resume`.
struct Convoys(KeyedTable);

impl ScenarioSource for Convoys {
    fn window(&mut self, axis: Axis, range: Range<Position>) -> Vec<Key> {
        self.0.window(axis, range)
    }
}

impl PumpSource for Convoys {
    fn row_actions(&mut self, _row: Key) -> Vec<(String, Availability)> {
        vec![("resume".into(), Availability::Available)]
    }
}

/// The form of `resume` open on convoy 2, its `vessel` field typed
/// `typed`; `where_` narrows the picker.
fn form(typed: &str) -> Scenario<Convoys> {
    let vessel = ParamType::Subject {
        kind: "vessel".into(),
        view: None,
        where_: Some("convoy == row.subject".into()),
    };
    let resume = RowAction::invoke("resume", "Resume")
        .key('r')
        .param(ActionParam::new("note", "Note", ParamType::Text))
        .param(ActionParam::new("vessel", "Vessel", vessel));
    let mut grid = Grid::new(AxisConfig::new(6, 1.0), AxisConfig::new(2, 8.0));
    grid.set_row_actions(ActionOrigin::Source, vec![resume]);
    let mut s = Scenario::new(grid, Convoys(KeyedTable::new(6, 2)));
    s.frame(V);
    s.input(|g| {
        g.set_focus(Key(2), Key(0));
        g.action(binnacle_core::Action::OpenRowMenu);
        g.row_subject_answered(Key(2), "convoy:c2");
    });
    s.frame(V);
    s.input(|g| {
        g.choose_row_action(0);
        g.fill_param(1, typed);
    });
    s.frame(V);
    s
}

fn press(grid: &mut Grid, code: KeyCode, modifiers: KeyModifiers) -> bool {
    row_menu_key(grid, &KeyEvent::new(code, modifiers))
}

/// Alt+Down on the vessel field: the `PickSubject` it emits.
fn ask(s: &mut Scenario<Convoys>) -> PickSubject {
    press(&mut s.grid, KeyCode::Down, KeyModifiers::NONE);
    press(&mut s.grid, KeyCode::Down, KeyModifiers::ALT);
    let picks: Vec<PickSubject> = (s.effects().into_iter())
        .filter_map(|e| match e {
            Effect::PickSubject(pick) => Some(pick),
            _ => None,
        })
        .collect();
    assert_eq!(picks.len(), 1, "Alt+Down asks once");
    picks.into_iter().next().unwrap()
}

fn field(s: &mut Scenario<Convoys>) -> String {
    s.grid
        .snapshot()
        .row_form()
        .expect("the form is open")
        .fields[1]
        .clone()
}

struct Vessel {
    name: &'static str,
    state: &'static str,
}

const VESSELS: [Vessel; 4] = [
    Vessel {
        name: "work",
        state: "open",
    },
    Vessel {
        name: "aft",
        state: "done",
    },
    Vessel {
        name: "keel",
        state: "open",
    },
    Vessel {
        name: "bow",
        state: "open",
    },
];

/// The vessels as the picker's Table Source: a name and a state column,
/// each row's subject `vessel:<name>`.
struct Vessels {
    source: MemorySource<Vessel>,
    rows: Vec<Vessel>,
}

fn vessels() -> Vessels {
    fn bytes(text: &'static str) -> Option<TypedKey<'static>> {
        Some(TypedKey::Bytes(Cow::Borrowed(text.as_bytes())))
    }
    let source = MemorySource::new(VESSELS.len(), 2)
        .typed_column(Key(0), None, |v: &Vessel| bytes(v.name))
        .typed_column(Key(1), None, |v: &Vessel| bytes(v.state))
        .text_column(Key(0), |v: &Vessel| Some(Cow::Borrowed(v.name)))
        .text_column(Key(1), |v: &Vessel| Some(Cow::Borrowed(v.state)));
    Vessels {
        source,
        rows: VESSELS.into(),
    }
}

impl PumpSource for Vessels {
    fn view(&mut self, spec: &ViewSpec) -> Viewed {
        self.source.over(&self.rows).view(spec)
    }

    fn support(&mut self, axis: Axis, key: Key) -> Support {
        self.source.support(axis, key)
    }

    fn quick_filter(&mut self, axis: Axis) -> Option<TextSupport> {
        self.source.quick_filter(axis)
    }

    fn distinct(&mut self, axis: Axis, key: Key, query: &DistinctQuery) -> Option<Distinct> {
        Some(self.source.distinct(&self.rows, axis, key, query))
    }

    fn locate(&mut self, axis: Axis, key: Key) -> Located {
        self.source.locate(axis, key)
    }

    fn find_support(&mut self) -> Option<TextSupport> {
        self.source.find_support()
    }

    fn find_next(
        &mut self,
        query: &FindQuery,
        from: Option<FindMatch>,
        direction: FindDirection,
    ) -> Option<FindStep> {
        self.source.find_next(&self.rows, query, from, direction)
    }
}

impl IdMap<JsonId, JsonId> for Vessels {
    fn row_key(&self, _id: &JsonId) -> Option<Key> {
        None
    }

    fn col_key(&self, _id: &JsonId) -> Option<Key> {
        None
    }

    fn row_id(&self, _key: Key) -> Option<JsonId> {
        None
    }

    fn col_id(&self, _key: Key) -> Option<JsonId> {
        None
    }
}

impl CliTable for Vessels {
    fn count(&self, axis: Axis) -> u64 {
        self.source.count(axis)
    }

    fn window(&mut self, axis: Axis, range: Range<Position>) -> Window {
        Window {
            keys: self.source.window(axis, range),
            outlines: None,
        }
    }

    fn declare(&mut self, grid: &mut Grid) {
        for col in [Key(0), Key(1)] {
            grid.set_support(Axis::Rows, col, self.source.support(Axis::Rows, col));
        }
        grid.set_find_support(self.source.find_support());
    }

    fn columns(&self) -> Vec<Key> {
        vec![Key(0), Key(1)]
    }

    fn header(&self, col: Key) -> String {
        ["name", "state"][col.0 as usize].into()
    }

    fn field(&self, col: Key) -> String {
        self.header(col)
    }

    fn value(&self, row: Key, col: Key) -> Value {
        let vessel = &self.rows[row.0 as usize];
        Value::Text([vessel.name, vessel.state][col.0 as usize].into())
    }

    fn unit(&self, _col: Key) -> Option<String> {
        None
    }

    fn role(&self, _col: Key) -> Role {
        Role::default()
    }

    fn type_name(&self, _col: Key) -> String {
        "string".into()
    }

    fn subject(&self, row: Key) -> Option<String> {
        Some(format!("vessel:{}", self.rows[row.0 as usize].name))
    }
}

fn text(buf: &Buffer) -> String {
    let a = buf.area;
    (a.top()..a.bottom())
        .map(|y| {
            let line: String = (a.left()..a.right())
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect();
            line.trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn draw(picker: &mut SubjectPicker, source: &mut Vessels) -> String {
    let mut buf = Buffer::empty(AREA);
    picker.render(source, AREA, &mut buf);
    text(&buf)
}

#[test]
fn the_form_hints_the_picker_and_alt_down_asks_for_it() {
    let mut s = form("");
    let snapshot = s.grid.snapshot();
    let mut buf = Buffer::empty(AREA);
    render_row_form(&snapshot, &Theme::classic(), AREA, &mut buf);
    insta::assert_snapshot!(text(&buf));
    let pick = ask(&mut s);
    assert_eq!(
        pick,
        PickSubject {
            action: "resume".into(),
            param: "vessel".into(),
            kind: "vessel".into(),
            view: None,
            where_: Some("convoy == row.subject".into()),
            subject: Some("convoy:c2".into()),
        }
    );
}

#[test]
fn enter_fills_the_field_with_the_focused_rows_address() {
    let mut s = form("typed");
    let pick = ask(&mut s);
    let mut source = vessels();
    let mut picker = SubjectPicker::new(&pick, &mut source, Theme::classic());
    draw(&mut picker, &mut source);
    // Sorted by name, focus stays on work, now last: aft, bow, keel, work.
    // Space picks keel, which Enter ignores; Enter takes bow, the focused
    // row.
    for code in [
        KeyCode::Char('s'),
        KeyCode::Up,
        KeyCode::Char(' '),
        KeyCode::Up,
    ] {
        assert!(picker.key(&key(code), &mut source, &mut s.grid));
        draw(&mut picker, &mut source);
    }
    insta::assert_snapshot!(draw(&mut picker, &mut source));
    assert!(!picker.key(&key(KeyCode::Enter), &mut source, &mut s.grid));
    assert_eq!(field(&mut s), "vessel:bow");
    // The pick is over: the form takes keys again.
    press(&mut s.grid, KeyCode::Char('!'), KeyModifiers::NONE);
    assert_eq!(field(&mut s), "vessel:bow!");
}

#[test]
fn esc_leaves_the_field_unchanged() {
    let mut s = form("typed");
    let pick = ask(&mut s);
    let mut source = vessels();
    let mut picker = SubjectPicker::new(&pick, &mut source, Theme::classic());
    draw(&mut picker, &mut source);
    assert!(picker.key(&key(KeyCode::Down), &mut source, &mut s.grid));
    assert!(!picker.key(&key(KeyCode::Esc), &mut source, &mut s.grid));
    assert_eq!(field(&mut s), "typed");
    // The pick is over: Alt+Down asks again.
    ask(&mut s);
}
