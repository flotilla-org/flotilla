mod common;
use std::sync::LazyLock;

use common::{context, field, shape};
use rigging_text::TextContext;
use rigging_text_field::{Motion, TextField, TooLong};

static CTX: LazyLock<TextContext> = LazyLock::new(context);

fn typed(f: &mut TextField, text: &str) {
    for c in text.chars() {
        f.type_text(c.encode_utf8(&mut [0; 4]), None).unwrap();
    }
}

fn walk(f: &mut TextField, motion: Motion) -> Vec<usize> {
    let mut at = vec![f.selection().caret.offset];
    loop {
        f.move_to(&CTX, motion, false);
        let next = f.selection().caret.offset;
        if *at.last().unwrap() == next {
            return at;
        }
        at.push(next);
    }
}

#[test]
fn backspace_takes_a_whole_character() {
    for whole in ["e\u{301}", "👩‍👩‍👧", "🇬🇧", "👍🏽", "각", "\n", "क्षि"] {
        let mut f = field(&format!("a{whole}"), 200.0);
        f.erase(&CTX, Motion::Left);
        assert_eq!(f.text(), "a", "{whole}");
        assert!(f.undo());
        f.move_to(&CTX, Motion::TextStart, false);
        f.move_to(&CTX, Motion::Right, false);
        f.erase(&CTX, Motion::Right);
        assert_eq!(f.text(), "a", "{whole}, forwards");
    }
}

#[test]
fn left_and_right_visit_every_character_of_wrapped_lines() {
    let text = "the quick brown fox\n\njumps over the lazy dog";
    let mut f = field(text, 60.0);
    assert!(f.frame(&CTX).paragraph.lines.len() > 5);
    let back = walk(&mut f, Motion::Left);
    assert_eq!(back, (0..=text.len()).rev().collect::<Vec<_>>());
    assert_eq!(walk(&mut f, Motion::Right), (0..=text.len()).collect::<Vec<_>>());
}

#[test]
fn left_and_right_go_the_way_they_look_through_hebrew() {
    let mut f = field("ab אבג cd", 400.0);
    f.move_to(&CTX, Motion::TextStart, false);
    let mut x = -1.0;
    for _ in 0..9 {
        let at = f.frame(&CTX).caret.x;
        assert!(at > x, "{at} is not right of {x}");
        x = at;
        f.move_to(&CTX, Motion::Right, false);
    }
    assert_eq!(f.selection().caret.offset, f.text().len());

    // In a Hebrew line, Left goes on.
    let mut f = field("אבג", 400.0);
    assert_eq!(walk(&mut f, Motion::Left), [6]);
    assert_eq!(walk(&mut f, Motion::Right), [6, 4, 2, 0]);
}

#[test]
fn a_selection_collapses_to_the_side_asked_for() {
    let mut f = field("one two", 400.0);
    f.move_to(&CTX, Motion::WordLeft, true);
    assert_eq!(f.selection().range(), 4..7);
    f.move_to(&CTX, Motion::Left, false);
    assert_eq!(f.selection().range(), 4..4);
    f.move_to(&CTX, Motion::LineEnd, true);
    f.move_to(&CTX, Motion::Right, false);
    assert_eq!(f.selection().range(), 7..7);
}

#[test]
fn words() {
    let mut f = field("one, two.three  four_4", 400.0);
    assert_eq!(walk(&mut f, Motion::WordLeft), [22, 16, 9, 5, 0]);
    assert_eq!(walk(&mut f, Motion::WordRight), [0, 3, 4, 8, 14, 22]);
    f.erase(&CTX, Motion::WordLeft);
    assert_eq!(f.text(), "one, two.three  ");
}

#[test]
fn up_and_down_keep_their_column_and_stop_at_the_ends() {
    let mut f = field("aaaaaaaa\na\naaaaaaaa", 400.0);
    f.move_to(&CTX, Motion::Left, false);
    f.move_to(&CTX, Motion::Up, false);
    assert_eq!(f.selection().caret.offset, 10);
    f.move_to(&CTX, Motion::Up, false);
    assert_eq!(f.selection().caret.offset, 7);
    f.move_to(&CTX, Motion::Up, false);
    assert_eq!(f.selection().caret.offset, 0);
    f.move_to(&CTX, Motion::Down, false);
    f.move_to(&CTX, Motion::Down, false);
    f.move_to(&CTX, Motion::Down, false);
    assert_eq!(f.selection().caret.offset, f.text().len());
}

