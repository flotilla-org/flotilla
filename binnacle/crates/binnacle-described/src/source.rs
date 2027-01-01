//! The Described Table source: a Table Source over the rows a described
//! table's stream carries, each parsed once against its field's type.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::rc::Rc;

use binnacle_core::{
    ActionMark, ActionOrigin, ActionParam, Aggregate, Availability, Axis, Blanks, BucketKind,
    ChangeNotice, Compared, Condition, ConditionTree, Distinct, DistinctQuery, DistinctValue,
    FacetOpening, FacetRoute, FacetSubject, FindDirection, FindMatch, FindQuery, Grid, Key,
    Located, ParamType, ParamValue, PickSubject, Picks, Position, ROW_SUBJECT, RowAction,
    SortColumn, SortSpec, Support, TextQuery, TextSupport, Totals, ViewSpec,
};
use binnacle_format::palette::Level;
use binnacle_format::{
    FixedOffset, FormatContext, FormatOptions, Role, Timestamp, Value, ValueType, Zone,
    format_stable,
};
use binnacle_group::items::{
    Attribute, Delta, Description, Item, ItemField, ItemId, ItemRead, ItemSource, Journal, Query,
    RelationField, Response, Version,
};
use binnacle_group::{GroupedMemory, Summary, Window, Zones};
use binnacle_memory::{
    FindCount, FindStep, MemorySource, Moved, PumpSource, TextMatcher, TypedKey, Viewed,
};

use crate::answer::{VerbAnswer, not_done, std_random};
use crate::clause::{clauses, native_sent};
use crate::facet::{self, ADDRESS, Endpoint, Facet, Relation};
use crate::keys::StableKeys;
use crate::listing::Listing;
use crate::message::{Category, Field, FieldType, ForeignKey, Message, Row, RowsMessage, Schema};
use crate::question;
use crate::scope::{CommandRequest, HostRequest, ROW_CAP, Scope, VerbRequest, WatchRequest};
use crate::verbs::Verbs;
use crate::wire::{Wire, deterministic_cbor};

/// One row's Typed Values, in column order.
pub type Values = Vec<Value>;

/// Where a column's values refer to, from the schema's `foreignKeys`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// The table, `None` for this one.
    pub resource: Option<String>,
    pub field: String,
}

/// The row a row's foreign key refers to: the key, and the values it holds
/// in the row, one for each of the key's fields.
#[derive(Clone, Debug, PartialEq)]
pub struct Related<'a> {
    pub key: &'a ForeignKey,
    pub values: Vec<&'a Wire>,
}

impl Related<'_> {
    /// The table referred to, `None` for this one.
    pub fn resource(&self) -> Option<&str> {
        self.key.resource.as_deref()
    }
}

/// One of a row's Facets, read in that row.
#[derive(Clone, Debug, PartialEq)]
pub struct RowFacet<'a> {
    pub facet: &'a Facet,
    /// What it opens: the row the row's `facet-of` key refers to, or
    /// `None` for the row's own subject.
    pub of: Option<Related<'a>>,
    pub opening: Opening<'a>,
    /// Whether it can be reached: its state is one of its `reachable`
    /// values, or it lists none.
    pub reachable: bool,
    /// Why it can't be reached, when it can't and the row says.
    pub reason: Option<&'a str>,
}

/// One presentation of a subject, with the routes that open it.
#[derive(Clone, Debug, PartialEq)]
pub struct PresentationRoutes<'a> {
    /// The key the routes name, or `None` for a Facet that names none (it
    /// is a presentation of its own, with that one route).
    pub presentation: Option<&'a str>,
    /// The Facets that open it, in the order given.
    pub routes: Vec<RowFacet<'a>>,
}

/// Groups a subject's `facets` by the presentation they open. Pass them in
/// described order: the subject's own Facets first, then those of the
/// facet-of rows. Presentations come in the order of their first route, and
/// routes in the order given. A Facet with no presentation is a group of
/// its own.
pub fn group_by_presentation<'a>(
    facets: impl IntoIterator<Item = RowFacet<'a>>,
) -> Vec<PresentationRoutes<'a>> {
    let mut groups: Vec<PresentationRoutes<'a>> = Vec::new();
    for route in facets {
        let presentation = route.facet.presentation.as_deref();
        let group =
            presentation.and_then(|key| groups.iter_mut().find(|g| g.presentation == Some(key)));
        match group {
            Some(group) => group.routes.push(route),
            None => groups.push(PresentationRoutes {
                presentation,
                routes: vec![route],
            }),
        }
    }
    groups
}

/// The Row Action id of the presentation `presentation`, or, for a Facet
/// that names none, of the Facet at `index` of the schema's.
fn facet_action_id(presentation: Option<&str>, index: usize) -> String {
    match presentation {
        Some(presentation) => format!("facet:{presentation}"),
        None => format!("facet#{index}"),
    }
}

/// What a row gives a Facet's recipe.
#[derive(Clone, Debug, PartialEq)]
pub enum Opening<'a> {
    /// Each of the recipe's fields the row holds, by the recipe's name for
    /// it; one null in the row is left out.
    Endpoint(BTreeMap<&'a str, &'a Wire>),
    /// The command line, its templates filled from the row.
    Command(Vec<String>),
}

/// One column of a Described Table: its field, as the schema describes it.
#[derive(Clone, Debug)]
pub struct Column {
    key: Key,
    field: Field,
    header: String,
    expected: ValueType,
    role: Role,
    reference: Option<Reference>,
    mismatches: u64,
}

impl Column {
    pub fn key(&self) -> Key {
        self.key
    }

    pub fn field(&self) -> &Field {
        &self.field
    }

    pub fn name(&self) -> &str {
        &self.field.name
    }

    pub fn title(&self) -> Option<&str> {
        self.field.title.as_deref()
    }

    /// What its header shows: the title, else a heading made from the
    /// name.
    pub fn header(&self) -> &str {
        &self.header
    }

    pub fn field_type(&self) -> &FieldType {
        &self.field.field_type
    }

    /// The kind of Typed Value its values are read as.
    pub fn value_type(&self) -> ValueType {
        self.expected
    }

    pub fn unit(&self) -> Option<&str> {
        self.field.unit.as_deref()
    }

    pub fn nullable(&self) -> bool {
        self.field.nullable()
    }

    pub fn roles(&self) -> &[String] {
        &self.field.roles
    }

    /// The role the formatter draws its values with.
    pub fn role(&self) -> Role {
        self.role
    }

    /// The level the field's categories give `value`, if any.
    pub fn level_of(&self, value: &Value) -> Option<Level> {
        let Value::Category { value, .. } = value else {
            return None;
        };
        (self.categories()?.iter())
            .find(|c| c.value == *value)?
            .level
    }

    pub fn categories(&self) -> Option<&[Category]> {
        self.field.categories.as_deref()
    }

    pub fn reference(&self) -> Option<&Reference> {
        self.reference.as_ref()
    }

    /// Whether its values are JSON trees: an object or array field.
    pub fn nested(&self) -> bool {
        self.expected == ValueType::Nested
    }

    /// How many of its values did not match its type and are Invalid.
    pub fn mismatches(&self) -> u64 {
        self.mismatches
    }
}

/// What a source did with a message.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[allow(clippy::large_enum_variant)]
pub enum Received {
    /// Applied: the Grid needs these Change Notices, in order.
    Applied(Vec<(Axis, ChangeNotice)>),
    /// Decoded but of a type this source does not know. The source is as
    /// it was.
    Unhandled(Unhandled),
}

/// What [`Received::Unhandled`] holds.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Unhandled {
    /// A message of a type this crate does not know ([`Message::Other`]).
    Message(Message),
}

/// What a source did with a batch of messages
/// ([`DescribedSource::receive_all`]).
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ReceivedAll {
    /// The Change Notices the Grid needs, in order.
    pub notices: Vec<(Axis, ChangeNotice)>,
    /// The messages of a type this source does not know, in order.
    pub unhandled: Vec<Unhandled>,
}

/// How far the rows have come.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Status {
    /// The `table` message has come.
    pub described: bool,
    /// A `synced` has come and no resync began since: the rows are the
    /// table as of then.
    pub synced: bool,
    /// A `rows` message since the last `table` had a cursor: the table has
    /// more rows than [`ROW_CAP`], and only those that came are shown
    /// ("10,000 of more"). Only a `table` starts it afresh, so a resync
    /// whose server sends none keeps it.
    pub partial: bool,
    /// How many rows match the Scope and the `where` clauses, if a `count`
    /// message gave it, and whether it is an estimate.
    pub count: Option<(u64, bool)>,
    /// How many rows match the Scope alone, if the last `count` message
    /// gave it: the rows' Totals.
    pub total: Option<u64>,
    /// Which life of the table the last `table` message named: `durable`
    /// for one that outlives the daemon.
    pub incarnation: Option<String>,
    /// The sequence the last `synced` or `progress` gave.
    pub sequence: Option<u64>,
}

/// More changed rows than this in one `rows` message are applied at once,
/// as the rows replaced, rather than value by value: each changed value in
/// a sorted column sorts the rows again, so a resync of a large sorted
/// table would be quadratic. Below it, moves and unmatched rows survive.
const BULK: usize = 256;

/// The Described Table source. Built from a [`Scope`], it asks its host to
/// open a watch ([`DescribedSource::poll_request`]), takes the messages
/// the host feeds back ([`DescribedSource::receive`]) and answers the Grid
/// as an In-Memory Table Source over the rows (sort, filter, find,
/// Distinct Values, hiding and grouping), through [`PumpSource`].
///
/// Each row is parsed once, as it comes, into Typed Values in column order
/// (see [`DescribedSource::cell`]). A row's Key is interned from the
/// deterministic CBOR of its primary-key tuple and a column's from its
/// field's name, so a row or column that leaves and comes back keeps its
/// Key, and as a Key is a hash of its identity, every source gives the same
/// row the same Key, barring a hash collision. The interner lets go of a
/// row's identity when the row goes, unless a collision gave it another
/// Key. A table with no primary key keys each row by where it came in its
/// stream instead (a resync's rows replace the held ones by place, not by
/// identity), so its Keys hold only within one source. Such a table has no
/// key tuples for live changes: an `upsert` or `delete` naming `[n]` is
/// taken to name the row at place `n` of the stream.
///
/// Live changes apply in place: an `upsert` changes or adds one row, a
/// `delete` removes one, and the sort, filters, moves and the Grid's state
/// all stay. A `resync`, or the stream's end ([`DescribedSource::ended`]),
/// starts a resync: the `table`, `rows` and `synced` that follow replace
/// the rows in place, and `synced` removes those that did not come again.
/// A `table` message once the columns are known is diffed by field name
/// (see [`DescribedSource::poll_view`]).
/// The host maps the row of an `Activated` Effect back to its primary key
/// with [`DescribedSource::row_identity`].
///
/// Sorting is the Sort Order with an invalid tier between nulls and typed
/// values. Rows that tie on every term of a sort, or within a group, break
/// the tie on the primary key, ascending, as a final term the applied View
/// Spec does not show; the Key is the last resort. Filters, find and
/// Distinct Values read each value's Stable Text, never its drawn text; a
/// null is a blank and an empty text is not.
/// It is `!Send` (it holds an `Rc<dyn Zone>` and boxed closures): use it
/// from one thread.
pub struct DescribedSource {
    table: String,
    scope: Scope,
    /// The `where` clauses the rows' conditions are sent as.
    wheres: Vec<String>,
    /// The fields whose Distinct Values the watch asks for.
    values: Vec<String>,
    /// Each field's Distinct Values as the server last sent them, and
    /// whether it has more.
    lists: HashMap<String, (Vec<(Wire, u64)>, bool)>,
    /// The clauses and fields the server refused
    /// ([`DescribedSource::refused`]), which are not asked for again while
    /// its streams stay up.
    refused: Option<(Vec<String>, Vec<String>)>,
    requests: VecDeque<HostRequest>,
    /// The clauses or the fields asked for changed and the host has not
    /// yet taken the request to open the watch again: messages still
    /// coming are from the stream it replaces.
    reopening: bool,
    zone: Rc<dyn Zone>,
    schema: Option<Schema>,
    columns: Vec<Column>,
    column_at: HashMap<Key, usize>,
    /// The primary key's field names.
    primary: Vec<String>,
    rows: Vec<Values>,
    /// Each row as it came, to read again when its field's type changes.
    raw: Vec<Row>,
    row_keys: Vec<Key>,
    row_at: HashMap<Key, usize>,
    row_ids: StableKeys,
    column_ids: StableKeys,
    /// The next ordinal a row of a table with no primary key is keyed by.
    ordinal: u64,
    grouped: GroupedMemory<Values>,
    /// The zones an `interval` bucket may name, beside the built-in ones.
    zones: Zones,
    /// The View Spec last asked for, applied again when the rows change.
    spec: ViewSpec,
    /// The View Spec last applied.
    applied: ViewSpec,
    /// The View Spec applied since a `table` message changed the columns,
    /// for the host to take.
    viewed: Option<(ViewSpec, Totals)>,
    /// While in a resync, the rows that have not come again since it began.
    unconfirmed: Option<HashSet<Key>>,
    status: Status,
    /// How many `rows` messages came since the `table`.
    pages: u64,
    mismatches: u64,
    verbs: Option<Verbs>,
    /// The verbs run whose outcomes have not all come.
    running: Vec<Running>,
    /// The random bytes of each invocation id.
    random: fn() -> [u8; 16],
    /// While a batch is taken, each axis whose groups are to be worked out
    /// again once it ends. Until then the groups are stale: nothing taking
    /// a message may read them to decide what to do.
    held: Option<[bool; 2]>,
    /// How many times the groups were worked out again for changed rows.
    regroups: u64,
    /// The rows as an Item Source describes them.
    items: Description,
    /// Where each of the description's relations is read from.
    relations: Vec<RelationRead>,
    /// Which rows changed since which version, for the Item Source's
    /// deltas.
    journal: Journal,
}

