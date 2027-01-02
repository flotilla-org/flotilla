//! A read's first answer, sent a message at a time: one pass over the rows counts them and finds the
//! page, and each message then reads the rows it carries. What a page in the table's own order keeps
//! is where it starts; one in another order keeps the sort values and places of about two pages.
use super::{
    decided::{From, Logged, State, Unread},
    encode::{Batch, Carrier, RowsSaid, Sent},
    row::{keeps, sort_value, Cells, Contribution, Field, Named, Place, Shape, SortValue},
    shared_log::{LogRead, Subscriber},
    DerivedSet, Failure, Query, Summary, Tally, Weigh,
};
use flotilla_protocol::table::{Message, Row};
use flotilla_resources::unreadable::UnreadableRecord;
use flotilla_verbs::SubjectTable;
use rigging_alloc::held::HeapBytes;
use serde_json::Value;
use std::{borrow::Cow, cmp::Ordering, collections::VecDeque, sync::Arc};

/// A table's rows as of one moment, wherever they are.
pub(super) enum Rows {
    /// Read in place from the store.
    Held(State),
    /// Computed by their table's owner.
    Computed(Vec<Row>),
    /// Fixed for the daemon's life: one table of a derived set.
    Derived(Arc<DerivedSet>, usize),
    /// Resource documents, and the subject each is.
    Documents(Vec<Value>, Option<SubjectTable>),
    /// One page of a kind's log, in the order it is served.
    Logged(Arc<LogRead>),
    Unreadable(Vec<UnreadableRecord>),
}

/// A resource document read as a row: each column at its dotted path.
pub(super) struct Document<'a> {
    pub document: &'a Value,
    pub subject: Option<&'a SubjectTable>,
    pub shape: &'a Shape,
}

impl Document<'_> {
    fn at(&self, path: &str) -> Option<&Value> {
        path.split('.').try_fold(self.document, |value, name| value.get(name))
    }
}

impl Cells for Document<'_> {
    fn held(&self, at: usize) -> Result<Field<'_>, String> {
        let name = self.shape.name(at);
        if let Some(subject) = self.subject.filter(|subject| name == super::ADDRESS || subject.parent == Some(name)) {
            let address = (subject.address)(&|path: &str| self.at(path)?.as_str().map(str::to_owned));
            let address = if name == super::ADDRESS { address } else { address.and_then(|address| address.parent()) };
            return Ok(address.map_or(Field::Null, |address| Field::Text(address.as_str().to_owned().into())));
        }
        Ok(self.at(name).map_or(Field::Null, |value| Field::Json(Cow::Borrowed(value))))
    }
}

/// A table read at one moment.
pub(super) struct Reading {
    pub rows: Rows,
    pub sequence: u64,
    pub incarnation: String,
}

/// Handed each row and what a query makes of it.
pub(super) type Told<'e> = &'e mut dyn FnMut(&dyn Cells, Judged) -> Result<(), String>;
type Each<'e> = &'e mut dyn FnMut(Place, &dyn Cells) -> Result<bool, String>;

impl Reading {
    /// Whether its rows are visited in the order of the table's key.
    fn in_order(&self) -> bool {
        matches!(self.rows, Rows::Held(_))
    }

    /// Hands `each` the rows from `from` on, with where each is, until it says it has enough.
    pub(super) fn visit(&self, query: &Query, from: From<'_>, each: Each<'_>) -> Result<(), String> {
        let count = match &self.rows {
            Rows::Held(state) => return state.visit(&query.shape, query.retired, from, each),
            Rows::Computed(rows) => rows.len(),
            Rows::Derived(set, table) => set.rows[*table].len(),
            Rows::Documents(documents, _) => documents.len(),
            Rows::Logged(read) => read.rows().rows.len(),
            Rows::Unreadable(records) => records.len(),
        };
        let mut more = true;
        for record in 0..count {
            let place = Place { record: record as i64, row: 0 };
            self.at(query, place, &mut |row| {
                more = each(place, row)?;
                Ok(())
            })?;
            if !more {
                break;
            }
        }
        Ok(())
    }

