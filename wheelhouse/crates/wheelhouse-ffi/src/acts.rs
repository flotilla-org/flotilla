//! A table as a list with something to do about what is selected in it
//! (docs/core/sidebar-design/inbox.md): its tabs, and the selected row's
//! verbs as buttons and forms.
use super::*;
use crate::tables::{nonnull, table_and_grid, WheelhouseTable};
use wheelhouse_tables::{inbox, Act, Acting, Acts, Button, Ended, FieldKind, KEY_INBOX};

/// Text of several lines.
pub const WHEELHOUSE_FIELD_TEXT: u32 = 0;
pub const WHEELHOUSE_FIELD_LINE: u32 = 1;
pub const WHEELHOUSE_FIELD_NUMBER: u32 = 2;
/// One of its options.
pub const WHEELHOUSE_FIELD_CHOICE: u32 = 3;

/// Nothing was run on the selected row, or what was is done.
pub const WHEELHOUSE_ACTING_IDLE: u32 = 0;
pub const WHEELHOUSE_ACTING_PENDING: u32 = 1;
pub const WHEELHOUSE_ACTING_FAILED: u32 = 2;
/// The row left.
pub const WHEELHOUSE_ACTING_GONE: u32 = 3;

/// Something an act asks for.
#[repr(C)]
pub struct WheelhouseActField {
    pub name: Text,
    pub label: Text,
    /// WHEELHOUSE_FIELD_*.
    pub kind: u32,
    pub required: u32,
    pub default_text: Text,
    pub options: *const Text,
    pub options_len: usize,
}

/// A verb of a row, or of what it is about.
#[repr(C)]
pub struct WheelhouseAct {
    pub verb: Text,
    pub label: Text,
    pub help: Text,
    /// What to ask before it runs, if anything.
    pub confirm: Text,
    /// Why it can't run on this row; empty when it can.
    pub unavailable: Text,
    /// 1 when it destroys something.
    pub destructive: u32,
    pub fields: *const WheelhouseActField,
    pub fields_len: usize,
}

/// An act run with the text box's text, or one that asks first.
#[repr(C)]
pub struct WheelhouseActButton {
    pub label: Text,
    /// It sends the text.
    pub takes_text: u32,
    /// It can't run without text.
    pub needs_text: u32,
    /// What it runs asks first: open the form of `act`, an index into `acts`,
    /// in place of pressing it.
    pub asks: u32,
    pub act: usize,
}

/// What can be done with the selected row, borrowed from the table until the
/// next wheelhouse_table_acts on it.
#[repr(C)]
pub struct WheelhouseTableActs {
    pub acts: *const WheelhouseAct,
    pub acts_len: usize,
    /// Those that fit under one text box, the likeliest last.
    pub buttons: *const WheelhouseActButton,
    pub buttons_len: usize,
    /// 1 when an act can do more than its button, or has none.
    pub more: u32,
    /// 1 when a button takes text, which `text` asks for.
    pub has_text: u32,
    pub text: Text,
    /// WHEELHOUSE_ACTING_*: the last one run, and why it failed.
    pub acting: u32,
    pub reason: Text,
}

/// The acts as last read, in buffers used again.
#[derive(Default)]
pub(crate) struct ActViews {
    options: Vec<Text>,
    fields: Vec<WheelhouseActField>,
    acts: Vec<WheelhouseAct>,
    buttons: Vec<WheelhouseActButton>,
}

impl ActViews {
    pub(crate) fn fill(&mut self, acts: &[Act], buttons: &[Button]) {
        self.options.clear();
        self.fields.clear();
        self.acts.clear();
        self.buttons.clear();
        let fields = || acts.iter().flat_map(|act| &act.fields);
        self.options.extend(fields().flat_map(|field| &field.options).map(|option| Text::borrowed(option)));
        // The vectors are whole before anything points into them.
        let mut at = 0;
        for field in fields() {
            let options = &self.options[at..at + field.options.len()];
            at += options.len();
            self.fields.push(WheelhouseActField {
                name: Text::borrowed(&field.name),
                label: Text::borrowed(&field.label),
                kind: match field.kind {
                    FieldKind::Text => WHEELHOUSE_FIELD_TEXT,
                    FieldKind::Line => WHEELHOUSE_FIELD_LINE,
                    FieldKind::Number => WHEELHOUSE_FIELD_NUMBER,
                    FieldKind::Choice => WHEELHOUSE_FIELD_CHOICE,
                },
                required: field.required as u32,
                default_text: Text::borrowed(&field.default),
                options: nonnull(options),
                options_len: options.len(),
            });
        }
        let mut at = 0;
        for act in acts {
            let fields = &self.fields[at..at + act.fields.len()];
            at += fields.len();
            self.acts.push(WheelhouseAct {
                verb: Text::borrowed(&act.verb),
                label: Text::borrowed(&act.label),
                help: Text::borrowed(&act.help),
                confirm: Text::borrowed(&act.confirm),
                unavailable: Text::borrowed(&act.unavailable),
                destructive: act.destructive.into(),
                fields: nonnull(fields),
                fields_len: fields.len(),
            });
        }
        let buttons = buttons.iter();
        self.buttons.extend(buttons.map(|button| WheelhouseActButton {
            label: Text::borrowed(&button.label),
            takes_text: button.text.is_some() as u32,
            needs_text: button.needs_text as u32,
            asks: button.asks as u32,
            act: button.act,
        }));
    }

