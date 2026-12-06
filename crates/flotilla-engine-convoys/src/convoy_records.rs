//! The engine's convoys as their readers take them (#3108): [`ConvoyRecords`] over the decided
//! store.
//!
//! Each launch is read keyed, by index or by scan at its home, and mapped into a
//! [`ConvoyRecord`]: its seats and promises under their old crews `(work, role)` by the one
//! mapping in [`super::convoy_map`], its admission time and its links' times from the log, and
//! each seat's stall from the open stall records about it, as the store's [`OpenAwaiting`] holds
//! them. This home's launches and other homes' replicas read the same way.

use std::{collections::BTreeMap, sync::Arc};

use chrono::{DateTime, Utc};
use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_store::{follow::Followed, watch::EngineWatch};
use flotilla_protocol::Relationship;
use flotilla_provisioning::engine::{log_cursor::LogCursor, reads::StoreReads};
use flotilla_resources::{
    address::subject_for,
    convoy::{admission::AdmissionDocument, engine::seat_address},
    convoy_records::{
        several_projects, ConvoyChange, ConvoyEnd, ConvoyListing, ConvoyMemory, ConvoyRecord, ConvoyRecords, Ending, LaunchHolds,
        SeatRecord, UnreadableLaunch,
    },
    lifecycle_reads::{ChangeCursor, CursorSince},
    promises::SubmissionVerdict,
    ConvoyStatus, DiscoveredSubject, SubjectDiscovery, SubjectDiscoverySource,
};
use flotilla_schema::{Code, CodeEnum, Event, Identity, IndexQuery, Kind, KindCode, Timestamp};
use flotilla_schema_sqlite::{stream::Service, Loaded, Read, ResourceId, Snapshot, StoreError};
use flotilla_state_machines::{
    machines::{
        awaiting_reply::{AwaitingReply, AwaitingReplySpec},
        convoy::{
            AbandonCause, Convoy, ConvoyEdge, ConvoyEdgeKind, ConvoyLabel, ConvoySpec, ConvoyState, Keep, LinkSource, Progress, PromiseId,
            PromiseSource,
        },
    },
    Resource,
};

use super::{convoy_map as map, holds::holds};
use flotilla_engine_messages::awaiting::{OpenAwaiting, STALL};

/// How many changes a slow follower may fall behind by; one that lags rereads everything.
const CHANGES: usize = 256;

/// One page of a scan or index read.
const PAGE: u32 = 64;

/// The [`ConvoyRecords`] port over one decided store.
pub struct EngineConvoyRecords {
    home: String,
    service: Arc<Service>,
    memory: Arc<ConvoyMemory>,
    /// Every home's open AwaitingReply records, which say which seats are stalled.
    stalls: Arc<OpenAwaiting>,
    changes: tokio::sync::broadcast::Sender<ConvoyChange>,
    /// Whether the store held an open launch without a stored role when first asked: one admitted
    /// before the role was stored (ADR 0047 N->N+1). Remove with the `Option` on the spec's role.
    unstored_roles: Arc<std::sync::OnceLock<bool>>,
}

/// The kinds a launch's changes are read from: its own record and the stall records about its
/// seats.
fn followed_kinds() -> [KindCode; 2] {
    [<Resource<Convoy> as Kind>::CODE, <Resource<AwaitingReply> as Kind>::CODE]
}

impl EngineConvoyRecords {
    /// The port at `home` over `service`, with the home's notes in `memory`, which its writers
    /// share, and the store's open AwaitingReply records in `stalls`.
    /// Whether the store holds an open launch without a stored role is read here, at startup, so
    /// no role read pays for the scan (ADR 0047 N->N+1; remove with the `Option` on the spec's
    /// role).
    pub fn new(home: &str, service: Arc<Service>, memory: Arc<ConvoyMemory>, stalls: Arc<OpenAwaiting>) -> Self {
        let records = Self {
            home: home.to_owned(),
            service,
            memory,
            stalls,
            changes: tokio::sync::broadcast::channel(CHANGES).0,
            unstored_roles: Arc::default(),
        };
        // One that cannot be read now is read at the first role read.
        if let Err(error) = records.read("unstored roles", |read| records.unstored_roles(read)) {
            tracing::debug!(%error, "whether open launches lack a stored role is read at the first role read");
        }
        records
    }

