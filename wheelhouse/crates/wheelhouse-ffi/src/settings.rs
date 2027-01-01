//! Settings (wheelhouse-core's settings.rs) as typed values.
use super::*;
use std::ffi::c_void;
use wheelhouse_core::settings::shortcuts::{Chord, Platform};
use wheelhouse_core::settings::theme::{tint, Background, Fill, Part as ThemePart, Resolved, Seen, Sidebar};
use wheelhouse_core::settings::{
    footer, from_welcome_background, is_path, part_of, Change, Keep, Level, NotOfItsType, Old, Part, Query, Settings, ThemeName, Value,
    Want, LEVELS,
};

/// Where a setting's value comes from, most specific first: the first level
/// with one wins.
pub const WHEELHOUSE_SETTING_VIEW: u32 = 0;
pub const WHEELHOUSE_SETTING_PANEL: u32 = 1;
pub const WHEELHOUSE_SETTING_WORKSPACE: u32 = 2;
pub const WHEELHOUSE_SETTING_WINDOW: u32 = 3;
/// This device, for all the person's windows.
pub const WHEELHOUSE_SETTING_DEVICE: u32 = 4;
/// What the person changed, which WheelhouseSettings holds: `saved` has
/// nothing of theirs.
pub const WHEELHOUSE_SETTING_YOU: u32 = 5;
pub const WHEELHOUSE_SETTING_PROJECT: u32 = 6;
pub const WHEELHOUSE_SETTING_LEVELS: usize = 7;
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
    /// As saved, which for the person's own lives until it changes; or a
    /// default, which lives as long as the library.
    pub text: Text,
    /// Set the first time a saved value can't be read, when `value` is the
    /// default instead: what to tell the user. It lives until the next read.
    pub message: Text,
}

pub struct WheelhouseSettings {
    pub(crate) settings: Settings,
    report: String,
    keep: Vec<Keep>,
}

impl WheelhouseSettings {
    fn kept(&mut self, change: impl FnOnce(&mut Settings) -> Result<Vec<Keep>, NotOfItsType>) -> u32 {
        let kept = change(&mut self.settings);
        let changed = kept.is_ok();
        self.keep = kept.unwrap_or_default();
        changed as u32
    }
}

/// Reads settings, holds "You" (what a person changed, the same on every
/// device), and remembers which saved values it has said it can't read. Free
/// it with wheelhouse_settings_free.
#[no_mangle]
pub extern "C" fn wheelhouse_settings_new() -> *mut WheelhouseSettings {
    let platform = if cfg!(target_os = "macos") { Platform::Mac } else { Platform::Other };
    Box::into_raw(Box::new(WheelhouseSettings { settings: Settings::new(platform), report: String::new(), keep: vec![] }))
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
        shape: None,
        levels,
        own: query.own != 0,
        declared: query.declared.as_ref().copied(),
    }
}

impl WheelhouseSettingQuery {
    pub(crate) fn named(name: Text) -> Self {
        let none = Text::borrowed("");
        let saved = [none; WHEELHOUSE_SETTING_LEVELS];
        Self { name, kind: none, saved, levels: 0, own: 0, declared: std::ptr::null() }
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
    let Ok(reading) = (*h).settings.read(&asked) else { return 0 };
    let out = &mut *out;
    match reading.value {
        Value::Switch(on) => out.on = on as u32,
        Value::Count(count) => out.count = count,
        Value::Amount(amount) => out.amount = amount,
        Value::Text(text) => {
            out.text = match reading.level {
                None | Some(Level::You) => Text::borrowed(text),
                Some(level) => query.saved[level as usize],
            }
        }
    }
    if let Some(message) = reading.message {
        out.message = Text::borrowed(message);
    }
    1
}

/// Whether `name` in `scope` holds a path.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_setting_is_path(scope: Text, name: Text) -> u32 {
    match (scope.borrow(), name.borrow()) {
        (Ok(scope), Ok(name)) => is_path(scope, name) as u32,
        _ => 0,
    }
}

/// Whether the user's setting `name` is this device's alone, not the person's.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_setting_is_devices(name: Text) -> u32 {
    name.borrow().is_ok_and(|name| part_of(name) == Part::Device) as u32
}

/// What the person changed `name` to, or empty. It lives until it changes.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_setting_yours(h: *const WheelhouseSettings, name: Text) -> Text {
    Text::borrowed(name.borrow().ok().and_then(|name| (*h).settings.you().get(name)).unwrap_or(""))
}

