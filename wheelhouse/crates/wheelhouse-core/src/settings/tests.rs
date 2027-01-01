use super::shortcuts::{Chord, DefaultShortcut, DEFAULTS, KEYS, SHIFT, SUPER};
use super::*;

fn query<'a>(name: &'a str, want: Want) -> Query<'a> {
    Query { name, want, kind: "text", shape: None, levels: [Some(""); LEVELS.len()], own: false, declared: None }
}

fn at<'a>(mut query: Query<'a>, level: Level, text: &'a str) -> Query<'a> {
    query.levels[level as usize] = Some(text);
    query
}

fn read(query: Query) -> Value<'static> {
    match Settings::default().read(&query).unwrap().value {
        Value::Switch(on) => Value::Switch(on),
        Value::Count(n) => Value::Count(n),
        Value::Amount(x) => Value::Amount(x),
        Value::Text(text) => Value::Text(text.to_owned().leak()),
    }
}

#[test]
fn the_most_specific_level_with_a_value_wins() {
    let mut settings = Settings::default();
    let mut q = query("font_size", Want::Count);
    assert_eq!(read(q), Value::Count(11));
    for (n, level) in LEVELS.into_iter().enumerate().rev() {
        let text = ["20", "21", "22", "23", "24", "25", "26"][n];
        match level {
            Level::You => assert_eq!(settings.write("font_size", text, false), Written::You),
            level => q = at(q, level, text),
        }
        let reading = settings.read(&q).unwrap();
        assert_eq!((reading.value, reading.level), (Value::Count(20 + n as u64), Some(level)));
    }
}

#[test]
fn a_default_is_the_first_taking_part_levels_that_has_one() {
    let mut q = query("theme", Want::Text);
    assert_eq!(read(q), Value::Text("Default (Dark)"));
    (q.levels[Level::Device as usize], q.levels[Level::You as usize]) = (None, None);
    assert_eq!(read(q), Value::Text("None"));
}

#[test]
fn the_themes_shape_is_the_default_of_what_it_shapes() {
    let mut settings = Settings::default();
    let gap = query("panel_gap", Want::Amount);
    let value = |settings: &mut Settings, q: Query| match settings.read(&q).unwrap().value {
        Value::Text(text) => text.to_owned(),
        value => value_text(&value),
    };
    assert_eq!(value(&mut settings, gap), "0.75");
    assert_eq!(settings.themes_mut().set_files(&[("flush.kdl", FLUSH)]).as_deref(), Some(""));
    settings.themes_mut().follow("Flush (Light)");
    assert_eq!(value(&mut settings, gap), "0");
    assert_eq!(value(&mut settings, query("panel_ground", Want::Switch)), "0");
    assert_eq!(value(&mut settings, query("panel_border_px", Want::Amount)), "1");
    assert_eq!(value(&mut settings, query("tab_style", Want::Text)), "body");
    assert_eq!(value(&mut settings, at(gap, Level::Device, "0.2")), "0.2");
    assert_eq!(value(&mut settings, query("tab_gap", Want::Amount)), "0.4");
    // What is the theme's anyway isn't a change.
    settings.write("panel_gap", "0", false);
    assert_eq!(yours(&settings, "panel_gap"), None);
    settings.themes_mut().follow("Default (Dark)");
    assert_eq!(value(&mut settings, gap), "0.75");
    // A theme file's changes show at once, and one that has gone is the default.
    settings.themes_mut().follow("Flush (Dark)");
    settings.themes_mut().set_files(&[("flush.kdl", &FLUSH.replace("gap=0", "gap=0.5"))]);
    assert_eq!(value(&mut settings, gap), "0.5");
    settings.themes_mut().set_files(&[]);
    assert_eq!(value(&mut settings, gap), "0.75");
}

const FLUSH: &str =
    "theme \"Flush\" based-on=\"Default\" {\n    shape ground=false corner=0 gap=0 border=1 rounding=0\n    tabs \"body\"\n}\n";

