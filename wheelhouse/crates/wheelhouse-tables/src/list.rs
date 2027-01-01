//! A described table as a list of two-line rows, for a table of things to
//! read and act on (docs/core/sidebar-design/inbox.md): laid out by the
//! roles its description gives its fields, with a tab for each view of it
//! the link names.
use binnacle_core::{Axis, Condition, ConditionKind, Grid, Key, Value};
use binnacle_described::{address_kind, Column as Field};
use binnacle_format::Value as Cell;
use binnacle_layout::view::{self, Direction, SortColumn, ViewSpec};
use binnacle_layout::JsonId;

use crate::described::Described;
use crate::{capitalize, selecting::Narrowing, Kind, Table};

/// A view of a list: the rows whose `field` is `value`, or all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub label: String,
    pub field: String,
    pub value: Option<String>,
}

impl Tab {
    /// Reads `field:label:value`; without a value, every row.
    pub(crate) fn parse(text: &str) -> Option<Tab> {
        let mut parts = text.splitn(3, ':');
        let (field, label) = (parts.next()?, parts.next()?);
        let value = parts.next().filter(|value| !value.is_empty()).map(String::from);
        (!field.is_empty() && !label.is_empty()).then(|| Tab { label: label.into(), field: field.into(), value })
    }
}

/// How a link's list is laid out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct List {
    pub tabs: Vec<Tab>,
    /// The fields it starts sorted by, and whether each descends.
    pub sort: Vec<(String, bool)>,
    /// What it says when its first tab has no rows.
    pub empty: String,
    /// It is cards, not rows.
    pub cards: bool,
    /// How many rows it has as part of a page; 0 for all of them.
    pub limit: usize,
    /// What it is called there.
    pub title: String,
    /// The workspace template that shows all of it, and one row chosen; the
    /// table itself and what the row is about, without one.
    pub opens: String,
}

impl List {
    /// Whether it is part of a page, not one that scrolls by itself.
    pub fn is_page(&self) -> bool {
        self.cards || self.limit != 0
    }

    /// The View Spec it starts with: its first tab, its sort, and only the
    /// field `shown` as a column.
    pub(crate) fn spec<'a>(&self, columns: impl Iterator<Item = &'a str>, shown: Option<&str>) -> ViewSpec<JsonId, JsonId> {
        let mut spec = ViewSpec::default();
        let conditions = self.tabs.first().and_then(|tab| {
            let value = tab.value.clone()?;
            Some(view::Condition {
                id: tab.field.as_str().into(),
                kind: view::ConditionKind::OneOf { values: vec![Some(value)] },
                not: false,
            })
        });
        spec.rows.filter.conditions = conditions.into_iter().collect();
        spec.rows.sort = (self.sort.iter())
            .map(|(field, descends)| SortColumn {
                id: field.as_str().into(),
                direction: if *descends { Direction::Descending } else { Direction::Ascending },
            })
            .collect();
        spec.cols.hidden = columns.filter(|name| Some(*name) != shown).map(JsonId::from).collect();
        spec
    }
}

impl Table {
    pub fn as_list(&self) -> Option<&List> {
        match &self.kind {
            Kind::Described(d) => d.list.as_ref(),
            _ => None,
        }
    }

    /// Leaves the badge `field` out of each row's first line, for a host that
    /// says it itself.
    pub fn omit_badge(&mut self, field: &str) {
        if let Kind::Described(d) = &mut self.kind {
            d.narrowed = Some(field.to_owned());
        }
    }

    /// What to say in place of rows when there are none.
    pub fn empty_message(&mut self, grid: &Grid) -> &str {
        if !self.is_empty() {
            return "";
        }
        match self.as_list() {
            Some(list) if !list.empty.is_empty() && self.tab(grid).unwrap_or(0) == 0 => &list.empty,
            Some(_) => "Nothing here.",
            None => "",
        }
    }

    /// Which tab the rows are filtered to: none where the user filtered them
    /// some other way.
    pub fn tab(&self, grid: &Grid) -> Option<usize> {
        self.as_list()?.tabs.iter().position(|tab| {
            let Some(key) = self.field(&tab.field) else { return false };
            // Read each frame, so nothing is built to compare with.
            let asked = grid.latest_view().axis(Axis::Rows).filter.conditions.conditions();
            let one_of = asked.iter().filter(|condition| condition.key == key).find_map(|condition| match &condition.kind {
                ConditionKind::OneOf(values) => Some((&values[..], condition.not)),
                _ => None,
            });
            match (one_of, tab.value.as_deref()) {
                (None, None) => true,
                (Some(([Value::Text(only)], false)), Some(value)) => only == value,
                _ => false,
            }
        })
    }

    pub fn set_tab(&mut self, grid: &mut Grid, index: usize) {
        if self.tab(grid) == Some(index) {
            return;
        }
        let Some(tab) = self.as_list().and_then(|list| list.tabs.get(index)) else { return };
        let Some(key) = self.field(&tab.field) else { return };
        let one_of = tab.value.as_deref().map(|value| only(key, value));
        let narrowed = one_of.is_some().then(|| tab.field.clone());
        if let Kind::Described(d) = &mut self.kind {
            d.narrowed = narrowed;
        }
        Table::column(grid, key).write(grid, None, one_of);
        self.selecting.narrowing = Narrowing::Chosen;
    }

    fn field(&self, name: &str) -> Option<Key> {
        match &self.kind {
            Kind::Described(d) => d.source.column_key(name),
            _ => None,
        }
    }
}

fn only(key: Key, value: &str) -> Condition {
    Condition::one_of(key, vec![Value::Text(value.to_owned())])
}

impl Described {
    /// The first line of row `row`: its badges and its place, then after a
    /// tab its time. The badge a tab narrows to is left
    /// out: every row has it.
    pub(crate) fn first_line(&self, row: Key, out: &mut String) {
        let start = out.len();
        for role in ["badge", "place"] {
            for column in self.with_role(role).filter(|column| self.narrowed.as_deref() != Some(column.name())) {
                let at = out.len();
                if at != start {
                    out.push_str(" · ");
                }
                let text = out.len();
                self.cell_into(row, column.key(), out);
                if out.len() == text {
                    out.truncate(at);
                } else {
                    capitalize(out, text);
                }
            }
        }
        out.push('\t');
        if let Some(time) = self.with_role("time").next() {
            self.cell_into(row, time.key(), out);
        }
    }

    pub(crate) fn with_role<'a>(&'a self, role: &'a str) -> impl Iterator<Item = &'a Field> + 'a {
        self.source.columns().iter().filter(move |column| column.roles().iter().any(|has| has == role))
    }

    /// The addresses in row `row`'s `links` field, kind then address.
    pub(crate) fn links(&self, row: Key) -> Option<Vec<(String, String)>> {
        let links = self.with_role("links").next()?;
        let Some(Cell::Nested(links)) = self.source.cell(row, links.key()) else { return Some(Vec::new()) };
        let addresses = links.as_array().into_iter().flatten().filter_map(|link| link.get("address")?.as_str());
        Some(addresses.filter_map(|address| Some((address_kind(address)?.to_owned(), address.to_owned()))).collect())
    }
}
