//! ChangeRequest and Issue on the engine, their only path.
//!
//! [`EngineObservations`] is the [`KindRecords`] port of both kinds over the decided store. The
//! source's observer writes its record at its own home, only when an observed value changes; every
//! home's are read from the store's views. A value's age is a
//! judgement made when it is read: a record holds no observation times, so its values were last
//! confirmed when its home was last heard, unless its reads are failing, in which case they were
//! last confirmed when they started to fail. At its own home, the observer's last read confirms
//! them; that is held in memory only, so after a restart, until the observer reads again, the
//! record's last write stands in for it. A read after an event may cover part of a change request:
//! the rest keeps the time it was read before.
//!
//! A source's observer is the single writer of its records: once the observers are installed
//! ([`EngineObservations::owned_by`]), a write of a record whose source this home does
//! not observe is refused, so no other home's copy, however fresh its write, stands beside the
//! observer's facts. A home may still delete a copy of its own. A change request is written only
//! under its subject's record name, the name readers get it by.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use chrono::{DateTime, Duration, Utc};
use flotilla_engine_store::stream::Service;
use flotilla_engine_store::{
    plain::{PendingChange, PlainError, PlainLog},
    views::{Found, ViewRead},
};
use flotilla_resources::{
    address::record_name,
    engine_records::{
        BranchChangeRequest, ChangeRequestBranches, KindRecords, LogPosition, ObservationFailures, Record, Since, Stamps, Ticks, WriteError,
    },
    ownership::{Owners, Ownership, Subject},
    unreadable::UnreadableRecord,
    ChangeRequest, ChangeRequestSpec, ChangeRequestStatus, Issue, IssueSpec, IssueStatus, Observation, Resource,
};
use flotilla_schema::{Address, AddressKind, Kind, KindCode, NewChange, Timestamp};
use futures::stream::BoxStream;

use super::reads::{by_name, StoreReads};
use super::watch::SharedChanges;
use crate::stored::forge_observation::{ChangeRequestRecord, IssueRecord};

const CHANGE_REQUEST: &str = "ChangeRequest";
const ISSUE: &str = "Issue";
const CHANGE_REQUEST_CODE: KindCode = <ChangeRequestRecord as Kind>::CODE;

/// The stored kind a change request is read from: its commits are its changes.
pub fn change_request_code() -> KindCode {
    CHANGE_REQUEST_CODE
}
const ISSUE_CODE: KindCode = <IssueRecord as Kind>::CODE;

/// The writer the plain-kind port records for the observer's writes.
const WRITER: &str = "forge-observer";

/// One home's record, at its version, with when it was created and last written.
struct Held<K> {
    name: String,
    home: String,
    version: u64,
    created: DateTime<Utc>,
    written: Timestamp,
    record: Arc<K>,
}

/// `found` as held, last written by `read`'s cause of it, else at its creation.
fn held<K: Observed>(read: &ViewRead, found: Found<K>) -> Held<K> {
    let created = found.created_at.to_datetime();
    let written = read.cause(K::CODE, &found.name, &found.home).map_or_else(|| Timestamp::from_datetime(&created), |change| change.at);
    Held { home: found.home.to_string(), name: found.name, version: found.version, created, written, record: found.value }
}

/// One of the two observation records, as the port writes it.
trait Observed: Kind + PartialEq + Clone + Send + Sync + 'static {
    type Spec;
    type Status;
    /// The resource kind it is served as.
    type Resource: Resource<Spec = Self::Spec, Status = Self::Status>;
    /// The resource kind's name.
    const NAME: &'static str;

    /// The spec the record reads as at `home`.
    fn spec_at(&self, home: &str) -> Self::Spec;
    /// The status the record reads as, its values last confirmed at `confirmed`.
    fn status_at(&self, confirmed: DateTime<Utc>) -> Result<Self::Status, String>;

    /// The source `(service, scope)` `spec` names.
    fn spec_source(spec: &Self::Spec) -> (&str, &str);
    /// Refuses `name` for `spec`'s record when readers look it up under another.
    fn check_name(name: &str, spec: &Self::Spec) -> Result<(), String>;
    /// The source `(service, scope)` the record is of.
    fn source(&self) -> (&str, &str);
    /// The address kind of the record's subject.
    const ADDRESS: AddressKind;
    fn number(&self) -> u64;
    /// The record of `spec`'s subject, keeping `current`'s observed values when there is one.
    fn of_subject(current: Option<Self>, spec: &Self::Spec) -> Self;
    /// `self`'s subject as observed in `status`, which a successful read wrote, so not failing.
    fn observed(&self, home: &str, status: &Self::Status) -> Self;
    fn failing_since(&self) -> Option<Timestamp>;
    fn failing(self, since: Timestamp) -> Self;

    /// How much older than its newest value the parts of `status` are that its read left as they were.
    fn ages(_status: &Self::Status) -> PartAges {
        PartAges::default()
    }
    /// Dates `status`'s parts `ages` older than its newest value.
    fn age(_status: &mut Self::Status, _ages: PartAges) {}
}

