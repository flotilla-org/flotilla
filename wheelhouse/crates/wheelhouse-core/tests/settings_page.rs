//! Settings' pages, and changing what is on them, through the core's public
//! calls. The host here is a map of what this device holds of its own.
use std::collections::BTreeMap;

use rigging_question::{Kind, Question};
use wheelhouse_core::settings::screen::{More, Screen, View, EVERY_COLOR};
use wheelhouse_core::settings::{footer, Change, Keep, Page, Settings};

const PAGES: [Page; 8] = [Page::Theme, Page::Text, Page::Window, Page::Sidebar, Page::Terminal, Page::Keys, Page::Overview, Page::Privacy];
const HEAD: &str = "// What you've changed in Wheelhouse. Anything not here has its default.\n";

#[derive(Default)]
struct App {
    settings: Settings,
    screen: Screen,
    held: BTreeMap<String, String>,
    /// The person's file, as last written.
    file: String,
}

impl App {
    /// As it starts with the person's file as `text`.
    fn with(text: &str) -> Self {
        let mut app = Self::default();
        app.settings.you_mut().load(Some(text));
        app.file = text.to_owned();
        app
    }

    /// The person's file, saved, and an app started again with it and the
    /// same device.
    fn restarted(mut self) -> (Self, String) {
        let text = self.settings.you_mut().save(None).unwrap_or(self.file);
        let mut app = Self::with(&text);
        app.held = std::mem::take(&mut self.held);
        (app, text)
    }

    fn change(&mut self, key: &str, change: Change) {
        let host = self.held.get(key).cloned().unwrap_or_default();
        let kept = self.settings.change(key, change, &host).unwrap();
        self.keep(kept);
    }

    fn keep(&mut self, kept: Vec<Keep>) {
        for Keep { key, value } in kept {
            match value.is_empty() {
                true => self.held.remove(&key),
                false => self.held.insert(key, value),
            };
        }
    }

    /// Saves what is seen as the theme `name`, and chooses it.
    fn save_theme(&mut self, name: &str) {
        let held = |key: &str| self.held.get(key).map_or("", String::as_str);
        let (file, text) = self.settings.save_theme(name, held).unwrap();
        self.settings.themes_mut().set_files(&[(&file, &text)]);
        let kept = self.settings.choose_saved(name, held).unwrap();
        self.keep(kept);
        self.follow();
    }

    /// The window is drawn in the theme the person has.
    fn follow(&mut self) {
        let theme = self.held.get("theme").cloned().or_else(|| self.settings.text("theme")).unwrap();
        self.settings.themes_mut().follow(&theme);
    }

    fn view(&self) -> View {
        self.screen.view(&self.settings, "Fleet", |key| self.held.get(key).map_or("", String::as_str))
    }

    fn open(&mut self, page: Page) -> View {
        self.screen.open(page);
        self.view()
    }

    /// The row `key`, on whichever page has it, and what its ⋯ menu offers.
    fn row(&mut self, key: &str) -> (Question, Vec<More>) {
        for page in PAGES.into_iter().chain([Page::Project]) {
            let view = self.open(page);
            let mut rows = view.groups.into_iter().flat_map(|group| group.questions).zip(view.more);
            if let Some(row) = rows.find(|(question, _)| question.name == key) {
                return row;
            }
        }
        panic!("{key} is on no page");
    }

    /// A row's value, where it comes from, and what undoing gives.
    fn says(&mut self, key: &str) -> (String, String, Option<String>) {
        let (question, _) = self.row(key);
        (question.value, question.source, question.undo)
    }
}

fn says(value: &str, source: &str, undo: Option<&str>) -> (String, String, Option<String>) {
    (value.to_owned(), source.to_owned(), undo.map(str::to_owned))
}

