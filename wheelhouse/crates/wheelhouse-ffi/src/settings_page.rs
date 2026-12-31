//! Settings' pages (wheelhouse_core::settings::screen) over the C ABI.
//! docs/design/settings.md, "The pages".
use super::settings::WheelhouseSettings;
use super::*;
use rigging_question::{Kind, Question};
use std::ffi::c_void;
use wheelhouse_core::settings::screen::{More, Picture, Screen, View};
use wheelhouse_core::settings::{command_of, Page};

/// How a row is answered, and so what its value is: `true` or `false`; an
/// amount, `along` its range; one of its choices; text; a color; text that is
/// changed elsewhere; and what its button says.
pub const WHEELHOUSE_ASK_SWITCH: u32 = 0;
pub const WHEELHOUSE_ASK_AMOUNT: u32 = 1;
pub const WHEELHOUSE_ASK_ONE: u32 = 2;
pub const WHEELHOUSE_ASK_TEXT: u32 = 3;
pub const WHEELHOUSE_ASK_COLOR: u32 = 4;
pub const WHEELHOUSE_ASK_SHOWN: u32 = 5;
pub const WHEELHOUSE_ASK_ACTION: u32 = 6;

/// What a row's ⋯ menu offers.
pub const WHEELHOUSE_MORE_ONLY_HERE: u32 = 0;
pub const WHEELHOUSE_MORE_EVERYWHERE: u32 = 1;
pub const WHEELHOUSE_MORE_DEFAULT: u32 = 2;
pub const WHEELHOUSE_MORE_COPY_NAME: u32 = 3;

#[repr(C)]
pub struct WheelhouseSettingsTab {
    /// What wheelhouse_settings_page_open takes.
    pub name: Text,
    pub label: Text,
    pub open: u32,
    /// Whose the pages from here on are; empty for the same as the last.
    pub whose: Text,
}

#[repr(C)]
pub struct WheelhouseSettingsChoice {
    pub value: Text,
    pub label: Text,
    pub selected: u32,
}

#[repr(C)]
pub struct WheelhouseSettingsMore {
    /// WHEELHOUSE_MORE_*.
    pub act: u32,
    pub label: Text,
}

/// A question, whose `key` wheelhouse_setting_change takes.
#[repr(C)]
pub struct WheelhouseSettingsRow {
    pub key: Text,
    pub label: Text,
    pub help: Text,
    /// WHEELHOUSE_ASK_*.
    pub kind: u32,
    pub value: Text,
    /// The value as a person reads it.
    pub shown: Text,
    pub source: Text,
    pub own: u32,
    /// There is a change to undo, which goes back to `back_to`.
    pub undoes: u32,
    pub back_to: Text,
    pub along: f32,
    /// A color's value, as 0xrrggbbaa.
    pub color: u32,
    /// The command its button runs; empty where the page does it.
    pub command: Text,
    pub choices: *const WheelhouseSettingsChoice,
    pub choice_count: usize,
    pub more: *const WheelhouseSettingsMore,
    pub more_count: usize,
    /// The first of a group, which is called this; NULL within one.
    pub group: *const Text,
}

/// A theme as a small picture: its colors in linear light, and its shape in
/// ems.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseThemePicture {
    pub ground: [f32; 4],
    pub panel: [f32; 4],
    pub text: [f32; 4],
    pub weak: [f32; 4],
    pub accent: [f32; 4],
    pub corner: f32,
    pub gap: f32,
}

/// What Settings shows. Borrowed until the next call for its page.
#[repr(C)]
pub struct WheelhouseSettingsView {
    pub tabs: *const WheelhouseSettingsTab,
    pub tab_count: usize,
    pub title: Text,
    pub about: Text,
    pub rows: *const WheelhouseSettingsRow,
    pub row_count: usize,
    /// By the choices of the row `theme`.
    pub pictures: *const WheelhouseThemePicture,
    pub picture_count: usize,
    /// Moves whenever what is here did.
    pub generation: u64,
}

/// What the host holds for the setting `key`: this device's own value, or the
/// project's. It must live as long as the call that asked.
pub type WheelhouseSettingsHeld = extern "C" fn(host: *mut c_void, key: Text) -> Text;

/// Which page of Settings is open, and what is looked for.
pub struct WheelhouseSettingsPage {
    screen: Screen,
    shown: Shown,
    /// What `shown` was made of; None once the page itself changed.
    of: Option<(u64, u64)>,
    project: String,
    generation: u64,
    text: String,
    file: String,
}

