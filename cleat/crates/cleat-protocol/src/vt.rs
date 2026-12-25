//! Terminal values that do not depend on an engine.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct TerminalColors {
    pub default_foreground: Option<Rgb>,
    pub default_background: Option<Rgb>,
    pub default_cursor: Option<Rgb>,
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
    pub struct CellFlags: u16 {
        const BOLD          = 1 << 0;
        const ITALIC        = 1 << 1;
        const FAINT         = 1 << 2;
        const BLINK         = 1 << 3;
        const INVERSE       = 1 << 4;
        const INVISIBLE     = 1 << 5;
        const STRIKETHROUGH = 1 << 6;
        const OVERLINE      = 1 << 7;
        const UNDERLINE     = 1 << 8;
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum CellWidth {
    #[default]
    Narrow,
    Wide,
    SpacerTail,
    SpacerHead,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ResolvedCell {
    pub graphemes: Vec<u32>,
    pub fg: Rgb,
    pub bg: Rgb,
    pub underline_color: Option<Rgb>,
    pub flags: CellFlags,
    pub underline_style: u32,
    pub width: CellWidth,
    pub protected: bool,
    pub semantic: u32,
    pub has_hyperlink: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum CursorStyle {
    Bar,
    #[default]
    Block,
    Underline,
    BlockHollow,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CursorState {
    pub col: u16,
    pub row: u16,
    /// True when the cursor should be drawn at (`col`, `row`) in this grid's
    /// viewport. False both when the program hid the cursor (DECTCEM) and when
    /// the cursor is scrolled out of the viewport — `col`/`row` are meaningless
    /// in either case. DECTCEM mode itself is not recoverable from this flag.
    pub visible: bool,
    pub style: CursorStyle,
    pub blink: bool,
    pub wide_tail: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScreenGrid {
    pub cells: Vec<ResolvedCell>,
    pub cols: u16,
    pub rows: u16,
    pub cursor: CursorState,
    pub dirty_rows: Vec<u16>,
}

impl ScreenGrid {
    pub fn cell(&self, col: u16, row: u16) -> Option<&ResolvedCell> {
        if col < self.cols && row < self.rows {
            self.cells.get((row as usize) * (self.cols as usize) + (col as usize))
        } else {
            None
        }
    }

    pub fn row_text(&self, row: u16) -> String {
        if row >= self.rows {
            return String::new();
        }
        let start = (row as usize) * (self.cols as usize);
        let end = start + (self.cols as usize);
        let mut s = String::with_capacity(self.cols as usize);
        for cell in &self.cells[start..end] {
            if matches!(cell.width, CellWidth::SpacerTail | CellWidth::SpacerHead) {
                continue;
            }
            if cell.graphemes.is_empty() {
                s.push(' ');
            } else {
                for &cp in &cell.graphemes {
                    if let Some(ch) = char::from_u32(cp) {
                        s.push(ch);
                    }
                }
            }
        }
        s
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MouseTrackingMode {
    #[default]
    None,
    X10,
    Normal,
    Button,
    Any,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MouseReportFormat {
    #[default]
    Legacy,
    Sgr,
    SgrPixels,
}

/// Modes exposed to packet consumers. Only `active_alternate_screen` invalidates
/// displayed content: switching buffers clears or restores the outer screen.
/// The remaining fields affect input and do not change how cells are drawn.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct TerminalModeState {
    /// Selects the displayed buffer; both transitions require a full repaint.
    pub active_alternate_screen: bool,
    /// Selects cursor-key input encoding; does not affect displayed cells.
    pub application_cursor_keys: bool,
    /// Routes wheel input to cursor keys on the alternate screen; no redraw effect.
    pub alternate_scroll: bool,
    /// Summary of whether mouse input is reported; no redraw effect.
    pub mouse_tracking: bool,
    /// Selects which mouse events are reported; no redraw effect.
    pub mouse_tracking_mode: MouseTrackingMode,
    /// Selects mouse input encoding and coordinate units; no redraw effect.
    pub mouse_report_format: MouseReportFormat,
    /// Raw SGR mouse-encoding flag; changes input bytes, not cell interpretation.
    pub mouse_sgr: bool,
    /// Raw pixel mouse-coordinate flag; does not change grid geometry or glyph widths.
    pub mouse_sgr_pixels: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VtEngineKind {
    Passthrough,
    Ghostty,
}

impl VtEngineKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passthrough => "passthrough",
            Self::Ghostty => "ghostty",
        }
    }

    /// Portable fallback identity. Session launch prefers the Ghostty entry
    /// when the host can resolve it; see the terminal identity policy.
    pub fn terminal_name(self) -> &'static str {
        match self {
            Self::Ghostty => "xterm-256color",
            Self::Passthrough => "dumb",
        }
    }
}