/// Where an Item Source relation of a described table is read from: the
/// first foreign key marked with a Relation that relates the row, or one
/// unmarked foreign key (a reference column), by its index in the schema.
#[derive(Clone, Debug)]
enum RelationRead {
    Marked(Relation),
    Key(usize),
}

/// What a verb runs on for one row ([`DescribedSource::verb_target`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerbTarget {
    pub address: String,
    /// It is something else the row is about, not its own subject.
    pub about: bool,
    /// The parameters the row gives the verb, by name.
    pub fills: Vec<(String, String)>,
}

/// A verb's run waiting on its subjects' outcomes.
struct Running {
    invocation: String,
    verb: String,
    /// A result names a subject to open.
    opens: bool,
    /// The command a `202` named, to follow.
    command: Option<String>,
    /// Each target still waiting, by its subject.
    waiting: Vec<(String, Key)>,
}

impl DescribedSource {
    /// A source for the rows of `table` within `scope`, its dates' Stable
    /// Text in UTC until [`DescribedSource::zone`] sets another.
    pub fn new(table: impl Into<String>, scope: Scope) -> DescribedSource {
        let mut source = DescribedSource {
            table: table.into(),
            scope,
            wheres: Vec::new(),
            values: Vec::new(),
            lists: HashMap::new(),
            refused: None,
            requests: VecDeque::new(),
            reopening: false,
            zone: Rc::new(FixedOffset(0)),
            schema: None,
            columns: Vec::new(),
            column_at: HashMap::new(),
            primary: Vec::new(),
            rows: Vec::new(),
            raw: Vec::new(),
            row_keys: Vec::new(),
            row_at: HashMap::new(),
            row_ids: StableKeys::default(),
            column_ids: StableKeys::default(),
            ordinal: 0,
            grouped: GroupedMemory::new(MemorySource::new(0, 0)),
            zones: Zones::default(),
            spec: ViewSpec::default(),
            applied: ViewSpec::default(),
            viewed: None,
            unconfirmed: None,
            status: Status::default(),
            pages: 0,
            mismatches: 0,
            verbs: None,
            running: Vec::new(),
            random: std_random,
            held: None,
            regroups: 0,
            items: Description::default(),
            relations: Vec::new(),
            journal: Journal::default(),
        };
        source.open_watch();
        source
    }

    /// This source with its server's verbs: each row's menu offers the
    /// verbs of its subject kind.
    pub fn verbs(mut self, verbs: Verbs) -> DescribedSource {
        self.set_verbs(verbs);
        self
    }

    /// Gives this source its server's verbs, as [`DescribedSource::verbs`]
    /// does; [`DescribedSource::declare`] offers them.
    pub fn set_verbs(&mut self, verbs: Verbs) {
        self.verbs = Some(verbs);
    }

    /// Resolves the zones an `interval` bucket names, beside `UTC` and
    /// fixed offsets, with `zones`: a bucket in a zone they cannot resolve
    /// is not applied. Takes effect when the rows group again.
    pub fn set_zones(&mut self, zones: Zones) {
        self.grouped.set_zones(zones.clone());
        self.zones = zones;
    }

    /// This source drawing each invocation id's random bytes from `random`,
    /// where std's per-process keys repeat from run to run (on wasm).
    pub fn random(mut self, random: fn() -> [u8; 16]) -> DescribedSource {
        self.random = random;
        self
    }

    /// This source with its dates' Stable Text (what filters and find
    /// match) in `zone`, as the host draws them.
    pub fn zone(mut self, zone: impl Zone + 'static) -> DescribedSource {
        let _ = self.set_zone(zone);
        self
    }

    /// Its dates' Stable Text in `zone` from now on, as the host draws them
    /// now. The rows, their Keys and the View Spec stay; the Grid needs the
    /// Change Notices returned, as filters, find and groups may now match
    /// other rows: the rows are `Reset` while a View Spec applies (and the
    /// columns too while grouped), and otherwise their content changed.
    pub fn set_zone(&mut self, zone: impl Zone + 'static) -> Vec<(Axis, ChangeNotice)> {
        self.zone = Rc::new(zone);
        if self.schema.is_none() {
            return Vec::new();
        }
        self.rebuild();
        let rows = self.count(Axis::Rows);
        if self.spec == ViewSpec::default() {
            return match rows {
                0 => Vec::new(),
                _ => vec![(Axis::Rows, ChangeNotice::ContentChanged(0..rows))],
            };
        }
        let mut notices = vec![(Axis::Rows, ChangeNotice::Reset(rows))];
        if self.grouped.grouped(Axis::Cols) {
            notices.push((Axis::Cols, ChangeNotice::Reset(self.count(Axis::Cols))));
        }
        notices
    }

    /// The zone its dates' Stable Text is in, which the host draws them in.
    pub fn time_zone(&self) -> &dyn Zone {
        &*self.zone
    }

    pub fn table(&self) -> &str {
        &self.table
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// Reads the rows within `scope` from now on, in the same columns: the
    /// source asks its host to open the watch again
    /// ([`DescribedSource::poll_request`]), and the rows held stay shown
    /// until the new stream's replace them in place. The scope it has
    /// changes nothing.
    pub fn set_scope(&mut self, scope: Scope) {
        if self.scope != scope {
            self.scope = scope;
            self.reopen();
        }
    }

    /// The next thing the source asks of its host: first, to open the
    /// watch, and again each time the stream ends, the filter changes the
    /// `where` clauses it sends or the columns change which fields' Distinct
    /// Values it asks for. A host opening the watch again drops the stream
    /// open before it feeds the new one's messages.
    pub fn poll_request(&mut self) -> Option<HostRequest> {
        let request = self.requests.pop_front();
        if matches!(request, Some(HostRequest::OpenWatch(_))) {
            self.reopening = false;
        }
        request
    }

    /// Whether a request waits for the host to take it
    /// ([`DescribedSource::poll_request`]): a host that reads its stream
    /// without polling between messages asks this after a View Spec
    /// applies, to drop the stream for a new one.
    pub fn has_request(&self) -> bool {
        !self.requests.is_empty()
    }

    /// The `where` clauses the rows' conditions are sent as, after the
    /// Scope's, in the condition language: each condition of the rows'
    /// Filter Spec (and each Slicer) that has one, in order. Every row
    /// that comes is filtered again, so what shows never depends on them.
    pub fn wheres(&self) -> &[String] {
        &self.wheres
    }

    /// The fields with a condition asked for that is not applied because the
    /// table has no such column now, by name, in order.
    pub fn conditions_gone(&self) -> impl Iterator<Item = Cow<'_, str>> {
        let slicers = self.spec.grouping.iter().flat_map(|g| &g.slicers);
        let conditions = self.spec.rows.filter.conditions.conditions();
        (conditions.iter().chain(slicers))
            .filter(|c| self.schema.is_some() && !self.column_at.contains_key(&c.key))
            .filter_map(|c| self.column_ids.identity(c.key))
            .map(String::from_utf8_lossy)
    }

    /// Asks to open the watch with the clauses in force, replacing a
    /// request not yet taken.
    fn open_watch(&mut self) {
        self.requests
            .retain(|r| !matches!(r, HostRequest::OpenWatch(_)));
        self.requests
            .push_back(HostRequest::OpenWatch(WatchRequest {
                table: self.table.clone(),
                scope: self.scope.clone(),
                wheres: self.wheres.clone(),
                values: self.values.clone(),
                limit: ROW_CAP,
            }));
    }

    /// Asks for what the columns and the View Spec applied call for, once
    /// the columns are known: the rows' conditions as clauses, and the
    /// Distinct Values of the fields that allow `in`. When they are not
    /// what the watch was opened with, the source asks to open it again and
    /// starts a resync, so the new stream's rows replace the held ones in
    /// place. What the server refused is left out: the rows are filtered
    /// here, and the Distinct Values read from them.
    fn ask(&mut self) {
        if self.schema.is_none() {
            return;
        }
        let mut wheres = clauses(&self.columns, &self.applied);
        let mut values: Vec<String> = (self.columns.iter())
            .filter(|c| c.field.where_operators.iter().any(|o| o == "in"))
            .map(|c| c.name().to_owned())
            .collect();
        let set = |w: &[String]| w.iter().cloned().collect::<BTreeSet<_>>();
        if (self.refused.as_ref()).is_some_and(|(w, v)| *v == values && set(w) == set(&wheres)) {
            wheres.clear();
            values.clear();
        }
        let changed = values != self.values || set(&wheres) != set(&self.wheres);
        self.wheres = wheres;
        self.values = values;
        if changed {
            self.reopen();
        }
    }

    /// Asks to open the watch again and starts a resync, so the new
    /// stream's rows replace the held ones in place.
    fn reopen(&mut self) {
        self.open_watch();
        self.resync();
        self.reopening = true;
    }

    /// Takes one message from the stream. Messages about rows before the
    /// first `table` are dropped: there are no columns to read them by.
    /// So are those that come after the source asked to open the watch
    /// again (for new clauses, or the first `table`'s columns' Distinct
    /// Values), until the host takes that request: they are from the stream
    /// it replaces, whose `table`, `count`, `values` and rows the new one
    /// sends afresh. A host slow to poll reads them twice.
    pub fn receive(&mut self, message: Message) -> Received {
        // A batch that panicked holds nothing back from here on.
        self.held = None;
        self.take(message)
    }

    /// Takes every pending message of the stream, in order, as
    /// [`DescribedSource::receive`] takes each, but works out the groups of
    /// a grouped axis once, after the last, and answers it one `Reset`
    /// rather than one per message. An axis that is not grouped gets the
    /// notices `receive` would give.
    pub fn receive_all(&mut self, messages: impl IntoIterator<Item = Message>) -> ReceivedAll {
        let mut all = ReceivedAll::default();
        self.held = Some([false; 2]);
        for message in messages {
            match self.take(message) {
                Received::Applied(notices) => all.notices.extend(notices),
                Received::Unhandled(unhandled) => all.unhandled.push(unhandled),
            }
        }
        all.notices.extend(self.release());
        self.held = None;
        all
    }

    /// How many times the groups were worked out again for changed rows:
    /// once per message by [`DescribedSource::receive`], once per batch by
    /// [`DescribedSource::receive_all`].
    pub fn regroups(&self) -> u64 {
        self.regroups
    }

