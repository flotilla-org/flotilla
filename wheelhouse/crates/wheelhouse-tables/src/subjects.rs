//! The Dashboard's entities from flotillad's described tables: one entity
//! per subject (a kind and an address) that rows of the subject tables
//! name, with its parents, card and opens read from what the tables'
//! descriptions say, with no code per table.
//!
//! [`Subjects`] holds a source per subject and facet table the listing
//! marks and takes what each table's watch brings. It reads again only the
//! rows a message changed, and those that refer to a row whose subject
//! changed, and gives the patches for the entities those rows touch. It
//! does no I/O; [`crate::Provider`] feeds it.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use binnacle_core::Key;
use binnacle_described::{address_kind, decoded, deterministic_cbor, DescribedSource, HostRequest, Listing, Message, Related, Scope, Wire};
use binnacle_format::Value;
use rigging_verbs::Fields;
use wheelhouse_core::listed::Listed;
use wheelhouse_core::presentation::{
    KEY_CONVOY_HOME, KEY_CONVOY_HOST, KEY_CONVOY_MESSAGE, KEY_CONVOY_NAME, KEY_CONVOY_PROJECT_REF, KEY_CONVOY_READINESS,
    KEY_FLOTILLA_DAEMON, KEY_SUBJECT_NUMBER, KEY_SUBJECT_REPOSITORY, KEY_SUBJECT_WEB_URL,
};
use wheelhouse_core::suggested_layout::default_primary_role;
use wheelhouse_core::{EntityRef, MetadataPatch, MetadataTarget, MetadataValue, MetadataValueUpdate};

use crate::opens::publish_opens;
use crate::readiness::{self, CHANGE_REQUESTS, KEY_READINESS};

/// The source every patch names.
pub const SOURCE: &str = "flotilla-tables";

/// The row's parents, as references to their subjects.
pub const KEY_PARENT: &str = "subject.parent";
/// The row's `state`-role value, as the table has it.
pub const KEY_STATE: &str = "subject.state";
/// The row's `badge`-role values, in the description's order.
pub const KEY_BADGES: &str = "card.badges";
/// The row's `inbox`-role value: the participant messages to it are sent to.
pub const KEY_INBOX: &str = "subject.inbox";
/// The role of the subjects a parent opens as its members.
const AGENT_ROLE: &str = "agent";
/// A session's states once its launch has stopped for good.
const ENDED_STATES: [&str; 2] = ["Ended", "Retired"];
/// The field of a session's row with its harness's id for its conversation.
const THREAD: &str = "thread_id";
/// The kind of a change request's address (`…/cr:5`).
const CHANGE_REQUEST_KIND: &str = "cr";
/// The kind of an issue's address (`…/issue:7`).
const ISSUE_KIND: &str = "issue";
/// The table of the Forges flotilla declares, by the names that subjects'
/// addresses begin with (`forge:github/…`).
const FORGES: &str = "forge";
const KEY_KIND: &str = "entity.kind";
const KEY_ID: &str = "entity.id";
const KEY_LABEL: &str = "display.label";
/// A convoy's row fields and the facts that carry them: where its record
/// lives and what names it there, which the verbs that change it need.
const CONVOY_KIND: &str = "convoy";
const PROJECT_KIND: &str = "project";
const SESSION_KIND: &str = "session";
const CONVOY_FIELDS: [(&str, &str); 6] = [
    ("resource.home", KEY_CONVOY_HOME),
    ("metadata.name", KEY_CONVOY_NAME),
    ("spec.project_ref", KEY_CONVOY_PROJECT_REF),
    ("status.message", KEY_CONVOY_MESSAGE),
    ("readiness", KEY_CONVOY_READINESS),
    ("host", KEY_CONVOY_HOST),
];

pub(crate) type Facts = BTreeMap<String, MetadataValue>;

/// Every table is read in Flotilla's namespace, which flotillad's resource
/// tables keep its records in.
pub(crate) const NAMESPACE: &str = "flotilla";

fn scope() -> Scope {
    Scope::new(NAMESPACE)
}

/// What an entity is: its kind and its address.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Subject {
    pub kind: String,
    pub address: String,
}

impl Subject {
    pub(crate) fn entity(&self) -> EntityRef {
        EntityRef::new("", &self.kind, &self.address)
    }
}

/// A listed table, for as long as the listings name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TableId(pub u64);

/// A row: its table and its Key there.
type RowId = (TableId, Key);

/// A row by its table's name and its primary key's identity, as a key
/// refers to it, whether or not it has come.
type RowRef = (String, Vec<u8>);

struct Table {
    id: TableId,
    name: String,
    source: DescribedSource,
    /// The rows read, as they were.
    read: HashMap<Key, Read>,
}

