//! The engine's convoys as their readers take them (#3108): [`ConvoyRecords`] over the decided
//! store.
//!
//! Each launch is read keyed, by index or by scan at its home, and mapped into a
//! [`ConvoyRecord`]: its seats and promises under their old crews `(work, role)` by the one
//! mapping in [`super::convoy_map`], its admission time and its links' times from the log, and
//! each seat's stall from the open stall records about it, as [`OpenAwaiting`] reads
//! them. This home's launches and other homes' replicas read the same way.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use chrono::{DateTime, Utc};
use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_store::{
    follow::Followed,
    unreadable::Unreadable,
    views::{Found, ResourceLog, ViewCursor, ViewRead, Views},
    watch::EngineWatch,
};
use flotilla_engine_store::{
    store::{Snapshot, StoreError},
    stream::Service,
};
use flotilla_protocol::Relationship;
use flotilla_resources::{
    address::subject_for,
    convoy::{
        admission::AdmissionDocument,
        engine::{seat_address, split_launch, CrewRelaunch, RelaunchCause as OldCause},
    },
    convoy_records::{
        placement_of, several_projects, ConvoyEnd, ConvoyListing, ConvoyMemory, ConvoyRecord, ConvoyRecords, Ending, LaunchHolds,
        ListedConvoy, Over, PlacementListing, SeatRecord, UnreadableLaunch,
    },
    lifecycle_reads::RecordChange,
    lifecycle_reads::{ChangeCursor, CursorSince},
    promises::SubmissionVerdict,
    relaunches::launch_name,
    DiscoveredSubject, StandingConfiguration, SubjectDiscovery, SubjectDiscoverySource,
};
use flotilla_schema::{
    read::EngineRead, reads::operation, Code, CodeEnum, CreatedAt, Event, Identity, IndexQuery, Kind, KindCode, ReadError, Timestamp,
};
use flotilla_state_machines::{
    machines::{
        awaiting_reply::AwaitingReply,
        convoy::{
            AbandonCause, Convoy, ConvoyEdge, ConvoyEdgeKind, ConvoyLabel, ConvoySpec, ConvoyState, Keep, LinkSource, Progress, PromiseId,
            PromiseSource, RelaunchCause, SeatName,
        },
    },
    Resource,
};

use super::{
    convoy_map as map,
    convoys::newest_launch,
    holds::{holds, HoldsError},
    reads::{self, in_place, Holding},
};
use flotilla_engine_messages::awaiting::OpenAwaiting;
use tracing::Instrument;

/// How many changes a slow follower may fall behind by. One that lags rereads everything, and as
/// sixty convoys start at once the slowest is this far behind.
const CHANGES: usize = 256;

/// The [`ConvoyRecords`] port over one decided store, read from its views.
pub struct EngineConvoyRecords {
    home: String,
    service: Arc<Service>,
    views: Views,
    memory: Arc<ConvoyMemory>,
    /// Every home's open AwaitingReply records, which say which seats are stalled.
    stalls: Arc<OpenAwaiting>,
    changes: tokio::sync::broadcast::Sender<RecordChange>,
    _changes_held: rigging_alloc::held::Claim,
    /// When the open launches' links were written.
    linked: LinkTimes,
    /// Whether the views held an open launch without a stored role when first asked: one admitted
    /// before the role was stored. Part of shim `convoy-unstored-role`.
    unstored_roles: Arc<std::sync::OnceLock<bool>>,
}

/// The kinds a launch's changes are read from: its own record and the stall records about its
/// seats.
fn followed_kinds() -> [KindCode; 2] {
    [<Resource<Convoy> as Kind>::CODE, <Resource<AwaitingReply> as Kind>::CODE]
}

type Launch = Found<Resource<Convoy>>;

impl EngineConvoyRecords {
    /// The port at `home` over `service`'s views, with the home's notes in `memory`, which its
    /// writers share, and the store's open AwaitingReply records in `stalls`. Whether the views
    /// hold an open launch without a stored role is read here, at startup (shim
    /// `convoy-unstored-role`). Blocking when it opens the views.
    pub fn new(home: &str, service: Arc<Service>, memory: Arc<ConvoyMemory>, stalls: Arc<OpenAwaiting>) -> Result<Self, String> {
        let views = Views::of(&service.store()).map_err(|error| format!("engine convoys' views: {error}"))?;
        let (changes, _changes_held) =
            rigging_alloc::held::made("record changes being told", || tokio::sync::broadcast::channel(CHANGES).0);
        let records = Self {
            home: home.to_owned(),
            service,
            views,
            memory,
            stalls,
            changes,
            _changes_held,
            linked: LinkTimes::default(),
            unstored_roles: Arc::default(),
        };
        // Read here, at startup, so no role read pays for the scan.
        records.unstored_roles(&records.read()?)?;
        Ok(records)
    }

