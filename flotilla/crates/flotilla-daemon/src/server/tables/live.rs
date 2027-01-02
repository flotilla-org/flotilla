//! A watch of a table: what it asked for, where in the records it has read to, and the counts its
//! summary needs. It holds no rows.
//!
//! A table of the store's records is followed by position. What was written since is read from the log,
//! which names each record written, and each of those is looked up by its key, with the rows that join
//! it. A row is told as it is now where a field its filter or its columns are read from was set since
//! ([`Reread`]), so one that changed and changed back is told too. Where the store still holds what
//! the records were and there was one write, or nothing came of it, the two are compared.
//!
//! A client that comes back gives the position it was last given ([`super::place`]) and its watch
//! starts there: it is told what changed since, a step at a time, and then `synced`. It may have been
//! told some of it before it left, so nothing is left out for having been the same at the position.
//!
//! What a record was is needed only to take it out of a summary's counts, and to name the rows gone
//! from a child table. The store holds what its newest writes replaced; past that a record is built
//! again from its own entries, one at a time. Where those do not go back far enough, the counts are
//! made again by one pass, and a child table's rows are sent again.
//!
//! The rows are also sent again, after `resync`, where the log does not say all that was written since:
//! another home's log copied whole past the position.
//!
//! A kind's log is followed by position as well: the entries written since are its new rows, and those
//! of a record archived since are gone.
//!
//! A resource kind's table is followed by position too: each record its logs name is read, and sent as
//! it is now or as gone, whether or not that differs from what the client holds.
//!
//! A table whose changes name no record is computed again at each change by its owner, and its watch
//! holds each row's key and digest to say what differs ([`Held::Digests`]).
use super::{
    decided::{off_runtime, Changed, From, Known, Logged as Entry, Record, Reread, Since, State, Want},
    encode::{Carrier, Sent, BATCH},
    place,
    read::{Found, Judged, Opening, Reading, Rows, Said, Told},
    row::{Cells, Contribution},
    Failure, Query, Resume, Summary, TableSource, Tally, Weigh, PROGRESS,
};
use flotilla_engine_store::store::LogSince;
use flotilla_protocol::table::Message;
use flotilla_resources::engine_records::{LogPosition, Since as Logged};
use futures::{stream::BoxStream, StreamExt};
use rigging_alloc::held::{Claim, Figure, HeapBytes, Tree};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{btree_set, BTreeMap, BTreeSet, VecDeque},
    mem,
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::time::Instant;

/// Records whose changes one step reads before it hands on what it made of them.
const STEP: usize = 256;

/// What a watch keeps to tell what changed.
#[derive(HeapBytes)]
enum Held {
    /// Its position in each home's log.
    Positions(BTreeMap<String, u64>),
    /// A kind's log, by its position in each home's, and whether more is known to follow.
    Log { at: BTreeMap<String, u64>, behind: bool },
    /// A resource kind's position in the logs, which name its changed records and not what they were:
    /// where the query asks for a summary, what each row in its scope adds to it, by its key.
    Named(LogPosition, Tree<Box<[u8]>, Contribution>),
    /// Each row by its key as written, for a table whose changes name no record.
    Digests(BTreeMap<Box<[u8]>, Digested>),
}

/// A row a client may hold, without the row.
#[derive(PartialEq, Eq, HeapBytes)]
struct Digested {
    row: [u8; 16],
    judged: Judged,
}

impl Digested {
    fn of(row: &[u8], judged: Judged) -> Self {
        let digest = Sha256::digest(row);
        Self { row: digest[..16].try_into().expect("half a digest"), judged }
    }
}

pub(super) struct Live {
    source: TableSource,
    query: Query,
    carrier: Carrier,
    incarnation: String,
    /// The position of the last message.
    sequence: u64,
    held: Held,
    tally: Option<Tally>,
    wakes: BoxStream<'static, Result<(), String>>,
    pending: VecDeque<Vec<u8>>,
    /// What `held`, `tally` and `pending` hold.
    claim: Claim,
    catching: Option<Box<Catching>>,
    /// How this build reads the rows, which a position it gives names.
    reading: String,
    /// Whether the client has come back and is not yet told all that changed while it was away.
    returning: bool,
    /// When a position is next given with the changes told.
    due: Instant,
    failures: u8,
    done: bool,
    /// When a silent subscription next sends `progress`.
    quiet: Instant,
}

