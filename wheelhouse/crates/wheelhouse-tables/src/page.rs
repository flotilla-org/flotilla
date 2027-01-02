//! A list's first rows as parts of a page, as rows or cards
//! (docs/design/page-parts.md, "A table on a page"): what each says, laid out
//! by the roles its description gives its fields, and what can be done with it.
use binnacle_core::{Axis, Grid, Key, ParamValue};
use binnacle_described::Relation;
use binnacle_format::Value;

use crate::acts::{acting, idle, Acting};
use crate::described::Described;
use crate::{capitalize, Kind, Provider, Table};

/// A row as a page shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageRow {
    /// Its subject, by kind and address; empty without one.
    pub kind: String,
    pub address: String,
    pub title: String,
    /// Where it is, and its badges.
    pub detail: String,
    pub time: String,
    pub state: String,
    /// The headers of what it is sorted to the front for.
    pub flags: Vec<String>,
    /// The change requests and issues of its subject.
    pub related: Vec<String>,
    /// The likeliest last; none on a card.
    pub buttons: Vec<PageButton>,
}

/// An act a row offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageButton {
    pub label: String,
    /// It runs as it is pressed, with nothing to write or answer first.
    pub runs: bool,
}

/// The rows as last read, for which data, catalogue and subjects.
#[derive(Debug, Default)]
pub(crate) struct Page {
    of: Option<(u64, u64, u64)>,
    keys: Vec<Key>,
    rows: Vec<PageRow>,
}

impl Table {
    /// The rows a page shows, the first `limit` of them or all, read again only when
    /// the table, its catalogue or `provider`'s subjects changed.
    pub fn page(&mut self, provider: Option<&Provider>) -> &[PageRow] {
        let catalogue = if let Kind::Described(d) = &self.kind { d.feed.served.server.catalogue } else { 0 };
        let of = Some((self.revision, catalogue, provider.map_or(0, |provider| provider.acts_revision().1)));
        if self.page.of != of {
            let count = match &mut self.kind {
                Kind::Described(d) => match &d.list {
                    Some(list) if list.limit != 0 => list.limit as u64,
                    Some(list) if list.cards => d.source.count(Axis::Rows),
                    _ => 0,
                },
                _ => 0,
            };
            let keys = self.shown(Axis::Rows, 0..count);
            let rows = match &mut self.kind {
                Kind::Described(d) => keys.iter().map(|&row| d.page_row(row, provider)).collect(),
                _ => Vec::new(),
            };
            self.page = Page { of, keys, rows };
        }
        &self.page.rows
    }

    /// The rows [`Table::page`] last read.
    pub fn page_rows(&self) -> &[PageRow] {
        &self.page.rows
    }

    /// How the last act on the row at `index` of [`Table::page`] stands.
    pub fn page_acting<'a>(&self, grid: &'a mut Grid, index: usize) -> Acting<'a> {
        self.page.keys.get(index).map_or(Acting::Idle, |&row| acting(grid, row))
    }

    /// Runs button `button` of the row whose subject is at `address`, which has
    /// nothing to ask.
    pub fn page_press(&mut self, grid: &mut Grid, address: &str, button: usize) -> Result<(), String> {
        let row = self.row_of(address).ok_or("it has gone")?;
        idle(acting(grid, row))?;
        let Kind::Described(d) = &mut self.kind else { return Err("nothing can be done with it".into()) };
        let acts = d.acts(row);
        let (act, given) = acts.pressed(button, "")?;
        let act = &acts.acts[act];
        let values: Vec<(String, ParamValue)> = act.values(&given)?;
        d.invoke(grid, &act.verb, &[row], &values).then_some(()).ok_or_else(|| "its server no longer offers it".to_owned())
    }
}

impl Described {
    fn page_row(&mut self, row: Key, provider: Option<&Provider>) -> PageRow {
        let mut page = PageRow::default();
        if !self.list.as_ref().is_some_and(|list| list.cards) {
            let acts = self.acts(row);
            page.buttons = (acts.buttons.iter())
                .map(|button| PageButton { label: button.label.clone(), runs: button.text.is_none() && !button.asks })
                .collect();
        }
        let mut parent = None;
        if let Some((kind, address)) = self.source.row_subject_kind(row).zip(self.source.row_subject(row)) {
            page.kind = kind.to_owned();
            page.address = address.to_owned();
            (parent, page.related) = provider.map(|provider| provider.about(kind, address)).unwrap_or_default();
        }
        let says = |key: Key| self.source.cell(row, key).is_some_and(|value| *value != Value::Null);
        // A second caption stands in for a first the row hasn't got.
        let captions = || self.with_role("caption");
        if let Some(caption) = captions().find(|column| says(column.key())).or_else(|| captions().next()).or(self.source.columns().first())
        {
            self.cell_into(row, caption.key(), &mut page.title);
        }
        let mut details: Vec<String> = Vec::new();
        let mut add = |key: Key| {
            let mut text = String::new();
            self.cell_into(row, key, &mut text);
            if !text.is_empty() {
                details.push(text);
            }
        };
        if parent.is_none() {
            let keys = self.source.schema().into_iter().flat_map(|schema| &schema.foreign_keys);
            let fields = keys.filter(|key| key.relation == Some(Relation::Parent)).flat_map(|key| &key.fields);
            fields.filter_map(|field| self.source.column_key(field)).for_each(&mut add);
        }
        self.with_role("place").chain(self.with_role("badge")).for_each(|column| add(column.key()));
        page.detail = parent.into_iter().chain(details).collect::<Vec<_>>().join(" · ");
        if let Some(state) = self.with_role("state").next() {
            self.cell_into(row, state.key(), &mut page.state);
            capitalize(&mut page.state, 0);
        }
        if let Some(time) = self.with_role("time").next() {
            self.cell_into(row, time.key(), &mut page.time);
        }
        let sorted = self.list.iter().flat_map(|list| &list.sort);
        page.flags = sorted
            .filter_map(|(field, _)| self.source.column(self.source.column_key(field)?))
            .filter(|column| self.source.cell(row, column.key()) == Some(&Value::Bool(true)))
            .map(|column| column.header().to_owned())
            .collect();
        page
    }
}
