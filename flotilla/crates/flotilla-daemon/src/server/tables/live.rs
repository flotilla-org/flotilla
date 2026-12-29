//! A watch of a table: what it asked for, where in the records it has read to, and the counts its
//! summary needs. It holds no rows.
//!
//! A table of the store's records is followed by position. What was written since is read from the
//! log, each record the write concerns is looked up by its key, before the write and after it, and the
//! difference is sent. A record a row joins is a write that concerns the row. Where the log, or what the
//! store keeps of replaced records, does not reach back, the client gets `resync` and the rows again.
//!
//! A table whose changes name no record is computed again at each change by its owner, and its watch
//! holds each row's key and digest to say what differs ([`Held::Digests`]).
use super::{
    decided::{off_runtime, Changed, Since, State},
    encode::{Carrier, Sent, BATCH},
    read::{Found, Judged, Opening, Reading, Rows, Said},
    row::{Cells, Contribution},
    Failure, Query, Resume, Summary, TableSource, Tally, Weigh, PROGRESS,
};
use flotilla_protocol::table::Message;
use flotilla_resources::engine_records::{LogPosition, Since as Logged};
use futures::{stream::BoxStream, StreamExt};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{btree_set, BTreeMap, BTreeSet, VecDeque},
    mem,
    time::Duration,
};
use tokio::time::Instant;

/// Records whose changes one step reads before it hands on what it made of them.
const STEP: usize = 256;

/// What a watch keeps to tell what changed.
enum Held {
    /// Its position in each home's log.
    Positions(BTreeMap<String, u64>),
    /// Each row by its key as written, for a table whose changes name no record; and, for a resource
    /// kind's, whose changes do, its position in the logs.
    Digests(BTreeMap<Box<[u8]>, Digested>, Option<LogPosition>),
}

/// A row a client may hold, without the row.
#[derive(PartialEq, Eq)]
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

impl<E: Into<Failure>> From<E> for Lost {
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
        let positions = match &reading.rows {
            Rows::Held(state) => Some(state.positions()),
            _ => None,
        };
        let mut digest = |row: &dyn Cells, judged: Judged| {
            if judged.kept || judged.counts.is_some() {
                digests.insert(carrier.key(&query.shape, row)?.into(), Digested::of(&carrier.row(&query, row)?, judged));
            }
            Ok(())
        };
        let each: Option<&mut dyn FnMut(&dyn Cells, Judged) -> Result<(), String>> = match query.watch && positions.is_none() {
            true => Some(&mut digest),
            false => None,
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
                held: positions.map_or_else(|| Held::Digests(digests, log), Held::Positions),
                tally,
                wakes,
                pending: VecDeque::new(),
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
                live.quiet = Instant::now() + PROGRESS;
                return Some((Ok(Sent { bytes, opening: false }), Some(self)));
            }
            live.pending.shrink_to_fit();
            if live.done {
                return None;
            }
            let moved = match live.catching.is_some() {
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
                Ok(()) => self.live.as_mut().expect("the watch").failures = 0,
                // Boxed: a watch that reads again is the exception, and its future is long.
                Err(lost) => Box::pin(self.again(lost)).await,
            }
        }
    }

    /// Reads from the start again, saying why; a third failure in a row ends the watch.
    async fn again(&mut self, lost: Lost) {
        let live = self.live.as_mut().expect("the watch");
        (live.catching, live.pending) = (None, VecDeque::new());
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
            start(source, schema, query, carrier, None, vec![Message::Resync { reason: reason.clone() }]).await
        };
        match fresh.await {
            Ok(Flow { opening, live: fresh }) => {
                let failures = live.failures;
                (self.opening, self.live) = (opening, fresh);
                self.live.as_mut().expect("a watch follows its answer").failures = failures;
            }
            Err(error) => {
                live.say(&Message::Resync { reason });
                live.say(&Message::Resync { reason: error.to_string() });
                live.done = true;
            }
        }
    }
}

