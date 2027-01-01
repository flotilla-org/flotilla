//! `rich-text`'s Blocks laid out in rows and drawn: the terminal's
//! [`Measure`]. A Block's layout is a height and, for text, where its rows
//! break; it is painted into its rows' rectangle only as far as those are on
//! screen. What a program or a picture would fill needs no more than a height
//! here, and that rectangle.
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use ratatui::style::Style;
use rich_text::{
    diff_lines, Alert, Align, Detail, DiffLine, Key, Kind, Line, Measure, NodeId, Part, Pending, Role, SectionKind, Table, ToolKind, Tree,
    View, Window,
};
use surface::Item;

use crate::cells::{cut, rows, width, Canvas, Wrap};
use crate::editor::Editor;
use crate::form;
use crate::style::{self, ADDED, ASKS, CODE, DIM, FOCUS, FOUND, FOUND_HERE, HEADING, HUNK, PLAIN, PROMPT, REMOVED, STRONG, WRONG};

/// How far a tool call's content stands in from its header.
const INSIDE: usize = 4;

#[derive(Debug)]
enum Shape {
    /// Its space alone, or a header's row.
    Rows(usize),
    Text(Vec<Range<usize>>),
    /// Each column's width, and each row's cells' rows.
    Table(Vec<usize>, Vec<Vec<Vec<Range<usize>>>>),
    Form(usize),
}

#[derive(Debug)]
struct Laid {
    stamp: u64,
    /// Blank rows above it.
    gap: usize,
    shape: Shape,
    lines: Vec<Line>,
}

impl Laid {
    fn height(&self) -> usize {
        self.gap
            + match &self.shape {
                Shape::Rows(n) | Shape::Form(n) => *n,
                Shape::Text(rows) => rows.len(),
                Shape::Table(_, rows) => rows.iter().map(|row| table_height(row)).sum::<usize>() + usize::from(!rows.is_empty()),
            }
    }
}

fn table_height(row: &[Vec<Range<usize>>]) -> usize {
    row.iter().map(Vec::len).max().unwrap_or(0).max(1)
}

/// The layouts of what is in and near the viewport.
#[derive(Debug, Default)]
pub struct Page {
    laid: HashMap<(Key, Part), Laid>,
}

/// The Item with the keyboard: its surface's key and index, and its editor.
pub type Asked<'a> = (Key, usize, Option<&'a Editor>);

pub struct Focus<'a> {
    pub selected: Option<(Key, Part)>,
    pub asked: Option<Asked<'a>>,
}

/// What stands before a Block's rows: on its first, and on the rest.
#[derive(Default)]
struct Lead {
    first: Vec<(String, Style)>,
    rest: Vec<(String, Style)>,
    width: usize,
}

impl Lead {
    fn of(doc: &Tree, id: NodeId) -> Lead {
        let mut path = vec![id];
        while let Some(parent) = doc.parent(path[path.len() - 1]) {
            path.push(parent);
        }
        let mut lead = Lead::default();
        // Outermost first. A Container's mark stands on what begins it.
        for at in (1..path.len()).rev() {
            let node = path[at];
            let begins = path[..=at].windows(2).all(|pair| doc.children(pair[1]).next() == Some(pair[0]));
            let (mark, style) = match doc.detail(node) {
                Detail::Turn { role: Role::User, .. } => ("› ".to_owned(), PROMPT),
                Detail::ToolRun(_) => ("  ".to_owned(), PLAIN),
                Detail::Section { .. } => (" ".repeat(INSIDE), PLAIN),
                Detail::Quote { .. } => ("│ ".to_owned(), DIM),
                Detail::Footnote { label } => (format!("[{label}] "), DIM),
                Detail::Item { .. } => (bullet(doc, node), FOCUS),
                _ => continue,
            };
            let wide = width(&mark);
            let rest = if doc.kind(node) == Kind::Quote { mark.clone() } else { " ".repeat(wide) };
            lead.first.push((if begins { mark } else { rest.clone() }, style));
            lead.rest.push((rest, style));
            lead.width += wide;
        }
        lead
    }

    fn draw(&self, canvas: &mut Canvas, row: i64, first: bool) {
        let marks = if first { &self.first } else { &self.rest };
        marks.iter().fold(1, |at, (mark, style)| canvas.text(row, at, mark, *style));
    }
}

