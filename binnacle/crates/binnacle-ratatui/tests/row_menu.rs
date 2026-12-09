//! The row menu in the terminal: drawn from the Grid's state under the
//! focused row, greyed entries dim with their reasons, the help of the
//! entry under the cursor, and the keys that run its entries; the
//! parameter form and the confirm prompt inline at the foot.

use std::time::Duration;

use binnacle_core::{
    ActionMark, ActionOrigin, ActionParam, Availability, Axis, AxisConfig, Effect, Grid, Key,
    ParamType, ParamValue, Picks, RowAction, Viewport,
};
use binnacle_memory::{PumpSource, pump};
use binnacle_ratatui::{
    Content, Keymap, MARK_DELAY, PendingMarks, RenderContext, Theme, render_row_confirm,
    render_row_form, render_row_menu, render_with, row_menu_key, status,
};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Modifier;

const W: u16 = 50;
const H: u16 = 12;

struct Labels;

impl Content for Labels {
    fn cell(&self, row: Key, col: Key) -> String {
        format!("r{}c{}", row.0, col.0)
    }

    fn column_header(&self, col: Key) -> String {
        ["name", "port", "crew"][col.0 as usize].to_string()
    }
}

/// Six rows whose Keys are their Positions, and the actions each takes.
struct Shipments {
    answer: fn(Key) -> Vec<(String, Availability)>,
}

impl PumpSource for Shipments {
    fn row_actions(&mut self, row: Key) -> Vec<(String, Availability)> {
        (self.answer)(row)
    }
}

fn catalogue() -> Vec<RowAction> {
    vec![
        RowAction::invoke("track", "Track")
            .key('t')
            .help("Where the shipment is now"),
        RowAction::open("notes", "Open notes").key('n'),
        RowAction::invoke("abandon", "Abandon")
            .key('a')
            .destructive(true),
        RowAction::invoke("explain", "Explain").key('e'),
    ]
}

fn every(row: Key) -> Vec<(String, Availability)> {
    let _ = row;
    vec![
        ("track".into(), Availability::Available),
        ("notes".into(), Availability::Available),
        (
            "abandon".into(),
            Availability::Inapplicable {
                condition: "state is running".into(),
            },
        ),
        (
            "explain".into(),
            Availability::Broken {
                reason: "no params".into(),
            },
        ),
    ]
}

struct Table {
    grid: Grid,
    source: Shipments,
    effects: Vec<Effect>,
}

impl Table {
    fn new(answer: fn(Key) -> Vec<(String, Availability)>) -> Table {
        let mut grid = Grid::new(
            AxisConfig::new(6, 1.0).header(1.0),
            AxisConfig::new(3, 12.0).header(4.0).gap(1.0),
        );
        grid.set_row_actions(ActionOrigin::Source, catalogue());
        let mut table = Table {
            grid,
            source: Shipments { answer },
            effects: Vec::new(),
        };
        table.frame();
        table.grid.set_focus(Key(1), Key(0));
        table.frame();
        table.effects.clear();
        table
    }

    fn frame(&mut self) {
        for _ in 0..2 {
            for (axis, range) in self.grid.begin_frame(Viewport::new(W.into(), H.into())) {
                let keys: Vec<Key> = range.clone().map(Key).collect();
                self.grid.set_window(axis, range.start, &keys);
            }
            let effects = &mut self.effects;
            pump(&mut self.grid, &mut self.source, |_, e| {
                effects.push(e.effect)
            });
        }
    }

    fn press(&mut self, code: KeyCode) -> bool {
        let event = KeyEvent::new(code, KeyModifiers::NONE);
        let took = row_menu_key(&mut self.grid, &event);
        if !took && let Some(action) = Keymap::default().action(&event) {
            self.grid.action(action);
        }
        self.frame();
        took
    }

    fn screen(&mut self) -> (String, Buffer) {
        self.screen_at(&mut PendingMarks::default(), Duration::ZERO)
    }

    /// The screen at `now`, with `marks` brought up to date first.
    fn screen_at(&mut self, marks: &mut PendingMarks, now: Duration) -> (String, Buffer) {
        self.frame();
        let snapshot = self.grid.snapshot();
        marks.seen(&snapshot, now);
        let mut buf = Buffer::empty(Rect::new(0, 0, W, H));
        let theme = Theme::classic();
        let ctx = RenderContext::new(&theme).at(now).marks(marks);
        render_with(&snapshot, &Labels, &ctx, buf.area, &mut buf);
        render_row_menu(&snapshot, &Labels, &theme, buf.area, &mut buf);
        (text(&buf), buf)
    }

