//! Keyboard shortcuts: a chord as text, and the ones there are by default.
//! docs/design/settings.md.
use std::fmt;

/// What a chord's main modifier is: Cmd on a Mac, Ctrl elsewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Platform {
    Mac,
    #[default]
    Other,
}

pub const CTRL: u8 = 1;
pub const SHIFT: u8 = 2;
pub const ALT: u8 = 4;
/// Cmd on a Mac.
pub const SUPER: u8 = 8;
/// The platform's own: what a shortcut names unless it means one key exactly.
pub const MAIN: u8 = 16;

const MODIFIERS: [(&str, u8); 5] = [("main", MAIN), ("ctrl", CTRL), ("super", SUPER), ("alt", ALT), ("shift", SHIFT)];

/// Every key a shortcut can name.
#[rustfmt::skip]
pub static KEYS: &[&str] = &[
    "esc", "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11",
    "f12", "f13", "f14", "f15", "f16", "f17", "f18", "f19", "f20", "f21", "f22", "f23",
    "f24", "tick", "0", "1", "2", "3", "4", "5", "6", "7", "8", "9",
    "minus", "equal", "backspace", "tab", "q", "w", "e", "r", "t", "y", "u", "i",
    "o", "p", "left_bracket", "right_bracket", "backslash", "caps_lock", "a", "s", "d", "f", "g", "h",
    "j", "k", "l", "semicolon", "quote", "return", "shift", "z", "x", "c", "v", "b",
    "n", "m", "comma", "period", "slash", "ctrl", "alt", "space", "menu", "scroll_lock", "pause", "insert",
    "home", "page_up", "delete", "end", "page_down", "up", "left", "down", "right", "ex0", "ex1", "ex2",
    "ex3", "ex4", "ex5", "ex6", "ex7", "ex8", "ex9", "ex10", "ex11", "ex12", "ex13", "ex14",
    "ex15", "ex16", "ex17", "ex18", "ex19", "ex20", "ex21", "ex22", "ex23", "ex24", "ex25", "ex26",
    "ex27", "ex28", "ex29", "num_lock", "numpad_slash", "numpad_star", "numpad_minus", "numpad_plus", "numpad_period", "numpad_0", "numpad_1", "numpad_2",
    "numpad_3", "numpad_4", "numpad_5", "numpad_6", "numpad_7", "numpad_8", "numpad_9", "left_mouse", "middle_mouse", "right_mouse",
];

/// A key with the modifiers held with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub key: &'static str,
    pub modifiers: u8,
}

impl Chord {
    /// The key and modifiers a person pressed, or None for no key that can be
    /// named. The platform's main modifier is named as such.
    pub fn pressed(key: &str, modifiers: u8, platform: Platform) -> Option<Self> {
        let key = KEYS.iter().find(|name| name.eq_ignore_ascii_case(key))?;
        let main = platform.main();
        let modifiers = if modifiers & main != 0 { modifiers & !main | MAIN } else { modifiers };
        Some(Self { key, modifiers })
    }

    /// `main+shift+p`: modifiers in any order, then one key.
    pub fn parse(text: &str) -> Option<Self> {
        let (held, key) = text.rsplit_once('+').map_or((None, text), |(held, key)| (Some(held), key));
        let key = KEYS.iter().find(|name| name.eq_ignore_ascii_case(key.trim()))?;
        let mut modifiers = 0;
        for name in held.into_iter().flat_map(|held| held.split('+')) {
            let name = name.trim();
            let name = if name.eq_ignore_ascii_case("cmd") { "super" } else { name };
            modifiers |= MODIFIERS.iter().find(|(of, _)| of.eq_ignore_ascii_case(name))?.1;
        }
        Some(Self { key, modifiers })
    }