/// What a row said when it was last read.
#[derive(Clone)]
struct Read {
    identity: Vec<u8>,
    subject: Option<Subject>,
    label: Option<String>,
    state: Option<String>,
    /// Its table says how its subjects stand, as the one that lists them does.
    lists: bool,
    inbox: Option<String>,
    /// A session whose agent has begun a conversation.
    conversed: bool,
    badges: Vec<String>,
    /// A change request's readiness, from a row that observes it.
    readiness: Option<&'static str>,
    /// A convoy's home, name and project, by the fact that carries each.
    convoy: Vec<(&'static str, String)>,
    parent: Option<Subject>,
    /// The subjects its Facets open.
    opens: Vec<Subject>,
    /// The rows its keys refer to.
    refers: Vec<RowRef>,
}

/// The entities the subject and facet tables describe, and what was last
/// given of them.
pub struct Subjects {
    tables: Vec<Table>,
    ids: u64,
    /// Each subject's rows, the rows with opens of it, and the rows whose
    /// parent it is.
    rows_of: BTreeMap<Subject, BTreeSet<RowId>>,
    opens_of: BTreeMap<Subject, BTreeSet<RowId>>,
    children_of: BTreeMap<Subject, BTreeSet<RowId>>,
    /// The rows whose keys refer to each row.
    referred: BTreeMap<RowRef, BTreeSet<RowId>>,
    /// The rows to read again, and the entities to give again.
    changed: BTreeSet<RowId>,
    touched: BTreeSet<Subject>,
    /// The rows of finished crews' last sessions that their table has dropped
    /// while it lists their convoys. flotillad drops one once nothing holds
    /// it, which may be at once, and its conversation may be open here.
    kept: BTreeSet<RowId>,
    published: BTreeMap<Subject, Facts>,
    /// Counts the rounds of changes to the rows.
    revision: u64,
    /// The daemon they are read from, as `flotilla`'s arguments; empty when
    /// not known.
    daemon: Vec<String>,
}

impl Subjects {
    /// A source for each subject and facet table `listing` marks, in its
    /// order, and one for the Forges.
    pub fn new(listing: &Listing) -> Subjects {
        let mut subjects = Subjects {
            tables: Vec::new(),
            ids: 0,
            rows_of: BTreeMap::new(),
            opens_of: BTreeMap::new(),
            children_of: BTreeMap::new(),
            referred: BTreeMap::new(),
            changed: BTreeSet::new(),
            touched: BTreeSet::new(),
            kept: BTreeSet::new(),
            published: BTreeMap::new(),
            revision: 0,
            daemon: Vec::new(),
        };
        subjects.relist(listing);
        subjects
    }

    /// These, read from `daemon`: what a person does to one of them runs
    /// `flotilla` against it.
    pub fn read_from(mut self, daemon: Vec<String>) -> Subjects {
        self.daemon = daemon;
        self
    }

    /// Takes a listing in place of the one before: a table it still marks
    /// keeps its source and rows, one it no longer marks goes with its
    /// rows' entities, and one it marks first gets a source. Returns the
    /// tables gone.
    pub fn relist(&mut self, listing: &Listing) -> Vec<TableId> {
        let mut names: Vec<&str> = Vec::new();
        let forges = listing.kinds.iter().flat_map(|kind| &kind.tables).map(String::as_str).find(|name| *name == FORGES);
        for name in listing.subject_tables().chain(listing.facet_tables()).chain(forges) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let mut kept = Vec::new();
        let mut gone = Vec::new();
        for table in std::mem::take(&mut self.tables) {
            match names.contains(&table.name.as_str()) {
                true => kept.push(table),
                false => {
                    for (key, read) in &table.read {
                        self.unindex((table.id, *key), read);
                        if let Some(referring) = self.referred.get(&(table.name.clone(), read.identity.clone())) {
                            self.changed.extend(referring.iter().copied());
                        }
                    }
                    if table.name == FORGES {
                        self.touch_paged();
                    }
                    self.kept.retain(|(id, _)| *id != table.id);
                    gone.push(table.id);
                }
            }
        }
        for name in names {
            let at = kept.iter().position(|t| t.name == name);
            let table = match at {
                Some(at) => kept.remove(at),
                None => {
                    self.ids += 1;
                    Table {
                        id: TableId(self.ids),
                        name: name.to_owned(),
                        source: DescribedSource::new(name, scope()),
                        read: HashMap::new(),
                    }
                }
            };
            self.tables.push(table);
        }
        gone
    }

    /// The tables, in the listing's order.
    pub fn tables(&self) -> impl Iterator<Item = (TableId, &str)> {
        self.tables.iter().map(|t| (t.id, t.name.as_str()))
    }

    /// The table whose rows are the subjects of `kind`, with their state, and
    /// its field that holds their addresses.
    pub(crate) fn stating(&self, kind: &str) -> Option<(&str, &str)> {
        self.tables.iter().find_map(|table| {
            let schema = table.source.schema()?;
            let subject = schema.subject.as_ref().filter(|subject| subject.kind.as_deref() == Some(kind))?;
            schema.role_fields("state").next()?;
            Some((table.name.as_str(), subject.field.as_str()))
        })
    }

