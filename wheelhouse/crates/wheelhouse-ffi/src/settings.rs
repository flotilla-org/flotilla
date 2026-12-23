//! Settings (wheelhouse-core's settings.rs) as typed values.
use super::*;
use wheelhouse_core::settings::{schemas, Level, Query, Settings, Value, Want, LEVELS};

/// Where a setting's value comes from, most specific first: the first level
/// with one wins.
pub const WHEELHOUSE_SETTING_VIEW: u32 = 0;
pub const WHEELHOUSE_SETTING_PANEL: u32 = 1;
pub const WHEELHOUSE_SETTING_WORKSPACE: u32 = 2;
pub const WHEELHOUSE_SETTING_WINDOW: u32 = 3;
pub const WHEELHOUSE_SETTING_USER: u32 = 4;
pub const WHEELHOUSE_SETTING_PROJECT: u32 = 5;
pub const WHEELHOUSE_SETTING_LEVELS: usize = 6;
const _: () = assert!(LEVELS.len() == WHEELHOUSE_SETTING_LEVELS && Level::Project as u32 == WHEELHOUSE_SETTING_PROJECT);

/// The type a setting is read as.
pub const WHEELHOUSE_SETTING_SWITCH: u32 = 0;
pub const WHEELHOUSE_SETTING_COUNT: u32 = 1;
pub const WHEELHOUSE_SETTING_AMOUNT: u32 = 2;
pub const WHEELHOUSE_SETTING_TEXT: u32 = 3;

/// A setting to read, and what each level has saved for it.
#[repr(C)]
pub struct WheelhouseSettingQuery {
    pub name: Text,
    /// The View's kind.
    pub kind: Text,
    /// The user's `look`, as saved.
    pub look: Text,
    /// By WHEELHOUSE_SETTING_VIEW to _PROJECT; empty where a level has none.
    pub saved: [Text; WHEELHOUSE_SETTING_LEVELS],
    /// The levels that take part, a bit each (1 << WHEELHOUSE_SETTING_VIEW).
    pub levels: u32,
    /// Only the first level taking part counts, unless the setting is one a
    /// View inherits: what an editor of that level's settings shows.
    pub own: u32,
    /// The default of an amount declared in code, or NULL.
    pub declared: *const f32,
}

/// A setting's value, in the field of the type it was read as.
#[repr(C)]
pub struct WheelhouseSettingValue {
    pub on: u32,
    pub count: u64,
    pub amount: f32,
    /// As saved, or a default, which lives as long as the library.
    pub text: Text,
    /// Set the first time a saved value can't be read, when `value` is the
    /// default instead: what to tell the user. It lives until the next read.
    pub message: Text,
}

pub struct WheelhouseSettings(Settings);

/// Reads settings, and remembers which saved values it has said it can't
/// read. Free it with wheelhouse_settings_free.
#[no_mangle]
pub extern "C" fn wheelhouse_settings_new() -> *mut WheelhouseSettings {
    Box::into_raw(Box::new(WheelhouseSettings(Settings::default())))
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_settings_free(h: *mut WheelhouseSettings) {
    if !h.is_null() {
        drop(Box::from_raw(h));
    }
}

/// What `query` asks, read as text.
pub(crate) unsafe fn query_from<'a>(query: &WheelhouseSettingQuery) -> Query<'a> {
    // Bytes that aren't text are still a value, though no number.
    let text = |text: Text| text.borrow().unwrap_or("\u{fffd}");
    let mut levels = [None; LEVELS.len()];
    for (n, saved) in query.saved.iter().enumerate() {
        levels[n] = (query.levels & (1 << n) != 0).then(|| text(*saved));
    }
    Query {
        name: text(query.name),
        want: Want::Text,
        kind: text(query.kind),
        look: text(query.look),
        levels,
        own: query.own != 0,
        declared: query.declared.as_ref().copied(),
    }
}

impl WheelhouseSettingQuery {
    pub(crate) fn named(name: Text) -> Self {
        let none = Text::borrowed("");
        let saved = [none; WHEELHOUSE_SETTING_LEVELS];
        Self { name, kind: none, look: none, saved, levels: 0, own: 0, declared: std::ptr::null() }
    }
}

/// Reads a setting as `want`, a WHEELHOUSE_SETTING_SWITCH to _TEXT. Returns
/// 0, with `out` zeroed, when the setting isn't of that type; a count may be
/// read as an amount, and any as text.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_setting_read(
    h: *mut WheelhouseSettings,
    query: *const WheelhouseSettingQuery,
    want: u32,
    out: *mut WheelhouseSettingValue,
) -> u32 {
    let nothing = Text::borrowed("");
    *out = WheelhouseSettingValue { on: 0, count: 0, amount: 0.0, text: nothing, message: nothing };
    let query = &*query;
    let want = match want {
        WHEELHOUSE_SETTING_SWITCH => Want::Switch,
        WHEELHOUSE_SETTING_COUNT => Want::Count,
        WHEELHOUSE_SETTING_AMOUNT => Want::Amount,
        WHEELHOUSE_SETTING_TEXT => Want::Text,
        _ => return 0,
    };
    let asked = Query { want, ..query_from(query) };
    let Ok(reading) = (*h).0.read(&asked) else { return 0 };
    let out = &mut *out;
    match reading.value {
        Value::Switch(on) => out.on = on as u32,
        Value::Count(count) => out.count = count,
        Value::Amount(amount) => out.amount = amount,
        Value::Text(text) => out.text = reading.level.map_or(Text::borrowed(text), |level| query.saved[level as usize]),
    }
    if let Some(message) = reading.message {
        out.message = Text::borrowed(message);
    }
    1
}

/// The settings' schemas, as metadesk: each scope's name and text, which
/// live as long as the library. Returns 0 past the last.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_setting_schema(index: usize, name: *mut Text, schema: *mut Text) -> u32 {
    let Some((scope, text)) = schemas().get(index) else { return 0 };
    *name = Text::borrowed(scope);
    *schema = Text::borrowed(text);
    1
}
