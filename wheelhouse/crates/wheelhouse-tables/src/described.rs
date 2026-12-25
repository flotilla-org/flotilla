//! A described table: binnacle-described's source over a table a server
//! describes, opened by its link. Its columns are laid out as binnacle lays
//! out every described table until the server's Presentations come.

use std::time::Duration;

use std::borrow::Cow;
use std::fmt::Write;

use binnacle_core::{Axis, Grid, Key, ParamValue};
use binnacle_described::{decoded, DescribedSource, Event, HostRequest, Received, Scope, Status, Unserved, Verbs};
use binnacle_format::{format, FixedOffset, FormatContext, FormatOptions, Timestamp, Value};
use binnacle_layout::{JsonId, Layout};
use rigging_verbs::for_person;

use wheelhouse_core::item_actions::{item_actions, ItemActions, Role, SourceVerb};

use crate::addressee::Addressee;
use crate::inbox;
use crate::list::{List, Tab};
use crate::port::{Came, Port, Slot};
use crate::selecting::{field, Item};
use crate::{Align, Random};

/// The slots: the rows' watch, each verbs table's, the
/// addressee's, then one per verb request from [`FIRST_RUN`] on.
const ROWS: Slot = 0;
const VERB_TABLES: [(Slot, &str); 2] = [(1, "verbs"), (2, "verbs_params")];
/// The watch of whom an inbox's messages go to.
const ADDRESSEE: Slot = 3;
const FIRST_RUN: Slot = 16;

/// How often a table with relative dates redraws, to keep them current.
const RELATIVE_DATES: Duration = Duration::from_secs(1);

/// A table's link, taken apart from its server: the table and the rows'
/// scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub table: String,
    pub namespace: String,
    pub wheres: Vec<String>,
    /// It is laid out as a list.
    pub list: Option<List>,
    /// It keeps the rows of whoever is reading.
    pub own: bool,
}

/// What a link starts with that names no server: the flotillad subscribed to.
const SUBSCRIBED: &str = "flotilla:";

impl Link {
    /// Reads `flotilla:/tables/{table}[?query]`, which a saved workspace can
    /// keep as it names no socket; `reader` is who is reading. A
    /// `reader={field}` keeps the rows whose field names them.
    pub fn subscribed(link: &str, reader: &str) -> Option<Link> {
        Link::names_subscribed(link).then(|| Link::read(link, Some(reader)))?
    }