    fn invoked(&mut self) -> Vec<(String, Vec<Key>)> {
        (self.effects.drain(..))
            .filter_map(|e| match e {
                Effect::ActionInvoked { action, rows, .. } => Some((action, rows)),
                _ => None,
            })
            .collect()
    }
}

fn text(buf: &Buffer) -> String {
    let a = buf.area;
    (a.top()..a.bottom())
        .map(|y| {
            let line: String = (a.left()..a.right())
                .map(|x| buf[(x, y)].symbol())
                .collect();
            line.trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The style of the first cell on screen row `y` whose symbol is `c`, past
/// the menu's left border.
fn style_at(buf: &Buffer, y: u16, c: &str) -> ratatui::style::Style {
    let x = (5..W).find(|&x| buf[(x, y)].symbol() == c).unwrap();
    buf[(x, y)].style()
}

#[test]
fn x_opens_the_menu_under_the_focused_row() {
    let mut t = Table::new(every);
    assert!(!t.press(KeyCode::Char('x')), "the keymap opens it");
    let (screen, buf) = t.screen();
    insta::assert_snapshot!(screen);
    // Greyed entries draw dim; the cursor's line is reversed.
    let dim = Theme::classic().dim;
    assert_eq!(style_at(&buf, 6, "A").fg, dim.fg, "Abandon is greyed");
    assert_eq!(style_at(&buf, 7, "E").fg, dim.fg, "Explain is broken");
    assert!(
        style_at(&buf, 4, "O")
            .add_modifier
            .contains(Modifier::REVERSED),
        "the cursor starts on the first available entry"
    );
    assert!(
        !style_at(&buf, 5, "T")
            .add_modifier
            .contains(Modifier::REVERSED)
    );
}

#[test]
fn the_help_of_the_entry_under_the_cursor_shows() {
    let mut t = Table::new(every);
    t.press(KeyCode::Char('x'));
    t.press(KeyCode::Down);
    insta::assert_snapshot!(t.screen().0);
}

#[test]
fn a_row_that_takes_nothing_says_so() {
    let mut t = Table::new(|_| Vec::new());
    t.press(KeyCode::Char('x'));
    insta::assert_snapshot!(t.screen().0);
}

#[test]
fn keys_run_entries_and_esc_closes() {
    let mut t = Table::new(every);
    t.press(KeyCode::Char('x'));
    // A greyed entry's key does nothing; an available one's runs it.
    assert!(t.press(KeyCode::Char('a')));
    assert_eq!(t.invoked(), vec![]);
    assert!(t.grid.snapshot().row_menu().is_some());
    assert!(t.press(KeyCode::Char('t')));
    assert_eq!(t.invoked(), [("track".to_string(), vec![Key(1)])]);
    assert!(t.grid.snapshot().row_menu().is_none());

    // Enter runs the entry under the cursor.
    t.press(KeyCode::Char('x'));
    t.press(KeyCode::End);
    t.press(KeyCode::Home);
    t.press(KeyCode::Down);
    assert!(t.press(KeyCode::Enter));
    assert_eq!(t.invoked(), [("track".to_string(), vec![Key(1)])]);

    // Esc closes it, and the keys go back to the table.
    t.press(KeyCode::Char('x'));
    assert!(t.press(KeyCode::Esc));
    assert!(t.grid.snapshot().row_menu().is_none());
    assert!(
        !t.press(KeyCode::Char('t')),
        "not taken with the menu closed"
    );
    assert_eq!(t.invoked(), vec![]);
}

#[test]
fn enter_with_the_menu_closed_runs_the_first_open_action() {
    let mut t = Table::new(every);
    t.press(KeyCode::Enter);
    assert_eq!(t.invoked(), [("notes".to_string(), vec![Key(1)])]);
}

#[test]
fn a_pending_mark_draws_after_the_delay_and_a_failed_one_with_its_reason() {
    let mut t = Table::new(every);
    let mut marks = PendingMarks::default();
    t.grid.set_action_mark(
        Key(1),
        Some(ActionMark::Pending {
            progress: Some("2 of 5".into()),
        }),
    );
    t.grid.set_action_mark(
        Key(3),
        Some(ActionMark::Failed {
            reason: "refused".into(),
        }),
    );
    let band = |screen: &str, row: usize| -> String {
        screen
            .lines()
            .nth(row + 1)
            .unwrap()
            .chars()
            .take(4)
            .collect()
    };
    let (screen, _) = t.screen_at(&mut marks, Duration::ZERO);
    assert_eq!(band(&screen, 1), "2   ", "not pending yet");
    assert_eq!(band(&screen, 3), "4 ! ");
    assert_eq!(
        status(&t.grid.snapshot()),
        "2 of 5",
        "the focused row's progress"
    );
    let (screen, _) = t.screen_at(&mut marks, MARK_DELAY - Duration::from_millis(1));
    assert_eq!(band(&screen, 1), "2   ");
    let (screen, buf) = t.screen_at(&mut marks, MARK_DELAY);
    assert_eq!(band(&screen, 1), "2 ⋯ ");
    assert_eq!(buf[(2, 4)].style().fg, Theme::classic().error.fg);

    t.grid.set_focus(Key(3), Key(0));
    assert_eq!(status(&t.grid.snapshot()), "failed: refused");
    t.press(KeyCode::Char('x'));
    insta::assert_snapshot!(t.screen_at(&mut marks, MARK_DELAY).0);
}

#[test]
fn the_confirm_prompt_draws_inline_and_takes_y_n_and_enter() {
    let mut t = Table::new(|_| vec![("abandon".into(), Availability::Available)]);
    let abandon = RowAction::invoke("abandon", "Abandon")
        .key('a')
        .picks(Picks::Each)
        .destructive(true)
        .confirm("{name} at {port}");
    t.grid.set_row_actions(ActionOrigin::Source, vec![abandon]);
    for row in 0..6 {
        t.grid.pick(Axis::Rows, Key(row));
    }
    let picked: Vec<Key> = (0..6).map(Key).collect();
    t.press(KeyCode::Char('x'));
    t.press(KeyCode::Char('a'));
    let snapshot = t.grid.snapshot();
    let mut buf = Buffer::empty(Rect::new(0, 0, W, H));
    let theme = Theme::classic();
    render_with(
        &snapshot,
        &Labels,
        &RenderContext::new(&theme),
        buf.area,
        &mut buf,
    );
    render_row_confirm(&snapshot, &theme, buf.area, &mut buf, |row, name| {
        let col = ["name", "port"].iter().position(|c| *c == name)?;
        Some(Labels.cell(row, Key(col as u64)))
    });
    insta::assert_snapshot!(text(&buf));

    // Enter cancels a destructive action; y runs it.
    assert!(t.press(KeyCode::Enter));
    assert!(t.grid.snapshot().row_confirm().is_none());
    assert_eq!(t.invoked(), vec![]);
    t.press(KeyCode::Char('x'));
    t.press(KeyCode::Char('a'));
    assert!(t.press(KeyCode::Char('y')));
    assert_eq!(t.invoked(), [("abandon".to_string(), picked)]);
}

#[test]
fn the_form_draws_inline_and_takes_text_choices_and_enter() {
    let mut t = Table::new(|_| vec![("hold".into(), Availability::Available)]);
    let hold = RowAction::invoke("hold", "Hold")
        .key('h')
        .param(ActionParam::new("reason", "Reason", ParamType::Text).required(true))
        .param(
            ActionParam::new(
                "level",
                "Level",
                ParamType::Enum(vec!["low".into(), "high".into()]),
            )
            .default_text("low"),
        );
    t.grid.set_row_actions(ActionOrigin::Source, vec![hold]);
    t.press(KeyCode::Char('x'));
    t.press(KeyCode::Char('h'));
    t.press(KeyCode::Tab);
    t.press(KeyCode::Right);
    let snapshot = t.grid.snapshot();
    let mut buf = Buffer::empty(Rect::new(0, 0, W, H));
    let theme = Theme::classic();
    render_with(
        &snapshot,
        &Labels,
        &RenderContext::new(&theme),
        buf.area,
        &mut buf,
    );
    render_row_form(&snapshot, &theme, buf.area, &mut buf);
    insta::assert_snapshot!(text(&buf));

    assert!(t.press(KeyCode::Enter), "the reason is required");
    assert_eq!(t.invoked(), vec![]);
    t.press(KeyCode::BackTab);
    for c in "dock".chars() {
        t.press(KeyCode::Char(c));
    }
    let chord = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL);
    assert!(
        row_menu_key(&mut t.grid, &chord),
        "the form holds a chord, typing nothing"
    );
    t.press(KeyCode::Backspace);
    assert!(t.press(KeyCode::Enter));
    let values: Vec<_> = (t.effects.drain(..))
        .filter_map(|e| match e {
            Effect::ActionInvoked { values, .. } => Some(values),
            _ => None,
        })
        .collect();
    assert_eq!(
        values,
        [vec![
            ("reason".to_string(), ParamValue::Text("doc".into())),
            ("level".to_string(), ParamValue::Text("high".into())),
        ]]
    );
}
