//! Settings: typed values with one table of what there is (table.rs) and one
//! order for where they come from (Level). docs/design/settings.md.
use std::collections::HashSet;
use std::fmt::Write;
use std::hash::BuildHasher;
use std::sync::OnceLock;

use foldhash::fast::FixedState;

mod change;
pub mod footer;
mod number;
pub mod screen;
pub mod shortcuts;
mod table;
#[cfg(test)]
mod tests;
mod themes;
mod you;

use crate::FastHashMap;
use change::Undos;
pub use change::{Change, Keep, NotOfItsType};
use number::{read_amount, read_count, read_switch};
pub use rigging_theme as theme;
pub use rigging_theme::Name as ThemeName;
use rigging_theme::Shape;
use shortcuts::Platform;
use table::SCOPES;
pub use themes::{Finished, ThemeSet};
pub use you::{from_welcome_background, Old, Problem, Shortcut, You};

/// What a setting holds, with its default and the range a slider gives it.
/// A saved value outside the range is still used.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Switch {
        default: bool,
    },
    Count {
        default: Option<u64>,
        min: u64,
        max: u64,
    },
    Amount {
        default: f32,
        min: f32,
        max: f32,
    },
    Color,
    /// Text; without a default, there is nothing to revert it to.
    Text {
        default: Option<&'static str>,
    },
    /// Text shown and edited as code.
    Code,
    /// What a View shows: a file, a command or a named source.
    Source,
    /// A path, saved relative to the file that names it.
    Path,
    /// The colors of a theme.
    Colors,
    /// Names of commands, in order, with a space between them.
    Commands {
        default: &'static str,
    },
    /// Nothing of its own: a button that runs a command.
    Runs {
        command: &'static str,
        button: &'static str,
    },
    /// Text the host supplies under this name, never saved.
    FromHost(&'static str),
    /// An action the host supplies under this name.
    HostAction(&'static str),
}

/// Whose a user's setting is: the person's, the same on every device, or this
/// device's alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    You,
    Device,
}

/// The pages of Settings: yours, then a project's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Page {
    Theme,
    Text,
    Window,
    Sidebar,
    Terminal,
    Keys,
    Overview,
    Privacy,
    Project,
}

