use cleat_protocol::{
    compact::DaemonCodec,
    image_backing::RetainedImage,
    image_delivery::{ImageTransfer, RenderBundle},
    provider::{
        TerminalCellFlags as Flags, TerminalCellWidth as Width, TerminalCursor, TerminalGeometry, TerminalImageBytes,
        TerminalImagePlacement, TerminalImageResource, TerminalKey, TerminalMouseButton as Button, TerminalNamedKey, TerminalRenderCell,
        TerminalRenderRow, TerminalRenderUpdate, TerminalRenderUpdateOp, TerminalRenderUpdateOpKind, TerminalRgb, TerminalStyleColor,
        TerminalViewLink,
    },
    vt::MouseTrackingMode,
};

use super::*;
use crate::{glyphs::Glyph, pointer::PointerKind, shapes::Shape};

const INK: TerminalRgb = TerminalRgb { r: 200, g: 201, b: 202 };
const GROUND: TerminalRgb = TerminalRgb { r: 1, g: 2, b: 3 };
const NONE: Modifiers = Modifiers::empty();

fn cell(text: &str) -> TerminalRenderCell {
    let mut cell = TerminalRenderCell { graphemes: text.chars().map(u32::from).collect(), ..Default::default() };
    (cell.style.resolved_fg, cell.style.resolved_bg) = (INK, GROUND);
    cell
}

/// A row of 10 cells. CJK is wide.
fn row(at: u16, text: &str) -> TerminalRenderRow {
    let mut cells = Vec::new();
    for c in text.chars() {
        cells.push(cell(&c.to_string()));
        if c > '\u{3000}' {
            cells.last_mut().unwrap().style.width = Width::Wide;
            cells.push(cell(""));
            cells.last_mut().unwrap().style.width = Width::SpacerTail;
        }
    }
    cells.resize(10, cell(""));
    TerminalRenderRow { row: at, col_count: 10, cells: cells.into(), ..Default::default() }
}

fn frame(rows: Vec<TerminalRenderRow>, count: u16) -> TerminalRenderUpdate {
    let kind = if rows.len() == usize::from(count) {
        TerminalRenderUpdateOpKind::FullVisibleReplace
    } else {
        TerminalRenderUpdateOpKind::RowReplace
    };
    TerminalRenderUpdate {
        cols: 10,
        rows: count,
        ops: vec![TerminalRenderUpdateOp { kind, rows, ..Default::default() }],
        geometry: TerminalGeometry::from_cell_size(10, count, 10.0, 20.0),
        ..Default::default()
    }
}

fn screen(texts: &[&str]) -> TerminalRenderUpdate {
    frame(texts.iter().enumerate().map(|(at, text)| row(at as u16, text)).collect(), texts.len() as u16)
}

fn show(view: &mut View, update: TerminalRenderUpdate) {
    view.show(RenderBundle::live(update, Vec::new()));
}

/// Cells of 10 by 20, in a view with room for just these.
fn view_of(update: TerminalRenderUpdate) -> View {
    let mut view = View::new(false);
    view.set_font(20.0, 1.0, FontMetrics { advance: 0.5, ascent: 0.75, descent: 0.25 });
    view.set_size(100.0, f32::from(update.rows) * 20.0);
    show(&mut view, update);
    effects(&mut view);
    view
}

fn effects(view: &mut View) -> Vec<Effect> {
    std::iter::from_fn(|| view.take_effect()).collect()
}

/// The middle of a cell.
fn at(col: u16, row: u16) -> (f32, f32) {
    (f32::from(col) * 10.0 + 5.0, f32::from(row) * 20.0 + 10.0)
}

fn point(view: &mut View, kind: PointerKind, at: (f32, f32), modifiers: Modifiers) {
    let button = (kind != PointerKind::Move).then_some(Button::Left);
    view.pointer(Pointer { kind, button, at, modifiers });
}

fn drag(view: &mut View, from: (f32, f32), to: (f32, f32), modifiers: Modifiers) {
    point(view, PointerKind::Press, from, modifiers);
    point(view, PointerKind::Move, to, modifiers);
    point(view, PointerKind::Release, to, modifiers);
}