    /// The same, with `main` as the modifier it is on `platform`.
    pub fn on(self, platform: Platform) -> Self {
        let modifiers = if self.modifiers & MAIN != 0 { self.modifiers & !MAIN | platform.main() } else { self.modifiers };
        Self { modifiers, ..self }
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (name, modifier) in MODIFIERS {
            if self.modifiers & modifier != 0 {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(self.key)
    }
}

impl Platform {
    fn main(self) -> u8 {
        match self {
            Platform::Mac => SUPER,
            Platform::Other => CTRL,
        }
    }
}

/// A shortcut there is until a person removes it. One whose keys differ by
/// platform is still one: removing it on either removes it on both.
#[derive(Clone, Copy, Debug)]
pub struct DefaultShortcut {
    pub command: &'static str,
    pub mac: Option<&'static str>,
    pub other: Option<&'static str>,
}

impl DefaultShortcut {
    pub fn chord(&self, platform: Platform) -> Option<Chord> {
        let text = match platform {
            Platform::Mac => self.mac,
            Platform::Other => self.other,
        };
        Chord::parse(text?)
    }

    /// Whether removing `chord` from its command removes this.
    pub(super) fn is_named_by(&self, chord: Chord, platform: Platform) -> bool {
        self.chord(platform).is_some_and(|own| own.on(platform) == chord.on(platform))
            || [self.mac, self.other].into_iter().flatten().filter_map(Chord::parse).any(|own| own == chord)
    }
}

const fn everywhere(command: &'static str, chord: &'static str) -> DefaultShortcut {
    DefaultShortcut { command, mac: Some(chord), other: Some(chord) }
}
const fn by_platform(command: &'static str, mac: &'static str, other: &'static str) -> DefaultShortcut {
    DefaultShortcut { command, mac: Some(mac), other: Some(other) }
}
const fn not_on_mac(command: &'static str, chord: &'static str) -> DefaultShortcut {
    DefaultShortcut { command, mac: None, other: Some(chord) }
}

/// Never written to a person's file, so one added here reaches everyone.
pub static DEFAULTS: &[DefaultShortcut] = &[
    everywhere("open", "main+o"),
    by_platform("user_settings", "main+comma", "main+alt+s"),
    everywhere("new_project", "main+shift+n"),
    everywhere("open_project", "main+shift+o"),
    everywhere("save_project", "main+shift+s"),
    everywhere("goto_line", "main+g"),
    everywhere("goto_address", "alt+g"),
    everywhere("search", "main+f"),
    everywhere("search_backwards", "main+r"),
    everywhere("find_next", "f3"),
    everywhere("find_prev", "main+f3"),
    everywhere("find_prev", "shift+f3"),
    everywhere("toggle_fullscreen", "main+return"),
    everywhere("toggle_dev_menu", "main+shift+tick"),
    // Ctrl+E is a terminal's end of line.
    by_platform("toggle_arrange", "main+e", "main+shift+e"),
    everywhere("new_panel_right", "main+p"),
    everywhere("new_panel_down", "main+minus"),
    everywhere("rotate_panel_columns", "main+2"),
    by_platform("next_panel", "main+shift+period", "main+comma"),
    everywhere("prev_panel", "main+shift+comma"),
    everywhere("focus_panel_right", "main+alt+right"),
    everywhere("focus_panel_left", "main+alt+left"),
    everywhere("focus_panel_up", "main+alt+up"),
    everywhere("focus_panel_down", "main+alt+down"),
    everywhere("close_panel", "main+alt+shift+p"),
    everywhere("panel_menu", "main+alt+period"),
    everywhere("swap_panel", "main+alt+comma"),
    everywhere("fill_workspace", "main+alt+return"),
    everywhere("toggle_dock", "main+alt+b"),
    everywhere("next_tab", "main+page_down"),
    everywhere("prev_tab", "main+page_up"),
    everywhere("next_tab", "main+tab"),
    everywhere("prev_tab", "main+shift+tab"),
    everywhere("move_tab_right", "main+shift+page_down"),
    everywhere("move_tab_left", "main+shift+page_up"),
    everywhere("close_tab", "main+w"),
    everywhere("tab_bar_top", "main+alt+shift+up"),
    everywhere("tab_bar_bottom", "main+alt+shift+down"),
    everywhere("open_tab", "main+t"),
    everywhere("new", "main+n"),
    everywhere("tab_settings", "main+alt+t"),
    everywhere("undo", "main+z"),
    everywhere("redo", "main+y"),
    everywhere("redo", "main+shift+z"),
    everywhere("go_back", "alt+left"),
    everywhere("go_forward", "alt+right"),
    everywhere("open_palette", "f1"),
    everywhere("open_palette", "main+shift+p"),
    everywhere("edit", "f2"),
    everywhere("accept", "return"),
    everywhere("accept", "space"),
    everywhere("cancel", "esc"),
    everywhere("focus_menu", "alt+d"),
    everywhere("move_left", "left"),
    everywhere("move_right", "right"),
    everywhere("move_up", "up"),
    everywhere("move_down", "down"),
    everywhere("move_left_select", "shift+left"),
    everywhere("move_right_select", "shift+right"),
    everywhere("move_up_select", "shift+up"),
    everywhere("move_down_select", "shift+down"),
    everywhere("move_left_chunk", "main+left"),
    everywhere("move_right_chunk", "main+right"),
    everywhere("move_up_chunk", "main+up"),
    everywhere("move_down_chunk", "main+down"),
    everywhere("move_up_page", "page_up"),
    everywhere("move_down_page", "page_down"),
    everywhere("move_up_whole", "main+home"),
    everywhere("move_down_whole", "main+end"),
    everywhere("move_left_chunk_select", "main+shift+left"),
    everywhere("move_right_chunk_select", "main+shift+right"),
    everywhere("move_up_chunk_select", "main+shift+up"),
    everywhere("move_down_chunk_select", "main+shift+down"),
    everywhere("move_up_page_select", "shift+page_up"),
    everywhere("move_down_page_select", "shift+page_down"),
    everywhere("move_up_whole_select", "main+shift+home"),
    everywhere("move_down_whole_select", "main+shift+end"),
    everywhere("move_up_reorder", "alt+up"),
    everywhere("move_down_reorder", "alt+down"),
    everywhere("move_home", "home"),
    everywhere("move_end", "end"),
    everywhere("move_home_select", "shift+home"),
    everywhere("move_end_select", "shift+end"),
    everywhere("select_all", "main+a"),
    everywhere("delete_single", "delete"),
    everywhere("delete_chunk", "main+delete"),
    everywhere("backspace_single", "backspace"),
    everywhere("backspace_chunk", "main+backspace"),
    everywhere("copy", "main+c"),
    not_on_mac("copy", "ctrl+shift+c"),
    not_on_mac("paste", "ctrl+shift+v"),
    not_on_mac("select_all", "ctrl+shift+a"),
    everywhere("copy", "main+insert"),
    everywhere("cut", "main+x"),
    everywhere("paste", "main+v"),
    everywhere("paste", "shift+insert"),
    everywhere("move_next", "tab"),
    everywhere("move_prev", "shift+tab"),
    everywhere("inc_window_font_size", "alt+equal"),
    everywhere("dec_window_font_size", "alt+minus"),
];
