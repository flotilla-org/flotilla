//! Text in terminal cells: where a Block's lines break, and drawing them.
use std::ops::Range;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const TAB: usize = 4;

/// The cells a grapheme takes at column `at`. Control and format characters
/// take none, and what takes none is never drawn: conversation text can't act
/// on the terminal or reorder a line.
fn cells(grapheme: &str, at: usize) -> usize {
    match grapheme {
        "\t" => TAB - at % TAB,
        _ if grapheme.contains(char::is_control) => 0,
        _ => grapheme.width(),
    }
}

pub fn width(text: &str) -> usize {
    text.graphemes(true).fold(0, |at, g| at + cells(g, at))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrap {
    Words,
    Anywhere,
}

/// The rows `text` takes in `width` columns, as byte ranges. The space a line
/// breaks at is in neither row.
pub fn rows(text: &str, width: usize, wrap: Wrap) -> Vec<Range<usize>> {
    let width = width.max(1);
    let mut out = vec![];
    let mut start = 0;
    for line in text.split('\n') {
        row(line, start, width, wrap, &mut out);
        start += line.len() + 1;
    }
    out
}

fn row(line: &str, base: usize, width: usize, wrap: Wrap, out: &mut Vec<Range<usize>>) {
    if line.len() <= width && line.bytes().all(|b| (b' '..0x7f).contains(&b)) {
        out.push(base..base + line.len());
        return;
    }
    let (mut start, mut at, mut space) = (0, 0, None);
    for (i, g) in line.grapheme_indices(true) {
        let wide = cells(g, at);
        if at + wide > width && at > 0 {
            if g == " " && wrap == Wrap::Words {
                out.push(base + start..base + i);
                (start, at, space) = (i + 1, 0, None);
                continue;
            }
            let next = space.filter(|_| wrap == Wrap::Words).unwrap_or(i);
            out.push(base + start..base + next);
            (start, space) = (next, None);
            at = self::width(&line[start..i]);
        }
        at += cells(g, at);
        if g == " " {
            space = Some(i + 1);
        }
    }
    out.push(base + start..base + line.len());
}

/// Which row the caret before `byte` is in, and its column.
pub fn caret(text: &str, rows: &[Range<usize>], byte: usize) -> (usize, usize) {
    let row = rows.partition_point(|r| r.start <= byte).saturating_sub(1);
    let Some(range) = rows.get(row) else { return (0, 0) };
    (row, width(&text[range.start..byte.min(range.end)]))
}

/// The byte in `row` nearest column `column`.
pub fn byte_at(text: &str, row: &Range<usize>, column: usize) -> usize {
    let mut at = 0;
    for (i, g) in text[row.clone()].grapheme_indices(true) {
        let next = at + cells(g, at);
        if next > column {
            return row.start + i;
        }
        at = next;
    }
    row.end
}

/// `text` cut to `room` columns, with an ellipsis if any was cut.
pub fn cut(text: &str, room: usize) -> String {
    let text = text.lines().next().unwrap_or_default();
    if width(text) <= room {
        return text.to_owned();
    }
    let end = byte_at(text, &(0..text.len()), room.saturating_sub(1));
    if room == 0 {
        String::new()
    } else {
        format!("{}…", &text[..end])
    }
}

/// A part of the screen drawn by row and column. Rows may be outside it, as a
/// Block's are that is part scrolled away.
pub struct Canvas<'a> {
    pub buffer: &'a mut Buffer,
    pub area: Rect,
}

impl Canvas<'_> {
    pub fn width(&self) -> usize {
        usize::from(self.area.width)
    }

    pub fn shows(&self, row: i64) -> bool {
        (0..i64::from(self.area.height)).contains(&row)
    }

    /// Draws `text` from `column` on, and returns the column after it. A tab
    /// stops where it does counting from `from`, the column its row starts at.
    fn draw(&mut self, row: i64, from: usize, column: usize, text: &str, mut style: impl FnMut(usize) -> Style) -> usize {
        let mut at = column;
        for (i, g) in text.grapheme_indices(true) {
            let wide = cells(g, at - from);
            if wide == 0 {
                continue;
            }
            if self.shows(row) && at + wide <= self.width() {
                let (x, y) = (self.area.x + at as u16, self.area.y + row as u16);
                let style = style(i);
                if g == "\t" {
                    for x in x..x + wide as u16 {
                        self.buffer[(x, y)].set_symbol(" ").set_style(style);
                    }
                } else {
                    self.buffer.set_stringn(x, y, g, wide, style);
                }
            }
            at += wide;
        }
        at
    }

    pub fn text(&mut self, row: i64, column: usize, text: &str, style: Style) -> usize {
        self.draw(row, column, column, text, |_| style)
    }

    /// Draws `range` of `text`, whose `styles` cover it in order, with
    /// `marks` over them.
    pub fn styled(
        &mut self,
        row: i64,
        column: usize,
        text: &str,
        range: Range<usize>,
        styles: &[(Range<usize>, Style)],
        marks: &[(Range<usize>, Style)],
    ) -> usize {
        let start = range.start;
        let covering = |list: &[(Range<usize>, Style)], byte: usize| {
            let at = list.partition_point(|(range, _)| range.end <= byte);
            list.get(at).filter(|(range, _)| range.contains(&byte)).map(|(_, style)| *style).unwrap_or_default()
        };
        self.draw(row, column, column, &text[range], |i| covering(styles, start + i).patch(covering(marks, start + i)))
    }

    /// Ends at the right edge, and returns the column it starts at.
    pub fn right(&mut self, row: i64, text: &str, style: Style) -> usize {
        let from = self.width().saturating_sub(width(text));
        self.text(row, from, text, style);
        from
    }
}
