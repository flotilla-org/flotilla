//! In-memory host and byte transport. Policy mutation models host authority;
//! none of these controls is available to a publisher through [`Tender`].

use std::{
    collections::{BTreeMap, BTreeSet},
    io as std_io,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use tokio::time::Instant;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::{
    io,
    sync::{mpsc, watch},
    task::JoinHandle,
};

use crate::{
    Availability, Binding, BindingState, ByteStream, Error, Fingerprint, Grant, Incoming, Label, Lease, Publication, PublicationId,
    PublishRequest, Published, Route, Scope, Session, Tender, UnavailableReason, Unnamed, Watch,
    protection::Carried,
    runtime::{Clock, ClockReading, Store},
};

/// How long, in ticks of the authority's `Clock` (milliseconds for the
/// runtime clocks), the authority keeps a withdrawn publication before
/// forgetting it: long enough for followers to see the withdrawal, and for a
/// vessel moving host to publish it again.
pub const WITHDRAWN_RETENTION: u64 = 60_000;

#[derive(Clone)]
pub struct MemoryTender {
    inner: Arc<Mutex<State>>,
}

struct Record {
    publication: Publication,
    requested_audience: Option<BTreeSet<Fingerprint>>,
    expires_at: u64,
    withdrawn_at: Option<u64>,
    sender: Option<mpsc::UnboundedSender<Incoming>>,
    streams: Vec<OpenStream>,
}

struct OpenStream {
    caller: Fingerprint,
    task: JoinHandle<()>,
}

/// A stream that outlived its generation: expiry let it run to close, and a
/// republish left it on the route it opened on.
struct Lingering {
    id: PublicationId,
    publisher: Fingerprint,
    stream: OpenStream,
}

struct State {
    host: Fingerprint,
    now: u64,
    grants: BTreeMap<(Fingerprint, Scope), Grant>,
    browse: BTreeSet<Fingerprint>,
    connect: BTreeSet<Fingerprint>,
    intermediaries: BTreeSet<Fingerprint>,
    trusted_group: BTreeSet<Fingerprint>,
    records: BTreeMap<PublicationId, Record>,
    /// The highest generation issued. Every publication takes the next, so a
    /// forgotten identity published again never matches an earlier lease.
    generation: u64,
    lingering: Vec<Lingering>,
    /// Callers that have bound each identity, so losing admission reads as
    /// Revoked rather than as an identity that never existed.
    bound: BTreeSet<(Fingerprint, PublicationId)>,
    runtime: Option<Hosting>,
    failed: bool,
    watchers: Vec<(Fingerprint, mpsc::UnboundedSender<Vec<Publication>>)>,
    /// Which leases are live, as last told to lease holders.
    leases: Vec<(PublicationId, u64, Fingerprint)>,
    /// Told whenever the live leases change, so a lease holder wakes when its lease ends.
    lease_changes: watch::Sender<()>,
    /// Told whenever watchers are, so a follower of the whole authority
    /// reads it again.
    changes: watch::Sender<()>,
}

impl MemoryTender {
    /// Ephemeral authority with explicit manual ticks. Deployed hosts should use
    /// [`Self::hosted`] so inactivity cannot prevent grant expiry.
    pub fn new(host: Fingerprint) -> Self {
        Self {
            inner: Arc::new(Mutex::new(State {
                host,
                now: 0,
                grants: BTreeMap::new(),
                browse: BTreeSet::new(),
                connect: BTreeSet::new(),
                intermediaries: BTreeSet::new(),
                trusted_group: BTreeSet::new(),
                records: BTreeMap::new(),
                generation: 0,
                lingering: Vec::new(),
                bound: BTreeSet::new(),
                runtime: None,
                failed: false,
                watchers: Vec::new(),
                leases: Vec::new(),
                lease_changes: watch::channel(()).0,
                changes: watch::channel(()).0,
            })),
        }
    }

    /// Restore durable authority, never routes. Clock epoch changes or regression
    /// expire prior grants rather than extending their lifetime. Saves fail closed.
    pub fn hosted(host: Fingerprint, clock: Arc<dyn Clock>, store: Arc<dyn Store>) -> std_io::Result<Self> {
        let authority = Self::new(host.clone());
        let reading = clock.read()?;
        {
            let mut state = authority.inner.lock().expect("state lock");
            if let Some(bytes) = store.load()? {
                let stored = Stored::decode(&bytes)?;
                if stored.host != host {
                    return Err(std_io::Error::other("Tender store belongs to a different host identity"));
                }
                let invalid_clock =
                    !stored.clock.reaches(&reading) || (stored.marks && !mark_reaches(store.as_ref(), &stored.clock, &reading));
                state.grants = stored
                    .grants
                    .into_iter()
                    .map(|mut grant| {
                        if invalid_clock {
                            grant.expires_at = 0;
                        }
                        ((grant.grantee.clone(), grant.scope.clone()), grant)
                    })
                    .collect();
                state.browse = stored.browse;
                state.connect = stored.connect;
                state.intermediaries = stored.intermediaries;
                state.trusted_group = stored.trusted_group;
                state.generation = stored.generation;
                state.records = stored
                    .records
                    .into_iter()
                    .map(|mut record| {
                        if invalid_clock {
                            record.expires_at = 0;
                        }
                        if record.publication.availability == Availability::Available {
                            record.publication.availability = Availability::Unavailable;
                        }
                        // A withdrawal from another clock epoch is long past.
                        let withdrawn_at = (record.publication.availability == Availability::Withdrawn)
                            .then(|| if invalid_clock { 0 } else { record.withdrawn_at.unwrap_or(reading.tick) });
                        (
                            record.publication.id.clone(),
                            Record {
                                publication: record.publication,
                                requested_audience: record.requested_audience,
                                expires_at: record.expires_at,
                                withdrawn_at,
                                sender: None,
                                streams: Vec::new(),
                            },
                        )
                    })
                    .collect();
            }
            state.now = reading.tick;
            state.runtime = Some(Hosting { clock, store, epoch: reading.epoch });
            state.expire();
            state.persist().map_err(std_io::Error::other)?;
        }
        Ok(authority)
    }

    fn state(&self) -> Result<MutexGuard<'_, State>, Error> {
        let mut state = self.inner.lock().expect("state lock");
        if state.failed {
            return Err(Error::Storage);
        }
        if let Some(runtime) = &state.runtime {
            let reading = match runtime.clock.read() {
                Ok(reading) => reading,
                Err(error) => {
                    tracing::warn!(%error, "Tender hosting clock failed; refusing work");
                    state.fail();
                    state.send_snapshots();
                    return Err(Error::Storage);
                }
            };
            let invalid = reading.epoch != runtime.epoch || reading.tick < state.now;
            if invalid {
                for grant in state.grants.values_mut() {
                    grant.expires_at = 0;
                }
                for record in state.records.values_mut() {
                    record.expires_at = 0;
                }
            }
            let ticked = reading.tick != state.now;
            state.now = state.now.max(reading.tick);
            // Most calls only find that time passed: they save nothing and tell nobody.
            if state.expire() || invalid {
                state.notify()?;
            } else if ticked {
                state.mark()?;
            }
        }
        Ok(state)
    }

    /// Admission to be forwarded through this instance: the authenticated
    /// caller needs connect authority, as for any stream it opens here.
    pub(crate) fn check_forward(&self, session: &Session) -> Result<(), Error> {
        let state = self.state()?;
        state.authenticate(session)?;
        if !state.connect.contains(&session.caller) {
            return Err(Error::Denied);
        }
        Ok(())
    }

    /// Admission for an instance that delivers a relayed caller here. Only a
    /// directly authenticated, trusted intermediary may stand in the path.
    pub(crate) fn check_intermediary(&self, session: &Session) -> Result<(), Error> {
        let state = self.state()?;
        state.authenticate(session)?;
        if session.via.is_some() || !state.intermediaries.contains(&session.caller) {
            return Err(Error::UntrustedIntermediary);
        }
        Ok(())
    }

    /// Changes whenever a lease ends or begins, but not as time passes; pair it with
    /// [`Self::until_expiry`] for the expiry deadline.
    pub(crate) fn lease_changes(&self) -> watch::Receiver<()> {
        self.inner.lock().expect("state lock").lease_changes.subscribe()
    }

    /// Changes whenever any publication may have, as watchers are told:
    /// read [`Self::publications`] again.
    pub(crate) fn changes(&self) -> watch::Receiver<()> {
        self.inner.lock().expect("state lock").changes.subscribe()
    }

    /// When `lease` expires on the hosting clock. Without a lease, the next
    /// time the authority's state changes with time alone: the earliest
    /// publication not yet withdrawn reaching its expiry, or a withdrawn one
    /// reaching the end of [`WITHDRAWN_RETENTION`]. Reading the state then
    /// retires or forgets it and tells its watchers. `None` for a manually ticked
    /// authority, whose ticks tell lease holders themselves, or when no such
    /// deadline remains.
    ///
    /// The deadline is always in the future, so a loop waking at it cannot
    /// spin: the state read here has already retired or forgotten everything
    /// due by now. A caller re-reads it after each wake, so one that lands a
    /// little late only acts a little late.
    pub(crate) fn until_expiry(&self, lease: Option<&Lease>) -> Option<Instant> {
        let state = self.state().ok()?;
        state.runtime.as_ref()?;
        state
            .records
            .values()
            .filter_map(|record| match lease {
                Some(lease) => (record.publication.id == lease.id && record.publication.availability == Availability::Available)
                    .then_some(record.expires_at),
                None => match record.withdrawn_at {
                    Some(withdrawn) => withdrawn.checked_add(WITHDRAWN_RETENTION),
                    None => Some(record.expires_at),
                },
            })
            .min()
            // The host's own publications never expire: past Instant's range is no deadline.
            .and_then(|deadline| Instant::now().checked_add(Duration::from_millis(deadline.saturating_sub(state.now))))
    }

    pub(crate) fn lease_active(&self, lease: &Lease) -> bool {
        self.state().ok().is_some_and(|state| {
            state.records.get(&lease.id).is_some_and(|record| {
                record.publication.publisher == lease.publisher
                    && record.publication.generation == lease.generation
                    && record.publication.availability == Availability::Available
            })
        })
    }

    /// Claim an identity without a route yet: the publication is recorded
    /// unavailable, as one whose publisher has dropped, and publishing it
    /// once the endpoint answers takes the next generation. `unnamed` says why
    /// it is refused though its endpoint answers.
    pub fn reserve(&self, session: &Session, request: PublishRequest, unnamed: Option<Unnamed>) -> Result<Lease, Error> {
        let mut state = self.state()?;
        let lease = state.claim(session, request, None)?;
        state.records.get_mut(&lease.id).expect("claimed").publication.unnamed = unnamed;
        state.notify()?;
        Ok(lease)
    }

    /// Replace the audience the publisher holding `lease` asked for, within
    /// its ceiling as ever. The publication keeps its generation, its route
    /// and the streams of callers still admitted; those of the others close.
    pub fn set_audience(&self, session: &Session, lease: &Lease, audience: BTreeSet<Fingerprint>) -> Result<(), Error> {
        let mut state = self.state()?;
        state.check_lease(session, lease)?;
        state.records.get_mut(&lease.id).expect("validated lease").requested_audience = Some(audience);
        state.reaudience();
        let admitted = state.records[&lease.id].publication.audience.clone();
        state.close_lingering(|lingering| {
            lingering.id == lease.id && lingering.publisher == lease.publisher && !admitted.contains(&lingering.stream.caller)
        });
        state.notify()
    }

    /// `connect` for a stream that `carried` brought here, which its publisher is told.
    pub(crate) async fn connect_over(&self, session: &Session, id: &PublicationId, carried: Option<Carried>) -> Result<ByteStream, Error> {
        let mut state = self.state()?;
        let record = state.record_for_connect(session, id)?;
        let sender = record.sender.as_ref().ok_or(Error::Unavailable)?;
        // Two bounded channels and a cancellable relay model per-stream flow
        // control without embedding a control frame in either raw pipe.
        let (client, mut relay_client) = io::duplex(64);
        let (service, mut relay_service) = io::duplex(64);
        let incoming = Incoming { caller: session.caller.clone(), via: session.via.clone(), carried, stream: Box::new(service) };
        sender.send(incoming).map_err(|_| Error::Unavailable)?;
        record.streams.retain(|stream| !stream.task.is_finished());
        let task = tokio::spawn(async move {
            let _ = io::copy_bidirectional(&mut relay_client, &mut relay_service).await;
        });
        record.streams.push(OpenStream { caller: session.caller.clone(), task });
        Ok(Box::new(client))
    }

    pub fn host(&self) -> Fingerprint {
        self.inner.lock().expect("state lock").host.clone()
    }

    pub fn grant(&self, grant: Grant) -> Result<(), Error> {
        let mut state = self.state()?;
        state.grants.insert((grant.grantee.clone(), grant.scope.clone()), grant);
        state.reaudience();
        state.notify()
    }

    /// The instances acting for this host's person. A publication that names
    /// no audience gets this group, and the host's own publications cannot
    /// reach beyond it.
    pub fn set_trusted_group(&self, group: BTreeSet<Fingerprint>) -> Result<(), Error> {
        let mut state = self.state()?;
        state.trusted_group = group;
        state.reaudience();
        state.notify()
    }

    pub fn trusted_group(&self) -> BTreeSet<Fingerprint> {
        self.inner.lock().expect("state lock").trusted_group.clone()
    }

    pub fn allow_browse(&self, caller: Fingerprint) -> Result<(), Error> {
        let mut state = self.state()?;
        state.browse.insert(caller);
        state.notify()
    }
    pub fn allow_connect(&self, caller: Fingerprint) -> Result<(), Error> {
        let mut state = self.state()?;
        state.connect.insert(caller);
        state.notify()
    }
    /// Replace who may browse and connect, closing the streams of anyone dropped.
    pub fn set_access(&self, callers: BTreeSet<Fingerprint>) -> Result<(), Error> {
        let mut state = self.state()?;
        for record in state.records.values_mut() {
            close_streams_of(record, |stream| !callers.contains(&stream.caller));
        }
        state.browse = callers.clone();
        state.connect = callers;
        state.notify()
    }

    pub fn grants(&self) -> Vec<Grant> {
        self.inner.lock().expect("state lock").grants.values().cloned().collect()
    }

    /// Every record, whatever its audience: the host's own view.
    pub fn publications(&self) -> Vec<Publication> {
        self.inner.lock().expect("state lock").records.values().map(|record| record.publication.clone()).collect()
    }

    pub fn trust_intermediary(&self, relay: Fingerprint) -> Result<(), Error> {
        let mut state = self.state()?;
        state.intermediaries.insert(relay);
        state.notify()
    }

    /// Replace the relays trusted to deliver callers. A relayed stream
    /// already open keeps running: a relay is checked as each stream opens.
    pub fn set_intermediaries(&self, relays: BTreeSet<Fingerprint>) -> Result<(), Error> {
        let mut state = self.state()?;
        state.intermediaries = relays;
        state.notify()
    }

    /// Revocation stops new connections and forcibly closes established streams.
    pub fn revoke(&self, grantee: &Fingerprint, scope: &Scope) -> Result<(), Error> {
        let mut state = self.state()?;
        state.grants.remove(&(grantee.clone(), scope.clone()));
        state.close_lingering(|lingering| &lingering.publisher == grantee && &lingering.id.scope == scope);
        let now = state.now;
        for record in state.records.values_mut() {
            if &record.publication.publisher == grantee && &record.publication.id.scope == scope {
                retire(record, true, now);
            }
        }
        state.notify()
    }

    /// Expiry retires the identity, but established streams run to close.
    pub fn advance_to(&self, now: u64) -> Result<(), Error> {
        let mut state = self.state()?;
        state.now = state.now.max(now);
        state.expire();
        state.notify()
    }

    /// Persist metadata, never routes or live publisher claims.
    pub fn restart(&self) -> Result<(), Error> {
        let mut state = self.state()?;
        state.close_lingering(|_| true);
        for record in state.records.values_mut() {
            abort_streams(record);
            if record.publication.availability == Availability::Available {
                record.publication.availability = Availability::Unavailable;
                record.sender = None;
            }
        }
        state.notify()
    }
}

