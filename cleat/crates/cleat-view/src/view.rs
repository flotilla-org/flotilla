use std::{collections::VecDeque, ops::Range};

use cleat_protocol::{
    image_delivery::RenderBundle,
    provider::{
        TerminalCursorStyle, TerminalFocusEvent, TerminalInputEvent as Input, TerminalKeyAction, TerminalKeyEvent,
        TerminalModifiers as Modifiers, TerminalMouseButtons as Buttons, TerminalMouseEvent, TerminalMouseEventKind, TerminalPasteEvent,
        TerminalResizeEvent, TerminalTextEvent, ViewportCommand,
    },
};

use crate::{
    camera::{Camera, CellSize, FontMetrics, Zoom},
    cells::{colour, colours, edge_ground, lay_out_row, CELL_WORDS},
    glyphs::Glyphs,
    images::{pixels, quads, ImageQuad, Pixels},
    keys::{KeyPress, Meaning},
    links::{link_at, LinkUnder},
    pointer::{Gesture, Gestures, Pointer, Rows, Under, BUTTONS},
    screen::Screen,
    selection::Selection,
    stream::Stream,
};

const SELECTED: [u8; 4] = [77, 140, 242, 84];
/// What a wheel zooms by, for each pixel it turns.
const ZOOM_PER_PIXEL: f32 = 0.0025;

/// What a view asks of its host.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// For the session, if its role lets it type.
    Input(Input),
    /// Move this view through the session's history.
    Scroll(ViewportCommand),
    /// The grid it has room for has changed.
    Resize(TerminalResizeEvent),
    /// Put on the clipboard.
    Copy(String),
    /// Open a web page. Its address has been checked.
    Open(String),
}

/// A rectangle over the cells, from the grid's top left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Overlay {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// As a cell's colours are.
    pub colour: u32,
}

/// What the cells last laid out were laid out from.
#[derive(Debug, Default, PartialEq)]
struct Laid {
    frame: u64,
    glyphs: u32,
    grid: (usize, usize),
    /// Where a block cursor was.
    filled: (usize, Range<usize>),
}

/// One terminal as one person sees it.
#[derive(Debug, Default)]
pub struct View {
    mac: bool,
    screen: Screen,
    stream: Stream,
    camera: Camera,
    gestures: Gestures,
    wheel: Rows,
    selection: Option<(Selection, u64)>,
    /// Keys the program was told are down, by where they are.
    down: Vec<(String, TerminalKeyEvent)>,
    /// Keep the cursor in sight: from typing until someone pans away.
    following: bool,
    room: Option<TerminalResizeEvent>,
    cells: Vec<[u32; CELL_WORDS]>,
    laid: Laid,
    changed: bool,
    effects: VecDeque<Effect>,
}

impl View {
    /// `mac` for a Mac's keys: its own copy shortcut, and Option for typing.
    pub fn new(mac: bool) -> Self {
        Self { mac, ..Self::default() }
    }

    // What the session sends

