//! Row Actions in C: catalogues and their availability, the row menu, the
//! Confirming prompt and the parameter form as a native renderer draws
//! them, Action Marks, and the Row Action Effects.

use std::ffi::c_void;

use binnacle_core::{
    ActionKind, ActionMark, ActionOrigin, ActionParam, Availability, Effect, FacetOpening,
    FacetSubject, Key, ParamType, ParamValue, PickSubject, Picks, RowAction,
};
use serde_json::{Value as Json, json};

use crate::{
    BINNACLE_EFFECT_ACTION_INVOKED, BINNACLE_EFFECT_ACTION_MARK_DISMISSED,
    BINNACLE_EFFECT_ACTION_RESULT, BINNACLE_EFFECT_FACET_OPENED, BINNACLE_EFFECT_OPENED,
    BINNACLE_EFFECT_OTHER, BINNACLE_EFFECT_PICK_SUBJECT, BINNACLE_EFFECT_ROW_ACTIONS_REQUESTED,
    BinnacleEffect, BinnacleGrid, BinnacleText, borrowed, flag, with_handle, write_out,
};

pub const BINNACLE_ORIGIN_SOURCE: u32 = 0;
pub const BINNACLE_ORIGIN_HOST: u32 = 1;

pub const BINNACLE_ROW_ACTION_INVOKE: u32 = 0;
pub const BINNACLE_ROW_ACTION_OPEN: u32 = 1;

pub const BINNACLE_PICKS_ONE: u32 = 0;
pub const BINNACLE_PICKS_EACH: u32 = 1;
pub const BINNACLE_PICKS_SET: u32 = 2;

pub const BINNACLE_PARAM_TEXT: u32 = 0;
pub const BINNACLE_PARAM_NUMBER: u32 = 1;
pub const BINNACLE_PARAM_BOOLEAN: u32 = 2;
pub const BINNACLE_PARAM_ENUM: u32 = 3;
pub const BINNACLE_PARAM_SUBJECT: u32 = 4;

pub const BINNACLE_AVAILABLE: u32 = 0;
pub const BINNACLE_INAPPLICABLE: u32 = 1;
pub const BINNACLE_BROKEN: u32 = 2;

pub const BINNACLE_MARK_NONE: u32 = 0;
pub const BINNACLE_MARK_PENDING: u32 = 1;
pub const BINNACLE_MARK_FAILED: u32 = 2;

/// One parameter of a Row Action's form.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BinnacleActionParam {
    pub name: BinnacleText,
    pub label: BinnacleText,
    pub param_type: u32,
    pub options: *const BinnacleText,
    pub options_len: usize,
    pub required: u32,
    pub default_text: BinnacleText,
    /// A SUBJECT's address kind, the table its picker shows (empty for the
    /// kind's root table) and the clause narrowing it (empty for none).
    pub subject_kind: BinnacleText,
    pub pick_view: BinnacleText,
    pub pick_where: BinnacleText,
}

/// One action of a catalogue. Empty help, confirm and broken texts are
/// none; key is a Unicode scalar value, 0 for none.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BinnacleRowAction {
    pub id: BinnacleText,
    pub kind: u32,
    pub label: BinnacleText,
    pub help: BinnacleText,
    pub key: u32,
    pub picks: u32,
    pub confirm: BinnacleText,
    pub destructive: u32,
    pub is_default: u32,
    pub broken: BinnacleText,
    pub params: *const BinnacleActionParam,
    pub params_len: usize,
}

/// A row's availability for the action `id`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BinnacleAvailability {
    pub id: BinnacleText,
    pub availability: u32,
    pub reason: BinnacleText,
}