/// What a wake found, while it is told.
struct Catching {
    state: State,
    changed: Changed,
    known: Known,
    records: btree_set::IntoIter<(String, String)>,
    through: BTreeMap<String, u64>,
    sequence: u64,
    before: Option<Summary>,
    /// The rows gone, told after those that changed.
    gone: Vec<Vec<u8>>,
    told: bool,
    /// Whether what a record counted for is not known, so the counts are made again at the end.
    recount: bool,
}

impl Catching {
    fn new(state: State, records: BTreeSet<(String, String)>, changed: Changed, before: Option<Summary>) -> Self {
        let through = state.positions();
        let sequence = through.values().sum();
        let (known, gone, records) = (Known::default(), Vec::new(), records.into_iter());
        Self { state, changed, known, records, through, sequence, before, gone, told: false, recount: false }
    }
}

/// A row of a record as it is now, where the query makes something of it.
struct Now {
    /// The row as it is sent; none where the query does not serve it.
    row: Option<Vec<u8>>,
    /// Whether a field it was read from was set since the position.
    set: bool,
    counts: Option<Contribution>,
}

/// The rows of a record, the changed records they were read from, and what is wanted of the log.
type Read<T> = (T, BTreeSet<Record>, BTreeSet<Want>);

/// The rows of a record as they were, by key: what the query made of each, and the row as it was sent.
type Were = BTreeMap<Vec<u8>, (Judged, Vec<u8>)>;

/// The rows of a record as they were at a watch's position.
struct Earlier {
    /// None where they are not known.
    rows: Option<Were>,
    met: BTreeSet<Record>,
    /// What has to be read of the log to know them, where it says.
    wanted: BTreeSet<Want>,
}

/// What stops a watch from telling what changed.
enum Lost {
    /// What changed is not known: the rows are sent again, saying why.
    Again(String),
    Failed(Failure),
}

impl<E: Into<Failure>> std::convert::From<E> for Lost {
    fn from(error: E) -> Self {
        Self::Failed(error.into())
    }
}

/// A read from its start: its first answer, and the watch that follows it.
pub(super) struct Flow {
    opening: Option<Box<Opening>>,
    live: Option<Box<Live>>,
}

/// Starts reading `query` from `source`; `before` comes before the table.
pub(super) async fn start(
    source: TableSource,
    schema: Value,
    query: Query,
    carrier: Carrier,
    resume: Option<Resume>,
    before: Vec<Message>,
) -> Result<Flow, Failure> {
    // Woken from before the read: a change made during it is found by the next.
    let wakes = match query.watch {
        true => Some(source.wakes(&query).await?),
        false => None,
    };
    woken_by(wakes, source, schema, query, carrier, resume, before).await
}