/// How much older than a record's newest value its other parts are: a read after an event about a
/// change request's checks leaves its reviews as they were, and they are not confirmed by it.
#[derive(Clone, Copy, Debug)]
struct PartAges {
    checks: Duration,
    review: Duration,
    mergeable: Duration,
}

impl Default for PartAges {
    fn default() -> Self {
        Self { checks: Duration::zero(), review: Duration::zero(), mergeable: Duration::zero() }
    }
}

/// When the observer last read a record, and how much older what that read left is.
#[derive(Clone, Copy, Debug)]
struct LastRead {
    at: Timestamp,
    ages: PartAges,
}

impl Observed for ChangeRequestRecord {
    type Spec = ChangeRequestSpec;
    type Status = ChangeRequestStatus;
    type Resource = ChangeRequest;
    const NAME: &'static str = CHANGE_REQUEST;

    fn spec_at(&self, home: &str) -> ChangeRequestSpec {
        self.old_spec(home)
    }

    fn status_at(&self, confirmed: DateTime<Utc>) -> Result<ChangeRequestStatus, String> {
        Ok(self.old_status(confirmed))
    }

    fn spec_source(spec: &ChangeRequestSpec) -> (&str, &str) {
        (&spec.service, &spec.scope)
    }

    /// Readers get a change request by its address, so a record under any other name would never
    /// be read.
    fn check_name(name: &str, spec: &ChangeRequestSpec) -> Result<(), String> {
        let address = spec.address(&[]).map_err(|error| format!("{CHANGE_REQUEST} {name}: {error}"))?;
        let canonical = record_name(&address).ok_or_else(|| format!("{CHANGE_REQUEST} {name}: {address} has no record name"))?;
        if name == canonical {
            Ok(())
        } else {
            Err(format!("{CHANGE_REQUEST} {name} is not named for its subject: its record name is {canonical}"))
        }
    }

    fn source(&self) -> (&str, &str) {
        (&self.service, &self.scope)
    }

    const ADDRESS: AddressKind = AddressKind::ChangeRequest;

    fn number(&self) -> u64 {
        self.number
    }

    fn ages(status: &ChangeRequestStatus) -> PartAges {
        fn age<T>(value: &Observation<T>, newest: DateTime<Utc>) -> Duration {
            value.value.as_ref().map_or(Duration::zero(), |_| (newest - value.observed_at).max(Duration::zero()))
        }
        // Every read reads the state.
        let newest = status.state.observed_at;
        PartAges {
            checks: age(&status.checks, newest),
            review: age(&status.review.actionable_at_head, newest),
            mergeable: age(&status.mergeable, newest),
        }
    }

    fn age(status: &mut ChangeRequestStatus, ages: PartAges) {
        status.checks.observed_at -= ages.checks;
        status.review.actionable_at_head.observed_at -= ages.review;
        status.review_decision.observed_at -= ages.review;
        status.review_requested_from_owner.observed_at -= ages.review;
        status.mergeable.observed_at -= ages.mergeable;
    }

    fn of_subject(current: Option<Self>, spec: &ChangeRequestSpec) -> Self {
        let mut record = current.unwrap_or_else(|| Self::unobserved(spec));
        (record.service, record.scope, record.number) = (spec.service.as_str().into(), spec.scope.as_str().into(), spec.number);
        record
    }

    /// The head branch is not in the old status: only a branch observation writes it, so it stays.
    fn observed(&self, home: &str, status: &ChangeRequestStatus) -> Self {
        Self { head_branch: self.head_branch.clone(), ..Self::from_old(&self.old_spec(home), status) }
    }