    /// Follows the convoys' records and the stall records about their seats in the store's log,
    /// at every home, telling [`ConvoyRecords::changes`] of each. It runs at the store's commits.
    pub fn follow(&self) -> Result<tokio::task::JoinHandle<()>, String> {
        let mut watch = EngineWatch::start(Arc::clone(&self.service), followed_kinds()).map_err(|error| error.to_string())?;
        let (views, changes) = (self.views.clone(), self.changes.clone());
        let following = async move {
            loop {
                watch.woken().await;
                let followed = watch.take();
                match views.read() {
                    // No follower is no reason to stop: one may subscribe later.
                    Ok(read) => changes_of(&read, followed).into_iter().for_each(|change| drop(changes.send(change))),
                    Err(error) => tracing::warn!(%error, "the convoys' changes could not be read; a reader rereads at its next pass"),
                }
            }
        };
        Ok(tokio::spawn(following.instrument(operation("convoy changes"))))
    }

    /// [`entry`] over this port's views and what it holds of them.
    fn entry(&self, launch: Launch, retired: Retired) -> Result<Option<Result<ConvoyRecord, UnreadableLaunch>>, StoreError> {
        entry(&self.views, &self.stalls, &self.linked, launch, retired)
    }

    /// Whether an open launch at any home was held without a stored role when first asked. Part of
    /// shim `convoy-unstored-role`.
    fn unstored_roles(&self, read: &ViewRead) -> Result<bool, String> {
        if let Some(unstored) = self.unstored_roles.get() {
            return Ok(*unstored);
        }
        let unstored = reads::unstored_roles(&read.in_place()).map_err(|error| format!("engine convoys: {error}"))?;
        Ok(*self.unstored_roles.get_or_init(|| unstored))
    }

    /// The launches `named` by home and name, each read whole; retired ones as `retired` says. One
    /// whose record cannot be read is listed as unreadable, so it neither hides the others nor reads
    /// as absent.
    fn listing_of(&self, read: &ViewRead, named: Vec<(String, String)>, retired: Retired) -> Result<ConvoyListing, String> {
        let mut listing = ConvoyListing::default();
        for (home, name) in named {
            if let Some(unreadable) = read.unreadable(<Resource<Convoy> as Kind>::CODE, &name, &home) {
                listing.unreadable.push(undecoded(unreadable));
                continue;
            }
            let failed = |error| format!("engine convoys {name} at {home}: {error}");
            let Some(launch) = read.found(&name, &home).map_err(failed)? else { continue };
            match self.entry(launch, retired).map_err(failed)? {
                Some(Ok(record)) => listing.records.push(record),
                Some(Err(unreadable)) => listing.unreadable.push(unreadable),
                None => {}
            }
        }
        Ok(listing)
    }

    /// The launches `query` selects at every home, retired ones left out before any is read whole.
    fn indexed(&self, what: &str, query: IndexQuery<'_, ConvoySpec>) -> Result<ConvoyListing, String> {
        let read = self.read()?;
        let named = reads::unretired_of(&read.in_place(), query).map_err(|error| format!("engine convoys {what}: {error}"))?;
        self.listing_of(&read, named, Retired::Skip)
    }

    /// Every launch not retired, at `home` or at every home.
    fn unretired_listing(&self, home: Option<&str>) -> Result<ConvoyListing, String> {
        let read = self.read()?;
        let named = reads::unretired_names(&read.in_place(), home).map_err(|error| format!("engine convoys: {error}"))?;
        self.listing_of(&read, named, Retired::Skip)
    }

    /// The views as of now, this home's writes in them.
    fn read(&self) -> Result<ViewRead, String> {
        self.views.read().map_err(|error| format!("engine convoys: {error}"))
    }

    fn record(&self, launch: Launch) -> Result<Option<ConvoyRecord>, String> {
        let name = launch.name.clone();
        self.entry(launch, Retired::Read)
            .map_err(|error| format!("engine convoys {name}: {error}"))?
            .transpose()
            .map_err(|unreadable| format!("engine convoys {name}: {}", unreadable.reason))
    }
}

impl ConvoyRecords for EngineConvoyRecords {
    fn codes(&self) -> Vec<KindCode> {
        followed_kinds().to_vec()
    }

    fn home(&self) -> &str {
        &self.home
    }

    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<ConvoyRecord>, String> {
        let home = home.unwrap_or(&self.home);
        let launch = self.read()?.found::<Resource<Convoy>>(name, home).map_err(|error| format!("engine convoys: {error}"))?;
        launch.map_or(Ok(None), |launch| self.record(launch))
    }

