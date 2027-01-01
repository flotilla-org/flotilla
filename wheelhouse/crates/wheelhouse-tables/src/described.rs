//! A described table: binnacle-described's source over a table a server
//! describes, opened by its link. Its columns are laid out as binnacle lays
//! out every described table until the server's Presentations come.

use std::time::Duration;

use std::fmt::Write;
use std::sync::Arc;

use binnacle_core::{Axis, Grid, Key, ParamValue};
use binnacle_described::{decoded, Column, DescribedSource, Listing, Received, Scope, Verbs};
use binnacle_format::{format, FixedOffset, FormatContext, FormatOptions, Timestamp, Value};
use binnacle_layout::{JsonId, Layout};
use wheelhouse_core::variables::{bind, bound, conjuncts};

use crate::addressee::Addressee;
use crate::feed::{Fed, Feed};
use crate::inbox;
use crate::list::{List, Tab};
use crate::selecting::{field, Item};
use crate::{Align, Random};

/// How often a table with relative dates redraws, to keep them current.
const RELATIVE_DATES: Duration = Duration::from_secs(1);
/// As that, for one that is part of a page: a minute is the least they say.
const PAGE_DATES: Duration = Duration::from_secs(60);
/// How many cards there are at most, where a link doesn't say.
const CARDS: usize = 60;

/// A table's link, taken apart from its server: the table and the rows'
/// scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub table: String,
    pub namespace: String,
    pub wheres: Vec<String>,
    /// The conditions that name variables of the workspace the table is in,
    /// each in force while they hold something.
    pub narrowed_by: Vec<String>,
    /// It is laid out as a list.
    pub list: Option<List>,
    /// It keeps the rows of whoever is reading.
    pub own: bool,
    /// Which subscription it is read from, as [`Link::source`]; `None` for a
    /// link that names its server.
    pub source: Option<String>,
    /// What its server lists beside it, once a provider has read that.
    pub listing: Arc<Listing>,
}

/// What a link starts with that names no server: the flotillad subscribed
/// to, or another subscription by its ID after the colon.
const SUBSCRIBED: &str = "flotilla:";

impl Link {
    /// Reads `flotilla:[subscription]/tables/{table}[?query]`, which a saved workspace can
    /// keep as it names no socket; `reader` is who is reading. A
    /// `reader={field}` keeps the rows whose field names them.
    pub fn subscribed(link: &str, reader: &str) -> Option<Link> {
        let source = Link::source(link)?.to_owned();
        Some(Link { source: Some(source), ..Link::read(link, Some(reader))? })
    }

    /// The subscription a link names by its ID, empty for the first; `None`
    /// for a link that names a server.
    pub fn source(link: &str) -> Option<&str> {
        link.split_once("/tables/")?.0.strip_prefix(SUBSCRIBED).filter(|id| !id.contains('/'))
    }

    /// Whether `link` is one [`Link::subscribed`] reads.
    pub fn names_subscribed(link: &str) -> bool {
        Link::source(link).is_some()
    }

    /// The table a link that names no server names.
    pub fn subscribed_table(link: &str) -> Option<String> {
        if !Link::names_subscribed(link) {
            return None;
        }
        let (_, table) = link.split_once('?').unwrap_or((link, "")).0.rsplit_once("/tables/")?;
        decoded(table)
    }

    /// Reads what follows a link's server: `/tables/{table}[?query]`. The
    /// query may give `namespace` (`default` without one, as the server
    /// reads it) and any number of `where` clauses, or `scope` ones, which may
    /// name variables ([`Table::bind`](crate::Table::bind)). `rows=list` lays it out
    /// as a list, with a `tab={field}:{label}:{value}` for each view of it
    /// and a `sort` of its fields, `-` before one that descends, and what to
    /// say when it is `empty`. A `limit` makes it part of a page, of that many
    /// rows, and `rows=cards` one of cards, with a `title` and what it `opens`
    /// ([`Table::page`](crate::Table::page)).
    pub fn read(link: &str, reader: Option<&str>) -> Option<Link> {
        let (link, query) = link.split_once('?').unwrap_or((link, ""));
        let (_, table) = link.rsplit_once("/tables/")?;
        let table = decoded(table)?;
        if table.is_empty() || table.contains('/') {
            return None;
        }
        let mut namespace = None;
        let (mut wheres, mut narrowed_by) = (Vec::new(), Vec::new());
        let (mut listed, mut list, mut own) = (false, List::default(), false);
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = decoded(&value.replace('+', " "))?;
            match name {
                "namespace" => namespace = Some(value),
                "where" => wheres.push(value),
                "scope" => {
                    for clause in conjuncts(&value) {
                        if bound(clause).next().is_some() { &mut narrowed_by } else { &mut wheres }.push(clause.to_owned());
                    }
                }
                "reader" => {
                    wheres.push(format!("{value} == {}", serde_json::json!(reader?)));
                    own = true;
                }
                "rows" => {
                    listed = value == "list" || value == "cards";
                    list.cards = value == "cards";
                }
                "limit" => list.limit = value.parse().ok()?,
                "title" => list.title = value,
                "opens" => list.opens = value,
                "empty" => list.empty = value,
                "tab" => list.tabs.push(Tab::parse(&value)?),
                "sort" => list.sort.extend(value.split(',').map(|field| match field.strip_prefix('-') {
                    Some(field) => (field.to_owned(), true),
                    None => (field.to_owned(), false),
                })),
                // Anything else is the server's business, not the scope's.
                _ => {}
            }
        }
        if list.cards && list.limit == 0 {
            list.limit = CARDS;
        }
        let namespace = namespace.unwrap_or_else(|| "default".into());
        Some(Link { table, namespace, wheres, narrowed_by, list: listed.then_some(list), own, source: None, listing: Arc::default() })
    }

    fn scope(&self) -> Scope {
        self.wheres.iter().fold(Scope::new(self.namespace.clone()), |scope, clause| scope.with_where(clause.clone()))
    }
}