    /// Take an attachment's bytes, cut anywhere. After an error the stream
    /// cannot go on: make a new view for a new one.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), String> {
        let mut stream = std::mem::take(&mut self.stream);
        let received = stream.receive(bytes, |bundle| self.show(bundle));
        self.stream = stream;
        received
    }

    /// Take a frame, from a host that has decoded it.
    pub fn show(&mut self, bundle: RenderBundle) {
        self.changed |= self.screen.show(bundle);
        self.camera.set_grid(self.screen.cols(), self.screen.rows().len());
        if self.selection.is_some_and(|(selection, was)| selection.fingerprint(&self.screen) != was) {
            self.select(None);
        }
        self.follow();
    }

    // Where it is shown

    pub fn set_font(&mut self, size: f32, line_height: f32, metrics: FontMetrics) {
        self.camera.set_font(size, line_height, metrics);
        self.placed();
    }

    pub fn set_size(&mut self, width: f32, height: f32) {
        self.camera.set_size(width, height);
        self.placed();
    }

    /// Zoom, and keep what is at `about` there.
    pub fn set_zoom(&mut self, zoom: Zoom, about: (f32, f32)) {
        self.camera.set_zoom(zoom, about);
        self.changed = true;
    }

    pub fn zoom(&self) -> f32 {
        self.camera.zoom()
    }

    fn placed(&mut self) {
        self.changed = true;
        self.follow();
        let Some((cols, rows)) = self.camera.room() else { return };
        let cell = self.camera.session_cell();
        let room = TerminalResizeEvent { cols, rows, cell_width_px: cell.width, cell_height_px: cell.height };
        if self.room != Some(room) {
            self.room = Some(room);
            self.effects.push_back(Effect::Resize(room));
        }
    }

    fn follow(&mut self) {
        if let Some((cursor, columns)) = self.screen.cursor().filter(|_| self.following) {
            let before = self.camera.pan();
            self.camera.reveal(cursor.row.into(), cursor.col.into(), columns);
            self.changed |= before != self.camera.pan();
        }
    }

    // What it asks for

    pub fn take_effect(&mut self) -> Option<Effect> {
        self.effects.pop_front()
    }

    fn input(&mut self, input: Input) {
        self.effects.push_back(Effect::Input(input));
    }

    /// Something was typed: what was selected is done with, and the cursor is
    /// what matters.
    fn typed(&mut self, input: Input) {
        self.select(None);
        self.following = true;
        self.follow();
        self.input(input);
    }

    // What a person does

    /// A key went down. False leaves it to the host, whose text field may
    /// make text of it.
    pub fn key_down(&mut self, key: KeyPress) -> bool {
        match key.meaning(self.mac) {
            Meaning::Host => return false,
            Meaning::Scroll(screens) => self.scroll(screens * self.screen.rows().len() as i64),
            Meaning::Copy => {
                let text = self.selected_text();
                if !text.is_empty() {
                    self.effects.push_back(Effect::Copy(text));
                }
            }
            Meaning::SelectAll => self.select(Selection::all(&self.screen)),
            Meaning::Program(event) => {
                self.down.retain(|(code, _)| code != key.code);
                self.down.push((key.code.to_owned(), event.clone()));
                self.typed(Input::Key(event));
            }
        }
        true
    }

    /// A key came up. The program hears of it if it heard of the press, and
    /// as the same key, whatever the layout or modifiers are by now.
    pub fn key_up(&mut self, code: &str, modifiers: Modifiers) {
        if let Some(at) = self.down.iter().position(|(down, _)| down == code) {
            let (_, event) = self.down.remove(at);
            self.input(Input::Key(TerminalKeyEvent { modifiers, action: TerminalKeyAction::Release, ..event }));
        }
    }

    /// Text typed or composed.
    pub fn text(&mut self, text: &str) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if !text.is_empty() {
            self.typed(Input::Text(TerminalTextEvent { text }));
        }
    }

    pub fn paste(&mut self, text: String) {
        if !text.is_empty() {
            self.typed(Input::Paste(TerminalPasteEvent { text }));
        }
    }

    pub fn focus(&mut self, focused: bool) {
        if !focused {
            for (_, event) in std::mem::take(&mut self.down) {
                self.input(Input::Key(TerminalKeyEvent { action: TerminalKeyAction::Release, ..event }));
            }
            self.cancel_pointer();
        }
        self.input(Input::Focus(TerminalFocusEvent { focused }));
    }

    pub fn pointer(&mut self, event: Pointer) {
        let cell = self.camera.cell_under(event.at);
        let under = Under { cell, on_grid: self.camera.holds(event.at), link: link_at(&self.screen, cell).is_some() };
        let modes = self.screen.modes();
        match self.gestures.read(event, &under, modes.mouse_tracking_mode, modes.mouse_report_format, self.mac) {
            Gesture::Nothing => {}
            Gesture::OpenLink => {
                let uri = link_at(&self.screen, cell).filter(|uri| crate::links::allowed(uri));
                if let Some(uri) = uri.and_then(|uri| std::str::from_utf8(uri).ok()) {
                    self.effects.push_back(Effect::Open(uri.to_owned()));
                }
            }
            Gesture::SelectFrom { rectangular } => self.select(Some(Selection { mark: cell, cursor: cell, rectangular })),
            Gesture::SelectTo { done } => {
                if let Some((selection, _)) = self.selection {
                    self.select(Some(Selection { cursor: cell, ..selection }).filter(|new| !done || new.mark != new.cursor));
                    self.pan_to(cell);
                }
            }
            Gesture::Report { kind, button, buttons, modifiers } => {
                if kind == TerminalMouseEventKind::Press {
                    self.select(None);
                }
                self.mouse(event.at, TerminalMouseEvent { button, buttons, modifiers, ..blank(kind) });
            }
        }
    }

    /// The pointer is gone: the program hears of the buttons it holds.
    pub fn cancel_pointer(&mut self) {
        let held = self.gestures.cancel();
        for (button, flag) in BUTTONS.into_iter().filter(|(_, flag)| held.contains(*flag)) {
            let event = TerminalMouseEvent { button: Some(button), buttons: held & flag, ..blank(TerminalMouseEventKind::Release) };
            self.mouse((0.0, 0.0), event);
        }
    }

    /// Whether a pointer pressed here still matters when it is elsewhere.
    pub fn holds_pointer(&self) -> bool {
        self.gestures.busy()
    }

    /// A wheel turned, or a finger dragged, by `by`: down and right. It moves
    /// over a grid that is larger than the view first. What is left goes to
    /// the program or its history, or with Shift to the history alone.
    pub fn wheel(&mut self, at: (f32, f32), by: (f32, f32), modifiers: Modifiers) {
        if modifiers.contains(Modifiers::CTRL) {
            self.set_zoom(Zoom::By(self.zoom() * (-by.1 * ZOOM_PER_PIXEL).exp()), at);
            return;
        }
        let shift = modifiers.contains(Modifiers::SHIFT);
        // Some hosts turn a wheel sideways while Shift is held.
        let by = if shift && by.1 == 0.0 { (0.0, by.0) } else { by };
        let left = if shift { by } else { self.pan_by(by) };
        let cell = self.camera.cell();
        let (cols, rows) = self.wheel.take((left.0 / cell.width, left.1 / cell.height));
        if shift {
            self.scroll(rows as i64);
        } else if (cols, rows) != (0.0, 0.0) {
            self.select(None);
            let event =
                TerminalMouseEvent { modifiers, wheel_delta_x: -cols, wheel_delta_y: -rows, ..blank(TerminalMouseEventKind::Wheel) };
            self.mouse(at, event);
        }
    }

    /// Move over the grid, and give back what was past its edge.
    pub fn pan_by(&mut self, by: (f32, f32)) -> (f32, f32) {
        let before = self.camera.pan();
        let left = self.camera.pan_by(by);
        if before != self.camera.pan() {
            self.changed = true;
            self.following = false;
        }
        left
    }

    fn pan_to(&mut self, (row, col): (usize, usize)) {
        let before = self.camera.pan();
        self.camera.reveal(row, col, 1);
        self.changed |= before != self.camera.pan();
    }

    fn scroll(&mut self, rows: i64) {
        if rows != 0 {
            self.effects.push_back(Effect::Scroll(ViewportCommand::DeltaRows(rows)));
        }
    }

    fn mouse(&mut self, at: (f32, f32), event: TerminalMouseEvent) {
        let (row, col) = self.camera.cell_under(at);
        let on_grid = self.camera.on_grid(at);
        let cell = self.program_cell();
        self.input(Input::Mouse(TerminalMouseEvent {
            cell_col: col as u16,
            cell_row: row as u16,
            x_px: on_grid.0 * cell.width,
            y_px: on_grid.1 * cell.height,
            ..event
        }));
    }

    /// The size of a cell as the program knows it, which its pixels are of.
    fn program_cell(&self) -> CellSize {
        let known =
            self.screen.update().map(|update| update.geometry).filter(|known| known.cell_width_px > 0.0 && known.cell_height_px > 0.0);
        known.map_or(self.camera.session_cell(), |known| CellSize { width: known.cell_width_px, height: known.cell_height_px })
    }

    // What is selected, and what is under the pointer

    fn select(&mut self, selection: Option<Selection>) {
        let selection = selection.map(|selection| (selection, selection.fingerprint(&self.screen)));
        self.changed |= self.selection != selection;
        self.selection = selection;
    }

    /// A press alone selects nothing yet.
    fn selected(&self) -> Option<Selection> {
        self.selection.map(|(selection, _)| selection).filter(|selection| !self.gestures.selecting() || selection.mark != selection.cursor)
    }

    pub fn select_all(&mut self) {
        self.select(Selection::all(&self.screen));
    }

    pub fn selected_text(&self) -> String {
        self.selected().map_or_else(String::new, |selection| selection.text(&self.screen))
    }

    pub fn link_under(&self, at: (f32, f32)) -> Option<LinkUnder> {
        link_at(&self.screen, self.camera.cell_under(at)).filter(|_| self.camera.holds(at)).map(LinkUnder::new)
    }

    /// The screen's rows as someone would read them.
    pub fn rows_of_text(&self) -> impl Iterator<Item = String> + '_ {
        (0..self.screen.rows().len()).map(|row| self.screen.text(row))
    }

    // What to draw

    /// Whether it looks different from when it was last laid out.
    pub fn changed(&self) -> bool {
        self.changed
    }

    /// Columns and rows of the session's grid.
    pub fn grid(&self) -> (usize, usize) {
        (self.screen.cols(), self.screen.rows().len())
    }

    /// Bring [`Self::cells`] up to date, and say which rows are new.
    pub fn lay_out(&mut self, glyphs: &mut Glyphs) -> Vec<usize> {
        self.changed = false;
        let (cols, rows) = self.grid();
        let row = self.screen.cursor().map_or(0, |(cursor, _)| cursor.row.into());
        let laid = Laid {
            frame: self.screen.generation(),
            glyphs: glyphs.generation(),
            grid: (cols, rows),
            filled: (row, self.screen.filled(row)),
        };
        let was = std::mem::replace(&mut self.laid, laid);
        let all = (was.glyphs, was.grid) != (self.laid.glyphs, self.laid.grid);
        self.cells.resize(cols * rows, [0; CELL_WORDS]);
        let moved = was.filled != self.laid.filled;
        let is_new = |row: &usize| {
            all || self.screen.row_changed(*row, was.frame) || (moved && (*row == was.filled.0 || *row == self.laid.filled.0))
        };
        let new: Vec<_> = (0..rows).filter(is_new).collect();
        for row in &new {
            lay_out_row(&self.screen, *row, glyphs, &mut self.cells[row * cols..(row + 1) * cols]);
        }
        new
    }

    /// The grid's cells, row by row. See [`CELL_WORDS`].
    pub fn cells(&self) -> &[[u32; CELL_WORDS]] {
        &self.cells
    }

    /// The colour around the cells.
    pub fn surround(&self) -> u32 {
        edge_ground(&self.screen)
    }

    pub fn cell_size(&self) -> CellSize {
        self.camera.cell()
    }

    pub fn font_size(&self) -> f32 {
        self.camera.font_size()
    }

    /// From a cell's top to its text's baseline.
    pub fn baseline(&self) -> f32 {
        self.camera.baseline()
    }

    /// What of the grid is at the view's top left.
    pub fn pan(&self) -> (f32, f32) {
        self.camera.pan()
    }

    /// In the order they are drawn.
    pub fn images(&self) -> Vec<ImageQuad> {
        quads(&self.screen, self.program_cell(), self.camera.cell())
    }

    pub fn image(&self, image_id: u32, generation: u64) -> Option<Pixels> {
        let resources = &self.screen.update()?.image_resources;
        let resource = resources.iter().find(|resource| (resource.image_id, resource.generation) == (image_id, generation))?;
        let image = self.screen.images().iter().find(|image| (image.image_id, image.generation) == (image_id, generation))?;
        pixels(resource, image)
    }

    /// Where the cursor is, for a host to put its text field: left, top, width
    /// and height from the view's top left.
    pub fn cursor(&self) -> Option<[f32; 4]> {
        let (cursor, columns) = self.screen.cursor()?;
        let (cell, pan) = (self.camera.cell(), self.camera.pan());
        Some([
            f32::from(cursor.col) * cell.width - pan.0,
            f32::from(cursor.row) * cell.height - pan.1,
            columns as f32 * cell.width,
            cell.height,
        ])
    }

    /// The cursor, unless it is a block, which its cell shows; and what is
    /// selected.
    pub fn overlay(&self) -> Vec<Overlay> {
        let cell = self.camera.cell();
        let mut over = Vec::new();
        if let Some((cursor, columns)) = self.screen.cursor() {
            let ink = self.screen.cell(cursor.row.into(), cursor.col.into()).map_or(0, |cell| colour(colours(cell).0, u8::MAX));
            let (x, y) = (f32::from(cursor.col) * cell.width, f32::from(cursor.row) * cell.height);
            let (width, height) = (columns as f32 * cell.width, cell.height);
            let mut rect = |x, y, width, height| over.push(Overlay { x, y, width, height, colour: ink });
            match cursor.style {
                TerminalCursorStyle::Block => {}
                TerminalCursorStyle::Bar => rect(x, y, (cell.width * 0.16).floor().clamp(1.0, 3.0), height),
                TerminalCursorStyle::Underline => {
                    let thickness = (height * 0.14).floor().clamp(1.0, 3.0);
                    rect(x, y + height - thickness, width, thickness);
                }
                TerminalCursorStyle::BlockHollow => {
                    rect(x, y, width, 1.0);
                    rect(x, y + height - 1.0, width, 1.0);
                    rect(x, y + 1.0, 1.0, height - 2.0);
                    rect(x + width - 1.0, y + 1.0, 1.0, height - 2.0);
                }
            }
        }
        for (selection, row) in self.selected().into_iter().flat_map(|selection| selection.rows().map(move |row| (selection, row))) {
            let columns = selection.columns(&self.screen, row);
            if !columns.is_empty() {
                over.push(Overlay {
                    x: columns.start as f32 * cell.width,
                    y: row as f32 * cell.height,
                    width: columns.len() as f32 * cell.width,
                    height: cell.height,
                    colour: u32::from_le_bytes(SELECTED),
                });
            }
        }
        over
    }
}

fn blank(kind: TerminalMouseEventKind) -> TerminalMouseEvent {
    TerminalMouseEvent {
        kind,
        button: None,
        buttons: Buttons::empty(),
        modifiers: Modifiers::empty(),
        cell_col: 0,
        cell_row: 0,
        x_px: 0.0,
        y_px: 0.0,
        wheel_delta_x: 0.0,
        wheel_delta_y: 0.0,
    }
}

#[cfg(test)]
mod tests;
