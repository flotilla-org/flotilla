//! One read of a kind's log, and one writing of its messages, for every subscriber that asks the same
//! of it while the first is still being answered.
//!
//! The rows are read whole before the first message, which says whether there are more, and are kept
//! packed until the last subscriber has them all. A message is written by the first that comes to it
//! and kept for those behind, [`KEPT`] of them at most: one that is further behind writes its own from
//! the rows, so it holds up no other and keeps no more than they are.
use super::{
    decided::Logged,
    encode::{Batch, Carrier, RowsSaid, Written},
    live::table_bytes,
    row::Shape,
    Query,
};
use flotilla_engine_store::{
    store::{LogOrder, Positions, StoreError, TableRead},
    stream::Service,
};
use rigging_alloc::held::{Claim, HeapBytes};
use rigging_http_wire::Encoding;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak},
};

/// The most messages kept for the subscribers behind the first.
const KEPT: usize = 4;

/// The reads some subscriber is still being answered from.
static READS: Mutex<Vec<Weak<LogRead>>> = Mutex::new(Vec::new());

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How many reads of `service`'s logs subscribers are being answered from.
#[cfg(test)]
pub(super) fn reads_of(service: &Arc<Service>) -> usize {
    held(&READS).iter().filter_map(Weak::upgrade).filter(|read| read.service.as_ptr() == Arc::as_ptr(service)).count()
}

/// What of a log is read.
#[derive(PartialEq)]
pub(super) struct Asked {
    table: String,
    order: LogOrder,
    from: Option<Positions>,
    namespace: Option<String>,
    filter: Option<String>,
    bindings: BTreeMap<String, String>,
    limit: usize,
}

impl Asked {
    pub(super) fn of(query: &Query) -> Result<Self, String> {
        Ok(Self {
            table: query.shape.table.name.clone(),
            order: query.log_order().ok_or("a log is read from either end")?,
            // A cursor that is not this query's reads the first page, which the answer says.
            from: query.log_place().ok().flatten(),
            namespace: query.namespace.clone(),
            filter: query.filter_text(),
            bindings: query.bindings.clone(),
            limit: query.limit,
        })
    }
}

/// How a subscriber's messages are written: two alike are the same bytes but for what each says of
/// its own request.
#[derive(PartialEq, Clone)]
struct Form {
    encoding: Encoding,
    lines: bool,
    columns: Vec<u16>,
    /// Whether the query gives a cursor, which every message says by being part of an answer.
    continued: bool,
}

pub(super) struct LogRead {
    service: Weak<Service>,
    asked: Asked,
    /// Where the logs were as the read began: one that finds them there still is told all there is.
    began: Positions,
    read: OnceLock<Result<(TableRead, Claim), String>>,
    written: Mutex<Vec<(Form, Arc<Mutex<Messages>>)>>,
}

impl LogRead {
    /// The rows `query` asks for of `service`'s logs as they are now. Blocking.
    pub(super) fn of(service: &Arc<Service>, query: &Query) -> Result<Arc<Self>, String> {
        let asked = Asked::of(query)?;
        let read = service.with_reader(|store| {
            let now = store.log_positions();
            let read = Self::joined(service, asked, now);
            read.read.get_or_init(|| {
                let Asked { table, order, from, limit, .. } = &read.asked;
                let rows =
                    store.log_read(table, *order, from.as_ref(), query.filter.as_ref(), *limit).map_err(|error| error.to_string())?;
                let claim = table_bytes(rows.rows.heap_bytes());
                Ok((rows, claim))
            });
            Ok::<_, StoreError>(read)
        });
        let read = read.map_err(|error| error.to_string())?;
        match read.read.get() {
            Some(Err(error)) => Err(error.clone()),
            _ => Ok(read),
        }
    }

    /// The read others began of the same where the logs still are, or a new one for others to join.
    fn joined(service: &Arc<Service>, asked: Asked, now: Positions) -> Arc<Self> {
        let mut reads = held(&READS);
        reads.retain(|read| read.strong_count() > 0);
        let same = |read: &Arc<Self>| read.service.as_ptr() == Arc::as_ptr(service) && read.began == now && read.asked == asked;
        if let Some(read) = reads.iter().filter_map(Weak::upgrade).find(same) {
            return read;
        }
        let read = Self { service: Arc::downgrade(service), asked, began: now, read: OnceLock::new(), written: Mutex::default() };
        let read = Arc::new(read);
        reads.push(Arc::downgrade(&read));
        read
    }

