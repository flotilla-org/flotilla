//! What the cards on screen are made from: each subject's own rows and those
//! linked to them, in the tables held already or in narrow watches kept while
//! a card needs them. docs/design/cards.md, "Facts".
use std::collections::BTreeMap;

use binnacle_core::Key;
use binnacle_described::{Column, DescribedSource, Event, FieldType, ForeignKey, Listing, Relation as Keyed, Scope};
use binnacle_format::palette::Level as Ranked;
use binnacle_format::Value as Cell;
use wheelhouse_core::card::{Catalog, Fact, Linked, Rank, Relation, Row, Rows, Value};
use wheelhouse_core::EntityRef;

use crate::linked::clauses;
use crate::port::{Came, Port, Slot};
use crate::readiness::{KEY_READINESS, UNKNOWN};
use crate::subjects::{Subject, Subjects, NAMESPACE};

/// The first slot a card's watch is served in, past any read's.
const FIRST: Slot = 1 << 34;
/// Watches open at once for every card there is; links past them wait.
const MOST: usize = 64;
/// Rows given of one kind; the rest are only counted.
const ROWS: usize = 24;

/// The rows of one table that one key joins to a shown card's.
struct Watch {
    slot: Slot,
    clauses: Vec<String>,
    source: DescribedSource,
    /// Its rows have all come, or are refused.
    read: bool,
    wanted: bool,
}

#[derive(Default)]
pub(crate) struct Cards {
    /// What each window shows.
    shown: BTreeMap<u64, Vec<EntityRef>>,
    given: BTreeMap<Subject, Rows>,
    changed: Vec<Subject>,
    watches: Vec<Watch>,
    started: u64,
    /// The revision of the subjects `given` was read from.
    revision: u64,
    stale: bool,
}

impl Cards {
    pub(crate) fn holds(slot: Slot) -> bool {
        slot >= FIRST
    }

    /// Names the cards `window` shows, in place of those it did. The same
    /// again costs nothing.
    pub(crate) fn show<'e>(&mut self, window: u64, cards: impl Iterator<Item = &'e EntityRef> + Clone) {
        let before = self.shown.get(&window).map_or(&[][..], Vec::as_slice);
        if before.iter().eq(cards.clone()) {
            return;
        }
        let now: Vec<EntityRef> = cards.cloned().collect();
        // Another window's card was given to that window only.
        let new = now.iter().filter(|card| !before.contains(card)).map(subject);
        self.changed.extend(new.filter(|subject| self.given.contains_key(subject)));
        match now.is_empty() {
            true => drop(self.shown.remove(&window)),
            false => drop(self.shown.insert(window, now)),
        }
        self.stale = true;
    }

    pub(crate) fn relisted(&mut self) {
        self.stale = true;
    }

    pub(crate) fn came(&mut self, slot: Slot, came: Came) {
        let Some(watch) = self.watches.iter_mut().find(|watch| watch.slot == slot) else { return };
        let Came::Event(event) = came else { return };
        match event {
            Event::Message(message) => {
                watch.source.receive(message);
                watch.read |= watch.source.status().synced;
            }
            Event::Ended => drop(watch.source.ended()),
            Event::Failed { status, .. } => watch.read |= !watch.source.refused(status),
            Event::Unserved(_) => watch.read = true,
            _ => return,
        }
        self.stale = true;
    }

    /// Opens again what was refused, as the provider's tables are.
    pub(crate) fn retry(&mut self) {
        for watch in &mut self.watches {
            watch.source.ended();
        }
    }

    /// Reads the cards again if a row, a link or what is shown has changed.
    pub(crate) fn read(&mut self, subjects: &Subjects, listing: Option<&Listing>, port: &mut Port) {
        let moved = std::mem::replace(&mut self.revision, subjects.revision()) != subjects.revision();
        if std::mem::take(&mut self.stale) || (moved && !self.shown.is_empty()) {
            self.watches.iter_mut().for_each(|watch| watch.wanted = false);
            let mut shown: Vec<Subject> = self.shown.values().flatten().map(subject).collect();
            shown.sort();
            shown.dedup();
            self.given.retain(|subject, _| shown.contains(subject));
            self.changed.retain(|subject| shown.contains(subject));
            for subject in shown {
                let rows = Reading { subjects, listing, cards: self, reading: false }.rows(&subject);
                if self.given.get(&subject) != Some(&rows) {
                    self.given.insert(subject.clone(), rows);
                    self.changed.push(subject);
                }
            }
            self.watches.retain(|watch| {
                if !watch.wanted {
                    port.close(watch.slot);
                }
                watch.wanted
            });
        }
        for watch in &mut self.watches {
            while let Some(request) = watch.source.poll_request() {
                port.watch(watch.slot, request);
            }
        }
    }

    pub(crate) fn take(&mut self) -> Vec<(EntityRef, Rows)> {
        let mut changed = std::mem::take(&mut self.changed);
        changed.sort();
        changed.dedup();
        changed.into_iter().filter_map(|subject| Some((subject.entity(), self.given.get(&subject)?.clone()))).collect()
    }

    /// The watch of the rows of `table` that `clauses` keep, opened if there
    /// is room.
    fn watch(&mut self, table: &str, clauses: Vec<String>) -> Option<&Watch> {
        let held = self.watches.iter().position(|watch| watch.source.table() == table && watch.clauses == clauses);
        let at = match held {
            Some(at) => at,
            None if self.watches.len() == MOST => return None,
            None => {
                let scope = clauses.iter().fold(Scope::new(NAMESPACE), |scope, clause| scope.with_where(clause));
                let source = DescribedSource::new(table, scope);
                self.watches.push(Watch { slot: FIRST + self.started, clauses, source, read: false, wanted: true });
                self.started += 1;
                self.watches.len() - 1
            }
        };
        self.watches[at].wanted = true;
        Some(&self.watches[at])
    }
}