/// One line of the row menu: `text` is what it reads.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BinnacleRowMenuEntry {
    pub id: BinnacleText,
    pub origin: u32,
    pub kind: u32,
    pub text: BinnacleText,
    pub key: u32,
    pub availability: u32,
    pub destructive: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BinnacleRowMenu {
    pub row: u64,
    pub entries: *const BinnacleRowMenuEntry,
    pub entries_len: usize,
    pub cursor: usize,
    pub answered: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BinnacleRowConfirm {
    pub label: BinnacleText,
    pub destructive: u32,
    pub lines: *const BinnacleText,
    pub lines_len: usize,
}

/// One field of the form: its parameter, the text in it, and why it holds
/// no value yet.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BinnacleFormField {
    pub name: BinnacleText,
    pub label: BinnacleText,
    pub param_type: u32,
    pub options: *const BinnacleText,
    pub options_len: usize,
    pub required: u32,
    pub text: BinnacleText,
    pub has_problem: u32,
    pub problem: BinnacleText,
    pub offers_picker: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BinnacleRowForm {
    pub label: BinnacleText,
    pub fields: *const BinnacleFormField,
    pub fields_len: usize,
    pub field: usize,
}

/// Fills `out` with the text of `row`'s cell in the column named `column`
/// and returns 1, or returns 0 if it has none. The text need only stay
/// valid until the call it answers returns; text that is not UTF-8 counts
/// as none. It must not call back into the same grid, nor unwind.
pub type BinnacleCellText = Option<
    unsafe extern "C" fn(
        context: *mut c_void,
        row: u64,
        column: BinnacleText,
        out: *mut BinnacleText,
    ) -> i32,
>;

/// Bytes kept for C until the next call that lists them.
#[derive(Default)]
struct Kept(Vec<Vec<u8>>);

impl Kept {
    fn keep(&mut self, text: &str) -> BinnacleText {
        let bytes = text.as_bytes().to_vec();
        let c = BinnacleText {
            data: bytes.as_ptr(),
            len: bytes.len(),
        };
        self.0.push(bytes);
        c
    }
}

/// What the last row menu, prompt, form and mark calls listed.
#[derive(Default)]
pub(crate) struct Listed {
    menu: (Kept, Vec<BinnacleRowMenuEntry>),
    confirm: (Kept, Vec<BinnacleText>),
    form: (Kept, Vec<BinnacleText>, Vec<BinnacleFormField>),
    mark: Kept,
}

/// Borrowed C text as UTF-8, `None` if it is not.
///
/// # Safety
/// A non-NULL `text.data` is valid for `text.len` reads.
unsafe fn text_in<'a>(text: BinnacleText) -> Option<&'a str> {
    // SAFETY: the caller's contract.
    std::str::from_utf8(unsafe { borrowed(text.data, text.len) }).ok()
}

/// Like [`text_in`], an empty text being none.
///
/// # Safety
/// As [`text_in`].
unsafe fn some_text(text: BinnacleText) -> Option<Option<String>> {
    // SAFETY: the caller's contract.
    let text = unsafe { text_in(text) }?;
    Some((!text.is_empty()).then(|| text.to_string()))
}

/// A C flag, `None` unless 0 or 1.
fn flag_in(v: u32) -> Option<bool> {
    (v <= 1).then_some(v == 1)
}

fn origin(tag: u32) -> Option<ActionOrigin> {
    match tag {
        BINNACLE_ORIGIN_SOURCE => Some(ActionOrigin::Source),
        BINNACLE_ORIGIN_HOST => Some(ActionOrigin::Host),
        _ => None,
    }
}

fn origin_tag(origin: ActionOrigin) -> u32 {
    match origin {
        ActionOrigin::Source => BINNACLE_ORIGIN_SOURCE,
        ActionOrigin::Host => BINNACLE_ORIGIN_HOST,
    }
}

fn param_tag(ty: &ParamType) -> u32 {
    match ty {
        ParamType::Text => BINNACLE_PARAM_TEXT,
        ParamType::Number => BINNACLE_PARAM_NUMBER,
        ParamType::Boolean => BINNACLE_PARAM_BOOLEAN,
        ParamType::Enum(_) => BINNACLE_PARAM_ENUM,
        ParamType::Subject { .. } => BINNACLE_PARAM_SUBJECT,
    }
}

fn availability_tag(availability: &Availability) -> u32 {
    match availability {
        Availability::Available => BINNACLE_AVAILABLE,
        Availability::Inapplicable { .. } => BINNACLE_INAPPLICABLE,
        Availability::Broken { .. } => BINNACLE_BROKEN,
    }
}

/// A list of C texts as strings, `None` if any is not UTF-8.
///
/// # Safety
/// A non-NULL `texts` is valid for `len` reads, each text as [`text_in`].
unsafe fn texts_in(texts: *const BinnacleText, len: usize) -> Option<Vec<String>> {
    // SAFETY: the caller's contract.
    (unsafe { borrowed(texts, len) }.iter())
        // SAFETY: the caller's contract.
        .map(|&t| unsafe { text_in(t) }.map(String::from))
        .collect()
}

impl BinnacleActionParam {
    /// # Safety
    /// Its texts and options are valid as [`texts_in`] needs.
    unsafe fn to_core(self) -> Option<ActionParam> {
        // SAFETY: the caller's contract.
        let (name, label) = unsafe { (text_in(self.name)?, text_in(self.label)?) };
        let ty = match self.param_type {
            BINNACLE_PARAM_TEXT => ParamType::Text,
            BINNACLE_PARAM_NUMBER => ParamType::Number,
            BINNACLE_PARAM_BOOLEAN => ParamType::Boolean,
            // SAFETY: the caller's contract.
            BINNACLE_PARAM_ENUM => {
                ParamType::Enum(unsafe { texts_in(self.options, self.options_len) }?)
            }
            // SAFETY: the caller's contract.
            BINNACLE_PARAM_SUBJECT => unsafe {
                ParamType::Subject {
                    kind: text_in(self.subject_kind)?.into(),
                    view: some_text(self.pick_view)?,
                    where_: some_text(self.pick_where)?,
                }
            },
            _ => return None,
        };
        let mut param = ActionParam::new(name, label, ty).required(flag_in(self.required)?);
        // SAFETY: the caller's contract.
        if let Some(default) = unsafe { some_text(self.default_text) }? {
            param = param.default_text(default);
        }
        Some(param)
    }
}

impl BinnacleRowAction {
    /// # Safety
    /// Its texts and arrays are valid for their lengths.
    unsafe fn to_core(self) -> Option<RowAction> {
        // SAFETY: the caller's contract.
        let (id, label) = unsafe { (text_in(self.id)?, text_in(self.label)?) };
        let mut action = match self.kind {
            BINNACLE_ROW_ACTION_INVOKE => RowAction::invoke(id, label),
            BINNACLE_ROW_ACTION_OPEN => RowAction::open(id, label),
            _ => return None,
        };
        action = action.picks(match self.picks {
            BINNACLE_PICKS_ONE => Picks::One,
            BINNACLE_PICKS_EACH => Picks::Each,
            BINNACLE_PICKS_SET => Picks::Set,
            _ => return None,
        });
        action = action
            .destructive(flag_in(self.destructive)?)
            .default_action(flag_in(self.is_default)?);
        if self.key != 0 {
            action = action.key(char::from_u32(self.key)?);
        }
        // SAFETY (each): the caller's contract.
        if let Some(help) = unsafe { some_text(self.help) }? {
            action = action.help(help);
        }
        if let Some(confirm) = unsafe { some_text(self.confirm) }? {
            action = action.confirm(confirm);
        }
        if let Some(broken) = unsafe { some_text(self.broken) }? {
            action = action.broken(broken);
        }
        // SAFETY: the caller's contract.
        for param in unsafe { borrowed(self.params, self.params_len) } {
            // SAFETY: the caller's contract.
            action = action.param(unsafe { param.to_core() }?);
        }
        Some(action)
    }
}

/// Sets `origin`'s catalogue (BINNACLE_ORIGIN_*): the actions its rows may
/// take. A catalogue that changes closes the form and the prompt; an open
/// row menu asks for its targets' availability again.
///
/// # Safety
/// `grid` is NULL or a live handle; a non-NULL `actions` is valid for
/// `len` reads, each with texts and arrays valid for their lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_set_row_actions(
    grid: *mut BinnacleGrid,
    origin_tag: u32,
    actions: *const BinnacleRowAction,
    len: usize,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            let origin = origin(origin_tag)?;
            let actions = (borrowed(actions, len).iter())
                // SAFETY: the caller's contract.
                .map(|a| a.to_core())
                .collect::<Option<Vec<_>>>()?;
            h.grid.set_row_actions(origin, actions);
            Some(())
        })
    }
}