/// A view, and the arrays that lend it to C.
#[derive(Default)]
struct Shown {
    view: View,
    tabs: Vec<WheelhouseSettingsTab>,
    rows: Vec<WheelhouseSettingsRow>,
    _shown: Vec<String>,
    _groups: Vec<Text>,
    _choices: Vec<Vec<WheelhouseSettingsChoice>>,
    _more: Vec<Vec<WheelhouseSettingsMore>>,
    pictures: Vec<WheelhouseThemePicture>,
}

fn kind(kind: Kind) -> u32 {
    match kind {
        Kind::Switch => WHEELHOUSE_ASK_SWITCH,
        Kind::Amount { .. } => WHEELHOUSE_ASK_AMOUNT,
        Kind::One | Kind::Many => WHEELHOUSE_ASK_ONE,
        Kind::Text => WHEELHOUSE_ASK_TEXT,
        Kind::Color => WHEELHOUSE_ASK_COLOR,
        Kind::Shown => WHEELHOUSE_ASK_SHOWN,
        Kind::Action => WHEELHOUSE_ASK_ACTION,
    }
}

fn act(more: More) -> u32 {
    match more {
        More::OnlyHere => WHEELHOUSE_MORE_ONLY_HERE,
        More::Everywhere => WHEELHOUSE_MORE_EVERYWHERE,
        More::Default => WHEELHOUSE_MORE_DEFAULT,
        More::CopyName => WHEELHOUSE_MORE_COPY_NAME,
    }
}

impl Shown {
    fn of(view: View) -> Self {
        let mut tabs = vec![];
        for whose in &view.whose {
            for (n, tab) in whose.pages.iter().enumerate() {
                tabs.push(WheelhouseSettingsTab {
                    name: Text::borrowed(tab.page.name()),
                    label: Text::borrowed(&tab.label),
                    open: tab.open as u32,
                    whose: Text::borrowed(if n == 0 { whose.title } else { "" }),
                });
            }
        }
        let questions = || view.groups.iter().flat_map(|group| &group.questions);
        let shown: Vec<String> = questions().map(Question::shown).collect();
        let groups: Vec<Text> = view.groups.iter().map(|group| Text::borrowed(&group.title)).collect();
        let choices = |question: &Question| {
            let choice = |choice| WheelhouseSettingsChoice {
                selected: question.is_chosen(choice) as u32,
                value: Text::borrowed(&choice.value),
                label: Text::borrowed(&choice.label),
            };
            question.choices.iter().map(choice).collect::<Vec<_>>()
        };
        let choices: Vec<_> = questions().map(choices).collect();
        let offered = |more: &More| WheelhouseSettingsMore { act: act(*more), label: Text::borrowed(more.label()) };
        let more: Vec<Vec<_>> = view.more.iter().map(|more| more.iter().map(offered).collect()).collect();
        let mut starts = vec![ptr::null(); shown.len()];
        let mut at = 0;
        for (group, title) in view.groups.iter().zip(&groups) {
            starts[at] = ptr::from_ref(title);
            at += group.questions.len();
        }
        let row = |(n, question): (usize, &Question)| WheelhouseSettingsRow {
            key: Text::borrowed(&question.name),
            label: Text::borrowed(&question.label),
            help: Text::borrowed(&question.help),
            kind: kind(question.kind),
            value: Text::borrowed(&question.value),
            shown: Text::borrowed(&shown[n]),
            source: Text::borrowed(&question.source),
            own: question.own as u32,
            undoes: question.undo.is_some() as u32,
            back_to: Text::borrowed(question.undo.as_deref().unwrap_or("")),
            along: question.along().unwrap_or_default(),
            color: question.value.strip_prefix('#').and_then(|digits| u32::from_str_radix(digits, 16).ok()).unwrap_or_default(),
            command: Text::borrowed(command_of(&question.name)),
            choices: choices[n].as_ptr(),
            choice_count: choices[n].len(),
            more: more[n].as_ptr(),
            more_count: more[n].len(),
            group: starts[n],
        };
        let picture = |picture: &Picture| WheelhouseThemePicture {
            ground: picture.ground,
            panel: picture.panel,
            text: picture.text,
            weak: picture.weak,
            accent: picture.accent,
            corner: picture.corner,
            gap: picture.gap,
        };
        Self {
            rows: questions().enumerate().map(row).collect(),
            pictures: view.pictures.iter().map(picture).collect(),
            tabs,
            _shown: shown,
            _groups: groups,
            _choices: choices,
            _more: more,
            // Its texts stay where they are as it moves.
            view,
        }
    }
}

