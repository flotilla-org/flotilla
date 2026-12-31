//! A terminal for a page to draw (`web/` is the component over it). A host
//! that builds its own wasm module links this crate and exports [`Terminal`]
//! and [`Glyphs`] from there, so a page loads the shared code once.
use cleat_protocol::provider::{TerminalModifiers, TerminalMouseButton};
use cleat_view::{FontMetrics, Glyph, KeyPress, Pointer, PointerKind, View, Zoom};
use js_sys::Uint32Array;
use serde::Serialize;
use tsify::{Ts, Tsify};
use wasm_bindgen::prelude::*;

fn error(message: impl ToString) -> JsError {
    JsError::new(&message.to_string())
}

/// `cleat-view`'s glyphs, for every terminal on a page to share.
#[wasm_bindgen]
#[derive(Default)]
pub struct Glyphs(cleat_view::Glyphs);

#[wasm_bindgen]
impl Glyphs {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Glyphs {
        Glyphs::default()
    }

    /// Called before a round of `layOut`s, not within one. When `generation`
    /// has changed, the numbers given before stand for nothing.
    pub fn trim(&mut self) {
        self.0.trim();
    }

    #[wasm_bindgen(getter)]
    pub fn generation(&self) -> u32 {
        self.0.generation()
    }

    /// A glyph that is text.
    pub fn text(&self, glyph: u32) -> Result<Option<Ts<Text>>, JsError> {
        let Some(Glyph::Text { text, bold, italic, columns }) = self.0.get(glyph) else { return Ok(None) };
        let text = Text { text: text.clone(), bold: *bold, italic: *italic, columns: *columns };
        text.into_ts().map(Some).map_err(error)
    }

    /// Any other glyph, in a cell of this size: rectangles of left, top,
    /// right, bottom and how much of the colour they take.
    pub fn ink(&self, glyph: u32, width: f32, height: f32) -> Vec<f32> {
        match self.0.get(glyph) {
            Some(Glyph::Shape(shape)) => {
                shape.ink(width, height).iter().flat_map(|ink| [ink.x0, ink.y0, ink.x1, ink.y1, ink.alpha]).collect()
            }
            _ => Vec::new(),
        }
    }
}

#[wasm_bindgen]
pub struct Terminal {
    view: View,
    images: Vec<(u32, u64)>,
}

/// Distances are in device pixels, and points from the view's top left.
/// `modifiers` are the bits of `cleat-protocol`'s `TerminalModifiers`.
#[wasm_bindgen]
impl Terminal {
    /// `mac` for a Mac's keys.
    #[wasm_bindgen(constructor)]
    pub fn new(mac: bool) -> Terminal {
        #[cfg(debug_assertions)]
        console_error_panic_hook::set_once();
        Terminal { view: View::new(mac), images: Vec::new() }
    }