fn key(key: &str, modifiers: Modifiers) -> KeyPress<'_> {
    KeyPress { key, code: key, modifiers, alt_graph: false, repeat: false }
}

fn mice(effects: &[Effect]) -> Vec<(TerminalMouseEventKind, u16, u16)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Input(Input::Mouse(event)) => Some((event.kind, event.cell_col, event.cell_row)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_frame_lays_out_only_the_rows_it_changed() {
    let mut glyphs = Glyphs::default();
    let mut view = view_of(screen(&["one", "two", "three"]));
    assert!(view.changed());
    assert_eq!(view.lay_out(&mut glyphs), [0, 1, 2]);
    assert!(!view.changed());

    let mut update = frame(vec![row(1, "2")], 3);
    update.cursor = TerminalCursor { visible: true, row: 2, col: 1, ..Default::default() };
    show(&mut view, update.clone());
    assert_eq!(view.lay_out(&mut glyphs), [0, 1, 2]);

    // Generations that start again, as a new daemon's or a replay's do.
    update.render_generation = 0;
    (update.cursor.row, update.ops) = (1, Vec::new());
    show(&mut view, update.clone());
    assert_eq!(view.lay_out(&mut glyphs), [1, 2]);

    // Nothing to draw: a frame that says so costs no drawing.
    show(&mut view, update);
    assert!(!view.changed());
}

#[test]
fn attributes_change_what_a_cell_draws() {
    let styled = |change: &dyn Fn(&mut TerminalRenderCell)| {
        let mut update = screen(&["x"]);
        change(&mut update.ops[0].rows[0].cells[0]);
        let mut glyphs = Glyphs::default();
        let mut view = view_of(update);
        view.lay_out(&mut glyphs);
        let words = view.cells()[0];
        (words, glyphs)
    };
    let (ink, ground) = (colour(INK, 255), colour(GROUND, 255));

    let (words, glyphs) = styled(&|cell| cell.style.flags = Flags::BOLD | Flags::ITALIC);
    assert_eq!((words[1], words[2]), (ink, ground));
    assert_eq!(glyphs.get(words[0]), Some(&Glyph::Text { text: "x".into(), bold: true, italic: true, columns: 1 }));

    assert_eq!(styled(&|cell| cell.style.flags = Flags::INVERSE).0[1..3], [ground, ink]);
    assert_eq!(styled(&|cell| cell.style.flags = Flags::FAINT).0[1], colour(INK, 140));
    assert_eq!(styled(&|cell| cell.style.flags = Flags::INVISIBLE | Flags::UNDERLINE).0, [0, ink, ground, 0, 0, 0]);

    let (words, glyphs) = styled(&|cell| {
        cell.style.flags = Flags::UNDERLINE | Flags::STRIKETHROUGH;
        cell.style.underline_style = 3;
        cell.style.underline_color = TerminalStyleColor::rgb(TerminalRgb { r: 255, g: 0, b: 0 });
    });
    assert_eq!(glyphs.get(words[3]), Some(&Glyph::Shape(Shape::Underline(crate::UnderlineStyle::Curly))));
    assert_eq!(words[4], colour(TerminalRgb { r: 255, g: 0, b: 0 }, 255));
    assert_eq!(glyphs.get(words[5]), Some(&Glyph::Shape(Shape::Marks { strike: true, overline: false })));
}

#[test]
fn a_block_cursor_is_its_cells_and_the_others_lie_over_them() {
    let mut update = screen(&["漢x"]);
    update.cursor = TerminalCursor { visible: true, ..Default::default() };
    let mut view = view_of(update.clone());
    view.lay_out(&mut Glyphs::default());
    let grounds: Vec<_> = view.cells()[..3].iter().map(|words| words[2]).collect();
    assert_eq!(grounds, [colour(INK, 255), colour(INK, 255), colour(GROUND, 255)]);
    assert_eq!((view.overlay(), view.cursor()), (vec![], Some([0.0, 0.0, 20.0, 20.0])));

    update.cursor.style = TerminalCursorStyle::Underline;
    let view = view_of(update.clone());
    assert_eq!(view.overlay(), [Overlay { x: 0.0, y: 18.0, width: 20.0, height: 2.0, colour: colour(INK, 255) }]);

    update.cursor.visible = false;
    assert_eq!((view_of(update.clone()).overlay().len(), view_of(update).cursor()), (0, None));
}

#[test]
fn selecting_copies_lines_as_they_were_written() {
    let mut update = screen(&["wrapped te", "xt  ", "漢字 end"]);
    (update.ops[0].rows[0].wrap, update.ops[0].rows[1].wrap_continuation) = (true, true);
    let mut view = view_of(update);
    drag(&mut view, at(3, 0), at(1, 2), NONE);
    assert_eq!(view.selected_text(), "pped text\n漢");
    let widths: Vec<_> = view.overlay().iter().map(|over| (over.x, over.width)).collect();
    assert_eq!(widths, [(30.0, 70.0), (0.0, 100.0), (0.0, 20.0)]);

    // A rectangle keeps its shape, and has no half of a wide character.
    drag(&mut view, at(0, 1), at(2, 2), Modifiers::SHIFT | Modifiers::ALT);
    assert_eq!(view.selected_text(), "xt \n漢 ");
    drag(&mut view, at(0, 0), at(0, 0), NONE);
    assert_eq!((view.selected_text(), view.overlay()), (String::new(), vec![]));
    view.mac = true;
    assert!(view.key_down(key("a", Modifiers::SUPER)));
    assert_eq!(view.selected_text(), "wrapped text\n漢字 end");
    assert_eq!(effects(&mut view), []);
}

#[test]
fn a_selection_lasts_until_its_text_changes_or_someone_types() {
    let mut view = view_of(screen(&["one", "two", "three"]));
    let select = |view: &mut View| drag(view, at(0, 1), at(2, 1), NONE);
    select(&mut view);
    show(&mut view, frame(vec![row(2, "changed")], 3));
    let mut recoloured = row(1, "two");
    recoloured.cells[0].style.resolved_fg = GROUND;
    show(&mut view, frame(vec![recoloured], 3));
    assert_eq!(view.selected_text(), "two");
    show(&mut view, frame(vec![row(1, "twx")], 3));
    assert_eq!(view.selected_text(), "");
    select(&mut view);
    view.text("a");
    assert_eq!(view.selected_text(), "");
    select(&mut view);
    assert!(view.key_down(key("C", Modifiers::CTRL | Modifiers::SHIFT)));
    assert_eq!(effects(&mut view).last(), Some(&Effect::Copy));
}

#[test]
fn a_program_that_takes_the_mouse_gets_it_but_shift_selects() {
    let mut update = screen(&["one", "two"]);
    update.terminal_modes.mouse_tracking_mode = MouseTrackingMode::Any;
    let mut view = view_of(update);
    point(&mut view, PointerKind::Press, at(1, 1), NONE);
    assert!(view.holds_pointer());
    // Shift now does not take a drag the program has, and a cell counts once.
    point(&mut view, PointerKind::Move, at(2, 1), Modifiers::SHIFT);
    point(&mut view, PointerKind::Move, at(2, 1), Modifiers::SHIFT);
    point(&mut view, PointerKind::Release, (500.0, -20.0), NONE);
    let sent = effects(&mut view);
    use TerminalMouseEventKind::{Move, Press, Release};
    assert_eq!(mice(&sent), [(Press, 1, 1), (Move, 2, 1), (Release, 9, 0)]);
    let Effect::Input(Input::Mouse(press)) = &sent[0] else { panic!() };
    assert_eq!((press.button, press.buttons, press.x_px, press.y_px), (Some(Button::Left), Buttons::LEFT, 15.0, 30.0));

    drag(&mut view, at(0, 0), at(2, 0), Modifiers::SHIFT);
    assert_eq!((view.selected_text(), effects(&mut view)), ("one".into(), vec![]));

    // What it holds comes up when the view loses focus.
    point(&mut view, PointerKind::Press, at(1, 1), NONE);
    view.focus(false);
    let sent = effects(&mut view);
    assert_eq!(mice(&sent).iter().map(|event| event.0).collect::<Vec<_>>(), [Press, Release]);
    assert_eq!(sent.last(), Some(&Effect::Input(Input::Focus(TerminalFocusEvent { focused: false }))));
}

#[test]
fn a_key_comes_up_as_the_key_that_went_down() {
    let mut view = view_of(screen(&[""]));
    let named = |effect: &Effect| match effect {
        Effect::Input(Input::Key(event)) => (event.key.clone(), event.action),
        other => panic!("{other:?}"),
    };
    assert!(view.key_down(key("Enter", NONE)));
    assert!(!view.key_down(key("a", NONE)));
    view.key_up("a", NONE);
    view.key_up("Enter", NONE);
    let enter = TerminalKey::Named(TerminalNamedKey::Enter);
    assert_eq!(
        effects(&mut view).iter().map(named).collect::<Vec<_>>(),
        [(enter.clone(), TerminalKeyAction::Press), (enter, TerminalKeyAction::Release)]
    );

    view.key_down(key("PageUp", Modifiers::SHIFT));
    view.text("a\u{7}é");
    view.paste("two\nlines".into());
    assert_eq!(
        effects(&mut view),
        [
            Effect::Scroll(ViewportCommand::DeltaRows(-1)),
            Effect::Input(Input::Text(TerminalTextEvent { text: "aé".into() })),
            Effect::Input(Input::Paste(TerminalPasteEvent { text: "two\nlines".into() })),
        ]
    );
}

#[test]
fn links_open_with_the_key_for_it() {
    let mut update = screen(&["a漢b"]);
    update.ops[0].rows[0].cells[1].style.hyperlink_uri = b"https://example.com/".to_vec();
    update.ops[0].rows[0].cells[3].style.hyperlink_uri = b"file:///etc/passwd".to_vec();
    let mut view = view_of(update);
    assert_eq!(view.link_under(at(0, 0)), None);
    // The second half of a wide character too.
    assert_eq!(view.link_under(at(2, 0)), Some(LinkUnder { destination: "https://example.com/".into(), allowed: true }));
    assert_eq!(view.link_under(at(3, 0)).map(|link| link.allowed), Some(false));
    for col in [0, 2, 3] {
        drag(&mut view, at(col, 0), at(col, 0), Modifiers::CTRL);
    }
    drag(&mut view, at(2, 0), at(2, 0), NONE);
    assert_eq!(effects(&mut view), [Effect::Open("https://example.com/".into())]);

    // A frame of the history gives its links beside the cells.
    let mut bundle = RenderBundle::live(screen(&["abc"]), Vec::new());
    bundle.packet.links = vec![TerminalViewLink { col: 1, row: 0, uri: b"http://old".to_vec() }];
    view.show(bundle);
    assert!(view.link_under(at(1, 0)).is_some() && view.link_under(at(2, 0)).is_none());
}

#[test]
fn a_wheel_moves_over_a_large_grid_and_then_through_the_history() {
    let mut view = view_of(screen(&["1", "2", "3", "4"]));
    view.set_size(100.0, 60.0);
    effects(&mut view);
    view.wheel(at(1, 1), (0.0, 50.0), NONE);
    assert_eq!(view.pan(), (0.0, 20.0));
    // 30 left: a row and a half. The half waits for the next turn.
    view.wheel(at(1, 1), (0.0, 10.0), NONE);
    let turns: Vec<_> = effects(&mut view)
        .into_iter()
        .map(|effect| match effect {
            Effect::Input(Input::Mouse(event)) => (event.wheel_delta_y, event.cell_row),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(turns, [(-1.0, 2), (-1.0, 2)]);
    view.wheel(at(1, 1), (-40.0, 0.0), Modifiers::SHIFT);
    assert_eq!(effects(&mut view), [Effect::Scroll(ViewportCommand::DeltaRows(-2))]);
    view.wheel(at(1, 1), (0.0, -400.0), Modifiers::CTRL);
    assert!(view.zoom() > 1.0 && effects(&mut view).is_empty());
}

#[test]
fn typing_brings_the_cursor_into_sight_until_someone_looks_away() {
    let mut view = view_of(screen(&["1", "2", "3", "4"]));
    view.set_size(50.0, 40.0);
    let cursor = |view: &mut View, col, row| {
        let mut update = frame(Vec::new(), 4);
        update.cursor = TerminalCursor { visible: true, row, col, ..Default::default() };
        show(view, update);
    };
    cursor(&mut view, 9, 3);
    assert_eq!(view.pan(), (0.0, 0.0));
    view.text("x");
    assert_eq!(view.pan(), (50.0, 40.0));
    cursor(&mut view, 0, 3);
    assert_eq!(view.pan(), (0.0, 40.0));
    view.pan_by((0.0, -40.0));
    cursor(&mut view, 1, 3);
    assert_eq!(view.pan(), (0.0, 0.0));
}

#[test]
fn it_says_once_what_size_it_would_like() {
    let mut view = View::new(false);
    view.set_font(20.0, 1.0, FontMetrics { advance: 0.5, ascent: 0.75, descent: 0.25 });
    view.set_size(405.0, 210.0);
    view.set_size(401.0, 201.0);
    view.set_zoom(Zoom::Fit, (0.0, 0.0));
    view.set_size(0.0, 0.0);
    assert_eq!(effects(&mut view), [Effect::Resize(TerminalResizeEvent { cols: 40, rows: 10, cell_width_px: 10.0, cell_height_px: 20.0 })]);
}

#[test]
fn an_image_is_drawn_at_this_views_scale() {
    let mut update = screen(&["", "", ""]);
    let place = |image_id, z, pixel_width| TerminalImagePlacement {
        image_id,
        generation: 1,
        z,
        viewport_col: 2,
        viewport_row: -1,
        grid_cols: 4,
        grid_rows: 2,
        pixel_width,
        pixel_height: pixel_width,
        source_width: 2,
        source_height: 1,
        x_offset_px: 5,
        ..Default::default()
    };
    update.image_placements = vec![place(8, 0, 0), place(7, -1, 30)];
    update.image_resources =
        vec![TerminalImageResource { image_id: 7, generation: 1, width_px: 2, height_px: 1, format: 0, data_len: 6, ..Default::default() }];
    let image = RetainedImage::from_owned(TerminalImageBytes { image_id: 7, generation: 1, bytes: vec![1, 2, 3, 4, 5, 6] });

    // By way of the wire, in pieces.
    let bundle = RenderBundle::live(update, vec![image]);
    let mut delivery = ImageTransfer::negotiated(3, bundle, &mut Default::default(), true).unwrap().local_files(false);
    let mut bytes = Vec::new();
    let mut daemon = DaemonCodec::default();
    while let Some(message) = delivery.next(3) {
        bytes.extend(daemon.encode(&message).unwrap());
    }
    let mut view = view_of(screen(&[""]));
    for piece in bytes.chunks(7) {
        view.receive(piece).unwrap();
    }
    view.set_zoom(Zoom::By(2.0), (0.0, 0.0));
    let images = view.images();
    assert_eq!(
        images.iter().map(|image| (image.image_id, image.below_text, image.to)).collect::<Vec<_>>(),
        [(7, true, [50.0, -40.0, 60.0, 60.0]), (8, false, [50.0, -40.0, 80.0, 80.0]),]
    );
    assert_eq!(view.image(7, 1), Some(Pixels { width: 2, height: 1, rgba: vec![1, 2, 3, 255, 4, 5, 6, 255] }));
    assert_eq!(view.image(8, 1), None);
}

#[test]
fn a_reader_gets_the_rows_as_text() {
    let mut update = screen(&["ls  漢 \u{10eeee}b", ""]);
    update.ops[0].rows[0].cells[0].style.flags = Flags::BOLD;
    assert_eq!(view_of(update).rows_of_text().collect::<Vec<_>>(), ["ls  漢  b", ""]);
}