/// Changes to a setting: to a value, where an empty one is what it has
/// without; the same, as part of the change before it (a drag, or typing);
/// taking the last one back; and having a value of its own on this device,
/// or the same as everywhere.
pub const WHEELHOUSE_CHANGE_TO: u32 = 0;
pub const WHEELHOUSE_CHANGE_ALONG: u32 = 1;
pub const WHEELHOUSE_CHANGE_UNDO: u32 = 2;
pub const WHEELHOUSE_CHANGE_ONLY_HERE: u32 = 3;
pub const WHEELHOUSE_CHANGE_EVERYWHERE: u32 = 4;

/// Changes a setting: the user's by its name, the project's as
/// `project.<name>`, or a theme color as `theme_color <tags>`. `host` is what
/// the host holds for it now. Returns 0, and nothing changes, for a value that
/// isn't of the setting's type; else the host saves what
/// wheelhouse_setting_keep gives.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_setting_change(h: *mut WheelhouseSettings, key: Text, change: u32, value: Text, host: Text) -> u32 {
    let h = &mut *h;
    h.keep.clear();
    let (Ok(key), Ok(value), Ok(host)) = (key.borrow(), value.borrow(), host.borrow()) else { return 0 };
    let change = match change {
        WHEELHOUSE_CHANGE_TO => Change::To(value),
        WHEELHOUSE_CHANGE_ALONG => Change::Along(value),
        WHEELHOUSE_CHANGE_UNDO => Change::Undo,
        WHEELHOUSE_CHANGE_ONLY_HERE => Change::OnlyHere,
        WHEELHOUSE_CHANGE_EVERYWHERE => Change::Everywhere,
        _ => return 0,
    };
    h.kept(|settings| settings.change(key, change, host))
}

/// Chooses the theme `name`, just saved from what is seen: what the person
/// changed that is now in it is no longer theirs, and one
/// WHEELHOUSE_CHANGE_UNDO of `theme` takes back both. Returns 0, and nothing
/// changes, where there is no such theme; else the host saves what
/// wheelhouse_setting_keep gives.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_setting_choose_saved_theme(
    h: *mut WheelhouseSettings,
    held: WheelhouseSettingsHeld,
    host: *mut c_void,
    name: Text,
) -> u32 {
    let held = |key: &str| unsafe { held(host, Text::borrowed(key)).borrow().unwrap_or("") };
    (*h).kept(|settings| settings.choose_saved(name.borrow().unwrap_or(""), held))
}

/// The `index`th thing the host saves after the last change: `value`, empty
/// for none, as what it holds itself for `key`, this device's own value or the
/// project's. Returns 0 past the last. Both live until the next change.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_setting_keep(h: *const WheelhouseSettings, index: usize, key: *mut Text, value: *mut Text) -> u32 {
    let h = &*h;
    let Some(keep) = h.keep.get(index) else { return 0 };
    (*key, *value) = (Text::borrowed(&keep.key), Text::borrowed(&keep.value));
    1
}

/// The setting that keeps the commands at the sidebar's foot.
#[no_mangle]
pub extern "C" fn wheelhouse_footer_setting() -> Text {
    Text::borrowed(footer::SETTING)
}

unsafe fn command_out(command: Option<&'static str>, out: *mut Text) -> u32 {
    let Some(command) = command else { return 0 };
    *out = Text::borrowed(command);
    1
}

/// The command at `index` of those a footer can hold. Returns 0 past the last.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_footer_offers(index: usize, out: *mut Text) -> u32 {
    command_out(footer::commands().nth(index), out)
}

/// The command at `index` of those a footer `saved` as this shows. Returns 0
/// past the last.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_footer_command(saved: Text, index: usize, out: *mut Text) -> u32 {
    command_out(footer::shown(saved.borrow().unwrap_or("")).nth(index), out)
}

/// `saved` with `command` at `to` of those shown, at the end where that is
/// past them, or with -1 without it. It lives until the next call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_footer_put(h: *mut WheelhouseSettings, saved: Text, command: Text, to: i64) -> Text {
    let h = &mut *h;
    h.report = footer::put(saved.borrow().unwrap_or(""), command.borrow().unwrap_or(""), usize::try_from(to).ok());
    Text::borrowed(&h.report)
}

/// Moves whenever what the person changed does.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_you_generation(h: *const WheelhouseSettings) -> u64 {
    (*h).settings.you().generation()
}

