//! What crosses to the page, as plain objects with generated TypeScript types.
//! Rectangles are left, top, width and height, in device pixels from the top
//! left of the grid. Colours are red, green, blue and alpha from the lowest
//! byte.
use serde::Serialize;
use tsify::Tsify;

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
    /// Text for the clipboard.
    Copy { text: String },
    /// A web page to open. Its address has been checked.
    Open { url: String },
}

/// A grid, and its cells in device pixels.
#[derive(Debug, Serialize, Tsify)]
#[serde(rename_all = "camelCase")]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: f32,
    pub cell_height: f32,
}

/// How to draw what `layOut` laid out.
#[derive(Debug, Serialize, Tsify)]
#[serde(rename_all = "camelCase")]
pub struct Drawing {
    pub cols: usize,
    pub rows: usize,
    pub cell_width: f32,
    pub cell_height: f32,
    pub font_size: f32,
    /// From a cell's top to its text's baseline.
    pub baseline: f32,
    /// What of the grid is at the top left of the view.
    pub pan_x: f32,
    pub pan_y: f32,
    /// The colour around the cells.
    pub surround: u32,
    /// Whether any cell has lines: words 3 to 5.
    pub lines: bool,
    /// In the order they are drawn.
    pub images: Vec<Image>,
    /// Over everything else.
    pub overlay: Vec<Overlay>,
    /// Where the cursor is, from the top left of the view.
    #[tsify(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<[f32; 4]>,
}

/// A piece of an image, `from` its pixels `to` the grid.
#[derive(Debug, Serialize, Tsify)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    /// The same for the same pixels, for as long as this terminal lasts.
    pub key: String,
    pub below_text: bool,
    pub to: [f32; 4],
    pub from: [f32; 4],
}

#[derive(Debug, Serialize, Tsify)]
pub struct Overlay {
    pub to: [f32; 4],
    pub colour: u32,
}

/// Text to draw in one or two cells.
#[derive(Debug, Serialize, Tsify)]
pub struct Text {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub columns: u8,
}

/// The link under the pointer.
#[derive(Debug, Serialize, Tsify)]
pub struct Link {
    /// Where it goes, with nothing in it that could mislead a reader.
    pub destination: String,
    /// Whether it may be opened.
    pub allowed: bool,
}