    fn take(&mut self, message: Message) -> Received {
        if self.reopening && !matches!(message, Message::Other { .. }) {
            return Received::Applied(Vec::new());
        }
        let notices = match message {
            Message::Table(table) => {
                self.status.incarnation = table.incarnation;
                // The Distinct Values that follow a `table` are whole.
                self.lists.clear();
                let notices = self.describe(table.schema);
                // As is the total: a server that sends no `count` gives none.
                if self.status.total.take().is_some() {
                    self.retotal();
                }
                self.ask();
                notices
            }
            Message::Rows(rows) => self.take_rows(rows),
            Message::Synced { sequence } => {
                self.status.synced = true;
                self.status.sequence = sequence;
                self.confirm()
            }
            Message::Progress { sequence } => {
                if sequence.is_some() {
                    self.status.sequence = sequence;
                }
                Vec::new()
            }
            Message::Count {
                count,
                total,
                estimate,
            } => {
                self.status.count = Some((count, estimate));
                if total != self.status.total {
                    self.status.total = total;
                    self.retotal();
                }
                Vec::new()
            }
            Message::Values {
                field,
                values,
                more,
                whole,
                ..
            } if self.values.contains(&field) => {
                // Deltas apply in stream order, which the one stream keeps:
                // the `sequence` is not needed for them.
                let (list, more_held) = self.lists.entry(field).or_default();
                if whole {
                    list.clear();
                }
                for (value, count) in values {
                    // By identity, so a NaN matches itself.
                    let id = deterministic_cbor(&value);
                    let at = list.iter().position(|(v, _)| deterministic_cbor(v) == id);
                    match (at, count) {
                        (Some(at), 0) => {
                            list.remove(at);
                        }
                        (Some(at), _) => list[at].1 = count,
                        (None, 0) => {}
                        (None, _) => list.push((value, count)),
                    }
                }
                *more_held = more;
                Vec::new()
            }
            // A field the watch did not ask for: no list reads it.
            Message::Values { .. } => Vec::new(),
            Message::Upsert { key, row } => self.upsert(&key, row),
            Message::Delete { key } => self.delete(&key),
            Message::Resync => {
                self.resync();
                Vec::new()
            }
            other => return Received::Unhandled(Unhandled::Message(other)),
        };
        Received::Applied(notices)
    }

    /// The stream ended: the source asks its host to open the watch again
    /// (once, however often it is called before the host polls)
    /// ([`DescribedSource::poll_request`]) and starts a resync, so the next
    /// stream's `table`, `rows` and `synced` replace the rows in place. The
    /// rows stay shown meanwhile, so it needs no Change Notices.
    pub fn ended(&mut self) -> Received {
        // Another server may answer next.
        self.refused = None;
        self.open_watch();
        self.resync();
        Received::Applied(Vec::new())
    }

    /// The server refused the watch ([`crate::Event::Failed`]), with HTTP
    /// `status` where the transport has one. `true` where what it refused
    /// may be what the source read from an earlier description (a server
    /// that restarted may have dropped a column): the source asks its host to
    /// open the watch without it ([`DescribedSource::poll_request`]), and
    /// the description that comes replaces the old one. The rows stay
    /// shown meanwhile. `false` where the server refuses the table itself,
    /// which is not asked for again until [`DescribedSource::ended`].
    pub fn refused(&mut self, status: Option<u16>) -> bool {
        if self.reopening {
            // Of a stream already being replaced.
            return true;
        }
        let asked = !self.wheres.is_empty() || !self.values.is_empty();
        if !asked || status.is_some_and(|status| status != 400) {
            return false;
        }
        let (wheres, values) = (&mut self.wheres, &mut self.values);
        self.refused = Some((std::mem::take(wheres), std::mem::take(values)));
        self.reopen();
        true
    }

    /// After a `table` message changed the columns, or a `count` the
    /// Totals, the View Spec the source applies now and each axis's
    /// unfiltered count, once, for the host to hand the Grid
    /// ([`Grid::view_changed`]) with the Change Notices. A removed column's
    /// sort terms and conditions are left out, so the Grid shows them not
    /// applied; the source keeps the View Spec last asked for, and they
    /// apply again if the field comes back.
    pub fn poll_view(&mut self) -> Option<(ViewSpec, Totals)> {
        self.viewed.take()
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn schema(&self) -> Option<&Schema> {
        self.schema.as_ref()
    }

    /// The columns: the first `table` message's fields in its order, then
    /// those a later one added.
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    pub fn column(&self, col: Key) -> Option<&Column> {
        self.column_at.get(&col).map(|&c| &self.columns[c])
    }

    /// Any property of column `col`'s field, as the schema sent it.
    pub fn property(&self, col: Key, name: &str) -> Option<&serde_json::Value> {
        self.column(col)?.field.property(name)
    }

    /// The Typed Value where row `row` meets column `col`.
    pub fn cell(&self, row: Key, col: Key) -> Option<&Value> {
        let r = *self.row_at.get(&row)?;
        let c = *self.column_at.get(&col)?;
        self.rows[r].get(c)
    }

    /// The level the description gives row `row`'s value in column `col`: its
    /// category's.
    pub fn level(&self, row: Key, col: Key) -> Option<Level> {
        self.column(col)?.level_of(self.cell(row, col)?)
    }

    /// How many rows the source holds, filtered or not.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// The base rows' Keys, in the order they came.
    pub fn row_keys(&self) -> &[Key] {
        &self.row_keys
    }

    /// How many row identities the Key Interner holds: the rows held, and
    /// any that left after a hash collision gave them another Key.
    pub fn interned_rows(&self) -> usize {
        self.row_ids.len()
    }

    /// How many values did not match their field's type, in every column.
    pub fn mismatches(&self) -> u64 {
        self.mismatches
    }

    /// The Key a primary-key tuple names, if a row with it is held (or left
    /// after a collision).
    pub fn row_key(&self, tuple: &[Wire]) -> Option<Key> {
        self.row_ids.key(&identity(tuple))
    }

    /// The identity row Key `row` was interned from: the deterministic CBOR
    /// of its primary-key tuple.
    pub fn row_identity(&self, row: Key) -> Option<&[u8]> {
        self.row_ids.identity(row)
    }

    /// What each row is about: the subject's address kind and the Key of
    /// the column holding each row's address, if the schema names one. The
    /// kind is `None` where each row's is its address's
    /// ([`DescribedSource::row_subject_kind`]).
    pub fn subject(&self) -> Option<(Option<&str>, Key)> {
        let subject = self.schema.as_ref()?.subject.as_ref()?;
        Some((subject.kind.as_deref(), self.column_key(&subject.field)?))
    }

    /// The kind of row `row`'s subject: the one the schema names, else its
    /// address's last segment's ([`crate::address_kind`]). `None` where the
    /// row has no subject address, or a kind-less schema's address names
    /// no kind.
    pub fn row_subject_kind(&self, row: Key) -> Option<&str> {
        let address = self.row_subject(row)?;
        match self.subject()? {
            (Some(kind), _) => Some(kind),
            (None, _) => crate::address_kind(address),
        }
    }

    /// The source a Subject Picker shows for `pick`: the rows of its
    /// `view`, else of its kind's root table in `listing` (which names
    /// kinds capitalised, `Convoy` for `convoy`), within this
    /// source's namespace and narrowed by its `where_` as a scope clause,
    /// [`ROW_SUBJECT`] bound to what its action runs on, its `subject` or
    /// what that row is about, in this source's zone.
    /// `None` when there is no such table, or the clause names
    /// [`ROW_SUBJECT`] and `pick` has no subject.
    pub fn picker(&self, pick: &PickSubject, listing: &Listing) -> Option<DescribedSource> {
        let root = || {
            let kind = (listing.kinds.iter()).find(|k| k.kind.eq_ignore_ascii_case(&pick.kind))?;
            kind.root.clone()
        };
        let table = pick.view.clone().or_else(root)?;
        let mut scope = Scope::new(self.scope.namespace());
        if let Some(clause) = &pick.where_ {
            scope = scope.with_where(clause);
        }
        if pick.needs_subject() {
            let own = pick.subject.as_deref()?;
            let row = (self.row_keys.iter()).find(|&&row| self.row_subject(row) == Some(own));
            let target = row.and_then(|&row| self.verb_target(row, &pick.action));
            let subject = target.map_or_else(|| own.to_owned(), |target| target.address);
            scope = scope.with_binding(ROW_SUBJECT, &subject);
        }
        let mut source = DescribedSource::new(table, scope);
        source.zone = self.zone.clone();
        Some(source)
    }

    /// Row `row`'s subject address, as it came: `None` if the schema names
    /// no subject, there is no row `row`, or its address is null or not
    /// text.
    pub fn row_subject(&self, row: Key) -> Option<&str> {
        let (_, col) = self.subject()?;
        let field = &self.column(col)?.field.name;
        self.raw[*self.row_at.get(&row)?].get(field)?.as_str()
    }

    /// What verb `name` runs on for row `row`: its own subject where that is
    /// of the verb's kind, else the first of what the schema's `about` says
    /// the row is about that is. `None` where the row has neither, or lacks
    /// a parameter it should give that the verb requires.
    pub fn verb_target(&self, row: Key, name: &str) -> Option<VerbTarget> {
        let verbs = self.verbs.as_ref()?;
        verbs.read(|catalogue, _| {
            let verb = catalogue.verb(name)?;
            self.target(catalogue, verb, row)
        })?
    }

    fn target(
        &self,
        catalogue: &rigging_verbs::Catalogue,
        verb: &rigging_verbs::Verb,
        row: Key,
    ) -> Option<VerbTarget> {
        if self.row_subject_kind(row) == Some(verb.subject.as_str()) {
            return Some(VerbTarget {
                address: self.row_subject(row)?.to_owned(),
                about: false,
                fills: Vec::new(),
            });
        }
        let raw = self.raw_row(row)?;
        let text = |field: &str| raw.get(field).and_then(Wire::as_str);
        let (about, address) = (self.schema.as_ref()?.about.iter())
            .filter(|about| about.kind == verb.subject)
            .find_map(|about| Some((about, text(&about.field)?)))?;
        let mut fills = Vec::new();
        for param in catalogue.params(&verb.name) {
            let Some(fill) = about.fills.get(&param.name) else {
                continue;
            };
            match text(&fill.field).and_then(|held| fill.read(held, address)) {
                Some(value) => fills.push((param.name.clone(), value)),
                None if param.required => return None,
                None => {}
            }
        }
        Some(VerbTarget {
            address: address.to_owned(),
            about: true,
            fills,
        })
    }

    /// What `read` makes of each verb row `row` offers of what else it is
    /// about, with what the verb runs on.
    fn about_verbs<T>(
        &self,
        row: Key,
        read: impl Fn(&rigging_verbs::Verb, &VerbTarget) -> Option<T>,
    ) -> Vec<T> {
        let verbs = self.verbs.as_ref().and_then(|verbs| {
            verbs.read(|catalogue, _| {
                (self.schema.iter().flat_map(|schema| &schema.about))
                    .flat_map(|about| catalogue.verbs_for(&about.kind))
                    .filter_map(|verb| {
                        let target = self.target(catalogue, verb, row)?;
                        target.about.then(|| read(verb, &target))?
                    })
                    .collect()
            })
        });
        verbs.unwrap_or_default()
    }

    /// Runs verb `action` on what `rows` give it
    /// ([`DescribedSource::verb_target`]) with `values`, as
    /// `ActionInvoked` asks: an `InvokeVerb` request for the host, one for
    /// each set of parameters the rows give, a new invocation id each time. A verb that writes marks each of its
    /// targets Pending until its subject's outcome comes. A row with nothing
    /// for it to run on is left out, and with none left nothing is sent. `false`
    /// where `action` is no verb, for the host to run.
    pub fn invoke(
        &mut self,
        grid: &mut Grid,
        action: &str,
        rows: &[Key],
        values: &[(String, ParamValue)],
    ) -> bool {
        let Some(verb) = (self.verbs.as_ref())
            .and_then(|verbs| verbs.read(|catalogue, _| catalogue.verb(action).cloned()))
            .flatten()
        else {
            return false;
        };
        // What the rows give the verb, and the subjects of those that give it.
        type Run = (Vec<(String, String)>, Vec<(String, Key)>);
        let mut runs: Vec<Run> = Vec::new();
        for &row in rows {
            let Some(target) = self.verb_target(row, action) else {
                continue;
            };
            let on = (target.address, row);
            match runs.iter_mut().find(|(fills, _)| *fills == target.fills) {
                Some((_, waiting)) => waiting.push(on),
                None => runs.push((target.fills, vec![on])),
            }
        }
        for (fills, waiting) in runs {
            if verb.effect != rigging_verbs::Effect::Read {
                for &(_, row) in &waiting {
                    grid.set_action_mark(row, Some(ActionMark::Pending { progress: None }));
                }
            }
            let invocation = rigging_verbs::wire::new_invocation_id((self.random)());
            let given = (values.iter()).map(|(name, value)| (name.clone(), param_json(value)));
            let params = (fills.into_iter().map(|(name, value)| (name, value.into())))
                .chain(given)
                .collect();
            self.requests
                .push_back(HostRequest::InvokeVerb(VerbRequest {
                    name: verb.name.clone(),
                    invocation: invocation.clone(),
                    subjects: waiting.iter().map(|(subject, _)| subject.clone()).collect(),
                    params,
                }));
            self.running.push(Running {
                invocation,
                verb: verb.name.clone(),
                opens: verb.result_subject.is_some(),
                command: None,
                waiting,
            });
        }
        true
    }

    /// The host's answer to an `InvokeVerb` or a `FollowCommand` of run
    /// `invocation`: HTTP `status` and its `body`. Each outcome clears its
    /// targets' marks when `done`, and marks them Failed with the reason,
    /// error or condition otherwise, a verb that reads as well; a `done` result names a subject to
    /// open (`Opened`) where the verb has a `result_subject`, and is
    /// reported whole (`ActionResult`) otherwise. A `202` asks to follow
    /// its command, again until every subject has its outcome. Any other
    /// answer fails the targets still waiting.
    pub fn verb_answered(&mut self, grid: &mut Grid, invocation: &str, status: u16, body: &[u8]) {
        let Some(at) = self.running.iter().position(|r| r.invocation == invocation) else {
            return;
        };
        let outcomes = match VerbAnswer::read(status, body) {
            VerbAnswer::Accepted(command) => {
                self.running[at].command = Some(command);
                Vec::new()
            }
            VerbAnswer::Outcomes(outcomes) => outcomes,
            VerbAnswer::Failed(why) => return self.verb_failed(grid, at, why),
        };
        for outcome in outcomes {
            use rigging_verbs::wire::Status;
            let run = &mut self.running[at];
            let (done, waiting): (Vec<_>, Vec<_>) =
                (run.waiting.drain(..)).partition(|(subject, _)| *subject == outcome.subject);
            run.waiting = waiting;
            if done.is_empty() {
                continue;
            }
            let reason = not_done(&outcome);
            for &(_, row) in &done {
                let mark = (reason.clone()).map(|reason| ActionMark::Failed { reason });
                grid.set_action_mark(row, mark);
            }
            match (outcome.status, outcome.result) {
                (Status::Done, Some(serde_json::Value::String(subject))) if run.opens => {
                    grid.opened(subject)
                }
                (Status::Done, Some(result)) => grid.action_result(
                    &run.verb,
                    &run.invocation,
                    outcome.subject,
                    result.to_string(),
                ),
                _ => {}
            }
        }
        let run = &self.running[at];
        match (&run.command, run.waiting.is_empty()) {
            (_, true) => {
                self.running.remove(at);
            }
            (Some(command), false) => {
                let request = CommandRequest {
                    invocation: run.invocation.clone(),
                    command: command.clone(),
                };
                self.requests.push_back(HostRequest::FollowCommand(request));
            }
            (None, false) => self.verb_failed(grid, at, "no outcome".into()),
        }
    }

    /// No answer came to run `invocation`'s request: its targets still
    /// waiting are marked Failed, "lost contact".
    pub fn verb_lost(&mut self, grid: &mut Grid, invocation: &str) {
        if let Some(at) = self.running.iter().position(|r| r.invocation == invocation) {
            self.verb_failed(grid, at, "lost contact".into());
        }
    }

    fn verb_failed(&mut self, grid: &mut Grid, at: usize, reason: String) {
        for (_, row) in self.running.remove(at).waiting {
            let reason = reason.clone();
            grid.set_action_mark(row, Some(ActionMark::Failed { reason }));
        }
    }

    /// Row `row` as the catalogue's conditions read it.
    pub fn row_fields(&self, row: Key) -> Option<rigging_verbs::Fields> {
        let fields = self.raw_row(row)?.iter();
        Some(
            fields
                .map(|(name, wire)| (name.clone(), wire.to_json()))
                .collect(),
        )
    }

    /// Row `row` as it came, by field name.
    fn raw_row(&self, row: Key) -> Option<&Row> {
        Some(&self.raw[*self.row_at.get(&row)?])
    }

    /// The row row `row` refers to by its first foreign key marked
    /// `relation` whose fields are all non-null in it, if any.
    pub fn row_related(&self, row: Key, relation: &Relation) -> Option<Related<'_>> {
        let raw = self.raw_row(row)?;
        let keys = self.schema.as_ref()?.foreign_keys.iter();
        keys.filter(|fk| fk.relation.as_ref() == Some(relation))
            .find_map(|key| {
                let values = (key.fields.iter())
                    .map(|f| raw.get(f).filter(|v| **v != Wire::Null))
                    .collect::<Option<Vec<&Wire>>>()?;
                (!values.is_empty()).then_some(Related { key, values })
            })
    }

