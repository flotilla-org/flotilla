use super::*;
use rigging_text::{Family, Rect};
use rigging_text_field::{byte, Motion, Shape, TextField, TooLong};
use std::{borrow::Cow, ops::Range};

/// Not safe to use from several threads at once.
pub struct WhTextField {
    field: TextField,
}

/// In UTF-16 code units, as systems' text input counts them. A start of
/// WHEELHOUSE_NONE is no range.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WhTextFieldRange {
    pub start: usize,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WhTextFieldShape {
    /// WH_TEXT_FAMILY_*.
    pub family: u32,
    /// In points, as is line_height; the context's scale makes them pixels.
    pub size: f32,
    /// CSS weight.
    pub weight: f32,
    pub line_height: f32,
    /// In pixels.
    pub width: f32,
    /// In pixels: how much of a selected line break shows.
    pub break_width: f32,
}

/// What a frame draws. The arrays are the field's, until it is next changed,
/// drawn or freed.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WhTextFieldFrame {
    pub layout: WhTextLayout,
    pub caret: WhTextCaret,
    /// Bytes: the selection's end that moves, and the other.
    pub caret_offset: usize,
    pub anchor_offset: usize,
    pub selection: *const Rect,
    pub selection_count: usize,
    /// Half-typed text, and the part of it being converted.
    pub marked: *const Rect,
    pub marked_count: usize,
    pub clause: *const Rect,
    pub clause_count: usize,
    /// Changes whenever the text does.
    pub revision: u64,
    pub can_undo: u32,
    pub can_redo: u32,
}

pub const WH_TEXT_FIELD_NOTHING: u32 = 0;
pub const WH_TEXT_FIELD_DONE: u32 = 1;
/// The text would pass the field's limit: none of it was put in.
pub const WH_TEXT_FIELD_TOO_LONG: u32 = 2;

/// Move the caret by motion.
pub const WH_TEXT_FIELD_MOVE: u32 = 0;
/// Erase the selection, or from the caret by motion.
pub const WH_TEXT_FIELD_ERASE: u32 = 1;
/// Type text over the selection.
pub const WH_TEXT_FIELD_TYPE: u32 = 2;
/// The same, as an undo step of its own.
pub const WH_TEXT_FIELD_PASTE: u32 = 3;
/// Put the caret at x and y.
pub const WH_TEXT_FIELD_POINT: u32 = 4;
pub const WH_TEXT_FIELD_SELECT_ALL: u32 = 5;
pub const WH_TEXT_FIELD_UNDO: u32 = 6;
pub const WH_TEXT_FIELD_REDO: u32 = 7;
/// Keep half-typed text as it stands.
pub const WH_TEXT_FIELD_FINISH: u32 = 8;

pub const WH_TEXT_FIELD_LEFT: u32 = 0;
pub const WH_TEXT_FIELD_RIGHT: u32 = 1;
pub const WH_TEXT_FIELD_WORD_LEFT: u32 = 2;
pub const WH_TEXT_FIELD_WORD_RIGHT: u32 = 3;
pub const WH_TEXT_FIELD_LINE_START: u32 = 4;
pub const WH_TEXT_FIELD_LINE_END: u32 = 5;
/// From the first line, to the start of the text.
pub const WH_TEXT_FIELD_UP: u32 = 6;
/// From the last line, to its end.
pub const WH_TEXT_FIELD_DOWN: u32 = 7;
pub const WH_TEXT_FIELD_TEXT_START: u32 = 8;
pub const WH_TEXT_FIELD_TEXT_END: u32 = 9;

/// Only what kind says is read. Text not UTF-8 has U+FFFD for what is not.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WhTextFieldEdit {
    /// WH_TEXT_FIELD_MOVE to WH_TEXT_FIELD_FINISH.
    pub kind: u32,
    /// WH_TEXT_FIELD_LEFT to WH_TEXT_FIELD_TEXT_END.
    pub motion: u32,
    /// A move or a point drags the selection with it.
    pub extend: u32,
    pub text: Text,
    pub x: f32,
    pub y: f32,
}

/// What a system's text input asks of a field whenever it likes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WhTextFieldState {
    /// The whole text's length.
    pub len: usize,
    pub selected: WhTextFieldRange,
    pub marked: WhTextFieldRange,
}