/// Answers `origin`'s part of a ROW_ACTIONS_REQUESTED for `row`: each
/// action it takes with its availability (an INAPPLICABLE one with its
/// condition, a BROKEN one with why), leaving out those it doesn't take.
///
/// # Safety
/// `grid` is NULL or a live handle; a non-NULL `answers` is valid for
/// `len` reads, each with texts valid for their lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_row_actions_answered(
    grid: *mut BinnacleGrid,
    origin_tag: u32,
    row: u64,
    answers: *const BinnacleAvailability,
    len: usize,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            let origin = origin(origin_tag)?;
            let mut answered = Vec::new();
            for a in borrowed(answers, len) {
                // SAFETY: the caller's contract.
                let (id, reason) = (text_in(a.id)?.to_string(), text_in(a.reason)?.to_string());
                let availability = match a.availability {
                    BINNACLE_AVAILABLE => Availability::Available,
                    BINNACLE_INAPPLICABLE => Availability::Inapplicable { condition: reason },
                    BINNACLE_BROKEN => Availability::Broken { reason },
                    _ => return None,
                };
                answered.push((id, availability));
            }
            h.grid.row_actions_answered(origin, Key(row), answered);
            Some(())
        })
    }
}

/// The open row menu: `*open` 0 when none is, else 1 with `out` filled,
/// valid until the next binnacle_grid_row_menu or binnacle_grid_free.
///
/// # Safety
/// `grid` is NULL or a live handle; `open` and `out` are NULL or valid for
/// a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_row_menu(
    grid: *mut BinnacleGrid,
    open: *mut u32,
    out: *mut BinnacleRowMenu,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            if open.is_null() || out.is_null() {
                return None;
            }
            let (kept, entries) = &mut h.actions.menu;
            kept.0.clear();
            entries.clear();
            let snapshot = h.grid.snapshot();
            let Some(menu) = snapshot.row_menu() else {
                return write_out(open, 0);
            };
            for e in &menu.entries {
                entries.push(BinnacleRowMenuEntry {
                    id: kept.keep(&e.action.id),
                    origin: origin_tag(e.origin),
                    kind: match e.action.kind {
                        ActionKind::Invoke => BINNACLE_ROW_ACTION_INVOKE,
                        ActionKind::Open => BINNACLE_ROW_ACTION_OPEN,
                    },
                    text: kept.keep(&e.text()),
                    key: e.action.key.map_or(0, u32::from),
                    availability: availability_tag(&e.availability),
                    destructive: flag(e.action.destructive),
                });
            }
            let c = BinnacleRowMenu {
                row: menu.row.0,
                entries: entries.as_ptr(),
                entries_len: entries.len(),
                cursor: menu.cursor,
                answered: flag(menu.answered),
            };
            write_out(out, c)?;
            write_out(open, 1)
        })
    }
}