#[test]
fn a_finished_theme_is_kept_until_its_colors_or_a_file_change() {
    let mut settings = Settings::default();
    let key = |settings: &mut Settings, name: &str, colors: &[(&str, u32)]| {
        settings.themes_mut().finished(name, colors.iter().copied(), false).map(|theme| theme.key)
    };
    let dark = key(&mut settings, "Default (Dark)", &[]);
    assert!(dark.is_some() && dark == key(&mut settings, "Default (Dark)", &[]));
    assert_ne!(dark, key(&mut settings, "Default (Dark)", &[("text", 0xffffffff)]));
    assert_ne!(dark, key(&mut settings, "Solarized (Dark)", &[]));
    settings.themes_mut().set_files(&[("flush.kdl", FLUSH)]);
    assert_ne!(dark, key(&mut settings, "Default (Dark)", &[]));
    assert_eq!(key(&mut settings, "Grove", &[]), None);
    // More themes than are kept, and each still what was asked for.
    for round in 0..3u32 {
        for n in 0..20u32 {
            let text = settings.themes_mut().finished("Default (Dark)", [("text", n << 24 | 0xff)].into_iter(), false).unwrap();
            assert_eq!(text.theme.colors[0].linear, rigging_theme::linear(n << 24 | 0xff), "{round}");
        }
    }
}

#[test]
fn a_theme_that_is_not_there_is_reported_once() {
    let mut settings = Settings::default();
    assert_eq!(settings.report_no_theme("VS (Light)"), Some("There is no theme \"VS (Light)\". Using Default (Light)."));
    assert_eq!(settings.report_no_theme("VS (Light)"), None);
    assert!(settings.report_no_theme("Grove").is_some());
}

#[test]
fn a_theme_files_mistakes_name_the_file_and_line() {
    let mut settings = Settings::default();
    let report = settings.themes_mut().set_files(&[("mine.kdl", "theme \"Mine\" {\n    tabs \"fancy\"\n}\n")]);
    assert_eq!(report.as_deref(), Some("mine.kdl, line 2: \"fancy\" is no way to draw tabs: use one of body, line, segmented, pill.\n"));
}

#[test]
fn an_unreadable_value_gives_the_default_and_is_reported_once() {
    let mut settings = Settings::default();
    let bad = at(query("panel_gap", Want::Amount), Level::Device, "0.1+0.1");
    let first = settings.read(&bad).unwrap();
    assert_eq!(first.value, Value::Amount(0.75));
    assert_eq!(
        first.message,
        Some("The user setting Space between panels is \"0.1+0.1\", but it needs a number. Using its default, 0.75.")
    );
    assert_eq!(settings.read(&bad).unwrap(), Reading { value: Value::Amount(0.75), level: None, message: None });
    let other = at(query("panel_gap", Want::Amount), Level::Device, "wide");
    assert!(settings.read(&other).unwrap().message.is_some());
}

#[test]
fn an_editor_shows_a_levels_own_value_but_what_a_view_inherits() {
    let mut line_wrapping = at(query("line_wrapping", Want::Switch), Level::Device, "0");
    line_wrapping.own = true;
    assert_eq!(read(line_wrapping), Value::Switch(true));
    let mut font_size = at(query("font_size", Want::Count), Level::Window, "14");
    font_size.own = true;
    assert_eq!(read(font_size), Value::Count(14));
}

#[test]
fn a_views_own_state_reads_without_a_report() {
    let mut settings = Settings::default();
    let reading = settings.read(&at(query("cursor_line", Want::Count), Level::View, "?")).unwrap();
    assert_eq!((reading.value, reading.message), (Value::Count(0), None));
}

#[test]
fn an_amount_declared_in_code_takes_its_default_from_there() {
    let mut q = query("coverflow_fov", Want::Amount);
    q.declared = Some(0.25);
    assert_eq!(read(q), Value::Amount(0.25));
    assert_eq!(read(at(q, Level::Device, "0.5")), Value::Amount(0.5));
    assert_eq!(read(at(q, Level::Device, "?")), Value::Amount(0.25));
}

#[test]
fn a_setting_is_only_read_as_its_own_type() {
    assert_eq!(Settings::default().read(&query("animations", Want::Amount)), Err(WrongType));
    assert_eq!(read(at(query("font_size", Want::Amount), Level::Window, "12.5")), Value::Amount(12.5));
    assert_eq!(read(at(query("animations", Want::Text), Level::Device, "1")), Value::Text("1"));
}