    /// Row `row`'s parent: the row its first `parent` key that relates it
    /// refers to.
    pub fn row_parent(&self, row: Key) -> Option<Related<'_>> {
        self.row_related(row, &Relation::Parent)
    }

    /// What row `row` is a Facet of: the row its first `facet-of` key that
    /// relates it refers to. `None`: the row's Facets open its own subject.
    pub fn row_facet_of(&self, row: Key) -> Option<Related<'_>> {
        self.row_related(row, &Relation::FacetOf)
    }

    /// Row `row`'s Facets, in the schema's order. A command one is left out
    /// where a template names a value the row lacks, or its subject address
    /// when it has none.
    pub fn row_facets(&self, row: Key) -> Vec<RowFacet<'_>> {
        let (Some(schema), Some(raw)) = (self.schema.as_ref(), self.raw_row(row)) else {
            return Vec::new();
        };
        let text = |name: &str| raw.get(name).and_then(facet::text);
        let of = self.row_facet_of(row);
        (schema.facets.iter())
            .filter_map(|facet| {
                let opening = match &facet.endpoint {
                    Endpoint::Fields(fields) => Opening::Endpoint(
                        (fields.iter())
                            .filter_map(|(recipe, field)| {
                                let value = raw.get(field).filter(|v| **v != Wire::Null)?;
                                Some((recipe.as_str(), value))
                            })
                            .collect(),
                    ),
                    Endpoint::Argv(argv) => {
                        let value = |name: &str| match name {
                            ADDRESS => self.row_subject(row).map(String::from),
                            name => text(name),
                        };
                        Opening::Command(
                            (argv.iter())
                                .map(|a| facet::expand(a, value))
                                .collect::<Option<_>>()?,
                        )
                    }
                };
                let state = facet.state.as_deref().and_then(text);
                let reachable = match &facet.reachable {
                    None => true,
                    Some(values) => state.is_some_and(|s| values.contains(&s)),
                };
                let reason = (facet.reason.as_deref())
                    .filter(|_| !reachable)
                    .and_then(|f| raw.get(f)?.as_str());
                Some(RowFacet {
                    facet,
                    of: of.clone(),
                    opening,
                    reachable,
                    reason,
                })
            })
            .collect()
    }

    /// An Open Row Action for each of the schema's Facets, labelled by its
    /// label, else its presentation, else its recipe. Facets naming one
    /// presentation share an id, so the first of them stands for it.
    fn facet_actions(&self) -> Vec<RowAction> {
        let facets = self.schema.as_ref().map_or(&[][..], |s| &s.facets);
        (facets.iter().enumerate())
            .map(|(index, facet)| {
                let id = facet_action_id(facet.presentation.as_deref(), index);
                let label = (facet.label.clone())
                    .or_else(|| facet.presentation.clone())
                    .unwrap_or_else(|| facet.recipe.clone());
                RowAction::open(id, label)
            })
            .collect()
    }

    /// Row `row`'s Facets grouped by presentation, each group with the id
    /// of its Open Row Action.
    fn row_facet_groups(&self, row: Key) -> Vec<(String, PresentationRoutes<'_>)> {
        let facets = self.schema.as_ref().map_or(&[][..], |s| &s.facets);
        (group_by_presentation(self.row_facets(row)).into_iter())
            .map(|group| {
                let first = group.routes[0].facet;
                let index = (facets.iter().position(|f| std::ptr::eq(f, first)))
                    .expect("a row's Facets are the schema's");
                let id = facet_action_id(group.presentation, index);
                (id, group)
            })
            .collect()
    }

    /// What opening `route` on row `row` takes: the row it is a Facet of,
    /// else the row's own subject, and its opening with each value as text
    /// (a value that reads as none is left out).
    fn facet_route(&self, row: Key, route: RowFacet<'_>) -> FacetRoute {
        let subject = match &route.of {
            Some(of) => Some(FacetSubject::Related {
                resource: of.resource().map(String::from),
                fields: (of.key.reference_fields.iter().zip(&of.values))
                    .filter_map(|(field, value)| Some((field.clone(), facet::text(value)?)))
                    .collect(),
            }),
            None => (self.row_subject(row)).map(|a| FacetSubject::Address(a.into())),
        };
        let opening = match route.opening {
            Opening::Endpoint(fields) => FacetOpening::Endpoint {
                recipe: route.facet.recipe.clone(),
                fields: (fields.into_iter())
                    .filter_map(|(name, value)| Some((name.into(), facet::text(value)?)))
                    .collect(),
            },
            Opening::Command(argv) => FacetOpening::Command(argv),
        };
        FacetRoute {
            subject,
            presentation: route.facet.presentation.clone(),
            opening,
        }
    }

    /// The Key of the column for field `name`, if the schema has it.
    pub fn column_key(&self, name: &str) -> Option<Key> {
        let key = self.column_ids.key(name.as_bytes())?;
        self.column_at.contains_key(&key).then_some(key)
    }

    /// How many items `axis` shows now.
    pub fn count(&self, axis: Axis) -> u64 {
        self.grouped.count(axis)
    }

    /// The Keys at `range` on `axis`, and their outlines if it is grouped.
    pub fn window(&mut self, axis: Axis, range: Range<Position>) -> Window {
        self.grouped.window(&self.rows, axis, range)
    }

    /// The Summary Item with `key`, while the rows are grouped.
    pub fn summary(&self, key: Key) -> Option<Summary<'_, binnacle_group::Figure>> {
        self.grouped.summary(key)
    }

    /// The path of the group the Summary Item `key` heads or totals, while
    /// the rows are grouped, as [`GroupedMemory::path`] gives it.
    pub fn path(&self, key: Key) -> Option<&binnacle_group::Path> {
        self.grouped.path(key)
    }

    /// The figure of a pivot's cell at the row `row` and the column `col`;
    /// `None` where no rows meet or the table is not a pivot.
    pub fn pivot_cell(&self, row: Key, col: Key) -> Option<binnacle_group::Figure> {
        self.grouped.cell(row, col)
    }

    /// Each axis's count before any filter: the rows' is the `total` the
    /// last `count` message gave, if it gave one, else the rows held; never
    /// fewer than the rows held, should a `count` lag an upsert.
    pub fn totals(&self) -> Totals {
        let mut totals = self.grouped.totals();
        if let (Some(held), Some(total)) = (totals.rows, self.status.total) {
            totals.rows = Some(total.max(held));
        }
        totals
    }

    /// The Totals changed: the host hands them to the Grid with the View
    /// Spec applied ([`DescribedSource::poll_view`]).
    fn retotal(&mut self) {
        if self.schema.is_none() {
            return;
        }
        let totals = self.totals();
        match &mut self.viewed {
            Some((_, held)) => *held = totals,
            None => self.viewed = Some((self.applied.clone(), totals)),
        }
    }

    /// The buckets a level over column `col` may take while grouped.
    pub fn buckets(&self, col: Key) -> Vec<BucketKind> {
        self.grouped.buckets(Axis::Rows, col)
    }

    /// The aggregates a value over column `col` may take while grouped.
    pub fn aggregates(&self, col: Key) -> Vec<Aggregate> {
        self.grouped.aggregates(Axis::Rows, col)
    }

    /// An Invoke Row Action for each verb of the subject kind the schema
    /// names, or of every kind where each row's is its address's; then for
    /// each verb of what else the rows are about, without the parameters
    /// the row gives it.
    fn verb_actions(&self) -> Vec<RowAction> {
        let Some(verbs) = &self.verbs else {
            return Vec::new();
        };
        let own = self.subject().and_then(|(kind, _)| kind);
        let abouts = self.schema.iter().flat_map(|schema| &schema.about);
        (verbs.read(|catalogue, kinds| {
            let kinds = own.map_or_else(|| kinds.iter().map(String::as_str).collect(), |k| vec![k]);
            let mut actions: Vec<_> = (kinds.iter())
                .flat_map(|kind| catalogue.verbs_for(kind))
                .map(|verb| verb_action(catalogue, verb))
                .collect();
            for about in abouts.filter(|about| !kinds.contains(&about.kind.as_str())) {
                for verb in catalogue.verbs_for(&about.kind) {
                    if actions.iter().any(|action| action.id == verb.name) {
                        continue;
                    }
                    let mut action = verb_action(catalogue, verb).default_action(false);
                    action
                        .params
                        .retain(|param| !about.fills.contains_key(&param.name));
                    actions.push(action);
                }
            }
            actions
        }))
        .unwrap_or_default()
    }

    /// Declares to `grid` the Open Row Actions of its Facets and the Invoke
    /// ones of its verbs.
    pub fn declare_actions(&self, grid: &mut Grid) {
        let mut actions = self.facet_actions();
        actions.extend(self.verb_actions());
        grid.set_row_actions(ActionOrigin::Source, actions);
    }

    /// Declares to `grid` what each column supports (sorting, filters,
    /// grouping and aggregates), what each axis hides, find, the Open Row
    /// Actions of its Facets and the Invoke ones of its verbs.
    pub fn declare(&mut self, grid: &mut Grid) {
        self.declare_actions(grid);
        for c in 0..self.columns.len() {
            let key = self.columns[c].key;
            grid.set_support(Axis::Rows, key, self.support(Axis::Rows, key));
            grid.set_aggregates(Axis::Rows, key, self.aggregates(key));
            grid.set_buckets(Axis::Rows, key, self.grouped.buckets(Axis::Rows, key));
        }
        for axis in Axis::ALL {
            grid.set_hide_support(axis, self.hide_support(axis));
            grid.set_quick_filter_support(axis, self.quick_filter(axis));
        }
        grid.set_find_support(self.find_support());
    }

    /// Which cells of the block `rows` by `cols` match `query`, row by row,
    /// searching what [`PumpSource::find_next`] steps through: the shown
    /// columns and the Nested ones.
    pub fn find_marks(&mut self, rows: &[Key], cols: &[Key], query: &FindQuery) -> Vec<bool> {
        let query = self.widened_find(query, &self.spec.axis(Axis::Cols).hidden);
        self.grouped.find_marks(&self.rows, rows, cols, &query)
    }

    /// How many cells match `query`, among those [`PumpSource::find_next`]
    /// steps through.
    pub fn find_count(&mut self, query: &FindQuery) -> FindCount {
        let query = self.widened_find(query, &self.spec.axis(Axis::Cols).hidden);
        self.grouped.find_count(&self.rows, &query)
    }

    /// Starts a resync: every row is unconfirmed until it comes again, and
    /// the rows are not synced.
    fn resync(&mut self) {
        // A table with no primary key keys the rows of each stream by where
        // they come in it, so a resync's rows match the held ones by place.
        self.ordinal = 0;
        self.unconfirmed = Some(self.row_keys.iter().copied().collect());
        self.status.synced = false;
    }

    /// A `synced`: a resync in progress ends, removing the rows that did not
    /// come again, in one batch.
    fn confirm(&mut self) -> Vec<(Axis, ChangeNotice)> {
        let Some(unconfirmed) = self.unconfirmed.take() else {
            return Vec::new();
        };
        let gone: Vec<usize> = (0..self.rows.len())
            .filter(|&r| unconfirmed.contains(&self.row_keys[r]))
            .collect();
        let notices = self.remove(&gone);
        self.regroup(notices)
    }

    /// A `table` message. The first sets the columns; a later one is diffed
    /// by field name: an unchanged field keeps its column and values, a
    /// removed field's column goes, an added field's comes at the end, and
    /// a field whose type or categories changed is read again for every
    /// row. A changed primary key keys every row again.
    fn describe(&mut self, schema: Schema) -> Vec<(Axis, ChangeNotice)> {
        self.pages = 0;
        self.status.described = true;
        let Some(old) = self.schema.take() else {
            self.columns = self.columns_for(&schema, schema.fields.iter().collect());
            self.column_at = (self.columns.iter().enumerate())
                .map(|(i, c)| (c.key, i))
                .collect();
            self.primary = schema.primary_key.clone();
            self.schema = Some(schema);
            self.rebuild();
            self.viewed = self.applied();
            return vec![
                (Axis::Cols, ChangeNotice::Reset(self.count(Axis::Cols))),
                (Axis::Rows, ChangeNotice::Reset(self.count(Axis::Rows))),
            ];
        };
        // Even an unchanged table starts the pages again, so the
        // `rows` after it set `partial` afresh.
        if old == schema {
            self.schema = Some(old);
            return Vec::new();
        }
        let pivoted = self.grouped.grouped(Axis::Cols);
        let shown_before = self.window(Axis::Cols, 0..self.count(Axis::Cols)).keys;
        let field = |name: &str| schema.fields.iter().find(|f| f.name == name);
        let removed: Vec<Key> = (self.columns.iter())
            .filter(|c| field(c.name()).is_none())
            .map(|c| c.key)
            .collect();
        let mut gone: Vec<Position> = (removed.iter())
            .filter_map(|&k| match self.grouped.locate(&self.rows, Axis::Cols, k) {
                Located::Found(p) => Some(p),
                Located::Gone { .. } => None,
            })
            .collect();
        gone.sort_unstable();
        let mut order: Vec<&Field> = (self.columns.iter())
            .filter_map(|c| field(c.name()))
            .collect();
        let added: Vec<&Field> = (schema.fields.iter())
            .filter(|f| !self.columns.iter().any(|c| c.name() == f.name))
            .collect();
        order.extend(&added);
        let columns = self.columns_for(&schema, order);
        let added: Vec<String> = added.iter().map(|f| f.name.clone()).collect();
        let changed = (columns.iter())
            .filter(|c| !added.iter().any(|n| n == c.name()))
            .any(|c| Some(&c.field) != self.column(c.key).map(|o| &o.field));
        let reread: Vec<bool> = (columns.iter())
            .map(|c| {
                let old = self.column(c.key);
                old.is_none_or(|o| o.field.field_type != c.field.field_type)
                    || old.is_none_or(|o| o.field.categories != c.field.categories)
            })
            .collect();
        let from: Vec<Option<usize>> = (columns.iter())
            .map(|c| self.column_at.get(&c.key).copied())
            .collect();
        for (values, raw) in self.rows.iter_mut().zip(&self.raw) {
            let null = Wire::Null;
            *values = (columns.iter().enumerate())
                .map(|(i, c)| match (reread[i], from[i]) {
                    (false, Some(f)) => std::mem::replace(&mut values[f], Value::Null),
                    _ => typed(&c.field, raw.get(&c.field.name).unwrap_or(&null)),
                })
                .collect();
        }
        self.columns = columns;
        self.column_at = (self.columns.iter().enumerate())
            .map(|(i, c)| (c.key, i))
            .collect();
        self.recount();
        let rekeyed = self.primary != schema.primary_key;
        self.primary = schema.primary_key.clone();
        self.schema = Some(schema);
        if rekeyed {
            self.rekey();
        }
        self.rebuild();
        self.viewed = self.applied();
        let rows = (Axis::Rows, ChangeNotice::Reset(self.count(Axis::Rows)));
        let count = self.count(Axis::Cols);
        if rekeyed || pivoted {
            return vec![(Axis::Cols, ChangeNotice::Reset(count)), rows];
        }
        let shown = self.window(Axis::Cols, 0..count).keys;
        let kept: Vec<Key> = (shown_before.into_iter())
            .filter(|k| !removed.contains(k))
            .collect();
        let (before, after) = shown.split_at(kept.len().min(shown.len()));
        let appended = (after.iter()).all(|k| added.iter().any(|n| self.column_key(n) == Some(*k)));
        if before != kept || !appended {
            return vec![(Axis::Cols, ChangeNotice::Reset(count)), rows];
        }
        let mut notices = Vec::new();
        for &p in gone.iter().rev() {
            match notices.last_mut() {
                Some((_, ChangeNotice::Removed { at, n })) if *at == p + 1 => {
                    *at = p;
                    *n += 1;
                }
                _ => notices.push((Axis::Cols, ChangeNotice::Removed { at: p, n: 1 })),
            }
        }
        if !after.is_empty() {
            let at = before.len() as u64;
            let n = after.len() as u64;
            notices.push((Axis::Cols, ChangeNotice::Inserted { at, n }));
        }
        if changed && count > 0 {
            notices.push((Axis::Cols, ChangeNotice::ContentChanged(0..count)));
        }
        notices.push(rows);
        notices
    }

    /// The columns for `fields` of `schema`, in that order.
    fn columns_for(&mut self, schema: &Schema, fields: Vec<&Field>) -> Vec<Column> {
        let reference = |name: &str| {
            schema.foreign_keys.iter().find_map(|fk| {
                let at = fk.fields.iter().position(|f| f == name)?;
                Some(Reference {
                    resource: fk.resource.clone(),
                    field: fk.reference_fields.get(at)?.clone(),
                })
            })
        };
        (fields.into_iter())
            .map(|field| Column {
                key: self.column_ids.intern(field.name.as_bytes()),
                field: field.clone(),
                header: field.header().into_owned(),
                expected: expected(field),
                role: column_role(field),
                reference: reference(&field.name),
                mismatches: 0,
            })
            .collect()
    }

    /// Counts the invalid values again, in every column.
    fn recount(&mut self) {
        for column in &mut self.columns {
            column.mismatches = 0;
        }
        self.mismatches = 0;
        for values in &self.rows {
            for (column, value) in self.columns.iter_mut().zip(values) {
                if matches!(value, Value::Invalid { .. }) {
                    column.mismatches += 1;
                    self.mismatches += 1;
                }
            }
        }
    }

    /// The primary key changed: every row is keyed again from its own
    /// values, the later of two rows with one tuple taking its place.
    fn rekey(&mut self) {
        self.ordinal = 0;
        let unconfirmed = self.unconfirmed.take();
        let old_keys = std::mem::take(&mut self.row_keys);
        for &key in &old_keys {
            self.forget_row(key);
        }
        let (rows, raw) = (
            std::mem::take(&mut self.rows),
            std::mem::take(&mut self.raw),
        );
        self.row_at.clear();
        let mut confirmed = HashSet::new();
        for ((values, raw), old) in rows.into_iter().zip(raw).zip(old_keys) {
            let key = self.key_of(&raw);
            if unconfirmed.as_ref().is_some_and(|u| !u.contains(&old)) {
                confirmed.insert(key);
            }
            match self.row_at.get(&key) {
                Some(&at) => {
                    self.rows[at] = values;
                    self.raw[at] = raw;
                }
                None => {
                    self.row_at.insert(key, self.rows.len());
                    self.row_keys.push(key);
                    self.rows.push(values);
                    self.raw.push(raw);
                }
            }
        }
        self.recount();
        self.unconfirmed = unconfirmed.map(|_| {
            (self.row_keys.iter())
                .filter(|k| !confirmed.contains(k))
                .copied()
                .collect()
        });
    }

    /// The View Spec the source applies and the totals, as the Grid should
    /// hold them, if any was asked for.
    fn applied(&mut self) -> Option<(ViewSpec, Totals)> {
        if self.spec == ViewSpec::default() {
            return None;
        }
        let spec = self.spec.clone();
        let viewed = self.view(&spec);
        Some((viewed.applied, viewed.totals))
    }

    /// A `rows` message: each row is upserted, in place in the sort and
    /// filter in force; a row whose primary key is held takes that row's
    /// place. A cursor means the table is over the cap: a server that sends
    /// a page in several messages puts it on the last.
    fn take_rows(&mut self, message: RowsMessage) -> Vec<(Axis, ChangeNotice)> {
        if self.schema.is_none() {
            return Vec::new();
        }
        if self.pages == 0 {
            self.status.partial = false;
        }
        self.status.partial |= message.cursor.is_some();
        self.pages += 1;
        let mut known = Vec::new();
        let mut known_at: HashMap<usize, usize> = HashMap::new();
        let mut fresh: Vec<(Key, Row)> = Vec::new();
        let mut fresh_at: HashMap<Key, usize> = HashMap::new();
        for row in message.rows {
            let key = self.key_of(&row);
            if let Some(unconfirmed) = &mut self.unconfirmed {
                unconfirmed.remove(&key);
            }
            if let Some(&at) = self.row_at.get(&key) {
                // A row twice in one page: the later takes its place.
                match known_at.get(&at) {
                    Some(&i) => known[i] = (at, row),
                    None => {
                        known_at.insert(at, known.len());
                        known.push((at, row));
                    }
                }
            } else if let Some(&i) = fresh_at.get(&key) {
                fresh[i].1 = row;
            } else {
                fresh_at.insert(key, fresh.len());
                fresh.push((key, row));
            }
        }
        let mut notices = self.update(known);
        notices.extend(self.append(fresh));
        self.regroup(notices)
    }

    /// An `upsert`: the row its key tuple names changes in place, or joins
    /// the rows.
    fn upsert(&mut self, key: &[Wire], row: Row) -> Vec<(Axis, ChangeNotice)> {
        if self.schema.is_none() {
            return Vec::new();
        }
        if let ([Wire::Int(n)], true) = (key, self.primary.is_empty()) {
            // A place the stream has not reached: the rows that come next
            // start after it. A negative place moves nothing, and no place
            // goes past the most rows a source holds, so the count never
            // overflows.
            let next = u64::try_from(*n).map_or(0, |n| n.saturating_add(1));
            let next = next.min(u64::from(u32::MAX));
            self.ordinal = self.ordinal.max(next);
        }
        let key = self.row_ids.intern(&identity(key));
        if let Some(unconfirmed) = &mut self.unconfirmed {
            unconfirmed.remove(&key);
        }
        let notices = match self.row_at.get(&key) {
            Some(&at) => self.update(vec![(at, row)]),
            None => self.append(vec![(key, row)]),
        };
        self.regroup(notices)
    }

    /// A `delete`: the row its key tuple names goes. A row the source does
    /// not hold is no matter.
    fn delete(&mut self, key: &[Wire]) -> Vec<(Axis, ChangeNotice)> {
        let at = (self.row_ids.key(&identity(key))).and_then(|k| self.row_at.get(&k).copied());
        let Some(at) = at else {
            return Vec::new();
        };
        let notices = self.remove(&[at]);
        self.regroup(notices)
    }

    /// Rows `at` (base indices) take new values: each value that changed is
    /// told to the In-Memory Table Source, or past [`BULK`] changed rows,
    /// the rows are replaced at once.
    fn update(&mut self, rows: Vec<(usize, Row)>) -> Vec<(Axis, ChangeNotice)> {
        let mut changes: Vec<(usize, Vec<Key>)> = Vec::new();
        for (at, row) in rows {
            let values = self.parse(&row);
            let old = std::mem::replace(&mut self.rows[at], values);
            self.raw[at] = row;
            self.forget_mismatches(&old);
            let changed: Vec<Key> = (self.columns.iter().zip(old.iter().zip(&self.rows[at])))
                .filter(|(_, (a, b))| a != b)
                .map(|(c, _)| c.key)
                .collect();
            if !changed.is_empty() {
                self.journal.changed(self.row_keys[at]);
                changes.push((at, changed));
            }
        }
        let base = self.grouped.source_mut();
        if changes.len() > BULK {
            return base.replaced(&self.rows, Some(self.row_keys.clone()));
        }
        let mut notices = Vec::new();
        for (at, columns) in changes {
            for column in columns {
                notices.extend(base.changed(&self.rows, at, column));
            }
        }
        notices
    }

    /// New rows join the rows, in place in the sort and filter in force.
    fn append(&mut self, rows: Vec<(Key, Row)>) -> Vec<(Axis, ChangeNotice)> {
        if rows.is_empty() {
            return Vec::new();
        }
        let mut added = Vec::with_capacity(rows.len());
        for (key, row) in rows {
            let values = self.parse(&row);
            self.row_at.insert(key, self.rows.len());
            self.row_keys.push(key);
            self.rows.push(values);
            self.raw.push(row);
            self.journal.changed(key);
            added.push(key);
        }
        self.grouped.source_mut().appended(&self.rows, &added)
    }

    /// Rows `gone` (base indices, each once) leave, and the interner lets
    /// go of them.
    fn remove(&mut self, gone: &[usize]) -> Vec<(Axis, ChangeNotice)> {
        debug_assert!(
            gone.iter().collect::<HashSet<_>>().len() == gone.len(),
            "each row once"
        );
        if gone.is_empty() {
            return Vec::new();
        }
        let mut flags = vec![false; self.rows.len()];
        for &at in gone {
            flags[at] = true;
        }
        for &at in gone {
            let values = std::mem::take(&mut self.rows[at]);
            self.forget_mismatches(&values);
            let key = self.row_keys[at];
            self.journal.changed(key);
            self.forget_row(key);
            if let Some(unconfirmed) = &mut self.unconfirmed {
                unconfirmed.remove(&key);
            }
        }
        let keep = |i: &mut usize| {
            *i += 1;
            !flags[*i - 1]
        };
        let mut i = 0;
        self.rows.retain(|_| keep(&mut i));
        let mut i = 0;
        self.raw.retain(|_| keep(&mut i));
        let mut i = 0;
        self.row_keys.retain(|_| keep(&mut i));
        self.row_at = (self.row_keys.iter().enumerate())
            .map(|(i, &k)| (k, i))
            .collect();
        self.grouped.source_mut().removed(&self.rows, gone)
    }

    /// The interner lets go of row `key`'s identity.
    fn forget_row(&mut self, key: Key) {
        if let Some(identity) = self.row_ids.identity(key).map(<[u8]>::to_vec) {
            self.row_ids.forget(&identity);
        }
    }

    /// The notices for changes to the base rows: while an axis is grouped,
    /// the groups are worked out again and it, and any other axis the
    /// changes touched, is `Reset`.
    fn regroup(&mut self, notices: Vec<(Axis, ChangeNotice)>) -> Vec<(Axis, ChangeNotice)> {
        let grouped = Axis::ALL.map(|axis| self.grouped.grouped(axis));
        if !grouped.contains(&true) {
            return notices;
        }
        let axes =
            Axis::ALL.map(|axis| grouped[axis.index()] || notices.iter().any(|(a, _)| *a == axis));
        if let Some(held) = &mut self.held {
            for (held, axis) in held.iter_mut().zip(axes) {
                *held |= axis;
            }
            return Vec::new();
        }
        self.reset_groups(axes)
    }

    /// Works out the groups held back in a batch, if any, and `Reset`s
    /// the axes they touched.
    fn release(&mut self) -> Vec<(Axis, ChangeNotice)> {
        match self.held.as_mut().map(std::mem::take) {
            Some(axes) if axes.contains(&true) => self.reset_groups(axes),
            _ => Vec::new(),
        }
    }

    /// The groups worked out again, and a `Reset` for each of `axes`.
    fn reset_groups(&mut self, axes: [bool; 2]) -> Vec<(Axis, ChangeNotice)> {
        self.grouped.refresh(&self.rows);
        self.regroups += 1;
        (Axis::ALL.into_iter())
            .filter(|&axis| axes[axis.index()])
            .map(|axis| (axis, ChangeNotice::Reset(self.count(axis))))
            .collect()
    }

    /// A row's values left: its invalid ones no longer count.
    fn forget_mismatches(&mut self, values: &Values) {
        for (column, value) in self.columns.iter_mut().zip(values) {
            if matches!(value, Value::Invalid { .. }) {
                column.mismatches -= 1;
                self.mismatches -= 1;
            }
        }
    }

    /// The Key of `row`, by its primary-key tuple, or for a table with no
    /// primary key, by the next ordinal.
    fn key_of(&mut self, row: &Row) -> Key {
        let null = Wire::Null;
        let tuple: Vec<Wire> = match self.primary.is_empty() {
            true => {
                self.ordinal += 1;
                vec![Wire::Int(i128::from(self.ordinal - 1))]
            }
            false => (self.primary.iter())
                .map(|name| row.get(name).unwrap_or(&null).clone())
                .collect(),
        };
        self.row_ids.intern(&identity(&tuple))
    }

    /// `row`'s Typed Values, counting those that don't match their type.
    fn parse(&mut self, row: &Row) -> Values {
        let null = Wire::Null;
        (self.columns.iter_mut())
            .map(|column| {
                let value = typed(&column.field, row.get(&column.field.name).unwrap_or(&null));
                if matches!(value, Value::Invalid { .. }) {
                    column.mismatches += 1;
                    self.mismatches += 1;
                }
                value
            })
            .collect()
    }

    /// Builds the In-Memory Table Source over the rows anew, with the View
    /// Spec last asked for.
    fn rebuild(&mut self) {
        let column_keys: Vec<Key> = self.columns.iter().map(|c| c.key).collect();
        let mut source = MemorySource::<Values>::new(self.rows.len(), self.columns.len())
            .with_keys(Axis::Rows, self.row_keys.clone())
            .with_keys(Axis::Cols, column_keys);
        for (c, column) in self.columns.iter().enumerate() {
            if !column.nested() {
                let compared = match column.expected {
                    ValueType::Int | ValueType::UInt | ValueType::Number => Some(Compared::Numbers),
                    ValueType::DateTime => Some(Compared::Dates),
                    _ => None,
                };
                source = source
                    .typed_column(column.key, compared, move |row: &Values| sort_key(&row[c]));
            }
            let zone = Rc::clone(&self.zone);
            let (unit, role) = (column.field.unit.clone(), column.role);
            let options = FormatOptions::default();
            source = source.text_column(column.key, move |row: &Values| {
                stable_text(&row[c], unit.as_deref(), role, &options, &*zone)
            });
        }
        self.grouped = GroupedMemory::new(source);
        self.grouped.set_zones(self.zones.clone());
        self.redescribe();
        // `first` and `last` order by the first date-time column of role
        // `time` where a value names no order.
        let time = (self.columns.iter())
            .find(|c| c.role == Role::Time && c.expected == ValueType::DateTime && !c.nested());
        self.grouped.set_time_field(time.map(|c| c.key));
        if self.spec != ViewSpec::default() {
            let (spec, _) = self.inner(&self.spec);
            self.grouped.view(&self.rows, &spec);
        }
    }

    /// `spec` as the In-Memory Table Source over the rows takes it: its
    /// rows' sort ending on the primary key ([`DescribedSource::tie_broken`]),
    /// the quick filter widened, and each Native condition the source
    /// sends standing in as one that keeps every row (`not` OneOf nothing),
    /// as the server did the narrowing.
    fn inner(&self, spec: &ViewSpec) -> (ViewSpec, Vec<Key>) {
        let (spec, added) = self.tie_broken(spec);
        let mut spec = self.widened(&spec);
        let stand_in = |c: &mut Condition| {
            if self.column(c.key).is_some() && native_sent(&self.columns, c) {
                *c = Condition::one_of(c.key, Vec::new()).not(true);
            }
        };
        let rows = &mut spec.rows.filter.conditions;
        let mut conditions = rows.conditions().to_vec();
        conditions.iter_mut().for_each(stand_in);
        *rows = ConditionTree::All(conditions);
        if let Some(grouping) = &mut spec.grouping {
            grouping.slicers.iter_mut().for_each(stand_in);
        }
        (spec, added)
    }

    /// `spec` with the primary key's columns, ascending, ending the rows'
    /// sort when it sorts or groups them, and the Keys of the terms added.
    fn tie_broken(&self, spec: &ViewSpec) -> (ViewSpec, Vec<Key>) {
        let rows = spec.axis(Axis::Rows);
        if rows.sort.is_empty() && spec.grouping.is_none() {
            return (spec.clone(), Vec::new());
        }
        let added: Vec<Key> = (self.primary.iter())
            .filter_map(|name| self.column_key(name))
            .filter(|&k| !self.column(k).is_some_and(Column::nested))
            .filter(|&k| rows.sort.find(k).is_none())
            .collect();
        let mut sort = rows.sort.columns().to_vec();
        sort.extend(added.iter().map(|&k| SortColumn::ascending(k)));
        let spec = spec.clone().with_sort(Axis::Rows, SortSpec::new(sort));
        (spec, added)
    }

    fn over(&mut self) -> impl PumpSource + '_ {
        self.grouped.over(&self.rows)
    }
}