    pub(crate) fn acts(&self) -> &[WheelhouseAct] {
        &self.acts
    }

    /// What was filled from `from`, the last one run standing as `acting` (stands).
    fn view(&self, from: &Acts, (acting, reason): (u32, Text)) -> WheelhouseTableActs {
        WheelhouseTableActs {
            acts: nonnull(&self.acts),
            acts_len: self.acts.len(),
            buttons: nonnull(&self.buttons),
            buttons_len: self.buttons.len(),
            more: from.more as u32,
            has_text: from.text.is_some() as u32,
            text: Text::borrowed(from.text.as_deref().unwrap_or("")),
            acting,
            reason,
        }
    }
}

/// How one run stands and, for one that failed, why.
fn stands(acting: Acting<'_>) -> (u32, Text) {
    (standing(acting), Text::borrowed(if let Acting::Failed(reason) = acting { reason } else { "" }))
}

/// Whether the table is laid out as a list: its row headers are each row's
/// first line, a tab between its start and its end, and its one column its
/// second.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_is_list(table: *const WheelhouseTable) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { table.as_ref() }.is_some_and(|t| t.table.as_list().is_some()) as u32
}

/// What to say in a list that shows no rows, valid until the next call on
/// table; empty while it shows some.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_list_empty(table: *mut WheelhouseTable) -> Text {
    // SAFETY: the caller's contract.
    let message = unsafe { table_and_grid(table) }.map_or("", |(t, grid)| t.table.empty_message(grid));
    Text::borrowed(message)
}

/// The label of a list's tab, valid until wheelhouse_table_free; a NULL data
/// past the last.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_tab(table: *const WheelhouseTable, index: usize) -> Text {
    // SAFETY: the caller's contract.
    let tab = unsafe { table.as_ref() }.and_then(|t| t.table.as_list()?.tabs.get(index));
    tab.map_or(Text { data: ptr::null(), len: 0 }, |tab| Text::borrowed(&tab.label))
}

/// 1 when tab index is what the rows are filtered to.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_tab_is(table: *mut WheelhouseTable, index: usize) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { table_and_grid(table) }.is_some_and(|(t, grid)| t.table.tab(grid) == Some(index)) as u32
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_tab_set(table: *mut WheelhouseTable, index: usize) {
    // SAFETY: the caller's contract.
    if let Some((t, grid)) = unsafe { table_and_grid(table) } {
        t.table.set_tab(grid, index);
    }
}

/// What can be done with the selected row. Read each frame it is shown: an
/// idle one allocates nothing. 0, writing nothing, when no row is selected.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_acts(table: *mut WheelhouseTable, out: *mut WheelhouseTableActs) -> u32 {
    // SAFETY: the caller's contract.
    let (Some((t, grid)), false) = (unsafe { table_and_grid(table) }, out.is_null()) else {
        return 0;
    };
    if t.table.selected_row().is_none() {
        return 0;
    }
    let stands = stands(t.table.acting(grid));
    let acts = t.table.acts();
    t.acts.fill(&acts.acts, &acts.buttons);
    let acts = t.acts.view(acts, stands);
    // SAFETY: the caller's contract.
    unsafe { out.write(acts) };
    1
}

fn standing(acting: Acting<'_>) -> u32 {
    match acting {
        Acting::Idle => WHEELHOUSE_ACTING_IDLE,
        Acting::Pending => WHEELHOUSE_ACTING_PENDING,
        Acting::Failed(_) => WHEELHOUSE_ACTING_FAILED,
    }
}