/// As [`start`], a watch following `wakes`.
pub(super) async fn woken_by(
    wakes: Option<BoxStream<'static, Result<(), String>>>,
    source: TableSource,
    schema: Value,
    query: Query,
    carrier: Carrier,
    resume: Option<Resume>,
    mut before: Vec<Message>,
) -> Result<Flow, Failure> {
    let log = match query.watch {
        true => source.log_position().await?,
        false => None,
    };
    let reading = source.reading(&query).await?;
    let incarnation = source.incarnation(&reading.incarnation, &query)?;
    let sequence = reading.sequence;
    let by = place::reading(&query.shape);
    let after = query.after();
    let opened = off_runtime(move || -> Result<Flow, Failure> {
        let back = match resume {
            Some(resume) if resume.incarnation == incarnation => Back::of(&resume, sequence, &reading.rows, &query, &by, log.is_some())?,
            Some(_) => Back::Again("stale cursor".into()),
            None => Back::First,
        };
        if let Back::Again(reason) = &back {
            before.push(Message::Resync { reason: reason.clone() });
        }
        let after = after.unwrap_or_else(|reason| {
            before.push(Message::Resync { reason });
            None
        });
        let mut digests = BTreeMap::new();
        let mut counted = Tree::default();
        let placed = match &reading.rows {
            Rows::Held(state) => Some(Held::Positions(state.positions())),
            Rows::Logged(read) => Some(Held::Log { at: read.rows().positions.clone(), behind: false }),
            _ => None,
        };
        let mut digest = |row: &dyn Cells, judged: Judged| {
            if judged.kept || judged.counts.is_some() {
                digests.insert(carrier.key(&query.shape, row)?.into(), Digested::of(&carrier.row(&query, row)?, judged));
            }
            Ok(())
        };
        let mut count = |row: &dyn Cells, judged: Judged| {
            if let Some(counts) = judged.counts {
                counted.insert(carrier.key(&query.shape, row)?.into(), counts);
            }
            Ok(())
        };
        let each: Option<Told<'_>> = match (query.watch && placed.is_none(), &log) {
            (true, None) => Some(&mut digest),
            (true, Some(_)) if query.summarised() => Some(&mut count),
            _ => None,
        };
        // A client that comes back holds the rows: they are read again only to count them.
        let mut found = match (&back, query.summarised() || each.is_some()) {
            (Back::First | Back::Again(_), _) | (_, true) => Some(Found::of(&reading, &query, after, each)?),
            _ => None,
        };
        let tally = found.as_mut().and_then(|found| found.tally.take());
        let summary = tally.as_ref().map(Tally::summary);
        let mut live = wakes.map(|wakes| {
            Box::new(Live {
                source,
                query: Query { cursor: None, offset: 0, ..query.clone() },
                carrier: carrier.clone(),
                incarnation: incarnation.clone(),
                sequence,
                held: match (placed, log) {
                    (Some(placed), _) => placed,
                    (None, Some(at)) => Held::Named(at, counted),
                    (None, None) => Held::Digests(digests),
                },
                tally,
                wakes,
                pending: VecDeque::new(),
                claim: open_table(),
                catching: None,
                reading: by,
                returning: false,
                due: Instant::now() + PROGRESS,
                failures: 0,
                done: false,
                quiet: Instant::now() + PROGRESS,
            })
        });
        let position = live.as_ref().and_then(|live| live.position());
        let opening = match (back, reading, found, &mut live) {
            (Back::Same, ..) => Some(Opening::resumed(query, carrier, (sequence, position), summary.as_ref())?),
            (Back::At(at, since), reading, _, Some(live)) => {
                live.returns(at, since, reading, summary.as_ref())?;
                None
            }
            (_, reading, Some(found), _) => {
                let said = Said { incarnation: &incarnation, schema, summary: summary.as_ref(), before, position };
                Some(Opening::new(query, carrier, reading, found, said)?)
            }
            (_, _, None, _) => return Err(Failure::from("a table was not read".to_owned())),
        };
        Ok(Flow { opening: opening.map(Box::new), live })
    });
    opened.await?
}

/// What becomes of a client's rows as its watch starts.
enum Back {
    /// It holds none.
    First,
    /// It holds them as they are.
    Same,
    /// It holds them as of a position, or was told some of what followed; and what was written since,
    /// where the rows are read in place.
    At(LogPosition, Option<(BTreeSet<(String, String)>, Changed)>),
    /// It is sent them again, and why.
    Again(String),
}

impl Back {
    /// What becomes of a client that gives `resume`, of the incarnation it reads. Blocking.
    fn of(resume: &Resume, sequence: u64, rows: &Rows, query: &Query, by: &str, logged: bool) -> Result<Self, String> {
        let stale = || Ok(Self::Again("stale cursor".into()));
        let Some(position) = &resume.position else {
            // Shim `table-cursor-without-position`: it says only how far it read.
            return if resume.sequence == sequence { Ok(Self::Same) } else { stale() };
        };
        let Some(at) = place::read(position, by).filter(|_| query.watch) else { return stale() };
        match rows {
            Rows::Held(state) => Ok(match state.since(&query.shape, &at.homes, false)? {
                Since::Same => Self::Same,
                Since::Changed(records, changed) => Self::At(at, Some((records, changed))),
                Since::Expired(reason) => Self::Again(reason),
            }),
            Rows::Logged(_) => Ok(Self::At(at, None)),
            Rows::Documents(..) if logged => Ok(Self::At(at, None)),
            _ => stale(),
        }
    }
}

/// The next message of `opening`, made away from the runtime.
pub(super) async fn opened(mut opening: Box<Opening>) -> Result<Option<(Sent, Box<Opening>)>, Failure> {
    let (sent, opening) = off_runtime(move || (opening.next(), opening)).await?;
    Ok(sent?.map(|sent| (sent, opening)))
}