    /// Whether `link` is one [`Link::subscribed`] reads.
    pub fn names_subscribed(link: &str) -> bool {
        link.split_once("/tables/").is_some_and(|(base, _)| base == SUBSCRIBED)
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
    /// reads it) and any number of `where` clauses. `rows=list` lays it out
    /// as a list, with a `tab={field}:{label}:{value}` for each view of it
    /// and a `sort` of its fields, `-` before one that descends, and what to
    /// say when it is `empty`.
    pub fn read(link: &str, reader: Option<&str>) -> Option<Link> {
        let (link, query) = link.split_once('?').unwrap_or((link, ""));
        let (_, table) = link.rsplit_once("/tables/")?;
        let table = decoded(table)?;
        if table.is_empty() || table.contains('/') {
            return None;
        }
        let mut namespace = None;
        let mut wheres = Vec::new();
        let (mut listed, mut list, mut own) = (false, List::default(), false);
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = decoded(&value.replace('+', " "))?;
            match name {
                "namespace" => namespace = Some(value),
                "where" => wheres.push(value),
                "reader" => {
                    wheres.push(format!("{value} == {}", serde_json::json!(reader?)));
                    own = true;
                }
                "rows" => listed = value == "list",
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
        let namespace = namespace.unwrap_or_else(|| "default".into());
        Some(Link { table, namespace, wheres, list: listed.then_some(list), own })
    }

    fn scope(&self) -> Scope {
        self.wheres.iter().fold(Scope::new(self.namespace.clone()), |scope, clause| scope.with_where(clause.clone()))
    }
}

/// How the watch stands, beyond what the source's status says.
#[derive(Clone, Debug, Default, PartialEq)]
enum Connection {
    #[default]
    Open,
    Retrying {
        attempt: u32,
        status: Option<u16>,
        body: String,
    },
    Failed {
        status: Option<u16>,
        body: String,
    },
}

/// A described table: its source and the watch that feeds it.
pub struct Described {
    pub(crate) source: DescribedSource,
    /// Its server's verbs, built once from the `verbs` and `verbs_params`
    /// tables and shared with the source, whose row menus offer them.
    pub(crate) verbs: Verbs,
    /// Counts what came for `verbs`.
    pub(crate) catalogue: u64,
    /// It is laid out as a list.
    pub(crate) list: Option<List>,
    /// The field its list's tab narrows to one value.
    pub(crate) narrowed: Option<String>,
    /// Whom the messages in it go to, where it is another's inbox.
    pub(crate) addressee: Option<Addressee>,
    /// The slot the next verb request is sent in.
    next_run: Slot,
    pub(crate) port: Port,
    connection: Connection,
    /// The time its cells are drawn at.
    now: Timestamp,
    zone: FixedOffset,
    /// The columns have been laid out: once, when they are first described.
    laid_out: bool,
}

impl Described {
    /// Opens the table at `link`, its dates drawn `utc_offset` seconds east
    /// of UTC; `random` names each run of a verb.
    pub fn open(link: &Link, utc_offset: i32, random: Random) -> Described {
        // The verbs tables are the server's, whatever rows the link scopes.
        let verbs = Verbs::new(Scope::new(link.namespace.clone()));
        let source =
            DescribedSource::new(link.table.clone(), link.scope()).zone(FixedOffset(utc_offset)).verbs(verbs.clone()).random(random);
        Described {
            source,
            catalogue: 0,
            list: link.list.clone(),
            narrowed: link.list.as_ref().and_then(|list| list.tabs.first()).filter(|tab| tab.value.is_some()).map(|tab| tab.field.clone()),
            addressee: inbox::addressee(link).map(|address| Addressee::open(address, &link.namespace, verbs.clone(), random)),
            verbs,
            next_run: FIRST_RUN,
            port: Port::default(),
            now: Timestamp::from_unix_nanos(0),
            connection: Connection::Open,
            zone: FixedOffset(utc_offset),
            laid_out: false,
        }
    }

    /// Feeds the source what came, telling `grid` what changed, and asks
    /// for what the source asks. Returns how long until the table needs drawing
    /// again by itself (relative dates), or `None`, and whether any rows or
    /// columns changed.
    pub fn tick(&mut self, grid: &mut Grid, now: Timestamp) -> (Option<Duration>, bool) {
        self.now = now;
        let mut changed = false;
        let mut verbs_came = false;
        while let Some((slot, came)) = self.port.take() {
            let Came::Event(event) = came else { continue };
            if let Some(&(_, table)) = VERB_TABLES.iter().find(|(s, _)| *s == slot) {
                match event {
                    Event::Message(message) => {
                        self.verbs.receive(table, message);
                        verbs_came = true;
                    }
                    Event::Ended => self.verbs.ended(table),
                    // A server without verbs: its rows' menus offer none.
                    _ => {}
                }
                continue;
            }
            if slot == ADDRESSEE {
                if let Some(addressee) = &mut self.addressee {
                    addressee.receive(event);
                }
                continue;
            }
            if slot != ROWS {
                if let Some(addressee) = &mut self.addressee {
                    addressee.answered(&event);
                }
                match event {
                    Event::Answered { invocation, status, body } => self.source.verb_answered(grid, &invocation, status, &body),
                    Event::Lost { invocation, .. } => self.source.verb_lost(grid, &invocation),
                    Event::Unserved(Unserved::Request(request)) => {
                        if let Some(invocation) = invocation_of(&request) {
                            self.source.verb_lost(grid, invocation);
                        }
                    }
                    _ => {}
                }
                continue;
            }
            let received = match event {
                Event::Message(message) => {
                    self.connection = Connection::Open;
                    self.source.receive(message)
                }
                Event::Ended => self.source.ended(),
                Event::Retrying { attempt, status, body, .. } => {
                    self.connection = Connection::Retrying { attempt, status, body: text(&body) };
                    continue;
                }
                // The transport does not open a failed watch again, so this
                // stands until the table is opened anew.
                Event::Failed { status, body } => {
                    self.connection = Connection::Failed { status, body: text(&body) };
                    continue;
                }
                Event::Unserved(why) => {
                    self.connection = Connection::Failed { status: None, body: why.to_string() };
                    continue;
                }
                // Bytes that are no message: the stream goes on.
                _ => continue,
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
        self.catalogue += u64::from(verbs_came);
        if verbs_came && self.source.status().described {
            self.source.declare(grid);
        }
        self.serve();
        let options = FormatOptions::default();
        let relative = self.source.columns().iter().any(|c| options.relative_dates(c.role()));
        ((relative && self.source.row_count() != 0).then_some(RELATIVE_DATES), changed)
    }

    /// Opens the watches the source asks for: after what came (a stream
    /// that ended, columns described), and after a View Spec that changes
    /// the `where` clauses its filter sends.
    pub fn serve(&mut self) {
        while let Some(request) = self.source.poll_request() {
            match request {
                HostRequest::OpenWatch(_) => self.port.watch(ROWS, request),
                _ => {
                    self.port.invoke(self.next_run, request);
                    self.next_run += 1;
                }
            }
        }
        while let Some(request) = self.addressee.as_mut().and_then(Addressee::poll_request) {
            match request {
                HostRequest::OpenWatch(_) => self.port.watch(ADDRESSEE, request),
                _ => {
                    self.port.invoke(self.next_run, request);
                    self.next_run += 1;
                }
            }
        }
        while let Some(request) = self.verbs.poll_request() {
            let HostRequest::OpenWatch(watch) = &request else { continue };
            if let Some(&(slot, _)) = VERB_TABLES.iter().find(|(_, table)| *table == watch.table) {
                self.port.watch(slot, request);
            }
        }
    }

    /// Runs `action` on `rows` with `values` where it is one of the
    /// server's verbs, as an `ActionInvoked` asks; `false` for any other.
    pub fn invoke(&mut self, grid: &mut Grid, action: &str, rows: &[Key], values: &[(String, ParamValue)]) -> bool {
        let verb = self.source.invoke(grid, action, rows, values);
        self.serve();
        verb
    }

    /// Row `row`'s Item Actions: its kind's, then its server's verbs for its
    /// subject kind, the one marked default inline. `None` for a row with
    /// no subject. Built when asked, never each frame.
    pub fn item_actions(&self, row: Key) -> Option<ItemActions<String>> {
        let kind = self.source.row_subject_kind(row)?;
        let fields = self.source.row_fields(row)?;
        let verbs = (self.verbs.catalogue(|catalogue| {
            (catalogue.verbs_for(kind))
                .filter(|verb| for_person(verb, &fields))
                .map(|verb| SourceVerb {
                    verb: verb.name.clone(),
                    label: Cow::Owned(verb.label.clone()),
                    role: if verb.default { Role::Inline } else { Role::Secondary },
                })
                .collect::<Vec<_>>()
        }))
        .unwrap_or_default();
        Some(item_actions(kind, verbs))
    }

    /// How the columns start: binnacle's generic Layout (Nested columns
    /// hidden, the key then the state columns pinned leading), with the
    /// fields the server gave no title hidden too, as bookkeeping
    /// (`metadata.resourceVersion`). Hidden columns stay in the table, for
    /// filters and find.
    fn layout(&self) -> Layout<JsonId, JsonId> {
        let mut layout = self.source.presentation(None, None);
        if let Some(list) = &self.list {
            let columns = self.source.columns();
            let caption = self.with_role("caption").next().or(columns.first()).map(|column| column.name());
            layout.view = Some(list.spec(columns.iter().map(|column| column.name()), caption));
            layout.pins = None;
            return layout;
        }
        let untitled = self.source.columns().iter().filter(|c| c.title().is_none() && !c.nested());
        let hidden = &mut layout.view.get_or_insert_with(Default::default).cols.hidden;
        hidden.extend(untitled.map(|c| JsonId::from(c.name())));
        layout
    }

    /// Row `row` as a selection's item: its subject, its caption (its first
    /// column without one), and its body, else its titled fields.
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
        let caption = self.with_role("caption").next().or(columns.first());
        if let Some(caption) = caption {
            self.cell_into(row, caption.key(), &mut item.title);
        }
        if let Some(body) = self.with_role("body").next() {
            if let Some(Value::Text(body)) = self.source.cell(row, body.key()) {
                item.text.push_str(body);
            }
            return;
        }
        for column in columns.iter().filter(|c| c.title().is_some()) {
            let mut value = String::new();
            self.cell_into(row, column.key(), &mut value);
            field(column.header(), &value, &mut item.text);
        }
    }

    /// What to say about the table above it, if anything: connecting,
    /// loading, retrying, failed, or only part of its rows shown.
    pub fn status(&self) -> Option<String> {
        status_line(&self.connection, self.source.status(), self.source.row_count())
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

/// The status line for a watch as it stands, its source's status, and the
/// rows it holds. Until the first rows or `synced` come, the table has no
/// rows yet, which the body must not take for an empty table.
fn status_line(connection: &Connection, status: &Status, rows: usize) -> Option<String> {
    match connection {
        Connection::Failed { status, body } => {
            return Some(match (status, body.is_empty()) {
                (None, _) => format!("Couldn't read the table: {body}"),
                (Some(status), true) => format!("Couldn't read the table: HTTP {status}"),
                (Some(status), false) => format!("Couldn't read the table: HTTP {status}: {body}"),
            });
        }
        Connection::Retrying { attempt, status, body } => {
            let why = match status {
                Some(status) => format!("HTTP {status}"),
                None => body.clone(),
            };
            return Some(format!("Reconnecting (attempt {attempt}): {why}"));
        }
        Connection::Open => {}
    }
    if !status.described {
        return Some("Connecting…".into());
    }
    if !status.synced && rows == 0 {
        return Some("Loading…".into());
    }
    if status.partial {
        return Some(format!("Showing the first {rows} rows"));
    }
    None
}

/// The run a verb request is for.
pub(crate) fn invocation_of(request: &HostRequest) -> Option<&str> {
    match request {
        HostRequest::InvokeVerb(verb) => Some(&verb.invocation),
        HostRequest::FollowCommand(command) => Some(&command.invocation),
        _ => None,
    }
}

/// The start of a server's answer, as one line of text.
fn text(body: &[u8]) -> String {
    const MOST: usize = 120;
    let text = String::from_utf8_lossy(body);
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MOST) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_described_table_is_loading_until_its_first_rows_or_synced() {
        let mut status = Status::default();
        status.described = true;
        assert_eq!(status_line(&Connection::Open, &status, 0).as_deref(), Some("Loading…"));
        assert_eq!(status_line(&Connection::Open, &status, 3), None, "rows have come");
        status.synced = true;
        assert_eq!(status_line(&Connection::Open, &status, 0), None, "synced with no rows: an empty table");
    }
}