fn subject(entity: &EntityRef) -> Subject {
    Subject { kind: entity.kind.clone(), address: entity.id.clone() }
}

/// One card's rows, as they are gathered.
struct Reading<'a> {
    subjects: &'a Subjects,
    listing: Option<&'a Listing>,
    cards: &'a mut Cards,
    reading: bool,
}

impl Reading<'_> {
    fn rows(mut self, subject: &Subject) -> Rows {
        let subjects = self.subjects;
        let own = subjects.rows(subject);
        let mut linked: Vec<Linked> = Vec::new();
        for parent in subjects.parents(subject) {
            self.add(&mut linked, Relation::Parent, &parent);
        }
        let children = subjects.children(subject);
        for child in &children {
            self.add(&mut linked, Relation::Child, child);
        }
        for &(table, source, key) in &own {
            for to in source.schema().into_iter().flat_map(|schema| &schema.foreign_keys) {
                if !matches!(to.relation, Some(Keyed::Parent | Keyed::FacetOf)) {
                    self.named(&mut linked, Relation::Names, (table, source, key), to);
                }
            }
            self.named_by(&mut linked, (table, source, key));
        }
        for path in &Catalog::builtin().kind(&subject.kind).through {
            let Some((from, to)) = path.split_once('>') else { continue };
            for row in children.iter().flat_map(|child| subjects.rows(child)).filter(|(table, ..)| *table == from) {
                let keys = row.1.schema().into_iter().flat_map(|schema| &schema.foreign_keys);
                for key in keys.filter(|key| key.resource.as_deref() == Some(to)) {
                    self.named(&mut linked, Relation::Through, row, key);
                }
            }
        }
        Rows { own: facts_of(subjects, subject), linked, reading: self.reading }
    }

    /// The rows `key` of `row` names, where its table holds them or is one
    /// worth reading.
    fn named(
        &mut self,
        linked: &mut Vec<Linked>,
        relation: Relation,
        (from, source, row): (&str, &DescribedSource, Key),
        key: &ForeignKey,
    ) {
        let to = key.resource.as_deref().unwrap_or(from);
        if to == from || self.same_record(from, to) {
            return;
        }
        let Some(clauses) = source.row_fields(row).and_then(|fields| clauses(&fields, &key.fields, &key.reference_fields)) else { return };
        self.join(linked, relation, to, clauses);
    }

    /// The rows of other tables that name `row` and don't say how they relate
    /// to it: those that do are its children already.
    fn named_by(&mut self, linked: &mut Vec<Linked>, (name, source, row): (&str, &DescribedSource, Key)) {
        let Some(listing) = self.listing else { return };
        let mut fields = None;
        for table in &listing.described {
            if table.name == name || self.same_record(name, &table.name) {
                continue;
            }
            for key in table.foreign_keys.iter().filter(|key| key.resource.as_deref() == Some(name)) {
                let held = self.subjects.source(&table.name).is_some();
                let relation = match key.relation {
                    Some(Keyed::Parent) if !held => Relation::Child,
                    Some(Keyed::Parent | Keyed::FacetOf) => continue,
                    _ => Relation::NamedBy,
                };
                let fields = fields.get_or_insert_with(|| source.row_fields(row).unwrap_or_default());
                if let Some(clauses) = clauses(fields, &key.reference_fields, &key.fields) {
                    self.join(linked, relation, &table.name, clauses);
                }
            }
        }
    }

    fn join(&mut self, linked: &mut Vec<Linked>, relation: Relation, table: &str, clauses: Vec<String>) {
        if !self.worth(table) {
            return;
        }
        let Some(watch) = self.cards.watch(table, clauses) else { return };
        self.reading |= !watch.read;
        let source = &watch.source;
        let mut found = Vec::new();
        for &key in source.row_keys() {
            let of = source.row_subject_kind(key).zip(source.row_subject(key));
            let of = of.map(|(kind, address)| Subject { kind: kind.to_owned(), address: address.to_owned() });
            let mut facts = Vec::new();
            add_facts(&mut facts, source, key, |_| true);
            // One that no table names for a person is for programs.
            if of.is_some() || facts.iter().any(|fact| fact.has_role("caption")) {
                found.push((of, facts));
            }
        }
        for (of, facts) in found {
            let kind = of.as_ref().map_or_else(|| self.kind(table), |of| of.kind.clone());
            self.push(linked, relation, kind, table, Row { subject: of.as_ref().map(Subject::entity), facts });
        }
    }

    fn add(&self, linked: &mut Vec<Linked>, relation: Relation, subject: &Subject) {
        let table = self.subjects.rows(subject).first().map(|(table, ..)| *table).unwrap_or_default();
        let row = Row { subject: Some(subject.entity()), facts: facts_of(self.subjects, subject) };
        self.push(linked, relation, subject.kind.clone(), table, row);
    }

    fn push(&self, linked: &mut Vec<Linked>, relation: Relation, kind: String, table: &str, row: Row) {
        let group = match linked.iter().position(|group| group.relation == relation && group.kind == kind) {
            Some(at) => &mut linked[at],
            None => {
                let listed = self.listing.and_then(|listing| listing.table(table));
                let title = listed.map_or_else(|| binnacle_described::heading(table), |table| table.heading());
                linked.push(Linked { relation, kind, table: table.to_owned(), title, count: 0, rows: Vec::new() });
                linked.last_mut().expect("just pushed")
            }
        };
        if group.rows.contains(&row) {
            return;
        }
        group.count += 1;
        if group.rows.len() < ROWS {
            group.rows.push(row);
        }
    }

    /// Not a log, nor a part of a record whose root is another table.
    fn worth(&self, table: &str) -> bool {
        let Some(listing) = self.listing else { return false };
        let part = listing.kinds.iter().any(|kind| {
            kind.tables.iter().any(|name| name == table)
                && kind.root.as_deref().is_some_and(|root| root != table)
                && !kind.subjects.iter().chain(&kind.facets).any(|name| name == table)
        });
        listing.tables().any(|name| name == table) && !part && !table.ends_with(".log")
    }

    /// Two tables of one kind: each says more of the same thing.
    fn same_record(&self, one: &str, other: &str) -> bool {
        let of = |table: &str| self.listing?.kinds.iter().find(|kind| kind.tables.iter().any(|name| name == table));
        of(one).zip(of(other)).is_some_and(|(one, other)| one.kind == other.kind)
    }

    /// What to call rows that name no subject: their listed kind, as an
    /// address would have it.
    fn kind(&self, table: &str) -> String {
        let listed = self.listing.and_then(|listing| listing.kinds.iter().find(|kind| kind.tables.iter().any(|name| name == table)));
        listed.map_or(table, |kind| &kind.kind).to_lowercase()
    }
}