/// What isn't text in it, the core reads as a mistake.
unsafe fn file_text(text: *const Text) -> Option<String> {
    text.as_ref().map(|text| String::from_utf8_lossy(slice(text.data, text.len).unwrap_or_default()).into_owned())
}

/// Starts from what the person's file holds: `text`, or NULL where there is
/// no file.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_you_load(h: *mut WheelhouseSettings, text: *const Text) {
    (*h).settings.you_mut().load(file_text(text).as_deref());
}

/// What is wrong in the file, by line, naming it `file`; or empty. It lives
/// until the next call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_you_report(h: *mut WheelhouseSettings, file: Text) -> Text {
    let h = &mut *h;
    h.report = h.settings.you().report(file.borrow().unwrap_or("")).unwrap_or_default();
    Text::borrowed(&h.report)
}

/// Whether there is anything to write to the file.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_you_unsaved(h: *const WheelhouseSettings) -> u32 {
    (*h).settings.you().unsaved() as u32
}

/// What to write to the file, given what it holds now (NULL where there is
/// none): returns 0 for nothing, and for a file with a mistake in it. Free
/// `out` with wheelhouse_bytes_free, and say so with wheelhouse_you_saved
/// once it is written.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_you_save(h: *mut WheelhouseSettings, now: *const Text, out: *mut Bytes) -> u32 {
    let Some(text) = (*h).settings.you_mut().save(file_text(now).as_deref()) else { return 0 };
    write_bytes(out, text.into_bytes()).is_ok() as u32
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_you_saved(h: *mut WheelhouseSettings, text: Text) {
    if let Ok(text) = text.borrow() {
        (*h).settings.you_mut().saved(text);
    }
}

/// A theme color the person changed: its tags, and its value as 0xrrggbbaa.
/// Returns 0 past the last.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_you_color(h: *const WheelhouseSettings, index: usize, tags: *mut Text, value: *mut u32) -> u32 {
    let Some((name, color)) = (*h).settings.you().colors().get(index) else { return 0 };
    (*tags, *value) = (Text::borrowed(name), *color);
    1
}

/// The modifiers held with a shortcut's key.
pub const WHEELHOUSE_MODIFIER_CTRL: u32 = 1;
pub const WHEELHOUSE_MODIFIER_SHIFT: u32 = 2;
pub const WHEELHOUSE_MODIFIER_ALT: u32 = 4;
pub const WHEELHOUSE_MODIFIER_SUPER: u32 = 8;

/// A command and the keys that run it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseShortcut {
    pub command: Text,
    /// The key's name, such as `page_up`.
    pub key: Text,
    pub modifiers: u32,
}

/// The shortcut at `index`: where two commands have the same keys, the first
/// has them. Returns 0 past the last. Its texts live until one changes.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_shortcut(h: *const WheelhouseSettings, index: usize, out: *mut WheelhouseShortcut) -> u32 {
    let Some(shortcut) = (*h).settings.you().shortcuts().get(index) else { return 0 };
    let (key, modifiers) = (Text::borrowed(shortcut.chord.key), shortcut.chord.modifiers.into());
    *out = WheelhouseShortcut { command: Text::borrowed(&shortcut.command), key, modifiers };
    1
}

unsafe fn chord(h: &WheelhouseSettings, shortcut: &WheelhouseShortcut) -> Option<Chord> {
    Chord::pressed(shortcut.key.borrow().ok()?, shortcut.modifiers as u8, h.settings.you().platform())
}

/// Changes one of `command`'s shortcuts from `was` to `now`: NULL for `was`
/// adds one, NULL for `now` removes one.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_shortcut_change(
    h: *mut WheelhouseSettings,
    command: Text,
    was: *const WheelhouseShortcut,
    now: *const WheelhouseShortcut,
) {
    let h = &mut *h;
    let Ok(command) = command.borrow() else { return };
    let (was, now) = (was.as_ref().and_then(|was| chord(h, was)), now.as_ref().and_then(|now| chord(h, now)));
    h.settings.you_mut().change_shortcut(command, was, now);
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_shortcuts_reset(h: *mut WheelhouseSettings) {
    (*h).settings.you_mut().reset_shortcuts();
}

/// A setting an older file has: its name and what it saved.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseOldSetting {
    pub name: Text,
    pub value: Text,
}

/// A theme color someone changed: its tags, and its value as 0xrrggbbaa.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseThemeColor {
    pub tags: Text,
    pub value: u32,
}