fn endpoint(host: &Fingerprint, caller: &Fingerprint, id: &PublicationId) -> String {
    format!("memory:{}/{}/{id}", host.0, caller.0)
}

fn abort_streams(record: &mut Record) {
    for stream in record.streams.drain(..) {
        stream.task.abort();
    }
}

fn close_streams_of(record: &mut Record, closes: impl Fn(&OpenStream) -> bool) {
    for stream in &record.streams {
        if closes(stream) {
            stream.task.abort();
        }
    }
    record.streams.retain(|stream| !stream.task.is_finished());
}

fn retire(record: &mut Record, abort: bool, now: u64) {
    if abort {
        abort_streams(record);
    }
    if record.publication.availability != Availability::Withdrawn {
        record.publication.availability = Availability::Withdrawn;
        record.publication.unnamed = None;
        record.withdrawn_at = Some(now);
        record.sender = None;
    }
}

/// Whether the clock mark of `store` shows that the clock has not gone back between the record
/// saved at `saved` and `reading`. Every save is marked first, so a sound mark is never behind it:
/// one lost, unreadable, of another epoch or behind says nothing of the ticks sampled since.
fn mark_reaches(store: &dyn Store, saved: &ClockReading, reading: &ClockReading) -> bool {
    let found = match store.marked() {
        Ok(Some(mark)) if saved.reaches(&mark) && mark.reaches(reading) => return true,
        Ok(mark) => format!("saved at {saved:?}, marked at {mark:?}, read as {reading:?}"),
        Err(error) => error.to_string(),
    };
    tracing::warn!(clock = %found, "Tender cannot tell that its clock did not go back; expiring prior grants");
    false
}