    fn named(&self, name: &str, home: Option<&str>) -> Result<ConvoyListing, String> {
        let read = self.read()?;
        let homes = read.homes().filter(|held| home.is_none_or(|home| home == *held));
        let named = homes.map(|home| (home.to_owned(), name.to_owned())).collect();
        self.listing_of(&read, named, Retired::Read)
    }

    fn copies(&self, name: &str) -> Result<Vec<ListedConvoy>, String> {
        in_place(&self.service, |read| reads::copies(read, name))?.map_err(|error| format!("engine convoys {name}: {error}"))
    }

    fn archived(&self, name: &str, home: &str) -> Result<bool, String> {
        let identity = Identity { kind: <Resource<Convoy> as Kind>::CODE, name: name.to_owned(), home: home.to_owned() };
        self.service
            .with_reader(|store| flotilla_engine_store::archive::archived(&mut store.read()?, &identity))
            .map_err(|error| format!("engine convoys {name} at {home}'s archive: {error}"))
    }

    fn newest(&self, of: &str, project: &str, home: Option<&str>) -> Result<Option<ConvoyRecord>, String> {
        let home = home.unwrap_or(&self.home);
        let project = Address::project(project).map_err(|error| format!("project `{project}`: {error}"))?;
        let query = ConvoySpec::by_launch(&project, of);
        let newest = self.read()?.select_at(&query, home).and_then(newest_launch);
        let newest = newest.map_err(|error| format!("engine convoys newest launch of {of} at {home}: {error}"))?;
        newest.map_or(Ok(None), |launch| self.record(launch))
    }

    fn placements(&self, name: Option<&str>) -> Result<PlacementListing<Over>, String> {
        let placed = in_place(&self.service, |read| reads::placements(read, name))?;
        let mut listing = PlacementListing { placements: Vec::new(), unreadable: Vec::new() };
        for placed in placed.map_err(|error| format!("engine convoys' placements: {error}"))? {
            match placed {
                Ok(placement) => listing.placements.push(placement),
                // Read whole, for why it does not read.
                Err((home, name)) => {
                    let ConvoyListing { records, unreadable } = self.named(&name, Some(&home))?;
                    let over = |record: &ConvoyRecord| if record.ended.is_some() { Over::Ended } else { Over::AsItsWorksRead };
                    listing.placements.extend(records.iter().map(|record| placement_of(record, over(record))));
                    listing.unreadable.extend(unreadable);
                }
            }
        }
        Ok(listing)
    }

    fn open(&self) -> Result<ConvoyListing, String> {
        let read = self.read()?;
        let named = reads::open_names(&read.in_place()).map_err(|error| format!("engine convoys: {error}"))?;
        self.listing_of(&read, named, Retired::Skip)
    }

    fn open_in(&self, project: &str) -> Result<ConvoyListing, String> {
        let address = Address::project(project).map_err(|error| format!("project `{project}`: {error}"))?;
        self.indexed(&format!("open launches in {project}"), ConvoySpec::open_by_project(&address))
    }

    fn of_project(&self, project: &str) -> Result<ConvoyListing, String> {
        let address = Address::project(project).map_err(|error| format!("project `{project}`: {error}"))?;
        self.indexed(&format!("launches in {project}"), ConvoySpec::of_project(&address))
    }

    fn linked_to(&self, subject: &Address) -> Result<ConvoyListing, String> {
        self.indexed(&format!("launches linked to {subject}"), ConvoySpec::linked_to(subject))
    }

    fn launches_of(&self, of: &str, project: &str) -> Result<ConvoyListing, String> {
        let address = Address::project(project).map_err(|error| format!("project `{project}`: {error}"))?;
        self.indexed(&format!("launches of {of} in {project}"), ConvoySpec::by_launch(&address, of))
    }

    fn open_of_role(&self, project: &str, role: &str) -> Result<ConvoyListing, String> {
        let address = Address::project(project).map_err(|error| format!("project `{project}`: {error}"))?;
        let mut listing = self.indexed(&format!("open {role} launches in {project}"), ConvoySpec::open_by_role(&address, role))?;
        // Shim `convoy-unstored-role`: a launch admitted before its role was stored has none in the index.
        // While one was held at the first ask, the project's open launches without one
        // are read and judged by the role their admission names. A launch written since
        // always stores its role.
        let read = self.read()?;
        if !self.unstored_roles(&read)? {
            return Ok(listing);
        }
        let open = reads::open_without_role(&read.in_place(), &address);
        let open = open.map_err(|error| format!("engine convoys open launches in {project} without a role: {error}"))?;
        let unstored = self.listing_of(&read, open, Retired::Skip)?;
        listing.records.extend(unstored.records.into_iter().filter(|record| record.role() == role));
        listing.unreadable.extend(unstored.unreadable);
        Ok(listing)
    }

