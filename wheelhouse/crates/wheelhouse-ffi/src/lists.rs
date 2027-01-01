//! Lists a person searches and picks from (wheelhouse-core's lists.rs).
use super::settings::{query_from, WheelhouseSettingQuery, WheelhouseSettings};
use super::*;
use std::{ffi::c_void, ops::Range};
use wheelhouse_core::lists::{find, Control, Declared, Here, Item, List, RowKind};

pub const WHEELHOUSE_LIST_COMMAND: u32 = 0;
pub const WHEELHOUSE_LIST_SETTING: u32 = 1;
pub const WHEELHOUSE_LIST_PROJECT: u32 = 2;
pub const WHEELHOUSE_LIST_THEME: u32 = 3;
pub const WHEELHOUSE_LIST_VIEW: u32 = 4;
pub const WHEELHOUSE_LIST_FOLDER: u32 = 5;
pub const WHEELHOUSE_LIST_FILE: u32 = 6;
/// Something to say about the rows after it, which does nothing.
pub const WHEELHOUSE_LIST_NOTICE: u32 = 7;
/// A table a server lists; its id is the link that opens it.
pub const WHEELHOUSE_LIST_TABLE: u32 = 8;

/// How a row's value is shown and changed.
pub const WHEELHOUSE_LIST_NO_CONTROL: u32 = 0;
/// Typed in place.
pub const WHEELHOUSE_LIST_TEXT: u32 = 1;
/// `along` is 1 when it is on.
pub const WHEELHOUSE_LIST_SWITCH: u32 = 2;
/// `along` is how far along its range the value is, from 0 to 1.
pub const WHEELHOUSE_LIST_SLIDER: u32 = 3;
/// The host supplies the value, under the name `host`.
pub const WHEELHOUSE_LIST_FROM_HOST: u32 = 4;
/// The host supplies the action, under the name `host`.
pub const WHEELHOUSE_LIST_HOST_ACTION: u32 = 5;

/// What a setting's row can do about this device differing: nothing, get a
/// value of its own here, or go back to the same as everywhere.
pub const WHEELHOUSE_LIST_HERE_NOTHING: u32 = 0;
pub const WHEELHOUSE_LIST_HERE_CAN_DIFFER: u32 = 1;
pub const WHEELHOUSE_LIST_HERE_DIFFERS: u32 = 2;

/// A command, project, theme, View, folder or file to list.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseListItem {
    /// Whose it is, as the host names it.
    pub owner: u64,
    pub id: Text,
    pub label: Text,
    /// Its description.
    pub about: Text,
}

/// A row, whose texts live until the list is started again.
#[repr(C)]
pub struct WheelhouseListRow {
    /// The same for as long as the row stands for the same thing; never 0.
    pub key: u64,
    /// WHEELHOUSE_LIST_COMMAND to _TABLE.
    pub kind: u32,
    /// WHEELHOUSE_LIST_NO_CONTROL to _HOST_ACTION.
    pub control: u32,
    pub owner: u64,
    pub id: Text,
    pub label: Text,
    pub about: Text,
    /// Its value as shown.
    pub value: Text,
    /// What an editor of the value starts with.
    pub typed: Text,
    pub host: Text,
    /// Where its value comes from: "Only on this device", "You", "From the theme", "Default".
    pub from: Text,
    /// WHEELHOUSE_LIST_HERE_NOTHING to _DIFFERS.
    pub here: u32,
    pub along: f32,
    pub depth: u32,
    /// A folder whose contents are listed under it.
    pub open: u32,
    /// It has a saved value, which can go back to the default.
    pub reverts: u32,
    /// A default declared in C code.
    pub declared: u32,
    /// Its value reads as code, not prose.
    pub code: u32,
}

/// The rows selected, `first` up to `end`, and the one the keys move from.
#[repr(C)]
pub struct WheelhouseListSelection {
    pub first: usize,
    pub end: usize,
    pub cursor: usize,
}

/// Finds what is saved of the setting `name` for the owner being listed: it
/// fills in everything but the name. What it points to must live as long as
/// the call that asked.
pub type WheelhouseListSaved = extern "C" fn(host: *mut c_void, name: Text, query: *mut WheelhouseSettingQuery);

pub struct WheelhouseList(pub(crate) List);

unsafe fn text<'a>(text: Text) -> &'a str {
    text.borrow().unwrap_or("\u{fffd}")
}