/// Runs the open row menu's entry at `index`, as a click on it does.
///
/// # Safety
/// `grid` is NULL or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_choose_row_action(
    grid: *mut BinnacleGrid,
    index: usize,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            h.grid.choose_row_action(index);
            Some(())
        })
    }
}

/// Closes the row menu, the form and the prompt.
///
/// # Safety
/// `grid` is NULL or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_close_row_menu(grid: *mut BinnacleGrid) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            h.grid.close_row_menu();
            Some(())
        })
    }
}

/// The Confirming prompt: `*open` 0 when none is asking, else 1 with
/// `out` filled, its lines the confirm template with each `{column}`
/// filled by `cell` (NULL leaves them as written), valid until the next
/// binnacle_grid_row_confirm or binnacle_grid_free.
///
/// # Safety
/// `grid` is NULL or a live handle; `open` and `out` are NULL or valid for
/// a write; `cell` is NULL or safe to call with `context` as it says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_row_confirm(
    grid: *mut BinnacleGrid,
    cell: BinnacleCellText,
    context: *mut c_void,
    open: *mut u32,
    out: *mut BinnacleRowConfirm,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            if open.is_null() || out.is_null() {
                return None;
            }
            let (kept, lines) = &mut h.actions.confirm;
            kept.0.clear();
            lines.clear();
            let snapshot = h.grid.snapshot();
            let Some(confirm) = snapshot.row_confirm() else {
                return write_out(open, 0);
            };
            let texts = confirm.lines(|row, column| {
                let cell = cell?;
                let column = BinnacleText {
                    data: column.as_ptr(),
                    len: column.len(),
                };
                let mut text = BinnacleText::default();
                // SAFETY: the caller's contract.
                if cell(context, row.0, column, &mut text) != 1 {
                    return None;
                }
                // SAFETY: the callback's contract: text is valid until it returns.
                text_in(text).map(String::from)
            });
            lines.extend(texts.iter().map(|l| kept.keep(l)));
            let c = BinnacleRowConfirm {
                label: kept.keep(&confirm.action.label),
                destructive: flag(confirm.action.destructive),
                lines: lines.as_ptr(),
                lines_len: lines.len(),
            };
            write_out(out, c)?;
            write_out(open, 1)
        })
    }
}