#[test]
fn a_change_applies_at_once_and_undo_takes_back_the_last() {
    let mut app = App::with("panel_gap 0.25\n");
    assert_eq!(app.says("panel_gap"), says("0.25", "You", Some("0.75")));
    app.change("panel_gap", Change::To("0.5"));
    assert_eq!(app.says("panel_gap"), says("0.5", "You", Some("0.25")));
    // A drag is one change.
    for along in ["0.4", "0.3", "0.1"] {
        app.change("panel_gap", Change::Along(along));
    }
    assert_eq!(app.says("panel_gap"), says("0.1", "You", Some("0.25")));
    app.change("panel_gap", Change::Undo);
    assert_eq!(app.says("panel_gap"), says("0.25", "You", Some("0.75")));
    // Before that there is only the theme's.
    app.change("panel_gap", Change::Undo);
    assert_eq!(app.says("panel_gap"), says("0.75", "From the theme", None));
    // Putting one back to its default is a change like any other.
    app.change("tab_gap", Change::To("0.1"));
    app.change("tab_gap", Change::To(""));
    assert_eq!(app.says("tab_gap"), says("0.4", "Default", Some("0.1")));
    app.change("tab_gap", Change::Undo);
    assert_eq!(app.says("tab_gap"), says("0.1", "You", Some("0.4")));
    assert!(app.settings.change("tab_gap", Change::To("wide"), "").is_err());
    assert_eq!(app.says("tab_gap"), says("0.1", "You", Some("0.4")));
}

#[test]
fn a_drag_after_another_settings_change_is_a_change_of_its_own() {
    let mut app = App::default();
    app.change("tab_gap", Change::To("0.1"));
    app.change("animations", Change::To("false"));
    app.change("tab_gap", Change::Along("0.2"));
    app.change("tab_gap", Change::Along("0.3"));
    app.change("tab_gap", Change::Undo);
    assert_eq!(app.says("tab_gap").0, "0.1");
}

#[test]
fn a_setting_can_differ_on_this_device_and_be_the_same_again() {
    let mut app = App::with("tab_gap 0.1\n");
    assert_eq!(app.row("tab_gap").1, [More::OnlyHere, More::Default, More::CopyName]);
    app.change("tab_gap", Change::OnlyHere);
    app.change("tab_gap", Change::To("0.2"));
    assert_eq!(app.says("tab_gap"), says("0.2", "Only on this device", Some("0.1")));
    assert_eq!(app.row("tab_gap").1, [More::Everywhere, More::CopyName]);
    let (mut app, text) = app.restarted();
    assert_eq!(text, "tab_gap 0.1\n", "nothing changed for the others");
    assert_eq!(app.says("tab_gap"), says("0.2", "Only on this device", Some("0.1")));
    app.change("tab_gap", Change::Everywhere);
    assert_eq!(app.says("tab_gap"), says("0.1", "You", Some("0.2")));
    app.change("tab_gap", Change::Undo);
    assert_eq!(app.says("tab_gap").1, "Only on this device");
    // One that is only ever a device's has nothing to be the same as.
    app.change("automation", Change::To("off"));
    assert_eq!(app.says("automation"), says("off", "Only on this device", Some("full")));
    assert_eq!(app.row("automation").1, [More::Default, More::CopyName]);
}

#[test]
fn the_footers_shortcuts_are_there_after_a_restart() {
    let shown = |app: &App| {
        let saved = app.held.get(footer::SETTING).cloned().or_else(|| app.settings.text(footer::SETTING)).unwrap();
        (footer::shown(&saved).collect::<Vec<_>>(), saved)
    };
    let put = |app: &mut App, command: &str, to: Option<usize>| {
        let saved = shown(app).1;
        app.change(footer::SETTING, Change::To(&footer::put(&saved, command, to)));
    };
    let mut app = App::default();
    assert_eq!(shown(&app).0, ["user_settings"]);
    put(&mut app, "connect", Some(9));
    put(&mut app, "new", Some(0));
    let (mut app, text) = app.restarted();
    assert_eq!(text, format!("{HEAD}footer_shortcuts \"new user_settings connect\"\n"));
    assert_eq!(shown(&app).0, ["new", "user_settings", "connect"]);
    assert_eq!(app.says(footer::SETTING).0, "New, Settings, Connect to Your Fleet");
    // Settings stays, and the default is no change.
    put(&mut app, "user_settings", None);
    put(&mut app, "connect", None);
    assert_eq!(shown(&app).0, ["new", "user_settings"]);
    app.change(footer::SETTING, Change::Undo);
    assert_eq!(shown(&app).0, ["new", "user_settings", "connect"]);
    put(&mut app, "connect", None);
    put(&mut app, "new", None);
    let (mut app, text) = app.restarted();
    assert_eq!(text, HEAD);
    // This device's alone.
    app.change(footer::SETTING, Change::OnlyHere);
    put(&mut app, "open_inbox", Some(1));
    assert_eq!(app.says(footer::SETTING), says("Settings, Inbox", "Only on this device", Some("user_settings")));
    let (mut app, text) = app.restarted();
    assert_eq!((text.as_str(), shown(&app).0), (HEAD, vec!["user_settings", "open_inbox"]));
    app.change(footer::SETTING, Change::Everywhere);
    assert_eq!(shown(&app).0, ["user_settings"]);
}