    pub(super) fn rows(&self) -> &TableRead {
        match self.read.get() {
            Some(Ok((read, _))) => read,
            _ => unreachable!("a read is handed out once it is made"),
        }
    }

    /// A subscriber to its messages as `carrier` and `query` have them, from the first.
    pub(super) fn subscriber(self: &Arc<Self>, query: &Query, carrier: &Carrier) -> Subscriber {
        let form =
            Form { encoding: carrier.encoding, lines: carrier.lines, columns: query.columns.clone(), continued: query.cursor.is_some() };
        let mut written = held(&self.written);
        let messages = match written.iter().find(|(held, _)| *held == form) {
            Some((_, messages)) => Arc::clone(messages),
            None => {
                let messages = Arc::new(Mutex::new(Messages::default()));
                written.push((form, Arc::clone(&messages)));
                messages
            }
        };
        drop(written);
        let number = held(&messages).join();
        Subscriber { read: Arc::clone(self), messages, number, next: 0, row: 0 }
    }

    /// The message whose first row is `row`.
    fn write(&self, shape: &Shape, query: &Query, carrier: &Carrier, row: usize) -> Result<Written, String> {
        let TableRead { rows, positions, next, .. } = self.rows();
        let mut batch = Batch::new(carrier, rows.len() - row);
        let mut last = true;
        for at in row..rows.len() {
            last = batch.push(shape, query, &Logged { row: rows.row(at), shape })?;
            if !last {
                break;
            }
        }
        let cursor = next.as_ref().filter(|_| last).map(|next| query.log_cursor(next)).transpose()?;
        let partial = next.is_some() || query.cursor.is_some();
        Ok(batch.end(carrier, RowsSaid { sequence: positions.values().sum(), partial, cursor }))
    }
}

/// The messages written of a read in one form, and how far each subscriber to them is.
#[derive(Default)]
struct Messages {
    /// The place of the first that is kept.
    first: usize,
    kept: VecDeque<Written>,
    /// Which message each subscriber takes next.
    next: BTreeMap<u64, usize>,
    /// How many have subscribed.
    joined: u64,
    claim: Option<Claim>,
}

impl Messages {
    fn join(&mut self) -> u64 {
        self.joined += 1;
        self.next.insert(self.joined, 0);
        self.joined
    }

    /// Lets go of the messages no subscriber behind will take.
    fn trim(&mut self) {
        let behind = self.next.values().copied().min().unwrap_or(usize::MAX);
        while !self.kept.is_empty() && (self.first < behind || self.kept.len() > KEPT) {
            self.kept.pop_front();
            self.first += 1;
        }
        let bytes = self.kept.iter().map(Written::len).sum();
        self.claim.get_or_insert_with(|| table_bytes(0)).set(bytes);
    }
}

/// One subscriber being sent the rows of a read.
pub(super) struct Subscriber {
    read: Arc<LogRead>,
    messages: Arc<Mutex<Messages>>,
    number: u64,
    /// Its next message, and the first row of it.
    next: usize,
    row: usize,
}

impl Subscriber {
    /// Its next message of rows, and whether it is the last. Blocking.
    pub(super) fn next(&mut self, query: &Query, carrier: &Carrier) -> Result<(Written, bool), String> {
        let shape = &*query.shape;
        let mut messages = held(&self.messages);
        let written = match self.next.checked_sub(messages.first) {
            // Those ahead are past it: they are not kept waiting while it writes its own.
            None => {
                drop(messages);
                let written = self.read.write(shape, query, carrier, self.row)?;
                messages = held(&self.messages);
                written
            }
            Some(at) => match messages.kept.get(at) {
                Some(written) => written.clone(),
                // The others at this message wait for it rather than write it too.
                None => {
                    let written = self.read.write(shape, query, carrier, self.row)?;
                    messages.kept.push_back(written.clone());
                    written
                }
            },
        };
        (self.next, self.row) = (self.next + 1, self.row + written.count);
        messages.next.insert(self.number, self.next);
        messages.trim();
        Ok((written, self.row == self.read.rows().rows.len()))
    }
}

impl Drop for Subscriber {
    fn drop(&mut self) {
        let mut messages = held(&self.messages);
        messages.next.remove(&self.number);
        messages.trim();
    }
}