    /// Follows the convoys' records and the stall records about their seats in the store's log,
    /// at every home, telling [`ConvoyRecords::changes`] of each. It runs at the store's commits.
    pub fn follow(&self) -> Result<tokio::task::JoinHandle<()>, String> {
        let mut watch = EngineWatch::start(Arc::clone(&self.service), followed_kinds()).map_err(|error| error.to_string())?;
        let changes = self.changes.clone();
        Ok(tokio::spawn(async move {
            loop {
                match watch.next(changes_of).await {
                    // No follower is no reason to stop: one may subscribe later.
                    Ok(followed) => followed.into_iter().for_each(|change| drop(changes.send(change))),
                    Err(error) => tracing::warn!(%error, "the convoys' changes could not be read from the log; retrying"),
                }
            }
        }))
    }

    /// Whether the store holds an open launch without a stored role, read once by loading every
    /// launch at every home (ADR 0047 N->N+1; remove with the `Option` on the spec's role).
    fn unstored_roles(&self, read: &mut Read<'_>) -> Result<bool, StoreError> {
        if let Some(unstored) = self.unstored_roles.get() {
            return Ok(*unstored);
        }
        for home in self.service.homes() {
            let mut after = None;
            loop {
                let page = read.scan::<Resource<Convoy>>(&home, after, PAGE)?;
                for id in page.ids {
                    if read
                        .load::<Resource<Convoy>>(id)?
                        .is_some_and(|loaded| loaded.value.label() == ConvoyLabel::Open && loaded.value.spec().role.is_none())
                    {
                        return Ok(*self.unstored_roles.get_or_init(|| true));
                    }
                }
                after = page.next;
                if after.is_none() {
                    break;
                }
            }
        }
        Ok(*self.unstored_roles.get_or_init(|| false))
    }

    fn read<T>(&self, what: &str, read: impl FnOnce(&mut Read<'_>) -> Result<T, StoreError>) -> Result<T, String> {
        self.service.with_reader(|store| read(&mut store.read()?)).map_err(|error| format!("engine convoys {what}: {error}"))
    }

    /// Every launch at `home`. One whose record cannot be read is listed as unreadable, so it
    /// neither hides the others nor reads as absent.
    /// Every home's launches `query` selects through its index, retired ones left out.
    fn paged(read: &mut Read<'_>, stalls: &OpenAwaiting, query: &IndexQuery<ConvoySpec>) -> Result<ConvoyListing, StoreError> {
        Self::paged_where(read, stalls, query, |_| true)
    }

    /// The launches `query` pages through that `keep` keeps.
    fn paged_where(
        read: &mut Read<'_>,
        stalls: &OpenAwaiting,
        query: &IndexQuery<ConvoySpec>,
        keep: impl Fn(&Resource<Convoy>) -> bool,
    ) -> Result<ConvoyListing, StoreError> {
        let mut listing = ConvoyListing::default();
        let mut after = None;
        loop {
            let page = read.page(query, after.as_ref(), PAGE)?;
            for id in page.ids {
                if let Some(loaded) = read.load::<Resource<Convoy>>(id)?.filter(|loaded| keep(&loaded.value)) {
                    match entry(read, stalls, loaded, Retired::Skip)? {
                        Some(Ok(record)) => listing.records.push(record),
                        Some(Err(unreadable)) => listing.unreadable.push(unreadable),
                        None => {}
                    }
                }
            }
            after = page.next;
            if after.is_none() {
                return Ok(listing);
            }
        }
    }

    fn scan(read: &mut Read<'_>, stalls: &OpenAwaiting, home: &str) -> Result<ConvoyListing, StoreError> {
        let mut listing = ConvoyListing::default();
        let mut after = None;
        loop {
            let page = read.scan::<Resource<Convoy>>(home, after, PAGE)?;
            for id in page.ids {
                if let Some(loaded) = read.load::<Resource<Convoy>>(id)? {
                    match entry(read, stalls, loaded, Retired::Skip)? {
                        Some(Ok(record)) => listing.records.push(record),
                        Some(Err(unreadable)) => listing.unreadable.push(unreadable),
                        None => {}
                    }
                }
            }
            after = page.next;
            if after.is_none() {
                return Ok(listing);
            }
        }
    }
}

impl ConvoyRecords for EngineConvoyRecords {
    fn home(&self) -> &str {
        &self.home
    }