/// WHEELHOUSE_ACTING_*: how the last act on the row whose subject has address
/// item stands, and in reason, unless it is NULL, why it failed.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_acting(table: *mut WheelhouseTable, item: Text, reason: *mut Text) -> u32 {
    // SAFETY: the caller's contract.
    let (Some((t, grid)), Ok(item)) = (unsafe { table_and_grid(table) }, unsafe { item.borrow() }) else {
        return WHEELHOUSE_ACTING_GONE;
    };
    let (acting, why) = t.table.acting_on(grid, item).map_or((WHEELHOUSE_ACTING_GONE, Text::borrowed("")), stands);
    // SAFETY: the caller's contract.
    if let Some(reason) = unsafe { reason.as_mut() } {
        *reason = why;
    }
    acting
}

/// Why the last act run on a row by its menu was refused.
#[repr(C)]
pub struct WheelhouseTableRefusal {
    /// The row's place in the table.
    pub position: u64,
    /// Its subject's address.
    pub address: Text,
    pub reason: Text,
}

/// The refusals that rows have to say under them into out, as many as room
/// holds, in the rows' order, valid until the next call on table. Returns how
/// many there are. Read each frame they are shown: an idle one allocates
/// nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_refusals(table: *mut WheelhouseTable, out: *mut WheelhouseTableRefusal, room: usize) -> usize {
    // SAFETY: the caller's contract.
    let Some((t, grid)) = (unsafe { table_and_grid(table) }) else { return 0 };
    let count = t.table.read_refusals(grid);
    for at in 0..if out.is_null() { 0 } else { count.min(room) } {
        let Some(refusal) = t.table.refusal(grid, at) else { return at };
        let refusal = WheelhouseTableRefusal {
            position: refusal.position,
            address: Text::borrowed(refusal.address),
            reason: Text::borrowed(refusal.why),
        };
        // SAFETY: out has space for room.
        unsafe { out.add(at).write(refusal) };
    }
    count
}

/// The person has read why the last act on the row whose subject has address
/// item was refused: its row says it no longer.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_clear_refusal(table: *mut WheelhouseTable, item: Text) {
    // SAFETY: the caller's contract.
    if let (Some((t, grid)), Ok(item)) = (unsafe { table_and_grid(table) }, unsafe { item.borrow() }) {
        t.table.clear_refusal(grid, item);
    }
}

/// Settles what window's row menus ran on the table's rows and has ended: the
/// drafts of what was done go, and a refusal whose row has left is one of h's
/// errors. Returns whether there was such a refusal. Called each frame: with
/// nothing ended it allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_settle(table: *mut WheelhouseTable, h: *mut WheelhouseCore, window: u64) -> u32 {
    // SAFETY: the caller's contract.
    let Some((t, grid)) = (unsafe { table_and_grid(table) }) else { return 0 };
    let mut told = false;
    while let Some(ended) = t.table.ended(grid, window) {
        // SAFETY: the caller's contract.
        unsafe {
            run(h, ptr::null_mut(), |h| {
                match ended {
                    Ended::Done { drafts } => drafts.iter().for_each(|draft| h.sidebar.set_draft(draft, "")),
                    Ended::Refused { subject, why } => {
                        h.sidebar.tell_refusal(EntityRef::new("", subject.kind, subject.address), why);
                        told = true;
                    }
                }
                Ok(())
            })
        };
    }
    told as u32
}

/// Runs button index of the selected row's acts with text. The row says how
/// it goes (WheelhouseTableActs' acting).
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_act_press(
    table: *mut WheelhouseTable,
    index: usize,
    text: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    // SAFETY: the caller's contract.
    let pressed = unsafe {
        pure(error_out, || {
            let (t, grid) = table_and_grid(table).ok_or("no table")?;
            t.table.press(grid, index, text.borrow()?)
        })
    };
    pressed.is_some() as u32
}

/// Runs act index of the selected row's with a text for each of its fields,
/// in order; the error says which can't be sent as it is.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_act_run(
    table: *mut WheelhouseTable,
    index: usize,
    given: *const Text,
    given_len: usize,
    error_out: *mut *mut c_char,
) -> u32 {
    // SAFETY: the caller's contract.
    let ran = unsafe {
        pure(error_out, || {
            let (t, grid) = table_and_grid(table).ok_or("no table")?;
            let given = slice(given, given_len)?.iter().map(|text| text.borrow()).collect::<Result<Vec<_>, _>>()?;
            t.table.run_act(grid, index, &given)
        })
    };
    ran.is_some() as u32
}

