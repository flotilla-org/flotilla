//! An A2UI surface's Items in cells.
use std::ops::Range;

use ratatui::style::Style;
use surface::{Item, ItemKind, Variant};

use crate::cells::{rows, width, Canvas, Wrap};
use crate::editor::Editor;
use crate::style::{ASKS, CHOSEN, DIM, PLAIN, STRONG};

struct Bit {
    text: String,
    style: Style,
    /// The Item it belongs to, where that takes input.
    item: Option<usize>,
}

pub fn takes_input(item: &Item) -> bool {
    matches!(item.kind, ItemKind::Button | ItemKind::Choice | ItemKind::TextField | ItemKind::CheckBox)
}

/// What a TextField shows of its text.
fn shown(item: &Item, text: &str) -> String {
    match item.variant {
        Variant::Obscured => "•".repeat(text.chars().count()),
        _ => text.to_owned(),
    }
}

fn lay(items: &[Item], room: usize) -> Vec<Vec<Bit>> {
    let mut out: Vec<Vec<Bit>> = vec![];
    // The Row whose Items stand side by side, and the columns taken.
    let mut beside: Option<(u32, usize)> = None;
    let mut cards: Vec<u32> = vec![];
    for (at, item) in items.iter().enumerate() {
        cards.retain(|&depth| depth < item.depth);
        beside = beside.filter(|(depth, _)| *depth < item.depth);
        let indent = 2 * cards.len();
        let room = room.saturating_sub(indent).max(8);
        let lines = |out: &mut Vec<Vec<Bit>>, bits: &str, text: &str, style: Style, item: Option<usize>| {
            for (n, range) in rows(text, room.saturating_sub(width(bits)), Wrap::Words).into_iter().enumerate() {
                let lead = if n == 0 { bits.to_owned() } else { " ".repeat(width(bits)) };
                let line = [(lead, item), (text[range].to_owned(), item)];
                let mut row = vec![Bit { text: " ".repeat(indent), style: PLAIN, item: None }];
                row.extend(line.into_iter().map(|(text, item)| Bit { text, style, item }));
                out.push(row);
            }
        };
        let titled = at > 0 && items[at - 1].kind == ItemKind::Text && items[at - 1].text == item.label;
        match item.kind {
            ItemKind::Row => beside = Some((item.depth, 0)),
            ItemKind::Column => {}
            ItemKind::Card => cards.push(item.depth),
            ItemKind::Divider => lines(&mut out, "", &"─".repeat(room), DIM, None),
            ItemKind::Text => {
                let style = if item.strong { STRONG } else { PLAIN };
                lines(&mut out, "", &item.text, if item.variant == Variant::Caption { DIM } else { style }, None);
            }
            ItemKind::Button => {
                let text = format!("[ {} ]", item.text);
                let style = match (item.enabled, item.variant) {
                    (false, _) => DIM,
                    (true, Variant::Primary) => STRONG,
                    _ => PLAIN,
                };
                let wide = width(&text);
                match (&mut beside, out.last_mut()) {
                    (Some((_, taken)), Some(row)) if *taken > 0 && *taken + 2 + wide <= room => {
                        *taken += 2 + wide;
                        row.push(Bit { text: "  ".to_owned(), style: PLAIN, item: None });
                        row.push(Bit { text, style, item: Some(at) });
                    }
                    (row, _) => {
                        if let Some((_, taken)) = row {
                            *taken = wide;
                        }
                        lines(&mut out, "", &text, style, Some(at));
                    }
                }
            }
            ItemKind::Picker => {
                if !item.label.is_empty() && !titled {
                    lines(&mut out, "", &item.label, STRONG, None);
                }
            }
            ItemKind::Choice | ItemKind::CheckBox => {
                let choice = item.kind == ItemKind::Choice;
                let mark = match (choice && item.variant != Variant::Multiple, item.on) {
                    (true, true) => "(•) ",
                    (true, false) => "( ) ",
                    (false, true) => "[x] ",
                    (false, false) => "[ ] ",
                };
                lines(&mut out, mark, if choice { &item.text } else { &item.label }, PLAIN, Some(at));
                if !item.detail.is_empty() {
                    lines(&mut out, "    ", &item.detail, DIM, None);
                }
            }
            ItemKind::TextField => {
                if !item.label.is_empty() && !titled {
                    lines(&mut out, "", &item.label, STRONG, None);
                }
                let (text, style) = match item.text.is_empty() {
                    // An empty field still says where its text goes.
                    true if item.detail.is_empty() || item.detail == item.label => ("…".to_owned(), DIM),
                    true => (item.detail.clone(), DIM),
                    false => (shown(item, &item.text), PLAIN),
                };
                lines(&mut out, "▏", &text, style, Some(at));
            }
            ItemKind::Unsupported => lines(&mut out, "", &format!("({}: this part can't be shown here)", item.id), DIM, None),
        }
    }
    out
}