#[derive(Clone, Copy, Debug)]
pub struct Setting {
    pub name: &'static str,
    pub kind: Kind,
    pub part: Part,
    /// Its name in lists.
    pub label: &'static str,
    pub description: &'static str,
    /// The switch beside it that must be on, or off, for lists to show it.
    pub shown_when: Option<(&'static str, bool)>,
    /// A View without a value of its own takes its window's.
    pub inherited: bool,
    pub revertible: bool,
    /// The page of Settings it is on, and the group there.
    pub place: Option<(Page, &'static str)>,
    /// The few values it has, each with what a person reads for it.
    pub choices: &'static [(&'static str, &'static str)],
}

const fn setting(name: &'static str, kind: Kind) -> Setting {
    Setting {
        name,
        kind,
        part: Part::You,
        label: "",
        description: "",
        shown_when: None,
        inherited: false,
        revertible: true,
        place: None,
        choices: &[],
    }
}
const fn switch(name: &'static str, default: bool) -> Setting {
    setting(name, Kind::Switch { default })
}
const fn count(name: &'static str, default: Option<u64>, min: u64, max: u64) -> Setting {
    setting(name, Kind::Count { default, min, max })
}
const fn amount(name: &'static str, default: f32, min: f32, max: f32) -> Setting {
    setting(name, Kind::Amount { default, min, max })
}
const fn text(name: &'static str, default: Option<&'static str>) -> Setting {
    setting(name, Kind::Text { default })
}
const fn code(name: &'static str) -> Setting {
    setting(name, Kind::Code)
}
const fn source(name: &'static str) -> Setting {
    setting(name, Kind::Source)
}
const fn path(name: &'static str) -> Setting {
    setting(name, Kind::Path)
}
const fn color(name: &'static str) -> Setting {
    setting(name, Kind::Color)
}
const fn colors(name: &'static str) -> Setting {
    setting(name, Kind::Colors)
}
const fn from_host(name: &'static str, value: &'static str) -> Setting {
    setting(name, Kind::FromHost(value))
}
const fn host_action(name: &'static str, action: &'static str) -> Setting {
    setting(name, Kind::HostAction(action))
}
const fn commands(name: &'static str, default: &'static str) -> Setting {
    setting(name, Kind::Commands { default })
}
const fn runs(name: &'static str, command: &'static str, button: &'static str) -> Setting {
    setting(name, Kind::Runs { command, button })
}

impl Setting {
    const fn on(mut self, page: Page, group: &'static str) -> Self {
        self.place = Some((page, group));
        self
    }
    const fn choices(mut self, choices: &'static [(&'static str, &'static str)]) -> Self {
        self.choices = choices;
        self
    }
    const fn label(mut self, label: &'static str) -> Self {
        self.label = label;
        self
    }
    const fn about(mut self, description: &'static str) -> Self {
        self.description = description;
        self
    }
    const fn on_device(mut self) -> Self {
        self.part = Part::Device;
        self
    }
    const fn shown_unless(mut self, switch: &'static str) -> Self {
        self.shown_when = Some((switch, false));
        self
    }
    const fn inherited(mut self) -> Self {
        self.inherited = true;
        self
    }
    const fn no_revert(mut self) -> Self {
        self.revertible = false;
        self
    }
}

/// What keeps a setting: the user, the project, a window, a workspace, or a
/// View of one kind.
#[derive(Debug)]
pub struct Scope {
    pub name: &'static str,
    /// The scope whose settings this one has too, listed before its own.
    pub inherits: Option<&'static str>,
    pub settings: &'static [Setting],
}

/// Whether `scope`'s `name` is a path, which a config file keeps relative to
/// its own folder.
pub fn is_path(scope: &str, name: &str) -> bool {
    find(scope, name).is_some_and(|setting| setting.kind == Kind::Path)
}

/// `name` as `scope` or a scope it inherits has it.
fn find(scope: &str, name: &str) -> Option<&'static Setting> {
    static INDEX: OnceLock<FastHashMap<(&str, &str), &Setting>> = OnceLock::new();
    let index = INDEX.get_or_init(|| {
        let mut index = FastHashMap::default();
        for scope in SCOPES {
            let mut from = Some(scope);
            while let Some(at) = from {
                for setting in at.settings {
                    index.entry((scope.name, setting.name)).or_insert(setting);
                }
                from = at.inherits.and_then(|name| SCOPES.iter().find(|scope| scope.name == name));
            }
        }
        index
    });
    index.get(&(scope, name)).copied()
}

/// Where a setting's value comes from, most specific first: the first of
/// these with one wins. After them come their schemas' defaults, in the same
/// order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Level {
    View,
    Panel,
    Workspace,
    Window,
    /// This device, for all the person's windows.
    Device,
    /// The person, on every device: read from what they changed ([`You`]),
    /// never from what the host says is saved.
    You,
    Project,
}
pub const LEVELS: [Level; 7] = [Level::View, Level::Panel, Level::Workspace, Level::Window, Level::Device, Level::You, Level::Project];

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::View => "view",
            Level::Panel => "panel",
            Level::Workspace => "workspace",
            Level::Window => "window",
            Level::Device | Level::You => "user",
            Level::Project => "project",
        }
    }

    /// What a settings page calls it.
    pub fn label(self) -> &'static str {
        match self {
            Level::View => "This View",
            Level::Panel => "This panel",
            Level::Workspace => "This workspace",
            Level::Window => "This window",
            Level::Device => "Only on this device",
            Level::You => "You",
            Level::Project => "This project",
        }
    }
}

/// The type a caller reads a setting as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Switch,
    Count,
    Amount,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value<'a> {
    Switch(bool),
    Count(u64),
    Amount(f32),
    Text(&'a str),
}

/// A setting to read, and what each level says of it.
#[derive(Clone, Copy, Debug)]
pub struct Query<'a> {
    pub name: &'a str,
    pub want: Want,
    /// The View's kind, for Level::View.
    pub kind: &'a str,
    /// The shape of the theme in use, which [`Settings`] fills in.
    pub shape: Option<&'a Shape>,
    /// Each level's saved text, in LEVELS' order: None for a level that
    /// takes no part, and empty where it has no value.
    pub levels: [Option<&'a str>; LEVELS.len()],
    /// Only the first scope taking part counts, as an editor of its settings
    /// shows them, unless the setting is `inherited`.
    pub own: bool,
    /// The default of an amount declared in code, which no scope lists.
    pub declared: Option<f32>,
}