    /// Hands `each` the row at `place`.
    pub(super) fn at(&self, query: &Query, place: Place, each: &mut dyn FnMut(&dyn Cells) -> Result<(), String>) -> Result<(), String> {
        let (shape, at) = (&*query.shape, place.record as usize);
        match &self.rows {
            Rows::Held(state) => state.at(shape, query.retired, place, each),
            Rows::Computed(rows) => each(&Named { row: &rows[at], shape }),
            Rows::Derived(set, table) => each(&Named { row: &set.rows[*table][at], shape }),
            Rows::Documents(documents, subject) => each(&Document { document: &documents[at], subject: subject.as_ref(), shape }),
            Rows::Logged(read) => each(&Logged { row: read.rows().rows.row(at), shape }),
            Rows::Unreadable(records) => each(&Unread { record: &records[at], shape }),
        }
    }
}

/// `row` as one map of its columns: for a verb, which acts on one row.
pub(super) fn whole(shape: &Shape, row: &dyn Cells) -> Result<Row, String> {
    (0..shape.len()).map(|at| Ok((shape.name(at).to_owned(), row.held(at)?.value()?))).collect()
}

/// What a query makes of one row.
#[derive(Debug, Default, PartialEq, Eq, HeapBytes)]
pub(super) struct Judged {
    /// Whether the read serves it.
    pub kept: bool,
    /// What it adds to the summary, where the read sends one and the row is in its scope.
    pub counts: Option<Contribution>,
}

impl Query {
    /// Whether it serves `row`.
    pub(super) fn keeps(&self, row: &dyn Cells) -> bool {
        self.filter.as_ref().is_none_or(|filter| keeps(filter, &self.shape, row))
    }

    /// Whether `row` is in its scope.
    pub(super) fn scopes(&self, row: &dyn Cells) -> bool {
        self.scope.as_ref().is_none_or(|scope| keeps(scope, &self.shape, row))
    }

    pub(super) fn judge(&self, row: &dyn Cells) -> Result<Judged, String> {
        let shape = &*self.shape;
        if !self.summarised() {
            return Ok(Judged { kept: self.keeps(row), counts: None });
        }
        if !self.scopes(row) {
            return Ok(Judged::default());
        }
        let clauses: Vec<bool> = self.clauses.iter().map(|clause| keeps(&clause.condition, shape, row)).collect();
        let all = clauses.iter().all(|kept| *kept);
        let mut values = Vec::new();
        for (field, at) in self.distinct.iter().enumerate() {
            let at = shape.itself(usize::from(*at));
            let name = shape.name(at);
            if self.clauses.iter().zip(&clauses).all(|(clause, kept)| *kept || clause.only.as_deref() == Some(name)) {
                values.push((field as u16, super::encode::plain_text(&row.field(at)?)?));
            }
        }
        Ok(Judged { kept: all, counts: Some(Contribution { all, values }) })
    }

    /// `row`'s values of the sort's columns.
    pub(super) fn values(&self, row: &dyn Cells) -> Result<Vec<SortValue>, String> {
        self.sort.iter().map(|(at, _)| sort_value(&self.shape, row, usize::from(*at))).collect()
    }

    pub(super) fn compare(&self, a: &[SortValue], b: &[SortValue]) -> Ordering {
        for ((a, b), (_, descending)) in a.iter().zip(b).zip(&self.sort) {
            let order = a.compare(b);
            let order = if *descending { order.reverse() } else { order };
            if order != Ordering::Equal {
                return order;
            }
        }
        Ordering::Equal
    }
}

/// The rows of a page still to be sent.
enum Page {
    /// Those after a row, or from the first after some sort values, in the table's own order.
    InOrder { after: Option<Vec<SortValue>>, sent: Option<Place>, skip: usize, left: usize },
    /// Those at these places.
    Found(VecDeque<Place>),
    /// Those of a log's page, which others may be sent too.
    Shared(Subscriber),
}

/// Where a query's rows are, in order, one at a time: about two pages of them however many there are.
struct Sorted<'a> {
    query: &'a Query,
    rows: Vec<(Vec<SortValue>, Place)>,
    /// The rows to the end of the page, and one more to say whether there are more.
    page: usize,
}

impl<'a> Sorted<'a> {
    fn new(query: &'a Query) -> Self {
        Self { query, rows: Vec::new(), page: query.offset.saturating_add(query.limit).saturating_add(1) }
    }

    fn cut(&mut self) {
        self.rows.sort_by(|(a, _), (b, _)| self.query.compare(a, b));
        self.rows.truncate(self.page);
    }

    fn push(&mut self, values: Vec<SortValue>, place: Place) {
        self.rows.push((values, place));
        if self.rows.len() >= self.page.saturating_mul(2) {
            self.cut();
        }
    }