#[test]
fn a_wrapped_lines_end_is_before_its_space() {
    let mut f = field("aaaa bbbb", 45.0);
    f.move_to(&CTX, Motion::TextStart, false);
    f.move_to(&CTX, Motion::LineEnd, false);
    assert_eq!(f.selection().caret.offset, 4);
    f.point(&CTX, 1000.0, 5.0, false);
    assert_eq!((f.selection().caret.offset, f.frame(&CTX).caret.line), (4, 0));
    // With no space to stop at, it stays on its line.
    let mut f = field("aaaaaaaaaaaa", 45.0);
    f.point(&CTX, 1000.0, 5.0, false);
    assert_eq!(f.frame(&CTX).caret.line, 0);
    f.move_to(&CTX, Motion::LineStart, false);
    assert_eq!(f.selection().caret.offset, 0);
}

#[test]
fn undo_takes_back_words_and_redo_returns_them() {
    let mut f = field("", 400.0);
    typed(&mut f, "one two");
    assert!(f.undo());
    assert_eq!(f.text(), "one ");
    assert!(f.undo());
    assert_eq!(f.text(), "");
    assert!(!f.undo());
    assert!(f.redo() && f.redo() && !f.redo());
    assert_eq!((f.text(), f.selection().caret.offset), ("one two", 7));
    assert!(f.undo());
    typed(&mut f, "x");
    assert!(!f.can_redo());
}

#[test]
fn moving_the_caret_ends_a_run_of_typing() {
    let mut f = field("", 400.0);
    typed(&mut f, "ab");
    f.move_to(&CTX, Motion::Left, false);
    f.move_to(&CTX, Motion::Right, false);
    typed(&mut f, "cd");
    f.undo();
    assert_eq!(f.text(), "ab");
}

#[test]
fn a_run_of_erasing_is_one_step() {
    let mut f = field("abcdef", 400.0);
    f.erase(&CTX, Motion::Left);
    f.erase(&CTX, Motion::Left);
    f.move_to(&CTX, Motion::TextStart, false);
    f.erase(&CTX, Motion::Right);
    f.erase(&CTX, Motion::Right);
    assert_eq!(f.text(), "cd");
    f.undo();
    assert_eq!(f.text(), "abcd");
    f.undo();
    assert_eq!((f.text(), f.can_undo()), ("abcdef", false));
}

#[test]
fn a_paste_and_a_replacement_are_steps_of_their_own() {
    let mut f = field("", 400.0);
    typed(&mut f, "e");
    f.type_text("é", Some(0..1)).unwrap();
    f.paste("\r\nx\ry").unwrap();
    typed(&mut f, "z");
    assert_eq!(f.text(), "é\nx\nyz");
    let undone = [(); 4].map(|()| {
        f.undo();
        f.text().to_owned()
    });
    assert_eq!(undone, ["é\nx\ny", "é", "e", ""]);
}

#[test]
fn a_composition_is_one_step_and_shows_as_it_goes() {
    let mut f = field("ab", 400.0);
    f.move_to(&CTX, Motion::Left, false);
    f.mark("に", 3..3, 0..0, None).unwrap();
    f.mark("にほ", 6..6, 0..0, None).unwrap();
    assert_eq!((f.text(), f.marked().unwrap().range.clone()), ("aにほb", 1..7));
    assert_eq!(f.selection().range(), 7..7);
    assert_eq!(f.frame(&CTX).marked.len(), 1);
    f.mark("日本", 0..6, 0..3, None).unwrap();
    assert_eq!((f.selection().range(), f.marked().unwrap().clause.clone()), (1..7, 1..4));
    f.type_text("日本", None).unwrap();
    assert_eq!(f.frame(&CTX).marked.len(), 0);
    assert_eq!((f.text(), f.marked()), ("a日本b", None));
    assert!(f.undo());
    assert_eq!((f.text(), f.selection().caret.offset, f.can_undo()), ("ab", 1, false));
    f.redo();
    assert_eq!(f.text(), "a日本b");
}

