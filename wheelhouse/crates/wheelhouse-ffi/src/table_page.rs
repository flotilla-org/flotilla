//! A table's first rows as part of a page, as rows or cards
//! (wheelhouse_tables::PageRow) over the C ABI.
use super::*;
use crate::acts::stands;
use crate::tables::{nonnull, table_and_grid, WheelhouseTable};
use crate::tables_provider::WheelhouseTablesProvider;
use wheelhouse_tables::{Acting, List, PageRow};

/// A row as a page shows it; a text it has nothing for is empty.
#[repr(C)]
pub struct WheelhouseTablePageRow {
    /// Its subject.
    pub kind: Text,
    pub address: Text,
    pub title: Text,
    /// Where it is, and its badges.
    pub detail: Text,
    pub time: Text,
    pub state: Text,
    /// What it is at the front for.
    pub flags: *const Text,
    pub flags_len: usize,
    /// The change requests and issues of its subject.
    pub related: *const Text,
    pub related_len: usize,
    /// What it offers, the likeliest last.
    pub buttons: *const WheelhouseTablePageButton,
    pub buttons_len: usize,
    /// WHEELHOUSE_ACTING_*: the last one run on it, and why it failed.
    pub acting: u32,
    pub reason: Text,
}

/// An act a row offers: runs says wheelhouse_table_page_press runs it, else it
/// asks for something first, as wheelhouse_table_acts has it once the row is
/// selected.
#[repr(C)]
pub struct WheelhouseTablePageButton {
    pub label: Text,
    pub runs: u32,
}

/// A table that is part of a page.
#[repr(C)]
pub struct WheelhouseTablePage {
    /// It shows cards, not rows.
    pub cards: u32,
    /// What it is called; empty for nothing.
    pub title: Text,
    /// The workspace template that shows all of it, and one row chosen; empty
    /// for the table itself and what the row is about.
    pub opens: Text,
    pub rows: *const WheelhouseTablePageRow,
    pub rows_len: usize,
    /// How many rows the table has.
    pub total: u64,
}

/// What the last wheelhouse_table_page read, in buffers used again.
#[derive(Default)]
pub(crate) struct PageView {
    texts: Vec<Text>,
    buttons: Vec<WheelhouseTablePageButton>,
    reasons: Vec<String>,
    rows: Vec<WheelhouseTablePageRow>,
}

impl PageView {
    fn fill(&mut self, rows: &[PageRow], mut acting: impl FnMut(usize, &mut String) -> u32) {
        self.texts.clear();
        self.rows.clear();
        self.texts.extend(rows.iter().flat_map(|row| row.flags.iter().chain(&row.related)).map(|text| Text::borrowed(text)));
        self.buttons.clear();
        let buttons = rows.iter().flat_map(|row| &row.buttons);
        self.buttons
            .extend(buttons.map(|button| WheelhouseTablePageButton { label: Text::borrowed(&button.label), runs: button.runs as u32 }));
        self.reasons.resize_with(self.reasons.len().max(rows.len()), String::new);
        // The vectors are whole before anything points into them.
        let (mut at, mut pressed) = (0, 0);
        for (index, row) in rows.iter().enumerate() {
            let (flags, rest) = self.texts[at..].split_at(row.flags.len());
            let related = &rest[..row.related.len()];
            at += flags.len() + related.len();
            let buttons = &self.buttons[pressed..][..row.buttons.len()];
            pressed += buttons.len();
            let reason = &mut self.reasons[index];
            reason.clear();
            let acting = acting(index, reason);
            self.rows.push(WheelhouseTablePageRow {
                kind: Text::borrowed(&row.kind),
                address: Text::borrowed(&row.address),
                title: Text::borrowed(&row.title),
                detail: Text::borrowed(&row.detail),
                time: Text::borrowed(&row.time),
                state: Text::borrowed(&row.state),
                flags: nonnull(flags),
                flags_len: flags.len(),
                related: nonnull(related),
                related_len: related.len(),
                buttons: nonnull(buttons),
                buttons_len: buttons.len(),
                acting,
                reason: Text::borrowed(reason),
            });
        }
    }
}

fn list(table: &WheelhouseTable) -> Option<&List> {
    table.table.as_list().filter(|list| list.is_page())
}

/// Whether the table's link makes it part of a page.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_is_page(table: *const WheelhouseTable) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { table.as_ref() }.is_some_and(|table| list(table).is_some()) as u32
}

/// What a page shows of a table that is part of one, in out, and returns
/// whether it is. Borrowed until the next wheelhouse_table_page on table.
/// provider (if not NULL) says what its subjects' change requests and issues
/// are. Read each frame it is shown, after wheelhouse_table_frame: an idle one
/// allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_page(
    table: *mut WheelhouseTable,
    provider: *const WheelhouseTablesProvider,
    out: *mut WheelhouseTablePage,
) -> u32 {
    // SAFETY: the caller's contract.
    let (Some((t, grid)), false) = (unsafe { table_and_grid(table) }, out.is_null()) else {
        return 0;
    };
    if list(t).is_none() {
        return 0;
    }
    // SAFETY: the caller's contract.
    let provider = unsafe { provider.as_ref() }.map(|provider| &*provider.provider);
    t.table.page(provider);
    let source = &t.table;
    t.page.fill(source.page_rows(), |index, reason| {
        let acting = source.page_acting(grid, index);
        if let Acting::Failed(why) = acting {
            reason.push_str(why);
        }
        stands(acting).0
    });
    let Some(list) = list(t) else { return 0 };
    let page = WheelhouseTablePage {
        cards: list.cards as u32,
        title: Text::borrowed(&list.title),
        opens: Text::borrowed(&list.opens),
        rows: nonnull(&t.page.rows),
        rows_len: t.page.rows.len(),
        total: t.table.total(),
    };
    // SAFETY: the caller's contract.
    unsafe { out.write(page) };
    1
}

/// Runs button button of the row whose subject has address item, where it runs
/// as it is pressed; 0, and why in error_out, when it can't.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_page_press(
    table: *mut WheelhouseTable,
    item: Text,
    button: usize,
    error_out: *mut *mut c_char,
) -> u32 {
    // SAFETY: the caller's contract.
    let pressed = unsafe {
        pure(error_out, || {
            let (t, grid) = table_and_grid(table).ok_or("no table")?;
            t.table.page_press(grid, item.borrow()?, button)
        })
    };
    pressed.is_some() as u32
}
