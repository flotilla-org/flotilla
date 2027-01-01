//! What a person changed, through the C interface: the same file gives what
//! the browser build's test reads from it (wheelhouse-wasm's tests).
use std::ptr;

use wheelhouse_ffi::*;

const FILE: &str = include_str!("../../../data/settings/you.kdl");
const READS: &str = include_str!("../../../data/settings/you.reads");

fn text(text: &str) -> Text {
    Text { data: text.as_ptr(), len: text.len() }
}
unsafe fn string(text: Text) -> String {
    String::from_utf8(std::slice::from_raw_parts(text.data, text.len).to_vec()).unwrap()
}
unsafe fn save(h: *mut WheelhouseSettings, now: Option<&str>) -> Option<String> {
    let now = now.map(text);
    let mut out = Bytes { data: ptr::null_mut(), len: 0 };
    let written = wheelhouse_you_save(h, now.as_ref().map_or(ptr::null(), |now| now), &mut out) != 0;
    written.then(|| {
        let saved = String::from_utf8(std::slice::from_raw_parts(out.data, out.len).to_vec()).unwrap();
        wheelhouse_bytes_free(out);
        saved
    })
}

unsafe fn read(h: *mut WheelhouseSettings, name: &str, want: u32) -> String {
    let query = WheelhouseSettingQuery {
        name: text(name),
        kind: text(""),
        saved: [text(""); WHEELHOUSE_SETTING_LEVELS],
        levels: 1 << WHEELHOUSE_SETTING_DEVICE | 1 << WHEELHOUSE_SETTING_YOU,
        own: 1,
        declared: ptr::null(),
    };
    let mut value = WheelhouseSettingValue { on: 0, count: 0, amount: 0.0, text: text(""), message: text("") };
    assert_eq!(wheelhouse_setting_read(h, &query, want, &mut value), 1, "{name}");
    match want {
        WHEELHOUSE_SETTING_SWITCH => value.on.to_string(),
        WHEELHOUSE_SETTING_COUNT => value.count.to_string(),
        WHEELHOUSE_SETTING_AMOUNT => value.amount.to_string(),
        _ => string(value.text),
    }
}

#[test]
fn a_file_reads_as_it_does_in_the_browser() {
    unsafe {
        let h = wheelhouse_settings_new();
        wheelhouse_you_load(h, &text(FILE));
        let mut shortcuts = vec![];
        let mut shortcut = WheelhouseShortcut { command: text(""), key: text(""), modifiers: 0 };
        while wheelhouse_shortcut(h, shortcuts.len(), &mut shortcut) != 0 {
            shortcuts.push((string(shortcut.command), string(shortcut.key), shortcut.modifiers));
        }
        let main = if cfg!(target_os = "macos") { WHEELHOUSE_MODIFIER_SUPER } else { WHEELHOUSE_MODIFIER_CTRL };
        for line in READS.lines() {
            let (what, rest) = line.split_once(' ').unwrap();
            let want = ["switch", "count", "amount", "text"].iter().position(|name| *name == what);
            match (what, want) {
                (_, Some(want)) => {
                    let (name, value) = rest.split_once(' ').unwrap();
                    assert_eq!(read(h, name, want as u32), value, "{name}");
                }
                ("color", _) => {
                    let (mut tags, mut value) = (text(""), 0);
                    assert_eq!(wheelhouse_you_color(h, 0, &mut tags, &mut value), 1);
                    assert_eq!(format!("{} {value:08x}", string(tags)), rest);
                }
                ("shortcut", _) => {
                    let (command, chord) = rest.split_once(' ').unwrap();
                    let mut names: Vec<_> = chord.split('+').collect();
                    let key = names.pop().unwrap();
                    let modifiers = names.iter().map(|name| match *name {
                        "main" => main,
                        "ctrl" => WHEELHOUSE_MODIFIER_CTRL,
                        "alt" => WHEELHOUSE_MODIFIER_ALT,
                        name => panic!("{name}"),
                    });
                    let expected = (command.to_owned(), key.to_owned(), modifiers.sum());
                    assert!(shortcuts.contains(&expected), "{rest}");
                }
                _ => assert_eq!(string(wheelhouse_you_report(h, text("you.kdl"))).replace('\n', " "), rest),
            }
        }
        assert!(!shortcuts.iter().any(|(command, ..)| command == "search_backwards"));
        // The mistake in it keeps it from being written.
        assert_eq!(wheelhouse_setting_change(h, text("tab_style"), WHEELHOUSE_CHANGE_TO, text("body"), text("")), 1);
        let (mut key, mut value) = (text(""), text(""));
        assert_eq!(wheelhouse_setting_keep(h, 0, &mut key, &mut value), 0);
        assert_eq!((wheelhouse_you_unsaved(h), save(h, Some(FILE))), (1, None));
        wheelhouse_settings_free(h);
    }
}

#[test]
fn an_old_file_is_read_in_once_and_what_changes_is_saved() {
    unsafe {
        let h = wheelhouse_settings_new();
        let old =
            [("panel_gap", "0.25"), ("animations", "1")].map(|(name, value)| WheelhouseOldSetting { name: text(name), value: text(value) });
        let color = WheelhouseThemeColor { tags: text("text"), value: 0xe5e5e5ff };
        let shortcut = |command, key, modifiers| WheelhouseShortcut { command: text(command), key: text(key), modifiers };
        let main = if cfg!(target_os = "macos") { WHEELHOUSE_MODIFIER_SUPER } else { WHEELHOUSE_MODIFIER_CTRL };
        let shortcuts = [shortcut("open", "o", main), shortcut("goto_line", "l", main)];
        wheelhouse_you_import(h, old.as_ptr(), old.len(), &color, 1, shortcuts.as_ptr(), shortcuts.len());
        let head = "// What you've changed in Wheelhouse. Anything not here has its default.\npanel_gap 0.25\ntheme_color \"text\" \"#e5e5e5ff\"\n";
        let saved = save(h, None).unwrap();
        assert_eq!(saved, format!("{head}\nshortcuts {{\n    goto_line add=\"main+l\"\n}}\n"));
        wheelhouse_you_saved(h, text(&saved));
        assert_eq!(wheelhouse_you_unsaved(h), 0);
        let generation = wheelhouse_you_generation(h);
        wheelhouse_shortcut_change(h, text("open"), &shortcuts[0], ptr::null());
        assert_ne!(wheelhouse_you_generation(h), generation);
        assert!(save(h, Some(&saved)).unwrap().contains("    open remove=\"main+o\"\n"));
        wheelhouse_shortcuts_reset(h);
        assert_eq!(save(h, Some(&saved)).unwrap(), head);
        assert_eq!(string(wheelhouse_setting_yours(h, text("panel_gap"))), "0.25");
        wheelhouse_settings_free(h);
    }
}