#[test]
fn a_footer_command_this_build_does_not_know_is_kept_and_not_shown() {
    let saved = "engage new warp user_settings new";
    assert_eq!(footer::shown(saved).collect::<Vec<_>>(), ["new", "user_settings"]);
    assert_eq!(footer::put(saved, "connect", Some(1)), "engage new warp connect user_settings new");
    assert_eq!(footer::put(saved, "new", None), "engage warp user_settings");
    assert_eq!(footer::put(saved, "engage", None), saved);
    assert_eq!(footer::shown("engage").collect::<Vec<_>>(), ["user_settings"]);
}

#[test]
fn a_removed_name_in_the_file_is_kept_and_says_nothing() {
    let text = format!("{HEAD}workspace_animations false\nanimation_speed 0.5\ntab_width 4 // mine\ncursor_trail \"no\"\n");
    let mut app = App::with(&text);
    assert_eq!(app.settings.you().problems(), []);
    app.screen.search("workspace_animations");
    assert_eq!(app.view().groups, []);
    app.change("animations", Change::To("0"));
    let (_, saved) = app.restarted();
    assert_eq!(saved, format!("{text}animations false\n"));
}

#[test]
fn each_page_shows_its_own_and_a_search_finds_on_all_of_them() {
    let mut app = App::default();
    let mut names = vec![];
    for page in PAGES {
        let view = app.open(page);
        assert_eq!(view.title, page.title());
        assert!(view.whose[0].pages.iter().all(|tab| tab.open == (tab.page == page)));
        assert_eq!(view.more.len(), view.groups.iter().map(|group| group.questions.len()).sum::<usize>());
        names.extend(view.groups.into_iter().flat_map(|group| group.questions).map(|question| question.name));
    }
    let mut once = names.clone();
    once.sort();
    once.dedup();
    assert_eq!(once.len(), names.len(), "each is on one page");
    let whose: Vec<_> = app.view().whose.iter().map(|whose| (whose.title, whose.pages.len())).collect();
    assert_eq!(whose, [("You", 8), ("Projects", 1)], "no fleet has anything to set yet");

    app.screen.search("tab");
    let found = app.view();
    let titles: Vec<_> = found.groups.iter().map(|group| group.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Theme · Colors",
            "Theme · Shape",
            "Window and panels · Panels",
            "Sidebar and tabs · Sidebar",
            "Sidebar and tabs · Tabs",
            "Sidebar and tabs · Tool strip"
        ]
    );
    assert!(found.whose[0].pages.iter().all(|tab| !tab.open));
    // By what a choice is called, too.
    app.screen.search("Raised");
    assert_eq!(app.view().groups.iter().flat_map(|group| &group.questions).count(), 2);
    app.screen.search("no such thing");
    assert_eq!((app.view().groups.len(), app.view().about.as_str()), (0, "Nothing is called \"no such thing\"."));
    app.screen.search("");
    assert_eq!(app.view().title, "Privacy and access");
}

#[test]
fn a_setting_with_a_few_values_is_a_choice() {
    let mut app = App::default();
    for name in ["tab_style", "glass", "overview_view_mode", "agent_opens_as", "automation", "accessibility"] {
        let (question, _) = app.row(name);
        assert_eq!(question.kind, Kind::One, "{name}");
        assert!(question.choices.iter().any(|choice| question.is_chosen(choice)), "{name}");
    }
    assert_eq!(app.row("tab_style").0.shown(), "Soft fill");
}