/// Settings, with its first page open. Free it with
/// wheelhouse_settings_page_free.
#[no_mangle]
pub extern "C" fn wheelhouse_settings_page_new() -> *mut WheelhouseSettingsPage {
    Box::into_raw(Box::new(WheelhouseSettingsPage {
        screen: Screen::default(),
        shown: Shown::default(),
        of: None,
        project: String::new(),
        generation: 0,
        text: String::new(),
        file: String::new(),
    }))
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_settings_page_free(h: *mut WheelhouseSettingsPage) {
    if !h.is_null() {
        drop(Box::from_raw(h));
    }
}

/// Opens the page called `name`, which ends a search. Returns 0 for no page.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_settings_page_open(h: *mut WheelhouseSettingsPage, name: Text) -> u32 {
    let Some(page) = name.borrow().ok().and_then(Page::named) else { return 0 };
    (*h).screen.open(page);
    (*h).of = None;
    1
}

/// Finds settings on every page; an empty text shows the page again.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_settings_page_search(h: *mut WheelhouseSettingsPage, text: Text) {
    (*h).screen.search(text.borrow().unwrap_or(""));
    (*h).of = None;
}

/// Shows every color, or the few again.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_settings_page_toggle_colors(h: *mut WheelhouseSettingsPage) {
    (*h).screen.toggle_every_color();
    (*h).of = None;
}

/// What it shows. `held` is asked, with `host`, only when the page, `stamp`
/// or the settings moved: `stamp` moves whenever what the host holds did.
/// `project` is what the open project is called, or empty for none. Asked
/// each frame: one with nothing new allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_settings_page_show(
    h: *mut WheelhouseSettingsPage,
    settings: *const WheelhouseSettings,
    held: WheelhouseSettingsHeld,
    host: *mut c_void,
    stamp: u64,
    project: Text,
    out: *mut WheelhouseSettingsView,
) {
    let h = &mut *h;
    let settings = &(*settings).settings;
    let project = project.borrow().unwrap_or("");
    let of = Some((settings.generation(), stamp));
    if h.of != of || h.project != project {
        project.clone_into(&mut h.project);
        h.of = of;
        h.generation += 1;
        h.shown = Shown::of(h.screen.view(settings, project, |key| unsafe { held(host, Text::borrowed(key)).borrow().unwrap_or("") }));
    }
    let shown = &h.shown;
    *out = WheelhouseSettingsView {
        tabs: shown.tabs.as_ptr(),
        tab_count: shown.tabs.len(),
        title: Text::borrowed(&shown.view.title),
        about: Text::borrowed(&shown.view.about),
        rows: shown.rows.as_ptr(),
        row_count: shown.rows.len(),
        pictures: shown.pictures.as_ptr(),
        picture_count: shown.pictures.len(),
        generation: h.generation,
    };
}

/// The value `along` the range of the row `index`, from 0 to 1; empty for a
/// row without one. It lives until the next call for the page.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_settings_page_at(h: *mut WheelhouseSettingsPage, index: usize, along: f32) -> Text {
    let h = &mut *h;
    let mut questions = h.shown.view.groups.iter().flat_map(|group| &group.questions);
    h.text = questions.nth(index).and_then(|question| question.at(along)).unwrap_or_default();
    Text::borrowed(&h.text)
}

/// The theme in use as a file called `file`, with the person's colors and the
/// shape they see, to be called `name`. Returns 0 with why not in `text`.
/// Both live until the next call for the page.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_settings_page_save_theme(
    h: *mut WheelhouseSettingsPage,
    settings: *const WheelhouseSettings,
    held: WheelhouseSettingsHeld,
    host: *mut c_void,
    name: Text,
    file: *mut Text,
    text: *mut Text,
) -> u32 {
    let h = &mut *h;
    let held = |key: &str| unsafe { held(host, Text::borrowed(key)).borrow().unwrap_or("") };
    let saved = (*settings).settings.save_theme(name.borrow().unwrap_or(""), held);
    let is_saved = saved.is_ok();
    (h.file, h.text) = saved.unwrap_or_else(|why| (String::new(), why));
    (*file, *text) = (Text::borrowed(&h.file), Text::borrowed(&h.text));
    is_saved as u32
}