#[test]
fn a_composition_given_up_leaves_no_step() {
    let mut f = field("ab", 400.0);
    f.mark("n", 1..1, 0..0, None).unwrap();
    f.mark("", 0..0, 0..0, None).unwrap();
    assert_eq!((f.text(), f.marked(), f.can_undo()), ("ab", None, false));
}

#[test]
fn a_composition_over_a_selection_undoes_to_it() {
    let mut f = field("abc", 400.0);
    f.select_all();
    f.mark("n", 1..1, 0..0, None).unwrap();
    f.mark("ni", 2..2, 0..0, None).unwrap();
    assert!(f.finish() && !f.finish());
    assert_eq!(f.text(), "ni");
    f.undo();
    assert_eq!((f.text(), f.selection().range()), ("abc", 0..3));
}

#[test]
fn anything_else_finishes_a_composition() {
    let edits: [fn(&mut TextField); 5] = [
        |f| f.move_to(&CTX, Motion::Left, false),
        |f| f.point(&CTX, 0.0, 0.0, false),
        |f| f.paste("").unwrap(),
        |f| f.select_all(),
        // Text the system puts somewhere else.
        |f| f.type_text("x", Some(0..0)).unwrap(),
    ];
    for edit in edits {
        let mut f = field("ab ", 400.0);
        f.mark("ni", 2..2, 0..0, None).unwrap();
        edit(&mut f);
        assert_eq!(f.marked(), None);
        assert!(f.text().ends_with("ab ni"));
        while f.undo() {}
        assert_eq!(f.text(), "ab ");
    }
}

#[test]
fn text_from_outside_starts_afresh() {
    let mut f = field("", 400.0);
    typed(&mut f, "one");
    f.mark("ni", 2..2, 0..0, None).unwrap();
    f.set_text("draft").unwrap();
    assert_eq!((f.text(), f.marked(), f.can_undo(), f.selection().range()), ("draft", None, false, 5..5));
}

#[test]
fn too_long_is_refused_whole() {
    let mut f = TextField::new(8);
    f.set_text("abcdef").unwrap();
    let revision = f.revision();
    assert_eq!(f.paste("xyz"), Err(TooLong));
    assert_eq!(f.type_text("日", None), Err(TooLong));
    assert_eq!(f.set_text("123456789"), Err(TooLong));
    assert_eq!((f.text(), f.revision(), f.can_undo()), ("abcdef", revision, false));
    f.select_all();
    f.paste("12345678").unwrap();
    assert_eq!(f.text(), "12345678");
}

#[test]
fn the_system_is_told_where_text_shows() {
    let mut f = field("aaaa bbbb", 45.0);
    let (rect, shown) = f.rect(&CTX, 0..9);
    assert_eq!((rect.y, rect.height, shown), (0.0, 20.0, 0..5));
    let (caret, shown) = f.rect(&CTX, 5..5);
    assert_eq!((caret.x, caret.y, caret.width, shown), (0.0, 20.0, 0.0, 5..5));
    assert_eq!(f.offset_at(&CTX, 1.0, 25.0), 5);
    // Asked for more than there is.
    assert_eq!(f.rect(&CTX, 7..400).1, 7..9);
    // The answer is of the text as it is now, with no frame between.
    f.paste("cc").unwrap();
    let (nine, eleven) = (f.rect(&CTX, 9..9).0, f.rect(&CTX, 11..11).0);
    assert!((eleven.y, eleven.x) > (nine.y, nine.x));
}

#[test]
fn a_selected_line_break_shows() {
    let mut f = field("a\n\nb", 400.0);
    f.select_all();
    let rects = f.frame(&CTX).selection.to_vec();
    assert_eq!(rects.iter().filter(|r| r.width == 6.0).map(|r| r.line).collect::<Vec<_>>(), [0, 1]);
}

#[test]
fn lines_are_as_tall_as_asked_whatever_the_font() {
    let mut f = field("a\nשלום\n日本", 400.0);
    assert_eq!(
        f.frame(&CTX).paragraph.lines.iter().map(|l| (l.y, l.height)).collect::<Vec<_>>(),
        [(0.0, 20.0), (20.0, 20.0), (40.0, 20.0)]
    );
    f.set_shape(shape(10.0));
    assert!(f.frame(&CTX).paragraph.lines.len() > 3);
}