    /// The kinds these name every subject of, once every table is read: a
    /// table over the row cap leaves some out, and one that names no kind
    /// may hold any.
    pub fn listed(&self) -> Listed {
        let (mut whole, mut cut, mut any) = (BTreeSet::new(), BTreeSet::new(), false);
        for table in &self.tables {
            let Some(subject) = table.source.schema().and_then(|schema| schema.subject.as_ref()) else { continue };
            match (&subject.kind, table.source.status().partial) {
                (Some(kind), true) => drop(cut.insert(kind.clone())),
                (Some(kind), false) => drop(whole.insert(kind.clone())),
                (None, true) => return Listed::nothing(),
                (None, false) => any = true,
            }
        }
        if any {
            Listed::AllBut(cut)
        } else {
            Listed::Only(&whole - &cut)
        }
    }

    /// What the rows of `subject` say, by column, together: where two tables
    /// have a column of one name, the first listed that has a value there.
    pub(crate) fn fields(&self, subject: &Subject) -> Option<Fields> {
        let rows = self.rows_of.get(subject)?;
        let mut all = Fields::new();
        for table in &self.tables {
            for (_, key) in rows.iter().filter(|(id, _)| *id == table.id) {
                for (name, value) in table.source.row_fields(*key).unwrap_or_default() {
                    if all.get(&name).is_none_or(serde_json::Value::is_null) {
                        all.insert(name, value);
                    }
                }
            }
        }
        Some(all)
    }

    /// Moves whenever a row does.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// The watches the sources ask for.
    pub fn requests(&mut self) -> Vec<(TableId, HostRequest)> {
        let mut requests = Vec::new();
        for table in &mut self.tables {
            while let Some(request) = table.source.poll_request() {
                requests.push((table.id, request));
            }
        }
        requests
    }

    pub fn receive(&mut self, id: TableId, message: Message) {
        let Some(table) = self.tables.iter_mut().find(|t| t.id == id) else { return };
        let primary = table.source.schema().map(|s| s.primary_key.clone()).unwrap_or_default();
        // The rows a delta names; a description, a resync's end or rows of
        // a table with no primary key may change any.
        let tuples: Option<Vec<Vec<Wire>>> = match &message {
            Message::Upsert { key, .. } | Message::Delete { key } => Some(vec![key.clone()]),
            Message::Rows(rows) if !primary.is_empty() => Some(
                (rows.rows.iter()).map(|row| primary.iter().map(|field| row.get(field).cloned().unwrap_or(Wire::Null)).collect()).collect(),
            ),
            _ => None,
        };
        let deleted = match &message {
            Message::Delete { key } => table.source.row_key(key),
            _ => None,
        };
        table.source.receive(message);
        let source = &table.source;
        match tuples {
            Some(tuples) => {
                self.changed.extend(tuples.iter().filter_map(|tuple| source.row_key(tuple)).chain(deleted).map(|key| (id, key)))
            }
            None => self.changed.extend(source.row_keys().iter().chain(table.read.keys()).map(|&key| (id, key))),
        }
    }

    /// Table `id`'s watch ended; its source asks to open it again.
    pub fn ended(&mut self, id: TableId) {
        if let Some(table) = self.tables.iter_mut().find(|t| t.id == id) {
            table.source.ended();
        }
    }

    /// Table `id`'s watch was refused, with HTTP `status` where there is one:
    /// whether its source asks to open it otherwise
    /// ([`DescribedSource::refused`]).
    pub fn refused(&mut self, id: TableId, status: Option<u16>) -> bool {
        self.tables.iter_mut().find(|t| t.id == id).is_some_and(|table| table.source.refused(status))
    }

    /// The patches that bring the core from what was given before to what
    /// the rows say now: an entity's changed facts set and its lost ones
    /// unset, and every fact of an entity no row names any longer unset,
    /// which removes it.
    pub fn changes(&mut self) -> Vec<MetadataPatch> {
        let mut rows: Vec<RowId> = std::mem::take(&mut self.changed).into_iter().collect();
        let moved = !rows.is_empty();
        self.revision += moved as u64;
        let forges = self.tables.iter().find(|table| table.name == FORGES).map(|table| table.id);
        if rows.iter().any(|(id, _)| Some(*id) == forges) {
            self.touch_paged();
        }
        while let Some(row) = rows.pop() {
            if let Some(referring) = self.read_again(row) {
                rows.extend(referring);
            }
        }
        if moved {
            self.drop_kept();
        }
        // A parent's members are the children with opens, which change
        // with them.
        let parents: Vec<Subject> = (self.touched.iter())
            .flat_map(|subject| self.rows_of.get(subject).into_iter().flatten())
            .filter_map(|row| self.read_of(*row)?.parent.clone())
            .collect();
        self.touched.extend(parents);
        let mut patches = Vec::new();
        for subject in std::mem::take(&mut self.touched) {
            let now = self.facts(&subject);
            let before = self.published.get(&subject);
            let set: BTreeMap<_, _> = (now.iter().flatten())
                .filter(|(key, value)| before.and_then(|b| b.get(*key)) != Some(*value))
                .map(|(key, value)| (key.clone(), update(value.clone())))
                .collect();
            let unset: Vec<String> = (before.into_iter().flat_map(|b| b.keys()))
                .filter(|key| !now.as_ref().is_some_and(|n| n.contains_key(*key)))
                .cloned()
                .collect();
            if !set.is_empty() || !unset.is_empty() {
                patches.push(patch(&subject, set, unset));
            }
            match now {
                Some(now) => self.published.insert(subject, now),
                None => self.published.remove(&subject),
            };
        }
        patches
    }

