//! Reads of a [`KeyedTable`]: a read's conditions become the index keys that hold its rows, and a
//! watch follows the table's changes a row at a time. Neither passes over the table, and a read
//! that would have to is refused.
use super::{bad, opening, resumed_after, Description, Failure, Opened, Query, Resume, Row, Summary, Tally, Weigh, PROGRESS};
use flotilla_protocol::table::Message;
use flotilla_schema::Filterable;
use flotilla_store::keyed_table::{KeyedChange, KeyedRead, KeyedShape, KeyedTable, Selection};
use futures::{stream::BoxStream, StreamExt};
use rigging_condition::{Checked, Condition, Field, Literal, Operand, Relop};
use serde_json::Value;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};
use tokio::sync::broadcast::{self, error::RecvError};

/// The most alternatives a read's conditions are taken apart into; past them, what is left is
/// checked row by row.
const ALTERNATIVES: usize = 64;

/// The keys that hold every row a read's conditions match.
struct Plan {
    selections: Vec<Selection>,
    /// Whether they hold no other row, and none twice.
    exact: bool,
}

/// One alternative of a condition: the text each column equals, and whether that is all it says.
#[derive(Clone)]
struct Term {
    equals: BTreeMap<String, String>,
    whole: bool,
}

impl Term {
    fn anything(whole: bool) -> Self {
        Self { equals: BTreeMap::new(), whole }
    }

    fn equal(column: &str, value: &str) -> Self {
        Self { equals: BTreeMap::from([(column.to_owned(), value.to_owned())]), whole: true }
    }

    /// Both terms at once; none where no row is both.
    fn and(&self, other: &Self) -> Option<Self> {
        let mut both = self.clone();
        both.whole &= other.whole;
        for (column, value) in &other.equals {
            if both.equals.insert(column.clone(), value.clone()).is_some_and(|held| held != *value) {
                return None;
            }
        }
        Some(both)
    }
}

/// The alternatives `condition` is any of, over the columns `shape` is keyed or split by.
fn terms(condition: &Condition, fields: &Filterable, shape: &KeyedShape) -> Vec<Term> {
    let indexed = |field: &Field| {
        let column = fields.column(&field.path).filter(|_| field.key.is_none())?;
        (column == shape.part.0 || shape.indexes.iter().any(|index| index.contains(&column))).then_some(column)
    };
    let text = |operand: &Operand| match operand {
        Operand::Literal(Literal::String(text)) => Some(text.clone()),
        _ => None,
    };
    let unread = || vec![Term::anything(false)];
    match condition {
        Condition::Bool(true) => vec![Term::anything(true)],
        Condition::Bool(false) => Vec::new(),
        Condition::Compare { field, op, operand } => match (indexed(field), op, text(operand)) {
            (Some(column), Relop::Eq, Some(value)) => vec![Term::equal(column, &value)],
            (Some(column), Relop::Ne, Some(value)) if column == shape.part.0 => {
                shape.part.1.iter().filter(|part| **part != value).map(|part| Term::equal(column, part)).collect()
            }
            _ => unread(),
        },
        Condition::In { field, list } => match (indexed(field), list.iter().map(text).collect::<Option<BTreeSet<_>>>()) {
            (Some(column), Some(values)) if values.len() <= ALTERNATIVES => values.iter().map(|value| Term::equal(column, value)).collect(),
            _ => unread(),
        },
        Condition::Or(alternatives) => {
            let terms: Vec<Term> = alternatives.iter().flat_map(|alternative| terms(alternative, fields, shape)).collect();
            if terms.len() > ALTERNATIVES {
                unread()
            } else {
                terms
            }
        }
        Condition::And(conjuncts) => conjuncts.iter().fold(vec![Term::anything(true)], |held, conjunct| {
            let more = terms(conjunct, fields, shape);
            if held.len() * more.len() > ALTERNATIVES {
                return held.into_iter().map(|term| Term { whole: false, ..term }).collect();
            }
            held.iter().flat_map(|held| more.iter().filter_map(|more| held.and(more))).collect()
        }),
        _ => unread(),
    }
}

impl Plan {
    /// The keys holding the rows that match every one of `conditions`.
    fn of(conditions: &[&Checked<Condition>], fields: &Filterable, shape: &KeyedShape) -> Self {
        let all = Condition::and(conditions.iter().map(|condition| Condition::clone(condition)).collect::<Vec<_>>());
        let mut selections = BTreeSet::new();
        let mut exact = true;
        for term in terms(&all, fields, shape) {
            let index = shape
                .indexes
                .iter()
                .position(|index| index.iter().all(|column| term.equals.contains_key(*column)))
                .expect("the index keyed by no column holds every row");
            let columns = shape.indexes[index];
            exact &= term.whole && term.equals.keys().all(|column| column == shape.part.0 || columns.contains(&column.as_str()));
            let key: Vec<String> = columns.iter().map(|column| term.equals[*column].clone()).collect();
            let within = term.equals.get(shape.part.0);
            let parts = shape.part.1.iter().enumerate().filter(|(_, part)| within.is_none_or(|within| within == *part));
            selections.extend(parts.map(|(part, _)| Selection { part, index, key: key.clone() }));
        }
        // Two keys of one index hold no row in common; keys of two indexes may.
        exact &= selections.iter().map(|selection| selection.index).collect::<BTreeSet<_>>().len() <= 1;
        Self { selections: selections.into_iter().collect(), exact }
    }