    fn holds(&self, name: &str, home: Option<&str>) -> Result<Option<LaunchHolds>, String> {
        let home = home.unwrap_or(&self.home);
        let held = in_place(&self.service, |read| {
            let Some(launch) = read.get::<ConvoySpec>(name, home)? else { return Ok(None) };
            Ok(Some(match launch.get(ConvoySpec::STATE)? {
                ConvoyLabel::Open => LaunchHolds::Open(holds(read, &launch)?),
                ConvoyLabel::Delivered | ConvoyLabel::Abandoned => LaunchHolds::Ended(holds(read, &launch)?),
                ConvoyLabel::Retired => LaunchHolds::Retired,
            }))
        })?;
        held.map_err(|error: HoldsError| format!("engine convoys {name}'s holds at {home}: {error}"))
    }

    fn over(&self, name: &str) -> Result<Option<(String, Over)>, String> {
        in_place(&self.service, |read| reads::over_named(read, name, &self.home))?
            .map_err(|error| format!("engine convoys {name}: {error}"))
    }

    fn holds_vessel(&self, works_over: &dyn Fn(&str, &str) -> Result<bool, String>) -> Result<bool, String> {
        in_place(&self.service, |read| {
            reads::holds_vessel(read, &self.home, |name, home| works_over(name, home).map_err(ReadError::Storage))
        })?
        .map_err(|error| format!("engine vessels: {error}"))
    }

    fn unretired(&self) -> Result<Vec<ListedConvoy>, String> {
        in_place(&self.service, |read| reads::unretired(read))?.map_err(|error| format!("engine convoys: {error}"))
    }

    fn newest_holding(&self, role: &str, project: Option<&str>) -> Result<Option<ConvoyRecord>, String> {
        let read = self.read()?;
        let failed = |error: &dyn std::fmt::Display| format!("engine convoys the newest launch holding {role}: {error}");
        let holding = reads::holding(&read.in_place(), read.homes(), role, project).map_err(|error| failed(&error))?;
        // Of two admitted at one instant, the later written is the newer. Only the one chosen is read
        // whole.
        let arrival = |launch: &Holding| read.arrival(<Resource<Convoy> as Kind>::CODE, &launch.name, &launch.home);
        let newest = holding.iter().max_by_key(|launch| (launch.created, launch.project.is_err(), arrival(launch)));
        // One that may hold the role and may be the newest is not passed over.
        if let Some(Err(error)) = newest.map(|launch| &launch.project) {
            return Err(failed(error));
        }
        // A plain name holds its role in one project, or names none (run 3 F6).
        let projects: BTreeSet<&String> = holding.iter().filter_map(|launch| launch.project.as_ref().ok()).collect();
        if projects.len() > 1 {
            return Err(several_projects(role, projects));
        }
        let Some(newest) = newest else { return Ok(None) };
        let launch = read.found(&newest.name, &newest.home).map_err(|error| failed(&error))?;
        let record = launch.map(|launch| self.entry(launch, Retired::Read)).transpose().map_err(|error| failed(&error))?;
        Ok(record.flatten().and_then(Result::ok))
    }

    fn at(&self, home: &str) -> Result<ConvoyListing, String> {
        self.unretired_listing(Some(home))
    }

    fn every(&self) -> Result<ConvoyListing, String> {
        let listing = self.unretired_listing(None)?;
        self.memory.set_unreadable(listing.unreadable.len() as u64);
        Ok(listing)
    }

    fn failed_since(&self, since: DateTime<Utc>) -> Result<Vec<ConvoyRecord>, String> {
        let read = self.read()?;
        // Only one that failed since then is read whole: a retired one's log says how it ended.
        let since = CreatedAt::from_datetime(&since);
        let named = reads::may_have_failed_since(&read.in_place(), read.homes(), since);
        let mut failed = Vec::new();
        for (home, name, retired) in named.map_err(|error| format!("engine convoys: {error}"))? {
            let identity = Identity { kind: <Resource<Convoy> as Kind>::CODE, name, home };
            let ended = retired.then(|| self.views.history(&identity, end_entry)).transpose();
            let ended = ended.map_err(|error| format!("engine convoys {} at {}: {error}", identity.name, identity.home))?;
            if ended.is_none_or(|end| matches!(end, Some((ConvoyEnd::Failed { .. }, _)))) {
                failed.push((identity.home, identity.name));
            }
        }
        Ok(self.listing_of(&read, failed, Retired::Read)?.records)
    }

    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        self.changes.subscribe()
    }

    fn cursor(&self) -> Option<Box<dyn ChangeCursor<RecordChange>>> {
        match ViewCursor::start(self.views.clone(), followed_kinds()) {
            Ok(followed) => Some(Box::new(ConvoyCursor { followed })),
            Err(error) => {
                tracing::warn!(%error, "the views could not be followed from here; readers read afresh");
                None
            }
        }
    }

    fn memory(&self) -> &ConvoyMemory {
        &self.memory
    }
}