/// Answers the prompt: yes (1) runs the action on its targets still
/// available, once each origin has answered again; no (0) closes it.
///
/// # Safety
/// `grid` is NULL or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_confirm_row_action(
    grid: *mut BinnacleGrid,
    yes: u32,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            let yes = flag_in(yes)?;
            {
                h.grid.confirm_row_action(yes);
                Some(())
            }
        })
    }
}

/// The open parameter form: `*open` 0 when none is, else 1 with `out`
/// filled, valid until the next binnacle_grid_row_form or
/// binnacle_grid_free.
///
/// # Safety
/// `grid` is NULL or a live handle; `open` and `out` are NULL or valid for
/// a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_row_form(
    grid: *mut BinnacleGrid,
    open: *mut u32,
    out: *mut BinnacleRowForm,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            if open.is_null() || out.is_null() {
                return None;
            }
            let (kept, options, fields) = &mut h.actions.form;
            kept.0.clear();
            options.clear();
            fields.clear();
            let snapshot = h.grid.snapshot();
            let Some(form) = snapshot.row_form() else {
                return write_out(open, 0);
            };
            // Every option first, so the fields' pointers into them stay put.
            let mut spans = Vec::new();
            for param in &form.action.params {
                let start = options.len();
                if let ParamType::Enum(choices) = &param.ty {
                    options.extend(choices.iter().map(|o| kept.keep(o)));
                }
                spans.push(start..options.len());
            }
            for (i, (param, span)) in form.action.params.iter().zip(spans).enumerate() {
                let problem = form.problem(i);
                fields.push(BinnacleFormField {
                    name: kept.keep(&param.name),
                    label: kept.keep(&param.label),
                    param_type: param_tag(&param.ty),
                    options: options[span.clone()].as_ptr(),
                    options_len: span.len(),
                    required: flag(param.required),
                    text: kept.keep(form.fields.get(i).map_or("", String::as_str)),
                    has_problem: flag(problem.is_some()),
                    problem: kept.keep(problem.unwrap_or_default()),
                    offers_picker: flag(form.offers_picker(i)),
                });
            }
            let c = BinnacleRowForm {
                label: kept.keep(&form.action.label),
                fields: fields.as_ptr(),
                fields_len: fields.len(),
                field: form.field,
            };
            write_out(out, c)?;
            write_out(open, 1)
        })
    }
}

