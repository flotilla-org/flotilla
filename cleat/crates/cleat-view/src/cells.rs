use std::collections::HashMap;

use cleat_protocol::provider::{TerminalCellFlags as Flags, TerminalCellWidth, TerminalRenderCell, TerminalRgb};

use crate::{
    glyphs::Glyphs,
    screen::{is_placeholder, is_spacer, Screen},
    shapes::{Shape, UnderlineStyle},
};

/// A cell to draw, in words: its glyph, the glyph's colour, the ground's
/// colour, its underline (a glyph too), the underline's colour, and the lines
/// through and over the text (a glyph, in the text's colour). A colour is red,
/// green, blue and alpha, from the lowest byte.
pub const CELL_WORDS: usize = 6;
/// Set on a glyph's number when it covers this cell and the next.
pub const WIDE: u32 = 1 << 31;

const FAINT_ALPHA: u8 = 140;

pub(crate) fn colour(rgb: TerminalRgb, alpha: u8) -> u32 {
    u32::from_le_bytes([rgb.r, rgb.g, rgb.b, alpha])
}

/// The colours of a cell's text and ground.
pub(crate) fn colours(cell: &TerminalRenderCell) -> (TerminalRgb, TerminalRgb) {
    let (ink, ground) = (cell.style.resolved_fg, cell.style.resolved_bg);
    if cell.style.flags.contains(Flags::INVERSE) {
        (ground, ink)
    } else {
        (ink, ground)
    }
}

fn underline_style(cell: &TerminalRenderCell) -> Option<UnderlineStyle> {
    cell.style.flags.contains(Flags::UNDERLINE).then_some(match cell.style.underline_style {
        2 => UnderlineStyle::Double,
        3 => UnderlineStyle::Curly,
        4 => UnderlineStyle::Dotted,
        5 => UnderlineStyle::Dashed,
        _ => UnderlineStyle::Single,
    })
}

/// `filled` when a block cursor is on it.
fn lay_out(cell: &TerminalRenderCell, filled: bool, glyphs: &mut Glyphs) -> [u32; CELL_WORDS] {
    let flags = cell.style.flags;
    let (mut ink, mut ground) = colours(cell);
    let line_ink = ink;
    let mut alpha = if flags.contains(Flags::FAINT) { FAINT_ALPHA } else { u8::MAX };
    let line_alpha = alpha;
    if filled {
        (ink, ground, alpha) = (ground, ink, u8::MAX);
    }
    let mut words = [0, colour(ink, alpha), colour(ground, u8::MAX), 0, 0, 0];
    if flags.contains(Flags::INVISIBLE) {
        return words;
    }
    let wide = cell.style.width == TerminalCellWidth::Wide;
    let blank = matches!(cell.graphemes[..], [] | [0x20]);
    if !blank && !is_spacer(cell) && !is_placeholder(cell) {
        words[0] =
            glyphs.text(&cell.graphemes, flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC), wide) | if wide { WIDE } else { 0 };
    }
    if let Some(style) = underline_style(cell) {
        words[3] = glyphs.underline(style);
        words[4] = match cell.style.underline_color.rgb {
            // A block cursor in the underline's colour would hide it.
            Some(own) => colour(own, u8::MAX),
            None if filled => colour(ink, u8::MAX),
            None => colour(line_ink, line_alpha),
        };
    }
    let (strike, overline) = (flags.contains(Flags::STRIKETHROUGH), flags.contains(Flags::OVERLINE));
    if strike || overline {
        words[5] = glyphs.shape(Shape::Marks { strike, overline });
    }
    words
}

pub(crate) fn lay_out_row(screen: &Screen, row: usize, glyphs: &mut Glyphs, into: &mut [[u32; CELL_WORDS]]) {
    let filled = screen.filled(row);
    for (col, words) in into.iter_mut().enumerate() {
        *words = screen.cell(row, col).map_or([0; CELL_WORDS], |cell| lay_out(cell, filled.contains(&col), glyphs));
    }
}

/// The ground most cells at the screen's edge have. It goes around the cells,
/// so that what surrounds them reads as part of the terminal.
pub(crate) fn edge_ground(screen: &Screen) -> u32 {
    let (rows, cols) = (screen.rows().len(), screen.cols());
    let mut seen: HashMap<u32, usize> = HashMap::new();
    let mut most = (0, 0);
    for row in 0..rows {
        let step = if row == 0 || row + 1 == rows { 1 } else { (cols - 1).max(1) };
        for cell in (0..cols).step_by(step).filter_map(|col| screen.cell(row, col)) {
            let ground = colour(colours(cell).1, u8::MAX);
            let count = seen.entry(ground).or_default();
            *count += 1;
            if *count > most.0 {
                most = (*count, ground);
            }
        }
    }
    most.1
}