    /// Every fact given so far, as patches: for a core that has none of
    /// them.
    pub fn snapshot(&self) -> Vec<MetadataPatch> {
        (self.published.iter())
            .map(|(subject, facts)| {
                patch(subject, facts.iter().map(|(key, value)| (key.clone(), update(value.clone()))).collect(), Vec::new())
            })
            .collect()
    }

    /// Reads row `row` again, its entities touched as it was and as it is.
    /// The rows that refer to it, if its subject changed, which reach it
    /// through its subject.
    fn read_again(&mut self, (id, key): RowId) -> Option<BTreeSet<RowId>> {
        let old = (self.tables.iter_mut().find(|t| t.id == id)).and_then(|t| t.read.remove(&key));
        if let Some(old) = &old {
            self.unindex((id, key), old);
        }
        let new = self.tables.iter().find(|t| t.id == id).and_then(|t| self.read(t, key));
        let dropped = old.as_ref().filter(|old| new.is_none() && old.conversed && old.parent.is_some());
        let kept = dropped.map(|old| Read { state: Some(ENDED_STATES[0].to_owned()), refers: Vec::new(), ..old.clone() });
        match kept {
            Some(_) => self.kept.insert((id, key)),
            None => self.kept.remove(&(id, key)),
        };
        let new = new.or(kept);
        if let Some(new) = &new {
            self.index((id, key), new);
        }
        let moved = old.as_ref().map(|r| &r.subject) != new.as_ref().map(|r| &r.subject);
        let identity = old.as_ref().or(new.as_ref()).map(|r| r.identity.clone());
        let table = self.tables.iter_mut().find(|t| t.id == id)?;
        let name = table.name.clone();
        if let Some(new) = new {
            table.read.insert(key, new);
        }
        if !moved {
            return None;
        }
        let referring = self.referred.get(&(name, identity?))?;
        Some(referring.iter().copied().filter(|&other| other != (id, key)).collect())
    }

    /// Lets go of each kept row whose convoy is listed no more, whose seat has a
    /// later session, or whose own is listed again.
    fn drop_kept(&mut self) {
        for row in std::mem::take(&mut self.kept) {
            let Some(read) = self.read_of(row) else { continue };
            let last = read.subject.as_ref().zip(read.parent.as_ref()).is_some_and(|(subject, convoy)| {
                self.rows_of.contains_key(convoy)
                    && self.rows_of.get(subject).is_some_and(|rows| rows.len() == 1)
                    && self.seats(convoy, |_| true).get(seat(&subject.address)).is_some_and(|(launch, _)| launch.address == subject.address)
            });
            if last {
                self.kept.insert(row);
                continue;
            }
            let table = self.tables.iter_mut().find(|table| table.id == row.0);
            if let Some(read) = table.and_then(|table| table.read.remove(&row.1)) {
                self.unindex(row, &read);
            }
        }
    }

    fn index(&mut self, row: RowId, read: &Read) {
        if let Some(subject) = &read.subject {
            self.rows_of.entry(subject.clone()).or_default().insert(row);
            self.touched.insert(subject.clone());
            if let Some(parent) = &read.parent {
                self.children_of.entry(parent.clone()).or_default().insert(row);
                self.touched.insert(parent.clone());
            }
        }
        for subject in &read.opens {
            self.opens_of.entry(subject.clone()).or_default().insert(row);
            self.touched.insert(subject.clone());
        }
        for referred in &read.refers {
            self.referred.entry(referred.clone()).or_default().insert(row);
        }
    }

    fn unindex(&mut self, row: RowId, read: &Read) {
        if let Some(subject) = &read.subject {
            remove_row(&mut self.rows_of, subject, row);
            self.touched.insert(subject.clone());
            if let Some(parent) = &read.parent {
                remove_row(&mut self.children_of, parent, row);
                self.touched.insert(parent.clone());
            }
        }
        for subject in &read.opens {
            remove_row(&mut self.opens_of, subject, row);
            self.touched.insert(subject.clone());
        }
        for referred in &read.refers {
            remove_row(&mut self.referred, referred, row);
        }
    }