    fn failing_since(&self) -> Option<Timestamp> {
        self.failing_since
    }

    fn failing(self, since: Timestamp) -> Self {
        Self { failing_since: Some(since), ..self }
    }
}

impl Observed for IssueRecord {
    type Spec = IssueSpec;
    type Status = IssueStatus;
    type Resource = Issue;
    const NAME: &'static str = ISSUE;

    fn spec_at(&self, home: &str) -> IssueSpec {
        self.old_spec(home)
    }

    fn status_at(&self, confirmed: DateTime<Utc>) -> Result<IssueStatus, String> {
        self.old_status(confirmed)
    }

    fn spec_source(spec: &IssueSpec) -> (&str, &str) {
        (&spec.service, &spec.scope)
    }

    /// Readers get an issue by its address, so a record under any other name would never be read.
    fn check_name(name: &str, spec: &IssueSpec) -> Result<(), String> {
        let address = spec.address(&[]).map_err(|error| format!("{ISSUE} {name}: {error}"))?;
        let canonical = record_name(&address).ok_or_else(|| format!("{ISSUE} {name}: {address} has no record name"))?;
        if name == canonical {
            Ok(())
        } else {
            Err(format!("{ISSUE} {name} is not named for its subject: its record name is {canonical}"))
        }
    }

    fn source(&self) -> (&str, &str) {
        (&self.service, &self.scope)
    }

    const ADDRESS: AddressKind = AddressKind::Issue;

    fn number(&self) -> u64 {
        self.number
    }

    fn of_subject(current: Option<Self>, spec: &IssueSpec) -> Self {
        let mut record = current.unwrap_or_else(|| Self::unobserved(spec));
        (record.service, record.scope, record.number) = (spec.service.as_str().into(), spec.scope.as_str().into(), spec.number);
        record
    }

    fn observed(&self, home: &str, status: &IssueStatus) -> Self {
        Self::from_old(&self.old_spec(home), status)
    }

    fn failing_since(&self) -> Option<Timestamp> {
        self.failing_since
    }

    fn failing(self, since: Timestamp) -> Self {
        Self { failing_since: Some(since), ..self }
    }
}

/// The observation record a resource kind is stored as.
trait ObservedAs: Resource {
    type Record: Observed<Resource = Self, Spec = <Self as Resource>::Spec, Status = <Self as Resource>::Status>;
}

impl ObservedAs for ChangeRequest {
    type Record = ChangeRequestRecord;
}

impl ObservedAs for Issue {
    type Record = IssueRecord;
}

/// A record with when its values were last confirmed.
type Confirmed<R> = (DateTime<Utc>, Record<R>);

/// Copies with the watermarks the views were read through.
type PositionedCopies<R> = (Vec<Confirmed<R>>, BTreeMap<String, u64>);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn kind_of(kind: &str) -> Result<&'static str, String> {
    match kind {
        CHANGE_REQUEST => Ok(CHANGE_REQUEST),
        ISSUE => Ok(ISSUE),
        other => Err(format!("{other} is not served by the observation records")),
    }
}

/// The forge observation records of the decided store at one home.
pub struct EngineObservations {
    home: String,
    log: PlainLog,
    reads: StoreReads,
    /// Records already reported as not encoding, by kind, name, home and version: each is reported once.
    warned: Mutex<BTreeSet<(&'static str, String, String, u64)>>,
    // One follower for every watcher of these records on this daemon.
    changes: SharedChanges,
    clock: Arc<dyn flotilla_resources::Clock>,
    /// Which sources this home observes; a port with none, standing alone, observes all.
    owners: Option<Arc<dyn Owners>>,
    /// When the observer last read each of this home's records, by kind and name: a read that
    /// changes nothing writes nothing, so this is the observer's own fact and is never stored.
    observed: Mutex<BTreeMap<(&'static str, String), LastRead>>,
}

impl std::fmt::Debug for EngineObservations {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("EngineObservations").field("home", &self.home).finish_non_exhaustive()
    }
}

impl EngineObservations {
    /// Opens this home's observation writer over `service`.
    pub fn open(service: Arc<Service>, clock: Arc<dyn flotilla_resources::Clock>) -> Result<Self, String> {
        let log = PlainLog::new(service.store());
        let home = log.home().to_owned();
        let opened = Self {
            changes: SharedChanges::new(Arc::clone(&service), [CHANGE_REQUEST_CODE, ISSUE_CODE], "forge observations"),
            reads: StoreReads::new(service.store()),
            warned: Mutex::default(),
            home,
            log,
            clock,
            owners: None,
            observed: Mutex::default(),
        };
        opened.drop_misnamed::<ChangeRequestRecord>()?;
        opened.drop_misnamed::<IssueRecord>()?;
        Ok(opened)
    }