/// Sets the text of the open form's field `index`; the host holds the
/// text being typed, as with a cell edit.
///
/// # Safety
/// `grid` is NULL or a live handle; `text` is valid for its `len` reads.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_fill_param(
    grid: *mut BinnacleGrid,
    index: usize,
    text: BinnacleText,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            // SAFETY: the caller's contract.
            let text = text_in(text)?;
            {
                h.grid.fill_param(index, text);
                Some(())
            }
        })
    }
}

/// Asks for the Subject Picker for the open form's field `index`, if it
/// offers one.
///
/// # Safety
/// `grid` is NULL or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_pick_subject(grid: *mut BinnacleGrid, index: usize) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            h.grid.pick_subject(index);
            Some(())
        })
    }
}

/// Ends the pending pick with the field unchanged.
///
/// # Safety
/// `grid` is NULL or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_pick_cancelled(grid: *mut BinnacleGrid) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            h.grid.pick_cancelled();
            Some(())
        })
    }
}

/// Submits the open form once every field holds a value of its type.
///
/// # Safety
/// `grid` is NULL or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_submit_params(grid: *mut BinnacleGrid) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            h.grid.submit_params();
            Some(())
        })
    }
}

/// Sets `row`'s Action Mark (BINNACLE_MARK_*): PENDING with `text` as its
/// progress (empty for none), FAILED with `text` as its reason, or NONE.
///
/// # Safety
/// `grid` is NULL or a live handle; `text` is valid for its `len` reads.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_set_action_mark(
    grid: *mut BinnacleGrid,
    row: u64,
    mark: u32,
    text: BinnacleText,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            // SAFETY: the caller's contract.
            let text = text_in(text)?.to_string();
            let mark = match mark {
                BINNACLE_MARK_NONE => None,
                BINNACLE_MARK_PENDING => Some(ActionMark::Pending {
                    progress: (!text.is_empty()).then_some(text),
                }),
                BINNACLE_MARK_FAILED => Some(ActionMark::Failed { reason: text }),
                _ => return None,
            };
            h.grid.set_action_mark(Key(row), mark);
            Some(())
        })
    }
}

/// `row`'s Action Mark into `*mark`, with its progress or reason into
/// `*text`, valid until the next binnacle_grid_action_mark or
/// binnacle_grid_free.
///
/// # Safety
/// `grid` is NULL or a live handle; `mark` and `text` are NULL or valid
/// for a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binnacle_grid_action_mark(
    grid: *mut BinnacleGrid,
    row: u64,
    mark: *mut u32,
    text: *mut BinnacleText,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        with_handle(grid, |h| {
            if mark.is_null() || text.is_null() {
                return None;
            }
            h.actions.mark.0.clear();
            let snapshot = h.grid.snapshot();
            let (tag, said) = match snapshot.action_mark(Key(row)) {
                None => (BINNACLE_MARK_NONE, ""),
                Some(ActionMark::Pending { progress }) => (
                    BINNACLE_MARK_PENDING,
                    progress.as_deref().unwrap_or_default(),
                ),
                Some(ActionMark::Failed { reason }) => (BINNACLE_MARK_FAILED, reason.as_str()),
            };
            let said = h.actions.mark.keep(said);
            write_out(text, said)?;
            write_out(mark, tag)
        })
    }
}

/// The values an `ActionInvoked` carries, as a JSON object.
pub(crate) fn values_json(values: &[(String, ParamValue)]) -> Json {
    let values = (values.iter()).map(|(name, value)| {
        let value = match value {
            ParamValue::Text(text) => json!(text),
            ParamValue::Number(n) => json!(n),
            ParamValue::Boolean(b) => json!(b),
        };
        (name.clone(), value)
    });
    Json::Object(values.collect())
}

/// The values a JSON object gives, as `values_json` writes them; `None`
/// for anything else.
pub(crate) fn values_from_json(json: &Json) -> Option<Vec<(String, ParamValue)>> {
    let values = json.as_object()?.iter().map(|(name, value)| {
        let value = match value {
            Json::String(text) => ParamValue::Text(text.clone()),
            Json::Bool(b) => ParamValue::Boolean(*b),
            Json::Number(n) => ParamValue::Number(n.as_f64()?),
            _ => return None,
        };
        Some((name.clone(), value))
    });
    values.collect()
}