impl Flow {
    pub(super) fn messages(self) -> BoxStream<'static, Result<Sent, Failure>> {
        futures::stream::unfold(Some(self), |flow| async move { flow?.next().await }).boxed()
    }

    /// The next message, and what is left to send.
    async fn next(mut self) -> Option<(Result<Sent, Failure>, Option<Self>)> {
        loop {
            if let Some(opening) = self.opening.take() {
                match opened(opening).await {
                    Ok(Some((sent, opening))) => {
                        self.opening = Some(opening);
                        if let Some(live) = &mut self.live {
                            live.quiet = Instant::now() + PROGRESS;
                        }
                        return Some((Ok(sent), Some(self)));
                    }
                    Ok(None) => {}
                    Err(error) => return Some((Err(error), None)),
                }
            }
            let live = self.live.as_mut()?;
            if let Some(bytes) = live.pending.pop_front() {
                live.claim.less(bytes.capacity());
                live.quiet = Instant::now() + PROGRESS;
                return Some((Ok(Sent::whole(bytes, false)), Some(self)));
            }
            live.pending.shrink_to_fit();
            live.reckon();
            if live.done {
                return None;
            }
            let moved = match live.catching.is_some() || live.returning || matches!(live.held, Held::Log { behind: true, .. }) {
                true => Ok(()),
                false => match live.woken().await {
                    Some(woken) => woken,
                    None => continue,
                },
            };
            let told = match moved {
                Ok(()) => {
                    let live = self.live.take().expect("the watch");
                    let (live, told) = live.follow().await;
                    self.live = Some(live);
                    told
                }
                Err(error) => Err(error.into()),
            };
            match told {
                Ok(()) => {
                    let live = self.live.as_mut().expect("the watch");
                    live.failures = 0;
                    live.reckon();
                }
                // Boxed: a watch that reads again is the exception, and its future is long.
                Err(lost) => Box::pin(self.again(lost)).await,
            }
        }
    }

    /// Reads from the start again, saying why; a third failure in a row ends the watch.
    async fn again(&mut self, mut lost: Lost) {
        let live = self.live.as_mut().expect("the watch");
        (live.catching, live.pending) = (None, VecDeque::new());
        loop {
            let reason = match lost {
                Lost::Again(reason) => reason,
                Lost::Failed(failure) => {
                    live.failures += 1;
                    if live.failures >= 3 {
                        live.say(&Message::Resync { reason: failure.to_string() });
                        live.done = true;
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    failure.to_string()
                }
            };
            let (source, query, carrier) = (live.source.clone(), live.query.clone(), live.carrier.clone());
            let fresh = async {
                let schema = source.describe().await?.schema;
                start(source, schema, query, carrier, None, vec![Message::Resync { reason }]).await
            };
            match fresh.await {
                Ok(Flow { opening, live: fresh }) => {
                    let failures = live.failures;
                    (self.opening, self.live) = (opening, fresh);
                    self.live.as_mut().expect("a watch follows its answer").failures = failures;
                    return;
                }
                Err(failure) => lost = Lost::Failed(failure),
            }
        }
    }
}

/// A claim for one table being watched, of nothing yet.
pub(super) fn open_table() -> Claim {
    claim(0, 1)
}

/// A claim for `bytes` several tables being read share.
pub(super) fn table_bytes(bytes: usize) -> Claim {
    claim(bytes, 0)
}

fn claim(bytes: usize, tables: usize) -> Claim {
    static FIGURE: LazyLock<Arc<Figure>> = LazyLock::new(|| Figure::new("open tables"));
    FIGURE.claim(bytes, tables)
}

impl Live {
    fn reckon(&mut self) {
        let tally = self.tally.as_ref().map_or(0, HeapBytes::heap_bytes);
        self.claim.set(size_of::<Self>() + self.held.heap_bytes() + tally + self.pending.heap_bytes());
    }

    /// Where its client is, once it is sent all that waits; none for a table no log is read for.
    fn position(&self) -> Option<String> {
        let at = match &self.held {
            Held::Positions(at) | Held::Log { at, .. } => LogPosition::logged(at.clone()),
            Held::Named(at, _) => at.clone(),
            Held::Digests(_) => return None,
        };
        place::written(at, &self.reading)
    }

    /// Says that all up to its position is told: that the client is back, where it was away.
    fn arrive(&mut self) {
        let (sequence, position) = (self.sequence, self.position());
        self.due = Instant::now() + PROGRESS;
        let message = match mem::take(&mut self.returning) {
            true => Message::Synced { sequence, position },
            false => Message::Progress { sequence, position },
        };
        self.say(&message);
    }

