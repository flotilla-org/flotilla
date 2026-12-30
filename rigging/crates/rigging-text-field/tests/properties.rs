mod common;
use std::sync::LazyLock;

use common::{context, field, shape};
use hegel::{TestCase, generators as gs};
use rigging_text::TextContext;
use rigging_text_field::{Motion, TextField, byte, utf16};

static CTX: LazyLock<TextContext> = LazyLock::new(context);

const PIECES: &[&str] = &["a", "word", " ", "\n", "é", "e\u{301}", "日本", "👩‍👩‍👧", "🇬🇧", "שלום", "مرحبا", ".", "\t"];
const MOTIONS: &[Motion] = &[
    Motion::Left,
    Motion::Right,
    Motion::WordLeft,
    Motion::WordRight,
    Motion::LineStart,
    Motion::LineEnd,
    Motion::Up,
    Motion::Down,
    Motion::TextStart,
    Motion::TextEnd,
];

fn text(tc: &TestCase, pieces: usize) -> String {
    tc.draw(gs::vecs(gs::sampled_from(PIECES)).max_size(pieces)).concat()
}

fn offset(tc: &TestCase) -> usize {
    tc.draw(gs::integers::<usize>().max_value(40))
}

/// One edit, at random. Says whether it may have made a step.
fn edit(tc: &TestCase, f: &mut TextField) {
    let motion = tc.draw(gs::sampled_from(MOTIONS));
    match tc.draw(gs::integers::<u32>().max_value(8)) {
        0 => f.type_text(&text(tc, 2), None).unwrap(),
        1 => {
            let range = offset(tc)..offset(tc);
            f.type_text(&text(tc, 2), Some(range)).unwrap();
        }
        2 => f.paste(&text(tc, 4)).unwrap(),
        3 => f.erase(&CTX, motion),
        4 => f.move_to(&CTX, motion, tc.draw(gs::booleans())),
        5 => {
            let range = tc.draw(gs::booleans()).then(|| offset(tc)..offset(tc));
            f.mark(&text(tc, 3), offset(tc)..offset(tc), offset(tc)..offset(tc), range).unwrap();
        }
        6 => drop(f.finish()),
        7 => f.select_all(),
        _ => f.point(&CTX, offset(tc) as f32 * 5.0, offset(tc) as f32 * 3.0, tc.draw(gs::booleans())),
    }
}

#[hegel::test]
fn undoing_everything_returns_to_the_start(tc: TestCase) {
    let start = text(&tc, 6);
    let mut f = field(&start, 80.0);
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(12)) {
        edit(&tc, &mut f);
        let (len, selection) = (f.text().len(), f.selection());
        assert!(selection.range().end <= len);
        assert!(f.text().is_char_boundary(selection.anchor) && f.text().is_char_boundary(selection.caret.offset));
        if let Some(marked) = f.marked() {
            assert!(!marked.range.is_empty() && marked.range.end <= len && marked.clause.end <= len);
        }
    }
    f.finish();
    let end = f.text().to_owned();
    let mut undone = 0;
    while f.undo() {
        undone += 1;
    }
    assert_eq!(f.text(), start);
    for _ in 0..undone {
        assert!(f.redo());
    }
    assert_eq!(f.text(), end);
}

#[hegel::test]
fn utf16_and_bytes_go_there_and_back(tc: TestCase) {
    let text = text(&tc, 10);
    for (at, _) in text.char_indices().chain([(text.len(), ' ')]) {
        assert_eq!(byte(&text, utf16(&text, at)), at);
        assert_eq!(utf16(&text, at), text[..at].encode_utf16().count());
    }
    for unit in 0..=text.encode_utf16().count() + 2 {
        let at = byte(&text, unit);
        assert!(text.is_char_boundary(at) && utf16(&text, at) <= unit);
    }
}

#[hegel::test]
fn right_reaches_the_end_of_any_text(tc: TestCase) {
    let mut f = field(&text(&tc, 12), 70.0);
    let steps = f.text().len() + 1;
    let (towards, away) = if f.frame(&CTX).paragraph.rtl { (Motion::Left, Motion::Right) } else { (Motion::Right, Motion::Left) };
    for _ in 0..steps {
        f.move_to(&CTX, away, false);
    }
    let first = f.selection().caret.offset;
    for _ in 0..steps {
        f.move_to(&CTX, towards, false);
    }
    let caret = f.frame(&CTX).caret;
    assert_eq!(caret.line, f.frame(&CTX).paragraph.lines.len().saturating_sub(1), "from {first}");
}

#[hegel::test]
fn answers_do_not_wait_for_a_frame(tc: TestCase) {
    let mut f = field(&text(&tc, 6), 80.0);
    for _ in 0..4 {
        edit(&tc, &mut f);
    }
    let mut fresh = field(f.text(), 80.0);
    let range = offset(&tc)..offset(&tc);
    assert_eq!(f.rect(&CTX, range.clone()), fresh.rect(&CTX, range));
    f.set_shape(shape(50.0));
    fresh.set_shape(shape(50.0));
    assert_eq!(f.offset_at(&CTX, 20.0, 30.0), fresh.offset_at(&CTX, 20.0, 30.0));
}