    /// Row `key` of `table` as it is now, or `None` if it has gone.
    fn read(&self, table: &Table, key: Key) -> Option<Read> {
        let source = &table.source;
        let schema = source.schema()?;
        let identity = source.row_identity(key)?.to_vec();
        let subject = (source.row_subject_kind(key).zip(source.row_subject(key)))
            .map(|(kind, address)| Subject { kind: kind.to_owned(), address: address.to_owned() });
        let mut refers = Vec::new();
        let parent = source.row_parent(key).and_then(|parent| self.resolve(&table.name, &parent, &mut refers));
        let fields = |role| schema.role_fields(role).filter_map(move |f| source.cell(key, source.column_key(&f.name)?));
        let mut opens = Vec::new();
        for facet in source.row_facets(key) {
            let opened = match &facet.of {
                Some(of) => self.resolve(&table.name, of, &mut refers),
                None => subject.clone(),
            };
            if let Some(opened) = opened.filter(|opened| !opens.contains(opened)) {
                opens.push(opened);
            }
        }
        if subject.is_none() && opens.is_empty() && refers.is_empty() {
            return None;
        }
        Some(Read {
            identity,
            label: subject.as_ref().and_then(|_| fields("caption").find_map(shown)),
            state: subject.as_ref().and_then(|_| fields("state").find_map(compared)),
            lists: schema.role_fields("state").next().is_some(),
            inbox: subject.as_ref().and_then(|_| fields("inbox").find_map(compared)),
            conversed: subject.as_ref().is_some_and(|s| s.kind == SESSION_KIND)
                && source
                    .column_key(THREAD)
                    .and_then(|column| source.cell(key, column))
                    .and_then(compared)
                    .is_some_and(|id| !id.is_empty()),
            badges: subject.as_ref().map(|_| fields("badge").filter_map(shown).collect()).unwrap_or_default(),
            readiness: (subject.is_some() && table.name == CHANGE_REQUESTS)
                .then(|| readiness::of_row(|name| source.cell(key, source.column_key(name)?))),
            convoy: if subject.as_ref().is_some_and(|s| s.kind == CONVOY_KIND) {
                (CONVOY_FIELDS.iter())
                    .filter_map(|&(name, fact)| Some((fact, compared(source.cell(key, source.column_key(name)?)?)?)))
                    .collect()
            } else {
                Vec::new()
            },
            subject,
            parent,
            opens,
            refers,
        })
    }

    /// The subject of the row `related` refers to from table `from`, once
    /// that row and its table's description have come; the row it refers
    /// to is added to `refers` either way, to be read again when it comes. A key refers to a row by its table's primary key; one that
    /// refers to other fields names no row here.
    fn resolve(&self, from: &str, related: &Related<'_>, refers: &mut Vec<RowRef>) -> Option<Subject> {
        let name = related.resource().unwrap_or(from);
        let tuple: Vec<Wire> = related.values.iter().map(|v| (*v).clone()).collect();
        refers.push((name.to_owned(), deterministic_cbor(&Wire::Array(tuple.clone()))));
        let source = &self.tables.iter().find(|t| t.name == name)?.source;
        if related.key.reference_fields != source.schema()?.primary_key {
            return None;
        }
        let row = source.row_key(&tuple)?;
        Some(Subject { kind: source.row_subject_kind(row)?.to_owned(), address: source.row_subject(row)?.to_owned() })
    }

    /// `subject`'s facts, from its rows and the rows with opens of it, or
    /// `None` if no row names it. Rows with the same subject are one
    /// entity: it has the first's caption and state, and all their badges
    /// and parents.
    fn facts(&self, subject: &Subject) -> Option<Facts> {
        let rows: Vec<&Read> = self.rows_of.get(subject)?.iter().filter_map(|row| self.read_of(*row)).collect();
        if rows.is_empty() {
            return None;
        }
        let mut facts = Facts::new();
        facts.insert(KEY_KIND.into(), text(&subject.kind));
        facts.insert(KEY_ID.into(), text(&subject.address));
        if !self.daemon.is_empty() && matches!(subject.kind.as_str(), CONVOY_KIND | PROJECT_KIND) {
            facts.insert(KEY_FLOTILLA_DAEMON.into(), MetadataValue::StringList(self.daemon.clone()));
        }
        if let Some(repository) = repository(&subject.address) {
            facts.insert(KEY_SUBJECT_REPOSITORY.into(), text(&repository));
        }
        if let Some(number) = number(subject) {
            facts.insert(KEY_SUBJECT_NUMBER.into(), text(number));
        }
        if let Some(label) = rows.iter().find_map(|r| r.label.as_deref()) {
            facts.insert(KEY_LABEL.into(), text(label));
        }
        if let Some(state) = rows.iter().find_map(|r| r.state.as_deref()) {
            facts.insert(KEY_STATE.into(), text(state));
        }
        if let Some(inbox) = rows.iter().find_map(|r| r.inbox.as_deref()) {
            facts.insert(KEY_INBOX.into(), text(inbox));
        }
        if let Some(url) = self.page(subject) {
            facts.insert(KEY_SUBJECT_WEB_URL.into(), text(&url));
        }
        for (fact, value) in rows.iter().flat_map(|r| &r.convoy) {
            facts.entry((*fact).into()).or_insert_with(|| text(value));
        }
        // A change request no row observes yet is unknown, never closed.
        if subject.kind == CHANGE_REQUEST_KIND {
            let readiness = rows.iter().find_map(|r| r.readiness).unwrap_or(readiness::UNKNOWN);
            facts.insert(KEY_READINESS.into(), text(readiness));
        }
        let badges = distinct(rows.iter().flat_map(|r| r.badges.iter().cloned()));
        if !badges.is_empty() {
            facts.insert(KEY_BADGES.into(), MetadataValue::StringList(badges));
        }
        let parents = distinct(rows.iter().filter_map(|r| r.parent.clone()));
        if !parents.is_empty() {
            facts.insert(KEY_PARENT.into(), MetadataValue::EntityRefs(parents.iter().map(Subject::entity).collect()));
        }
        // In described order: a subject's own Facets before those of the
        // rows that are its Facets, each in the tables' order.
        let (mut own, mut of) = (Vec::new(), Vec::new());
        for &(id, key) in self.opens_of.get(subject).into_iter().flatten() {
            let Some(table) = self.tables.iter().find(|t| t.id == id) else { continue };
            for facet in table.source.row_facets(key) {
                let opened = match &facet.of {
                    Some(related) => self.resolve(&table.name, related, &mut Vec::new()),
                    None => self.read_of((id, key)).and_then(|read| read.subject.clone()),
                };
                if opened.as_ref() != Some(subject) {
                    continue;
                }
                match facet.of {
                    None => own.push(facet),
                    Some(_) => of.push(facet),
                }
            }
        }
        // flotillad keeps the conversations of the crews it started alone, and
        // those are in a convoy. One that began none says how it ended instead.
        let saved = subject.address.contains("/convoy:")
            && rows.iter().any(|r| r.conversed && r.state.as_deref().is_some_and(|state| ENDED_STATES.contains(&state)));
        publish_opens(subject, own.into_iter().chain(of), &self.members(subject), &self.daemon, saved, &mut facts);
        Some(facts)
    }