    /// Starts from `at`, where its client left, with `since`, what was written after it: the summary is
    /// said whole, as the rows in `reading` count now, before what changed.
    fn returns(
        &mut self,
        at: LogPosition,
        since: Option<(BTreeSet<(String, String)>, Changed)>,
        reading: Reading,
        summary: Option<&Summary>,
    ) -> Result<(), Failure> {
        self.returning = true;
        for mut message in self.query.summary(summary, self.sequence) {
            // The client's lists are as of when it left.
            if let Message::Values { whole, .. } = &mut message {
                *whole = true;
            }
            self.say(&message);
        }
        match (&mut self.held, reading.rows, since) {
            (Held::Positions(held), Rows::Held(state), Some((records, changed))) => {
                *held = at.homes;
                self.catching = Some(Box::new(Catching::new(state, records, changed, None)));
            }
            (Held::Log { at: held, behind }, ..) => {
                self.sequence = at.homes.values().sum();
                (*held, *behind) = (at.homes, true);
            }
            (Held::Named(held, _), ..) => *held = at,
            _ => return Err(Failure::from("a table without positions was given one".to_owned())),
        }
        Ok(())
    }

    fn say(&mut self, message: &Message) {
        match self.carrier.plain(message) {
            Ok(bytes) => self.pending.push_back(bytes),
            // What says only a sequence or a reason is always written.
            Err(error) => tracing::error!(table = self.source.name(), %error, "a table message was not written"),
        }
    }

    /// Waits for a change; none where the watch only had to say that it is still there.
    async fn woken(&mut self) -> Option<Result<(), Failure>> {
        tokio::select! {
            woken = self.wakes.next() => {
                Some(woken.unwrap_or_else(|| Err("table change feed ended".into())).map_err(Failure::from))
            }
            () = tokio::time::sleep_until(self.quiet) => {
                self.arrive();
                None
            }
        }
    }

