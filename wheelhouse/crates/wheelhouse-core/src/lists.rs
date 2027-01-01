//! Lists a person searches and picks from: commands, settings, themes and
//! the like. docs/design/lists.md.
use std::collections::HashSet;
use std::fmt::Write;
use std::hash::BuildHasher;
use std::ops::Range;

use foldhash::fast::FixedState;

mod search;
#[cfg(test)]
mod tests;

use crate::settings::{self, Kind, Level, Part, Query, Setting, Value, Want};
pub use search::{find, matches};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowKind {
    Command,
    Setting,
    Project,
    Theme,
    View,
    Folder,
    File,
    /// Something to say about the rows after it.
    Notice,
    /// A table a server lists.
    Table,
}

/// How a row's value is shown and changed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Control {
    #[default]
    None,
    /// Typed in place.
    Text,
    Switch(bool),
    /// How far along its range the value is; past 0 to 1 when it is outside.
    Slider(f32),
    /// The host supplies the value, under this name.
    FromHost(&'static str),
    /// The host supplies the action, under this name.
    HostAction(&'static str),
}

/// What a row can do about this device differing from the person's others.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Here {
    #[default]
    Nothing,
    /// It has the same value everywhere, and can have its own here.
    CanDiffer,
    /// It has its own here, and can have the same as everywhere.
    Differs,
}

/// One row. Its texts are read through List::text.
#[derive(Clone, Debug)]
pub struct Row {
    /// The same for as long as the row stands for the same thing.
    pub key: u64,
    pub kind: RowKind,
    /// Whose setting or project it is, as the host names it.
    pub owner: u64,
    pub id: Range<usize>,
    pub label: Range<usize>,
    pub about: Range<usize>,
    pub value: Range<usize>,
    /// What an editor of the value starts with.
    pub typed: Range<usize>,
    pub control: Control,
    /// Where a setting's value comes from, such as "You" or "Default".
    pub from: &'static str,
    pub here: Here,
    /// Its owner has a value saved, which can go back to the default.
    pub reverts: bool,
    /// A default its C call site declares.
    pub declared: bool,
    /// Its value reads as code, not prose.
    pub code: bool,
    pub depth: u32,
    /// For a folder: whether what is in it is listed under it.
    pub open: bool,
    range: Option<(f32, f32)>,
    whole: bool,
    /// The few values it has, each with what a person reads for it.
    choices: &'static [(&'static str, &'static str)],
}

/// What a command, project, theme, View or file is listed as.
#[derive(Clone, Copy, Debug, Default)]
pub struct Item<'a> {
    pub owner: u64,
    pub id: &'a str,
    pub label: &'a str,
    pub about: &'a str,
}

/// An amount declared in code, which no scope's table lists.
#[derive(Clone, Copy, Debug)]
pub struct Declared {
    pub default: f32,
    pub range: Option<(f32, f32)>,
}

/// Rows in the order they were added, those the query matches, and which are
/// selected. Refilled when what it shows changes; its buffers are kept.
#[derive(Default)]
pub struct List {
    query: String,
    text: String,
    rows: Vec<Row>,
    /// The rows the selection runs between, by key; 0 for none.
    cursor: u64,
    mark: u64,
    open: HashSet<u64, FixedState>,
    written: String,
}

fn key(kind: RowKind, owner: u64, id: &str) -> u64 {
    // 0 is no row.
    FixedState::default().hash_one((kind, owner, id)).max(1)
}

impl List {
    /// Starts it again for `query`. A new query selects nothing.
    pub fn begin(&mut self, query: &str) {
        self.rows.clear();
        self.text.clear();
        if self.query != query {
            self.query.clear();
            self.query.push_str(query);
            (self.cursor, self.mark) = (0, 0);
        }
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }
    pub fn text(&self, range: &Range<usize>) -> &str {
        &self.text[range.clone()]
    }

    fn put(&mut self, text: &str) -> Range<usize> {
        let start = self.text.len();
        self.text.push_str(text);
        start..self.text.len()
    }

    fn push(&mut self, kind: RowKind, item: Item) -> &mut Row {
        let row = Row {
            key: key(kind, item.owner, item.id),
            kind,
            owner: item.owner,
            id: self.put(item.id),
            label: self.put(item.label),
            about: self.put(item.about),
            value: 0..0,
            typed: 0..0,
            control: Control::None,
            from: "",
            here: Here::Nothing,
            reverts: false,
            declared: false,
            code: false,
            depth: 0,
            open: false,
            range: None,
            whole: false,
            choices: &[],
        };
        self.rows.push(row);
        self.rows.last_mut().expect("just pushed")
    }