fn bullet(doc: &Tree, item: NodeId) -> String {
    match (doc.detail(item), doc.item_number(item)) {
        (Detail::Item { task: Some(done) }, _) => if *done { "☑ " } else { "☐ " }.to_owned(),
        (_, Some(number)) => format!("{number}. "),
        _ => "• ".to_owned(),
    }
}

fn is_tight(doc: &Tree, id: Option<NodeId>) -> bool {
    id.is_some_and(|id| matches!(doc.detail(id), Detail::List { tight: true, .. }))
}

pub fn folds(doc: &Tree, id: NodeId) -> bool {
    matches!(doc.kind(id), Kind::Section | Kind::ToolRun)
}

pub fn entry(doc: &Tree, at: usize) -> (NodeId, Part) {
    let (key, part) = doc.entry_key(at).expect("an entry of this document");
    (doc.get(key).expect("an entry's node is there"), part)
}

/// The blank rows above entry `at`.
fn gap(doc: &Tree, view: &View, at: usize) -> usize {
    let (node, part) = entry(doc, at);
    let Some(parent) = doc.parent(node).filter(|_| at > 0 && part != Part::Footer) else { return 0 };
    if doc.children(parent).next() == Some(node) {
        return 0;
    }
    let spaced = match doc.kind(parent) {
        Kind::List => !is_tight(doc, Some(parent)),
        Kind::ListItem => !is_tight(doc, doc.parent(parent)),
        Kind::Root | Kind::ToolRun | Kind::Section => {
            let mut before = entry(doc, at - 1).0;
            while let Some(up) = doc.parent(before).filter(|&up| up != parent) {
                before = up;
            }
            let folded = folds(doc, before) && view.is_collapsed(doc.key(before));
            let prose = matches!(doc.kind(node), Kind::Paragraph | Kind::Heading | Kind::List) && doc.kind(before) != Kind::Input;
            let content = doc.kind(parent) == Kind::Section && !prose;
            !(folds(doc, node) && folded || content)
        }
        _ => true,
    };
    usize::from(spaced)
}

/// A pending prompt's mark, on its first Block.
fn pending(doc: &Tree, id: NodeId) -> &'static str {
    let Some(turn) = doc.parent(id).filter(|&turn| doc.children(turn).next() == Some(id)) else { return "" };
    match doc.detail(turn) {
        Detail::Turn { pending: Some(pending), .. } => match pending {
            Pending::Sent => "sending",
            Pending::Steering => "steering",
            Pending::Queued => "queued",
        },
        _ => "",
    }
}

/// A call's diff, which its header counts and its input needn't repeat.
fn diff(doc: &Tree, call: NodeId) -> Option<NodeId> {
    let is_diff = |id: &NodeId| matches!(doc.detail(*id), Detail::Code { language } if language == "diff");
    doc.children(call).take(3).find(is_diff)
}

/// Whether a call's input says no more than its header or its diff.
fn repeats(doc: &Tree, input: NodeId) -> bool {
    let Some(call) = doc.parent(input) else { return false };
    let Some(header) = doc.header(call) else { return false };
    header.label == doc.text(input) || (header.tool == Some(ToolKind::Edit) && diff(doc, call).is_some())
}

fn alert(alert: Alert) -> (&'static str, Style) {
    match alert {
        Alert::Note => ("Note", FOCUS),
        Alert::Tip => ("Tip", ADDED),
        Alert::Important => ("Important", ASKS),
        Alert::Warning => ("Warning", ASKS),
        Alert::Caution => ("Caution", WRONG),
    }
}

/// Whether a Container's header has a row of its own.
fn has_row(doc: &Tree, id: NodeId) -> bool {
    let bare = doc.kind(id) == Kind::ListItem && doc.children(id).next().is_none();
    folds(doc, id) || bare || matches!(doc.detail(id), Detail::Quote { alert: Some(_) })
}