    /// Shim `drop-misnamed-observations`: deletes this home's records of `K` not named by their
    /// subject's address, as older builds named them by an encoding of it. The observer writes
    /// each demanded one again under its address. Retires when no store holds a misnamed record.
    fn drop_misnamed<K: Observed>(&self) -> Result<(), String> {
        // One this build cannot decode is left as it is: what it is of is not known.
        for record in self.log.list::<K>(&self.home).map_err(|error| error.to_string())?.read {
            let named = record
                .name
                .parse::<Address>()
                .is_ok_and(|address| address.kind() == K::ADDRESS && address.number() == Some(record.spec.number()));
            if !named {
                self.log.delete::<K>(&record.name, record.version, &self.change()).map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    }

    /// These records with their owners resolved by `owners`: a write of a record whose source
    /// another home observes is refused.
    pub fn owned_by(self, owners: Arc<dyn Owners>) -> Self {
        Self { owners: Some(owners), ..self }
    }

    /// Refuses a write of `kind`'s record `name`, of source `(service, scope)`, when another home
    /// observes the source.
    async fn observer_write(&self, kind: &'static str, name: &str, (service, scope): (&str, &str)) -> Result<(), String> {
        let Some(owners) = &self.owners else { return Ok(()) };
        let ownership = Ownership::observed(kind);
        match owners.owner(&ownership, Subject::Source { service, scope }).await? {
            Some(owner) if owner != self.home => Err(ownership.refusal(name, &[&owner])),
            _ => Ok(()),
        }
    }

    /// The source of this home's record `name` of `K`, if it holds one.
    fn held_source<K: Observed>(&self, name: &str) -> Result<Option<(String, String)>, String> {
        let current = self.log.get::<K>(name, &self.home).map_err(|error| error.to_string())?;
        Ok(current.map(|current| {
            let (service, scope) = current.spec.source();
            (service.to_owned(), scope.to_owned())
        }))
    }

    /// Refuses a write of this home's record `name` of `K` unless this home observes its source;
    /// a record this home does not hold is left to the write to report.
    async fn observer_rewrite<K: Observed>(&self, kind: &'static str, name: &str) -> Result<(), String> {
        match self.held_source::<K>(name)? {
            Some((service, scope)) => self.observer_write(kind, name, (&service, &scope)).await,
            None => Ok(()),
        }
    }

    /// Writes this home's record `name` of `K` from `spec`, as its observer.
    async fn apply_observed<K: Observed>(
        &self,
        name: &str,
        version: Option<u64>,
        spec: &K::Spec,
    ) -> Result<Record<K::Resource>, WriteError> {
        K::check_name(name, spec)?;
        self.observer_write(K::NAME, name, K::spec_source(spec)).await?;
        self.apply_as::<K>(name, version, spec)
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }

    fn change(&self) -> PendingChange {
        PendingChange::new(NewChange::new(WRITER, self.now()))
    }

    /// When `K`'s record `name` at `home` had its values last confirmed: since its reads started
    /// failing; else, at this home, when its observer last read it, or when it was last written
    /// when the observer has not read it since this daemon started; else when its home was last
    /// heard.
    fn confirmed_at<K: Observed>(&self, held: &Held<K>) -> DateTime<Utc> {
        let at = match held.record.failing_since() {
            Some(since) => since,
            None if held.home == self.home => self.last_read(held).map_or(held.written, |read| read.at),
            None => self.reads.heard(&held.home).unwrap_or(Timestamp::ZERO),
        };
        at.to_datetime().unwrap_or(DateTime::UNIX_EPOCH)
    }

    /// The observer's last read of `held`, if it has read it since this daemon started.
    fn last_read<K: Observed>(&self, held: &Held<K>) -> Option<LastRead> {
        locked(&self.observed).get(&(K::NAME, held.name.clone())).copied().filter(|_| held.home == self.home)
    }

    /// `held` as the resource, and when its values were last confirmed.
    fn object<K: Observed>(&self, held: &Held<K>) -> Result<Confirmed<K::Resource>, String> {
        let (name, home) = (&held.name, &held.home);
        let confirmed = self.confirmed_at(held);
        let mut status = held.record.status_at(confirmed).map_err(|error| format!("{name} at {home}: {error}"))?;
        if let Some(read) = self.last_read(held) {
            K::age(&mut status, read.ages);
        }
        let object = Record {
            name: name.clone(),
            home: home.clone(),
            version: held.version,
            created_at: held.created,
            labels: BTreeMap::new(),
            annotations: BTreeMap::new(),
            spec: held.record.spec_at(home),
            status: Some(status),
        };
        Ok((confirmed, object))
    }

    /// Every home's copy of `K`'s records, or of its record `name` alone, with when each was last
    /// confirmed. A record that does not encode is reported once and not read.
    fn copies_of<K: Observed>(&self, name: Option<&str>) -> Result<Vec<Confirmed<K::Resource>>, String> {
        Ok(self.positioned_copies::<K>(name)?.0)
    }

    /// [`Self::copies_of`], and the watermarks the views were read through.
    fn positioned_copies<K: Observed>(&self, name: Option<&str>) -> Result<PositionedCopies<K::Resource>, String> {
        let read = self.reads.viewed()?;
        let found = match name {
            Some(name) => read.named::<K>(name).and_then(|held| held.resolving(&self.home)).map_err(|error| error.to_string())?,
            // By name, then home.
            None => by_name::<K>(&read).map_err(|error| error.to_string())?.into_values().collect(),
        };
        let mut copies = Vec::with_capacity(found.len());
        for found in found {
            let held = held(&read, found);
            match self.object(&held) {
                Ok(copy) => copies.push(copy),
                Err(error) => {
                    if locked(&self.warned).insert((K::NAME, held.name, held.home, held.version)) {
                        tracing::warn!(%error, "an observation record does not encode; it is not read");
                    }
                }
            }
        }
        Ok((copies, read.watermarks()))
    }

    /// Each name's copy as several homes' resolve: the most recently confirmed, this home's on a tie.
    fn resolve<R: Resource>(&self, copies: Vec<Confirmed<R>>) -> BTreeMap<String, Record<R>> {
        let mut by_name = BTreeMap::<String, Confirmed<R>>::new();
        for (at, copy) in copies {
            match by_name.get(&copy.name) {
                Some((prior_at, prior)) if (*prior_at, prior.home == self.home) >= (at, copy.home == self.home) => {}
                _ => {
                    by_name.insert(copy.name.clone(), (at, copy));
                }
            }
        }
        by_name.into_iter().map(|(name, (_, copy))| (name, copy)).collect()
    }

    /// Writes this home's record `name` as `value`, created or replaced; a value equal to the
    /// stored one writes nothing.
    fn write<K: Kind + PartialEq>(&self, name: &str, value: &K) -> Result<u64, String> {
        let written = match self.log.get::<K>(name, &self.home).map_err(|error| error.to_string())? {
            Some(current) => self.log.edit(name, current.version, value, &self.change()),
            None => self.log.create(name, value, &self.change()),
        };
        written.map_err(|error| format!("write {} {name}: {error}", K::KIND))
    }

    /// Refused as stale when a `version` is given and the record has moved from it: the log's
    /// edit at that version checks it again.
    fn apply_as<K: Observed>(&self, name: &str, version: Option<u64>, spec: &K::Spec) -> Result<Record<K::Resource>, WriteError> {
        let current = self.log.get::<K>(name, &self.home).map_err(|error| error.to_string())?;
        WriteError::unless_at(version, current.as_ref().map(|current| current.version))?;
        match (version, current) {
            (Some(version), Some(current)) => {
                match self.log.edit(name, version, &K::of_subject(Some(current.spec), spec), &self.change()) {
                    Ok(_) => {}
                    Err(PlainError::Conflict { .. }) => return Err(WriteError::Stale),
                    Err(error) => return Err(format!("write {} {name}: {error}", K::KIND).into()),
                }
            }
            (_, current) => {
                self.write(name, &K::of_subject(current.map(|current| current.spec), spec))?;
            }
        }
        Ok(self.written::<K>(name)?)
    }

    /// Refused as stale unless the record is at `version`: the log's edit checks it again.
    fn set_status_as<K: Observed>(&self, name: &str, version: u64, status: &K::Status) -> Result<Record<K::Resource>, WriteError> {
        let current = self.log.get::<K>(name, &self.home).map_err(|error| error.to_string())?;
        let current = current.ok_or_else(|| format!("{} {name} is not held at {}", K::NAME, self.home))?;
        if current.version != version {
            return Err(WriteError::Stale);
        }
        match self.log.edit(name, version, &current.spec.observed(&self.home, status), &self.change()) {
            Ok(_) => {
                locked(&self.observed).insert((K::NAME, name.to_owned()), LastRead { at: self.now(), ages: K::ages(status) });
                Ok(self.written::<K>(name)?)
            }
            Err(PlainError::Conflict { .. }) => Err(WriteError::Stale),
            Err(error) => Err(format!("write {} {name}: {error}", K::KIND).into()),
        }
    }

    fn delete_as<K: Observed>(&self, name: &str) -> Result<(), String> {
        locked(&self.observed).remove(&(K::NAME, name.to_owned()));
        let Some(current) = self.log.get::<K>(name, &self.home).map_err(|error| error.to_string())? else { return Ok(()) };
        match self.log.delete::<K>(name, current.version, &self.change()) {
            Ok(()) | Err(PlainError::Missing { .. }) => Ok(()),
            Err(error) => Err(format!("delete {} {name}: {error}", K::NAME)),
        }
    }

    fn failing_as<K: Observed>(&self, name: &str) -> Result<(), String> {
        let Some(current) = self.log.get::<K>(name, &self.home).map_err(|error| error.to_string())? else { return Ok(()) };
        if current.spec.failing_since().is_none() {
            self.write(name, &current.spec.failing(self.now()))?;
        }
        Ok(())
    }

    fn written<K: Observed>(&self, name: &str) -> Result<Record<K::Resource>, String> {
        let read = self.reads.viewed()?;
        let found = read
            .found::<K>(name, &self.home)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("{} {name} was not written", K::NAME))?;
        self.object(&held(&read, found)).map(|(_, object)| object)
    }
}

impl flotilla_store::ServesKinds for EngineObservations {
    fn kind_ports(self: Arc<Self>) -> Vec<flotilla_resources::engine_records::KindPort> {
        vec![
            flotilla_resources::engine_records::KindPort::of::<ChangeRequest>(self.clone()),
            flotilla_resources::engine_records::KindPort::of::<Issue>(self.clone()),
        ]
    }
}

#[async_trait::async_trait]
impl<R: ObservedAs> KindRecords<R> for EngineObservations {
    fn codes(&self) -> Vec<KindCode> {
        vec![R::Record::CODE]
    }