    /// The page's places, and whether there are more after it.
    fn page(mut self) -> (VecDeque<Place>, bool) {
        self.cut();
        let more = self.rows.len() == self.page;
        let places = self.rows.into_iter().skip(self.query.offset).take(self.query.limit).map(|(_, place)| place).collect();
        (places, more)
    }
}

/// What one pass over a reading found.
pub(super) struct Found {
    page: Page,
    more: bool,
    pub tally: Option<Tally>,
}

impl Found {
    /// The page `query` asks for of `reading`, after the sort values `after`, and the counts of its
    /// summary. `each` is handed every row the query makes something of, when it is asked for.
    pub(super) fn of(reading: &Reading, query: &Query, after: Option<Vec<SortValue>>, mut each: Option<Told<'_>>) -> Result<Self, String> {
        if let Rows::Logged(read) = &reading.rows {
            return Ok(Self { page: Page::Found(VecDeque::new()), more: read.rows().next.is_some(), tally: None });
        }
        let in_order = reading.in_order() && query.in_key_order();
        let mut tally = query.summarised().then(|| Tally::new(query));
        let mut sorted = Sorted::new(query);
        let mut seen = 0;
        // Every row is counted, so a pass that counts starts at the first.
        let from = match &after {
            Some(after) if in_order && tally.is_none() && each.is_none() => From::After(after),
            _ => From::Start,
        };
        let whole = tally.is_some() || each.is_some();
        reading.visit(query, from, &mut |place, row| {
            let judged = query.judge(row)?;
            if let (Some(tally), Some(counts)) = (&mut tally, &judged.counts) {
                tally.count(counts, Weigh::In);
            }
            let kept = judged.kept;
            if let Some(each) = &mut each {
                each(row, judged)?;
            }
            if !kept {
                return Ok(true);
            }
            if in_order && seen == sorted.page {
                return Ok(whole);
            }
            if in_order && after.is_none() {
                seen += 1;
                return Ok(whole || seen < sorted.page);
            }
            let values = query.values(row)?;
            if after.as_ref().is_some_and(|after| query.compare(&values, after) != Ordering::Greater) {
                return Ok(true);
            }
            if in_order {
                seen += 1;
                return Ok(whole || seen < sorted.page);
            }
            sorted.push(values, place);
            Ok(true)
        })?;
        if in_order {
            let page = Page::InOrder { after, sent: None, skip: query.offset, left: query.limit };
            return Ok(Self { page, more: seen == sorted.page, tally });
        }
        let (places, more) = sorted.page();
        Ok(Self { page: Page::Found(places), more, tally })
    }
}

/// What a first answer has still to send.
pub(super) struct Opening {
    query: Query,
    carrier: Carrier,
    /// What comes before the rows.
    first: VecDeque<Vec<u8>>,
    rows: Option<Paging>,
    sequence: u64,
    /// The position a watch goes on from.
    position: Option<String>,
    done: bool,
}

struct Paging {
    reading: Reading,
    page: Page,
    more: bool,
    partial: bool,
    /// Whether the last message was full.
    full: bool,
}

/// What a first answer says beside its rows.
pub(super) struct Said<'a> {
    pub incarnation: &'a str,
    pub schema: Value,
    pub summary: Option<&'a Summary>,
    /// The messages that come before the table.
    pub before: Vec<Message>,
    /// The position a watch goes on from.
    pub position: Option<String>,
}

impl Opening {
    /// The answer whose rows are `found` in `reading`.
    pub(super) fn new(query: Query, carrier: Carrier, reading: Reading, found: Found, said: Said<'_>) -> Result<Self, Failure> {
        let name = query.shape.table.name.clone();
        let sequence = reading.sequence;
        let mut first = said.before;
        let schema = query.narrowed(said.schema);
        first.push(Message::Table { table: name, schema, incarnation: said.incarnation.to_owned(), sequence });
        first.extend(query.summary(said.summary, sequence));
        let first = first.iter().map(|message| carrier.plain(message)).collect::<Result<_, _>>()?;
        let partial = found.more || query.offset > 0 || query.cursor.is_some();
        let page = match &reading.rows {
            Rows::Logged(read) => Page::Shared(read.subscriber(&query, &carrier)),
            _ => found.page,
        };
        let rows = Some(Paging { reading, page, more: found.more, partial, full: false });
        Ok(Self { query, carrier, first, rows, sequence, position: said.position, done: false })
    }