#[test]
fn numbers_read_as_they_are_saved() {
    for (text, switch, count, amount) in [
        ("1", Some(true), Some(1), Some(1.0)),
        ("0", Some(false), Some(0), Some(0.0)),
        ("true", Some(true), None, None),
        ("false", Some(false), None, None),
        (" 12 ", Some(true), Some(12), Some(12.0)),
        ("0x1f1f1fff", Some(true), Some(0x1f1f1fff), Some(0x1f1f1fff as f32)),
        ("0XFF", Some(true), Some(255), Some(255.0)),
        ("0b101", Some(true), Some(5), Some(5.0)),
        ("010", Some(true), Some(8), Some(8.0)),
        ("18446744073709551615", Some(true), Some(u64::MAX), Some(u64::MAX as f32)),
        ("0.750000", Some(true), Some(0), Some(0.75)),
        ("0.0", Some(false), Some(0), Some(0.0)),
        ("3.f", Some(true), Some(3), Some(3.0)),
        (".5f", Some(true), Some(0), Some(0.5)),
        ("+2.5", Some(true), Some(2), Some(2.5)),
        ("-0.5", Some(true), None, Some(-0.5)),
        ("-3", Some(true), None, Some(-3.0)),
        ("1e2", Some(true), Some(100), Some(100.0)),
        ("", None, None, None),
        ("-", None, None, None),
        ("--1", None, None, None),
        ("0x", None, None, None),
        ("1+1", None, None, None),
        ("inf", None, None, None),
        ("nan", None, None, None),
        ("1e999", None, None, None),
        ("$.animations", None, None, None),
        ("é1", None, None, None),
    ] {
        assert_eq!((read_switch(text), read_count(text), read_amount(text)), (switch, count, amount), "{text:?}");
    }
}

/// What the table must hold for the levels to fall back between scopes, and
/// for its text to survive as a schema's.
#[test]
fn the_table_is_consistent() {
    let mut kinds: FastHashMap<&str, Kind> = FastHashMap::default();
    for scope in SCOPES {
        assert!(scope.inherits.is_none_or(|name| SCOPES.iter().any(|scope| scope.name == name)), "{}", scope.name);
        for setting in scope.settings {
            let known = kinds.entry(setting.name).or_insert(setting.kind);
            assert_eq!(std::mem::discriminant(known), std::mem::discriminant(&setting.kind), "{}", setting.name);
            assert!(!setting.label.contains(['"', '\\']) && !setting.description.contains(['"', '\\']), "{}", setting.name);
            if let Some((switch, _)) = setting.shown_when {
                assert!(matches!(find(scope.name, switch).unwrap().kind, Kind::Switch { .. }), "{}", setting.name);
            }
        }
    }
    let shape = ThemeSet::default().shape;
    let shaped = |setting: &&Setting| themes::default_from(&shape, setting.name, you::want_of(setting)).is_some();
    let user = SCOPES.iter().find(|scope| scope.name == "user").unwrap();
    assert_eq!(user.settings.iter().filter(shaped).count(), 10, "a theme shapes settings of the types it gives");
}

/// What a person has, but not on a page: the cards' Profiles, which cards will
/// set (wheelhouse#1027), and the colors a project's file may hold.
const NOT_ON_A_PAGE: [&str; 2] = ["card_profiles", "project.theme_colors"];

#[test]
fn every_setting_is_on_a_page_or_was_removed() {
    let mut without: Vec<String> = vec![];
    for (scope, prefix) in [("user", ""), ("project", "project.")] {
        for setting in SCOPES.iter().filter(|of| of.name == scope).flat_map(|scope| scope.settings) {
            assert!(!table::REMOVED.contains(&setting.name), "{} was removed", setting.name);
            match setting.place {
                None => without.push(format!("{prefix}{}", setting.name)),
                Some((page, _)) => assert_eq!(page == Page::Project, scope == "project", "{}", setting.name),
            }
            // One a person reads needs its default among its choices.
            if let (Kind::Text { default: Some(default) }, false) = (setting.kind, setting.choices.is_empty()) {
                assert!(setting.choices.iter().any(|(value, _)| *value == default), "{}", setting.name);
            }
        }
    }
    assert_eq!(without, NOT_ON_A_PAGE);
    assert!(!SCOPES.iter().flat_map(|scope| scope.settings).any(|setting| table::REMOVED.contains(&setting.name)));
}