unsafe fn item<'a>(item: &WheelhouseListItem) -> Item<'a> {
    Item { owner: item.owner, id: text(item.id), label: text(item.label), about: text(item.about) }
}

/// An empty list, with nothing selected. Free it with wheelhouse_list_free.
#[no_mangle]
pub extern "C" fn wheelhouse_list_new() -> *mut WheelhouseList {
    Box::into_raw(Box::new(WheelhouseList(List::default())))
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_free(h: *mut WheelhouseList) {
    if !h.is_null() {
        drop(Box::from_raw(h));
    }
}

/// Starts the list again for `query`, to be filled by the calls below in the
/// order its rows go. Only what the query matches is listed. The selection
/// stays on its row, unless the query is another one. Call it only when what
/// the list shows may have changed.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_begin(h: *mut WheelhouseList, query: Text) {
    (*h).0.begin(text(query));
}

/// Adds a command, which `tags` and the names of its key bindings find too.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_command(
    h: *mut WheelhouseList,
    command: *const WheelhouseListItem,
    tags: Text,
    bindings: *const Text,
    count: usize,
) {
    let bindings = slice(bindings, count).unwrap_or_default();
    (*h).0.command(item(&*command), text(tags), bindings.iter().map(|binding| text(*binding)));
}

/// Adds a WHEELHOUSE_LIST_PROJECT, _THEME or _VIEW.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_item(h: *mut WheelhouseList, kind: u32, add: *const WheelhouseListItem) {
    let kind = match kind {
        WHEELHOUSE_LIST_PROJECT => RowKind::Project,
        WHEELHOUSE_LIST_THEME => RowKind::Theme,
        WHEELHOUSE_LIST_VIEW => RowKind::View,
        WHEELHOUSE_LIST_NOTICE => RowKind::Notice,
        _ => return,
    };
    (*h).0.item(kind, item(&*add));
}

/// Adds a WHEELHOUSE_LIST_FOLDER or _FILE that `needle` matches, which is the
/// query without the path of the folder it is in. Returns 1 for an open
/// folder: what is in it goes next, one deeper.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_file(
    h: *mut WheelhouseList,
    kind: u32,
    add: *const WheelhouseListItem,
    needle: Text,
    depth: u32,
) -> u32 {
    (*h).0.file(kind == WHEELHOUSE_LIST_FOLDER, item(&*add), text(needle), depth) as u32
}

/// Adds the settings of `scope` that are shown, for `owner`, with what the
/// person changed from `settings`.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_settings(
    h: *mut WheelhouseList,
    settings: *const WheelhouseSettings,
    scope: Text,
    owner: u64,
    saved: WheelhouseListSaved,
    host: *mut c_void,
) {
    (*h).0.settings(text(scope), owner, |name| {
        let mut query = WheelhouseSettingQuery::named(Text::borrowed(name));
        saved(host, query.name, &mut query);
        (*settings).settings.with_you(&query_from(&query))
    });
}