    /// This plan, to read every row its keys hold; refused where they hold the whole table.
    fn whole(self, shape: &KeyedShape) -> Result<KeyedRead, Failure> {
        if self.selections.iter().any(|selection| selection.key.is_empty()) {
            let keys: BTreeSet<&str> = shape.indexes.iter().flat_map(|index| index.iter().copied()).collect();
            return Err(bad(
                "unsupported_filter",
                format!(
                    "this table is read by its indexes: say which {} with `==` or `in`, or read it in its own order by `{}` alone",
                    keys.into_iter().collect::<Vec<_>>().join(", "),
                    shape.part.0
                ),
            ));
        }
        Ok(KeyedRead { selections: self.selections, after: None, take: usize::MAX })
    }
}

/// How the rows of one read are found among the table's.
enum Rows {
    /// The keys hold them alone, in the order asked for.
    Ordered,
    /// The keys hold others too, or in another order.
    Gathered,
}

/// What a query read: its opening rows, its summary, and the change they hold.
struct Answer {
    rows: Vec<Row>,
    tally: Tally,
    sequence: u64,
}

async fn read(table: &dyn KeyedTable, query: &Query, after: Option<Vec<Value>>) -> Result<Answer, Failure> {
    let shape = table.shape();
    let filter: Vec<_> = query.filter.iter().collect();
    let scope: Vec<_> = query.scope.iter().collect();

    let plan = Plan::of(&filter, &query.fields, &shape);
    let order: Vec<(String, bool)> = shape
        .order
        .split(',')
        .map(|column| column.strip_prefix('-').map_or((column.to_owned(), false), |column| (column.to_owned(), true)))
        .collect();
    let (how, rows) = if plan.exact && query.sort == order {
        let take = query.offset.saturating_add(query.limit).saturating_add(1);
        (Rows::Ordered, KeyedRead { selections: plan.selections, after: after.clone(), take })
    } else {
        (Rows::Gathered, plan.whole(&shape)?)
    };
    let mut reads = vec![rows];
    let mut total_gathered = false;
    if query.count.is_some() {
        let plan = Plan::of(&scope, &query.fields, &shape);
        total_gathered = !plan.exact;
        reads.push(if plan.exact { KeyedRead { selections: plan.selections, after: None, take: 0 } } else { plan.whole(&shape)? });
    }
    // A field's values are those of the rows matching every `where` but the ones about it alone.
    for field in &query.distinct {
        let clauses = query.clauses.iter().filter(|clause| clause.only.as_ref() != Some(field)).map(|clause| &clause.condition);
        reads.push(Plan::of(&scope.iter().copied().chain(clauses).collect::<Vec<_>>(), &query.fields, &shape).whole(&shape)?);
    }

    let (found, sequence) = table.read(&reads).await?;
    let mut found = found.into_iter();
    let mut tally = Tally::new(query);
    let mut rows = found.next().unwrap_or_default();
    if let Rows::Gathered = how {
        rows.rows.retain(|row| query.keeps(row));
        rows.count = rows.rows.len() as u64;
        rows.rows.sort_by(|a, b| query.compare(&query.values(a), &query.values(b)));
        if let Some(after) = &after {
            rows.rows.retain(|row| query.compare(&query.values(row), after) == Ordering::Greater);
        }
    }
    if query.count.is_some() {
        let scoped = found.next().unwrap_or_default();
        let total = if total_gathered { scoped.rows.iter().filter(|row| query.scopes(row)).count() as u64 } else { scoped.count };
        (tally.count, tally.total) = (rows.count, total);
    }
    for (place, scoped) in found.enumerate() {
        scoped.rows.iter().filter(|row| query.scopes(row)).for_each(|row| tally.weigh_value(query, place, row, Weigh::In));
    }
    Ok(Answer { rows: rows.rows, tally, sequence })
}