#[test]
fn a_setting_is_a_path_in_the_scopes_that_have_it_as_one() {
    assert!(is_path("terminal", "cwd") && is_path("terminal_fixture", "cwd") && is_path("recent_project", "path"));
    for (scope, name) in [("terminal", "command"), ("text", "cwd"), ("nothing", "path"), ("", "")] {
        assert!(!is_path(scope, name), "{scope} {name}");
    }
}

/// A file as a person would find it, with every kind of change in it.
const FILE: &str = r##"// What you've changed in Wheelhouse. Anything not here has its default.
theme "Solarized (Light)"
font_size 13
drop_shadows false
agent_opens_as "terminal"
panel_gap 0.25
tab_style "line"

shortcuts {
    goto_line remove="main+g" add="main+l"
    search_backwards remove="main+r"
}
"##;

fn loaded(text: &str) -> Settings {
    let mut settings = Settings::default();
    settings.you_mut().load(Some(text));
    settings
}

fn written(settings: &mut Settings) -> String {
    let text = settings.you_mut().save(None).unwrap();
    settings.you_mut().saved(&text);
    assert!(!settings.you().unsaved());
    text
}

fn yours(settings: &Settings, name: &str) -> Option<String> {
    settings.you().get(name).map(str::to_owned)
}

fn keys(you: &You, command: &str) -> Vec<String> {
    you.shortcuts().iter().filter(|shortcut| shortcut.command == command).map(|shortcut| shortcut.chord.to_string()).collect()
}

fn chord(text: &str) -> Option<Chord> {
    Some(Chord::parse(text).unwrap())
}

#[test]
fn the_agreed_file_reads_and_is_kept_as_it_is() {
    let mut settings = loaded(FILE);
    assert_eq!(settings.you().problems(), []);
    for (name, value) in [
        ("theme", "Solarized (Light)"),
        ("font_size", "13"),
        ("drop_shadows", "0"),
        ("agent_opens_as", "terminal"),
        ("panel_gap", "0.25"),
        ("tab_style", "line"),
    ] {
        assert_eq!(yours(&settings, name).as_deref(), Some(value));
    }
    assert_eq!(keys(settings.you(), "goto_line"), ["ctrl+l"]);
    assert_eq!(keys(settings.you(), "search_backwards"), [""; 0]);
    assert_eq!(keys(settings.you(), "find_prev"), ["ctrl+f3", "shift+f3"]);
    assert_eq!(settings.you_mut().save(Some(FILE)), None);
    // Every change made again, from nothing, gives the file again.
    let mut settings = Settings::default();
    for (name, value) in [
        ("theme", "Solarized (Light)"),
        ("font_size", "13"),
        ("drop_shadows", "0"),
        ("agent_opens_as", "terminal"),
        ("panel_gap", ".25f"),
        ("tab_style", "line"),
    ] {
        assert_eq!(settings.write(name, value, false), Written::You);
    }
    settings.you_mut().change_shortcut("goto_line", chord("main+g"), chord("main+l"));
    settings.you_mut().change_shortcut("search_backwards", chord("ctrl+r"), None);
    assert_eq!(written(&mut settings), FILE);
}

