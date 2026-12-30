//! A watch of a table: what it asked for, where in the records it has read to, and the counts its
//! summary needs. It holds no rows.
//!
//! A table of the store's records is followed by position. What was written since is read from the
//! log, each record the write concerns is looked up by its key, before the write and after it, and the
//! difference is sent. A record a row joins is a write that concerns the row. Where the log, or what the
//! store keeps of replaced records, does not reach back, the client gets `resync` and the rows again.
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
    decided::{off_runtime, Changed, From, Logged as Entry, Since, State},
    encode::{Carrier, Sent, BATCH},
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
    failures: u8,
    done: bool,
    /// When a silent subscription next sends `progress`.
    quiet: Instant,
}

/// What a wake found, while it is told.
struct Catching {
    state: State,
    changed: Changed,
    records: btree_set::IntoIter<(String, String)>,
    through: BTreeMap<String, u64>,
    sequence: u64,
    before: Option<Summary>,
    /// The rows gone, told after those that changed.
    gone: Vec<Vec<u8>>,
    told: bool,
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
    let resumed = resume.as_ref().is_some_and(|resume| resume.incarnation == incarnation && resume.sequence == sequence);
    if resume.is_some() && !resumed {
        before.push(Message::Resync { reason: "stale cursor".into() });
    }
    let after = match query.after() {
        Ok(after) => after,
        Err(reason) => {
            before.push(Message::Resync { reason });
            None
        }
    };
    let opened = off_runtime(move || -> Result<(Opening, Option<Box<Live>>), Failure> {
        let mut digests = BTreeMap::new();
        let mut counted = Tree::default();
        let placed = match &reading.rows {
            Rows::Held(state) => Some(Held::Positions(state.positions())),
            Rows::Logged(read) => Some(Held::Log { at: read.positions.clone(), behind: false }),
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
        let mut found = Found::of(&reading, &query, after, each)?;
        let tally = found.tally.take();
        let summary = tally.as_ref().map(Tally::summary);
        let live = wakes.map(|wakes| {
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
                failures: 0,
                done: false,
                quiet: Instant::now() + PROGRESS,
            })
        });
        let opening = match resumed {
            true => Opening::resumed(query, carrier, sequence, summary.as_ref())?,
            false => {
                let said = Said { incarnation: &incarnation, schema, summary: summary.as_ref(), before };
                Opening::new(query, carrier, reading, found, said)?
            }
        };
        Ok((opening, live))
    });
    let (opening, live) = opened.await??;
    Ok(Flow { opening: Some(Box::new(opening)), live })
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
                return Some((Ok(Sent { bytes, opening: false }), Some(self)));
            }
            live.pending.shrink_to_fit();
            live.reckon();
            if live.done {
                return None;
            }
            let moved = match live.catching.is_some() || matches!(live.held, Held::Log { behind: true, .. }) {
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
    static FIGURE: LazyLock<Arc<Figure>> = LazyLock::new(|| Figure::new("open tables"));
    FIGURE.claim(0, 1)
}

impl Live {
    fn reckon(&mut self) {
        let tally = self.tally.as_ref().map_or(0, HeapBytes::heap_bytes);
        self.claim.set(size_of::<Self>() + self.held.heap_bytes() + tally + self.pending.heap_bytes());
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
                self.say(&Message::Progress { sequence: self.sequence });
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
            let state = State::now(&service)?;
            let through = state.positions();
            let sequence = through.values().sum();
            match state.since(&self.query.shape, at)? {
                Since::Same => {
                    (*at, self.sequence) = (through, sequence);
                    return Ok(());
                }
                Since::Expired(reason) => return Err(Lost::Again(reason)),
                Since::Changed(records, changed) => {
                    let before = self.tally.as_ref().map(Tally::summary);
                    let records = records.into_iter();
                    self.catching =
                        Some(Box::new(Catching { state, changed, records, through, sequence, before, gone: Vec::new(), told: false }));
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
        for row in &rows {
            let row = Entry { row, shape };
            self.pending.push_back(carrier.upsert(&carrier.key(shape, &row)?, &carrier.row(query, &row)?, sequence)?);
        }
        let gone = gone.iter().map(|row| carrier.key(shape, &Entry { row, shape })).collect::<Result<Vec<_>, _>>()?;
        let same = sequence == self.sequence;
        self.held = Held::Log { at, behind };
        match same {
            true => Ok(()),
            false => self.finish(sequence, None, gone, !rows.is_empty()),
        }
    }

    /// Tells what became of the rows of one record since the position.
    fn tell(&mut self, catching: &mut Catching, home: &str, name: &str) -> Result<(), Lost> {
        let (query, carrier) = (&self.query, &self.carrier);
        let plan = query.shape.plan.as_ref().expect("a table of the store's records");
        let read = |changed| {
            let mut rows: BTreeMap<Vec<u8>, (Judged, Vec<u8>)> = BTreeMap::new();
            let known = catching.state.record(&query.shape, query.retired, (home, name), changed, &mut |row| {
                let judged = query.judge(row)?;
                if judged.kept || judged.counts.is_some() {
                    let written = if judged.kept { carrier.row(query, row)? } else { Vec::new() };
                    rows.insert(carrier.key(&query.shape, row)?, (judged, written));
                }
                Ok(())
            })?;
            Ok::<_, String>((rows, known))
        };
        let (after, _) = read(None)?;
        let (mut before, known) = read(Some(&catching.changed))?;
        if !known {
            // What the record was is no longer kept. A row that is its whole record can be told as it
            // is; what else it took part in is read again.
            if self.tally.is_some() || !plan.is_root() {
                return Err(Lost::Again(format!("{home} wrote more than is kept of what its records were")));
            }
            before.clear();
            if after.is_empty() {
                catching.gone.push(carrier.key_of(&[home, name]));
            }
        }
        if let Some(tally) = &mut self.tally {
            before.values().filter_map(|(judged, _)| judged.counts.as_ref()).for_each(|counts| tally.count(counts, Weigh::Out));
            after.values().filter_map(|(judged, _)| judged.counts.as_ref()).for_each(|counts| tally.count(counts, Weigh::In));
        }
        for (key, (judged, row)) in &after {
            let same = before.get(key).is_some_and(|(before, held)| before.kept && held == row);
            if judged.kept && !same {
                catching.told = true;
                self.pending.push_back(carrier.upsert(key, row, catching.sequence)?);
            }
        }
        for (key, (judged, _)) in before {
            if judged.kept && !after.get(&key).is_some_and(|(after, _)| after.kept) {
                catching.gone.push(key);
            }
        }
        Ok(())
    }

    /// Ends what a wake found: the rows gone, then the summary's changes, then the new position.
    fn caught(&mut self, catching: Catching) -> Result<(), Lost> {
        let Catching { through, sequence, before, gone, told, .. } = catching;
        self.finish(sequence, before.as_ref(), gone, told)?;
        self.held = Held::Positions(through);
        Ok(())
    }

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
        if !told {
            self.say(&Message::Progress { sequence });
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
        if names.is_empty() && sequence == self.sequence {
            return Ok(());
        }
        let mut gone: BTreeSet<Vec<u8>> = names.iter().map(|name| carrier.key_of(&[name])).collect();
        if let Some(tally) = &mut self.tally {
            // What a row counted for says whether the client was sent it.
            gone.retain(|key| {
                let was = held.remove(key.as_slice());
                was.is_some_and(|counts| {
                    tally.count(&counts, Weigh::Out);
                    counts.all
                })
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