struct Hosting {
    clock: Arc<dyn Clock>,
    store: Arc<dyn Store>,
    epoch: String,
}

// Version 2 keys publications by scope and name. Future generations must
// decode both this and version 1, as `tests/fixtures/authority-v1.json` and
// `authority-v2.json` pin; wire records remain independent of storage versioning.
#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    host: Fingerprint,
    clock: ClockReading,
    grants: Vec<Grant>,
    browse: BTreeSet<Fingerprint>,
    connect: BTreeSet<Fingerprint>,
    intermediaries: BTreeSet<Fingerprint>,
    trusted_group: BTreeSet<Fingerprint>,
    records: Vec<StoredRecord>,
    /// At least every record's generation once decoded.
    #[serde(default)]
    generation: u64,
    /// Whether the build that saved this marks each tick it samples ([`Store::mark`]). One before
    /// that saved at each instead, and leaves this out: its own clock is the latest it sampled.
    #[serde(default)]
    marks: bool,
}
#[derive(Serialize, Deserialize)]
struct StoredRecord {
    publication: Publication,
    requested_audience: Option<BTreeSet<Fingerprint>>,
    expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    withdrawn_at: Option<u64>,
}

/// Version 1 assigned numeric identities and allowed several to share a
/// scope and name. Each name keeps its latest record, at the highest
/// generation any of them reached, so no generation is ever reissued.
/// Replacement assignments are dropped: a grant for the scope now admits a
/// takeover.
#[derive(Deserialize)]
struct StoredV1 {
    host: Fingerprint,
    clock: ClockReading,
    next_id: u64,
    grants: Vec<Grant>,
    browse: BTreeSet<Fingerprint>,
    connect: BTreeSet<Fingerprint>,
    intermediaries: BTreeSet<Fingerprint>,
    records: Vec<StoredRecordV1>,
}
#[derive(Deserialize)]
struct StoredRecordV1 {
    publication: PublicationV1,
    requested_audience: BTreeSet<Fingerprint>,
    expires_at: u64,
}
#[derive(Deserialize)]
struct PublicationV1 {
    id: u64,
    namespace: Scope,
    name: String,
    publisher: Fingerprint,
    audience: BTreeSet<Fingerprint>,
    generation: u64,
    availability: Availability,
}