/// Reads an older file's settings into the person's, once: what differs from
/// the defaults.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_you_import(
    h: *mut WheelhouseSettings,
    settings: *const WheelhouseOldSetting,
    setting_count: usize,
    colors: *const WheelhouseThemeColor,
    color_count: usize,
    shortcuts: *const WheelhouseShortcut,
    shortcut_count: usize,
) {
    let h = &mut *h;
    let pairs = slice(settings, setting_count).unwrap_or_default().iter();
    let pairs: Vec<_> = pairs.filter_map(|of| Some((of.name.borrow().ok()?, of.value.borrow().ok()?))).collect();
    let colors: Vec<_> = theme_colors(colors, color_count).collect();
    let shortcuts = slice(shortcuts, shortcut_count).unwrap_or_default().iter();
    let shortcuts: Vec<_> = shortcuts.filter_map(|of| Some((of.command.borrow().ok()?, chord(h, of)?))).collect();
    h.settings.import(&Old { settings: &pairs, colors: &colors, shortcuts: &shortcuts });
}

unsafe fn theme_colors<'a>(colors: *const WheelhouseThemeColor, count: usize) -> impl Iterator<Item = (&'a str, u32)> + Clone {
    let colors: &'a [WheelhouseThemeColor] = slice(colors, count).unwrap_or_default();
    colors.iter().filter_map(|of| Some((unsafe { of.tags.borrow() }.ok()?, of.value)))
}

/// A theme's side, as lists and saved files name it.
#[repr(C)]
pub struct WheelhouseThemeName {
    /// What a person sees, such as `Solarized (Light)`, and settings save.
    pub label: Text,
    /// What a workspace's mood holds, such as `solarized_light`.
    pub code: Text,
    /// Every device has it.
    pub built_in: u32,
}

/// The theme at `index` of the list of them. Returns 0 past the last. Its
/// texts live until wheelhouse_theme_files.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_theme_name(h: *const WheelhouseSettings, index: usize, out: *mut WheelhouseThemeName) -> u32 {
    name_out((*h).settings.themes().names().get(index), out)
}

/// The theme `name` is for: its label, or its code. Returns 0 for none.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_theme_named(h: *const WheelhouseSettings, name: Text, out: *mut WheelhouseThemeName) -> u32 {
    name_out(name.borrow().ok().and_then(|name| (*h).settings.themes().named(name)), out)
}

unsafe fn name_out(name: Option<&ThemeName>, out: *mut WheelhouseThemeName) -> u32 {
    let Some(name) = name else { return 0 };
    *out = WheelhouseThemeName { label: Text::borrowed(&name.label), code: Text::borrowed(&name.code), built_in: name.built_in as u32 };
    1
}

/// One of the person's theme files: its name, and what it holds.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseThemeFile {
    pub name: Text,
    pub text: Text,
}

/// Reads the person's theme files in place of those there were. Returns what
/// is wrong in them, a line each; empty for nothing, and where they are the
/// same ones. It lives until the next call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_theme_files(h: *mut WheelhouseSettings, files: *const WheelhouseThemeFile, count: usize) -> Text {
    let h = &mut *h;
    let files = slice(files, count).unwrap_or_default().iter();
    // Bytes that aren't text are read, as a mistake.
    let mut files: Vec<_> = files.filter_map(|file| Some((file.name.borrow().ok()?, file.text.borrow().unwrap_or("\u{fffd}")))).collect();
    // A folder lists its files in no order of its own.
    files.sort_unstable();
    h.report = h.settings.themes_mut().set_files(&files).unwrap_or_default();
    Text::borrowed(&h.report)
}

/// The window is drawn in the theme `name`, whose shape settings take their
/// defaults from. Returns what to tell the user the first time there is no
/// such theme, or empty; it lives until the next read of a setting.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_theme_follow(h: *mut WheelhouseSettings, name: Text) -> Text {
    let settings = &mut (*h).settings;
    let name = name.borrow().unwrap_or("\u{fffd}");
    settings.themes_mut().follow(name);
    let missing = !name.is_empty() && settings.themes().named(name).is_none();
    Text::borrowed(missing.then(|| settings.report_no_theme(name)).flatten().unwrap_or(""))
}

/// A theme to draw from.
#[repr(C)]
pub struct WheelhouseTheme {
    /// The same for the same theme and colors, until a theme file changes.
    pub key: u64,
    /// How floating surfaces are drawn; empty for the host's own choice.
    pub glass: Text,
    pub color_count: usize,
    /// WHEELHOUSE_SIDEBAR_FLAT to _FLOATING.
    pub sidebar: u32,
}