fn columns(doc: &Tree, id: NodeId, table: &Table, room: usize) -> Vec<usize> {
    let text = doc.text(id);
    let count = table.rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut widths = vec![1; count];
    for row in &table.rows {
        for (at, cell) in row.iter().enumerate() {
            let wide = text[cell.start as usize..(cell.start + cell.len) as usize].lines().map(width).max().unwrap_or(0);
            widths[at] = widths[at].max(wide);
        }
    }
    let room = room.saturating_sub(3 * count.saturating_sub(1));
    // The widest gives way first, down to an even share.
    while widths.iter().sum::<usize>() > room {
        let Some(widest) = widths.iter_mut().max().filter(|wide| **wide > 1) else { break };
        *widest -= 1;
    }
    widths
}

fn table_rows(doc: &Tree, id: NodeId, table: &Table, room: usize) -> Shape {
    let (text, widths) = (doc.text(id), columns(doc, id, table, room));
    let cell = |(at, cell): (usize, &rich_text::Cell)| {
        let start = cell.start as usize;
        let laid = rows(&text[start..start + cell.len as usize], widths[at], Wrap::Words);
        laid.into_iter().map(|r| start + r.start..start + r.end).collect()
    };
    let laid = table.rows.iter().map(|row| row.iter().enumerate().map(cell).collect()).collect();
    Shape::Table(widths, laid)
}

impl Page {
    fn lay(&mut self, doc: &Tree, view: &View, at: usize, room: usize) -> usize {
        let (node, part) = entry(doc, at);
        let gap = gap(doc, view, at);
        let mut hasher = DefaultHasher::new();
        let around = doc.parent(node).map_or(0, |parent| doc.version(parent));
        (doc.version(node), around, has_row(doc, node), gap, room).hash(&mut hasher);
        let stamp = hasher.finish();
        let key = (doc.key(node), part);
        if let Some(laid) = self.laid.get(&key).filter(|laid| laid.stamp == stamp) {
            return laid.height();
        }
        let shape = match part {
            Part::Footer => Shape::Rows(0),
            Part::Header => Shape::Rows(usize::from(has_row(doc, node))),
            Part::Block => Page::block(doc, node, room),
        };
        let lines = match &shape {
            Shape::Text(rows) => rows.iter().enumerate().map(|(n, row)| Line { start: row.start as u32, top: (gap + n) as f32 }).collect(),
            _ => vec![],
        };
        let laid = Laid { stamp, gap, shape, lines };
        let height = laid.height();
        self.laid.insert(key, laid);
        height
    }

    fn room(doc: &Tree, id: NodeId, wide: usize) -> usize {
        let marked = match pending(doc, id) {
            "" => 0,
            mark => width(mark) + 2,
        };
        wide.saturating_sub(1 + Lead::of(doc, id).width + marked)
    }

    /// The line `byte` is in, of a Block that is laid out.
    pub fn line(&self, key: Key, byte: u32) -> Option<Line> {
        let lines = &self.laid.get(&(key, Part::Block))?.lines;
        lines.iter().rev().find(|line| line.start <= byte).or(lines.first()).copied()
    }

    /// The rows of a surface's Item, from the top of the surface's entry.
    pub fn control(&self, doc: &Tree, surface: Key, item: usize, wide: usize) -> Option<Range<usize>> {
        let gap = self.laid.get(&(surface, Part::Block))?.gap;
        let rows = form::around(items(doc, surface)?, Page::room(doc, doc.get(surface)?, wide), item);
        Some(gap + rows.start..gap + rows.end)
    }

    fn block(doc: &Tree, id: NodeId, wide: usize) -> Shape {
        let room = Page::room(doc, id, wide);
        let text = |wrap| Shape::Text(rows(doc.text(id), room, wrap));
        match (doc.kind(id), doc.detail(id)) {
            (Kind::Input, _) if repeats(doc, id) => Shape::Rows(0),
            (Kind::Rule | Kind::Divider, _) => Shape::Rows(1),
            (_, Detail::Embed { surface: Some(items), .. }) => Shape::Form(form::height(items, room)),
            (_, Detail::Embed { table: Some(table), .. }) => table_rows(doc, id, table, room),
            (Kind::Code | Kind::Log | Kind::Input, _) => text(Wrap::Anywhere),
            _ => text(Wrap::Words),
        }
    }

    /// Lets go of every layout but those in `window`.
    pub fn retain(&mut self, window: &Window) {
        if self.laid.len() > 2 * window.entries.len() {
            let kept: HashMap<_, _> = window.entries.iter().filter_map(|e| self.laid.remove_entry(&(e.key, e.part))).collect();
            self.laid = kept;
        }
    }