#[test]
fn a_color_is_changed_over_the_theme_and_what_follows_from_it_follows() {
    let mut app = App::default();
    let accent = "theme_color focus border";
    let theirs = app.says(accent).0;
    assert_eq!(app.says(accent), says(&theirs, "From the theme", None));
    app.change(accent, Change::To("#ff0000"));
    app.change(accent, Change::Along("#ff8800"));
    assert_eq!(app.says(accent), says("#ff8800ff", "You", Some(&theirs)));
    let view = app.open(Page::Theme);
    assert_eq!(view.pictures.len(), 5);
    app.screen.toggle_every_color();
    let (cursor, _) = app.row("theme_color cursor");
    assert_eq!((cursor.value.as_str(), cursor.source.as_str()), ("#ff8800ff", "From the theme"));
    // Another theme has it too, and it is one line in the file.
    app.change("theme", Change::To("Solarized (Light)"));
    app.settings.themes_mut().follow("Solarized (Light)");
    assert_eq!(app.says(accent).0, "#ff8800ff");
    let text = app.settings.you_mut().save(None).unwrap();
    assert_eq!(text, format!("{HEAD}theme_color \"focus border\" \"#ff8800ff\"\ntheme \"Solarized (Light)\"\n"));
    app.change(accent, Change::Undo);
    assert_eq!(app.says(accent).1, "From the theme");
    assert!(app.settings.change(accent, Change::To("red"), "").is_err());
    assert!(app.row(EVERY_COLOR).0.value == "Hide");
}

#[test]
fn a_theme_saved_from_what_is_seen_looks_the_same() {
    let mut app = App::default();
    app.change("theme_color focus border", Change::To("#ff0000ff"));
    app.change("tab_style", Change::To("line"));
    fn held(key: &str) -> &'static str {
        match key {
            "panel_gap" => "0.125",
            "tool_strip_wide" => "1",
            _ => "",
        }
    }
    let (file, text) = app.settings.save_theme(" My own ", held).unwrap();
    assert_eq!(file, "my_own.kdl");
    assert_eq!(app.settings.themes_mut().set_files(&[(&file, &text)]).as_deref(), Some(""));
    let taken = |name: &str| Err(format!("There is already a theme or a theme file called \"{name}\"."));
    assert_eq!(app.settings.save_theme("my own", held), taken("my own"));
    let mut other = App::default();
    other.settings.themes_mut().set_files(&[("Pink.kdl", "theme \"Rose\" based-on=\"Default\"")]);
    assert_eq!(other.settings.save_theme("Pink", held), taken("Pink"));
    assert!(app.settings.save_theme("  ", held).is_err());
    let mut fresh = App::default();
    fresh.settings.themes_mut().set_files(&[(&file, &text)]);
    fresh.settings.themes_mut().follow("My own");
    assert_eq!(fresh.says("theme_color focus border"), says("#ff0000ff", "From the theme", None));
    assert_eq!(fresh.says("panel_gap"), says("0.125", "From the theme", None));
    assert_eq!(fresh.says("tool_strip_wide"), says("true", "From the theme", None));
    assert_eq!(fresh.row("tab_style").0.value, "line");
}

#[test]
fn saving_a_theme_chooses_it_and_moves_what_is_in_it() {
    let accent = "theme_color focus border";
    let mut app = App::with("tab_gap 0.1\n");
    app.follow();
    let blue = app.says(accent).0;
    app.change(accent, Change::To("#ff4fa3ff"));
    app.change("tab_style", Change::To("line"));
    app.change("panel_gap", Change::OnlyHere);
    app.change("panel_gap", Change::To("0.125"));
    let seen = |app: &mut App| [accent, "tab_style", "panel_gap"].map(|key| app.says(key));
    let before = seen(&mut app);
    app.save_theme("Trial pink");
    let theirs = |value: &str| says(value, "From the theme", None);
    assert_eq!(app.row("theme").0.shown(), "Trial pink");
    assert_eq!(seen(&mut app), [theirs("#ff4fa3ff"), theirs("line"), theirs("0.125")]);
    assert_eq!(app.says("tab_gap").1, "You", "a theme has no say in it");
    assert_eq!(app.held.keys().collect::<Vec<_>>(), ["theme"]);

    // Another theme is as it is.
    app.change("theme", Change::To("Solarized (Light)"));
    app.follow();
    assert_eq!(app.says(accent).1, "From the theme");
    assert_ne!(app.says(accent).0, "#ff4fa3ff");
    app.change("theme", Change::Undo);
    app.follow();
    assert_eq!((app.row("theme").0.shown(), app.says(accent)), ("Trial pink", theirs("#ff4fa3ff")));

    // One Undo takes back the choice and all that moved with it.
    let mut app = App::with("tab_gap 0.1\n");
    app.follow();
    app.change(accent, Change::To("#ff4fa3ff"));
    app.change("tab_style", Change::To("line"));
    app.change("panel_gap", Change::OnlyHere);
    app.change("panel_gap", Change::To("0.125"));
    app.save_theme("Trial pink");
    app.change("theme", Change::Undo);
    app.follow();
    assert_eq!(app.row("theme").0.shown(), "Default (Dark)");
    let values = |rows: [(String, String, Option<String>); 3]| rows.map(|(value, source, _)| (value, source));
    assert_eq!(values(seen(&mut app)), values(before));
    let (_, text) = app.restarted();
    assert!(text.contains("#ff4fa3ff") && text.contains("tab_style \"line\""), "{text}");

    // What was changed again since stays.
    let mut app = App::default();
    app.change(accent, Change::To("#ff4fa3ff"));
    app.change("tab_style", Change::To("line"));
    app.save_theme("Trial pink");
    app.change(accent, Change::To("#00ff00ff"));
    app.change("theme", Change::Undo);
    app.follow();
    assert_eq!((app.says(accent).0.as_str(), app.says("tab_style").0.as_str()), ("#00ff00ff", "line"));
    app.change(accent, Change::To(""));
    assert_eq!(app.says(accent).0, blue);
    assert!(app.settings.choose_saved("No such theme", |_| "").is_err());
}