/// Where the sidebar has boxes, edges and shadows: lines between its sections,
/// none at all, a panel a section, or one pane.
pub const WHEELHOUSE_SIDEBAR_FLAT: u32 = 0;
pub const WHEELHOUSE_SIDEBAR_BACKGROUND: u32 = 1;
pub const WHEELHOUSE_SIDEBAR_CARDS: u32 = 2;
pub const WHEELHOUSE_SIDEBAR_FLOATING: u32 = 3;
const _: () = assert!(Sidebar::Floating as u32 == WHEELHOUSE_SIDEBAR_FLOATING);

/// The parts of a window, and after them the window.
pub const WHEELHOUSE_PART_SIDEBAR: u32 = 0;
pub const WHEELHOUSE_PART_TOOL_STRIP: u32 = 1;
pub const WHEELHOUSE_PART_PANEL: u32 = 2;
pub const WHEELHOUSE_PART_CARD: u32 = 3;
pub const WHEELHOUSE_PART_MESSAGE_BOX: u32 = 4;
pub const WHEELHOUSE_PART_EMPTY_PANEL: u32 = 5;
pub const WHEELHOUSE_PARTS: usize = 6;
pub const WHEELHOUSE_PART_WINDOW: u32 = 6;
const _: () = assert!(ThemePart::ALL.len() == WHEELHOUSE_PARTS && ThemePart::EmptyPanel as u32 == WHEELHOUSE_PART_EMPTY_PANEL);

/// What a part is made of: it hides what is behind it, shows the window's
/// background, or has one of its own.
pub const WHEELHOUSE_FILL_SOLID: u32 = 0;
pub const WHEELHOUSE_FILL_THROUGH: u32 = 1;
pub const WHEELHOUSE_FILL_OWN: u32 = 2;

pub const WHEELHOUSE_BACKGROUND_NONE: u32 = 0;
/// Soft lights, drawn in order on the theme's ground.
pub const WHEELHOUSE_BACKGROUND_WASH: u32 = 1;
/// A file beside the theme's.
pub const WHEELHOUSE_BACKGROUND_PICTURE: u32 = 2;
/// One of Wheelhouse's moving ones.
pub const WHEELHOUSE_BACKGROUND_MOVING: u32 = 3;

#[repr(C)]
pub struct WheelhouseThemeBackground {
    pub kind: u32,
    /// The picture's file, or the moving one's name.
    pub name: Text,
    pub glow_count: usize,
    /// The luminance of a wash's darkest and brightest.
    pub darkest: f32,
    pub brightest: f32,
}

/// What a theme says a part is made of.
#[repr(C)]
pub struct WheelhouseThemePart {
    pub fill: u32,
    /// What it asks for: wheelhouse_part_tint says what it gets.
    pub tint: f32,
    /// In ems.
    pub blur: f32,
    /// For WHEELHOUSE_FILL_OWN.
    pub own: WheelhouseThemeBackground,
}

/// A light of a wash (rigging-theme's Glow).
#[repr(C)]
pub struct WheelhouseThemeGlow {
    pub color: [f32; 4],
    pub x: f32,
    pub y: f32,
    pub size: f32,
}

/// The theme `name`, with a person's own `colors` over it. Where there is
/// none, returns 0, or with `instead` the default on the same side. Its texts,
/// and wheelhouse_theme_drawn's, live until the next call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_theme(
    h: *mut WheelhouseSettings,
    name: Text,
    colors: *const WheelhouseThemeColor,
    color_count: usize,
    instead: u32,
    out: *mut WheelhouseTheme,
) -> u32 {
    let themes = (*h).settings.themes_mut();
    let name = name.borrow().unwrap_or("");
    let Some(finished) = themes.finished(name, theme_colors(colors, color_count), instead != 0) else { return 0 };
    let theme = &finished.theme;
    *out = WheelhouseTheme {
        key: finished.key,
        glass: Text::borrowed(&theme.glass),
        color_count: theme.colors.len(),
        sidebar: theme.sidebar as u32,
    };
    1
}