impl Stored {
    fn decode(bytes: &[u8]) -> std_io::Result<Self> {
        #[derive(Deserialize)]
        struct Version {
            version: u32,
        }
        let invalid = |message: &str| std_io::Error::other(message.to_owned());
        let mut stored = match serde_json::from_slice::<Version>(bytes).map_err(std_io::Error::other)?.version {
            1 => Self::from_v1(serde_json::from_slice(bytes).map_err(std_io::Error::other)?)?,
            2 => serde_json::from_slice::<Self>(bytes).map_err(std_io::Error::other)?,
            _ => return Err(invalid("unsupported Tender store version")),
        };
        if stored.records.iter().any(|record| record.publication.generation == 0)
            || stored.records.iter().map(|record| &record.publication.id).collect::<BTreeSet<_>>().len() != stored.records.len()
        {
            return Err(invalid("invalid Tender publication identities"));
        }
        let highest = stored.records.iter().map(|record| record.publication.generation).max().unwrap_or(0);
        stored.generation = stored.generation.max(highest);
        Ok(stored)
    }

    fn from_v1(stored: StoredV1) -> std_io::Result<Self> {
        if stored.next_id == 0
            || stored
                .records
                .iter()
                .any(|record| record.publication.id == 0 || record.publication.id >= stored.next_id || record.publication.generation == 0)
            || stored.records.iter().map(|record| record.publication.id).collect::<BTreeSet<_>>().len() != stored.records.len()
        {
            return Err(std_io::Error::other("invalid Tender identity counters"));
        }
        let mut records = stored.records;
        records.sort_by_key(|record| record.publication.id);
        let mut by_identity: BTreeMap<PublicationId, StoredRecord> = BTreeMap::new();
        for record in records {
            let old = record.publication;
            let id = PublicationId { scope: old.namespace, name: old.name };
            let generation = by_identity.get(&id).map_or(old.generation, |prior| prior.publication.generation.max(old.generation));
            let publication = Publication {
                id: id.clone(),
                label: Label::default(),
                display: String::new(),
                publisher: old.publisher,
                audience: old.audience,
                generation,
                availability: old.availability,
                unnamed: None,
            };
            by_identity.insert(
                id,
                StoredRecord {
                    publication,
                    requested_audience: Some(record.requested_audience),
                    expires_at: record.expires_at,
                    withdrawn_at: None,
                },
            );
        }
        Ok(Self {
            version: 2,
            host: stored.host,
            clock: stored.clock,
            grants: stored.grants,
            browse: stored.browse,
            connect: stored.connect,
            intermediaries: stored.intermediaries,
            trusted_group: BTreeSet::new(),
            records: by_identity.into_values().collect(),
            generation: 0,
            marks: false,
        })
    }
}