    /// Every change request and issue is to be given again, as a page of
    /// theirs may have changed with its Forge.
    fn touch_paged(&mut self) {
        self.touched.extend(self.rows_of.keys().filter(|subject| number(subject).is_some()).cloned());
    }

    /// A change request's or issue's page: under the address of the Forge its
    /// own address names, where that kind of forge keeps such pages. None for
    /// a Forge flotilla doesn't declare, or of another kind.
    fn page(&self, subject: &Subject) -> Option<String> {
        let (number, repository) = (number(subject)?, repository(&subject.address)?);
        let forge = subject.address.strip_prefix("forge:")?.split('/').next().and_then(decoded)?;
        let source = self.source(FORGES)?;
        let field = |row: Key, name: &str| compared(source.cell(row, source.column_key(name)?)?);
        let row = source.row_keys().iter().copied().find(|&row| field(row, "resource.name").as_deref() == Some(&forge))?;
        let pages = match (field(row, "forge_kind")?.as_str(), subject.kind.as_str()) {
            ("Github" | "Forgejo", ISSUE_KIND) => "issues",
            ("Github", CHANGE_REQUEST_KIND) => "pull",
            ("Forgejo", CHANGE_REQUEST_KIND) => "pulls",
            _ => return None,
        };
        Some(format!("{}/{repository}/{pages}/{number}", field(row, "https_url")?.trim_end_matches('/')))
    }

    /// The agents among `subject`'s children that open something, in their
    /// seats' order: a convoy's sessions, each opened through its own
    /// Facets (flotilla#4668). A seat is one member however often its crew
    /// relaunches (flotilla#4957): its current launch, the newest that has
    /// not ended (flotilla#4962).
    fn members(&self, subject: &Subject) -> Vec<Subject> {
        let opens = |child: &Subject| self.opens_of.get(child).is_some_and(|rows| !rows.is_empty());
        self.seats(subject, opens).into_values().filter_map(|(_, read)| read.subject.clone()).collect()
    }

    /// The current launch in each seat among the agents `kept` of
    /// `subject`'s children.
    fn seats(&self, subject: &Subject, kept: impl Fn(&Subject) -> bool) -> BTreeMap<&str, (Launch<'_>, &Read)> {
        let children = (self.children_of.get(subject).into_iter().flatten()).filter_map(|row| self.read_of(*row));
        let mut current: BTreeMap<&str, (Launch, &Read)> = BTreeMap::new();
        for read in children {
            let Some(child) = &read.subject else { continue };
            if default_primary_role(&child.kind) != Some(AGENT_ROLE) || !kept(child) {
                continue;
            }
            let launch = Launch::of(child, read.state.as_deref());
            let seat = seat(&child.address);
            if current.get(seat).is_none_or(|(newest, _)| launch > *newest) {
                current.insert(seat, (launch, read));
            }
        }
        current
    }

    /// The crew of the convoy at `address`, or of the one the session there
    /// is in: `None` where no table lists it. A session's log has a row too,
    /// which outlives the session's own.
    pub fn crew(&self, address: &str) -> Option<Crew> {
        let subject = Subject { kind: address_kind(address)?.to_owned(), address: address.to_owned() };
        let rows = |subject: &Subject| self.rows_of.get(subject).into_iter().flatten().filter_map(|row| self.read_of(*row));
        let own = rows(&subject).find(|read| read.lists || subject.kind != SESSION_KIND)?;
        let (convoy, session) = match subject.kind.as_str() {
            CONVOY_KIND => (Some(subject.clone()), None),
            SESSION_KIND => (rows(&subject).find_map(|read| read.parent.clone()), Some(Member::of(own)?)),
            _ => return None,
        };
        let title = convoy.as_ref().and_then(|convoy| rows(convoy).find_map(|read| read.label.clone()));
        let seats = convoy.as_ref().map(|convoy| self.seats(convoy, |child| child.kind == SESSION_KIND)).unwrap_or_default();
        let newest = seats.values().max_by_key(|(launch, _)| *launch).and_then(|(_, read)| Member::of(read));
        let sessions = seats.values().filter_map(|(_, read)| Member::of(read)).collect();
        Some(Crew { title: title.unwrap_or_default(), session, newest, sessions })
    }