/// 0 for a NULL field, or after a panic, which leaves it as it was or part way.
unsafe fn on<T>(field: *mut WhTextField, f: impl FnOnce(&mut TextField) -> T) -> Option<T> {
    // SAFETY: the caller's contract.
    let field = unsafe { field.as_mut() }?;
    catch_unwind(AssertUnwindSafe(|| f(&mut field.field))).ok()
}

unsafe fn lossy<'a>(text: Text) -> Cow<'a, str> {
    // SAFETY: the caller's contract.
    String::from_utf8_lossy(unsafe { slice(text.data, text.len) }.unwrap_or_default())
}

fn outcome(done: Result<(), TooLong>) -> u32 {
    if done.is_ok() {
        WH_TEXT_FIELD_DONE
    } else {
        WH_TEXT_FIELD_TOO_LONG
    }
}

fn bytes(text: &str, range: WhTextFieldRange) -> Option<Range<usize>> {
    (range.start != usize::MAX).then(|| byte(text, range.start)..byte(text, range.start.saturating_add(range.len)))
}

fn units(field: &TextField, range: Range<usize>) -> WhTextFieldRange {
    let start = field.utf16(range.start);
    WhTextFieldRange { start, len: field.utf16(range.end) - start }
}

fn array<T>(items: &[T]) -> *mut T {
    if items.is_empty() {
        ptr::null_mut()
    } else {
        items.as_ptr().cast_mut()
    }
}

/// Holds at most limit bytes of text. Free it with wh_text_field_free.
#[no_mangle]
pub extern "C" fn wh_text_field_create(limit: usize) -> *mut WhTextField {
    Box::into_raw(Box::new(WhTextField { field: TextField::new(limit) }))
}

#[no_mangle]
pub unsafe extern "C" fn wh_text_field_free(field: *mut WhTextField) {
    if !field.is_null() {
        // SAFETY: a live handle from wh_text_field_create, freed once.
        drop(unsafe { Box::from_raw(field) });
    }
}

/// Half-typed text and all; valid until the field next changes.
#[no_mangle]
pub unsafe extern "C" fn wh_text_field_text(field: *const WhTextField) -> Text {
    // SAFETY: the caller's contract.
    Text::borrowed(unsafe { field.as_ref() }.map_or("", |f| f.field.text()))
}

/// Changes whenever the text does.
#[no_mangle]
pub unsafe extern "C" fn wh_text_field_revision(field: *const WhTextField) -> u64 {
    // SAFETY: the caller's contract.
    unsafe { field.as_ref() }.map_or(0, |f| f.field.revision())
}

/// Replaces everything from outside, with no undoing it. WH_TEXT_FIELD_TOO_LONG
/// if it was, and nothing changed.
#[no_mangle]
pub unsafe extern "C" fn wh_text_field_set_text(field: *mut WhTextField, text: Text) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { on(field, |f| outcome(f.set_text(&lossy(text)))) }.unwrap_or(WH_TEXT_FIELD_NOTHING)
}

