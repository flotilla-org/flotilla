//! The one way a setting changes, whoever asks, and undoing it.
//! docs/design/settings.md, "Changing one".
use rigging_theme::{same_tags, Resolved, Shape, Tabs};

use super::number::read_amount;
use super::you::want_of;
use super::{
    find, listed, own_default, parse, resolve, source_of, themes, value_text, Kind, Level, Part, Query, Setting, Settings, Value, Written,
    LEVELS,
};
use crate::FastHashMap;

/// What a change is to: a setting of the user's by its name, one of the
/// project's as `project.<name>`, or a theme color as `theme_color <tags>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Subject<'a> {
    User(&'a str),
    Project(&'a str),
    Color(&'a str),
}

const THEME: &str = "theme";
pub(super) const PROJECT: &str = "project.";
pub(super) const COLOR: &str = "theme_color ";

impl<'a> Subject<'a> {
    pub fn of(key: &'a str) -> Self {
        match (key.strip_prefix(PROJECT), key.strip_prefix(COLOR)) {
            (Some(name), _) => Self::Project(name),
            (_, Some(tags)) => Self::Color(tags),
            _ => Self::User(key),
        }
    }

    pub fn setting(self) -> Option<&'static Setting> {
        match self {
            Self::User(name) => find(Level::You.name(), name),
            Self::Project(name) => find(Level::Project.name(), name),
            Self::Color(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change<'a> {
    /// To this value; an empty one is what it has without.
    To(&'a str),
    /// The same, as part of the change before it: a drag, or typing.
    Along(&'a str),
    Undo,
    /// It has a value of its own on this device.
    OnlyHere,
    Everywhere,
}

/// What the host has to save after a change, as what it holds itself for
/// `key`: this device's own value, or the project's. Empty is nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keep {
    pub key: String,
    pub value: String,
}

/// The value isn't of the setting's type, so nothing changed.
#[derive(Debug, PartialEq, Eq)]
pub struct NotOfItsType;

/// What a setting had before its last change: the person's, and the host's.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Before {
    you: Option<String>,
    host: String,
    /// What a saved theme took over as it was chosen, by key.
    moved: Vec<(String, Before)>,
}

impl Before {
    fn of(you: Option<String>, host: &str) -> Self {
        Self { you, host: host.to_owned(), moved: vec![] }
    }
}

/// What can be undone since Wheelhouse started: each setting's last change.
#[derive(Default)]
pub(super) struct Undos {
    before: FastHashMap<String, Before>,
    /// The latest changed, which the next change may be part of.
    latest: String,
    /// Moves with each change.
    pub moved: u64,
}

fn keep(key: &str, value: Option<String>) -> Vec<Keep> {
    value.into_iter().map(|value| Keep { key: key.to_owned(), value }).collect()
}

/// `#rrggbbaa`.
pub(super) fn color_text(value: u32) -> String {
    format!("#{value:08x}")
}

impl Settings {
    /// What the person changed `subject` to, where that is theirs.
    fn yours(&self, subject: Subject) -> Option<String> {
        match subject {
            Subject::User(name) => self.you.get(name).map(str::to_owned),
            Subject::Color(tags) => self.you.color(tags).map(color_text),
            Subject::Project(_) => None,
        }
    }

    /// Changes what `key` names. `host` is what the host holds for it: this
    /// device's own value, or the project's. Returns what the host has to
    /// save.
    pub fn change(&mut self, key: &str, change: Change, host: &str) -> Result<Vec<Keep>, NotOfItsType> {
        let subject = Subject::of(key);
        let was = Before::of(self.yours(subject), host);
        let kept = match change {
            Change::To(value) | Change::Along(value) => self.give(subject, value, host)?,
            Change::OnlyHere => Some(self.only_here(key)),
            Change::Everywhere => Some(String::new()),
            Change::Undo => {
                self.undos.latest.clear();
                self.undos.moved += 1;
                return match self.undos.before.remove(key) {
                    Some(before) => Ok(self.give_back(key, before)),
                    None => Ok(keep(key, self.give(subject, "", host)?)),
                };
            }
        };
        self.undos.moved += 1;
        let now = Before::of(self.yours(subject), kept.as_deref().unwrap_or(host));
        let part_of_it = matches!(change, Change::Along(_)) && self.undos.latest == key && self.undos.before.contains_key(key);
        if !part_of_it && was != now {
            self.undos.before.insert(key.to_owned(), was);
        }
        if self.undos.before.get(key) == Some(&now) {
            self.undos.before.remove(key);
        }
        key.clone_into(&mut self.undos.latest);
        Ok(keep(key, kept))
    }

    /// What this device gets for a value of its own. Where the person has
    /// just changed it, the change moves here and theirs is as it was.
    fn only_here(&mut self, key: &str) -> String {
        let value = self.text(key).unwrap_or_default();
        if let Some(before) = self.undos.before.get(key) {
            if before.you.as_deref() != self.you.get(key) {
                self.you.set(key, before.you.as_deref());
            }
        }
        value
    }

    /// Gives `subject` a value; what the host has to hold for it, where it is
    /// not with what the person changed.
    fn give(&mut self, subject: Subject, value: &str, host: &str) -> Result<Option<String>, NotOfItsType> {
        match subject {
            Subject::User(name) => match self.write(name, value, !host.is_empty()) {
                Written::You => Ok(None),
                Written::Device => Ok(Some(value.to_owned())),
                Written::Nowhere => Err(NotOfItsType),
            },
            Subject::Project(name) => {
                let setting = find(Level::Project.name(), name);
                let reads = value.is_empty() || setting.is_none_or(|setting| parse(want_of(setting), value).is_some());
                reads.then(|| Some(value.to_owned())).ok_or(NotOfItsType)
            }
            Subject::Color(tags) => {
                let color = rigging_theme::parse(value);
                if color.is_none() && !value.is_empty() {
                    return Err(NotOfItsType);
                }
                self.you.set_color(tags, color);
                Ok(None)
            }
        }
    }

    fn give_back(&mut self, key: &str, before: Before) -> Vec<Keep> {
        let subject = Subject::of(key);
        match subject {
            Subject::User(name) => self.you.set(name, before.you.as_deref()),
            Subject::Color(tags) => self.you.set_color(tags, before.you.as_deref().and_then(rigging_theme::parse)),
            Subject::Project(_) => {}
        }
        let mut kept = match subject {
            Subject::Color(_) => vec![],
            _ => keep(key, Some(before.host)),
        };
        for (key, before) in before.moved {
            // One changed again since stays as it is now.
            if !self.undos.before.contains_key(&key) {
                kept.extend(self.give_back(&key, before));
            }
        }
        kept
    }

    /// Chooses the theme `name`, which [`Settings::save_theme`] wrote: the
    /// colors and the shape in it are the theme's now, and no longer the
    /// person's or this device's own. Undoing the theme's change gives them
    /// back.
    pub fn choose_saved<'h>(&mut self, name: &str, host: impl Fn(&str) -> &'h str) -> Result<Vec<Keep>, NotOfItsType> {
        let label = self.themes.named(name.trim()).ok_or(NotOfItsType)?.label.clone();
        let was = Before::of(self.yours(Subject::User(THEME)), host(THEME));
        let mut kept = keep(THEME, self.give(Subject::User(THEME), &label, host(THEME))?);
        let colors = self.you.colors().iter().map(|(tags, _)| format!("{COLOR}{tags}"));
        let shape =
            listed(Level::You.name()).filter(|setting| themes::default_from(&self.themes.shape, setting.name, want_of(setting)).is_some());
        let keys: Vec<_> = colors.chain(shape.map(|setting| setting.name.to_owned())).collect();
        let mut moved = vec![];
        for key in keys {
            let subject = Subject::of(&key);
            let before = Before::of(self.yours(subject), host(&key));
            if before.you.is_none() && before.host.is_empty() {
                continue;
            }
            kept.extend(self.give_back(&key, Before::of(None, "")));
            self.undos.before.remove(&key);
            moved.push((key, before));
        }
        self.undos.before.insert(THEME.to_owned(), Before { moved, ..was });
        self.undos.latest.clear();
        self.undos.moved += 1;
        Ok(kept)
    }

    /// What undoing `key`'s last change would give it: what it had before it,
    /// or where Wheelhouse has started since, what it has without a value of
    /// the person's. None where it has neither.
    pub(super) fn undo_to(&self, key: &str, host: &str) -> Option<String> {
        let subject = Subject::of(key);
        let without = || match subject {
            Subject::Color(tags) => self.theme_color(tags).map(color_text).unwrap_or_default(),
            _ => subject.setting().map(|setting| self.default_text(setting, subject)).unwrap_or_default(),
        };
        if let Some(before) = self.undos.before.get(key) {
            return Some(Some(&before.host).filter(|host| !host.is_empty()).or(before.you.as_ref()).cloned().unwrap_or_else(without));
        }
        let yours = self.yours(subject);
        if !host.is_empty() {
            // It is the same as everywhere again.
            return Some(yours.unwrap_or_else(without));
        }
        yours.map(|_| without())
    }

    fn default_text(&self, setting: &Setting, subject: Subject) -> String {
        let want = want_of(setting);
        let shaped = || themes::default_from(&self.themes.shape, setting.name, want).filter(|_| matches!(subject, Subject::User(_)));
        shaped().or_else(|| own_default(want, setting).ok().flatten()).map(|value| value_text(&value)).unwrap_or_default()
    }

    /// The theme in use with the person's colors over it, but for `without`.
    pub(super) fn theme_with(&self, without: Option<&str>) -> Resolved {
        let colors = self.you.colors().iter().filter(|(tags, _)| without.is_none_or(|without| !same_tags(tags, without)));
        let colors: Vec<_> = colors.map(|(tags, value)| (tags.as_str(), *value)).collect();
        self.themes.themes().resolve(&self.themes.followed().label, &colors).expect("a theme that is listed")
    }

    /// What a color is where the person hasn't changed it.
    fn theme_color(&self, tags: &str) -> Option<u32> {
        let theme = self.theme_with(Some(tags));
        theme.colors.iter().find(|color| same_tags(&color.tags, tags)).map(|color| rigging_theme::rgba(color.linear))
    }

    /// The name and text of a file with a theme called `name`: the one in
    /// use, with the person's colors and the shape they see. Or why not.
    pub fn save_theme<'h>(&self, name: &str, host: impl Fn(&str) -> &'h str) -> Result<(String, String), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("It needs a name.".to_owned());
        }
        let themes = self.themes.themes();
        if !themes.is_free(name) {
            return Err(format!("There is already a theme or a theme file called \"{name}\"."));
        }
        let seen = |name| self.seen(Subject::User(name), host(name)).map(|(value, _)| value_text(&value)).unwrap_or_default();
        let amount = |name| read_amount(&seen(name)).unwrap_or_default();
        let shape = Shape {
            ground: seen("panel_ground") == "1",
            strip_wide: seen("tool_strip_wide") == "1",
            corner: amount("panel_corner_radius"),
            gap: amount("panel_gap"),
            border: amount("panel_border_px"),
            rounding: amount("rounded_corner_amount"),
            row_padding: amount("row_padding"),
            section_padding: amount("section_padding"),
            controls: amount("small_controls"),
            tabs: Tabs::ALL.into_iter().find(|tabs| tabs.name() == seen("tab_style")).unwrap_or(self.themes.shape.tabs),
        };
        let colors: Vec<_> = self.you.colors().iter().map(|(tags, value)| (tags.as_str(), *value)).collect();
        let text = themes.write(name, &self.themes.followed().label, &colors, &shape).expect("a theme that is listed");
        Ok((rigging_theme::file_of(name), text))
    }

    /// What a setting is, and where that comes from, with what the host holds
    /// for it.
    pub(super) fn seen<'a>(&'a self, subject: Subject<'a>, host: &'a str) -> Option<(Value<'a>, &'static str)> {
        let setting = subject.setting()?;
        let mut levels = [None; LEVELS.len()];
        match subject {
            Subject::Project(_) => levels[Level::Project as usize] = Some(host),
            _ => (levels[Level::Device as usize], levels[Level::You as usize]) = (Some(host), Some("")),
        }
        let query = Query { name: setting.name, want: want_of(setting), kind: "", shape: None, levels, own: true, declared: None };
        let query = self.with_you(&query);
        let (value, ..) = resolve(&query).ok()?;
        Some((value, source_of(&query)))
    }

    /// Whether this device can have a value of its own for `setting`, beside
    /// everywhere's.
    pub(super) fn can_differ(&self, setting: &Setting) -> bool {
        let has = || self.text(setting.name).is_some_and(|text| !text.is_empty());
        setting.part == Part::You && !matches!(setting.kind, Kind::Colors | Kind::Runs { .. }) && has()
    }
}