    fn codes(&self) -> Vec<KindCode> {
        followed_kinds().to_vec()
    }

    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<ConvoyRecord>, String> {
        let home = home.unwrap_or(&self.home).to_owned();
        self.read(&format!("{name} at {home}"), |read| {
            let Some(id) = read.resolve(<Resource<Convoy> as Kind>::CODE, name, &home)? else { return Ok(None) };
            let Some(loaded) = read.load::<Resource<Convoy>>(id)? else { return Ok(None) };
            record(read, &self.stalls, loaded)
        })
    }

    fn named(&self, name: &str, home: Option<&str>) -> Result<ConvoyListing, String> {
        let code = <Resource<Convoy> as Kind>::CODE;
        self.read(&format!("{name} at {}", home.unwrap_or("every home")), |read| {
            let mut listing = ConvoyListing::default();
            let ids = match home {
                Some(home) => read.resolve(code, name, home)?.into_iter().collect(),
                None => read.resolve_named(code, name)?,
            };
            for id in ids {
                if let Some(loaded) = read.load::<Resource<Convoy>>(id)? {
                    match entry(read, &self.stalls, loaded, Retired::Read)? {
                        Some(Ok(record)) => listing.records.push(record),
                        Some(Err(unreadable)) => listing.unreadable.push(unreadable),
                        None => {}
                    }
                }
            }
            Ok(listing)
        })
    }

    fn archived(&self, name: &str, home: &str) -> Result<bool, String> {
        let identity = Identity { kind: <Resource<Convoy> as Kind>::CODE, name: name.to_owned(), home: home.to_owned() };
        self.read(&format!("{name} at {home}'s archive"), |read| flotilla_engine_store::archive::archived(read, &identity))
    }

    fn newest(&self, of: &str, project: &str, home: Option<&str>) -> Result<Option<ConvoyRecord>, String> {
        let home = home.unwrap_or(&self.home).to_owned();
        let project = Address::project(project).map_err(|error| format!("project `{project}`: {error}"))?;
        self.read(&format!("newest launch of {of} at {home}"), |read| {
            let query = ConvoySpec::by_launch(&project, &of.into());
            let Some((id, _)) = read.integer_index_keys_before(&query, &home, i64::MAX, 1)?.first().copied() else { return Ok(None) };
            let Some(loaded) = read.load::<Resource<Convoy>>(id)? else { return Ok(None) };
            record(read, &self.stalls, loaded)
        })
    }

    fn open_in(&self, project: &str) -> Result<ConvoyListing, String> {
        let address = Address::project(project).map_err(|error| format!("project `{project}`: {error}"))?;
        self.read(&format!("open launches in {project}"), |read| Self::paged(read, &self.stalls, &ConvoySpec::open_by_project(&address)))
    }

    fn of_project(&self, project: &str) -> Result<ConvoyListing, String> {
        let address = Address::project(project).map_err(|error| format!("project `{project}`: {error}"))?;
        self.read(&format!("launches in {project}"), |read| Self::paged(read, &self.stalls, &ConvoySpec::of_project(&address)))
    }

    fn linked_to(&self, subject: &Address) -> Result<ConvoyListing, String> {
        self.read(&format!("launches linked to {subject}"), |read| Self::paged(read, &self.stalls, &ConvoySpec::linked_to(subject)))
    }

    fn launches_of(&self, of: &str, project: &str) -> Result<ConvoyListing, String> {
        let address = Address::project(project).map_err(|error| format!("project `{project}`: {error}"))?;
        self.read(&format!("launches of {of} in {project}"), |read| {
            Self::paged(read, &self.stalls, &ConvoySpec::by_launch(&address, &of.into()))
        })
    }