/// A described table: its source and what feeds it.
pub struct Described {
    pub(crate) link: Link,
    pub(crate) source: DescribedSource,
    pub(crate) feed: Feed,
    /// It is laid out as a list.
    pub(crate) list: Option<List>,
    /// The field its list's tab narrows to one value.
    pub(crate) narrowed: Option<String>,
    /// The time its cells are drawn at.
    now: Timestamp,
    zone: FixedOffset,
    /// The columns have been laid out: once, when they are first described.
    laid_out: bool,
    /// Each variable its link is narrowed by, and what it held when last read.
    bound: Vec<(String, Option<String>)>,
}

impl Described {
    /// Opens the table at `link`, its dates drawn `utc_offset` seconds east
    /// of UTC; `random` names each run of a verb.
    pub fn open(link: &Link, utc_offset: i32, random: Random) -> Described {
        // The verbs tables are the server's, whatever rows the link scopes.
        let verbs = Verbs::new(Scope::new(link.namespace.clone()));
        let source =
            DescribedSource::new(link.table.clone(), link.scope()).zone(FixedOffset(utc_offset)).verbs(verbs.clone()).random(random);
        let addressee = inbox::addressee(link).map(|address| Addressee::open(address, &link.namespace, verbs.clone(), random));
        Described {
            link: link.clone(),
            source,
            feed: Feed::new(verbs, addressee),
            list: link.list.clone(),
            narrowed: link.list.as_ref().and_then(|list| list.tabs.first()).filter(|tab| tab.value.is_some()).map(|tab| tab.field.clone()),
            now: Timestamp::from_unix_nanos(0),
            zone: FixedOffset(utc_offset),
            laid_out: false,
            bound: link.narrowed_by.iter().flat_map(|clause| bound(clause)).map(|name| (name.to_owned(), None)).collect(),
        }
    }