/// A cursor over the launches' changes: the views', each stall record's read as the launch it is
/// about.
struct ConvoyCursor {
    followed: ViewCursor,
}

impl ChangeCursor<RecordChange> for ConvoyCursor {
    fn pass(&mut self) -> Result<Vec<RecordChange>, String> {
        let (read, followed) = self.followed.pass().map_err(|error| format!("engine convoys' changes: {error}"))?;
        Ok(changes_of(&read, followed))
    }

    fn position(&self) -> u64 {
        self.followed.position()
    }

    fn told(&self) -> Option<flotilla_resources::lifecycle_reads::Told> {
        let counted = self.followed.counted();
        Some(flotilla_resources::lifecycle_reads::Told::new(move || counted.current()))
    }

    fn read_through(&self) -> BTreeMap<String, u64> {
        self.followed.read_through()
    }

    /// Each stall record written is read as the launch it is about.
    fn since(&self, at: &BTreeMap<String, u64>) -> Result<CursorSince, String> {
        let (read, since) = self.followed.since(at).map_err(|error| format!("engine convoys' changes: {error}"))?;
        let since = match since {
            Ok(since) => since,
            Err(reason) => return Ok(CursorSince::Expired(reason)),
        };
        let written = changes_of(&read, since.changed.into_iter().map(Followed::Changed).collect())
            .into_iter()
            .filter_map(|change| match change {
                RecordChange::Changed { name, home } => Some((name, home)),
                RecordChange::Rescanned => None,
            })
            .collect();
        Ok(CursorSince::Changed { written, through: since.through })
    }
}

/// The launches what one pass followed changed: a stall record names the seat it is about, under
/// its launch, as `read` holds it.
fn changes_of(read: &ViewRead, followed: Vec<Followed>) -> Vec<RecordChange> {
    let convoy = <Resource<Convoy> as Kind>::CODE;
    let mut out = Vec::new();
    for followed in followed {
        match followed {
            Followed::Changed(identity) if identity.kind == convoy => {
                out.push(RecordChange::Changed { name: identity.name, home: identity.home })
            }
            Followed::Changed(identity) => {
                match reads::stalled_convoy(&read.in_place(), &identity.name, &identity.home) {
                    Ok(Some(launch)) => out.push(RecordChange::Changed { name: launch, home: identity.home }),
                    Ok(None) => {}
                    // Which launch it is about is not known.
                    Err(_) => out.push(RecordChange::Rescanned),
                }
            }
            Followed::Rescan(_) => out.push(RecordChange::Rescanned),
        }
    }
    out
}

fn time(at: Timestamp) -> DateTime<Utc> {
    at.to_datetime().unwrap_or(DateTime::UNIX_EPOCH)
}

/// When the write at `version` of a resource was made, as its own `log` holds it: its change's
/// time.
fn written_at(log: &mut dyn ResourceLog, version: u64) -> Result<Option<Timestamp>, StoreError> {
    let Some(event) = log.entries(version.saturating_sub(1), 1)?.into_iter().next() else { return Ok(None) };
    Ok(log.change(event.change)?.map(|change| change.at))
}

/// When each open launch's links were written, by home and name, then by the version that wrote
/// them. An entry's time never changes, so one read is kept; one the log does not hold is asked for
/// again. Reading a new time lets go of the launches that have retired or left the views since.
#[derive(Default)]
struct LinkTimes(Mutex<BTreeMap<(String, String), BTreeMap<u64, Timestamp>>>);