    /// Takes the bytes of one attachment to a session, cut anywhere.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), JsError> {
        self.view.receive(bytes).map_err(error)
    }

    #[wasm_bindgen(js_name = takeEffects)]
    pub fn take_effects(&mut self) -> Result<Vec<Ts<Effect>>, JsError> {
        std::iter::from_fn(|| self.view.take_effect())
            .map(|effect| {
                let effect = match effect {
                    cleat_view::Effect::Input(event) => Effect::Input { event: serde_json::to_string(&event).map_err(error)? },
                    cleat_view::Effect::Scroll(command) => Effect::Scroll { command: serde_json::to_string(&command).map_err(error)? },
                    cleat_view::Effect::Resize(size) => Effect::Resize {
                        size: Size { cols: size.cols, rows: size.rows, cell_width: size.cell_width_px, cell_height: size.cell_height_px },
                    },
                    cleat_view::Effect::Copy => Effect::Copy,
                    cleat_view::Effect::Open(url) => Effect::Open { url },
                };
                effect.into_ts().map_err(error)
            })
            .collect()
    }

    /// `advance`, `ascent` and `descent` are the font's at a size of 1.
    #[wasm_bindgen(js_name = setFont)]
    pub fn set_font(&mut self, size: f32, line_height: f32, advance: f32, ascent: f32, descent: f32) {
        self.view.set_font(size, line_height, FontMetrics { advance, ascent, descent });
    }

    #[wasm_bindgen(js_name = setSize)]
    pub fn set_size(&mut self, width: f32, height: f32) {
        self.view.set_size(width, height);
    }

    #[wasm_bindgen(getter)]
    pub fn zoom(&self) -> f32 {
        self.view.zoom()
    }

    /// Zooms, and keeps what is at `x` and `y` there.
    #[wasm_bindgen(js_name = setZoom)]
    pub fn set_zoom(&mut self, zoom: f32, x: f32, y: f32) {
        self.view.set_zoom(Zoom::By(zoom), (x, y));
    }

    /// Shows the whole grid, whatever size it is given.
    pub fn fit(&mut self) {
        self.view.set_zoom(Zoom::Fit, (0.0, 0.0));
    }

    /// Moves over a grid that is larger than the view.
    #[wasm_bindgen(js_name = panBy)]
    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        self.view.pan_by((dx, dy));
    }

    /// False leaves the key to the page. `key` and `code` are a
    /// KeyboardEvent's; `altGraph` is its modifier of that name.
    #[wasm_bindgen(js_name = keyDown)]
    pub fn key_down(
        &mut self,
        key: &str,
        code: &str,
        modifiers: u16,
        #[wasm_bindgen(js_name = altGraph)] alt_graph: bool,
        repeat: bool,
    ) -> bool {
        self.view.key_down(KeyPress { key, code, modifiers: TerminalModifiers::from_bits_truncate(modifiers), alt_graph, repeat })
    }

    #[wasm_bindgen(js_name = keyUp)]
    pub fn key_up(&mut self, code: &str, modifiers: u16) {
        self.view.key_up(code, TerminalModifiers::from_bits_truncate(modifiers));
    }

    /// Text typed or composed.
    #[wasm_bindgen(js_name = typeText)]
    pub fn type_text(&mut self, text: &str) {
        self.view.text(text);
    }

    pub fn paste(&mut self, text: String) {
        self.view.paste(text);
    }

    pub fn focus(&mut self, focused: bool) {
        self.view.focus(focused);
    }

    /// `button` is a PointerEvent's.
    #[wasm_bindgen(js_name = pointerDown)]
    pub fn pointer_down(&mut self, button: i16, x: f32, y: f32, modifiers: u16) {
        self.pointer(PointerKind::Press, button, x, y, modifiers);
    }

    #[wasm_bindgen(js_name = pointerMove)]
    pub fn pointer_move(&mut self, x: f32, y: f32, modifiers: u16) {
        self.pointer(PointerKind::Move, -1, x, y, modifiers);
    }

    #[wasm_bindgen(js_name = pointerUp)]
    pub fn pointer_up(&mut self, button: i16, x: f32, y: f32, modifiers: u16) {
        self.pointer(PointerKind::Release, button, x, y, modifiers);
    }

    #[wasm_bindgen(js_name = pointerCancel)]
    pub fn pointer_cancel(&mut self) {
        self.view.cancel_pointer();
    }

    /// Whether it follows the pointer outside the view.
    #[wasm_bindgen(getter, js_name = holdsPointer)]
    pub fn holds_pointer(&self) -> bool {
        self.view.holds_pointer()
    }

    /// A wheel turned, or a finger dragged, down and right by `dx` and `dy`:
    /// over a large grid first, then through the program or its history.
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, modifiers: u16) {
        self.view.wheel((x, y), (dx, dy), TerminalModifiers::from_bits_truncate(modifiers));
    }

    #[wasm_bindgen(getter, js_name = selectedText)]
    pub fn selected_text(&self) -> String {
        self.view.selected_text()
    }

    #[wasm_bindgen(js_name = linkUnder)]
    pub fn link_under(&self, x: f32, y: f32) -> Result<Option<Ts<Link>>, JsError> {
        let link = self.view.link_under((x, y)).map(|link| Link { destination: link.destination, allowed: link.allowed });
        link.map(|link| link.into_ts().map_err(error)).transpose()
    }

    /// The screen as someone would read it, by row.
    #[wasm_bindgen(getter)]
    pub fn text(&self) -> Vec<String> {
        self.view.rows_of_text().collect()
    }

    /// Whether it looks different from when it was last laid out.
    #[wasm_bindgen(getter)]
    pub fn changed(&self) -> bool {
        self.view.changed()
    }

    /// Lays out the cells that changed, and gives their rows.
    #[wasm_bindgen(js_name = layOut)]
    pub fn lay_out(&mut self, glyphs: &mut Glyphs) -> Vec<u32> {
        self.view.lay_out(&mut glyphs.0).into_iter().map(|row| row as u32).collect()
    }

    /// The grid's cells, row by row: six words each, which `cleat-view`'s
    /// `CELL_WORDS` describes. A view of the module's memory, to be read
    /// before anything else is called.
    #[wasm_bindgen(getter)]
    pub fn cells(&self) -> Uint32Array {
        let words = self.view.cells().as_flattened();
        // SAFETY: the page reads it before the module can run and move it.
        unsafe { Uint32Array::view(words) }
    }

    #[wasm_bindgen(getter)]
    pub fn drawing(&mut self) -> Result<Ts<Drawing>, JsError> {
        let view = &self.view;
        let ((cols, rows), cell, pan, images) = (view.grid(), view.cell_size(), view.pan(), view.images());
        self.images = images.iter().map(|image| (image.image_id, image.generation)).collect();
        let drawing = Drawing {
            cols,
            rows,
            cell_width: cell.width,
            cell_height: cell.height,
            font_size: view.font_size(),
            baseline: view.baseline(),
            pan_x: pan.0,
            pan_y: pan.1,
            surround: view.surround(),
            lines: view.cells().iter().any(|cell| cell[3] | cell[5] != 0),
            images: images
                .into_iter()
                .map(|image| Image {
                    key: format!("{}/{}", image.image_id, image.generation),
                    below_text: image.below_text,
                    to: image.to,
                    from: image.from,
                })
                .collect(),
            overlay: view
                .overlay()
                .iter()
                .map(|over| Overlay { to: [over.x, over.y, over.width, over.height], colour: over.colour })
                .collect(),
            cursor: view.cursor(),
        };
        drawing.into_ts().map_err(error)
    }

    /// The pixels of the last `drawing`'s image at `index`, if they are whole.
    pub fn image(&self, index: usize) -> Option<Pixels> {
        let (image_id, generation) = self.images.get(index)?;
        self.view.image(*image_id, *generation).map(Pixels)
    }
}