fn background_out(theme: &Resolved, background: Option<&Background>) -> WheelhouseThemeBackground {
    let nothing = Text::borrowed("");
    let mut out =
        WheelhouseThemeBackground { kind: WHEELHOUSE_BACKGROUND_NONE, name: nothing, glow_count: 0, darkest: 0.0, brightest: 1.0 };
    match background {
        None => {}
        Some(Background::Wash(glows)) => (out.kind, out.glow_count) = (WHEELHOUSE_BACKGROUND_WASH, glows.len()),
        Some(Background::Picture(name)) => (out.kind, out.name) = (WHEELHOUSE_BACKGROUND_PICTURE, Text::borrowed(name)),
        Some(Background::Moving(moving)) => (out.kind, out.name) = (WHEELHOUSE_BACKGROUND_MOVING, Text::borrowed(moving.name())),
    }
    let ground = theme.colors.iter().find(|color| color.tags == "ground background").map(|color| color.linear);
    if let Some(seen) = background.zip(ground).and_then(|(background, ground)| background.seen(ground)) {
        (out.darkest, out.brightest) = (seen.darkest, seen.brightest);
    }
    out
}

/// What is behind the window in the theme last asked for.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_theme_background(h: *const WheelhouseSettings, out: *mut WheelhouseThemeBackground) -> u32 {
    let Some(latest) = (*h).settings.themes().latest() else { return 0 };
    *out = background_out(&latest.theme, latest.theme.background.as_ref());
    1
}

/// What WHEELHOUSE_PART_SIDEBAR to _EMPTY_PANEL is made of in the theme last
/// asked for.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_theme_part(h: *const WheelhouseSettings, part: u32, out: *mut WheelhouseThemePart) -> u32 {
    let Some(theme) = (*h).settings.themes().latest().map(|latest| &latest.theme) else { return 0 };
    let Some(fill) = theme.parts.get(part as usize) else { return 0 };
    let (fill, tint, blur, own) = match fill {
        Fill::Solid => (WHEELHOUSE_FILL_SOLID, 1.0, 0.0, None),
        Fill::Through { tint, blur } => (WHEELHOUSE_FILL_THROUGH, *tint, *blur, None),
        Fill::Own(own) => (WHEELHOUSE_FILL_OWN, 0.0, 0.0, Some(own)),
    };
    *out = WheelhouseThemePart { fill, tint, blur, own: background_out(theme, own) };
    1
}

/// A light of the wash behind `of`, a part or WHEELHOUSE_PART_WINDOW, in the
/// theme last asked for. Returns 0 past the last.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_theme_glow(h: *const WheelhouseSettings, of: u32, index: usize, out: *mut WheelhouseThemeGlow) -> u32 {
    let Some(theme) = (*h).settings.themes().latest().map(|latest| &latest.theme) else { return 0 };
    let background = match theme.parts.get(of as usize) {
        Some(Fill::Own(own)) => Some(own),
        Some(_) => None,
        None => theme.background.as_ref(),
    };
    let Some(Background::Wash(glows)) = background else { return 0 };
    let Some(glow) = glows.get(index) else { return 0 };
    *out = WheelhouseThemeGlow { color: glow.color, x: glow.x, y: glow.y, size: glow.size };
    1
}

/// How much of a part's own color, `over`, is to lie over what is behind it:
/// `asked`, or as much more as keeps each of `texts` readable over its darkest
/// and brightest luminance. Colors are linear light.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_part_tint(
    asked: f32,
    over: *const [f32; 4],
    texts: *const [f32; 4],
    text_count: usize,
    darkest: f32,
    brightest: f32,
) -> f32 {
    tint(asked, *over, slice(texts, text_count).unwrap_or_default(), Seen { darkest, brightest })
}

/// What `value` of the setting `welcome_background`, which older builds had,
/// says in `background` (empty for nothing), and whether it holds still.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_welcome_background(value: Text, still: *mut u32) -> Text {
    let mut said = from_welcome_background(value.borrow().unwrap_or(""));
    let background = said.next().map_or("", |(_, background)| background);
    *still = said.next().is_some() as u32;
    Text::borrowed(background)
}

/// A color as it is drawn: linear light, and the tags of what it is for, with
/// a space between them. Of two with as many tags in common with a thing, the
/// first is its.
#[repr(C)]
pub struct WheelhouseDrawnColor {
    pub tags: Text,
    pub linear: [f32; 4],
}

/// A color of the theme last asked for. Returns 0 past the last.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_theme_drawn(h: *const WheelhouseSettings, index: usize, out: *mut WheelhouseDrawnColor) -> u32 {
    let Some(color) = (*h).settings.themes().latest().and_then(|latest| latest.theme.colors.get(index)) else { return 0 };
    *out = WheelhouseDrawnColor { tags: Text::borrowed(&color.tags), linear: color.linear };
    1
}