    /// Draws `window`'s entries. Returns where the caret of the field with
    /// the keyboard is.
    pub fn draw(&self, canvas: &mut Canvas, doc: &Tree, view: &View, window: &Window, focus: &Focus) -> Option<(i64, usize)> {
        let mut caret = None;
        for held in &window.entries {
            let top = (held.top - window.top).round() as i64;
            let Some(laid) = self.laid.get(&(held.key, held.part)) else { continue };
            let height = laid.height() as i64;
            if height == 0 || top + height <= 0 || top >= i64::from(canvas.area.height) {
                continue;
            }
            let (id, _) = entry(doc, held.entry);
            let lead = Lead::of(doc, id);
            if let Some(parent) = doc.parent(id).filter(|_| laid.gap > 0) {
                let around = Lead::of(doc, parent);
                around.draw(canvas, top, false);
                if doc.kind(parent) == Kind::Quote {
                    canvas.text(top, 1 + around.width, "│", DIM);
                }
            }
            let top = top + laid.gap as i64;
            let rows = height - laid.gap as i64;
            let on_screen = (-top).max(0)..rows.min(i64::from(canvas.area.height) - top);
            for row in on_screen.clone() {
                lead.draw(canvas, top + row, row == 0);
                if focus.selected == Some((held.key, held.part)) {
                    canvas.text(top + row, 0, "▌", FOCUS);
                }
            }
            let left = 1 + lead.width;
            match &laid.shape {
                Shape::Rows(0) => {}
                Shape::Rows(_) => draw_row(canvas, doc, view, id, top, left),
                Shape::Text(rows) => draw_text(canvas, doc, view, id, (top, left), rows, on_screen),
                Shape::Table(widths, rows) => draw_table(canvas, doc, view, id, (top, left), widths, rows),
                Shape::Form(_) => {
                    let Detail::Embed { surface: Some(items), .. } = doc.detail(id) else { continue };
                    let asked = focus.asked.filter(|(key, ..)| *key == held.key).map(|(_, item, editor)| (item, editor));
                    caret = caret.or(form::draw(canvas, top, left, items, asked));
                }
            }
        }
        caret
    }

    /// Lays out through [`View::place`].
    pub fn measure<'a>(&'a mut self, doc: &'a Tree, room: usize) -> Measured<'a> {
        Measured { page: self, doc, room }
    }
}

pub struct Measured<'a> {
    page: &'a mut Page,
    doc: &'a Tree,
    room: usize,
}

impl Measure for Measured<'_> {
    fn heights(&mut self, view: &View, window: &Window, heights: &mut [f32]) {
        for (entry, height) in window.entries.iter().zip(heights) {
            *height = self.page.lay(self.doc, view, entry.entry, self.room) as f32;
        }
    }

    fn lines(&mut self, key: Key) -> Option<(u64, &[Line])> {
        let laid = self.page.laid.get(&(key, Part::Block))?;
        Some((laid.stamp, &laid.lines))
    }
}

pub fn items(doc: &Tree, key: Key) -> Option<&[Item]> {
    match doc.detail(doc.get(key)?) {
        Detail::Embed { surface: Some(items), .. } => Some(items),
        _ => None,
    }
}

fn verb(kind: Option<ToolKind>) -> &'static str {
    match kind {
        Some(ToolKind::Shell) => "Run",
        Some(ToolKind::Edit) => "Edit",
        Some(ToolKind::Read) => "Read",
        Some(ToolKind::Search) => "Search",
        _ => "",
    }
}

