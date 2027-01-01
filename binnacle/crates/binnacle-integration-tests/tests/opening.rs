//! How a table opens inline: its columns' widths, its states' colours and
//! its paths, from the description alone.

use std::cell::RefCell;
use std::rc::Rc;

use binnacle_described::{DescribedSource, Message, Scope};
use binnacle_layout::{JsonId, Layout};
use binnacle_ratatui::cli::{InlineOptions, Live, run_inline_with};
use binnacle_ratatui::{ColorSupport, Theme};
use ratatui::Terminal;
use ratatui::backend::{Backend, ClearType, TestBackend, WindowSize};
use ratatui::buffer::{Buffer, Cell};
use ratatui::crossterm::event::{Event, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Size};
use ratatui::style::{Color, Modifier};
use serde_json::{Value as Json, json};

/// A test backend that keeps each frame flushed to it.
struct Recording {
    inner: TestBackend,
    frames: Rc<RefCell<Vec<Buffer>>>,
}

impl Backend for Recording {
    type Error = <TestBackend as Backend>::Error;

    fn draw<'a, I: Iterator<Item = (u16, u16, &'a Cell)>>(
        &mut self,
        content: I,
    ) -> Result<(), Self::Error> {
        self.inner.draw(content)
    }
    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.hide_cursor()
    }
    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.show_cursor()
    }
    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        self.inner.get_cursor_position()
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        self.inner.set_cursor_position(position)
    }
    fn clear(&mut self) -> Result<(), Self::Error> {
        self.inner.clear()
    }
    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.inner.clear_region(clear_type)
    }
    fn size(&self) -> Result<Size, Self::Error> {
        self.inner.size()
    }
    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.inner.window_size()
    }
    fn flush(&mut self) -> Result<(), Self::Error> {
        self.frames.borrow_mut().push(self.inner.buffer().clone());
        self.inner.flush()
    }
}

fn message(json: Json) -> Message {
    Message::from_json(&json).unwrap()
}

/// A table no host has code for, keyed by its first field.
fn table(fields: Json, rows: Json) -> DescribedSource {
    let mut source = DescribedSource::new("kettles", Scope::new("kitchen"));
    let _ = source.poll_request();
    let key = fields[0]["name"].clone();
    source.receive(message(json!({
        "type": "table", "schema": {"fields": fields, "primaryKey": [key]},
    })));
    source.receive(message(json!({"type": "rows", "rows": rows})));
    source.receive(message(json!({"type": "synced"})));
    source
}

fn notes(rows: Json) -> DescribedSource {
    let fields = json!([
        {"name": "id", "type": "string", "title": "Id", "roles": ["key"]},
        {"name": "note", "type": "string", "title": "Note"},
        {"name": "by", "type": "string", "title": "By"},
    ]);
    table(fields, rows)
}

/// The frames drawn on a `width`-column terminal, one for each of `events`.
fn frames(
    source: &mut DescribedSource,
    layout: &Layout<JsonId, JsonId>,
    width: u16,
    events: Vec<Option<Event>>,
    options: InlineOptions<'_, DescribedSource>,
) -> Vec<Buffer> {
    let frames = Rc::new(RefCell::new(Vec::new()));
    let backend = Recording {
        inner: TestBackend::new(width, 8),
        frames: Rc::clone(&frames),
    };
    let mut terminal = Terminal::new(backend).unwrap();
    run_inline_with(&mut terminal, events, source, layout, options).unwrap();
    frames.take()
}

fn line(buffer: &Buffer, y: u16) -> String {
    let line: String = (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol())
        .collect();
    line.trim_end().to_owned()
}

/// The first frame's header and first rows.
fn opened(source: &mut DescribedSource, width: u16) -> Vec<String> {
    let layout = source.default_layout();
    let drawn = frames(source, &layout, width, vec![None], InlineOptions::default());
    (0..4).map(|y| line(&drawn[0], y)).collect()
}

const LONG: &str = "the quick brown fox jumps over the lazy dog, then sleeps";

#[test]
fn columns_open_fitted_and_the_cut_ones_take_the_room_left() {
    let rows = json!([{"id": "a", "note": LONG, "by": "Ada Lovelace"}]);
    let wide = opened(&mut notes(rows.clone()), 100);
    assert!(wide[1].contains(LONG) && wide[1].contains("Ada Lovelace"));
    let cut = opened(&mut notes(rows.clone()), 67);
    assert!(
        cut[1].contains("the quick brown fox jumps over the lazy dog, …"),
        "wider than the limit, in the room left: {cut:?}"
    );
    assert!(cut[1].ends_with("Ada Lovelace█"), "{cut:?}");
    let narrow = opened(&mut notes(rows), 50);
    assert!(
        narrow[1].contains("the quick brown fox jumps over the lazy…"),
        "the limit with no room left: {narrow:?}"
    );
}

#[test]
fn a_row_that_comes_later_moves_no_column() {
    let mut source = notes(json!([{"id": "a", "note": "short", "by": "Ada"}]));
    let layout = source.default_layout();
    let mut calls = 0;
    let live: Live<DescribedSource> = Box::new(move |source, _, _| {
        calls += 1;
        let upsert = json!({
            "type": "upsert", "key": ["b"],
            "row": {"id": "b", "note": LONG, "by": "Grace Hopper"},
        });
        match (calls == 2).then(|| source.receive(message(upsert))) {
            Some(binnacle_described::Received::Applied(notices)) => Some(notices),
            _ => Some(Vec::new()),
        }
    });
    let options = InlineOptions {
        live: Some(live),
        ..InlineOptions::default()
    };
    let drawn = frames(&mut source, &layout, 100, vec![None, None, None], options);
    let last = &drawn[2];
    assert!(line(last, 2).contains("the q…"), "{}", line(last, 2));
    assert_eq!(line(last, 0), line(&drawn[0], 0));
    assert_eq!(line(last, 1), line(&drawn[0], 1));
}