/// Reads settings, holds what the person changed, and remembers which
/// unreadable values it has reported.
pub struct Settings {
    you: You,
    themes: ThemeSet,
    undos: Undos,
    reported: HashSet<u64, FixedState>,
    message: String,
}

/// What a read gave, and the first time a saved value can't be read, what to
/// tell the user.
#[derive(Debug, PartialEq)]
pub struct Reading<'a> {
    pub value: Value<'a>,
    /// The level it came from; None for a default.
    pub level: Option<Level>,
    pub message: Option<&'a str>,
}

/// The caller reads the setting as a type it isn't.
#[derive(Debug, PartialEq, Eq)]
pub struct WrongType;

impl Default for Settings {
    fn default() -> Self {
        Self::new(Platform::default())
    }
}

/// Where a value a person gave a setting went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Written {
    /// It is in [`You`].
    You,
    /// It is this device's, for the host to save.
    Device,
    /// It isn't of the setting's type, so nothing changed.
    Nowhere,
}

impl Settings {
    pub fn new(platform: Platform) -> Self {
        Self {
            you: You::new(platform),
            themes: ThemeSet::default(),
            undos: Undos::default(),
            reported: HashSet::default(),
            message: String::new(),
        }
    }

    pub fn you(&self) -> &You {
        &self.you
    }
    pub fn you_mut(&mut self) -> &mut You {
        &mut self.you
    }
    pub fn themes(&self) -> &ThemeSet {
        &self.themes
    }
    pub fn themes_mut(&mut self) -> &mut ThemeSet {
        &mut self.themes
    }

    /// Moves whenever what this holds does: a change, or the themes.
    pub fn generation(&self) -> u64 {
        self.you.generation() + self.themes.generation() + self.undos.moved
    }

    /// The first time a theme that isn't there is asked for, what to tell the
    /// user.
    pub fn report_no_theme(&mut self, name: &str) -> Option<&str> {
        if !self.reported.insert(FixedState::default().hash_one(("theme", name))) {
            return None;
        }
        let instead = self.themes.instead_of(name);
        self.message.clear();
        let _ = write!(self.message, "There is no theme \"{name}\". Using {instead}.");
        Some(&self.message)
    }

    /// Whether `value` names a theme from a file, which another device may
    /// not have.
    fn is_theme_file(&self, name: &str, value: &str) -> bool {
        name == "theme" && self.themes.named(value).is_some_and(|theme| !theme.built_in)
    }

    /// Gives one of the user's settings `value`; an empty one goes back to
    /// what it has without. It changes this device where the setting is the
    /// device's, or where this device already differs (`differs`).
    fn write(&mut self, name: &str, value: &str, differs: bool) -> Written {
        let setting = find(Level::You.name(), name);
        let reads = value.is_empty() || setting.is_none_or(|setting| you::canonical(setting, value).is_some());
        if differs || setting.is_some_and(|setting| setting.part == Part::Device) || self.is_theme_file(name, value) {
            return if reads { Written::Device } else { Written::Nowhere };
        }
        if value.is_empty() {
            self.you.set(name, None);
            return Written::You;
        }
        // What no scope lists is an amount declared in code.
        let text = match setting {
            Some(setting) => you::canonical(setting, value),
            None => read_amount(value).map(|amount| value_text(&Value::Amount(amount))),
        };
        let Some(text) = text else { return Written::Nowhere };
        let default = setting.is_some_and(|setting| you::is_default(setting, &text, &self.themes.shape));
        self.you.set(name, (!default).then_some(text.as_str()));
        Written::You
    }

    /// The user's setting `name` as text, where this device has none of its own.
    pub fn text(&self, name: &str) -> Option<String> {
        let setting = find(Level::You.name(), name)?;
        let mut levels = [None; LEVELS.len()];
        levels[Level::You as usize] = Some("");
        let query = Query { name, want: you::want_of(setting), kind: "", shape: None, levels, own: true, declared: None };
        Some(value_text(&value_of(&self.with_you(&query))))
    }

    /// Reads a host's older settings into [`You`], once.
    pub fn import(&mut self, old: &Old) {
        // A theme that isn't built in was a file on the device.
        let kept = |name: &str, value: &str| name != "theme" || self.themes.named(value).is_some_and(|theme| theme.built_in);
        let settings: Vec<_> = old.settings.iter().copied().filter(|(name, value)| kept(name, value)).collect();
        let shape = &self.themes.shape;
        self.you.import(&Old { settings: &settings, ..*old }, |name, value| {
            find(Level::You.name(), name).is_some_and(|setting| you::is_default(setting, value, shape))
        });
    }