fn draw_row(canvas: &mut Canvas, doc: &Tree, view: &View, id: NodeId, row: i64, left: usize) {
    if !folds(doc, id) {
        match doc.detail(id) {
            Detail::Quote { alert: Some(kind) } => {
                let (name, style) = alert(*kind);
                canvas.text(row, left, &format!("│ {name}"), style);
            }
            _ if doc.kind(id) == Kind::Divider => {
                let text = cut(doc.text(id), canvas.width().saturating_sub(left + 6));
                let at = canvas.text(row, left, &format!("── {text} "), DIM);
                canvas.text(row, at, &"─".repeat(canvas.width().saturating_sub(at)), DIM);
            }
            Detail::Item { .. } => {
                canvas.text(row, left, &bullet(doc, id), FOCUS);
            }
            _ => {
                canvas.text(row, left, &"─".repeat(canvas.width().saturating_sub(left)), DIM);
            }
        }
        return;
    }
    let Some(header) = doc.header(id) else { return };
    let (status, style) = header.status.map(style::status).unwrap_or_default();
    let mut end = match &header.duration {
        Some(took) if status.is_empty() => canvas.right(row, took, DIM),
        _ => canvas.right(row, status, style),
    };
    let counts = diff(doc, id).map(|diff| {
        diff_lines(doc.text(diff)).fold((0, 0), |(added, removed), (_, line)| match line {
            DiffLine::Added => (added + 1, removed),
            DiffLine::Removed => (added, removed + 1),
            DiffLine::Hunk => (added, removed),
        })
    });
    if let Some((added, removed)) = counts {
        let (added, removed) = (format!("+{added}"), format!("−{removed}"));
        end = end.saturating_sub(if end < canvas.width() { 2 } else { 0 } + width(&added) + 1 + width(&removed));
        let at = canvas.text(row, end, &added, ADDED);
        canvas.text(row, at + 1, &removed, REMOVED);
    }
    let arrow = if view.is_collapsed(doc.key(id)) { "▸ " } else { "▾ " };
    let mut at = canvas.text(row, left, arrow, DIM);
    let (verb, label) = (verb(header.tool), header.label);
    if !verb.is_empty() && !label.to_lowercase().starts_with(&verb.to_lowercase()) {
        at = canvas.text(row, at, verb, PLAIN) + 1;
    }
    let quiet =
        matches!(doc.detail(id), Detail::ToolRun(_) | Detail::Section { section: SectionKind::Reasoning | SectionKind::Notice, .. });
    at = canvas.text(row, at, &cut(label, end.saturating_sub(at + 1)), if quiet { DIM } else { STRONG });
    at = canvas.text(row, at, &cut(header.failed, end.saturating_sub(at + 1)), WRONG);
    if !header.detail.is_empty() {
        canvas.text(row, at + 1, &cut(header.detail, end.saturating_sub(at + 2)), DIM);
    }
}

type Spans = Vec<(Range<usize>, Style)>;

/// The style of each part of `range`, and what find marks in it.
fn spans(doc: &Tree, view: &View, id: NodeId, range: Range<usize>) -> (Spans, Spans) {
    let base = match doc.kind(id) {
        Kind::Heading => HEADING,
        Kind::Notice | Kind::Input => DIM,
        _ => PLAIN,
    };
    let quiet = doc.parent(id).is_some_and(|p| matches!(doc.detail(p), Detail::Section { section: SectionKind::Reasoning, .. }));
    let base = if quiet { DIM } else { base };
    let styles = match doc.detail(id) {
        Detail::Code { language } if language == "diff" => {
            let mut at = 0;
            let mut out = vec![];
            for (line, kind) in diff_lines(doc.text(id)).take_while(|(line, _)| line.start < range.end) {
                out.push((at..line.start, PLAIN));
                at = line.end;
                out.push((
                    line,
                    match kind {
                        DiffLine::Added => ADDED,
                        DiffLine::Removed => REMOVED,
                        DiffLine::Hunk => HUNK,
                    },
                ));
            }
            out
        }
        Detail::Code { .. } if doc.kind(id) == Kind::Code => vec![(range.clone(), CODE)],
        _ => doc
            .runs(id, range.start, range.end)
            .iter()
            .map(|run| (run.start..run.start + run.text.len(), base.patch(style::run(run))))
            .collect(),
    };
    let marks = view.find_state().map_or(vec![], |find| {
        let (first, matches) = find.matches_in(doc, doc.key(id));
        let current = find.status().current;
        let style = |n| if current == Some(first + n) { FOUND_HERE } else { FOUND };
        matches.iter().enumerate().map(|(n, m)| (m.start as usize..m.end as usize, style(n))).collect()
    });
    (styles, marks)
}