impl Terminal {
    fn pointer(&mut self, kind: PointerKind, button: i16, x: f32, y: f32, modifiers: u16) {
        let button = match button {
            0 => Some(TerminalMouseButton::Left),
            1 => Some(TerminalMouseButton::Middle),
            2 => Some(TerminalMouseButton::Right),
            3 => Some(TerminalMouseButton::Back),
            4 => Some(TerminalMouseButton::Forward),
            _ => None,
        };
        self.view.pointer(Pointer { kind, button, at: (x, y), modifiers: TerminalModifiers::from_bits_truncate(modifiers) });
    }
}

/// An image's pixels, not multiplied by their alpha.
#[wasm_bindgen]
pub struct Pixels(cleat_view::Pixels);

#[wasm_bindgen]
impl Pixels {
    #[wasm_bindgen(getter)]
    pub fn width(&self) -> u32 {
        self.0.width
    }

    #[wasm_bindgen(getter)]
    pub fn height(&self) -> u32 {
        self.0.height
    }

    #[wasm_bindgen(getter)]
    pub fn rgba(&self) -> Vec<u8> {
        self.0.rgba.clone()
    }
}

// What crosses to the page, as plain objects with generated TypeScript types.
// Rectangles are left, top, width and height, in device pixels from the top
// left of the grid. Colours are red, green, blue and alpha from the lowest
// byte. The types stay in this file with the exports: a host's linker leaves
// out a module that only has types, and its bindings would lack them.

/// What the terminal asks of its host. `event` and `command` are the messages
/// of the crate `cleat-protocol`, as JSON.
#[derive(Debug, Serialize, Tsify)]
#[serde(tag = "kind", rename_all = "lowercase", rename_all_fields = "camelCase")]
pub enum Effect {
    /// A `TerminalInputEvent` for the session.
    Input { event: String },
    /// A `ViewportCommand` for this view of the session.
    Scroll { command: String },
    /// The grid it has room for has changed.
    Resize { size: Size },
    /// Put the selected text on the clipboard.
    Copy,
    /// A web page to open. Its address has been checked.
    Open { url: String },
}

/// A grid, and its cells in device pixels.
#[derive(Debug, Serialize, Tsify)]
#[serde(rename_all = "camelCase")]
pub struct Size {
    cols: u16,
    rows: u16,
    cell_width: f32,
    cell_height: f32,
}

/// How to draw what `layOut` laid out.
#[derive(Debug, Serialize, Tsify)]
#[serde(rename_all = "camelCase")]
pub struct Drawing {
    cols: usize,
    rows: usize,
    cell_width: f32,
    cell_height: f32,
    font_size: f32,
    /// From a cell's top to its text's baseline.
    baseline: f32,
    /// What of the grid is at the top left of the view.
    pan_x: f32,
    pan_y: f32,
    /// The colour around the cells.
    surround: u32,
    /// Whether any cell has lines: words 3 to 5.
    lines: bool,
    /// In the order they are drawn.
    images: Vec<Image>,
    /// Over everything else.
    overlay: Vec<Overlay>,
    /// Where the cursor is, from the top left of the view.
    #[tsify(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    cursor: Option<[f32; 4]>,
}

/// A piece of an image, `from` its pixels `to` the grid.
#[derive(Debug, Serialize, Tsify)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    /// The same for the same pixels, for as long as this terminal lasts.
    key: String,
    below_text: bool,
    to: [f32; 4],
    from: [f32; 4],
}

#[derive(Debug, Serialize, Tsify)]
pub struct Overlay {
    to: [f32; 4],
    colour: u32,
}

/// Text to draw in one or two cells.
#[derive(Debug, Serialize, Tsify)]
pub struct Text {
    text: String,
    bold: bool,
    italic: bool,
    columns: u8,
}

/// The link under the pointer.
#[derive(Debug, Serialize, Tsify)]
pub struct Link {
    /// Where it goes, with nothing in it that could mislead a reader.
    destination: String,
    /// Whether it may be opened.
    allowed: bool,
}
