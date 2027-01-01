//! The themes there are, and the one whose shape the settings take their
//! defaults from. rigging-theme reads them; docs/design/settings.md, "Themes".
use std::hash::{BuildHasher, Hash, Hasher};

use foldhash::fast::FixedState;
use rigging_theme::{Name, Problem, Resolved, Shape, Themes};

use super::{Value, Want};

/// How many finished themes are kept: the window's, and those of the
/// workspaces shown with their own.
const KEPT: usize = 8;

/// A theme as it is drawn from, with a person's own colors in it.
#[derive(Debug, PartialEq)]
pub struct Finished {
    /// The same for the same theme and colors, until a theme file changes.
    pub key: u64,
    pub theme: Resolved,
}

pub struct ThemeSet {
    themes: Themes,
    names: Vec<Name>,
    /// The latest asked for is last.
    finished: Vec<Finished>,
    /// The theme `shape` is of, as it was asked for.
    shaped_by: String,
    pub(super) shape: Shape,
    moved: u64,
}

impl Default for ThemeSet {
    fn default() -> Self {
        let themes = Themes::default();
        let names: Vec<_> = themes.names().collect();
        let shape = shape_of(&themes, "");
        Self { themes, names, finished: Vec::new(), shaped_by: String::new(), shape, moved: 0 }
    }
}

fn shape_of(themes: &Themes, name: &str) -> Shape {
    let theme = themes.resolve(name, &[]).or_else(|| themes.resolve(&themes.instead_of(name).label, &[]));
    theme.expect("the default theme").shape
}

impl ThemeSet {
    /// Every theme's sides, in the order lists show them.
    pub fn names(&self) -> &[Name] {
        &self.names
    }

    /// The side `name` is for: its label, or its code.
    pub fn named(&self, name: &str) -> Option<&Name> {
        self.names.iter().find(|known| known.label == name || known.code == name)
    }

    /// The label of what is drawn where no theme is called `name`.
    pub fn instead_of(&self, name: &str) -> String {
        self.themes.instead_of(name).label
    }

    /// Reads the person's theme files, each by its name, in place of those
    /// there were. Returns what is wrong in them, a line each; None where
    /// they are the same ones.
    pub fn set_files(&mut self, files: &[(&str, &str)]) -> Option<String> {
        if !self.themes.set_files(files) {
            return None;
        }
        self.names = self.themes.names().collect();
        self.finished.clear();
        self.shape = shape_of(&self.themes, &self.shaped_by);
        self.moved += 1;
        let line = |(file, problem): (&str, Problem)| format!("{file}, line {}: {}\n", problem.line, problem.message);
        Some(self.themes.problems().map(line).collect())
    }

    /// The theme the settings take their shape from.
    pub fn follow(&mut self, name: &str) {
        if self.shaped_by != name {
            self.shape = shape_of(&self.themes, name);
            name.clone_into(&mut self.shaped_by);
            self.moved += 1;
        }
    }

    /// The side the window is drawn in.
    pub(super) fn followed(&self) -> &Name {
        let known = self.named(&self.shaped_by);
        known.or_else(|| self.named(&self.instead_of(&self.shaped_by))).expect("the default theme")
    }

    pub(super) fn themes(&self) -> &Themes {
        &self.themes
    }

    /// Moves when a theme file does, or the window takes another theme.
    pub(super) fn generation(&self) -> u64 {
        self.moved
    }

    /// The theme's side called `name`, with a person's own colors over it.
    /// Where there is none, None, or with `instead` the default on the same
    /// side. One asked for before allocates nothing.
    pub fn finished<'a>(&mut self, name: &str, colors: impl Iterator<Item = (&'a str, u32)> + Clone, instead: bool) -> Option<&Finished> {
        let known = self.named(name).is_some();
        if !known && !instead {
            return None;
        }
        let mut hasher = FixedState::default().build_hasher();
        (self.themes.generation(), name).hash(&mut hasher);
        colors.clone().for_each(|color| color.hash(&mut hasher));
        let key = hasher.finish();
        match self.finished.iter().position(|kept| kept.key == key) {
            Some(at) => self.finished[at..].rotate_left(1),
            None => {
                let colors: Vec<_> = colors.collect();
                let theme = match known {
                    true => self.themes.resolve(name, &colors)?,
                    false => self.themes.resolve(&self.themes.instead_of(name).label, &colors)?,
                };
                if self.finished.len() == KEPT {
                    self.finished.remove(0);
                }
                self.finished.push(Finished { key, theme });
            }
        }
        self.latest()
    }

    /// The theme last asked for.
    pub fn latest(&self) -> Option<&Finished> {
        self.finished.last()
    }
}

/// What a theme's shape makes the user's default of a setting; None for a
/// setting it has no say in.
pub(super) fn default_from(shape: &Shape, name: &str, want: Want) -> Option<Value<'static>> {
    let value = match name {
        "panel_ground" => Value::Switch(shape.ground),
        "tool_strip_wide" => Value::Switch(shape.strip_wide),
        "panel_corner_radius" => Value::Amount(shape.corner),
        "panel_gap" => Value::Amount(shape.gap),
        "panel_border_px" => Value::Amount(shape.border),
        "rounded_corner_amount" => Value::Amount(shape.rounding),
        "row_padding" => Value::Amount(shape.row_padding),
        "section_padding" => Value::Amount(shape.section_padding),
        "small_controls" => Value::Amount(shape.controls),
        "tab_style" => Value::Text(shape.tabs.name()),
        _ => return None,
    };
    let asked = matches!((want, value), (Want::Switch, Value::Switch(_)) | (Want::Amount, Value::Amount(_)) | (Want::Text, Value::Text(_)));
    asked.then_some(value)
}