    /// `query`, with what the person changed at their level, and the shape of
    /// the theme in use.
    pub fn with_you<'a>(&'a self, query: &Query<'a>) -> Query<'a> {
        with_you(&self.you, &self.themes, query)
    }

    /// The value of the first level that has one, else the default. A value
    /// that isn't of the setting's type gives the default too.
    pub fn read<'a>(&'a mut self, query: &Query<'a>) -> Result<Reading<'a>, WrongType> {
        let Self { you, themes, reported, message, .. } = self;
        let query = with_you(you, themes, query);
        let (value, level, unreadable) = resolve(&query)?;
        let message = unreadable.and_then(|(level, text)| report(reported, message, &query, level, text, value));
        Ok(Reading { value, level, message })
    }
}

fn report<'a>(
    reported: &mut HashSet<u64, FixedState>,
    message: &'a mut String,
    query: &Query,
    level: Level,
    text: &str,
    default: Value,
) -> Option<&'a str> {
    let setting = setting_of(query);
    // What no scope lists is a View's own state, not a setting of the user's.
    if setting.is_none() && query.declared.is_none() {
        return None;
    }
    if !reported.insert(FixedState::default().hash_one((level, query.name, text))) {
        return None;
    }
    let label = setting.map(|setting| setting.label).filter(|label| !label.is_empty()).unwrap_or(query.name);
    let needs = match query.want {
        Want::Switch => "on or off (1 or 0)",
        Want::Count => "a whole number",
        Want::Amount | Want::Text => "a number",
    };
    message.clear();
    let _ = write!(message, "The {} setting {label} is \"{text}\", but it needs {needs}. Using its default, ", level.name());
    let _ = match default {
        Value::Switch(on) => write!(message, "{}.", if on { "on" } else { "off" }),
        Value::Count(n) => write!(message, "{n}."),
        Value::Amount(x) => write!(message, "{x}."),
        Value::Text(t) => write!(message, "{t}."),
    };
    Some(message)
}

fn with_you<'a>(you: &'a You, themes: &'a ThemeSet, query: &Query<'a>) -> Query<'a> {
    let mut query = *query;
    let own = |name: &str| you.get(name).unwrap_or_default();
    if let Some(saved) = &mut query.levels[Level::You as usize] {
        *saved = own(query.name);
    }
    query.shape = Some(&themes.shape);
    query
}

/// The command a setting that is a button runs; empty for any other.
pub fn command_of(name: &str) -> &'static str {
    match find(Level::You.name(), name).map(|setting| setting.kind) {
        Some(Kind::Runs { command, .. }) => command,
        _ => "",
    }
}

/// Whose the user's setting `name` is; what no scope lists is the person's.
pub fn part_of(name: &str) -> Part {
    find(Level::You.name(), name).map_or(Part::You, |setting| setting.part)
}

/// `value` as text that is read as it.
fn value_text(value: &Value) -> String {
    match value {
        Value::Switch(on) => (*on as u8).to_string(),
        Value::Count(count) => count.to_string(),
        Value::Amount(amount) => amount.to_string(),
        Value::Text(text) => (*text).to_owned(),
    }
}

/// A value, the level it came from, and what is saved when that can't be read.
type Resolved<'a> = (Value<'a>, Option<Level>, Option<(Level, &'a str)>);

fn resolve<'a>(query: &Query<'a>) -> Result<Resolved<'a>, WrongType> {
    let mut query = *query;
    if query.own && !setting_of(&query).is_some_and(|setting| setting.inherited) {
        query.levels = own_levels(&query);
    }
    let default = default_of(&query)?;
    let saved = LEVELS.into_iter().zip(query.levels).find_map(|(level, text)| Some((level, text.filter(|text| !text.is_empty())?)));
    let Some((level, text)) = saved else { return Ok((default, None, None)) };
    Ok(match parse(query.want, text) {
        Some(value) => (value, Some(level), None),
        None => (default, None, Some((level, text))),
    })
}

/// The value alone, with nothing reported; an empty text for a setting asked
/// for as a type it isn't.
pub fn value_of<'a>(query: &Query<'a>) -> Value<'a> {
    resolve(query).map_or(Value::Text(""), |(value, ..)| value)
}