/// The conditions `asked` that the In-Memory Table Source applied, given it
/// was `sent` them (one for one, Native ones standing in) and applied the
/// ordered part `applied`.
fn restored(asked: &[Condition], sent: &[Condition], applied: &[Condition]) -> Vec<Condition> {
    if asked == sent {
        return applied.to_vec();
    }
    let mut applied = applied.iter().peekable();
    let kept = (asked.iter().zip(sent))
        .filter(|(_, s)| applied.next_if(|a| a == s).is_some())
        .map(|(a, _)| a.clone())
        .collect();
    debug_assert!(
        applied.next().is_none(),
        "the In-Memory Table Source applies an ordered part of what it is sent"
    );
    kept
}

/// A primary-key tuple's identity: its deterministic CBOR.
fn identity(tuple: &[Wire]) -> Vec<u8> {
    deterministic_cbor(&Wire::Array(tuple.to_vec()))
}

/// The kind of Typed Value `field`'s values are read as.
fn expected(field: &Field) -> ValueType {
    if field.categories.is_some() {
        return ValueType::Category;
    }
    match field.field_type {
        FieldType::String => ValueType::Text,
        FieldType::Integer => ValueType::Int,
        FieldType::Number => ValueType::Number,
        FieldType::Boolean => ValueType::Bool,
        FieldType::Datetime => ValueType::DateTime,
        FieldType::Object | FieldType::Array => ValueType::Nested,
        _ => ValueType::Text,
    }
}