fn subject_json(subject: &Option<FacetSubject>) -> Json {
    match subject {
        None => Json::Null,
        Some(FacetSubject::Address(address)) => json!({ "address": address }),
        Some(FacetSubject::Related { resource, fields }) => json!({
            "resource": resource,
            "fields": fields.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<serde_json::Map<_, _>>(),
        }),
    }
}

fn opening_json(opening: &FacetOpening) -> Json {
    match opening {
        FacetOpening::Endpoint { recipe, fields } => json!({ "recipe": recipe, "fields": fields }),
        FacetOpening::Command(argv) => json!({ "command": argv }),
    }
}

impl BinnacleGrid {
    /// Fills `c` for a Row Action Effect, or marks it OTHER.
    pub(crate) fn action_effect(&mut self, effect: Effect, c: &mut BinnacleEffect) {
        let mut text = None;
        let mut detail = None;
        let mut keys: Option<Vec<Key>> = None;
        c.kind = match effect {
            Effect::RowActionsRequested { rows } => {
                keys = Some(rows);
                BINNACLE_EFFECT_ROW_ACTIONS_REQUESTED
            }
            Effect::ActionInvoked {
                action,
                rows,
                values,
            } => {
                text = Some(action);
                keys = Some(rows);
                detail = Some(values_json(&values));
                BINNACLE_EFFECT_ACTION_INVOKED
            }
            Effect::ActionMarkDismissed { row } => {
                c.row = row.0;
                BINNACLE_EFFECT_ACTION_MARK_DISMISSED
            }
            Effect::FacetOpened {
                subject,
                presentation,
                opening,
            } => {
                detail = Some(json!({
                    "subject": subject_json(&subject),
                    "presentation": presentation,
                    "opening": opening_json(&opening),
                }));
                BINNACLE_EFFECT_FACET_OPENED
            }
            Effect::Opened { subject } => {
                text = Some(subject);
                BINNACLE_EFFECT_OPENED
            }
            Effect::ActionResult {
                action,
                invocation,
                subject,
                result,
            } => {
                text = Some(action);
                let result: Json = serde_json::from_str(&result).unwrap_or(Json::String(result));
                detail =
                    Some(json!({ "invocation": invocation, "subject": subject, "result": result }));
                BINNACLE_EFFECT_ACTION_RESULT
            }
            Effect::PickSubject(pick) => {
                text = Some(pick.action.clone());
                detail = Some(pick_json(&pick));
                BINNACLE_EFFECT_PICK_SUBJECT
            }
            _ => BINNACLE_EFFECT_OTHER,
        };
        if let Some(text) = text {
            self.text = text;
            c.text = BinnacleText {
                data: self.text.as_ptr(),
                len: self.text.len(),
            };
        }
        if let Some(detail) = detail {
            self.detail = detail.to_string();
            c.detail = BinnacleText {
                data: self.detail.as_ptr(),
                len: self.detail.len(),
            };
        }
        if let Some(keys) = keys {
            self.move_keys.clear();
            self.move_keys.extend(keys.iter().map(|k| k.0));
            c.keys = self.move_keys.as_ptr();
            c.keys_len = self.move_keys.len();
        }
    }
}

/// A `PickSubject` as PICK_SUBJECT's detail, which
/// `binnacle_described_source_picker` reads back.
fn pick_json(pick: &PickSubject) -> Json {
    json!({
        "action": pick.action,
        "param": pick.param,
        "kind": pick.kind,
        "view": pick.view,
        "where": pick.where_,
        "subject": pick.subject,
    })
}

/// PICK_SUBJECT's detail read back; `None` if it is not one.
pub(crate) fn pick_from_json(json: &Json) -> Option<PickSubject> {
    let text = |name: &str| json.get(name)?.as_str().map(String::from);
    Some(PickSubject {
        action: text("action")?,
        param: text("param")?,
        kind: text("kind")?,
        view: text("view"),
        where_: text("where"),
        subject: text("subject"),
    })
}