    fn stamps(&self) -> Stamps {
        Stamps::Dropped
    }

    fn ownership(&self) -> Ownership {
        Ownership::observed(R::Record::NAME)
    }

    /// From the shared follower of the log.
    fn ticks(&self) -> Ticks {
        Ticks::Followed
    }

    fn home(&self) -> String {
        self.home.clone()
    }

    async fn get(&self, name: &str) -> Result<Option<Record<R>>, String> {
        Ok(self.resolve(self.copies_of::<R::Record>(Some(name))?).into_values().next())
    }

    async fn list(&self) -> Result<Vec<Record<R>>, String> {
        Ok(self.resolve(self.copies_of::<R::Record>(None)?).into_values().collect())
    }

    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, String> {
        self.reads.unreadable(&[R::Record::CODE])
    }

    async fn sources(&self) -> Result<Vec<Record<R>>, String> {
        Ok(self.copies_of::<R::Record>(None)?.into_iter().map(|(_, copy)| copy).collect())
    }

    async fn positioned(&self) -> Result<(Vec<Record<R>>, LogPosition), String> {
        let (copies, position) = self.positioned_copies::<R::Record>(None)?;
        Ok((copies.into_iter().map(|(_, copy)| copy).collect(), LogPosition::logged(position)))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        Ok(LogPosition::logged(self.reads.viewed()?.watermarks()))
    }

    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        self.reads.logged_since(R::Record::CODE, position).await
    }