/// `wire` read as `field` declares: a null (or a missing value) is `Null`,
/// a value that doesn't match the type is `Invalid`. A field of a type this
/// crate does not read takes text as text, numbers as numbers and trees as
/// Nested.
pub fn typed(field: &Field, wire: &Wire) -> Value {
    let invalid = |expected| Value::Invalid {
        raw: wire.raw_text(),
        expected,
    };
    if wire.is_null() {
        return Value::Null;
    }
    if let Some(categories) = &field.categories {
        let text = match wire {
            Wire::Text(s) => s.clone(),
            Wire::Int(_) | Wire::Float(_) | Wire::Bool(_) => wire.to_json().to_string(),
            _ => return invalid(ValueType::Category),
        };
        return match categories.iter().find(|c| c.value == text) {
            Some(c) => Value::Category {
                value: c.value.clone(),
                label: c.label.clone(),
            },
            None => invalid(ValueType::Category),
        };
    }
    match (&field.field_type, wire) {
        (FieldType::String, Wire::Text(s)) => Value::Text(s.clone()),
        (FieldType::String, _) => invalid(ValueType::Text),
        (FieldType::Integer, Wire::Int(i)) => match (i64::try_from(*i), u64::try_from(*i)) {
            (Ok(i), _) => Value::Int(i),
            (_, Ok(u)) => Value::UInt(u),
            _ => invalid(ValueType::Int),
        },
        (FieldType::Integer, _) => invalid(ValueType::Int),
        (FieldType::Number, Wire::Float(x)) => Value::Number(*x),
        (FieldType::Number, Wire::Int(i)) => Value::Number(*i as f64),
        (FieldType::Number, _) => invalid(ValueType::Number),
        (FieldType::Boolean, Wire::Bool(b)) => Value::Bool(*b),
        (FieldType::Boolean, _) => invalid(ValueType::Bool),
        (FieldType::Datetime, Wire::Text(s)) => match Timestamp::parse_rfc3339(s) {
            Some(at) => Value::DateTime(at),
            None => invalid(ValueType::DateTime),
        },
        (FieldType::Datetime, _) => invalid(ValueType::DateTime),
        // Flotilla describes a column of any nested value as an object.
        (FieldType::Object | FieldType::Array, Wire::Map(_) | Wire::Array(_)) => {
            Value::Nested(wire.to_json())
        }
        (FieldType::Object | FieldType::Array, _) => invalid(ValueType::Nested),
        (_, Wire::Text(s)) => Value::Text(s.clone()),
        (_, Wire::Bool(b)) => Value::Bool(*b),
        (_, Wire::Int(i)) => match (i64::try_from(*i), u64::try_from(*i)) {
            (Ok(i), _) => Value::Int(i),
            (_, Ok(u)) => Value::UInt(u),
            _ => Value::Number(*i as f64),
        },
        (_, Wire::Float(x)) => Value::Number(*x),
        (_, Wire::Bytes(b)) => Value::Bytes(b.clone()),
        (_, other) => Value::Nested(other.to_json()),
    }
}

