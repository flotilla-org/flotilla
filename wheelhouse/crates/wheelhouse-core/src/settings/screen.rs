//! What Settings shows: its pages, by whose they are, and the questions on
//! the one open or found. docs/design/settings.md, "The pages".
use rigging_question::{Choice, Group, Kind as Ask, Question};
use rigging_theme::{rgba, same_tags, Linear, Name, STARTS};

use super::change::{color_text, Subject, COLOR, PROJECT};
use super::table::SCOPES;
use super::{footer, value_text, Kind, Level, Page, Part, Setting, Settings};
use crate::lists::matches;

const YOURS: [Page; 8] = [Page::Theme, Page::Text, Page::Window, Page::Sidebar, Page::Terminal, Page::Keys, Page::Overview, Page::Privacy];

/// The colors a person changes first, by their tags.
const FEW: [(&str, &str, &str); 6] = [
    (STARTS[0], "Background", "What you read on. Most of the others are worked out from this, the text and the accent."),
    (STARTS[1], "Text", ""),
    (STARTS[2], "Accent", "What has the keyboard, the cursor and the selected tab."),
    ("good text", "Good", "Checks, crews and messages."),
    ("neutral text", "Neutral", ""),
    ("bad text", "Bad", ""),
];

/// Shows the rest of the colors.
pub const EVERY_COLOR: &str = "every_color";
/// Asks for a name to save the theme as.
pub const SAVE_THEME: &str = "save_theme";

impl Page {
    pub fn title(self) -> &'static str {
        match self {
            Page::Theme => "Theme",
            Page::Text => "Text",
            Page::Window => "Window and panels",
            Page::Sidebar => "Sidebar and tabs",
            Page::Terminal => "Terminal",
            Page::Keys => "Keys",
            Page::Overview => "Overview",
            Page::Privacy => "Privacy and access",
            Page::Project => "Project",
        }
    }

    /// A symbolic name or a glyph, which tells the pages apart where there
    /// is no room for their names.
    fn icon(self) -> &'static str {
        match self {
            Page::Theme => "palette",
            Page::Text => "Aa",
            Page::Window => "workspace",
            Page::Sidebar => "sidebar",
            Page::Terminal => "terminal",
            Page::Keys => "⌘",
            Page::Overview => "overview",
            Page::Privacy => "lock",
            Page::Project => "folder",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Page::Theme => "Colors and shape, on every device of yours",
            Page::Privacy => "Each device has its own",
            Page::Project => "Kept in its project file",
            _ => "",
        }
    }

    /// What the host calls it by.
    pub fn name(self) -> &'static str {
        match self {
            Page::Theme => "theme",
            Page::Text => "text",
            Page::Window => "window",
            Page::Sidebar => "sidebar",
            Page::Terminal => "terminal",
            Page::Keys => "keys",
            Page::Overview => "overview",
            Page::Privacy => "privacy",
            Page::Project => "project",
        }
    }

    pub fn named(name: &str) -> Option<Page> {
        YOURS.into_iter().chain([Page::Project]).find(|page| page.name() == name)
    }
}

/// What a row's ⋯ menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum More {
    OnlyHere,
    Everywhere,
    Default,
    CopyName,
}

impl More {
    pub fn label(self) -> &'static str {
        match self {
            More::OnlyHere => "Only on this device",
            More::Everywhere => "Same as everywhere",
            More::Default => "Put back to default",
            More::CopyName => "Copy its name",
        }
    }
}

/// A person's way in to a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub page: Page,
    pub label: String,
    pub icon: &'static str,
    pub open: bool,
}

/// Whose pages follow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Whose {
    pub title: &'static str,
    pub pages: Vec<Tab>,
}

/// A theme as a small picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub ground: Linear,
    pub panel: Linear,
    pub text: Linear,
    pub weak: Linear,
    pub accent: Linear,
    /// By the theme's own shape, in ems.
    pub corner: f32,
    pub gap: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub whose: Vec<Whose>,
    pub title: String,
    pub about: String,
    pub groups: Vec<Group>,
    /// By the choices of the question `theme`, where it is shown.
    pub pictures: Vec<Picture>,
    /// By the groups' questions, one after the other: what ⋯ offers.
    pub more: Vec<Vec<More>>,
}

/// Which page is open, and what is looked for.
#[derive(Debug)]
pub struct Screen {
    page: Page,
    search: String,
    every_color: bool,
}

impl Default for Screen {
    fn default() -> Self {
        Self { page: Page::Theme, search: String::new(), every_color: false }
    }
}