#[test]
fn a_size_from_a_view_or_a_drag_is_kept() {
    let rows = json!([{"id": "a", "note": LONG, "by": "Ada"}]);
    let mut source = notes(rows.clone());
    let view = br#"{"version":2,"sizes":{"rows":[],"cols":[["note",12]]}}"#;
    let view = Layout::from_json(view).unwrap();
    let layout = Layout::layered(source.default_layout(), view);
    let drawn = frames(
        &mut source,
        &layout,
        100,
        vec![None],
        InlineOptions::default(),
    );
    assert!(line(&drawn[0], 1).contains("the quick b… Ada"));

    let mut source = notes(rows);
    let layout = source.default_layout();
    let drawn = frames(
        &mut source,
        &layout,
        100,
        vec![None],
        InlineOptions::default(),
    );
    let edge = line(&drawn[0], 0).chars().position(|c| c == 'B').unwrap() as u16 - 1;
    let mouse = |kind, column| {
        Some(Event::Mouse(MouseEvent {
            kind,
            column,
            row: 0,
            modifiers: KeyModifiers::NONE,
        }))
    };
    let events = vec![
        mouse(MouseEventKind::Down(MouseButton::Left), edge),
        mouse(MouseEventKind::Drag(MouseButton::Left), edge - 30),
        mouse(MouseEventKind::Up(MouseButton::Left), edge - 30),
        None,
        None,
    ];
    let drawn = frames(&mut source, &layout, 100, events, InlineOptions::default());
    let now = line(&drawn[4], 0).chars().position(|c| c == 'B').unwrap() as u16 - 1;
    assert_eq!(now, edge - 30, "{}", line(&drawn[4], 0));
}

#[test]
fn an_empty_cell_draws_what_the_host_chose() {
    let draw = |null_glyph: Option<&str>| {
        let mut source = notes(json!([{"id": "a", "note": null, "by": "Ada"}]));
        let layout = source.default_layout();
        let options = InlineOptions {
            null_glyph: null_glyph.map(String::from),
            ..InlineOptions::default()
        };
        line(&frames(&mut source, &layout, 40, vec![None], options)[0], 1)
    };
    assert!(draw(None).contains('∅'), "as every other host draws it");
    let blank = draw(Some(""));
    assert!(!blank.contains('∅') && blank.contains("Ada"), "{blank}");
}

/// The foreground of the first cell showing `text`.
fn look(buffer: &Buffer, text: &str) -> (Color, Modifier) {
    let y = (0..buffer.area.height)
        .find(|&y| line(buffer, y).contains(text))
        .unwrap();
    let drawn = line(buffer, y);
    let x = drawn[..drawn.find(text).unwrap()].chars().count() as u16;
    let cell = &buffer[(x, y)];
    (cell.fg, cell.modifier)
}

#[test]
fn a_value_draws_at_the_level_its_description_gives_it() {
    let fields = json!([
        {"name": "id", "type": "string", "roles": ["key"]},
        {"name": "mood", "type": "string", "roles": ["state"], "categories": [
            {"value": "singing", "level": "ok"},
            {"value": "steaming", "level": "warn"},
            {"value": "scorched", "level": "critical"},
            {"value": "cold", "level": "neutral"},
            {"value": "filling"},
        ]},
    ]);
    let moods = ["filling", "singing", "steaming", "scorched", "cold"];
    let rows: Vec<Json> = (moods.iter().enumerate())
        .map(|(i, mood)| json!({"id": format!("k{i}"), "mood": mood}))
        .collect();
    let draw = |theme: Theme, colors| {
        let mut source = table(fields.clone(), json!(rows));
        let layout = source.default_layout();
        let options = InlineOptions {
            theme,
            colors,
            ..InlineOptions::default()
        };
        frames(&mut source, &layout, 40, vec![None], options).remove(0)
    };
    let theme = Theme::catppuccin_mocha();
    let frame = draw(theme.clone(), ColorSupport::TrueColor);
    for (mood, style) in [
        ("filling", theme.body),
        ("singing", theme.level_ok),
        ("steaming", theme.level_warn),
        ("scorched", theme.level_critical),
        ("cold", theme.level_neutral),
    ] {
        assert_eq!(Some(look(&frame, mood).0), style.fg, "{mood}");
    }
    let frame = draw(theme, ColorSupport::Ansi16);
    assert_eq!(look(&frame, "scorched").0, Color::Red, "of 16 colours");
    let frame = draw(Theme::mono(), ColorSupport::TrueColor);
    assert_eq!(
        look(&frame, "scorched"),
        (Color::Reset, Modifier::BOLD),
        "no colour in the plain theme"
    );
}

#[test]
fn a_path_loses_its_middle_and_its_home() {
    let fields = json!([
        {"name": "id", "type": "string", "roles": ["key"]},
        {"name": "path", "type": "string", "roles": ["path"]},
    ]);
    let path = "/home/ada/dev/engines/analytical/checkouts/difference-engine";
    let mut source = table(fields, json!([{"id": "a", "path": path}]));
    let layout = source.default_layout();
    let options = InlineOptions {
        home: Some("/home/ada".into()),
        ..InlineOptions::default()
    };
    let drawn = frames(&mut source, &layout, 50, vec![None], options);
    let row = line(&drawn[0], 1);
    assert!(
        row.contains("║~/dev/engines/…") && row.contains("checkouts/difference-engine"),
        "{row}"
    );
}