    fn open_of_role(&self, project: &str, role: &str) -> Result<ConvoyListing, String> {
        let address = Address::project(project).map_err(|error| format!("project `{project}`: {error}"))?;
        self.read(&format!("open {role} launches in {project}"), |read| {
            let mut listing = Self::paged(read, &self.stalls, &ConvoySpec::open_by_role(&address, &role.into()))?;
            // ADR 0047 N->N+1: a launch admitted before its role was stored has none in the index.
            // While the store held one at the first ask, the project's open launches without one
            // are read and judged by the role their admission names. A launch written since
            // always stores its role. Remove with the `Option` on the spec's role.
            if !self.unstored_roles(read)? {
                return Ok(listing);
            }
            let unstored =
                Self::paged_where(read, &self.stalls, &ConvoySpec::open_by_project(&address), |convoy| convoy.spec().role.is_none())?;
            listing.records.extend(unstored.records.into_iter().filter(|record| record.role() == role));
            listing.unreadable.extend(unstored.unreadable);
            Ok(listing)
        })
    }

    fn holds(&self, name: &str, home: Option<&str>) -> Result<Option<LaunchHolds>, String> {
        let home = home.unwrap_or(&self.home).to_owned();
        self.read(&format!("{name}'s holds at {home}"), |read| {
            let Some(id) = read.resolve(<Resource<Convoy> as Kind>::CODE, name, &home)? else { return Ok(None) };
            let Some(loaded) = read.load::<Resource<Convoy>>(id)? else { return Ok(None) };
            let label = loaded.value.label();
            if label == ConvoyLabel::Retired {
                return Ok(Some(LaunchHolds::Retired));
            }
            let held = holds(read, &loaded.value, &home)?;
            Ok(Some(if label == ConvoyLabel::Open { LaunchHolds::Open(held) } else { LaunchHolds::Ended(held) }))
        })
    }

    fn newest_holding(&self, role: &str, project: Option<&str>) -> Result<Option<ConvoyRecord>, String> {
        let homes = self.service.homes();
        self.read(&format!("the newest launch holding {role}"), |read| {
            // No index names a launch by its role: each launch's admission is read, and only the
            // one chosen is read whole.
            let mut newest_in: BTreeMap<String, (DateTime<Utc>, ResourceId)> = BTreeMap::new();
            for home in &homes {
                let mut after = None;
                loop {
                    let page = read.scan::<Resource<Convoy>>(home, after, PAGE)?;
                    for id in page.ids {
                        let Some(loaded) = read.load::<Resource<Convoy>>(id)? else { continue };
                        let spec = loaded.value.spec();
                        let Some(held_in) = spec.project.get(AddressKind::Project).filter(|held_in| !held_in.is_empty()) else {
                            continue;
                        };
                        if project.is_some_and(|project| project != held_in) {
                            continue;
                        }
                        let Ok(admission) = AdmissionDocument::decode(loaded.value.name(), spec.admission.value().bytes()) else {
                            continue;
                        };
                        if admission.ensure_admission.as_ref().map_or(admission.role.as_str(), |ensure| ensure.role.as_str()) != role {
                            continue;
                        }
                        let admitted = read.creation_time(id)?.to_datetime();
                        // A home's launches scan in the order written: of two admitted at one
                        // instant, the later written is the newer.
                        let newest = newest_in.entry(held_in.to_owned()).or_insert((admitted, id));
                        if admitted >= newest.0 {
                            *newest = (admitted, id);
                        }
                    }
                    after = page.next;
                    if after.is_none() {
                        break;
                    }
                }
            }
            // A plain name holds its role in one project, or names none (run 3 F6).
            if newest_in.len() > 1 {
                return Ok(Err(several_projects(role, newest_in.keys())));
            }
            let Some((_, (_, id))) = newest_in.pop_first() else { return Ok(Ok(None)) };
            let Some(loaded) = read.load::<Resource<Convoy>>(id)? else { return Ok(Ok(None)) };
            Ok(Ok(entry(read, &self.stalls, loaded, Retired::Read)?.and_then(Result::ok)))
        })?
    }

    fn at(&self, home: &str) -> Result<ConvoyListing, String> {
        self.read(&format!("at {home}"), |read| Self::scan(read, &self.stalls, home))
    }