    /// Lists a command if the query matches its label, description, tags or
    /// one of its key bindings.
    pub fn command<'a>(&mut self, item: Item<'a>, tags: &'a str, bindings: impl IntoIterator<Item = &'a str>) {
        let query = &self.query;
        if [item.label, item.about, tags].into_iter().chain(bindings).any(|text| matches(query, text)) {
            self.push(RowKind::Command, item);
        }
    }

    /// Lists a project, theme or View if the query matches its label.
    pub fn item(&mut self, kind: RowKind, item: Item) {
        if matches(&self.query, item.label) {
            self.push(kind, item);
        }
    }

    /// Lists a table if the query matches its label or what it holds, those
    /// of its owner's that match by label first.
    pub fn table(&mut self, item: Item) {
        let labelled = matches(&self.query, item.label);
        if !labelled && !matches(&self.query, item.about) {
            return;
        }
        self.push(RowKind::Table, item);
        let before = &self.rows[..self.rows.len() - 1];
        let passed =
            |row: &&Row| labelled && row.kind == RowKind::Table && row.owner == item.owner && !matches(&self.query, self.text(&row.label));
        let at = before.len() - before.iter().rev().take_while(passed).count();
        self.rows[at..].rotate_right(1);
    }

    /// Lists a file or folder if `needle`, the part of the query that isn't
    /// the path of the folder it is in, matches its label. Returns whether
    /// what is in it goes under it.
    pub fn file(&mut self, folder: bool, item: Item, needle: &str, depth: u32) -> bool {
        if !matches(needle, item.label) {
            return false;
        }
        let kind = if folder { RowKind::Folder } else { RowKind::File };
        let open = folder && self.open.contains(&key(kind, item.owner, item.id));
        let row = self.push(kind, item);
        (row.depth, row.open) = (depth, open);
        open
    }

    pub fn set_open(&mut self, key: u64, open: bool) {
        if open {
            self.open.insert(key);
        } else {
            self.open.remove(&key);
        }
    }

    /// Lists a scope's settings: those that are shown, and that the query
    /// matches by name, label or description. `saved` finds what is saved of
    /// each for `owner`.
    pub fn settings<'a>(&mut self, scope: &str, owner: u64, saved: impl Fn(&str) -> Query<'a>) {
        for setting in settings::listed(scope) {
            let shown = setting
                .shown_when
                .is_none_or(|(switch, on)| settings::value_of(&Query { want: Want::Switch, ..saved(switch) }) == Value::Switch(on));
            let texts = [setting.name, setting.label, setting.description];
            if shown && texts.into_iter().any(|text| matches(&self.query, text)) {
                self.setting(setting, owner, &saved(setting.name));
            }
        }
    }

    /// Lists an amount declared in code if the query matches it.
    pub fn declared(&mut self, item: Item, declared: Declared, saved: &Query) {
        if ![item.id, item.label, item.about].into_iter().any(|text| matches(&self.query, text)) {
            return;
        }
        let query = Query { want: Want::Amount, declared: Some(declared.default), ..*saved };
        let row = self.push(RowKind::Setting, item);
        row.range = declared.range;
        row.declared = true;
        self.show(&query, true);
    }

    fn setting(&mut self, setting: &'static Setting, owner: u64, saved: &Query) {
        let item = Item { owner, id: setting.name, label: setting.label, about: setting.description };
        let row = self.push(RowKind::Setting, item);
        row.choices = setting.choices;
        let mut want = Want::Text;
        let mut has_default = false;
        match setting.kind {
            Kind::Switch { .. } => (want, has_default) = (Want::Switch, true),
            Kind::Count { default, min, max } => {
                (want, has_default) = (Want::Count, default.is_some());
                (row.range, row.whole) = (Some((min as f32, max as f32)), true);
            }
            Kind::Amount { min, max, .. } => {
                (want, has_default) = (Want::Amount, true);
                row.range = Some((min, max));
            }
            Kind::Text { default } => has_default = default.is_some(),
            // Changed at the sidebar's foot, by moving them.
            Kind::Commands { .. } => {
                self.show(saved, true);
                self.rows.last_mut().expect("just pushed").control = Control::None;
                return;
            }
            Kind::FromHost(name) => {
                row.control = Control::FromHost(name);
                return;
            }
            Kind::HostAction(name) => {
                row.control = Control::HostAction(name);
                return;
            }
            Kind::Color | Kind::Code | Kind::Source | Kind::Path | Kind::Colors | Kind::Runs { .. } => row.code = true,
        }
        self.show(&Query { want, ..*saved }, (has_default || setting.inherited) && setting.revertible);
    }

    /// Gives the last row its value: as saved, with what it is read as after
    /// it when that isn't what was saved.
    fn show(&mut self, query: &Query, reverts: bool) {
        let own = settings::own_saved(query);
        let value = settings::value_of(query);
        let start = self.text.len();
        if let Some(own) = own.filter(|own| settings::parse(query.want, own).is_none()) {
            let _ = write!(self.text, "{own} (");
        }
        let read = self.text.len();
        let _ = match value {
            Value::Switch(on) => write!(self.text, "{on}"),
            Value::Count(count) => write!(self.text, "{count}"),
            Value::Amount(amount) => write!(self.text, "{amount:?}"),
            Value::Text(text) => write!(self.text, "{text}"),
        };
        let shown = read..self.text.len();
        if read != start {
            self.text.push(')');
        }
        let value_text = start..self.text.len();
        let typed = match (own, value) {
            // `true` for a switch saved as `1`, as the row shows it.
            (Some(own), Value::Count(_) | Value::Amount(_)) => self.put(own),
            _ => shown,
        };
        let Some(row) = self.rows.last_mut() else { return };
        (row.value, row.typed) = (value_text, typed);
        row.reverts = reverts && own.is_some();
        row.from = settings::source_of(query);
        let on_device = query.levels[Level::Device as usize].map(|own| !own.is_empty());
        let is_users = query.levels.iter().position(Option::is_some) == Some(Level::Device as usize);
        row.here = match on_device {
            Some(differs) if is_users && settings::part_of(query.name) == Part::You => {
                if differs {
                    Here::Differs
                } else {
                    Here::CanDiffer
                }
            }
            _ => Here::Nothing,
        };
        // It goes back to what it is everywhere before it can go further.
        row.reverts &= row.here != Here::Differs;
        let along = |value: f32| row.range.map_or(Control::Text, |(min, max)| Control::Slider((value - min) / (max - min)));
        row.control = match value {
            Value::Switch(on) => Control::Switch(on),
            Value::Count(count) => along(count as f32),
            Value::Amount(amount) => along(amount),
            Value::Text(_) => Control::Text,
        };
        row.code |= !matches!(value, Value::Text(_));
    }

    /// What a control moved to `along` its row's range saves: `1` or `0` for
    /// a switch.
    pub fn moved(&mut self, row: usize, along: f32) -> Option<&str> {
        let row = self.rows.get(row)?;
        self.written.clear();
        let _ = match (row.control, row.range) {
            (Control::Switch(_), _) => write!(self.written, "{}", (along != 0.0) as u8),
            (_, Some((min, max))) => {
                let value = (along * (max - min) + min).clamp(min, max);
                if row.whole {
                    write!(self.written, "{}", value as u64)
                } else {
                    write!(self.written, "{value:.6}")
                }
            }
            _ => return None,
        };
        Some(&self.written)
    }

    /// What typing `text` in a row saves, if anything yet. One of a few values
    /// or a theme is saved once `text` names it, and at the end as the first
    /// it matches, so no part of a name is ever saved.
    pub fn typed<'a>(
        &self,
        row: usize,
        text: &'a str,
        finished: bool,
        mut themes: impl Iterator<Item = &'a str> + Clone,
    ) -> Option<&'a str> {
        let row = self.rows.get(row)?;
        if !row.choices.is_empty() {
            let mut choices = row.choices.iter();
            if text.is_empty() {
                // Back to what it has without.
                return finished.then_some(text);
            }
            let named = choices.clone().find(|(value, label)| *value == text || *label == text);
            let matched = || choices.find(|(value, label)| finished && (matches(text, value) || matches(text, label)));
            return named.or_else(matched).map(|(value, _)| *value);
        }
        if self.text(&row.id) != "theme" {
            return Some(text);
        }
        let named = themes.clone().find(|theme| *theme == text);
        named.or_else(|| themes.find(|theme| finished && !text.is_empty() && matches(text, theme)))
    }

    fn place(&self, key: u64) -> Option<usize> {
        self.rows.iter().position(|row| row.key == key).filter(|_| key != 0)
    }

    /// The rows selected, and the one the keys move from.
    pub fn selected(&self) -> Option<(Range<usize>, usize)> {
        let (cursor, mark) = (self.place(self.cursor)?, self.place(self.mark));
        let mark = mark.unwrap_or(cursor);
        Some((cursor.min(mark)..cursor.max(mark) + 1, cursor))
    }

    /// The row Return takes: the selected one, or the first when none is.
    /// None when several are selected.
    pub fn chosen(&self) -> Option<usize> {
        match self.selected() {
            None => (!self.rows.is_empty()).then_some(0),
            Some((rows, cursor)) => (rows.len() == 1).then_some(cursor),
        }
    }

    /// Selects `row`, or up to it from where the selection began.
    pub fn select(&mut self, row: Option<usize>, extend: bool) {
        self.cursor = row.and_then(|row| self.rows.get(row)).map_or(0, |row| row.key);
        if !extend || self.mark == 0 {
            self.mark = self.cursor;
        }
    }

    /// Moves the selection by rows. Past either end is no selection, and past
    /// that the other end.
    pub fn step(&mut self, rows: i64, extend: bool) {
        // 0 is no selection; the rows count from 1.
        let count = self.rows.len() as i64;
        let at = self.selected().map_or(0, |(_, cursor)| cursor as i64 + 1) + rows;
        let at = if at < 0 {
            count
        } else if at > count {
            0
        } else {
            at
        };
        self.select(usize::try_from(at - 1).ok(), extend);
    }

    /// Moves the selection by a page of rows, stopping at the ends.
    pub fn page(&mut self, rows: i64, extend: bool) {
        let count = self.rows.len() as i64;
        let at = self.selected().map_or(0, |(_, cursor)| cursor as i64 + 1) + rows;
        self.select(usize::try_from(at.clamp(1, count.max(1)) - 1).ok(), extend);
    }
}