/// The levels of the first scope taking part.
fn own_levels<'a>(query: &Query<'a>) -> [Option<&'a str>; LEVELS.len()] {
    let first = LEVELS.into_iter().zip(query.levels).find_map(|(level, text)| text.map(|_| level.name()));
    let mut levels = query.levels;
    levels.iter_mut().zip(LEVELS).filter(|(_, level)| Some(level.name()) != first).for_each(|(text, _)| *text = None);
    levels
}

/// What the first scope taking part has saved.
pub fn own_saved<'a>(query: &Query<'a>) -> Option<&'a str> {
    own_levels(query).into_iter().flatten().find(|text| !text.is_empty())
}

/// Where a value comes from, as a person reads it.
pub fn source_of(query: &Query) -> &'static str {
    let level = resolve(query).ok().and_then(|(_, level, _)| level);
    let themes = || query.shape.is_some_and(|shape| themes::default_from(shape, query.name, query.want).is_some());
    match level {
        Some(level) => level.label(),
        None if scopes(query).next() == Some(Level::You.name()) && themes() => "From the theme",
        None => "Default",
    }
}

/// The settings lists show for `scope`: those it inherits, then its own. One
/// of the user's or the project's is on a page, or is not for a person.
pub fn listed(scope: &str) -> impl Iterator<Item = &'static Setting> {
    let named = |name: &str| SCOPES.iter().find(|scope| scope.name == name);
    let own = named(scope);
    let parent = own.and_then(|scope| named(scope.inherits?));
    let grandparent = parent.and_then(|scope| named(scope.inherits?));
    [grandparent, parent, own]
        .into_iter()
        .flatten()
        .flat_map(|scope| scope.settings.iter().map(move |setting| (scope, setting)))
        .filter_map(|(scope, setting)| {
            let own = ![Level::You.name(), Level::Project.name()].contains(&scope.name) || setting.place.is_some();
            (own && !matches!(setting.kind, Kind::Colors | Kind::Runs { .. })).then_some(setting)
        })
}

/// The scopes that may have the query's setting, in order.
fn scopes<'a>(query: &Query<'a>) -> impl Iterator<Item = &'a str> {
    let kind = query.kind;
    LEVELS.into_iter().zip(query.levels).filter(|(_, text)| text.is_some()).filter_map(move |(level, _)| match level {
        Level::View => Some(kind),
        Level::Panel => None,
        level => Some(level.name()),
    })
}

fn setting_of(query: &Query) -> Option<&'static Setting> {
    scopes(query).find_map(|scope| find(scope, query.name))
}

fn default_of<'a>(query: &Query<'a>) -> Result<Value<'a>, WrongType> {
    for scope in scopes(query) {
        let Some(setting) = find(scope, query.name) else { continue };
        let own = own_default(query.want, setting)?;
        let shape = query.shape.filter(|_| scope == Level::You.name());
        if let Some(value) = shape.and_then(|shape| themes::default_from(shape, query.name, query.want)).or(own) {
            return Ok(value);
        }
    }
    Ok(match query.want {
        Want::Switch => Value::Switch(false),
        Want::Count => Value::Count(0),
        Want::Amount => Value::Amount(query.declared.unwrap_or(0.0)),
        Want::Text => Value::Text(""),
    })
}

fn own_default(want: Want, setting: &Setting) -> Result<Option<Value<'static>>, WrongType> {
    Ok(match (want, setting.kind) {
        (Want::Switch, Kind::Switch { default }) => Some(Value::Switch(default)),
        (Want::Count, Kind::Count { default, .. }) => default.map(Value::Count),
        (Want::Count, Kind::Color) => None,
        (Want::Amount, Kind::Amount { default, .. }) => Some(Value::Amount(default)),
        (Want::Amount, Kind::Count { default, .. }) => default.map(|count| Value::Amount(count as f32)),
        (Want::Text, Kind::Commands { default }) => Some(Value::Text(default)),
        (Want::Text, Kind::Text { default }) => default.filter(|text| !text.is_empty()).map(Value::Text),
        // What was saved, as it was saved; there is no text for a default.
        (Want::Text, _) => None,
        _ => return Err(WrongType),
    })
}

pub fn parse(want: Want, text: &str) -> Option<Value<'_>> {
    match want {
        Want::Switch => read_switch(text).map(Value::Switch),
        Want::Count => read_count(text).map(Value::Count),
        Want::Amount => read_amount(text).map(Value::Amount),
        Want::Text => Some(Value::Text(text)),
    }
}