impl State {
    fn fail(&mut self) {
        self.failed = true;
        self.close_lingering(|_| true);
        for record in self.records.values_mut() {
            retire(record, true, self.now);
        }
    }

    fn close_lingering(&mut self, closes: impl Fn(&Lingering) -> bool) {
        for lingering in &self.lingering {
            if closes(lingering) {
                lingering.stream.task.abort();
            }
        }
        self.lingering.retain(|lingering| !lingering.stream.task.is_finished());
    }

    /// Retire expired publications, and forget those withdrawn for longer
    /// than [`WITHDRAWN_RETENTION`]. Their streams run on to close. Whether
    /// there were any.
    fn expire(&mut self) -> bool {
        let now = self.now;
        let mut changed = false;
        for record in self.records.values_mut() {
            if record.expires_at <= now && record.publication.availability != Availability::Withdrawn {
                retire(record, false, now);
                changed = true;
            }
        }
        let forgotten: Vec<_> = self
            .records
            .iter()
            .filter(|(_, record)| {
                record.withdrawn_at.and_then(|withdrawn| withdrawn.checked_add(WITHDRAWN_RETENTION)).is_some_and(|until| until <= now)
            })
            .map(|(id, _)| id.clone())
            .collect();
        changed |= !forgotten.is_empty();
        for id in forgotten {
            // Forgotten entirely: a caller that had bound it reads it as one
            // that never existed, as any other caller does.
            self.bound.retain(|(_, bound)| bound != &id);
            let record = self.records.remove(&id).expect("record collected above");
            let publisher = record.publication.publisher;
            let carried = record.streams.into_iter().map(|stream| Lingering { id: id.clone(), publisher: publisher.clone(), stream });
            self.lingering.extend(carried);
        }
        self.lingering.retain(|lingering| !lingering.stream.task.is_finished());
        changed
    }