/// The row messages of `query` over `table`, as [`super::TableSource::messages`] sends them.
pub(super) async fn messages(
    table: Arc<dyn KeyedTable>,
    description: Description,
    query: Query,
    incarnation: String,
    resume: Option<Resume>,
) -> Result<BoxStream<'static, Message>, Failure> {
    // Opened before the read: a change made during it is told of, and skipped as already held.
    let changes = query.watch.then(|| table.changes());
    let (mut pending, after) = resumed_after(&description.table.name, &query);
    let answer = read(table.as_ref(), &query, after).await?;
    let mut live =
        Live { table, description, query, incarnation, tally: answer.tally, sequence: answer.sequence, pending: VecDeque::new() };
    match resume {
        Some(resume) if resume.incarnation == live.incarnation && resume.sequence == live.sequence => {
            pending.extend(live.query.summary(live.summary().as_ref(), live.sequence));
            pending.push(Message::Synced { sequence: live.sequence });
        }
        resume => {
            pending.extend(resume.map(|_| Message::Resync { reason: "stale cursor".into() }));
            pending.extend(live.opening(&live.query, answer.rows)?);
        }
    }
    live.pending = pending.into();
    Ok(match changes {
        Some(changes) => follow(live, changes),
        None => futures::stream::iter(live.pending).boxed(),
    })
}

struct Live {
    table: Arc<dyn KeyedTable>,
    description: Description,
    query: Query,
    incarnation: String,
    tally: Tally,
    /// The last change sent.
    sequence: u64,
    pending: VecDeque<Message>,
}

impl Live {
    fn summary(&self) -> Option<Summary> {
        self.query.summarised().then(|| self.tally.summary())
    }

    fn opening(&self, query: &Query, rows: Vec<Row>) -> Result<Vec<Message>, Failure> {
        let summary = query.summary(self.summary().as_ref(), self.sequence);
        let opened = Opened { incarnation: &self.incarnation, sequence: self.sequence, summary };
        opening(&self.description.table.name, self.description.schema.clone(), query, opened, rows.iter().collect())
    }

    /// Reads again from the first page, saying why.
    async fn again(&mut self, reason: &str) -> Result<(), Failure> {
        self.pending.push_back(Message::Resync { reason: reason.to_owned() });
        let fresh = Query { cursor: None, offset: 0, ..self.query.clone() };
        let answer = read(self.table.as_ref(), &fresh, None).await?;
        (self.tally, self.sequence) = (answer.tally, answer.sequence);
        let messages = self.opening(&fresh, answer.rows)?;
        self.pending.extend(messages);
        Ok(())
    }

    /// Sends what one row's change is to this read.
    fn change(&mut self, sequence: u64, before: Option<&Row>, after: Option<&Row>) {
        self.sequence = sequence;
        let summary = self.summary();
        let query = &self.query;
        let sent = self.pending.len();
        let mut weigh = |row: Option<&Row>, way| row.filter(|row| query.scopes(row)).is_some_and(|row| self.tally.weigh(query, row, way));
        let (was, is) = (weigh(before, Weigh::Out), weigh(after, Weigh::In));
        let key = |row: &Row| query.keys.iter().map(|key| row.get(key).cloned().unwrap_or(Value::Null)).collect();
        match (before, after) {
            (_, Some(row)) if is => self.pending.push_back(Message::Upsert { key: key(row), row: query.project(row), sequence }),
            (Some(row), _) if was => self.pending.push_back(Message::Delete { key: key(row), sequence }),
            _ => {}
        }
        if let Some(before) = summary {
            self.pending.extend(query.summary_changes(&before, &self.tally.summary(), sequence));
        }
        if self.pending.len() == sent {
            self.pending.push_back(Message::Progress { sequence });
        }
    }
}

fn follow(live: Live, changes: broadcast::Receiver<Arc<KeyedChange>>) -> BoxStream<'static, Message> {
    let quiet = tokio::time::Instant::now() + PROGRESS;
    futures::stream::unfold(Some((live, changes, quiet)), |state| async move {
        let (mut live, mut changes, mut quiet) = state?;
        loop {
            if let Some(message) = live.pending.pop_front() {
                quiet = tokio::time::Instant::now() + PROGRESS;
                return Some((message, Some((live, changes, quiet))));
            }
            let change = tokio::select! {
                change = changes.recv() => change,
                () = tokio::time::sleep_until(quiet) => {
                    live.pending.push_back(Message::Progress { sequence: live.sequence });
                    continue;
                }
            };
            let again = match change.as_deref() {
                Ok(change) if change.sequence() <= live.sequence => continue,
                Ok(KeyedChange::Row { sequence, before, after }) => {
                    live.change(*sequence, before.as_ref(), after.as_ref());
                    continue;
                }
                Ok(KeyedChange::Reset { .. }) => "the table was read again",
                Err(RecvError::Lagged(_)) => "the watch fell behind the table's changes",
                Err(RecvError::Closed) => return Some((Message::Resync { reason: "the table's changes ended".into() }, None)),
            };
            if let Err(error) = live.again(again).await {
                return Some((Message::Resync { reason: error.to_string() }, None));
            }
        }
    })
    .boxed()
}