pub fn height(items: &[Item], room: usize) -> usize {
    lay(items, room).len()
}

/// The rows of the Item `at`, with those that introduce and explain it.
pub fn around(items: &[Item], room: usize, at: usize) -> Range<usize> {
    let laid = lay(items, room);
    let has = |row: &Vec<Bit>| row.iter().any(|bit| bit.item == Some(at));
    let first = laid.iter().position(has).unwrap_or(0);
    let last = laid.iter().rposition(has).unwrap_or(first);
    let input = |row: &Vec<Bit>| row.iter().any(|bit| bit.item.is_some());
    let start = laid[..first].iter().rposition(input).map_or(0, |before| before + 1);
    let end = laid[last + 1..].iter().position(input).map_or(laid.len(), |next| last + 1 + next);
    // Of a long text only what is nearest.
    start.max(first.saturating_sub(4))..end.min(last + 3).max(last + 1)
}

/// Draws the form from `row`, column `column` on. `focus` is the Item with
/// the keyboard, and the text field's editor if it is one. Returns where the
/// field's caret is.
pub fn draw(canvas: &mut Canvas, row: i64, column: usize, items: &[Item], focus: Option<(usize, Option<&Editor>)>) -> Option<(i64, usize)> {
    let room = canvas.width().saturating_sub(column);
    let mut first = None;
    for (n, bits) in lay(items, room).iter().enumerate() {
        let (row, mut at) = (row + n as i64, column);
        for bit in bits {
            let focused = bit.item.is_some() && bit.item == focus.map(|(item, _)| item);
            let field = focused && items[bit.item.unwrap_or_default()].kind == ItemKind::TextField;
            if focused && first.is_none() {
                first = Some((row, at));
            }
            let style = match (focused, field) {
                (true, false) => bit.style.patch(CHOSEN),
                (true, true) => bit.style.patch(ASKS),
                _ => bit.style,
            };
            at = canvas.text(row, at, &bit.text, style);
        }
    }
    let ((item, editor), (row, column)) = (focus?, first?);
    let (item, editor) = (items.get(item)?, editor?);
    let text = shown(item, editor.text());
    let before = shown(item, &editor.text()[..editor.cursor()]).len();
    let indent = column.saturating_sub(canvas.width().saturating_sub(room));
    let laid = rows(&text, room.saturating_sub(indent + 1), Wrap::Words);
    let (down, across) = crate::cells::caret(&text, &laid, before);
    Some((row + down as i64, column + 1 + across))
}

#[cfg(test)]
mod tests {
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    use super::*;

    // Approvals and questions come compiled from schemas, so no server makes
    // a surface with a component outside the catalogue.
    #[test]
    fn a_component_outside_the_catalogue_shows_as_text() {
        let area = Rect::new(0, 0, 50, 2);
        let mut buffer = Buffer::empty(area);
        let button = Item { id: "ok".into(), kind: ItemKind::Button, text: "OK".into(), enabled: true, ..Item::default() };
        let items = [Item { id: "map".into(), kind: ItemKind::Unsupported, ..Item::default() }, button];
        assert_eq!(height(&items, 50), 2);
        draw(&mut Canvas { buffer: &mut buffer, area }, 0, 0, &items, None);
        let shown: String = buffer.content.iter().map(|cell| cell.symbol()).collect();
        assert_eq!(shown, format!("{:50}{:50}", "(map: this part can't be shown here)", "[ OK ]"));
    }
}