    async fn copies(&self, name: &str) -> Result<Vec<Record<R>>, String> {
        Ok(self.copies_of::<R::Record>(Some(name))?.into_iter().map(|(_, copy)| copy).collect())
    }

    async fn apply(
        &self,
        name: &str,
        version: Option<u64>,
        _labels: &BTreeMap<String, String>,
        _annotations: &BTreeMap<String, String>,
        spec: &R::Spec,
    ) -> Result<Record<R>, WriteError> {
        self.apply_observed::<R::Record>(name, version, spec).await
    }

    async fn set_status(&self, name: &str, version: u64, status: &R::Status) -> Result<Record<R>, WriteError> {
        self.observer_rewrite::<R::Record>(R::Record::NAME, name).await?;
        self.set_status_as::<R::Record>(name, version, status)
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        self.delete_as::<R::Record>(name)
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        self.changes.subscribe().map_err(|error| error.to_string())
    }
}

/// The observation port, over the views.
#[async_trait::async_trait]
impl flotilla_resources::observation_records::ObservationRecords for EngineObservations {
    async fn change_request(&self, name: &str) -> Result<Option<Record<ChangeRequest>>, String> {
        KindRecords::<ChangeRequest>::get(self, name).await
    }

    async fn issue(&self, name: &str) -> Result<Option<Record<Issue>>, String> {
        KindRecords::<Issue>::get(self, name).await
    }
}

#[async_trait::async_trait]
impl ObservationFailures for EngineObservations {
    /// A subject with no record here has no values to age: its observer creates the record before
    /// it first reads, so only another home's subject is absent.
    async fn failing(&self, kind: &str, name: &str) -> Result<(), String> {
        match kind_of(kind)? {
            CHANGE_REQUEST => {
                self.observer_rewrite::<ChangeRequestRecord>(CHANGE_REQUEST, name).await?;
                self.failing_as::<ChangeRequestRecord>(name)
            }
            _ => {
                self.observer_rewrite::<IssueRecord>(ISSUE, name).await?;
                self.failing_as::<IssueRecord>(name)
            }
        }
    }
}

#[async_trait::async_trait]
impl ChangeRequestBranches for EngineObservations {
    /// A change request with no record here gets one holding only what the branch read found.
    async fn found_on_branch(&self, found: &BranchChangeRequest) -> Result<(), String> {
        self.observer_write(CHANGE_REQUEST, &found.name, (&found.service, &found.scope)).await?;
        let current = self.log.get::<ChangeRequestRecord>(&found.name, &self.home).map_err(|error| error.to_string())?;
        let mut record = current.map(|current| current.spec).unwrap_or_else(|| ChangeRequestRecord {
            service: found.service.as_str().into(),
            scope: found.scope.as_str().into(),
            number: found.number,
            title: None,
            author: None,
            state: None,
            review_decision: None,
            review_requested_from_owner: None,
            head_sha: None,
            head_branch: None,
            checks: None,
            failing_checks: Vec::new(),
            actionable_at_head: None,
            mergeable: None,
            failing_since: None,
        });
        record.head_branch = Some(found.branch.as_str().into());
        if let Some(state) = found.state {
            record.state = Some(state.into());
        }
        self.write(&found.name, &record).map(|_| ())
    }

    async fn on_branch(&self, service: &str, scope: &str, branch: &str) -> Result<Vec<BranchChangeRequest>, String> {
        let query = ChangeRequestRecord::by_branch(service, scope, branch);
        let found = self
            .reads
            .viewed()?
            .query::<_, ChangeRequestRecord>(&query)
            .map_err(|error| format!("change requests from branch {branch} of {service} {scope}: {error}"))?;
        Ok(found
            .into_iter()
            .map(|found| {
                let record = &found.value;
                BranchChangeRequest {
                    name: found.name,
                    home: found.home.to_string(),
                    service: record.service.to_string(),
                    scope: record.scope.to_string(),
                    number: record.number,
                    branch: record.head_branch.as_deref().unwrap_or_default().to_owned(),
                    state: record.state.map(Into::into),
                }
            })
            .collect())
    }
}