#[test]
fn a_change_writes_its_own_line_and_putting_it_back_removes_it() {
    let mut settings = loaded(FILE);
    settings.write("animations", "0", false);
    assert_eq!(written(&mut settings), FILE.replace("\n\nshort", "\nanimations false\n\nshort"));
    settings.write("animations", "1", false);
    assert_eq!(written(&mut settings), FILE);
    settings.write("panel_gap", "0.5", false);
    assert_eq!(written(&mut settings), FILE.replace("0.25", "0.5"));
    // The look's default is the default.
    settings.write("panel_gap", "0.75", false);
    assert_eq!(written(&mut settings), FILE.replace("panel_gap 0.25\n", ""));
    settings.write("theme", "", false);
    let text = written(&mut settings);
    assert!(text.starts_with("// What you've changed in Wheelhouse. Anything not here has its default.\nfont_size 13\n"), "{text}");
    for name in ["font_size", "drop_shadows", "agent_opens_as", "tab_style"] {
        settings.write(name, "", false);
    }
    settings.you_mut().reset_shortcuts();
    let text = written(&mut settings);
    assert_eq!(text, FILE.split_inclusive('\n').next().unwrap());
}

#[test]
fn a_value_that_is_not_of_its_type_changes_nothing() {
    let mut settings = loaded(FILE);
    assert_eq!(settings.write("panel_gap", "wide", false), Written::Nowhere);
    assert_eq!(settings.write("font_size", "big", false), Written::Nowhere);
    assert!(!settings.you().unsaved());
}

#[test]
fn what_is_the_devices_is_never_read_from_you() {
    let mut settings = loaded("automation \"off\"\naccessibility \"off\"\ndeny_application_clipboard_writes true\nanimations false\n");
    for name in ["automation", "accessibility", "deny_application_clipboard_writes", "automation_terminal_text", "main_font"] {
        assert_eq!(part_of(name), Part::Device);
        assert_eq!(yours(&settings, name), None);
        assert_eq!(settings.write(name, "0", false), Written::Device);
    }
    assert_eq!(settings.read(&query("automation", Want::Text)).unwrap().value, Value::Text("full"));
    let lines: Vec<_> = settings.you().problems().iter().map(|problem| (problem.line, problem.stops_saving)).collect();
    assert_eq!(lines, [(1, false), (2, false), (3, false)]);
    settings.write("animations", "", false);
    assert!(written(&mut settings).contains("automation \"off\""));
}

#[test]
fn a_device_that_differs_wins_and_is_the_one_that_changes() {
    let mut settings = loaded(FILE);
    let here = at(query("font_size", Want::Count), Level::Device, "15");
    assert_eq!(settings.read(&here).unwrap().level, Some(Level::Device));
    assert_eq!(settings.write("font_size", "16", true), Written::Device);
    assert_eq!(yours(&settings, "font_size").as_deref(), Some("13"));
    let same = settings.read(&query("font_size", Want::Count)).unwrap();
    assert_eq!((same.value, same.level), (Value::Count(13), Some(Level::You)));
}

#[test]
fn a_theme_from_a_file_stays_on_the_device() {
    let mut settings = loaded(FILE);
    settings.themes_mut().set_files(&[("flush.kdl", FLUSH)]);
    assert_eq!(settings.write("theme", "Flush (Dark)", false), Written::Device);
    assert_eq!(settings.write("theme", "Far Manager", false), Written::You);
    settings.import(&Old { settings: &[("theme", "mine.wheelhouse_theme")], ..Old::default() });
    assert_eq!(yours(&settings, "theme").as_deref(), Some("Far Manager"));
}

static ONE_MORE: &[DefaultShortcut] = &[
    DefaultShortcut { command: "goto_line", mac: Some("main+g"), other: Some("main+g") },
    DefaultShortcut { command: "search_backwards", mac: Some("main+r"), other: Some("main+r") },
    DefaultShortcut { command: "fly", mac: Some("main+j"), other: Some("main+j") },
    DefaultShortcut { command: "dive", mac: Some("main+l"), other: Some("main+l") },
];

#[test]
fn a_new_default_shortcut_reaches_a_person_who_has_a_file() {
    let mut you = You::with_defaults(Platform::Other, ONE_MORE);
    you.load(Some(FILE));
    assert_eq!(keys(&you, "fly"), ["ctrl+j"]);
    // One whose keys the person gave to something else is theirs.
    let first = you.shortcuts().iter().find(|shortcut| shortcut.chord == chord("ctrl+l").unwrap());
    assert_eq!(first.unwrap().command, "goto_line");
    assert_eq!(you.save(Some(FILE)), None);
}