/// What every row of `subject` says, and the badges of the rows that open it.
/// Where two have a column of one name, the first listed with a value there
/// says it.
fn facts_of(subjects: &Subjects, subject: &Subject) -> Vec<Fact> {
    let mut facts = Vec::new();
    for (_, source, key) in subjects.rows(subject) {
        add_facts(&mut facts, source, key, |_| true);
    }
    for (source, key) in subjects.openings(subject) {
        add_facts(&mut facts, source, key, |column| column.field().has_role("badge"));
    }
    facts.extend(subjects.readiness(subject).and_then(readiness));
    facts
}

fn add_facts(facts: &mut Vec<Fact>, source: &DescribedSource, row: Key, kept: impl Fn(&Column) -> bool) {
    for column in source.columns().iter().filter(|column| kept(column)) {
        if facts.iter().any(|fact| fact.name == column.name()) {
            continue;
        }
        if let Some(value) = source.cell(row, column.key()) {
            facts.extend(fact(column, value));
        }
    }
}

fn fact(column: &Column, value: &Cell) -> Option<Fact> {
    let field = column.field();
    let (value, number) = match value {
        Cell::Null | Cell::Bytes(_) => return None,
        Cell::Bool(yes) => (Value::Bool(*yes), None),
        Cell::Int(n) => (Value::Integer(*n), Some(*n as f64)),
        Cell::UInt(n) => (i64::try_from(*n).map_or(Value::Number(*n as f64), Value::Integer), Some(*n as f64)),
        Cell::Number(n) => (Value::Number(*n), Some(*n)),
        Cell::Text(text) => (Value::Text(text.clone()), None),
        Cell::DateTime(at) => (Value::Time(at.unix_millis()), None),
        Cell::Category { value, label } => (Value::Category { value: value.clone(), label: label.clone() }, None),
        Cell::Nested(json) => (Value::Nested(json.clone()), None),
        Cell::Invalid { raw, .. } => (Value::Text(raw.clone()), None),
    };
    let mut level = match &value {
        Value::Category { value, .. } => {
            column.categories().into_iter().flatten().find(|one| one.value == *value).and_then(|one| one.level)
        }
        _ => None,
    };
    let mut total = None;
    if let Some(number) = number {
        let said = field.facts();
        let most = field.property("constraints").and_then(|constraints| constraints.get("maximum")?.as_f64());
        total = most.or_else(|| said.range.and_then(|range| range.max)).or_else(|| (column.unit() == Some("%")).then_some(100.0));
        let reached = said.thresholds.iter().filter(|threshold| number >= threshold.value);
        level = reached.max_by(|a, b| a.value.total_cmp(&b.value)).map(|threshold| threshold.level);
    }
    // What it refers to is a linked row, with a name of its own.
    let refers = (column.reference().is_some() && !field.has_role("ref")).then(|| "ref".to_owned());
    Some(Fact {
        name: column.name().to_owned(),
        title: column.header().to_owned(),
        declared: match column.field_type() {
            FieldType::Other(name) => name.clone(),
            known => known.name().to_owned(),
        },
        roles: column.roles().iter().cloned().chain(refers).collect(),
        unit: column.unit().map(str::to_owned),
        total,
        level: level.map(|level| match level {
            Ranked::Ok => Rank::Ok,
            Ranked::Warn => Rank::Warn,
            Ranked::Critical => Rank::Critical,
            Ranked::Neutral => Rank::Neutral,
        }),
        ranked: column.categories().is_some_and(|all| all.iter().any(|one| one.level.is_some())),
        value,
    })
}

/// An open change request's readiness, which no column has.
fn readiness(is: &str) -> Option<Fact> {
    let level = match is {
        "closed" | "merged_not_landed" | "draft" | UNKNOWN => return None,
        "ready_to_merge" => Some(Rank::Ok),
        "ci_failing" => Some(Rank::Critical),
        "checks_pending" => None,
        _ => Some(Rank::Warn),
    };
    let label = (is == "ci_failing").then(|| "CI failing".to_owned());
    let value = Value::Category { value: is.to_owned(), label };
    Some(Fact { level, ranked: true, value, ..Fact::text(KEY_READINESS, "Readiness", &[], "") })
}