/// A Typed Value's sort key: `None` for a null.
fn sort_key(value: &Value) -> Option<TypedKey<'_>> {
    Some(match value {
        Value::Null => return None,
        Value::Invalid { raw, .. } => TypedKey::Invalid(Cow::Borrowed(raw)),
        Value::Bool(b) => TypedKey::I64(i64::from(*b)),
        Value::Int(i) => TypedKey::I64(*i),
        Value::UInt(u) => TypedKey::U64(*u),
        Value::Number(x) => TypedKey::F64(*x),
        Value::DateTime(at) => TypedKey::Instant(at.unix_nanos()),
        Value::Text(s) => TypedKey::Bytes(Cow::Borrowed(s.as_bytes())),
        Value::Category { value, .. } => TypedKey::Bytes(Cow::Borrowed(value.as_bytes())),
        Value::Bytes(b) => TypedKey::Bytes(Cow::Borrowed(b)),
        Value::Nested(json) => TypedKey::Bytes(Cow::Owned(json.to_string().into_bytes())),
    })
}

/// `column`'s Distinct Values from the server's `list`, as the In-Memory
/// Table Source answers `query` from the rows: each value read as the
/// column's Typed Value, a null a blank, in the column's natural order.
///
/// The server's counts know nothing of the conditions kept client-side
/// only (a Text condition, the quick filter, one with no clause): while
/// one is in force on another item, a count can exceed the rows shown.
fn listed(
    column: &Column,
    list: &[(Wire, u64)],
    more: bool,
    zone: &dyn Zone,
    query: &DistinctQuery,
) -> Distinct {
    let search = (!query.search.is_empty())
        .then(|| TextMatcher::new(&TextQuery::new(query.search.clone())))
        .flatten();
    let options = FormatOptions::default();
    let mut blanks = 0;
    let mut values: Vec<(Value, String, u64)> = Vec::new();
    for (wire, count) in list {
        let value = typed(&column.field, wire);
        let Some(text) = stable_text(&value, column.unit(), column.role, &options, zone) else {
            blanks += count;
            continue;
        };
        if search.as_ref().is_some_and(|m| !m.is_match(&text)) {
            continue;
        }
        match values.iter_mut().find(|(_, t, _)| *t == text) {
            Some((_, _, n)) => *n += count,
            None => values.push((value, text.into_owned(), *count)),
        }
    }
    values.sort_by(|(a, s, _), (b, t, _)| sort_key(a).cmp(&sort_key(b)).then_with(|| s.cmp(t)));
    let partial = more || values.len() > query.limit;
    values.truncate(query.limit);
    let listed = query.search.is_empty() && blanks > 0;
    Distinct {
        values: (values.into_iter())
            .map(|(_, text, count)| DistinctValue {
                text,
                count: Some(count),
            })
            .collect(),
        blanks: listed.then_some(Blanks::Counted(blanks)),
        partial,
        narrowed: true,
    }
}

/// A Typed Value's Stable Text: `None` for a null, a blank.
pub(crate) fn stable_text(
    value: &Value,
    unit: Option<&str>,
    role: Role,
    options: &FormatOptions,
    zone: &dyn Zone,
) -> Option<Cow<'static, str>> {
    if matches!(value, Value::Null) {
        return None;
    }
    let ctx = FormatContext::new(Timestamp::UNIX_EPOCH, zone);
    Some(Cow::Owned(
        format_stable(value, unit, role, options, &ctx).text,
    ))
}

impl PumpSource for DescribedSource {
    fn view(&mut self, spec: &ViewSpec) -> Viewed {
        self.spec = spec.clone();
        let (inner, added) = self.inner(spec);
        let mut viewed = self.over().view(&inner);
        self.unwidened(spec, &mut viewed.applied);
        let applied = &mut viewed.applied;
        let rows = applied.axis_mut(Axis::Rows);
        let shown: Vec<SortColumn> = (rows.sort.columns().iter())
            .filter(|c| !added.contains(&c.key))
            .copied()
            .collect();
        rows.sort = SortSpec::new(shown);
        rows.filter.conditions = ConditionTree::All(restored(
            spec.rows.filter.conditions.conditions(),
            inner.rows.filter.conditions.conditions(),
            rows.filter.conditions.conditions(),
        ));
        if let (Some(asked), Some(sent), Some(grouping)) =
            (&spec.grouping, &inner.grouping, &mut applied.grouping)
        {
            grouping.slicers = restored(&asked.slicers, &sent.slicers, &grouping.slicers);
        }
        viewed.totals = self.totals();
        self.applied = viewed.applied.clone();
        self.ask();
        viewed
    }

    fn support(&mut self, axis: Axis, key: Key) -> Support {
        let support = self.over().support(axis, key);
        // Native conditions go to the server, in their canonical spelling.
        let native = axis == Axis::Rows && self.column(key).is_some();
        support.with_native(support.native || native)
    }

    fn quick_filter(&mut self, axis: Axis) -> Option<TextSupport> {
        self.over().quick_filter(axis)
    }

    fn hide_support(&mut self, axis: Axis) -> bool {
        self.over().hide_support(axis)
    }

    /// A column whose Distinct Values the server sent answers from them, as
    /// the server counts them; any other from the rows held.
    fn distinct(&mut self, axis: Axis, key: Key, query: &DistinctQuery) -> Option<Distinct> {
        let column = self.column(key).filter(|_| axis == Axis::Rows);
        if let Some((column, (list, more))) =
            column.and_then(|c| Some((c, self.lists.get(c.name())?)))
        {
            return Some(listed(column, list, *more, &*self.zone, query));
        }
        self.over().distinct(axis, key, query)
    }

    fn locate(&mut self, axis: Axis, key: Key) -> Located {
        self.over().locate(axis, key)
    }

    fn find_support(&mut self) -> Option<TextSupport> {
        self.over().find_support()
    }

    fn find_next(
        &mut self,
        query: &FindQuery,
        from: Option<FindMatch>,
        direction: FindDirection,
    ) -> Option<FindStep> {
        let query = self.widened_find(query, &self.spec.axis(Axis::Cols).hidden);
        self.over().find_next(&query, from, direction)
    }