#[test]
fn a_change_kept_on_this_device_leaves_the_others_as_they_were() {
    let mut app = App::with("tab_gap 0.1\n");
    // Nothing changed since it started: everywhere's stays.
    app.change("tab_gap", Change::OnlyHere);
    assert_eq!((app.settings.you().get("tab_gap"), app.held["tab_gap"].as_str()), (Some("0.1"), "0.1"));
    app.change("tab_gap", Change::Undo);
    app.change("tab_gap", Change::To("0.3"));
    app.change("hover_cards_outside_sidebar", Change::To("true"));
    let (gap, rail) = (app.says("tab_gap"), app.says("hover_cards_outside_sidebar"));
    app.change("tab_gap", Change::OnlyHere);
    app.change("hover_cards_outside_sidebar", Change::OnlyHere);
    assert_eq!((app.settings.you().get("tab_gap"), app.settings.you().get("hover_cards_outside_sidebar")), (Some("0.1"), None));
    assert_eq!(app.says("tab_gap"), says("0.3", "Only on this device", Some("0.3")));
    assert_eq!(
        (app.says("hover_cards_outside_sidebar").0.as_str(), app.says("hover_cards_outside_sidebar").1.as_str()),
        ("true", "Only on this device")
    );
    // Undo takes it back whole.
    app.change("tab_gap", Change::Undo);
    app.change("hover_cards_outside_sidebar", Change::Undo);
    assert_eq!((app.says("tab_gap").0, app.says("tab_gap").1), (gap.0, gap.1));
    assert_eq!((app.says("hover_cards_outside_sidebar").0, app.says("hover_cards_outside_sidebar").1), (rail.0, rail.1));
    assert_eq!(app.held, BTreeMap::new());
    // Kept here, then the same as everywhere: what the others have.
    app.change("tab_gap", Change::To("0.2"));
    app.change("tab_gap", Change::OnlyHere);
    let (mut app, text) = app.restarted();
    assert!(text.contains("tab_gap 0.3\n"), "{text}");
    app.change("tab_gap", Change::Everywhere);
    assert_eq!(app.says("tab_gap").0, "0.3");
}

#[test]
fn a_projects_theme_is_on_its_page() {
    let mut app = App::default();
    let view = app.open(Page::Project);
    assert_eq!((view.title.as_str(), view.groups[0].questions.len()), ("Fleet", 2));
    assert_eq!(app.row("project.theme").0.shown(), "Everyone's own");
    app.change("project.theme", Change::To("Far Manager"));
    assert_eq!(app.held.get("project.theme").map(String::as_str), Some("Far Manager"));
    assert_eq!(app.row("project.theme").1, [More::Default, More::CopyName]);
    app.change("project.theme", Change::Undo);
    assert_eq!(app.held.get("project.theme"), None);
    app.screen.open(Page::Project);
    assert_eq!(app.screen.view(&app.settings, "", |_| "").whose.len(), 1);
}