/// Returns WH_TEXT_FIELD_NOTHING, _DONE or _TOO_LONG.
#[no_mangle]
pub unsafe extern "C" fn wh_text_field_edit(field: *mut WhTextField, ctx: *const WhText, edit: *const WhTextFieldEdit) -> u32 {
    // SAFETY: the caller's contract.
    let (Some(ctx), Some(edit)) = (unsafe { ctx.as_ref() }, unsafe { edit.as_ref() }) else { return WH_TEXT_FIELD_NOTHING };
    let ctx = &ctx.ctx;
    let motion = match edit.motion {
        WH_TEXT_FIELD_LEFT => Motion::Left,
        WH_TEXT_FIELD_RIGHT => Motion::Right,
        WH_TEXT_FIELD_WORD_LEFT => Motion::WordLeft,
        WH_TEXT_FIELD_WORD_RIGHT => Motion::WordRight,
        WH_TEXT_FIELD_LINE_START => Motion::LineStart,
        WH_TEXT_FIELD_LINE_END => Motion::LineEnd,
        WH_TEXT_FIELD_UP => Motion::Up,
        WH_TEXT_FIELD_DOWN => Motion::Down,
        WH_TEXT_FIELD_TEXT_START => Motion::TextStart,
        WH_TEXT_FIELD_TEXT_END => Motion::TextEnd,
        _ => return WH_TEXT_FIELD_NOTHING,
    };
    let edited = |f: &mut TextField| match edit.kind {
        WH_TEXT_FIELD_MOVE => {
            f.move_to(ctx, motion, edit.extend != 0);
            WH_TEXT_FIELD_DONE
        }
        WH_TEXT_FIELD_ERASE => {
            f.erase(ctx, motion);
            WH_TEXT_FIELD_DONE
        }
        // SAFETY: the caller's contract.
        WH_TEXT_FIELD_TYPE => outcome(f.type_text(&unsafe { lossy(edit.text) }, None)),
        // SAFETY: the caller's contract.
        WH_TEXT_FIELD_PASTE => outcome(f.paste(&unsafe { lossy(edit.text) })),
        WH_TEXT_FIELD_POINT => {
            f.point(ctx, edit.x, edit.y, edit.extend != 0);
            WH_TEXT_FIELD_DONE
        }
        WH_TEXT_FIELD_SELECT_ALL => {
            f.select_all();
            WH_TEXT_FIELD_DONE
        }
        WH_TEXT_FIELD_UNDO => f.undo() as u32,
        WH_TEXT_FIELD_REDO => f.redo() as u32,
        WH_TEXT_FIELD_FINISH => f.finish() as u32,
        _ => WH_TEXT_FIELD_NOTHING,
    };
    // SAFETY: the caller's contract.
    unsafe { on(field, edited) }.unwrap_or(WH_TEXT_FIELD_NOTHING)
}

/// Lays out again only when the text, the shape, the fonts or the scale
/// changed. Returns 0, leaving out alone, for a NULL argument.
#[no_mangle]
pub unsafe extern "C" fn wh_text_field_frame(
    field: *mut WhTextField,
    ctx: *const WhText,
    shape: *const WhTextFieldShape,
    out: *mut WhTextFieldFrame,
) -> u32 {
    // SAFETY: the caller's contract.
    let (Some(ctx), Some(shape), Some(out)) = (unsafe { ctx.as_ref() }, unsafe { shape.as_ref() }, unsafe { out.as_mut() }) else {
        return 0;
    };
    let Some(family) = Family::from_slot(shape.family) else { return 0 };
    let shape = Shape {
        family,
        size: shape.size,
        weight: shape.weight,
        line_height: shape.line_height,
        width: shape.width,
        break_width: shape.break_width,
    };
    let drawn = |f: &mut TextField| {
        f.set_shape(shape);
        let (selection, revision, can_undo, can_redo) = (f.selection(), f.revision(), f.can_undo() as u32, f.can_redo() as u32);
        let frame = f.frame(&ctx.ctx);
        let p = frame.paragraph;
        WhTextFieldFrame {
            layout: WhTextLayout {
                lines: array(&p.lines),
                line_count: p.lines.len(),
                runs: array(&p.runs),
                run_count: p.runs.len(),
                glyphs: array(&p.glyphs),
                glyph_count: p.glyphs.len(),
                clusters: array(&p.clusters),
                cluster_count: p.clusters.len(),
                boxes: ptr::null_mut(),
                box_count: 0,
                width: p.width,
                height: p.height,
                epoch: p.epoch,
                rtl: p.rtl as u32,
            },
            caret: WhTextCaret {
                x: frame.caret.x,
                y: frame.caret.y,
                height: frame.caret.height,
                line: frame.caret.line as u32,
                rtl: frame.caret.rtl as u32,
            },
            caret_offset: selection.caret.offset,
            anchor_offset: selection.anchor,
            selection: array(frame.selection),
            selection_count: frame.selection.len(),
            marked: array(frame.marked),
            marked_count: frame.marked.len(),
            clause: array(frame.clause),
            clause_count: frame.clause.len(),
            revision,
            can_undo,
            can_redo,
        }
    };
    // SAFETY: the caller's contract.
    match unsafe { on(field, drawn) } {
        Some(frame) => {
            *out = frame;
            1
        }
        None => 0,
    }
}