#[test]
fn a_shortcut_is_the_same_on_a_mac_unless_it_names_a_key_exactly() {
    let mut you = You::new(Platform::Mac);
    you.load(Some("shortcuts {\n    open add=\"ctrl+j\" remove=\"main+o\"\n    fly add=\"shift+main+k\"\n}\n"));
    assert_eq!(keys(&you, "open"), ["ctrl+j"]);
    assert_eq!(keys(&you, "fly"), ["super+shift+k"]);
    // Recorded with Cmd held, it is written for either.
    you.load(None);
    you.change_shortcut("fly", None, Chord::pressed("K", SUPER | SHIFT, Platform::Mac));
    assert!(you.save(None).unwrap().contains("fly add=\"main+shift+k\""));
    // One default, whatever its keys are here.
    for platform in [Platform::Mac, Platform::Other] {
        let mut you = You::new(platform);
        you.load(Some("shortcuts {\n    toggle_arrange remove=\"main+e\"\n}\n"));
        assert_eq!(keys(&you, "toggle_arrange"), [""; 0]);
    }
}

#[test]
fn shortcuts_change_are_removed_and_are_put_back() {
    let mut you = You::new(Platform::Other);
    let block = |you: &mut You| you.save(None).unwrap().split_once("shortcuts {\n").map(|(_, block)| block.to_owned());
    you.change_shortcut("goto_line", chord("ctrl+g"), chord("main+l"));
    assert_eq!(block(&mut you).as_deref(), Some("    goto_line remove=\"main+g\" add=\"main+l\"\n}\n"));
    you.change_shortcut("goto_line", chord("ctrl+l"), chord("alt+l"));
    assert_eq!(block(&mut you).as_deref(), Some("    goto_line remove=\"main+g\" add=\"alt+l\"\n}\n"));
    you.change_shortcut("open", chord("ctrl+o"), None);
    you.change_shortcut("goto_line", chord("alt+l"), chord("ctrl+g"));
    assert_eq!(block(&mut you).as_deref(), Some("    open remove=\"main+o\"\n}\n"));
    you.change_shortcut("open", None, chord("ctrl+o"));
    assert_eq!(block(&mut you), None);
    assert_eq!((keys(&you, "goto_line"), keys(&you, "open")), (vec!["ctrl+g".to_owned()], vec!["ctrl+o".to_owned()]));
    // Already there: nothing to say.
    you.change_shortcut("open", None, chord("main+o"));
    assert_eq!(block(&mut you), None);
}

#[test]
fn settings_has_the_macs_own_shortcut_unless_a_person_gave_it_away() {
    let all = |platform: Platform, text: Option<&str>| {
        let mut you = You::new(platform);
        you.load(text);
        ["user_settings", "next_panel", "prev_panel"].map(|command| keys(&you, command).join(" "))
    };
    assert_eq!(
        all(Platform::Mac, None),
        ["super+comma", "super+shift+period", "super+shift+comma"].map(|keys| chord(keys).unwrap().to_string())
    );
    assert_eq!(all(Platform::Other, None), ["ctrl+alt+s", "ctrl+comma", "ctrl+shift+comma"].map(|keys| chord(keys).unwrap().to_string()));
    let own = "shortcuts {\n    next_panel remove=\"main+comma\" add=\"main+j\"\n}\n";
    assert_eq!(all(Platform::Mac, Some(own))[1], "super+j");
    let mut you = You::new(Platform::Mac);
    you.load(Some("shortcuts {\n    open add=\"main+comma\"\n}\n"));
    let first = you.shortcuts().iter().find(|shortcut| Some(shortcut.chord) == chord("super+comma"));
    assert_eq!(first.unwrap().command, "open");
}

