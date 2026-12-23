//! Settings: typed values with one table of what there is (table.rs) and one
//! order for where they come from (Level). docs/design/settings.md.
use std::collections::HashSet;
use std::fmt::Write;
use std::hash::BuildHasher;
use std::sync::OnceLock;

use foldhash::fast::FixedState;

mod number;
mod schema;
mod table;
#[cfg(test)]
mod tests;

use crate::FastHashMap;
use number::{read_amount, read_count, read_switch};
pub use schema::schemas;
use table::SCOPES;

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
    /// A group of colors, edited elsewhere.
    Colors,
    /// Text the host supplies under this name, never saved.
    FromHost(&'static str),
    /// An action the host supplies under this name.
    HostAction(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct Setting {
    pub name: &'static str,
    pub kind: Kind,
    /// Its name in lists.
    pub label: &'static str,
    pub description: &'static str,
    /// The switch beside it that must be on, or off, for lists to show it.
    pub shown_when: Option<(&'static str, bool)>,
    /// A View without a value of its own takes its window's.
    pub inherited: bool,
    pub optional: bool,
    pub argument: bool,
    pub revertible: bool,
}

const fn setting(name: &'static str, kind: Kind) -> Setting {
    Setting {
        name,
        kind,
        label: "",
        description: "",
        shown_when: None,
        inherited: false,
        optional: false,
        argument: true,
        revertible: true,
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

impl Setting {
    const fn label(mut self, label: &'static str) -> Self {
        self.label = label;
        self
    }
    const fn about(mut self, description: &'static str) -> Self {
        self.description = description;
        self
    }
    const fn shown_with(mut self, switch: &'static str) -> Self {
        self.shown_when = Some((switch, true));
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
    const fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
    const fn not_an_argument(mut self) -> Self {
        self.argument = false;
        self
    }
    const fn no_revert(mut self) -> Self {
        self.revertible = false;
        self
    }
}

/// A command lists offer on a row of this kind of thing.
#[derive(Clone, Copy, Debug)]
pub struct RowCommand {
    pub name: &'static str,
    /// Only where the thing shows a file.
    pub file_only: bool,
}

/// What keeps a setting: the user, the project, a window, a workspace, or a
/// View of one kind.
#[derive(Debug)]
pub struct Scope {
    pub name: &'static str,
    /// The scope whose settings this one has too, listed before its own.
    pub inherits: Option<&'static str>,
    pub row_commands: &'static [RowCommand],
    pub settings: &'static [Setting],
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
    User,
    Project,
}
pub const LEVELS: [Level; 6] = [Level::View, Level::Panel, Level::Workspace, Level::Window, Level::User, Level::Project];

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::View => "view",
            Level::Panel => "panel",
            Level::Workspace => "workspace",
            Level::Window => "window",
            Level::User => "user",
            Level::Project => "project",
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
    /// The user's `look`, as saved.
    pub look: &'a str,
    /// Each level's saved text, in LEVELS' order: None for a level that
    /// takes no part, and empty where it has no value.
    pub levels: [Option<&'a str>; LEVELS.len()],
    /// Only the first level taking part counts, as an editor of that level's
    /// settings shows them, unless the setting is `inherited`.
    pub own: bool,
    /// The default of an amount declared in code, which no scope lists.
    pub declared: Option<f32>,
}

/// Reads settings, and remembers which unreadable values it has reported.
#[derive(Default)]
pub struct Settings {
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

impl Settings {
    /// The value of the first level that has one, else the default. A value
    /// that isn't of the setting's type gives the default too.
    pub fn read<'a>(&'a mut self, query: &Query<'a>) -> Result<Reading<'a>, WrongType> {
        let (value, level, unreadable) = resolve(query)?;
        let message = unreadable.and_then(|(level, text)| self.report(query, level, text, value));
        Ok(Reading { value, level, message })
    }

    fn report(&mut self, query: &Query, level: Level, text: &str, default: Value) -> Option<&str> {
        let setting = setting_of(query);
        // What no scope lists is a View's own state, not a setting of the user's.
        if setting.is_none() && query.declared.is_none() {
            return None;
        }
        if !self.reported.insert(FixedState::default().hash_one((level, query.name, text))) {
            return None;
        }
        let label = setting.map(|setting| setting.label).filter(|label| !label.is_empty()).unwrap_or(query.name);
        let needs = match query.want {
            Want::Switch => "on or off (1 or 0)",
            Want::Count => "a whole number",
            Want::Amount | Want::Text => "a number",
        };
        self.message.clear();
        let _ = write!(self.message, "The {} setting {label} is \"{text}\", but it needs {needs}. Using its default, ", level.name());
        let _ = match default {
            Value::Switch(on) => write!(self.message, "{}.", if on { "on" } else { "off" }),
            Value::Count(n) => write!(self.message, "{n}."),
            Value::Amount(x) => write!(self.message, "{x}."),
            Value::Text(t) => write!(self.message, "{t}."),
        };
        Some(&self.message)
    }
}

/// A value, the level it came from, and what is saved when that can't be read.
type Resolved<'a> = (Value<'a>, Option<Level>, Option<(Level, &'a str)>);

fn resolve<'a>(query: &Query<'a>) -> Result<Resolved<'a>, WrongType> {
    let mut query = *query;
    if query.own && !setting_of(&query).is_some_and(|setting| setting.inherited) {
        let first = query.levels.iter().position(Option::is_some);
        query.levels.iter_mut().enumerate().filter(|(n, _)| Some(*n) != first).for_each(|(_, text)| *text = None);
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

/// What the first level taking part has saved.
pub fn own_saved<'a>(query: &Query<'a>) -> Option<&'a str> {
    query.levels.into_iter().flatten().next().filter(|text| !text.is_empty())
}

/// The settings lists show for `scope`: those it inherits, then its own.
pub fn listed(scope: &str) -> impl Iterator<Item = &'static Setting> {
    let named = |name: &str| SCOPES.iter().find(|scope| scope.name == name);
    let own = named(scope);
    let parent = own.and_then(|scope| named(scope.inherits?));
    let grandparent = parent.and_then(|scope| named(scope.inherits?));
    [grandparent, parent, own].into_iter().flatten().flat_map(|scope| scope.settings).filter(|setting| setting.kind != Kind::Colors)
}

/// The scopes whose schemas may name the query's setting, in order.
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
        let look = if scope == Level::User.name() { look_default(query) } else { None };
        if let Some(value) = look.or(own) {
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
        (Want::Text, Kind::Text { default }) => default.filter(|text| !text.is_empty()).map(Value::Text),
        // What was saved, as it was saved; there is no text for a default.
        (Want::Text, _) => None,
        _ => return Err(WrongType),
    })
}

fn look_default(query: &Query) -> Option<Value<'static>> {
    let look = if query.look.is_empty() {
        match find(Level::User.name(), "look")?.kind {
            Kind::Text { default: Some(default) } => default,
            _ => return None,
        }
    } else {
        query.look
    };
    let (_, _, text) = table::LOOKS.iter().find(|(of, name, _)| *name == query.name && of.eq_ignore_ascii_case(look))?;
    parse(query.want, text)
}

pub fn parse(want: Want, text: &str) -> Option<Value<'_>> {
    match want {
        Want::Switch => read_switch(text).map(Value::Switch),
        Want::Count => read_count(text).map(Value::Count),
        Want::Amount => read_amount(text).map(Value::Amount),
        Want::Text => Some(Value::Text(text)),
    }
}