/// What sends a message to whom an inbox's messages go to, whatever is
/// selected in it, and in address_out where those are: as
/// wheelhouse_table_acts, borrowed until the next wheelhouse_table_message. Its
/// text says whom it is to. 0, writing nothing, for any other table, one's own
/// inbox, and while they take none.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_message(
    table: *mut WheelhouseTable,
    out: *mut WheelhouseTableActs,
    address_out: *mut Text,
) -> u32 {
    // SAFETY: the caller's contract.
    let (Some((t, _)), false) = (unsafe { table_and_grid(table) }, out.is_null() || address_out.is_null()) else {
        return 0;
    };
    let stands = stands(t.table.sending());
    let Some((address, acts)) = t.table.message() else {
        return 0;
    };
    t.message.fill(&acts.acts, &acts.buttons);
    let view = t.message.view(acts, stands);
    let address = Text::borrowed(address);
    // SAFETY: the caller's contract.
    unsafe {
        out.write(view);
        address_out.write(address);
    }
    1
}

/// Sends text by button index of wheelhouse_table_message.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_message_send(
    table: *mut WheelhouseTable,
    index: usize,
    text: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    // SAFETY: the caller's contract.
    let sent = unsafe { pure(error_out, || table_and_grid(table).ok_or("no table")?.0.table.send(index, text.borrow()?)) };
    sent.is_some() as u32
}

/// WHEELHOUSE_ACTING_*: how the last message sent stands, though its box is no
/// longer offered.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_message_sending(table: *mut WheelhouseTable) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { table_and_grid(table) }.map_or(WHEELHOUSE_ACTING_GONE, |(t, _)| standing(t.table.sending()))
}

/// A row as one line, for a summary.
#[repr(C)]
pub struct WheelhouseTableLine {
    /// Its subject's kind and address.
    pub kind: Text,
    pub address: Text,
    pub text: Text,
    /// WHEELHOUSE_ACTING_*: the last act its menu ran, and why it failed.
    pub acting: u32,
    pub reason: Text,
}

/// The table's rows from first into lines, one each, as many as room lines hold, and how
/// many rows it has in all. Returns how many lines it wrote, valid until the next call on
/// table. Read each frame it is shown: an idle one allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_lines(
    table: *mut WheelhouseTable,
    first: u64,
    lines: *mut WheelhouseTableLine,
    room: usize,
    total: *mut u64,
) -> usize {
    // SAFETY: the caller's contract.
    let (Some((t, grid)), false) = (unsafe { table_and_grid(table) }, total.is_null()) else {
        return 0;
    };
    // SAFETY: the caller's contract.
    unsafe { total.write(t.table.total()) };
    if lines.is_null() {
        return 0;
    }
    t.table.lines(first..first.saturating_add(room as u64));
    let read = t.table.lines_read();
    for (at, line) in read.iter().enumerate() {
        let (acting, reason) = stands(t.table.line_acting(grid, line));
        let line = WheelhouseTableLine {
            kind: Text::borrowed(&line.kind),
            address: Text::borrowed(&line.address),
            text: Text::borrowed(&line.text),
            acting,
            reason,
        };
        // SAFETY: lines has space for room.
        unsafe { lines.add(at).write(line) };
    }
    read.len()
}

/// 1 when an entity has an inbox: messages can be sent to it.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_has_inbox(kind: Text, id: Text) -> u32 {
    // SAFETY: the caller's contract.
    let (Ok(kind), Ok(id)) = (unsafe { kind.borrow() }, unsafe { id.borrow() }) else {
        return 0;
    };
    inbox::has_one(kind, id) as u32
}

/// Whose inbox entity's is, by address. Free it
/// with wheelhouse_string_free; NULL, with error_out set, while its tables
/// don't say.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_inbox_participant(
    h: *mut WheelhouseCore,
    entity: EntityView,
    error_out: *mut *mut c_char,
) -> *mut c_char {
    // SAFETY: the caller's contract.
    let participant = unsafe {
        run(h, error_out, |h| {
            let entity = entity.read()?;
            h.sidebar.subject_text(&entity, KEY_INBOX).ok_or_else(|| "nothing says where messages to it are sent yet".to_owned())
        })
    };
    participant.map_or(ptr::null_mut(), string)
}