#[test]
fn unknown_settings_and_comments_are_kept() {
    let text = "// mine\nwarp_factor 9 level=\"high\" // fast\nanimations false // tired\n// next\nholodeck {\n    program \"beach\"\n}\nshortcuts {\n    // a note\n    engage add=\"main+shift+e\" hold=true\n}\n// end\n";
    let mut settings = loaded(text);
    assert_eq!(settings.you().problems(), []);
    settings.write("animations", "", false);
    settings.write("sidebar_tab_style", "body", false);
    settings.you_mut().change_shortcut("open", chord("ctrl+o"), None);
    let expected = text
        .replace("animations false // tired\n", "")
        .replace("shortcuts {", "sidebar_tab_style \"body\"\nshortcuts {")
        .replace("hold=true\n", "hold=true\n    open remove=\"main+o\"\n");
    assert_eq!(written(&mut settings), expected);
}

#[test]
fn a_mistake_is_reported_with_its_line_and_the_rest_loads() {
    for (line, bad, says) in [
        (6, "panel_gap 0.25 \"", "\"panel_gap 0.25 \"\" can't be read."),
        (6, "panel_gap = 0.25", "\"panel_gap = 0.25\" can't be read."),
        (6, "panel_gap wide", "\"panel_gap wide\" can't be read."),
        (6, "panel_gap \"wide\"", "Space between panels needs a number."),
        (6, "font_size 12.5", "Text size needs a whole number."),
        (6, "animations \"off\"", "Animations needs true or false."),
        (6, "tab_style \"\u{fffd}\"", "\"tab_style \"\u{fffd}\"\" can't be read."),
        (6, "}", "\"}\" can't be read."),
        (6, "theme_color \"text\" \"grey\"", "a theme color needs its name and a color, such as \"text\" \"#e5e5e5ff\"."),
    ] {
        for ending in ["\n", "\r\n"] {
            let text = FILE.replace("panel_gap 0.25", bad).replace('\n', ending);
            let mut settings = loaded(&text);
            assert_eq!(settings.you().problems(), [Problem { line, message: says.into(), stops_saving: true }]);
            assert_eq!(yours(&settings, "tab_style").as_deref(), Some("line"));
            assert_eq!(keys(settings.you(), "goto_line"), ["ctrl+l"]);
            // It survives a change, which is in use all the same.
            settings.write("animations", "0", false);
            assert_eq!(yours(&settings, "animations").as_deref(), Some("0"));
            assert_eq!(settings.you_mut().save(Some(&text)), None);
            assert!(settings.you().unsaved());
        }
    }
    let settings = loaded(&FILE.replace("main+l", "main+banana").replace("font_size 13", "font_size big"));
    assert_eq!(
        settings.you().report("you.kdl").unwrap(),
        "you.kdl, line 3: \"font_size big\" can't be read.\nThe rest is in use, and nothing is saved there until it's fixed. There is 1 more like it."
    );
    assert_eq!(settings.you().problems()[1].line, 10);
    let settings = loaded(FILE.trim_end().trim_end_matches('}'));
    assert_eq!(settings.you().problems()[0].line, 9);
    assert_eq!(keys(settings.you(), "goto_line"), ["ctrl+l"]);
}

#[test]
fn a_file_changed_meanwhile_is_read_again_before_it_is_written() {
    let mut settings = loaded(FILE);
    settings.write("tab_style", "body", false);
    settings.you_mut().change_shortcut("open", chord("ctrl+o"), None);
    let now = FILE.replace("font_size 13", "font_size 14");
    let text = settings.you_mut().save(Some(&now)).unwrap();
    assert_eq!(
        text,
        now.replace("tab_style \"line\"", "tab_style \"body\"").replace("main+r\"\n", "main+r\"\n    open remove=\"main+o\"\n")
    );
    assert_eq!(yours(&settings, "font_size").as_deref(), Some("14"));
    // A mistake fixed while Wheelhouse runs lets what was changed be saved.
    let mut settings = loaded(&FILE.replace("13", "thirteen"));
    settings.write("tab_style", "body", false);
    assert_eq!(settings.you_mut().save(Some(FILE)).unwrap(), FILE.replace("\"line\"", "\"body\""));
}