    /// The answer whose rows, after the cursor, are `rows`, in order: those past the page only say that
    /// there are more.
    pub(super) fn of_rows(query: Query, carrier: Carrier, rows: Vec<Row>, sequence: u64, said: Said<'_>) -> Result<Self, Failure> {
        let more = rows.len() > query.offset.saturating_add(query.limit);
        let places = (0..rows.len()).skip(query.offset).take(query.limit).map(|record| Place { record: record as i64, row: 0 }).collect();
        let reading = Reading { rows: Rows::Computed(rows), sequence, incarnation: String::new() };
        Self::new(query, carrier, reading, Found { page: Page::Found(places), more, tally: None }, said)
    }

    /// The answer to a client that holds the rows already: what it says beside them alone.
    pub(super) fn resumed(
        query: Query,
        carrier: Carrier,
        (sequence, position): (u64, Option<String>),
        summary: Option<&Summary>,
    ) -> Result<Self, Failure> {
        let first = query.summary(summary, sequence).iter().map(|message| carrier.plain(message)).collect::<Result<_, _>>()?;
        Ok(Self { query, carrier, first, rows: None, sequence, position, done: false })
    }

    /// Its next message; none after the last. Blocking.
    pub(super) fn next(&mut self) -> Result<Option<Sent>, Failure> {
        if let Some(bytes) = self.first.pop_front() {
            return Ok(Some(Sent::whole(bytes, true)));
        }
        if let Some(paging) = &mut self.rows {
            let (sent, last) = paging.batch(&self.query, &self.carrier)?;
            if last {
                self.rows = None;
            }
            return Ok(Some(sent));
        }
        if std::mem::replace(&mut self.done, true) {
            return Ok(None);
        }
        let synced = Message::Synced { sequence: self.sequence, position: self.position.take() };
        Ok(Some(Sent::whole(self.carrier.plain(&synced)?, false)))
    }
}

impl Paging {
    /// The next rows that fit one message, and whether they are the last.
    fn batch(&mut self, query: &Query, carrier: &Carrier) -> Result<(Sent, bool), Failure> {
        let Self { reading, page, more, partial, full: filled } = self;
        let left = match page {
            Page::Shared(subscriber) => {
                let (written, last) = subscriber.next(query, carrier)?;
                return Ok((written.sent(carrier)?, last));
            }
            Page::Found(places) => places.len(),
            // How many of them there are is known only to be enough for one message.
            Page::InOrder { left, .. } => *left * usize::from(*filled),
        };
        let mut batch = Batch::new(carrier, left);
        // The page's last row, whose sort values the cursor holds.
        let mut last = None;
        let mut full = false;
        match page {
            Page::Shared(_) => {}
            Page::Found(places) => {
                while let Some(place) = places.front().copied() {
                    let mut pushed = false;
                    reading.at(query, place, &mut |row| {
                        pushed = batch.push(&query.shape, query, row)?;
                        Ok(())
                    })?;
                    if !pushed {
                        full = true;
                        break;
                    }
                    places.pop_front();
                    last = Some(place);
                }
            }
            Page::InOrder { after, sent, skip, left } => {
                let from = match (&*sent, &*after) {
                    (Some(place), _) => From::Place(*place),
                    (None, Some(after)) => From::After(after),
                    (None, None) => From::Start,
                };
                let before = *sent;
                reading.visit(query, from, &mut |place, row| {
                    // A visit from a place starts at the first row of its record.
                    if before.is_some_and(|before| before.record == place.record && before.row >= place.row) {
                        return Ok(true);
                    }
                    if *left == 0 {
                        return Ok(false);
                    }
                    if !query.keeps(row) {
                        return Ok(true);
                    }
                    if let (None, Some(after)) = (before, &*after) {
                        if query.compare(&query.values(row)?, after) != Ordering::Greater {
                            return Ok(true);
                        }
                    }
                    if *skip > 0 {
                        *skip -= 1;
                        return Ok(true);
                    }
                    if !batch.push(&query.shape, query, row)? {
                        full = true;
                        return Ok(false);
                    }
                    (*sent, *left) = (Some(place), *left - 1);
                    Ok(true)
                })?;
                last = *sent;
            }
        }
        let mut cursor = None;
        if let Some(place) = last.filter(|_| !full && *more) {
            reading.at(query, place, &mut |row| {
                cursor = Some(query.cursor(row)?);
                Ok(())
            })?;
        }
        *filled = full;
        Ok((batch.end(carrier, RowsSaid { sequence: reading.sequence, partial: *partial, cursor }).sent(carrier)?, !full))
    }
}