    fn every(&self) -> Result<ConvoyListing, String> {
        let homes = self.service.homes();
        self.read("at every home", |read| {
            let mut listing = ConvoyListing::default();
            for home in &homes {
                listing.extend(Self::scan(read, &self.stalls, home)?);
            }
            Ok(listing)
        })
    }

    fn changes(&self) -> tokio::sync::broadcast::Receiver<ConvoyChange> {
        self.changes.subscribe()
    }

    fn cursor(&self) -> Option<Box<dyn ChangeCursor<ConvoyChange>>> {
        let service = Arc::clone(&self.service);
        let homes = Arc::new(move || service.homes());
        match LogCursor::start(StoreReads::new(self.service.store()), homes, followed_kinds(), std::convert::identity::<Followed>) {
            Ok(followed) => Some(Box::new(ConvoyCursor { followed, service: Arc::clone(&self.service) })),
            Err(error) => {
                tracing::warn!(%error, "the log could not be followed from here; readers read afresh");
                None
            }
        }
    }

    fn memory(&self) -> &ConvoyMemory {
        &self.memory
    }
}

/// A cursor over the launches' changes: the log's, each stall record's read as the launch it is
/// about.
struct ConvoyCursor {
    followed: LogCursor<Followed>,
    service: Arc<Service>,
}

impl ChangeCursor<ConvoyChange> for ConvoyCursor {
    fn pass(&mut self) -> Result<Vec<ConvoyChange>, String> {
        let followed = self.followed.pass()?;
        self.service
            .with_reader(|store| changes_of(&mut store.read()?, followed))
            .map_err(|error| format!("engine convoys' changes: {error}"))
    }

    fn position(&self) -> u64 {
        self.followed.position()
    }

    fn told(&self) -> Option<flotilla_resources::lifecycle_reads::Told> {
        self.followed.told()
    }

    fn read_through(&self) -> BTreeMap<String, u64> {
        self.followed.read_through()
    }