#[test]
fn old_settings_come_over_as_what_differs_from_the_defaults() {
    // As an old file has them: every default shortcut there was, less two
    // that are newer or were removed, one changed, and one that never worked.
    let mut shortcuts: Vec<_> = DEFAULTS
        .iter()
        .filter_map(|default| Some((default.command, default.chord(Platform::Other)?.on(Platform::Other))))
        .filter(|(command, _)| !["toggle_arrange", "new", "goto_line"].contains(command))
        .collect();
    shortcuts.push(("goto_line", chord("main+l").unwrap()));
    shortcuts.push(("fly", chord("ctrl+f").unwrap()));
    let mut settings = Settings::default();
    settings.import(&Old {
        settings: &[
            ("panel_gap", "0.75"),
            ("panel_ground", "0"),
            ("animations", "1"),
            ("tab_width", "0x4"),
            ("overview_grid_packing", "treemap"),
            ("row_padding", "wide"),
            ("automation", "off"),
            ("current_path", "/tmp"),
            ("crt_curvature", "0.25f"),
        ],
        colors: &[("text", 0xe5e5e5ff)],
        shortcuts: &shortcuts,
    });
    let expected = concat!(
        "// What you've changed in Wheelhouse. Anything not here has its default.\n",
        "panel_ground false\noverview_grid_packing \"treemap\"\ncrt_curvature 0.25\ntheme_color \"text\" \"#e5e5e5ff\"\n\n",
        "shortcuts {\n    goto_line add=\"main+l\"\n}\n"
    );
    assert_eq!(written(&mut settings), expected);
    assert_eq!(keys(settings.you(), "new"), ["ctrl+n"]);
    assert_eq!(settings.you().colors(), [("text".to_owned(), 0xe5e5e5ff)]);
    // Nothing to carry over is still said, so it isn't looked for again.
    let mut settings = Settings::default();
    settings.import(&Old::default());
    assert!(settings.you().unsaved());
}

#[test]
fn every_default_shortcut_names_a_key_and_no_two_share_one() {
    for platform in [Platform::Mac, Platform::Other] {
        let you = You::new(platform);
        let named = DEFAULTS.iter().filter(|default| if platform == Platform::Mac { default.mac } else { default.other }.is_some()).count();
        assert_eq!(you.shortcuts().len(), named);
        let chords: HashSet<_> = you.shortcuts().iter().map(|shortcut| shortcut.chord).collect();
        assert_eq!(chords.len(), named);
    }
    assert!(KEYS.iter().all(|key| Chord::parse(key).is_some_and(|chord| chord.to_string() == *key)));
}

#[test]
fn what_someone_chose_as_their_welcome_background_is_carried_over() {
    let read = |text: &str| {
        let mut settings = Settings::default();
        settings.you_mut().load(Some(text));
        settings
    };
    for (old, background, moves) in [
        ("still:eddy", Some("eddy"), Some("0")),
        ("copper", Some("copper"), None),
        ("off", Some("off"), None),
        ("lava", None, None),
        ("", None, None),
    ] {
        let mut settings = read(&format!("// Mine.\nwelcome_background \"{old}\"\nfont_size 13\n"));
        assert_eq!((settings.you().get("background"), settings.you().get("background_moves")), (background, moves), "{old}");
        assert!(settings.you().problems().is_empty() && !settings.you().unsaved(), "{old}");
        // The next save has it in the newer lines, and nothing else is lost.
        settings.you_mut().set("font_size", Some("14"));
        let saved = settings.you_mut().save(Some(&format!("// Mine.\nwelcome_background \"{old}\"\nfont_size 13\n"))).unwrap();
        assert!(!saved.contains("welcome") && saved.starts_with("// Mine.\n") && saved.contains("font_size 14"), "{saved}");
        assert_eq!(read(&saved).you().get("background"), background);
        // Their Background can go back to the theme's.
        settings.you_mut().set("background", None);
        assert_eq!(settings.you().get("background"), None);
        // An older user file says the same.
        let mut imported = Settings::default();
        imported.import(&Old { settings: &[("welcome_background", old)], ..Old::default() });
        assert_eq!((imported.you().get("background"), imported.you().get("background_moves")), (background, moves), "{old}");
    }
    let newer = read("background \"spool\"\nwelcome_background \"still:eddy\"\n");
    assert_eq!((newer.you().get("background"), newer.you().get("background_moves")), (Some("spool"), None));
}