    /// Keeps the tick sampled as the latest, so a clock that went back is found out at the
    /// next start though nothing was saved at that tick. It fails closed, as a save does.
    fn mark(&mut self) -> Result<(), Error> {
        let Some(runtime) = &self.runtime else { return Ok(()) };
        let marked = runtime.store.mark(&ClockReading { epoch: runtime.epoch.clone(), tick: self.now });
        marked.map_err(|error| {
            tracing::warn!(%error, "Tender clock mark failed; refusing work");
            self.fail();
            self.send_snapshots();
            Error::Storage
        })
    }

    /// Saves the authority whole. The tick it is saved at is marked first, so a mark behind the
    /// record is one that was lost.
    fn persist(&mut self) -> Result<(), Error> {
        self.mark()?;
        let Some(runtime) = &self.runtime else {
            return Ok(());
        };
        let stored = Stored {
            version: 2,
            host: self.host.clone(),
            clock: ClockReading { epoch: runtime.epoch.clone(), tick: self.now },
            grants: self.grants.values().cloned().collect(),
            browse: self.browse.clone(),
            connect: self.connect.clone(),
            intermediaries: self.intermediaries.clone(),
            trusted_group: self.trusted_group.clone(),
            records: self
                .records
                .values()
                .map(|record| StoredRecord {
                    publication: {
                        let mut publication = record.publication.clone();
                        if publication.availability == Availability::Available {
                            publication.availability = Availability::Unavailable;
                        }
                        publication
                    },
                    requested_audience: record.requested_audience.clone(),
                    expires_at: record.expires_at,
                    withdrawn_at: record.withdrawn_at,
                })
                .collect(),
            generation: self.generation,
            marks: true,
        };
        let result = serde_json::to_vec(&stored).map_err(std_io::Error::other).and_then(|bytes| runtime.store.save(&bytes));
        if let Err(error) = result {
            tracing::warn!(%error, "Tender policy save failed; refusing work");
            self.fail();
            return Err(Error::Storage);
        }
        Ok(())
    }

    /// The host publishes under its own instance scope and vessel scopes,
    /// within its Trusted Group and without expiry; any other scope needs a
    /// grant. Only the instance it names publishes under an instance scope.
    fn ceiling(&self, publisher: &Fingerprint, scope: &Scope) -> Option<(BTreeSet<Fingerprint>, u64)> {
        if scope.owner().is_some_and(|owner| &owner != publisher) {
            return None;
        }
        if publisher == &self.host && (scope.owner().is_some() || scope.is_vessel()) {
            return Some((self.trusted_group.clone(), u64::MAX));
        }
        self.grants.get(&(publisher.clone(), scope.clone())).map(|grant| (grant.audience_ceiling.clone(), grant.expires_at))
    }

    fn audience(&self, requested: &Option<BTreeSet<Fingerprint>>, ceiling: &BTreeSet<Fingerprint>) -> BTreeSet<Fingerprint> {
        requested.as_ref().unwrap_or(&self.trusted_group).intersection(ceiling).cloned().collect()
    }