impl Screen {
    pub fn page(&self) -> Page {
        self.page
    }

    /// Opens a page, which ends a search.
    pub fn open(&mut self, page: Page) {
        self.page = page;
        self.search.clear();
    }

    /// Finds questions on every page; an empty text shows the page again.
    pub fn search(&mut self, text: &str) {
        text.trim().clone_into(&mut self.search);
    }

    pub fn toggle_every_color(&mut self) {
        self.every_color = !self.every_color;
    }

    /// What it shows. `host` gives what the host holds for a setting by its
    /// key: this device's own value, or the project's. `project` is what the
    /// open project is called.
    pub fn view<'h>(&self, settings: &Settings, project: &str, host: impl Fn(&str) -> &'h str) -> View {
        let finding = !self.search.is_empty();
        let tab = |page: Page, label: &str| Tab { page, label: label.to_owned(), icon: page.icon(), open: !finding && page == self.page };
        let mut view =
            View { whose: vec![Whose { title: "You", pages: YOURS.map(|page| tab(page, page.title())).into() }], ..View::default() };
        if !project.is_empty() {
            view.whose.push(Whose { title: "Projects", pages: vec![tab(Page::Project, project)] });
        }
        let named = |page: Page| if page == Page::Project { project } else { page.title() };
        view.title = if finding { "Found".to_owned() } else { named(self.page).to_owned() };
        view.about = if finding { String::new() } else { self.page.about().to_owned() };
        for (scope, prefix) in [(Level::You.name(), ""), (Level::Project.name(), PROJECT)] {
            for setting in SCOPES.iter().filter(|of| of.name == scope).flat_map(|scope| scope.settings) {
                let Some((page, group)) = setting.place else { continue };
                if !finding && page != self.page || page == Page::Project && project.is_empty() {
                    continue;
                }
                let title = match (finding, group.is_empty()) {
                    (false, _) => group.to_owned(),
                    (true, true) => named(page).to_owned(),
                    (true, false) => format!("{} · {group}", named(page)),
                };
                let mut put = |settings: &Settings, question: Question, tags: &str, more: Vec<More>| {
                    let texts = [&title, &question.label, &question.help, &question.name, tags];
                    let choices = question.choices.iter().map(|choice| choice.label.as_str());
                    let in_one = texts.into_iter().map(|text| text as &str).chain(choices).collect::<Vec<_>>().join(" ");
                    if finding && !matches(&self.search, &in_one) {
                        return;
                    }
                    if question.name == "theme" {
                        view.pictures = settings.themes.names().iter().filter_map(|name| picture(settings, name)).collect();
                    }
                    if view.groups.last().is_none_or(|group| group.title != title) {
                        view.groups.push(Group { title: title.clone(), questions: vec![] });
                    }
                    view.groups.last_mut().expect("just pushed").questions.push(question);
                    view.more.push(more);
                };
                if setting.kind == Kind::Colors {
                    self.colors(settings, finding, &mut put);
                    continue;
                }
                let key = format!("{prefix}{}", setting.name);
                let held = host(&key);
                put(settings, question(settings, setting, &key, held), "", more(settings, setting, prefix.is_empty(), held));
            }
        }
        if finding && view.groups.is_empty() {
            view.about = format!("Nothing is called \"{}\".", self.search);
        }
        view
    }

    /// The colors of the theme in use, the few first, and saving it all as a
    /// theme.
    fn colors(&self, settings: &Settings, finding: bool, put: &mut impl FnMut(&Settings, Question, &str, Vec<More>)) {
        let theme = settings.theme_with(None);
        let now = |tags: &str| theme.colors.iter().find(|color| same_tags(&color.tags, tags)).map(|color| rgba(color.linear));
        let mut ask = |tags: &str, label: &str, help: &str| {
            let key = format!("{COLOR}{tags}");
            let own = settings.you.color(tags);
            let question = Question {
                help: help.to_owned(),
                value: own.or_else(|| now(tags)).map(color_text).unwrap_or_default(),
                source: if own.is_some() { Level::You.label() } else { "From the theme" }.to_owned(),
                own: own.is_some(),
                undo: settings.undo_to(&key, ""),
                ..Question::new(&*key, label, Ask::Color)
            };
            let more = own.map(|_| More::Default).into_iter().chain([More::CopyName]).collect();
            put(settings, question, tags, more);
        };
        FEW.iter().for_each(|(tags, label, help)| ask(tags, label, help));
        if self.every_color || finding {
            let mut seen: Vec<&str> = FEW.iter().map(|(tags, ..)| *tags).collect();
            for color in &theme.colors {
                // The title bar's ground is the ground.
                if color.tags == "ground menu_bar background" || seen.iter().any(|tags| same_tags(tags, &color.tags)) {
                    continue;
                }
                seen.push(&color.tags);
                ask(&color.tags, &sentence(&color.tags), "");
            }
        }
        if !finding {
            let action = |name: &str, label: &str, help: &str, button: &str| Question {
                help: help.to_owned(),
                value: button.to_owned(),
                ..Question::new(name, label, Ask::Action)
            };
            let button = if self.every_color { "Hide" } else { "Show" };
            put(settings, action(EVERY_COLOR, "Every color", "Named parts, such as the selected tab.", button), "", vec![]);
            let help = "Writes these colors and this shape as a file in your themes folder.";
            put(settings, action(SAVE_THEME, "Save as a theme", help, "Save…"), "", vec![]);
        }
    }
}

