use std::ops::Range;

use super::*;
use crate::settings::{Change, Level, Settings, LEVELS};

const THEMES: [&str; 3] = ["Default (Dark)", "Solarized (Dark)", "Solarized (Light)"];

fn saved<'a>(name: &str, text: &'a [(&'static str, &'a str)]) -> Query<'a> {
    let (name, value) = text.iter().find(|(of, _)| *of == name).copied().unwrap_or(("", ""));
    let mut levels = [None; LEVELS.len()];
    levels[Level::Device as usize] = Some(value);
    levels[Level::You as usize] = Some("");
    Query { name, want: Want::Text, kind: "user", shape: None, levels, own: true, declared: None }
}

/// The user's settings, with `text` saved.
fn settings(query: &str, text: &[(&'static str, &str)]) -> List {
    let mut list = List::default();
    list.begin(query);
    let settings = Settings::default();
    list.settings("user", 1, |name| settings.with_you(&Query { name: find_name(name), ..saved(name, text) }));
    list
}

fn find_name(name: &str) -> &'static str {
    settings::listed("user").find(|setting| setting.name == name).unwrap().name
}

fn named(rows: usize) -> List {
    let mut list = List::default();
    list.begin("");
    fill(&mut list, 0..rows);
    list
}

fn fill(list: &mut List, ids: Range<usize>) {
    for id in ids {
        let id = id.to_string();
        list.item(RowKind::View, Item { id: &id, label: &id, ..Item::default() });
    }
}

fn row<'a>(list: &'a List, id: &str) -> &'a Row {
    list.rows().iter().find(|row| list.text(&row.id) == id).unwrap()
}

#[test]
fn a_query_matches_each_of_its_words_in_one_text() {
    for (query, text, places) in [
        ("", "Open", Some(vec![])),
        ("  ", "Open", Some(vec![])),
        ("size font", "Font Size", Some(vec![5..9, 0..4])),
        ("tab tab", "Next Tab", None),
        ("tab tab", "Tab to tab", Some(vec![0..3, 7..10])),
        ("a/b", r"x\A\B", Some(vec![Range { start: 2, end: 5 }])),
        ("\u{2026}", "Open", None),
        ("longer", "long", None),
    ] {
        assert_eq!(matches(query, text), places.is_some(), "{query:?} in {text:?}");
        if let Some(places) = places {
            assert_eq!(find(query, text).to_vec(), places, "{query:?} in {text:?}");
        }
    }
}

#[test]
fn a_command_matches_by_any_one_of_its_texts() {
    let count = |query: &str| {
        let mut list = List::default();
        list.begin(query);
        let item = Item { id: "open_tab", label: "New Tab", about: "Opens a view.", ..Item::default() };
        list.command(item, "browser", ["Ctrl + T"]);
        list.rows().len()
    };
    assert_eq!(["tab", "opens", "BROWSER", "ctrl", "open_tab", "tab opens"].map(count), [1, 1, 1, 1, 0, 0]);
}

#[test]
fn a_setting_shows_its_value_and_what_it_was_saved_as_when_that_cannot_be_read() {
    let list =
        settings("", &[("font_size", "14"), ("panel_gap", "0.1+0.1"), ("animations", "0"), ("theme", "Mine"), ("row_padding", ".3")]);
    let shown = |id: &str| {
        let row = row(&list, id);
        (list.text(&row.value), list.text(&row.typed), row.reverts)
    };
    assert_eq!(shown("font_size"), ("14", "14", false));
    assert_eq!(shown("panel_gap"), ("0.1+0.1 (0.75)", "0.1+0.1", false));
    assert_eq!(shown("tab_height"), ("3.0", "3.0", false));
    assert_eq!(shown("row_padding"), ("0.3", ".3", false));
    assert_eq!(shown("animations"), ("false", "false", false));
    assert_eq!(shown("theme"), ("Mine", "Mine", false));
}

#[test]
fn a_setting_is_listed_only_while_the_switch_it_depends_on_is_off() {
    let listed = |auto: &'static str| {
        let mut list = List::default();
        list.begin("");
        list.settings("binary", 1, |name| {
            let mut levels = [None; LEVELS.len()];
            levels[Level::View as usize] = Some(if name == "auto_columns" { auto } else { "" });
            let name = settings::listed("binary").find(|setting| setting.name == name).unwrap().name;
            Query { name, want: Want::Text, kind: "binary", shape: None, levels, own: true, declared: None }
        });
        list.rows().iter().any(|row| list.text(&row.id) == "num_columns")
    };
    assert_eq!([listed("0"), listed("1")], [true, false]);
}

#[test]
fn a_moved_control_writes_a_value_in_its_range() {
    let mut list = settings("", &[]);
    let at = |list: &List, id: &str| list.rows().iter().position(|row| list.text(&row.id) == id).unwrap();
    let (switch, count, amount, text) = (at(&list, "animations"), at(&list, "font_size"), at(&list, "tab_height"), at(&list, "theme"));
    assert_eq!(list.moved(switch, 0.0), Some("0"));
    assert_eq!(list.moved(count, 0.0), Some("6"));
    assert_eq!(list.moved(count, 7.0), Some("72"));
    assert_eq!(list.moved(amount, 1.0), Some("5.000000"));
    assert_eq!(list.moved(text, 0.5), None);
}