    /// Recompute every live record from its publisher's current ceiling, closing
    /// streams whose callers fall outside the narrowed audience.
    fn reaudience(&mut self) {
        let now = self.now;
        let updates: Vec<_> = self
            .records
            .iter()
            .filter(|(_, record)| record.publication.availability != Availability::Withdrawn)
            .filter_map(|(id, record)| {
                let (ceiling, expires_at) = self.ceiling(&record.publication.publisher, &id.scope)?;
                Some((id.clone(), self.audience(&record.requested_audience, &ceiling), expires_at))
            })
            .collect();
        for (id, audience, expires_at) in updates {
            let record = self.records.get_mut(&id).expect("record collected above");
            record.expires_at = expires_at;
            record.publication.audience = audience;
            let audience = record.publication.audience.clone();
            close_streams_of(record, |stream| !audience.contains(&stream.caller));
            if expires_at <= now {
                retire(record, false, now);
            }
        }
        let ceilings: Vec<_> = self.lingering.iter().map(|lingering| self.ceiling(&lingering.publisher, &lingering.id.scope)).collect();
        for (lingering, ceiling) in self.lingering.iter().zip(ceilings) {
            if !ceiling.is_some_and(|(ceiling, _)| ceiling.contains(&lingering.stream.caller)) {
                lingering.stream.task.abort();
            }
        }
        self.lingering.retain(|lingering| !lingering.stream.task.is_finished());
    }

    /// Admit `session` to publish `request` at a new generation: available
    /// with `sender` as its route, or reserved and unavailable without one.
    fn claim(
        &mut self,
        session: &Session,
        request: PublishRequest,
        sender: Option<mpsc::UnboundedSender<Incoming>>,
    ) -> Result<Lease, Error> {
        self.authenticate(session)?;
        let (ceiling, expires_at) = self.ceiling(&session.caller, &request.id.scope).ok_or(Error::Denied)?;
        if expires_at <= self.now {
            return Err(Error::GrantExpired);
        }
        let audience = self.audience(&request.audience, &ceiling);
        if self.records.get(&request.id).is_some_and(|record| record.publication.availability == Availability::Available) {
            return Err(Error::LivePublisher);
        }
        let generation = self.generation.checked_add(1).ok_or(Error::Storage)?;
        self.generation = generation;
        let availability = if sender.is_some() { Availability::Available } else { Availability::Unavailable };
        let publication = Publication {
            id: request.id.clone(),
            label: request.label,
            display: request.display,
            publisher: session.caller.clone(),
            audience,
            generation,
            availability,
            unnamed: None,
        };
        // Nothing carries into the new generation. Streams the previous one
        // still has (expiry lets them run to close) stay on their old route.
        let record =
            Record { publication, requested_audience: request.audience, expires_at, withdrawn_at: None, sender, streams: Vec::new() };
        if let Some(previous) = self.records.insert(request.id.clone(), record) {
            let publisher = previous.publication.publisher;
            let carried =
                previous.streams.into_iter().map(|stream| Lingering { id: request.id.clone(), publisher: publisher.clone(), stream });
            self.lingering.extend(carried);
            self.lingering.retain(|lingering| !lingering.stream.task.is_finished());
        }
        Ok(Lease { id: request.id, generation, publisher: session.caller.clone() })
    }

    fn authenticate(&self, session: &Session) -> Result<(), Error> {
        if session.pinned_host != self.host {
            return Err(Error::IdentityMismatch);
        }
        if session.via.as_ref().is_some_and(|relay| !self.intermediaries.contains(relay)) {
            return Err(Error::UntrustedIntermediary);
        }
        Ok(())
    }

    fn visible(&self, caller: &Fingerprint) -> Vec<Publication> {
        self.records
            .values()
            .filter(|record| record.publication.audience.contains(caller))
            .map(|record| record.publication.clone())
            .collect()
    }

    fn notify(&mut self) -> Result<(), Error> {
        let saved = self.persist();
        self.send_snapshots();
        saved
    }

    fn send_snapshots(&mut self) {
        let leases: Vec<_> = self
            .records
            .values()
            .filter(|record| record.publication.availability == Availability::Available)
            .map(|record| (record.publication.id.clone(), record.publication.generation, record.publication.publisher.clone()))
            .collect();
        if leases != self.leases {
            self.leases = leases;
            self.lease_changes.send_replace(());
        }
        self.changes.send_replace(());
        let snapshots: Vec<_> = self.watchers.iter().map(|(caller, _)| self.visible(caller)).collect();
        self.watchers = self
            .watchers
            .drain(..)
            .zip(snapshots)
            .filter_map(|((caller, sender), snapshot)| sender.send(snapshot).ok().map(|()| (caller, sender)))
            .collect();
    }

    fn record_for_connect(&mut self, session: &Session, id: &PublicationId) -> Result<&mut Record, Error> {
        self.authenticate(session)?;
        if !self.connect.contains(&session.caller) {
            return Err(Error::Denied);
        }
        let record = self.records.get_mut(id).ok_or(Error::Denied)?;
        if !record.publication.audience.contains(&session.caller) {
            return Err(Error::Denied);
        }
        match record.publication.availability {
            Availability::Available => Ok(record),
            Availability::Unavailable => Err(Error::Unavailable),
            Availability::Withdrawn => Err(Error::Withdrawn),
        }
    }