    /// Reads what changed, or goes on with what a wake found, into the messages to send.
    async fn follow(self: Box<Self>) -> (Box<Self>, Result<(), Lost>) {
        let mut live = self;
        if let Held::Positions(_) | Held::Log { .. } = live.held {
            let stepped = tokio::task::spawn_blocking(move || {
                let told = super::decided::within_routes(|| live.step());
                (live, told)
            });
            // A step holds the watch: one that panicked takes this task with it, as it would in place.
            return stepped.await.unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()));
        }
        // Boxed: most watches read the store in place, and these futures are long.
        let told = match live.held {
            Held::Named(..) => Box::pin(live.named()).await,
            _ => Box::pin(live.compare()).await,
        };
        (live, told)
    }

    /// Tells some of what the store's log says changed. Blocking.
    fn step(&mut self) -> Result<(), Lost> {
        if let Held::Log { at, .. } = &self.held {
            let service = self.source.service().expect("a log of the store");
            let read = service.with_reader(|store| store.log_since(self.source.name(), at, self.query.filter.as_ref()));
            return self.logged(read.map_err(|error| error.to_string())?);
        }
        let Held::Positions(at) = &mut self.held else { return Ok(()) };
        if self.catching.is_none() {
            let service = self.source.service().expect("a table of the store");
            let state = State::now(&service, self.source.people().expect("a table of the store"))?;
            match state.since(&self.query.shape, at, true)? {
                Since::Same => {
                    *at = state.positions();
                    self.sequence = at.values().sum();
                    return Ok(());
                }
                Since::Expired(reason) => return Err(Lost::Again(reason)),
                Since::Changed(records, changed) => {
                    let before = self.tally.as_ref().map(Tally::summary);
                    self.catching = Some(Box::new(Catching::new(state, records, changed, before)));
                }
            }
        }
        let mut catching = self.catching.take().expect("what the wake found");
        let mut size = 0;
        for _ in 0..STEP {
            let Some((home, name)) = catching.records.next() else {
                self.caught(*catching)?;
                return Ok(());
            };
            let first = self.pending.len();
            self.tell(&mut catching, &home, &name)?;
            size += self.pending.iter().skip(first).map(Vec::len).sum::<usize>();
            if size > BATCH {
                break;
            }
        }
        self.catching = Some(catching);
        Ok(())
    }

    /// Tells a page of what a kind's logs say was written.
    fn logged(&mut self, since: LogSince) -> Result<(), Lost> {
        let (rows, gone, at, behind) = match since {
            LogSince::Expired(reason) => return Err(Lost::Again(reason)),
            LogSince::Changed { rows, gone, positions, more } => (rows, gone, positions, more),
        };
        let (query, carrier, shape) = (&self.query, &self.carrier, &*self.query.shape);
        let sequence = at.values().sum();
        for row in rows.iter() {
            let row = Entry { row, shape };
            self.pending.push_back(carrier.upsert(&carrier.key(shape, &row)?, &carrier.row(query, &row)?, sequence)?);
        }
        let gone = gone.iter().map(|row| carrier.key(shape, &Entry { row, shape })).collect::<Result<Vec<_>, _>>()?;
        let same = sequence == self.sequence;
        self.held = Held::Log { at, behind };
        match same && !self.returning {
            true => Ok(()),
            false => self.finish(sequence, None, gone, !rows.is_empty()),
        }
    }

    /// Tells what became of the rows of one record since the position.
    fn tell(&mut self, catching: &mut Catching, home: &str, name: &str) -> Result<(), Lost> {
        // A client that comes back may have been told some of what followed the position it gives.
        let exact = !self.returning;
        let counted = self.tally.is_some() && exact && !catching.recount;
        catching.known.trim();
        let (mut now, mut met, mut wanted) = self.now(catching, (home, name), exact)?;
        let mut was = self.was(catching, (home, name), exact)?;
        while counted && was.rows.is_none() && !was.wanted.is_empty() {
            catching.known.read(&catching.state, &catching.changed, was.wanted)?;
            was = self.was(catching, (home, name), exact)?;
        }
        if let (true, None) = (counted, &was.rows) {
            catching.recount = true;
        }
        met.append(&mut was.met);
        // One write lies between the two readings, or the client holds the first of them: what differs
        // is what it has not heard.
        let one = catching.changed.entries(&met) <= 1;
        let was = was.rows.filter(|_| one || exact);
        let same = |was: &Were, key: &Vec<u8>, now: &Now| {
            now.row.is_some() && was.get(key).is_some_and(|(before, held)| before.kept && now.row.as_ref() == Some(held))
        };
        let compared = was.as_ref().is_some_and(|was| one || !now.iter().any(|(key, now)| same(was, key, now)));
        while !compared && !wanted.is_empty() {
            catching.known.read(&catching.state, &catching.changed, wanted)?;
            (now, _, wanted) = self.now(catching, (home, name), exact)?;
        }
        if let (true, false, Some(tally), Some(was)) = (counted, catching.recount, &mut self.tally, &was) {
            was.values().filter_map(|(judged, _)| judged.counts.as_ref()).for_each(|counts| tally.count(counts, Weigh::Out));
            now.values().filter_map(|now| now.counts.as_ref()).for_each(|counts| tally.count(counts, Weigh::In));
        }
        for (key, now) in &now {
            let tell = match &was {
                Some(was) if same(was, key, now) => !one && now.set,
                Some(_) => true,
                None => now.set,
            };
            if let Some(row) = now.row.as_ref().filter(|_| tell) {
                catching.told = true;
                self.pending.push_back(self.carrier.upsert(key, row, catching.sequence)?);
            }
        }
        let served = |key: &Vec<u8>| now.get(key).is_some_and(|now| now.row.is_some());
        match was {
            Some(was) => catching.gone.extend(was.into_iter().filter(|(key, (judged, _))| judged.kept && !served(key)).map(|(key, _)| key)),
            None => {
                let mut gone: BTreeSet<Vec<u8>> =
                    now.iter().filter(|(_, now)| now.row.is_none() && now.set).map(|(key, _)| key.clone()).collect();
                gone.extend(self.went(catching, (home, name))?.into_iter().filter(|key| !now.contains_key(key)));
                catching.gone.extend(gone);
            }
        }
        Ok(())
    }

    /// The rows of a record as they are, with what is wanted of the log to say which were set since.
    fn now(&self, catching: &Catching, record: (&str, &str), exact: bool) -> Result<Read<BTreeMap<Vec<u8>, Now>>, String> {
        let (query, carrier) = (&self.query, &self.carrier);
        let reread = Reread::new(&catching.changed, &catching.known, false, exact);
        let mut rows = BTreeMap::new();
        catching.state.record(&query.shape, query.retired, record, Some(&reread), &mut |row, shown| {
            // What the counts are read from is not what the client asked the rows for.
            let kept = shown && query.keeps(row);
            let written = kept.then(|| carrier.row(query, row)).transpose()?;
            let set = reread.set();
            let counts = if shown && self.tally.is_some() { query.judge(row)?.counts } else { None };
            if kept || set || counts.is_some() {
                rows.insert(carrier.key(&query.shape, row)?, Now { row: written, set, counts });
            }
            Ok(())
        })?;
        let (met, wanted) = reread.done();
        Ok((rows, met, wanted))
    }

    /// The rows of a record as they were at the position, where that is known.
    fn was(&self, catching: &Catching, record: (&str, &str), exact: bool) -> Result<Earlier, String> {
        let (query, carrier) = (&self.query, &self.carrier);
        let reread = Reread::new(&catching.changed, &catching.known, true, exact);
        let mut rows = BTreeMap::new();
        catching.state.record(&query.shape, query.retired, record, Some(&reread), &mut |row, _| {
            let judged = query.judge(row)?;
            if judged.kept || judged.counts.is_some() {
                let written = if judged.kept { carrier.row(query, row)? } else { Vec::new() };
                rows.insert(carrier.key(&query.shape, row)?, (judged, written));
            }
            Ok(())
        })?;
        let lost = reread.lost();
        let (met, wanted) = reread.done();
        // Once one record is not to be known, no other has to be read.
        let wanted = if lost { BTreeSet::new() } else { wanted };
        Ok(Earlier { rows: (!lost && wanted.is_empty()).then_some(rows), met, wanted })
    }

    /// The keys of the rows a record had at the position or since, where some may have gone.
    fn went(&self, catching: &mut Catching, record: (&str, &str)) -> Result<Vec<Vec<u8>>, Lost> {
        let (shape, carrier) = (&self.query.shape, &self.carrier);
        if !catching.state.rows_went(shape, record, &catching.changed, &catching.known) {
            return Ok(Vec::new());
        }
        if shape.plan.as_ref().is_some_and(|plan| plan.is_root()) {
            return Ok(vec![carrier.key_of(&[record.0, record.1])]);
        }
        loop {
            let mut keys = Vec::new();
            let known = (&catching.changed, &catching.known);
            let wanted = catching.state.passed(shape, record, known, &mut |row| {
                keys.push(carrier.key(shape, row)?);
                Ok(())
            })?;
            match wanted {
                Some(wanted) if wanted.is_empty() => return Ok(keys),
                Some(wanted) => catching.known.read(&catching.state, &catching.changed, wanted)?,
                None => return Err(Lost::Again(format!("{}'s log no longer says which rows went from {}", record.0, record.1))),
            }
        }
    }

    /// Ends what a wake found: the rows gone, then the summary's changes, then the new position.
    fn caught(&mut self, catching: Catching) -> Result<(), Lost> {
        let Catching { state, through, sequence, before, gone, told, recount, .. } = catching;
        if let (true, Some(tally)) = (recount, &mut self.tally) {
            *tally = Tally::new(&self.query);
            state.visit(&self.query.shape, self.query.retired, From::Start, &mut |_, row| {
                if let Some(counts) = self.query.judge(row)?.counts {
                    tally.count(&counts, Weigh::In);
                }
                Ok(true)
            })?;
        }
        self.held = Held::Positions(through);
        self.finish(sequence, before.as_ref(), gone, told)
    }

    /// Tells the rows gone and the summary's changes, once `held` is where that brings the client.
    fn finish(&mut self, sequence: u64, before: Option<&Summary>, gone: Vec<Vec<u8>>, mut told: bool) -> Result<(), Lost> {
        self.sequence = sequence;
        for key in gone {
            told = true;
            self.pending.push_back(self.carrier.delete(&key, sequence)?);
        }
        if let (Some(before), Some(tally)) = (before, &self.tally) {
            for message in self.query.summary_changes(before, &tally.summary(), sequence) {
                told = true;
                self.say(&message);
            }
        }
        let behind = matches!(self.held, Held::Log { behind: true, .. });
        let due = Instant::now() >= self.due && !matches!(self.held, Held::Digests(_));
        if !behind && (!told || due || self.returning) {
            self.arrive();
        }
        Ok(())
    }

    /// Tells what became of the records a resource kind's logs name since the position.
    async fn named(&mut self) -> Result<(), Lost> {
        let Held::Named(at, _) = &self.held else { return Ok(()) };
        // Read before what changed, so the position counts nothing the changes leave out.
        let (sequence, incarnation) = self.source.position().await?;
        let (changes, through) = match self.source.changed_since(at).await? {
            Logged::Expired(reason) => return Err(Lost::Again(reason)),
            Logged::Changed { changes, through } => (changes, through),
        };
        let names: BTreeSet<String> = changes.into_iter().map(|change| change.name).collect();
        let documents = match names.is_empty() {
            true => Vec::new(),
            false => self.source.documents(&self.query, Some(names.iter().cloned().collect())).await?,
        };
        let reading = Reading { rows: Rows::Documents(documents, self.source.subject()), sequence, incarnation };
        self.same_source(&reading)?;
        let before = self.tally.as_ref().map(Tally::summary);
        let (query, carrier) = (&self.query, &self.carrier);
        let Held::Named(at, held) = &mut self.held else { return Ok(()) };
        *at = through;
        if names.is_empty() && sequence == self.sequence && !self.returning {
            return Ok(());
        }
        let mut gone: BTreeSet<Vec<u8>> = names.iter().map(|name| carrier.key_of(&[name])).collect();
        if let Some(tally) = &mut self.tally {
            // What a row counted for says whether the client was sent it.
            gone.retain(|key| {
                let was = held.remove(key.as_slice());
                let counted = was.is_some_and(|counts| {
                    tally.count(&counts, Weigh::Out);
                    counts.all
                });
                // One that comes back may hold a row that no longer counts.
                counted || self.returning
            });
        }
        let mut told = false;
        reading.visit(query, From::Start, &mut |_, row| {
            let judged = query.judge(row)?;
            let key = carrier.key(&query.shape, row)?;
            if judged.kept {
                told = true;
                gone.remove(&key);
                self.pending.push_back(carrier.upsert(&key, &carrier.row(query, row)?, sequence)?);
            }
            if let (Some(tally), Some(counts)) = (&mut self.tally, judged.counts) {
                tally.count(&counts, Weigh::In);
                held.insert(key.into(), counts);
            }
            Ok(true)
        })?;
        self.finish(sequence, before.as_ref(), gone.into_iter().collect(), told)
    }

    fn same_source(&self, reading: &Reading) -> Result<(), Lost> {
        match self.source.incarnation(&reading.incarnation, &self.query)? == self.incarnation {
            true => Ok(()),
            false => Err(Lost::Again("source incarnation changed".into())),
        }
    }

    /// Tells how the table, computed again, differs from the rows' digests.
    async fn compare(&mut self) -> Result<(), Lost> {
        let reading = self.source.reading(&self.query).await?;
        self.same_source(&reading)?;
        if reading.sequence == self.sequence {
            return Ok(());
        }
        let Held::Digests(held) = &mut self.held else { return Ok(()) };
        let before = self.tally.as_ref().map(Tally::summary);
        let (query, carrier, sequence) = (&self.query, &self.carrier, reading.sequence);
        let mut now = BTreeMap::new();
        let mut told = false;
        reading.visit(query, From::Start, &mut |_, row| {
            let judged = query.judge(row)?;
            if judged.kept || judged.counts.is_some() {
                let key: Box<[u8]> = carrier.key(&query.shape, row)?.into();
                let written = carrier.row(query, row)?;
                let digested = Digested::of(&written, judged);
                let same = held.get(&key).is_some_and(|before| before.judged.kept && before.row == digested.row);
                if digested.judged.kept && !same {
                    told = true;
                    self.pending.push_back(carrier.upsert(&key, &written, sequence)?);
                }
                now.insert(key, digested);
            }
            Ok(true)
        })?;
        if let Some(tally) = &mut self.tally {
            held.values().filter_map(|row| row.judged.counts.as_ref()).for_each(|counts| tally.count(counts, Weigh::Out));
            now.values().filter_map(|row| row.judged.counts.as_ref()).for_each(|counts| tally.count(counts, Weigh::In));
        }
        let were = mem::take(held);
        let gone = were.into_iter().filter(|(key, row)| row.judged.kept && !now.get(key).is_some_and(|now| now.judged.kept));
        let gone = gone.map(|(key, _)| key.into_vec()).collect();
        *held = now;
        self.finish(sequence, before.as_ref(), gone, told)
    }
}