/// A color's tags as a person reads them.
fn sentence(tags: &str) -> String {
    let words = tags.replace('_', " ");
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn picture(settings: &Settings, name: &Name) -> Option<Picture> {
    let theme = settings.themes.themes().resolve(&name.label, &[])?;
    let of = |tags: &str| theme.colors.iter().find(|color| same_tags(&color.tags, tags)).map_or([0.0; 4], |color| color.linear);
    Some(Picture {
        ground: of("ground background"),
        panel: of(STARTS[0]),
        text: of(STARTS[1]),
        weak: of("weak text"),
        accent: of(STARTS[2]),
        corner: theme.shape.corner,
        gap: theme.shape.gap,
    })
}

fn question(settings: &Settings, setting: &Setting, key: &str, held: &str) -> Question {
    let subject = Subject::of(key);
    let (value, source) = settings.seen(subject, held).map(|(value, source)| (value_text(&value), source)).unwrap_or_default();
    let mut choices: Vec<_> = setting.choices.iter().map(|(value, label)| choice(value, label)).collect();
    if setting.name == "theme" {
        if matches!(subject, Subject::Project(_)) {
            choices.push(choice("None", "Everyone's own"));
        }
        choices.extend(settings.themes.names().iter().map(|name| choice(&name.label, &name.label)));
    }
    let (kind, value) = match setting.kind {
        Kind::Switch { .. } => (Ask::Switch, (value == "1").to_string()),
        Kind::Count { min, max, .. } => (Ask::Amount { range: (min as f32, max as f32), whole: true }, value),
        Kind::Amount { min, max, .. } => (Ask::Amount { range: (min, max), whole: false }, value),
        Kind::Commands { .. } => {
            let label = |name: &str| choices.iter().find(|choice| choice.value == name).map(|choice| choice.label.clone());
            (Ask::Shown, footer::shown(&value).filter_map(label).collect::<Vec<_>>().join(", "))
        }
        Kind::Runs { button, .. } => (Ask::Action, button.to_owned()),
        _ if choices.is_empty() => (Ask::Text, value),
        _ => (Ask::One, value),
    };
    let own = !held.is_empty() || matches!(subject, Subject::User(name) if settings.you.get(name).is_some());
    let source = match (subject, setting.kind) {
        (_, Kind::Runs { .. }) => "",
        // Whose page it is says whose it is.
        (Subject::Project(_), _) if own => "",
        _ => source,
    };
    Question {
        help: setting.description.to_owned(),
        value,
        choices: if kind == Ask::One { choices } else { vec![] },
        source: source.to_owned(),
        own,
        undo: settings.undo_to(key, held),
        ..Question::new(key, setting.label, kind)
    }
}

fn choice(value: &str, label: &str) -> Choice {
    Choice { value: value.to_owned(), label: label.to_owned() }
}

fn more(settings: &Settings, setting: &Setting, users: bool, held: &str) -> Vec<More> {
    if matches!(setting.kind, Kind::Runs { .. }) {
        return vec![];
    }
    let differs = users && setting.part == Part::You && !held.is_empty();
    let own = !held.is_empty() || users && settings.you.get(setting.name).is_some();
    let here = match () {
        _ if differs => Some(More::Everywhere),
        _ if users && settings.can_differ(setting) => Some(More::OnlyHere),
        _ => None,
    };
    let default = (own && !differs).then_some(More::Default);
    here.into_iter().chain(default).chain([More::CopyName]).collect()
}
