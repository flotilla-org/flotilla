//! What shows a terminal, short of drawing it. A [`View`] takes a session's
//! frames and what a person does to it. It gives cells to draw, and the input
//! to send. It opens nothing, knows no roles and draws nothing, so native
//! apps, phones and the browser (`cleat/web`) can share it.
//!
//! A host draws in this order: each cell's ground, images below the text,
//! glyphs with their lines, the other images, then [`View::overlay`]. What a
//! cell's glyph is, [`Glyphs`] says; a [`Shape`] says where its ink goes.
//!
//! Distances are in device pixels.

mod camera;
mod cells;
mod glyphs;
mod images;
mod keys;
mod links;
mod pointer;
mod screen;
mod selection;
mod shapes;
mod stream;
mod view;

pub use camera::{CellSize, FontMetrics, Zoom};
pub use cells::{CELL_WORDS, WIDE};
pub use glyphs::{Glyph, Glyphs};
pub use images::{ImageQuad, Pixels};
pub use keys::KeyPress;
pub use links::LinkUnder;
pub use pointer::{Pointer, PointerKind};
pub use shapes::{Ink, Shape, UnderlineStyle};
pub use view::{Effect, Overlay, View};