fn draw_text(
    canvas: &mut Canvas,
    doc: &Tree,
    view: &View,
    id: NodeId,
    (top, left): (i64, usize),
    rows: &[Range<usize>],
    on_screen: Range<i64>,
) {
    let shown = on_screen.start as usize..on_screen.end.max(on_screen.start) as usize;
    let (Some(first), Some(last)) = (rows.get(shown.start), rows[..shown.end.min(rows.len())].last()) else { return };
    let (styles, marks) = spans(doc, view, id, first.start..last.end);
    for (n, range) in rows.iter().enumerate().take(shown.end).skip(shown.start) {
        canvas.styled(top + n as i64, left, doc.text(id), range.clone(), &styles, &marks);
    }
    let mark = pending(doc, id);
    if !mark.is_empty() {
        canvas.right(top, mark, DIM);
    }
}

fn draw_table(
    canvas: &mut Canvas,
    doc: &Tree,
    view: &View,
    id: NodeId,
    (top, left): (i64, usize),
    widths: &[usize],
    rows: &[Vec<Vec<Range<usize>>>],
) {
    let Detail::Embed { table: Some(table), .. } = doc.detail(id) else { return };
    let mut row = top;
    for (n, cells) in rows.iter().enumerate() {
        let height = table_height(cells) as i64;
        if (row..row + height).any(|row| canvas.shows(row)) {
            let mut at = left;
            for (column, wide) in widths.iter().enumerate() {
                if column > 0 {
                    for row in row..row + height {
                        canvas.text(row, at - 2, "│", DIM);
                    }
                }
                for (down, range) in cells.get(column).into_iter().flatten().enumerate() {
                    let (mut styles, marks) = spans(doc, view, id, range.clone());
                    if n == 0 {
                        styles.iter_mut().for_each(|(_, style)| *style = style.patch(STRONG));
                    }
                    let spare = wide.saturating_sub(width(&doc.text(id)[range.clone()]));
                    let indent = match table.alignments.get(column) {
                        Some(Align::Right) => spare,
                        Some(Align::Center) => spare / 2,
                        _ => 0,
                    };
                    canvas.styled(row + down as i64, at + indent, doc.text(id), range.clone(), &styles, &marks);
                }
                at += wide + 3;
            }
        }
        row += height;
        if n == 0 {
            let across = widths.iter().sum::<usize>() + 3 * widths.len().saturating_sub(1);
            canvas.text(row, left, &"─".repeat(across), DIM);
            row += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use conversation_events::Event;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use rich_text::{Metrics, RichText};
    use serde_json::{from_value, json};

    use super::*;

    // As a component: over the wire what is drawn between two pieces is
    // left to chance.
    #[test]
    fn a_list_item_drawn_before_its_text_came_shows_its_marker_once() {
        let mut rich = RichText::watch_conversation(None);
        let piece = |seq: u64, kind: &str, text: &str| {
            from_value::<Event>(json!({"type": kind, "threadId": "t", "seq": seq, "messageId": "a", "role": "assistant", "delta": text}))
                .unwrap()
        };
        rich.receive(vec![piece(1, "TextMessageStart", ""), piece(2, "TextMessageContent", "1. one\n2.")]);
        let id = rich.subscribe();
        let area = Rect::new(0, 0, 12, 6);
        let (mut page, mut window) =
            (Page::default(), Window { top: 0.0, viewport: 0.0, total: 0.0, at_end: false, new: 0, entries: vec![] });
        let mut shown = |rich: &mut RichText| {
            let (doc, view) = rich.view_mut(id).unwrap();
            view.set_metrics(doc, Metrics { width: 12.0, line_height: 1.0, chars_per_line: 12.0 });
            view.set_viewport(6.0);
            view.place(doc, 12.0, &mut page.measure(doc, 12), &mut window).unwrap();
            let mut buffer = Buffer::empty(area);
            let focus = Focus { selected: None, asked: None };
            page.draw(&mut Canvas { buffer: &mut buffer, area }, rich.doc(), rich.view(id).unwrap(), &window, &focus);
            buffer
                .content
                .chunks(12)
                .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>().trim().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(&mut rich)[..3], ["1. one", "2.", ""]);
        rich.receive(vec![piece(3, "TextMessageContent", " two")]);
        assert_eq!(shown(&mut rich)[..3], ["1. one", "2. two", ""]);
    }
}