impl Live {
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
                self.pass_over().await;
                self.say(&Message::Progress { sequence: self.sequence });
                None
            }
        }
    }

    /// Moves the position past what other kinds wrote, so the log can drop it without this watch
    /// starting again. A failure leaves it where it was.
    async fn pass_over(&mut self) {
        let (Some(service), Held::Positions(at)) = (self.source.service(), &mut self.held) else { return };
        let (shape, from) = (self.query.shape.clone(), mem::take(at));
        let passed = off_runtime(move || (State::unmoved(&service, &shape, &from), from)).await;
        if let Ok((moved, from)) = passed {
            *at = moved.ok().flatten().unwrap_or(from);
            self.sequence = at.values().sum();
        }
    }

    /// Reads what changed, or goes on with what a wake found, into the messages to send.
    async fn follow(self: Box<Self>) -> (Box<Self>, Result<(), Lost>) {
        let mut live = self;
        if let Held::Positions(_) = live.held {
            let stepped = tokio::task::spawn_blocking(move || {
                let told = super::decided::within_routes(|| live.step());
                (live, told)
            });
            // A step holds the watch: one that panicked takes this task with it, as it would in place.
            return stepped.await.unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()));
        }
        // Boxed, as only a table whose changes name no record compares.
        let told = Box::pin(live.compare()).await;
        (live, told)
    }

    /// Tells some of what the store's log says changed. Blocking.
    fn step(&mut self) -> Result<(), Lost> {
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

    /// Tells how the table differs from the rows' digests: of a resource kind, those of the records its
    /// logs name; of any other, all of them.
    async fn compare(&mut self) -> Result<(), Lost> {
        let named = match &self.held {
            Held::Digests(_, Some(at)) => {
                // Read before what changed, so the position counts nothing the changes leave out.
                let (sequence, incarnation) = self.source.position().await?;
                match self.source.changed_since(at).await? {
                    Logged::Expired(reason) => return Err(Lost::Again(reason)),
                    Logged::Changed { changes, through } => {
                        let names: BTreeSet<String> = changes.into_iter().map(|change| change.name).collect();
                        let documents = match names.is_empty() {
                            true => Vec::new(),
                            false => self.source.documents(&self.query, Some(names.iter().cloned().collect())).await?,
                        };
                        let rows = Rows::Documents(documents, self.source.subject());
                        Some((names, through, Reading { rows, sequence, incarnation }))
                    }
                }
            }
            _ => None,
        };
        let (names, reading) = match named {
            Some((names, through, reading)) => {
                let Held::Digests(_, log) = &mut self.held else { return Ok(()) };
                *log = Some(through);
                (Some(names), reading)
            }
            None => (None, self.source.reading(&self.query).await?),
        };
        let incarnation = self.source.incarnation(&reading.incarnation, &self.query)?;
        if incarnation != self.incarnation {
            return Err(Lost::Again("source incarnation changed".into()));
        }
        if reading.sequence == self.sequence && names.as_ref().is_none_or(BTreeSet::is_empty) {
            return Ok(());
        }
        let Held::Digests(held, _) = &mut self.held else { return Ok(()) };
        let before = self.tally.as_ref().map(Tally::summary);
        let (query, carrier, sequence) = (&self.query, &self.carrier, reading.sequence);
        let mut now = BTreeMap::new();
        let mut changed: BTreeMap<Box<[u8]>, Vec<u8>> = BTreeMap::new();
        reading.visit(query, super::decided::From::Start, &mut |_, row| {
            let judged = query.judge(row)?;
            if judged.kept || judged.counts.is_some() {
                let key: Box<[u8]> = carrier.key(&query.shape, row)?.into();
                let written = carrier.row(query, row)?;
                let digested = Digested::of(&written, judged);
                let same = held.get(&key).is_some_and(|before| before.judged.kept && before.row == digested.row);
                if digested.judged.kept && !same {
                    changed.insert(key.clone(), written);
                }
                now.insert(key, digested);
            }
            Ok(true)
        })?;
        // The rows looked at: of the records named, or all of them.
        let mut were = BTreeMap::new();
        match &names {
            Some(names) => {
                were.extend(names.iter().map(|name| Box::from(carrier.key_of(&[name]))).filter_map(|key| held.remove_entry(&key)));
            }
            None => mem::swap(&mut were, held),
        }
        if let Some(tally) = &mut self.tally {
            let counts = |rows: &BTreeMap<Box<[u8]>, Digested>| -> Vec<Contribution> {
                rows.values().filter_map(|row| row.judged.counts.clone()).collect()
            };
            counts(&were).iter().for_each(|counts| tally.count(counts, Weigh::Out));
            counts(&now).iter().for_each(|counts| tally.count(counts, Weigh::In));
        }
        let told = !changed.is_empty();
        for (key, row) in &changed {
            self.pending.push_back(carrier.upsert(key, row, sequence)?);
        }
        let gone = were.into_iter().filter(|(key, row)| row.judged.kept && !now.get(key).is_some_and(|now| now.judged.kept));
        let gone = gone.map(|(key, _)| key.into_vec()).collect();
        held.append(&mut now);
        self.finish(sequence, before.as_ref(), gone, told)
    }
}