    pub(crate) fn parent_label(&self, subject: &Subject) -> Option<String> {
        let rows = |subject: &Subject| self.rows_of.get(subject).into_iter().flatten().filter_map(|row| self.read_of(*row));
        let parent = rows(subject).find_map(|read| read.parent.as_ref())?;
        rows(parent).find_map(|read| read.label.clone())
    }

    pub(crate) fn change_requests(&self, subject: &Subject) -> Vec<String> {
        let children = self.children_of.get(subject).into_iter().flatten().filter_map(|row| self.read_of(*row)?.subject.as_ref());
        let requests = children.filter(|child| child.kind == CHANGE_REQUEST_KIND);
        distinct(requests.filter_map(|request| Some(format!("#{}", number(request)?))))
    }

    /// The rows that name `subject`, in the tables' order.
    pub(crate) fn rows(&self, subject: &Subject) -> Vec<(&str, &DescribedSource, Key)> {
        let rows = self.rows_of.get(subject);
        let of = |table: &'_ Table| (rows.into_iter().flatten().filter(|(id, _)| *id == table.id)).map(|(_, key)| *key).collect::<Vec<_>>();
        self.tables.iter().flat_map(|table| of(table).into_iter().map(|key| (table.name.as_str(), &table.source, key))).collect()
    }

    /// The rows of other things that open `subject`.
    pub(crate) fn openings(&self, subject: &Subject) -> Vec<(&DescribedSource, Key)> {
        let rows = self.opens_of.get(subject).into_iter().flatten();
        let others = rows.filter(|row| self.read_of(**row).is_some_and(|read| read.subject.as_ref() != Some(subject)));
        others.filter_map(|(id, key)| Some((&self.tables.iter().find(|table| table.id == *id)?.source, *key))).collect()
    }

    pub(crate) fn parents(&self, subject: &Subject) -> Vec<Subject> {
        let rows = self.rows_of.get(subject).into_iter().flatten();
        distinct(rows.filter_map(|row| self.read_of(*row)?.parent.clone()))
    }

    /// Its agents, one for each seat in the seats' order, then its other
    /// children by their labels.
    pub(crate) fn children(&self, subject: &Subject) -> Vec<Subject> {
        let agents = self.seats(subject, |_| true).into_values().filter_map(|(_, read)| read.subject.clone());
        let rows = self.children_of.get(subject).into_iter().flatten().filter_map(|row| self.read_of(*row));
        let mut others: Vec<(&Option<String>, &Subject)> = rows.filter_map(|read| Some((&read.label, read.subject.as_ref()?))).collect();
        others.retain(|(_, child)| default_primary_role(&child.kind) != Some(AGENT_ROLE));
        others.sort();
        distinct(agents.chain(others.into_iter().map(|(_, child)| child.clone())))
    }

    pub(crate) fn readiness(&self, subject: &Subject) -> Option<&'static str> {
        self.rows_of.get(subject)?.iter().find_map(|row| self.read_of(*row)?.readiness)
    }

    pub(crate) fn source(&self, table: &str) -> Option<&DescribedSource> {
        self.tables.iter().find(|held| held.name == table).map(|held| &held.source)
    }

    fn read_of(&self, (id, key): RowId) -> Option<&Read> {
        self.tables.iter().find(|t| t.id == id)?.read.get(&key)
    }
}

/// Whether the subject at `address` has a conversation of its crew's to read.
pub fn has_crew(address: &str) -> bool {
    matches!(address_kind(address), Some(CONVOY_KIND | SESSION_KIND))
}

/// The conversation of whoever has the inbox at `address`: its convoy's, and
/// the last segment of its seat there, or its own if it is a session.
pub fn conversation_of(address: &str) -> Option<(String, Option<String>)> {
    if address_kind(address) == Some(SESSION_KIND) {
        return Some((address.to_owned(), None));
    }
    let mut at = 0;
    for segment in address.split('/') {
        at += segment.len();
        if segment.starts_with("convoy:") {
            let role = address[at..].strip_prefix('/').filter(|rest| rest.starts_with("role:") && !rest.contains('/'));
            return Some((address[..at].to_owned(), role.map(str::to_owned)));
        }
        at += 1;
    }
    None
}

/// A convoy's agent sessions, one for each seat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crew {
    /// The convoy's caption, or empty.
    pub title: String,
    /// The session asked for, whether or not a later launch has its seat.
    pub session: Option<Member>,
    /// The newest running one, or the newest where none runs.
    pub newest: Option<Member>,
    pub sessions: Vec<Member>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub address: String,
    /// Its role, as its row is captioned.
    pub label: String,
    pub running: bool,
    /// Where messages to it go, if they can.
    pub inbox: Option<String>,
}