    fn check_lease(&self, session: &Session, lease: &Lease) -> Result<(), Error> {
        self.authenticate(session)?;
        if session.caller != lease.publisher {
            return Err(Error::Denied);
        }
        let record = self.records.get(&lease.id).ok_or(Error::Denied)?;
        if record.publication.publisher != session.caller {
            return Err(Error::Denied);
        }
        if record.publication.generation != lease.generation {
            return Err(Error::StaleGeneration);
        }
        if record.publication.availability == Availability::Withdrawn {
            return Err(Error::Withdrawn);
        }
        Ok(())
    }
}

#[async_trait]
impl Tender for MemoryTender {
    async fn publish(&self, session: &Session, request: PublishRequest) -> Result<Published, Error> {
        let mut state = self.state()?;
        let (sender, incoming) = mpsc::unbounded_channel();
        let closure_sender = sender.clone();
        let lease = state.claim(session, request, Some(sender))?;
        state.notify()?;
        drop(state);
        let inner = self.inner.clone();
        let watched_lease = lease.clone();
        tokio::spawn(async move {
            closure_sender.closed().await;
            let mut state = inner.lock().expect("state lock");
            if let Some(record) = state.records.get_mut(&watched_lease.id)
                && record.publication.generation == watched_lease.generation
                && record.publication.availability == Availability::Available
            {
                record.publication.availability = Availability::Unavailable;
                record.sender = None;
                abort_streams(record);
                // No caller awaits this receiver-closure notification.
                // notify logs/latches save failure, aborts streams and updates
                // watchers, so ignoring the return cannot keep serving work.
                let _ = state.notify();
            }
        });
        Ok(Published { lease, incoming })
    }

    async fn browse(&self, session: &Session) -> Result<Vec<Publication>, Error> {
        let state = self.state()?;
        state.authenticate(session)?;
        if !state.browse.contains(&session.caller) {
            return Err(Error::Denied);
        }
        Ok(state.visible(&session.caller))
    }

    async fn watch(&self, session: &Session) -> Result<Watch, Error> {
        let mut state = self.state()?;
        state.authenticate(session)?;
        if !state.browse.contains(&session.caller) {
            return Err(Error::Denied);
        }
        let (sender, receiver) = mpsc::unbounded_channel();
        sender.send(state.visible(&session.caller)).expect("new watch receiver");
        state.watchers.push((session.caller.clone(), sender));
        Ok(receiver)
    }

    async fn connect(&self, session: &Session, id: &PublicationId) -> Result<ByteStream, Error> {
        self.connect_over(session, id, None).await
    }

    async fn bind(&self, session: &Session, id: &PublicationId) -> Result<Binding, Error> {
        let mut state = self.state()?;
        let state = &mut *state;
        state.authenticate(session)?;
        let key = (session.caller.clone(), id.clone());
        let admitted = state.connect.contains(&session.caller)
            && state.records.get(id).is_some_and(|record| record.publication.audience.contains(&session.caller));
        let route = Route { instance: state.host.clone(), via: session.via.clone() };
        if !admitted {
            return if state.bound.contains(&key) {
                Ok(Binding {
                    publication: id.clone(),
                    local_endpoint: endpoint(&state.host, &session.caller, id),
                    state: BindingState::Revoked,
                })
            } else {
                Err(Error::Denied)
            };
        }
        state.bound.insert(key);
        let binding_state = match state.records[id].publication.availability {
            Availability::Available => BindingState::Available { route },
            Availability::Unavailable => BindingState::Unavailable { reason: UnavailableReason::PublisherUnavailable, route: Some(route) },
            Availability::Withdrawn => BindingState::Unavailable { reason: UnavailableReason::Withdrawn, route: Some(route) },
        };
        Ok(Binding { publication: id.clone(), local_endpoint: endpoint(&state.host, &session.caller, id), state: binding_state })
    }

    async fn open_binding(&self, session: &Session, binding: &Binding) -> Result<ByteStream, Error> {
        self.connect(session, &binding.publication).await
    }

    async fn disconnect(&self, session: &Session, lease: &Lease) -> Result<(), Error> {
        let mut state = self.state()?;
        state.check_lease(session, lease)?;
        let record = state.records.get_mut(&lease.id).expect("validated lease");
        // A second disconnect of the same lease (the publisher's own, then its
        // control stream's end) changes nothing, and watchers hear nothing.
        let changed = record.publication.availability != Availability::Unavailable || record.sender.is_some();
        record.publication.availability = Availability::Unavailable;
        record.sender = None;
        abort_streams(record);
        if changed {
            state.notify()?;
        }
        Ok(())
    }

    async fn withdraw(&self, session: &Session, lease: &Lease) -> Result<(), Error> {
        let mut state = self.state()?;
        state.check_lease(session, lease)?;
        let now = state.now;
        retire(state.records.get_mut(&lease.id).expect("validated lease"), true, now);
        state.notify()?;
        Ok(())
    }
}