#[test]
fn a_theme_is_saved_only_as_the_name_of_one() {
    let list = settings("theme", &[]);
    let at = list.rows().iter().position(|row| list.text(&row.id) == "theme").unwrap();
    let typed = |text, finished| list.typed(at, text, finished, THEMES.into_iter());
    assert_eq!(typed("sol", false), None);
    assert_eq!(typed("Solarized (Light)", false), Some("Solarized (Light)"));
    assert_eq!(typed("sol", true), Some("Solarized (Dark)"));
    assert_eq!(typed("nothing", true), None);
    assert_eq!(typed("", true), None);
}

#[test]
fn one_of_a_few_values_is_saved_only_as_one_of_them() {
    let list = settings("tab_style", &[]);
    let at = list.rows().iter().position(|row| list.text(&row.id) == "tab_style").unwrap();
    let typed = |text, finished| list.typed(at, text, finished, THEMES.into_iter());
    assert_eq!([typed("li", false), typed("line", false), typed("Raised", false)], [None, Some("line"), Some("segmented")]);
    assert_eq!([typed("soft", true), typed("wavy", true), typed("", true)], [Some("pill"), None, Some("")]);
}

#[test]
fn the_selection_goes_round_through_none_and_a_page_stops_at_the_ends() {
    let mut list = named(3);
    let mut step = |rows| {
        list.step(rows, false);
        list.selected().map(|(_, row)| row)
    };
    assert_eq!([1, 1, 1, 1, 1, -1, -1].map(&mut step), [Some(0), Some(1), Some(2), None, Some(0), None, Some(2)]);
    list.page(-10, false);
    assert_eq!(list.selected(), Some((0..1, 0)));
    list.page(10, true);
    assert_eq!(list.selected(), Some((0..3, 2)));
    assert_eq!(list.chosen(), None);
}

#[test]
fn the_selection_stays_on_its_row_until_the_query_changes() {
    let mut list = named(3);
    assert_eq!(list.chosen(), Some(0));
    list.select(Some(2), false);
    list.begin("");
    fill(&mut list, 1..5);
    assert_eq!(list.chosen(), Some(1));
    list.begin("");
    fill(&mut list, 3..5);
    assert_eq!(list.selected(), None);
    list.begin("4");
    fill(&mut list, 1..5);
    assert_eq!((list.rows().len(), list.selected()), (1, None));
}

#[test]
fn a_folder_opens_by_its_path() {
    let mut list = List::default();
    let folder = Item { id: "/a", label: "a", ..Item::default() };
    list.begin("/");
    assert!(!list.file(true, folder, "", 0));
    let key = list.rows()[0].key;
    list.set_open(key, true);
    list.begin("/");
    assert!(list.file(true, folder, "", 0));
    assert!(!list.file(false, folder, "", 0));
    assert!(!list.file(true, folder, "b", 0));
    assert_eq!(list.rows().len(), 2);
}

#[test]
fn a_setting_says_where_its_value_comes_from_and_whether_this_device_differs() {
    let mut you = settings::Settings::default();
    you.change("tab_style", Change::To("line"), "").unwrap();
    you.change("panel_gap", Change::To("0.5"), "").unwrap();
    let own = [("panel_gap", "0.25"), ("code_font", "mono.ttf")];
    let mut list = List::default();
    list.begin("");
    list.settings("user", 1, |name| you.with_you(&Query { name: find_name(name), ..saved(name, &own) }));
    let shown = |id: &str| {
        let row = row(&list, id);
        (list.text(&row.value), row.from, row.here, row.reverts)
    };
    assert_eq!(shown("panel_gap"), ("0.25", "Only on this device", Here::Differs, false));
    assert_eq!(shown("tab_style"), ("line", "You", Here::CanDiffer, true));
    assert_eq!(shown("tab_gap"), ("0.4", "Default", Here::CanDiffer, false));
    assert_eq!(shown("code_font"), ("mono.ttf", "Only on this device", Here::Nothing, true));
    // A window without a size of its own says whose it has.
    let mut levels = [None; LEVELS.len()];
    (levels[Level::Window as usize], levels[Level::Device as usize], levels[Level::You as usize]) = (Some(""), Some(""), Some(""));
    you.change("font_size", Change::To("13"), "").unwrap();
    list.begin("");
    list.settings("window", 1, |name| {
        let name = settings::listed("window").find(|setting| setting.name == name).unwrap().name;
        you.with_you(&Query { name, want: Want::Text, kind: "window", shape: None, levels, own: true, declared: None })
    });
    let row = row(&list, "font_size");
    assert_eq!((list.text(&row.value), row.from, row.here, row.reverts), ("13", "You", Here::Nothing, false));
}

#[test]
fn tables_found_by_label_come_before_those_found_by_what_they_hold() {
    let mut list = List::default();
    list.begin("quay");
    for (owner, label, about) in [
        (1, "Berths", "Linked to Quays"),
        (1, "Quays", ""),
        (1, "Ships", "The ships at each quay"),
        (1, "Quay log", ""),
        (1, "Moods", ""),
        (2, "Quays", "Another server's"),
    ] {
        list.table(Item { owner, id: label, label, about });
    }
    let labels: Vec<_> = list.rows().iter().map(|row| (row.owner, list.text(&row.label))).collect();
    assert_eq!(labels, [(1, "Quays"), (1, "Quay log"), (1, "Berths"), (1, "Ships"), (2, "Quays")]);
}