    /// Each stall record written is read as the launch it is about.
    fn since(&self, at: &BTreeMap<String, u64>) -> Result<CursorSince, String> {
        let (changed, through) = match self.followed.written_since(at)? {
            Ok(written) => written,
            Err(reason) => return Ok(CursorSince::Expired(reason)),
        };
        let changes = self
            .service
            .with_reader(|store| changes_of(&mut store.read()?, changed.into_iter().map(Followed::Changed).collect()))
            .map_err(|error| format!("engine convoys' changes: {error}"))?;
        let written = changes
            .into_iter()
            .filter_map(|change| match change {
                ConvoyChange::Changed { name, home } => Some((name, home)),
                ConvoyChange::Rescanned => None,
            })
            .collect();
        Ok(CursorSince::Changed { written, through })
    }
}

/// The launches what one pass followed changed: a stall record names the seat it is about, under
/// its launch.
fn changes_of(read: &mut Read<'_>, followed: Vec<Followed>) -> Result<Vec<ConvoyChange>, StoreError> {
    let (convoy, awaiting) = (<Resource<Convoy> as Kind>::CODE, <Resource<AwaitingReply> as Kind>::CODE);
    let mut out = Vec::new();
    for followed in followed {
        match followed {
            Followed::Changed(identity) if identity.kind == convoy => {
                out.push(ConvoyChange::Changed { name: identity.name, home: identity.home })
            }
            Followed::Changed(identity) => {
                let Some(id) = read.resolve(awaiting, &identity.name, &identity.home)? else { continue };
                let Some(loaded) = read.load::<Resource<AwaitingReply>>(id)? else { continue };
                if let Some(launch) = stall_launch(loaded.value.spec()) {
                    out.push(ConvoyChange::Changed { name: launch.to_owned(), home: identity.home });
                }
            }
            Followed::Rescan(_) => out.push(ConvoyChange::Rescanned),
        }
    }
    Ok(out)
}

/// The launch a stall record is about, when it is about a convoy or one of its seats.
fn stall_launch(spec: &AwaitingReplySpec) -> Option<&str> {
    (spec.kind == STALL).then_some(())?;
    spec.subject.as_ref()?.get(AddressKind::Convoy)
}

fn time(at: Timestamp) -> DateTime<Utc> {
    at.to_datetime().unwrap_or(DateTime::UNIX_EPOCH)
}

/// When the write at `version` of resource `id` homed at `home` was made: its change's time.
fn written_at(
    read: &mut Read<'_>,
    id: flotilla_schema_sqlite::ResourceId,
    home: &str,
    version: u64,
) -> Result<Option<Timestamp>, StoreError> {
    let Some(event) = read.changes(id, version.saturating_sub(1), 1)?.into_iter().next() else { return Ok(None) };
    Ok(read.change(home, event.change)?.map(|change| change.at))
}

/// What the log at `home` records of launch `convoy`'s (resource `id`) promises beyond its
/// record: each submission's write time, the Reject, Keep or Retract that settled a submission,
/// and each Retract's reason. Entries this store does not hold (a replica restored from a later snapshot)
/// leave their values absent.
pub(crate) fn promise_history(
    read: &mut Read<'_>,
    id: ResourceId,
    home: &str,
    convoy: &Resource<Convoy>,
) -> Result<map::PromiseHistory, StoreError> {
    let mut history = map::PromiseHistory::default();
    // Each promise's submission rows, by the home sequence that wrote them.
    let mut written: BTreeMap<PromiseId, Vec<u64>> = BTreeMap::new();
    for row in convoy.spec().promises.iter() {
        let promise = &row.record;
        let mut times = Vec::new();
        for submission in promise.submissions.iter() {
            written.entry(promise.id).or_default().push(submission.version);
            times.push(written_at(read, id, home, submission.version)?.map(time));
        }
        history.submitted.insert(promise.id, times);
    }
    // The submission a verdict at `seq` settled: the promise's newest written before it.
    let settled =
        |promise: PromiseId, seq: u64| written.get(&promise).and_then(|versions| versions.iter().rposition(|version| *version < seq));
    // The launch's own log, paged by the version each entry left.
    let mut entries = Vec::new();
    loop {
        let page = read.changes(id, entries.last().map_or(0, |entry: &Event| entry.home_seq), 64)?;
        if page.is_empty() {
            break;
        }
        entries.extend(page);
    }
    for entry in entries {
        let Some(edge) = entry.arguments::<ConvoyEdge>().transpose()? else { continue };
        let Some(change) = read.change(home, entry.change)? else { continue };
        let verdict = |accepted: bool, who: String, why: String| SubmissionVerdict { accepted, who, at: time(change.at), why };
        match edge {
            ConvoyEdge::Reject(reject) => {
                if let Some(position) = settled(reject.promise, entry.home_seq) {
                    // The Reject edge records no reason.
                    history.verdicts.insert((reject.promise, position), verdict(false, change.writer.clone(), "rejected".into()));
                }
            }
            ConvoyEdge::Keep(Keep::Observed { promise, submission }) => {
                if let Some(position) = usize::try_from(submission).ok().and_then(|number| number.checked_sub(1)) {
                    history.verdicts.insert((promise, position), verdict(true, change.writer.clone(), "observed".into()));
                }
            }
            ConvoyEdge::Keep(Keep::Verdict { promise, by, reason, .. }) => {
                if let Some(position) = settled(promise, entry.home_seq) {
                    history.verdicts.insert((promise, position), verdict(true, by.role.into(), reason));
                }
            }
            ConvoyEdge::Retract(retract) => {
                // A retraction settles a submission no earlier verdict did: the decider's refusal.
                if let Some(position) = settled(retract.promise, entry.home_seq) {
                    history
                        .verdicts
                        .entry((retract.promise, position))
                        .or_insert_with(|| verdict(false, retract.by.role.to_string(), retract.reason.clone()));
                }
                history.retractions.insert(retract.promise, retract.reason);
            }
            _ => {}
        }
    }
    Ok(history)
}

/// How an abandoned launch ended, by its cause.
fn end_of(cause: AbandonCause, reason: String) -> ConvoyEnd {
    match cause {
        AbandonCause::Failed => ConvoyEnd::Failed { reason },
        AbandonCause::Operator => ConvoyEnd::Abandoned { reason },
    }
}

/// The edges whose entry tells how a launch ended.
const END_EDGES: [ConvoyEdgeKind; 2] = [ConvoyEdgeKind::Deliver, ConvoyEdgeKind::Abandon];

/// The edges whose newest entry a snapshot of launch `snapshot` carries: a retired launch's end,
/// which its record no longer holds, so a replica reads how it ended as its home does.
pub(crate) fn carried_ends(snapshot: &Snapshot) -> Result<Vec<Code>, StoreError> {
    Ok(match snapshot.decode::<Resource<Convoy>>()?.state() {
        ConvoyState::Retired => END_EDGES.iter().map(|edge| edge.code()).collect(),
        _ => Vec::new(),
    })
}

/// How retired launch `id`, homed at `home`, ended, and when: its Deliver or Abandon entry, logged
/// here or carried by the snapshot it was restored from. None where this store does not hold it.
fn end_entry(read: &mut Read<'_>, id: ResourceId, home: &str) -> Result<Option<(ConvoyEnd, Timestamp)>, StoreError> {
    let mut last: Option<Event> = None;
    for edge in END_EDGES {
        if let Some(entry) = read.last_edge(id, &edge.code())? {
            if last.as_ref().is_none_or(|held| entry.home_seq > held.home_seq) {
                last = Some(entry);
            }
        }
    }
    let Some(entry) = last else { return Ok(None) };
    let end = match entry.arguments::<ConvoyEdge>().transpose()? {
        Some(ConvoyEdge::Deliver(deliver)) => ConvoyEnd::Delivered { disposition: deliver.disposition },
        Some(ConvoyEdge::Abandon(abandon)) => end_of(abandon.cause, abandon.reason),
        _ => return Ok(None),
    };
    let Some(change) = read.change(home, entry.change)? else { return Ok(None) };
    Ok(Some((end, change.at)))
}

/// `convoy`, held at `home` at `version`, as a read by its name takes it, a retired one with how
/// it ended; one that cannot be read is an error naming why.
fn record(read: &mut Read<'_>, stalls: &OpenAwaiting, loaded: Loaded<Resource<Convoy>>) -> Result<Option<ConvoyRecord>, StoreError> {
    entry(read, stalls, loaded, Retired::Read)?.transpose().map_err(|unreadable| StoreError::Stream(unreadable.reason))
}

/// What a read does with a retired launch.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Retired {
    /// Reads it, with how it ended from its end edge's log entry: a read by name.
    Read,
    /// Leaves it out: a listing, which reads no log entry for it.
    Skip,
}