    /// Narrows the rows by what the variables its link names hold, as
    /// `value` gives them.
    pub fn bind<'a>(&mut self, value: impl Fn(&str) -> Option<&'a str>) {
        let mut changed = false;
        for (name, held) in &mut self.bound {
            let now = value(name);
            if held.as_deref() != now {
                *held = now.map(str::to_owned);
                changed = true;
            }
        }
        if changed {
            let narrowed = self.link.narrowed_by.iter().filter_map(|clause| bind(clause, &value));
            self.source.set_scope(narrowed.fold(self.link.scope(), Scope::with_where));
        }
    }

    /// Feeds the source what came, telling `grid` what changed, and asks
    /// for what the source asks. Returns how long until the table needs drawing
    /// again by itself (relative dates), or `None`, and whether any rows or
    /// columns changed.
    pub fn tick(&mut self, grid: &mut Grid, now: Timestamp) -> (Option<Duration>, bool) {
        self.now = now;
        let mut changed = false;
        while let Some(fed) = self.feed.next(&mut self.source, grid) {
            let received = match fed {
                Fed::Message(message) => self.source.receive(message),
                Fed::Ended => self.source.ended(),
            };
            if let Received::Applied(notices) = received {
                changed |= !notices.is_empty();
                let described = notices.iter().any(|(axis, _)| *axis == Axis::Cols);
                for (axis, notice) in notices {
                    grid.notify(axis, notice);
                }
                if let Some((spec, totals)) = self.source.poll_view() {
                    grid.view_changed(spec, totals);
                }
                // New columns: say what each supports, and lay them out the
                // first time.
                if described {
                    self.source.declare(grid);
                    if !self.laid_out {
                        self.layout().restore(grid, &self.source);
                        self.laid_out = true;
                    }
                }
            }
        }
        // What the row menus offer changed with the catalogue.
        if self.feed.learned() && self.source.status().described {
            self.source.declare(grid);
        }
        self.serve();
        let options = FormatOptions::default();
        let relative = self.source.columns().iter().any(|c| options.relative_dates(c.role()));
        let redraws = match &self.list {
            // Cards say no time.
            Some(list) if list.cards => None,
            Some(list) if list.limit != 0 => Some(PAGE_DATES),
            _ => Some(RELATIVE_DATES),
        };
        (redraws.filter(|_| relative && self.source.row_count() != 0), changed)
    }

    /// Asks for what the source asks: after what came, and after a View Spec
    /// that changes the `where` clauses its filter sends.
    pub fn serve(&mut self) {
        self.feed.serve(&mut self.source);
    }

    /// Runs `action` on `rows` with `values` where it is one of the
    /// server's verbs, as an `ActionInvoked` asks; `false` for any other.
    pub fn invoke(&mut self, grid: &mut Grid, action: &str, rows: &[Key], values: &[(String, ParamValue)]) -> bool {
        let verb = self.source.invoke(grid, action, rows, values);
        self.serve();
        verb
    }

    /// How the columns start: binnacle's own Layout for the description, or its list's.
    fn layout(&self) -> Layout<JsonId, JsonId> {
        let mut layout = self.source.default_layout();
        if let Some(list) = &self.list {
            let columns = self.source.columns();
            let caption = self.with_role("caption").next().or(columns.first()).map(|column| column.name());
            layout.view = Some(list.spec(columns.iter().map(|column| column.name()), caption));
            layout.pins = None;
            return layout;
        }
        layout
    }

    /// Row `row` as a selection's item: its subject, its caption (its first
    /// column without one), and its body, else the fields its table starts by
    /// showing and the rows it links to.
    pub fn read_item(&self, row: Key, item: &mut Item) {
        if let Some(address) = self.source.row_subject(row) {
            item.address.push_str(address);
            if let Some(kind) = self.source.row_subject_kind(row) {
                item.about.push((kind.to_owned(), address.to_owned()));
            }
        }
        // A table that says what to look at says it best.
        if let Some(links) = self.links(row) {
            item.about = links;
        }
        let columns = self.source.columns();
        let says = |column: &&Column| self.source.cell(row, column.key()).is_some_and(|value| *value != Value::Null);
        // A second caption stands in for a first the row hasn't got.
        let caption = self.with_role("caption").find(says).or(self.with_role("caption").next()).or(columns.first());
        if let Some(caption) = caption {
            self.cell_into(row, caption.key(), &mut item.title);
        }
        if let Some(body) = self.with_role("body").next() {
            if let Some(Value::Text(body)) = self.source.cell(row, body.key()) {
                item.text.push_str(body);
            }
            return;
        }
        let hidden = self.source.default_layout().view.map(|view| view.cols.hidden).unwrap_or_default();
        // What the row hasn't got would push what it links to out of sight.
        for column in columns.iter().filter(|c| says(c) && !hidden.contains(&JsonId::from(c.name()))) {
            let mut value = String::new();
            self.cell_into(row, column.key(), &mut value);
            field(column.header(), &value, &mut item.text);
        }
        let mut linked = String::new();
        self.linked(row, &mut linked);
        if !linked.is_empty() {
            item.text.push_str("\n\n");
            item.text.push_str(&linked);
        }
    }

    /// What to say about the table above it, if anything: connecting,
    /// loading, retrying, failed, only part of its rows shown, or a filter
    /// whose column has gone.
    pub fn status(&self) -> Option<String> {
        self.feed.status(&self.source).or_else(|| {
            let gone = self.source.conditions_gone().next()?;
            Some(format!("The filter on {gone} isn't applied: the table no longer has that column"))
        })
    }

    /// Writes a cell as it read at the last tick, and answers its side. A time its server
    /// says is `past` is never ahead: the two clocks need not agree.
    pub fn cell_into(&self, row: Key, col: Key, out: &mut String) -> Align {
        let Some(column) = self.source.column(col) else {
            return Align::Left;
        };
        let value = self.source.cell(row, col).unwrap_or(&Value::Null);
        let mut now = self.now;
        if let (Value::DateTime(at), true) = (value, column.roles().iter().any(|role| role == "past")) {
            now = now.max(*at);
        }
        let ctx = FormatContext::new(now, &self.zone);
        let formatted = format(value, column.unit(), column.role(), &FormatOptions::default(), &ctx);
        out.push_str(&formatted.text);
        match formatted.align {
            binnacle_format::Align::Start => Align::Left,
            binnacle_format::Align::End => Align::Right,
        }
    }

    pub fn header_into(&self, axis: Axis, key: Key, position: u64, out: &mut String) {
        match axis {
            Axis::Cols => out.push_str(self.source.column(key).map_or("", |c| c.header())),
            Axis::Rows if self.list.is_some() => self.first_line(key, out),
            Axis::Rows => {
                let _ = write!(out, "{}", position.saturating_add(1));
            }
        }
    }
}

/// The clause that keeps only the row of the subject at `address`.
pub fn row_at(address: &str) -> String {
    format!("address == {}", serde_json::json!(address))
}