impl LinkTimes {
    /// The times of `versions` of launch `identity`, reading its log only for those not held.
    fn of(&self, views: &Views, identity: &Identity, retired: bool, versions: &[u64]) -> Result<BTreeMap<u64, Timestamp>, StoreError> {
        let key = (identity.home.clone(), identity.name.clone());
        let mut times = self.held().get(&key).cloned().unwrap_or_default();
        let known = times.len();
        let missing: Vec<u64> = versions.iter().copied().filter(|version| !times.contains_key(version)).collect();
        if !missing.is_empty() {
            views.history(identity, |log| {
                for version in missing {
                    if let Some(at) = written_at(log, version)? {
                        times.insert(version, at);
                    }
                }
                Ok(())
            })?;
        }
        if times.len() > known && !retired {
            let read = views.read()?;
            let mut held = self.held();
            held.retain(|(home, name), _| {
                let launch = read.in_place().get::<ConvoySpec>(name, home).ok().flatten().map(|launch| launch.get(ConvoySpec::STATE));
                launch.is_some_and(|state| state.is_ok_and(|state| state != ConvoyLabel::Retired))
            });
            held.insert(key, times.clone());
        }
        Ok(times)
    }

    fn held(&self) -> MutexGuard<'_, BTreeMap<(String, String), BTreeMap<u64, Timestamp>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// When `seat`'s newest Fail verdict was written, as launch's own `log` holds it: its last FailSeat
/// entry naming the seat. None where the log holds none (a replica restored from a later
/// snapshot).
fn failed_at(log: &mut dyn ResourceLog, seat: &SeatName) -> Result<Option<Timestamp>, StoreError> {
    let mut at = None;
    let mut from = 0;
    loop {
        let page = log.entries(from, 64)?;
        let Some(last) = page.last() else { break };
        from = last.home_seq;
        for entry in page {
            let Some(ConvoyEdge::FailSeat(fail)) = entry.arguments::<ConvoyEdge>().transpose()? else { continue };
            if fail.seat == *seat {
                at = log.change(entry.change)?.map(|change| change.at).or(at);
            }
        }
    }
    Ok(at)
}

/// What launch `convoy`'s own `log` records of its promises beyond its record: each submission's
/// write time, the Reject, Keep or Retract that settled a submission, and each Retract's reason.
/// Entries the log does not hold (a replica restored from a later snapshot) leave their values
/// absent.
pub(crate) fn promise_history(log: &mut dyn ResourceLog, convoy: &Resource<Convoy>) -> Result<map::PromiseHistory, StoreError> {
    let mut history = map::PromiseHistory::default();
    // Each promise's submission rows, by the home sequence that wrote them.
    let mut written: BTreeMap<PromiseId, Vec<u64>> = BTreeMap::new();
    for row in convoy.spec().promises.iter() {
        let promise = &row.record;
        let mut times = Vec::new();
        for submission in promise.submissions.iter() {
            written.entry(promise.id).or_default().push(submission.version);
            times.push(written_at(log, submission.version)?.map(time));
        }
        history.submitted.insert(promise.id, times);
    }
    // The submission a verdict at `seq` settled: the promise's newest written before it.
    let settled =
        |promise: PromiseId, seq: u64| written.get(&promise).and_then(|versions| versions.iter().rposition(|version| *version < seq));
    // The launch's own log, paged by the version each entry left.
    let mut entries = Vec::new();
    loop {
        let page = log.entries(entries.last().map_or(0, |entry: &Event| entry.home_seq), 64)?;
        if page.is_empty() {
            break;
        }
        entries.extend(page);
    }
    for entry in entries {
        let Some(edge) = entry.arguments::<ConvoyEdge>().transpose()? else { continue };
        let Some(change) = log.change(entry.change)? else { continue };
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

/// The relaunches of a standing convoy's crew its own `log` records (#4957), oldest first: when,
/// why, and the crew launch each relaunched work started, its seats told by `crews`. A seat's
/// launch is one more than the relaunches naming it so far.
pub(crate) fn relaunch_history(log: &mut dyn ResourceLog, crews: &map::Crews) -> Result<Vec<CrewRelaunch>, StoreError> {
    let mut entries = Vec::new();
    loop {
        let page = log.entries(entries.last().map_or(0, |entry: &Event| entry.home_seq), 64)?;
        if page.is_empty() {
            break;
        }
        entries.extend(page);
    }
    let mut counts: BTreeMap<SeatName, u32> = BTreeMap::new();
    let mut relaunches = Vec::new();
    for entry in entries {
        let Some(ConvoyEdge::Relaunch(relaunch)) = entry.arguments::<ConvoyEdge>().transpose()? else { continue };
        let Some(change) = log.change(entry.change)? else { continue };
        let mut launched: BTreeMap<String, u32> = BTreeMap::new();
        for seat in &relaunch.seats {
            let count = counts.entry(seat.clone()).or_default();
            *count += 1;
            let work = crews.crew(seat).map_or_else(|| seat.role.to_string(), |(vessel, _)| vessel.to_owned());
            let at = launched.entry(work).or_default();
            *at = (*at).max(*count);
        }
        relaunches.push(CrewRelaunch {
            at: time(change.at),
            cause: match relaunch.cause {
                RelaunchCause::Roll => OldCause::Roll,
                RelaunchCause::Failure => OldCause::Failure,
                RelaunchCause::Resume => OldCause::Resume,
            },
            reason: relaunch.reason,
            launches: launched.into_iter().map(|(work, count)| launch_name(&work, count + 1)).collect(),
        });
    }
    Ok(relaunches)
}

/// How an abandoned launch ended, by its cause.
fn end_of(cause: AbandonCause, reason: String) -> ConvoyEnd {
    match cause {
        AbandonCause::Failed => ConvoyEnd::Failed { reason },
        AbandonCause::Operator => ConvoyEnd::Abandoned { reason },
        AbandonCause::NotDeclared => ConvoyEnd::NotDeclared { reason },
    }
}

/// How a launch in `state` ended, where it has and still holds it: a retired one does not.
pub(crate) fn end_held(state: &ConvoyState) -> Option<ConvoyEnd> {
    match state {
        ConvoyState::Open { .. } | ConvoyState::Retired { .. } => None,
        ConvoyState::Delivered { disposition, .. } => Some(ConvoyEnd::Delivered { disposition: disposition.to_string() }),
        ConvoyState::Abandoned { cause, reason, .. } => Some(end_of(*cause, reason.to_string())),
    }
}

/// The edges whose entry tells how a launch ended.
const END_EDGES: [ConvoyEdgeKind; 2] = [ConvoyEdgeKind::Deliver, ConvoyEdgeKind::Abandon];

/// The edges whose newest entry a snapshot of launch `snapshot` carries: a retired launch's end,
/// which its record no longer holds, so a replica reads how it ended as its home does. One this
/// build cannot decode carries whichever it has: the home reading the snapshot may decode it.
pub(crate) fn carried_ends(snapshot: &Snapshot) -> Result<Vec<Code>, StoreError> {
    Ok(match snapshot.decode::<Resource<Convoy>>() {
        Ok(convoy) if !matches!(convoy.state(), ConvoyState::Retired { .. }) => Vec::new(),
        _ => END_EDGES.iter().map(|edge| edge.code()).collect(),
    })
}

/// How a retired launch ended, and when, as its own `log` holds it: its Deliver or Abandon entry,
/// logged here or carried by the snapshot it was restored from. None where the log does not hold
/// it.
fn end_entry(log: &mut dyn ResourceLog) -> Result<Option<(ConvoyEnd, Timestamp)>, StoreError> {
    let mut last: Option<Event> = None;
    for edge in END_EDGES {
        if let Some(entry) = log.last_edge(&edge.code())? {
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
    let Some(change) = log.change(entry.change)? else { return Ok(None) };
    Ok(Some((end, change.at)))
}

/// What a read does with a retired launch.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Retired {
    /// Reads it, with how it ended from its end edge's log entry: a read by name.
    Read,
    /// Leaves it out: a listing, which reads no log entry for it.
    Skip,
}

/// A launch this build cannot decode, as its rows name it.
fn undecoded(launch: &Unreadable) -> UnreadableLaunch {
    let (launch_of, number) = split_launch(&launch.identity.name).unwrap_or((&launch.identity.name, 0));
    UnreadableLaunch {
        name: launch.identity.name.clone(),
        home: launch.identity.home.clone(),
        version: launch.version,
        launch_of: launch_of.to_owned(),
        launch: number,
        project: project_of(launch).unwrap_or_default(),
        role: role_of(launch),
        workflow_ref: launch.text::<Resource<Convoy>>("workflow_ref").map(str::to_owned),
        created_at: launch.created_at.to_datetime(),
        retired: launch.text::<Resource<Convoy>>("state") == Some(ConvoyLabel::Retired.code().as_str()),
        reason: launch.error().to_string(),
    }
}

/// The project `launch` belongs to, by name, where its rows say.
fn project_of(launch: &Unreadable) -> Option<String> {
    let project = launch.text::<Resource<Convoy>>("project")?.parse::<Address>().ok()?;
    project.get(AddressKind::Project).filter(|project| !project.is_empty()).map(str::to_owned)
}

/// The role `launch` holds, where its admission reads; the one stored with it where its crew has
/// not started.
fn role_of(launch: &Unreadable) -> Option<String> {
    let Some(admission) = launch.frozen::<Resource<Convoy>>("admission") else {
        return launch.text::<Resource<Convoy>>("role").map(str::to_owned);
    };
    let admission = AdmissionDocument::decode(&launch.identity.name, admission).ok()?;
    Some(admission.standing.map_or(admission.role, |standing| standing.role))
}

/// The launch `launch` as its readers take it, or as unreadable where what it holds does not
/// read. A retired one is read or left out as `retired` says; the times the record does not hold
/// are read from its own log. The log's own failures are errors. Each seat's stall is read from
/// `stalls`.
fn entry(
    views: &Views,
    stalls: &OpenAwaiting,
    linked: &LinkTimes,
    launch: Launch,
    retired: Retired,
) -> Result<Option<Result<ConvoyRecord, UnreadableLaunch>>, StoreError> {
    let Found { home, version, value: convoy, created_at, .. } = launch;
    let identity = Identity { kind: <Resource<Convoy> as Kind>::CODE, name: convoy.name().to_owned(), home: home.to_string() };
    let ended = match convoy.state() {
        ConvoyState::Retired { .. } if retired == Retired::Skip => return Ok(None),
        // Retired is ended. A replica restored from a snapshot taken after the end may not hold
        // the entry saying how: it reads as ended, how not held here.
        ConvoyState::Retired { .. } => {
            Some(views.history(&identity, end_entry)?.map_or(Ending::NotHeld, |(end, at)| Ending::Held(end, time(at))))
        }
        state => end_held(state).map(|end| Ending::Held(end, time(convoy.since()))),
    };
    let is_retired = matches!(convoy.state(), ConvoyState::Retired { .. });
    let home = &*home;
    let spec = convoy.spec();
    let admitted_at = created_at.to_datetime();
    let unreadable = |reason: String| UnreadableLaunch {
        name: convoy.name().to_owned(),
        home: home.to_owned(),
        version,
        launch_of: spec.launch_of.to_string(),
        launch: spec.launch,
        project: spec.project.get(AddressKind::Project).unwrap_or_default().to_owned(),
        role: None,
        workflow_ref: spec.workflow_ref.as_ref().map(ToString::to_string),
        created_at: admitted_at,
        retired: is_retired,
        reason,
    };
    let admission = match convoy.admission(|bytes| AdmissionDocument::decode(convoy.name(), bytes)) {
        Ok(admission) => admission.map(Arc::new),
        Err(error) => return Ok(Some(Err(unreadable(format!("convoy {}'s admission: {error}", convoy.name()))))),
    };

    let crews = admission.as_ref().map(|admission| map::Crews::admitted(&admission.workflow_snapshot)).unwrap_or_default();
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
        // When its Fail verdict was written, read from the log only for a failed seat.
        let failed_at = match seat.failed {
            Some(_) => views.history(&identity, |log| failed_at(log, &name))?.map(time),
            None => None,
        };
        let record = SeatRecord {
            failed: seat.failed.as_deref().map(String::from),
            failed_at,
            handed_back,
            stalled: stalls.stall(&subject)?,
            kept_at,
            parent: seat.parent.as_ref().map(crew_of),
            relaunches: seat.replacements,
        };
        seats.entry(work).or_default().insert(role, record);
    }

    // When each link was written, from the launch's own log, read only for a launch with links.
    let links: Vec<u64> = spec.subjects.iter().filter(|row| !row.record.unlinked).map(|row| row.version).collect();
    let linked_at = match links.is_empty() {
        true => BTreeMap::new(),
        false => linked.of(views, &identity, is_retired, &links)?,
    };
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
        let at = linked_at.get(&row.version).copied().map(time).unwrap_or(admitted_at);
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

    let wanted = spec.wanted.as_ref().map(|wanted| StandingConfiguration::decode(convoy.name(), wanted.value().bytes()));
    let wanted = match wanted.transpose() {
        Ok(wanted) => wanted.map(Arc::new),
        Err(error) => return Ok(Some(Err(unreadable(error)))),
    };

    Ok(Some(Ok(ConvoyRecord {
        home: home.to_owned(),
        version,
        launch_of: spec.launch_of.to_string(),
        launch: spec.launch,
        project: project.get(AddressKind::Project).unwrap_or_default().to_owned(),
        workflow_ref: spec.workflow_ref.as_ref().map(ToString::to_string),
        wanted,
        failures: spec.failures,
        last_failure_at: spec.last_failure_at.map(time),
        admitted_at,
        ended,
        retired: is_retired,
        seats,
        promises: map::old_promises(&convoy, &crews, None),
        subjects,
        unlinked,
        features: spec
            .features
            .iter()
            .map(|(name, source)| flotilla_resources::ConvoyFeature { name: name.to_string(), source: map::old_feature_source(*source) })
            .collect(),
        title: spec.title.as_ref().map(ToString::to_string),
        started_by: spec.started_by.as_ref().map(map::old_started_by),
        admission,
        stored_role: spec.role.as_ref().map(ToString::to_string),
        name: convoy.name().to_owned(),
    })))
}