    fn ancestors(&mut self, axis: Axis, key: Key) -> Vec<Key> {
        self.over().ancestors(axis, key)
    }

    fn fits(&mut self, axis: Axis, key: Key) -> bool {
        self.over().fits(axis, key)
    }

    fn movable(&mut self, axis: Axis) -> Option<bool> {
        self.over().movable(axis)
    }

    fn move_items(&mut self, axis: Axis, keys: &[Key], to: Position) -> Result<Moved, String> {
        self.over().move_items(axis, keys, to)
    }

    fn row_subject(&mut self, row: Key) -> Option<String> {
        DescribedSource::row_subject(self, row).map(String::from)
    }

    /// Each presentation of the row's Facets: available if one of its
    /// routes can be reached, else greyed with the first reason the row
    /// gives; then each verb of its subject kind a person can run on it, greyed with the first
    /// condition of its `when` the row fails; then each verb of what else
    /// it is about, whose conditions only the server can read.
    fn row_actions(&mut self, row: Key) -> Vec<(String, Availability)> {
        let mut actions: Vec<_> = (self.row_facet_groups(row).into_iter())
            .map(|(id, group)| {
                let availability = match group.routes.iter().any(|r| r.reachable) {
                    true => Availability::Available,
                    false => Availability::Inapplicable {
                        condition: (group.routes.iter().find_map(|r| r.reason))
                            .unwrap_or("unreachable")
                            .into(),
                    },
                };
                (id, availability)
            })
            .collect();
        if let (Some(verbs), Some(kind), Some(fields)) = (
            &self.verbs,
            self.row_subject_kind(row),
            self.row_fields(row),
        ) {
            let verbs = verbs.read(|catalogue, _| {
                (catalogue.verbs_for(kind))
                    .filter(|verb| rigging_verbs::for_person(verb, &fields))
                    .map(|verb| {
                        let availability = match rigging_verbs::applies(verb, &fields) {
                            rigging_verbs::Applicability::Applies => Availability::Available,
                            rigging_verbs::Applicability::NotApplicable { condition } => {
                                Availability::Inapplicable { condition }
                            }
                        };
                        (verb.name.clone(), availability)
                    })
                    .collect::<Vec<_>>()
            });
            actions.extend(verbs.unwrap_or_default());
        }
        let about = self.about_verbs(row, |verb, _| Some(verb.name.clone()));
        for name in about {
            if !actions.iter().any(|(id, _)| *id == name) {
                actions.push((name, Availability::Available));
            }
        }
        actions
    }

    /// What each verb of what else the row is about asks: the row's own
    /// cells can't fill its template.
    fn row_questions(&mut self, row: Key) -> Vec<(String, String)> {
        self.about_verbs(row, |verb, target| {
            Some((verb.name.clone(), target.about_question(verb)?))
        })
    }

    /// Each reachable presentation's first reachable route.
    fn facet_routes(&mut self, row: Key) -> Vec<(String, FacetRoute)> {
        (self.row_facet_groups(row).into_iter())
            .filter_map(|(id, group)| {
                let route = group.routes.into_iter().find(|r| r.reachable)?;
                Some((id, self.facet_route(row, route)))
            })
            .collect()
    }
}

/// Verb `verb` as an Invoke Row Action, its parameters in its form.
fn verb_action(catalogue: &rigging_verbs::Catalogue, verb: &rigging_verbs::Verb) -> RowAction {
    let picks = match verb.picks {
        rigging_verbs::Picks::One => Picks::One,
        rigging_verbs::Picks::Each => Picks::Each,
        rigging_verbs::Picks::Set => Picks::Set,
    };
    let default = (catalogue.default_for(&verb.subject)).is_some_and(|d| d.name == verb.name);
    let mut action = RowAction::invoke(&verb.name, &verb.label)
        .picks(picks)
        .destructive(verb.effect == rigging_verbs::Effect::Destructive)
        .default_action(default);
    let mut key = verb.key.iter().flat_map(|k| k.chars());
    if let (Some(key), None) = (key.next(), key.next()) {
        action = action.key(key);
    }
    if let Some(help) = &verb.help {
        action = action.help(help);
    }
    if let Some(confirm) = question::template(verb) {
        action = action.confirm(confirm);
    }
    if let Some(broken) = &verb.broken {
        action = action.broken(broken);
    }
    for param in catalogue.params(&verb.name) {
        let ty = match param.ty.as_str() {
            // A JSON parameter is typed as its text (flotilla-org/flotilla#4967).
            "string" | "text" | "json" => ParamType::Text,
            "integer" | "number" => ParamType::Number,
            "bool" => ParamType::Boolean,
            "enum" => ParamType::Enum(param.options.clone().unwrap_or_default()),
            kind => ParamType::Subject {
                kind: kind.into(),
                view: param.pick_view.clone(),
                where_: param.pick_where.clone(),
            },
        };
        let mut field = ActionParam::new(&param.name, &param.label, ty).required(param.required);
        if let Some(default) = &param.default {
            field = field.default_text(default);
        }
        action = action.param(field);
    }
    action
}

/// A parameter's value as the invocation sends it: a whole number as an
/// integer.
pub fn param_json(value: &ParamValue) -> serde_json::Value {
    match *value {
        ParamValue::Text(ref text) => text.clone().into(),
        ParamValue::Boolean(flag) => flag.into(),
        ParamValue::Number(n) if n.fract() == 0.0 && n.abs() < 2f64.powi(53) => (n as i64).into(),
        ParamValue::Number(n) => n.into(),
    }
}

/// The role a column formats by: `time` wherever the field lists it, as
/// before this crate knew any other role, else the first it knows.
fn column_role(field: &Field) -> Role {
    let roles = || field.roles.iter().map(|r| Role::from_name(r));
    match roles().any(|r| r == Role::Time) {
        true => Role::Time,
        false => roles().find(|r| *r != Role::None).unwrap_or_default(),
    }
}

/// One held row read as an item: its Key is its id, and each column's
/// value as the In-Memory Table Source reads it (its Stable Text, and its
/// number or date) its value there.
struct RowItem<'a> {
    source: &'a DescribedSource,
    at: usize,
}

impl ItemRead for RowItem<'_> {
    fn id(&self) -> ItemId {
        self.source.row_keys[self.at]
    }

    fn values(&self, field: usize) -> Cow<'_, [binnacle_core::Value]> {
        let Some(field) = self.source.items.fields.get(field) else {
            return Cow::Borrowed(&[]);
        };
        let row = &self.source.rows[self.at];
        match self.source.grouped.source().value(field.key, row) {
            binnacle_core::Value::Blank => Cow::Borrowed(&[]),
            value => Cow::Owned(vec![value]),
        }
    }

    fn scalar(&self, field: usize) -> Option<binnacle_core::Scalar> {
        let field = self.source.items.fields.get(field)?;
        (self.source.grouped.source()).scalar(field.key, &self.source.rows[self.at])
    }

    fn related(&self, relation: usize) -> Option<ItemId> {
        self.source.related(self.at, relation)
    }
}

impl DescribedSource {
    /// Describes the rows again as an Item Source, from the schema and the
    /// columns: each column a field (a number or a date continuous, the
    /// rest categorical); the subject's kind, when the schema names one,
    /// its one kind; and its foreign keys the Relations: the keys marked
    /// `parent` one relation, those marked `facet-of` another, each read
    /// from the first such key that relates a row as
    /// [`DescribedSource::row_related`] reads it, and every other key a
    /// relation of its own (unmarked, a reference column). A row's related
    /// item is the row whose primary key the key's values are, when the key
    /// refers to this table's primary key, or to another table (taken to
    /// refer to its primary key): a row's Key is a hash
    /// of its primary-key tuple, so the id is the same whether or not the
    /// row is held, here or in its own table's source. Every row may have
    /// changed, so the Item Source's deltas start again.
    fn redescribe(&mut self) {
        let fields = (self.columns.iter())
            .map(|c| {
                let attribute = match c.expected {
                    ValueType::Int | ValueType::UInt | ValueType::Number | ValueType::DateTime => {
                        Attribute::Continuous
                    }
                    _ => Attribute::Categorical,
                };
                ItemField::new(c.key, c.field.name.clone(), attribute)
            })
            .collect();
        let mut relations = Vec::new();
        let mut reads = Vec::new();
        if let Some(schema) = &self.schema {
            for (i, fk) in schema.foreign_keys.iter().enumerate() {
                let Some(field) = (fk.fields.first()).and_then(|f| self.column_key(f)) else {
                    continue;
                };
                let read = match &fk.relation {
                    Some(relation @ (Relation::Parent | Relation::FacetOf)) => {
                        if reads
                            .iter()
                            .any(|r| matches!(r, RelationRead::Marked(m) if m == relation))
                        {
                            continue;
                        }
                        RelationRead::Marked(relation.clone())
                    }
                    _ => RelationRead::Key(i),
                };
                relations.push(RelationField {
                    field,
                    relation: fk.relation.clone(),
                    resource: fk.resource.clone(),
                });
                reads.push(read);
            }
        }
        let subject = self.schema.as_ref().and_then(|s| s.subject.as_ref());
        self.items = Description {
            fields,
            kinds: subject.and_then(|s| s.kind.clone()).into_iter().collect(),
            kind: None,
            relations,
        };
        self.relations = reads;
        self.journal.reset();
    }

    /// The held row row `at` refers to by the description's relation
    /// `relation`.
    fn related(&self, at: usize, relation: usize) -> Option<ItemId> {
        let schema = self.schema.as_ref()?;
        let raw = self.raw.get(at)?;
        let values = |fk: &ForeignKey| -> Option<Vec<Wire>> {
            let values = (fk.fields.iter())
                .map(|f| raw.get(f).filter(|v| **v != Wire::Null).cloned())
                .collect::<Option<Vec<Wire>>>()?;
            (!values.is_empty()).then_some(values)
        };
        let (fk, values) = match self.relations.get(relation)? {
            RelationRead::Marked(marked) => (schema.foreign_keys.iter())
                .filter(|fk| fk.relation.as_ref() == Some(marked))
                .find_map(|fk| Some((fk, values(fk)?)))?,
            RelationRead::Key(i) => {
                let fk = schema.foreign_keys.get(*i)?;
                (fk, values(fk)?)
            }
        };
        // A row's Key is a hash of its primary-key tuple, the same in every
        // source, so a key naming one names its Key whether or not it is
        // held, or held here. Only a key on this table's primary key, or on
        // another table's, names a row.
        match &fk.resource {
            None if fk.reference_fields != self.primary => None,
            None => Some(self.row_ids.stable(&identity(&values))),
            Some(_) => Some(StableKeys::default().stable(&identity(&values))),
        }
    }

    fn row_item(&self, at: usize) -> Item {
        Item::read(&RowItem { source: self, at }, &self.items)
    }
}

/// A Described Table as an Item Source: its held rows are the items, keyed
/// by their row Keys, and its grouped queries are answered over them by
/// the shared engine, through the In-Memory Table Source that holds them
/// ([`GroupedMemory::query`]). Its deltas reach back over the last
/// [`binnacle_group::items::JOURNAL`] row changes; a new description (a
/// `table` message, or a new time zone) starts them again.
impl ItemSource for DescribedSource {
    fn description(&self) -> &Description {
        &self.items
    }

    fn version(&self) -> Version {
        self.journal.version()
    }

    fn snapshot(&self, out: &mut Vec<Item>) -> Version {
        out.clear();
        out.extend((0..self.rows.len()).map(|at| self.row_item(at)));
        out.sort_by_key(|item| item.id);
        self.journal.version()
    }

    fn deltas(&self, since: Version, out: &mut Vec<Delta>) -> Option<Version> {
        out.clear();
        for id in self.journal.since(since)? {
            out.push(match self.row_at.get(&id) {
                Some(&at) => Delta::Upsert(self.row_item(at)),
                None => Delta::Remove(id),
            });
        }
        Some(self.journal.version())
    }

    fn query(&self, query: &Query) -> Response {
        let related = |at: usize, relation: usize| self.related(at, relation);
        self.grouped.query(&self.rows, &self.items, &related, query)
    }
}