impl Member {
    fn of(read: &Read) -> Option<Member> {
        let subject = read.subject.as_ref()?;
        Some(Member {
            address: subject.address.clone(),
            label: read.label.clone().unwrap_or_else(|| "agent".to_owned()),
            running: Launch::of(subject, read.state.as_deref()).running,
            inbox: read.inbox.clone(),
        })
    }

    /// The session at `address`, by what that says alone: for one no table
    /// lists any more.
    pub fn unlisted(address: &str) -> Option<Member> {
        if address_kind(address) != Some(SESSION_KIND) {
            return None;
        }
        let role = address.split('/').find_map(|segment| segment.strip_prefix("role:")).and_then(decoded);
        Some(Member { address: address.to_owned(), label: role.unwrap_or_else(|| "agent".to_owned()), running: false, inbox: None })
    }

    pub fn seat(&self) -> &str {
        seat(&self.address)
    }
}

/// The crew that the finished sessions at `addresses` were: the last in each
/// seat.
pub(crate) fn finished(addresses: Vec<String>) -> Crew {
    let subjects: Vec<Subject> = addresses.into_iter().map(|address| Subject { kind: SESSION_KIND.to_owned(), address }).collect();
    let mut seats: BTreeMap<&str, Launch> = BTreeMap::new();
    for subject in &subjects {
        let launch = Launch::of(subject, Some(ENDED_STATES[0]));
        let last = seats.entry(seat(&subject.address)).or_insert(launch);
        *last = launch.max(*last);
    }
    let member = |launch: &Launch| Member::unlisted(launch.address);
    Crew {
        title: String::new(),
        session: None,
        newest: seats.values().max().and_then(member),
        sessions: seats.values().filter_map(member).collect(),
    }
}

/// A member's seat: its address without the launch that fills it, so a
/// session's is its role's in its convoy (`…/convoy:c1/role:coder`), which
/// each relaunch's new session fills in turn.
pub(crate) fn seat(address: &str) -> &str {
    match address.rsplit_once('/') {
        Some((seat, last)) if last.starts_with("session:") => seat,
        _ => address,
    }
}

/// How current a launch filling a seat is: one still running before an
/// ended one, then the later launch (`<session>#<n>`), then the later name.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Launch<'a> {
    running: bool,
    number: u64,
    address: &'a str,
}

impl<'a> Launch<'a> {
    fn of(member: &'a Subject, state: Option<&str>) -> Self {
        let name = member.address.rsplit_once("/session:").map_or("", |(_, name)| name);
        let number = decoded(name).and_then(|name| name.rsplit_once('#')?.1.parse().ok()).unwrap_or(0);
        let running = !state.is_some_and(|state| ENDED_STATES.iter().any(|ended| state.eq_ignore_ascii_case(ended)));
        Launch { running, number, address: &member.address }
    }
}

/// The repository an address names, as its `repo:` segment has it
/// (`forge:github/repo:org%2Fcleat/cr:5` is in `org/cleat`).
fn repository(address: &str) -> Option<String> {
    address.split('/').find_map(|segment| segment.strip_prefix("repo:")).and_then(decoded).filter(|repository| !repository.is_empty())
}

/// A change request's or issue's number, from its address's last segment
/// (`…/cr:5`, `…/issue:7`).
fn number(subject: &Subject) -> Option<&str> {
    if !matches!(subject.kind.as_str(), CHANGE_REQUEST_KIND | ISSUE_KIND) {
        return None;
    }
    let (kind, number) = subject.address.rsplit('/').next()?.split_once(':')?;
    (kind == subject.kind && !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then_some(number)
}

/// Takes `row` from `key`'s entry of `index`, and the entry once it has
/// no rows.
fn remove_row<K: Ord>(index: &mut BTreeMap<K, BTreeSet<RowId>>, key: &K, row: RowId) {
    if let Some(rows) = index.get_mut(key) {
        rows.remove(&row);
        if rows.is_empty() {
            index.remove(key);
        }
    }
}

fn distinct<T: PartialEq>(items: impl Iterator<Item = T>) -> Vec<T> {
    let mut out = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// A value as a card shows it: text, a category's label, a number.
fn shown(value: &Value) -> Option<String> {
    match value {
        Value::Category { label: Some(label), .. } => Some(label.clone()),
        other => compared(other),
    }
}

/// A value as it compares: text, a category's value, a number or a boolean.
pub(crate) fn compared(value: &Value) -> Option<String> {
    match value {
        Value::Text(text) => Some(text.clone()),
        Value::Category { value, .. } => Some(value.clone()),
        Value::Int(n) => Some(n.to_string()),
        Value::UInt(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub(crate) fn text(value: &str) -> MetadataValue {
    MetadataValue::Text(value.into())
}

fn update(value: MetadataValue) -> MetadataValueUpdate {
    MetadataValueUpdate { value, ttl_ms: None, precedence: None, ordinal: None }
}

fn patch(subject: &Subject, set: BTreeMap<String, MetadataValueUpdate>, unset: Vec<String>) -> MetadataPatch {
    MetadataPatch { target: MetadataTarget::Entity(subject.entity()), source_id: SOURCE.into(), set, unset }
}