/// Adds an amount declared in C code, as a setting. `range` is its least and
/// greatest, or NULL.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_declared(
    h: *mut WheelhouseList,
    settings: *const WheelhouseSettings,
    add: *const WheelhouseListItem,
    default: f32,
    range: *const f32,
    saved: *const WheelhouseSettingQuery,
) {
    let range = (!range.is_null()).then(|| (*range, *range.add(1)));
    (*h).0.declared(item(&*add), Declared { default, range }, &(*settings).settings.with_you(&query_from(&*saved)));
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_count(h: *const WheelhouseList) -> usize {
    (*h).0.rows().len()
}

/// Reads the row at `index`. Returns 0 past the last.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_row(h: *const WheelhouseList, index: usize, out: *mut WheelhouseListRow) -> u32 {
    let list = &(*h).0;
    let Some(row) = list.rows().get(index) else { return 0 };
    let text = |range: &Range<usize>| Text::borrowed(list.text(range));
    let (control, along, host) = match row.control {
        Control::None => (WHEELHOUSE_LIST_NO_CONTROL, 0.0, ""),
        Control::Text => (WHEELHOUSE_LIST_TEXT, 0.0, ""),
        Control::Switch(on) => (WHEELHOUSE_LIST_SWITCH, on as u8 as f32, ""),
        Control::Slider(along) => (WHEELHOUSE_LIST_SLIDER, along, ""),
        Control::FromHost(name) => (WHEELHOUSE_LIST_FROM_HOST, 0.0, name),
        Control::HostAction(name) => (WHEELHOUSE_LIST_HOST_ACTION, 0.0, name),
    };
    *out = WheelhouseListRow {
        key: row.key,
        kind: match row.kind {
            RowKind::Command => WHEELHOUSE_LIST_COMMAND,
            RowKind::Setting => WHEELHOUSE_LIST_SETTING,
            RowKind::Project => WHEELHOUSE_LIST_PROJECT,
            RowKind::Theme => WHEELHOUSE_LIST_THEME,
            RowKind::View => WHEELHOUSE_LIST_VIEW,
            RowKind::Folder => WHEELHOUSE_LIST_FOLDER,
            RowKind::File => WHEELHOUSE_LIST_FILE,
            RowKind::Notice => WHEELHOUSE_LIST_NOTICE,
            RowKind::Table => WHEELHOUSE_LIST_TABLE,
        },
        control,
        owner: row.owner,
        id: text(&row.id),
        label: text(&row.label),
        about: text(&row.about),
        value: text(&row.value),
        typed: text(&row.typed),
        host: Text::borrowed(host),
        from: Text::borrowed(row.from),
        here: match row.here {
            Here::Nothing => WHEELHOUSE_LIST_HERE_NOTHING,
            Here::CanDiffer => WHEELHOUSE_LIST_HERE_CAN_DIFFER,
            Here::Differs => WHEELHOUSE_LIST_HERE_DIFFERS,
        },
        along,
        depth: row.depth,
        open: row.open as u32,
        reverts: row.reverts as u32,
        declared: row.declared as u32,
        code: row.code as u32,
    };
    1
}

/// Opens or closes a folder, by its row's key, from the next time the list
/// is started.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_set_open(h: *mut WheelhouseList, key: u64, open: u32) {
    (*h).0.set_open(key, open != 0);
}

/// Returns 0 when nothing is selected.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_selected(h: *const WheelhouseList, out: *mut WheelhouseListSelection) -> u32 {
    let Some((rows, cursor)) = (*h).0.selected() else { return 0 };
    *out = WheelhouseListSelection { first: rows.start, end: rows.end, cursor };
    1
}

/// The row Return takes: the selected one, or the first when none is. 0 when
/// there is none, or several are selected.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_chosen(h: *const WheelhouseList, out: *mut usize) -> u32 {
    let Some(row) = (*h).0.chosen() else { return 0 };
    *out = row;
    1
}

/// Selects the row at `index`, or none past the last; with `extend`, every
/// row up to it from where the selection began.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_select(h: *mut WheelhouseList, index: usize, extend: u32) {
    (*h).0.select(Some(index), extend != 0);
}

/// Moves the selection by rows, round from either end through none selected.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_step(h: *mut WheelhouseList, rows: i64, extend: u32) {
    (*h).0.step(rows, extend != 0);
}

/// Moves the selection by rows, stopping at either end.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_page(h: *mut WheelhouseList, rows: i64, extend: u32) {
    (*h).0.page(rows, extend != 0);
}

/// What the row's switch or slider saves when moved to `along`, until it is
/// next asked. Returns 0 for a row with neither.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_moved(h: *mut WheelhouseList, index: usize, along: f32, out: *mut Text) -> u32 {
    let Some(written) = (*h).0.moved(index, along) else { return 0 };
    *out = Text::borrowed(written);
    1
}

/// What typing `typed` in the row saves: `typed`, or one of `themes` for a
/// theme. Returns 0 when it saves nothing yet, or, when `finished`, at all.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_typed(
    h: *const WheelhouseList,
    index: usize,
    typed: Text,
    finished: u32,
    themes: *const Text,
    count: usize,
    out: *mut Text,
) -> u32 {
    let themes = slice(themes, count).unwrap_or_default();
    let saves = (*h).0.typed(index, text(typed), finished != 0, themes.iter().map(|theme| text(*theme)));
    let Some(saves) = saves else { return 0 };
    *out = Text::borrowed(saves);
    1
}

/// Where the words of `query` are in `within`, as byte ranges, two numbers
/// each. Writes at most `capacity` of them, and returns how many it wrote.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_list_find(query: Text, within: Text, out: *mut u64, capacity: usize) -> usize {
    let places = find(text(query), text(within));
    let count = places.len().min(capacity);
    for (n, place) in places.iter().take(count).enumerate() {
        *out.add(2 * n) = place.start as u64;
        *out.add(2 * n + 1) = place.end as u64;
    }
    count
}