/// Finished text, over replace, else over the half-typed text, else over the
/// selection.
#[no_mangle]
pub unsafe extern "C" fn wh_text_field_insert(field: *mut WhTextField, text: Text, replace: WhTextFieldRange) -> u32 {
    // SAFETY: the caller's contract.
    unsafe {
        on(field, |f| {
            let replace = bytes(f.text(), replace);
            outcome(f.type_text(&lossy(text), replace))
        })
    }
    .unwrap_or(WH_TEXT_FIELD_NOTHING)
}

/// Half-typed text, over the same. selected and clause are within text; empty
/// text ends the composition.
#[no_mangle]
pub unsafe extern "C" fn wh_text_field_mark(
    field: *mut WhTextField,
    text: Text,
    selected: WhTextFieldRange,
    clause: WhTextFieldRange,
    replace: WhTextFieldRange,
) -> u32 {
    // SAFETY: the caller's contract.
    unsafe {
        on(field, |f| {
            let replace = bytes(f.text(), replace);
            let text = lossy(text);
            let selected = bytes(&text, selected).unwrap_or(text.len()..text.len());
            outcome(f.mark(&text, selected, bytes(&text, clause).unwrap_or(0..0), replace))
        })
    }
    .unwrap_or(WH_TEXT_FIELD_NOTHING)
}

#[no_mangle]
pub unsafe extern "C" fn wh_text_field_state(field: *mut WhTextField, out: *mut WhTextFieldState) -> u32 {
    // SAFETY: the caller's contract.
    let state = unsafe {
        on(field, |f| WhTextFieldState {
            len: f.utf16(f.text().len()),
            selected: units(f, f.selection().range()),
            marked: f.marked().map_or(WhTextFieldRange { start: usize::MAX, len: 0 }, |m| units(f, m.range.clone())),
        })
    };
    // SAFETY: the caller's contract.
    match (state, unsafe { out.as_mut() }) {
        (Some(state), Some(out)) => {
            *out = state;
            1
        }
        _ => 0,
    }
}

/// The text of range, cut to what there is and to whole characters, which
/// actual then says. Valid until the field next changes.
#[no_mangle]
pub unsafe extern "C" fn wh_text_field_substring(field: *mut WhTextField, range: WhTextFieldRange, actual: *mut WhTextFieldRange) -> Text {
    // SAFETY: the caller's contract.
    let found = unsafe {
        on(field, |f| {
            let range = bytes(f.text(), range).unwrap_or(0..0);
            (Text::borrowed(&f.text()[range.clone()]), units(f, range))
        })
    };
    let (text, range) = found.unwrap_or((Text::borrowed(""), WhTextFieldRange { start: 0, len: 0 }));
    // SAFETY: the caller's contract.
    if let Some(actual) = unsafe { actual.as_mut() } {
        *actual = range;
    }
    text
}

/// Where range shows, from the field's top left: its first line, and actual
/// says how much of it that is. An empty range is a caret's place.
#[no_mangle]
pub unsafe extern "C" fn wh_text_field_rect(
    field: *mut WhTextField,
    ctx: *const WhText,
    range: WhTextFieldRange,
    out: *mut Rect,
    actual: *mut WhTextFieldRange,
) -> u32 {
    // SAFETY: the caller's contract.
    let (Some(ctx), Some(out)) = (unsafe { ctx.as_ref() }, unsafe { out.as_mut() }) else { return 0 };
    let found = |f: &mut TextField| {
        let range = bytes(f.text(), range).unwrap_or(0..0);
        let (rect, shown) = f.rect(&ctx.ctx, range);
        (rect, units(f, shown))
    };
    // SAFETY: the caller's contract.
    let Some((rect, shown)) = (unsafe { on(field, found) }) else { return 0 };
    *out = rect;
    // SAFETY: the caller's contract.
    if let Some(actual) = unsafe { actual.as_mut() } {
        *actual = shown;
    }
    1
}

/// The UTF-16 offset nearest a point.
#[no_mangle]
pub unsafe extern "C" fn wh_text_field_index_at(field: *mut WhTextField, ctx: *const WhText, x: f32, y: f32) -> usize {
    // SAFETY: the caller's contract.
    let Some(ctx) = (unsafe { ctx.as_ref() }) else { return 0 };
    let found = |f: &mut TextField| {
        let at = f.offset_at(&ctx.ctx, x, y);
        f.utf16(at)
    };
    // SAFETY: the caller's contract.
    unsafe { on(field, found) }.unwrap_or(0)
}