/// The launch `loaded` as its readers take it, or as unreadable where what it holds does not
/// read. A retired one is read or left out as `retired` says. The store's own failures are errors.
/// Each seat's stall is read from `stalls`.
fn entry(
    read: &mut Read<'_>,
    stalls: &OpenAwaiting,
    loaded: Loaded<Resource<Convoy>>,
    retired: Retired,
) -> Result<Option<Result<ConvoyRecord, UnreadableLaunch>>, StoreError> {
    let Loaded { id, home, version, value: convoy, .. } = loaded;
    let held = |end: ConvoyEnd, at: Timestamp| Some(Ending::Held(end, time(at)));
    let ended = match convoy.state() {
        ConvoyState::Open { .. } => None,
        ConvoyState::Delivered { disposition, .. } => held(ConvoyEnd::Delivered { disposition: disposition.to_string() }, convoy.since()),
        ConvoyState::Abandoned { cause, reason, .. } => held(end_of(*cause, reason.to_string()), convoy.since()),
        ConvoyState::Retired if retired == Retired::Skip => return Ok(None),
        // Retired is ended. A replica restored from a snapshot taken after the end may not hold
        // the entry saying how: it reads as ended, how not held here.
        ConvoyState::Retired => Some(end_entry(read, id, &home)?.map_or(Ending::NotHeld, |(end, at)| Ending::Held(end, time(at)))),
    };
    let is_retired = matches!(convoy.state(), ConvoyState::Retired);
    let home = home.as_str();
    let spec = convoy.spec();
    let admitted_at = read.creation_time(id)?.to_datetime();
    let unreadable = |reason: String| UnreadableLaunch {
        name: convoy.name().to_owned(),
        home: home.to_owned(),
        version,
        launch_of: spec.launch_of.to_string(),
        launch: spec.launch,
        project: spec.project.get(AddressKind::Project).unwrap_or_default().to_owned(),
        workflow_ref: spec.workflow_ref.to_string(),
        created_at: admitted_at,
        reason,
    };
    let admission = match AdmissionDocument::decode(convoy.name(), spec.admission.value().bytes()) {
        Ok(admission) => admission,
        Err(error) => return Ok(Some(Err(unreadable(format!("convoy {}'s admission: {error}", convoy.name()))))),
    };

    let status = ConvoyStatus { workflow_snapshot: Some(admission.workflow_snapshot.clone()), ..ConvoyStatus::default() };
    let crews = map::Crews::of(&status);
    let crew_of = |seat: &flotilla_state_machines::machines::convoy::SeatName| match crews.crew(seat) {
        Some((work, role)) => (work.to_owned(), role.to_owned()),
        None => (seat.seat.to_string(), seat.role.to_string()),
    };

    let project = spec.project.clone();
    let mut seats: BTreeMap<String, BTreeMap<String, SeatRecord>> = BTreeMap::new();
    for row in spec.seats.iter() {
        let seat = &row.record;
        let name = seat.name();
        let (work, role) = crew_of(&name);
        // A template promise keeps the seat it was declared for in its label through a Reassign:
        // a seat whose declared deliverable another seat now owns handed its work back, as does
        // one a handoff fanned out under.
        let declared = format!("template/{}/", map::seat_key(&name));
        let handed_back = spec.promises.iter().any(|row| {
            let promise = &row.record;
            promise.source == PromiseSource::Template && promise.label.starts_with(&declared) && promise.owner != name
        }) || spec.seats.iter().any(|row| row.record.parent.as_ref() == Some(&name));
        let subject = match seat_address(&project, convoy.name(), &seat.role) {
            Ok(subject) => subject,
            Err(error) => return Ok(Some(Err(unreadable(format!("convoy {}'s seat {}: {error}", convoy.name(), seat.role))))),
        };
        let kept_at = spec
            .promises
            .iter()
            .map(|row| &row.record)
            .filter(|promise| promise.owner == name && promise.progress.value == Progress::Kept)
            .map(|promise| time(promise.progress.since))
            .max();
        let record = SeatRecord { failed: seat.failed.as_deref().map(String::from), handed_back, stalled: stalls.stall(&subject), kept_at };
        seats.entry(work).or_default().insert(role, record);
    }

    let mut subjects = Vec::new();
    let mut unlinked = Vec::new();
    for row in spec.subjects.iter() {
        let link = &row.record;
        let Ok(subject) = subject_for(&link.subject) else {
            tracing::debug!(convoy = %convoy.name(), subject = %link.subject, "a linked subject is no change request or issue");
            continue;
        };
        if link.unlinked {
            unlinked.push(subject);
            continue;
        }
        let at = written_at(read, id, home, row.version)?.map(time).unwrap_or(admitted_at);
        let relationship = match link.subject.kind() {
            AddressKind::Issue => Relationship::WorksOn,
            _ => Relationship::Produces,
        };
        let source = match link.source {
            LinkSource::Claim => SubjectDiscoverySource::Claim,
            LinkSource::Operator => SubjectDiscoverySource::Operator,
            LinkSource::Relay => SubjectDiscoverySource::Relay,
            LinkSource::Branch => SubjectDiscoverySource::Branch,
        };
        subjects.push(DiscoveredSubject { subject, relationship, sources: vec![SubjectDiscovery { source, at }] });
    }
    // A relink after an unlink appends another row: the subject is linked again.
    unlinked.retain(|subject| !subjects.iter().any(|linked| linked.subject == *subject));

    Ok(Some(Ok(ConvoyRecord {
        home: home.to_owned(),
        version,
        launch_of: spec.launch_of.to_string(),
        launch: spec.launch,
        project: project.get(AddressKind::Project).unwrap_or_default().to_owned(),
        workflow_ref: spec.workflow_ref.to_string(),
        admitted_at,
        ended,
        retired: is_retired,
        seats,
        promises: map::old_promises(&convoy, &crews, None),
        subjects,
        unlinked,
        admission,
        name: convoy.name().to_owned(),
    })))
}
