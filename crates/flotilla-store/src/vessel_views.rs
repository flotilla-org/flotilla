//! Vessels in the old Vessel shape, read from the engine's launches (#3108).
//!
//! The engine holds each launch ([`VesselRecords`]); readers not yet converted to records see each
//! launch as a [`Vessel`] read view named by the launch, joined with its convoy, the environment
//! held for it, its terminal sessions and its convoy's checkouts at its home. Nothing here writes:
//! launches are requested and stepped through [`VesselRecords`] by their home.
//!
//! Installed as the backend's [`KindRecords`] for `Vessel`, it serves the typed reads, lists and
//! watches of the kind; its writes are refused.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use futures::{stream::BoxStream, StreamExt};

use flotilla_protocol::{LifecycleReading, NodeId};
use flotilla_resources::{
    checkout_records::{latest_launches, CheckoutChange, CheckoutHolder, CheckoutLaunch, Launches},
    convoy_records::ConvoyChange,
    engine_records::{KindRecords, LogPosition, Record, Since, UnloggedJournal, WriteError},
    environment_records::{EnvironmentChange, EnvironmentRecord},
    feeder_records::{FeederChange, FeederRecord},
    lifecycle_reads::{ChangeCursor, LifecycleReads},
    terminal_records::{TerminalChange, TerminalRecord},
    vessel_records::{VesselChange, VesselJoins, VesselRecord, VesselRecords},
    Convoy, ReadResourceObject, ResourceError, ResourceObject, ResourceProvenance, Vessel, VesselSpec, VesselStatus,
};

use flotilla_resources::ownership::{OwnerRule, Ownership};

use crate::{
    held_listing::{ticks, watched, Unwatched, Watched},
    kind_ports::KindListed,
};

/// A vessel is written only by its convoy's home, which launches it and releases it when the
/// convoy no longer needs it.
const OWNERSHIP: Ownership = Ownership::written_by(
    "Vessel",
    OwnerRule::Home,
    "its convoy's home",
    "it launches the vessel and releases it when the convoy no longer needs it; see it with `flotilla convoy explain`",
);

/// Read views of the vessels in one namespace.
///
/// Its listing is kept from pass to pass while its changes are watched: each pass reads and
/// composes again only the launches the changes since the last pass touched. A launch that ended
/// and left the listing is read by name alone, never composed again by a pass.
#[derive(Clone)]
pub struct VesselViews {
    /// The convoys the vessels serve, read by name, and followed for the views they change.
    convoys: Arc<dyn KindListed<Convoy>>,
    namespace: String,
    reads: Arc<dyn LifecycleReads>,
    listing: Arc<tokio::sync::Mutex<Listing>>,
    dirt: Arc<std::sync::Mutex<Dirt>>,
}

/// What one launch is joined with, read for it.
struct Joined {
    environment: Option<EnvironmentRecord>,
    terminals: Vec<TerminalRecord>,
    feeders: Vec<FeederRecord>,
    checkouts: Vec<CheckoutLaunch>,
}

/// A work at a home: its home, its convoy and the convoy's home, and what its launches are of.
type Work = (String, String, String, String);

/// Each work's newest launch at every home, as the last pass composed it.
#[derive(Default)]
struct Listing {
    /// Whether `works` is as of the last pass: false until a pass reads every launch afresh.
    current: bool,
    /// Where the next pass reads the records' changes since this one; none before the first.
    cursors: Option<Cursors>,
    works: BTreeMap<Work, Entry>,
    /// The work of each launch in `works`, by its name.
    names: BTreeMap<String, Work>,
    /// How many convoy changes their watch has told: with the cursors' positions, how far the
    /// listing has read.
    told: u64,
    /// The launches whose view changed, in this run: what a reading resumes from.
    changed: UnloggedJournal,
}

impl Listing {
    /// Each listed launch's version, by its name.
    fn shown(&self) -> BTreeMap<String, u64> {
        self.works.values().filter_map(|entry| Some((entry.record.name.clone(), entry.view.as_ref()?.version))).collect()
    }

    /// Where a reader stands that has read the launches listed.
    fn read(&self) -> LogPosition {
        LogPosition { homes: BTreeMap::new(), unlogged: Some(self.changed.read()) }
    }

    /// How far the listing has read: the log, by its cursors, and the convoys' changes told.
    fn position(&self) -> u64 {
        self.cursors.as_ref().map_or(0, Cursors::position).saturating_add(self.told)
    }

    /// `view`, of launch `launch` of `work`, at the version it is handed out at: the held view's
    /// while it is of the same launch and shows the same.
    fn version(&self, work: &Work, launch: &str, view: &Record<Vessel>, position: u64) -> Result<u64, String> {
        let held = self.works.get(work).and_then(|held| Some((held.record.name == launch, held.view.as_ref()?)));
        let same = held.is_some_and(|(same_launch, held)| same_launch && crate::held_listing::shows_the_same(view, held));
        crate::held_listing::version(held.map(|(_, held)| held.version), same, position)
    }

    /// `entries`, composed again, with the versions their views are handed out at.
    fn stamped(&self, entries: Vec<(Work, Entry)>) -> Result<Vec<(Work, Entry)>, ResourceError> {
        let position = self.position();
        entries
            .into_iter()
            .map(|(work, mut entry)| {
                if let Some(view) = entry.view.as_mut() {
                    view.version = self.version(&work, &entry.record.name, view, position).map_err(ResourceError::other)?;
                }
                Ok((work, entry))
            })
            .collect()
    }
}

/// A work's newest launch.
struct Entry {
    record: VesselRecord,
    /// What its convoy's checkouts are held for, while it is listed.
    holder: Option<CheckoutHolder>,
    /// Its view, while it is listed.
    view: Option<Record<Vessel>>,
}

/// What the changes since the last pass named. The records' changes are read from the log at each
/// pass; the convoys' are told by their watch, so are known only while one is watched, and with
/// none watched a pass reads every launch afresh.
#[derive(Default)]
struct Dirt {
    /// Change streams being watched.
    watching: usize,
    /// Anything may have changed: a home's log was read afresh, or changes were missed.
    all: bool,
    vessels: BTreeSet<(String, String)>,
    environments: BTreeSet<String>,
    terminals: BTreeSet<(String, String)>,
    feeders: BTreeSet<(String, String)>,
    checkouts: BTreeSet<String>,
    convoys: BTreeSet<String>,
    /// How many convoy changes the watch told.
    told: u64,
}

/// Cursors over the changes of the records a vessel's view is composed from.
struct Cursors {
    vessels: Box<dyn ChangeCursor<VesselChange>>,
    environments: Box<dyn ChangeCursor<EnvironmentChange>>,
    terminals: Box<dyn ChangeCursor<TerminalChange>>,
    checkouts: Box<dyn ChangeCursor<CheckoutChange>>,
    /// The feeders, where they are served.
    feeders: Option<Box<dyn ChangeCursor<FeederChange>>>,
    /// The convoys' launches, where their log is held: a pass then sees a convoy written before it,
    /// which their watch tells only later. Their notes, held in memory, still come by the watch.
    convoys: Option<Box<dyn ChangeCursor<ConvoyChange>>>,
}

impl Cursors {
    /// Cursors from now on, where `reads` holds a log of each.
    fn start(reads: &dyn LifecycleReads) -> Result<Option<Self>, String> {
        let (Some(vessels), Some(environments), Some(terminals), Some(checkouts)) =
            (reads.vessels()?.cursor(), reads.environments()?.cursor(), reads.terminals()?.cursor(), reads.checkouts()?.cursor())
        else {
            return Ok(None);
        };
        let feeders = reads.feeders().ok().and_then(|feeders| feeders.cursor());
        let convoys = reads.convoys().ok().and_then(|convoys| convoys.cursor());
        Ok(Some(Self { vessels, environments, terminals, checkouts, feeders, convoys }))
    }

    /// How far the cursors have read the log.
    fn position(&self) -> u64 {
        [self.vessels.position(), self.environments.position(), self.terminals.position(), self.checkouts.position()]
            .into_iter()
            .chain(self.feeders.as_ref().map(|feeders| feeders.position()))
            .chain(self.convoys.as_ref().map(|convoys| convoys.position()))
            .fold(0, u64::saturating_add)
    }

    /// Marks in `dirt` what changed since the last pass; a change that could not be read marks
    /// everything.
    fn pass(&mut self, dirt: &mut Dirt) {
        dirt.all |= read(&mut self.vessels, |change| match change {
            VesselChange::Changed { name, home } => {
                dirt.vessels.insert((name, home));
                false
            }
            VesselChange::Rescanned => true,
        });
        dirt.all |= read(&mut self.environments, |change| match change {
            EnvironmentChange::Changed(name) => {
                dirt.environments.insert(name);
                false
            }
            EnvironmentChange::Rescanned => true,
        });
        dirt.all |= read(&mut self.terminals, |change| match change {
            TerminalChange::Changed { name, home } => {
                dirt.terminals.insert((name, home));
                false
            }
            TerminalChange::Rescanned => true,
        });
        dirt.all |= read(&mut self.checkouts, |change| match change {
            CheckoutChange::Changed { name, .. } => {
                dirt.checkouts.insert(name);
                false
            }
            CheckoutChange::Rescanned => true,
        });
        if let Some(feeders) = &mut self.feeders {
            dirt.all |= read(feeders, |change| match change {
                FeederChange::Changed { name, home } => {
                    dirt.feeders.insert((name, home));
                    false
                }
                FeederChange::Rescanned => true,
            });
        }
        if let Some(convoys) = &mut self.convoys {
            dirt.all |= read(convoys, |change| match change {
                ConvoyChange::Changed { name, .. } => {
                    dirt.convoys.insert(name);
                    false
                }
                ConvoyChange::Rescanned => true,
            });
        }
    }
}

/// Hands each change `cursor` reads to `mark`; whether any asked for everything, or the changes
/// could not be read.
fn read<C>(cursor: &mut Box<dyn ChangeCursor<C>>, mut mark: impl FnMut(C) -> bool) -> bool {
    match cursor.pass() {
        Ok(changes) => changes.into_iter().fold(false, |all, change| all | mark(change)),
        Err(_) => true,
    }
}

impl Dirt {
    fn is_clean(&self) -> bool {
        !self.all
            && self.vessels.is_empty()
            && self.environments.is_empty()
            && self.terminals.is_empty()
            && self.feeders.is_empty()
            && self.checkouts.is_empty()
            && self.convoys.is_empty()
    }
}

impl Watched for Dirt {
    fn unwatch(&mut self) {
        self.watching -= 1;
        self.all = true;
    }
}

/// What a pass read for the launches its dirt named.
#[derive(Default)]
struct Touched {
    /// Launches that changed.
    vessels: Vec<VesselRecord>,
    /// Launches whose environment, terminal sessions or feeders changed.
    names: BTreeSet<String>,
    /// Holders whose checkouts changed.
    holders: BTreeSet<CheckoutHolder>,
}

impl VesselViews {
    pub fn new(convoys: Arc<dyn KindListed<Convoy>>, namespace: &str, reads: Arc<dyn LifecycleReads>) -> Self {
        Self {
            convoys,
            namespace: namespace.to_owned(),
            reads,
            listing: Arc::default(),
            dirt: Arc::new(std::sync::Mutex::new(Dirt { all: true, ..Dirt::default() })),
        }
    }

    /// Each work's newest launch at every home, as read sources: this home's are local, other
    /// homes' replicas of their home. A released launch is listed no more, as an old Vessel was
    /// deleted at its convoy's teardown; one that ended otherwise is listed while its convoy is
    /// live, its end shown.
    async fn listed(&self) -> Result<Vec<Record<Vessel>>, ResourceError> {
        Ok(self.listed_at(|_| ()).await?.0)
    }

    /// [`Self::listed`], and what `at` reads of the listing they were copied from.
    async fn listed_at<T>(&self, at: impl FnOnce(&Listing) -> T) -> Result<(Vec<Record<Vessel>>, T), ResourceError> {
        self.passed(|listing| (listing.works.values().filter_map(|entry| entry.view.clone()).collect(), at(listing))).await
    }

    /// What `at` reads of the listing, brought up to date first.
    async fn passed<T>(&self, at: impl FnOnce(&Listing) -> T) -> Result<T, ResourceError> {
        let mut listing = self.listing.lock().await;
        let (mut dirt, watched) = {
            let mut held = self.dirt.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let watching = held.watching;
            let dirt = std::mem::take(&mut *held);
            held.watching = watching;
            (dirt, watching > 0)
        };
        listing.told = listing.told.saturating_add(dirt.told);
        let cursors = listing.cursors.take();
        let (cursors, dirt) = self
            .blocking(move |reads| match cursors {
                Some(mut cursors) => {
                    cursors.pass(&mut dirt);
                    Ok((Some(cursors), dirt))
                }
                // Started before the full read: a change after it is read again at the next pass.
                None => {
                    dirt.all = true;
                    Ok((Cursors::start(reads)?, dirt))
                }
            })
            .await?;
        let follows = cursors.is_some();
        listing.cursors = cursors;
        let result = if dirt.all || !listing.current || !watched || !follows {
            self.fresh(&mut listing, watched && follows).await
        } else if !dirt.is_clean() {
            self.pass(&mut listing, dirt).await
        } else {
            Ok(())
        };
        if let Err(error) = result {
            // What it holds is not known to be current: the next pass reads afresh.
            listing.current = false;
            return Err(error);
        }
        Ok(at(&listing))
    }

    /// Reads and composes every launch afresh into `listing`, kept from pass to pass when `keep`.
    async fn fresh(&self, listing: &mut Listing, keep: bool) -> Result<(), ResourceError> {
        let records = newest(self.blocking(|reads| reads.vessels()?.every()).await?);
        let entries = self.entries(records).await?;
        // Each view read again keeps its version while it shows the same.
        let entries = listing.stamped(entries)?;
        listing.current = keep;
        let shown = listing.shown();
        listing.works.clear();
        listing.names.clear();
        // A launch listed no more is not held: a later launch of its work is newer.
        for (work, entry) in entries.into_iter().filter(|(_, entry)| entry.view.is_some()) {
            listing.names.insert(entry.record.name.clone(), work.clone());
            listing.works.insert(work, entry);
        }
        let now = listing.shown();
        let changed: Vec<String> = shown
            .iter()
            .filter(|(name, version)| now.get(*name) != Some(version))
            .map(|(name, _)| name.clone())
            .chain(now.iter().filter(|(name, version)| shown.get(*name) != Some(version)).map(|(name, _)| name.clone()))
            .collect();
        for name in changed {
            listing.changed.record([name]);
        }
        Ok(())
    }

    /// Composes again the launches `dirt` touched in `listing`, and takes in their new launches.
    async fn pass(&self, listing: &mut Listing, dirt: Dirt) -> Result<(), ResourceError> {
        let Dirt { vessels, environments, terminals, feeders, checkouts, convoys, .. } = dirt;
        let touched = self
            .blocking(move |reads| {
                let mut touched = Touched::default();
                if !vessels.is_empty() {
                    let records = reads.vessels()?;
                    for (name, home) in &vessels {
                        touched.vessels.extend(records.get(name, Some(home))?);
                    }
                }
                if !environments.is_empty() {
                    let records = reads.environments()?;
                    for name in &environments {
                        touched.names.extend(records.get(name, None)?.and_then(|environment| environment.vessel));
                    }
                }
                if !terminals.is_empty() {
                    let records = reads.terminals()?;
                    for (name, home) in &terminals {
                        touched.names.extend(records.get(name, Some(home))?.and_then(|terminal| terminal.vessel));
                    }
                }
                if !feeders.is_empty() {
                    let records = reads.feeders()?;
                    for (name, home) in &feeders {
                        touched.names.extend(records.at(name, home)?.map(|feeder| feeder.vessel));
                    }
                }
                if !checkouts.is_empty() {
                    let records = reads.checkouts()?;
                    for name in &checkouts {
                        let launch = records.launches(Launches::Named { name, home: None })?.pop();
                        touched.holders.extend(launch.and_then(|checkout| checkout.holder));
                    }
                }
                Ok(touched)
            })
            .await?;
        let mut again: BTreeSet<Work> = touched.names.iter().filter_map(|name| listing.names.get(name).cloned()).collect();
        again.extend(listing.works.iter().filter_map(|(work, entry)| {
            let held = entry.holder.as_ref().is_some_and(|holder| touched.holders.contains(holder));
            (held || convoys.contains(&entry.record.convoy)).then(|| work.clone())
        }));
        let mut records: BTreeMap<Work, VesselRecord> = BTreeMap::new();
        for record in touched.vessels {
            let work = work_of(&record);
            if listing.works.get(&work).is_some_and(|held| held.record.launch_number() > record.launch_number()) {
                continue;
            }
            again.remove(&work);
            records.insert(work, record);
        }
        records.extend(again.into_iter().filter_map(|work| listing.works.get(&work).map(|entry| (work, entry.record.clone()))));
        let entries = self.entries(records.into_values().collect()).await?;
        for (work, entry) in listing.stamped(entries)? {
            let shown = |entry: &Entry| entry.view.as_ref().map(|view| view.version);
            match listing.works.get(&work) {
                Some(replaced) if replaced.record.name != entry.record.name => {
                    let replaced = replaced.record.name.clone();
                    listing.names.remove(&replaced);
                    listing.changed.record([replaced, entry.record.name.clone()]);
                }
                Some(held) if shown(held) == shown(&entry) => {}
                None if entry.view.is_none() => {}
                _ => drop(listing.changed.record([entry.record.name.clone()])),
            }
            if entry.view.is_none() {
                // Listed no more, it is not held: a later launch of its work is newer.
                if let Some(gone) = listing.works.remove(&work) {
                    listing.names.remove(&gone.record.name);
                }
                continue;
            }
            listing.names.insert(entry.record.name.clone(), work.clone());
            listing.works.insert(work, entry);
        }
        Ok(())
    }

    /// `records` as entries of the listing: only those listed are joined and composed.
    async fn entries(&self, records: Vec<VesselRecord>) -> Result<Vec<(Work, Entry)>, ResourceError> {
        let live: Vec<_> = records.iter().filter(|record| record.reading != LifecycleReading::Released).cloned().collect();
        let convoys = self.convoys(&live).await?;
        let listed = |record: &VesselRecord| {
            record.reading != LifecycleReading::Released
                && (!record.ended()
                    || convoys
                        .get(&(record.convoy.clone(), record.convoy_home.clone()))
                        .is_some_and(|convoy| convoy.status.as_ref().is_none_or(|status| !status.phase.is_terminal())))
        };
        let (shown, hidden): (Vec<_>, Vec<_>) = records.into_iter().partition(|record| listed(record));
        let here = self.vessels().map_err(ResourceError::other)?.home().to_owned();
        let holders: Vec<_> = shown
            .iter()
            .map(|record| {
                convoys
                    .get(&(record.convoy.clone(), record.convoy_home.clone()))
                    .and_then(flotilla_resources::convoy::engine::checkout_holder)
            })
            .collect();
        let views = self.compose_with(shown.clone(), convoys).await?;
        let mut entries = Vec::with_capacity(views.len() + hidden.len());
        for ((record, holder), view) in shown.into_iter().zip(holders).zip(views) {
            let home = match &view.provenance {
                ResourceProvenance::Local => here.clone(),
                ResourceProvenance::Replica { origin_root, .. } => origin_root.as_str().to_owned(),
            };
            // Its version is the listing's to give.
            let view = crate::held_listing::view_record(view.object, home, 0);
            entries.push((work_of(&record), Entry { record, holder, view: Some(view) }));
        }
        entries.extend(hidden.into_iter().map(|record| (work_of(&record), Entry { record, holder: None, view: None })));
        Ok(entries)
    }

    /// How many entries the listing holds, once it has read what changed: what grows with the
    /// launches held.
    pub async fn held(&self) -> Result<usize, ResourceError> {
        self.listed_at(|listing| listing.works.len() + listing.names.len()).await.map(|(_, held)| held)
    }

    /// Launch `name` at this home, else at whichever home holds it.
    pub async fn find(&self, name: &str) -> Result<Option<ReadResourceObject<Vessel>>, ResourceError> {
        let name = name.to_owned();
        let record = self.blocking(move |reads| reads.vessels()?.find(&name)).await?;
        Ok(self.compose(record.into_iter().collect()).await?.pop())
    }

    /// `records` as read views.
    pub async fn compose(&self, records: Vec<VesselRecord>) -> Result<Vec<ReadResourceObject<Vessel>>, ResourceError> {
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let convoys = self.convoys(&records).await?;
        self.compose_with(records, convoys).await
    }

    /// `records` as read views, with `convoys`, the convoys they serve.
    async fn compose_with(
        &self,
        records: Vec<VesselRecord>,
        convoys: BTreeMap<(String, String), ResourceObject<Convoy>>,
    ) -> Result<Vec<ReadResourceObject<Vessel>>, ResourceError> {
        if records.is_empty() {
            return Ok(Vec::new());
        }
        // A convoy's checkouts are held for the engine launch its generation became; one whose
        // convoy is unknown or not yet admitted is joined with none.
        let wanted: Vec<_> = records
            .iter()
            .map(|record| {
                let convoy = convoys.get(&(record.convoy.clone(), record.convoy_home.clone()));
                (record.clone(), convoy.and_then(flotilla_resources::convoy::engine::checkout_holder))
            })
            .collect();
        let joined = self
            .blocking(move |reads| Ok(wanted.iter().map(|(record, holder)| join(reads, record, holder.as_ref())).collect::<Vec<_>>()))
            .await?;
        let here = self.reads.vessels().map_err(ResourceError::other)?.home().to_owned();
        Ok(records
            .into_iter()
            .zip(joined)
            .map(|(record, joined)| {
                let joins = VesselJoins {
                    convoy: convoys.get(&(record.convoy.clone(), record.convoy_home.clone())),
                    environment: joined.environment.as_ref(),
                    terminals: &joined.terminals,
                    feeders: &joined.feeders,
                    checkouts: &joined.checkouts,
                };
                let mut object = record.read_view(&self.namespace, joins);
                if let Some(address) = joins.convoy.and_then(|convoy| crate::ConvoyIdentity::of(convoy).address()) {
                    object.metadata.annotations.insert(flotilla_resources::CONVOY_ADDRESS_ANNOTATION.to_owned(), address.to_string());
                }
                let provenance = if record.home == here {
                    ResourceProvenance::Local
                } else {
                    ResourceProvenance::Replica { origin_root: NodeId::new(record.home.clone()), last_synced_at: record.since }
                };
                ReadResourceObject { object, provenance }
            })
            .collect())
    }

    /// The convoys `records` serve, by name and home, local or replicated. One that cannot be
    /// found is left out: its vessels read without it.
    async fn convoys(&self, records: &[VesselRecord]) -> Result<BTreeMap<(String, String), ResourceObject<Convoy>>, ResourceError> {
        let mut held = BTreeMap::new();
        for record in records {
            let key = (record.convoy.clone(), record.convoy_home.clone());
            if held.contains_key(&key) {
                continue;
            }
            match self.convoys.get_read(&self.namespace, &record.convoy).await {
                Ok(source) => {
                    held.insert(key, source.object);
                }
                Err(ResourceError::NotFound { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(held)
    }

    async fn blocking<T: Send + 'static>(
        &self,
        read: impl FnOnce(&dyn LifecycleReads) -> Result<T, String> + Send + 'static,
    ) -> Result<T, ResourceError> {
        let reads = Arc::clone(&self.reads);
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || read(reads.as_ref())))
            .await
            .map_err(|error| ResourceError::other(error.to_string()))?
            .map_err(ResourceError::other)
    }

    fn vessels(&self) -> Result<&dyn VesselRecords, String> {
        self.reads.vessels()
    }
}

impl std::fmt::Debug for VesselViews {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("VesselViews").field("namespace", &self.namespace).finish_non_exhaustive()
    }
}

/// The newest launch of each work at each home: a launch a later one replaced reads only by its
/// name.
fn newest(records: Vec<VesselRecord>) -> Vec<VesselRecord> {
    let mut newest = BTreeMap::<Work, VesselRecord>::new();
    for record in records {
        let work = work_of(&record);
        if newest.get(&work).is_none_or(|held| held.launch_number() < record.launch_number()) {
            newest.insert(work, record);
        }
    }
    newest.into_values().collect()
}

fn work_of(record: &VesselRecord) -> Work {
    (record.home.clone(), record.convoy.clone(), record.convoy_home.clone(), record.launch_of.clone())
}

/// What `record` is joined with, as its records read here, its convoy's checkouts held for
/// `holder`. A join that cannot be read is left
/// out: what it would show is unknown, not bad.
fn join(reads: &dyn LifecycleReads, record: &VesselRecord, holder: Option<&CheckoutHolder>) -> Joined {
    let environment = reads.environments().and_then(|environments| match record.environment() {
        Some(identity) => environments.get(identity, Some(&record.home)),
        None => Ok(environments.held(&record.name)?.into_iter().find(|environment| !environment.ended())),
    });
    let terminals = reads.terminals().and_then(|terminals| terminals.of_vessel(&record.name));
    let feeders = reads.feeders().and_then(|feeders| feeders.of_vessel(&record.name));
    let checkouts = match holder {
        Some(holder) => reads.checkouts().and_then(|checkouts| checkouts.launches(Launches::Held(holder))),
        None => Ok(Vec::new()),
    };
    let unknown = |what: &str, error: &String| tracing::debug!(vessel = %record.name, %error, "a vessel's {what} could not be read");
    Joined {
        environment: environment.inspect_err(|error| unknown("environment", error)).ok().flatten(),
        terminals: terminals.inspect_err(|error| unknown("terminal sessions", error)).unwrap_or_default(),
        feeders: feeders.inspect_err(|error| unknown("feeders", error)).unwrap_or_default(),
        checkouts: checkouts
            .inspect_err(|error| unknown("checkouts", error))
            .map(|checkouts| latest_launches(checkouts).into_values().filter(|checkout| checkout.home == record.home).collect())
            .unwrap_or_default(),
    }
}

impl crate::ServesKinds for VesselViews {
    fn kind_ports(self: Arc<Self>) -> Vec<flotilla_resources::engine_records::KindPort> {
        vec![flotilla_resources::engine_records::KindPort::of::<Vessel>(self.clone())]
    }
}

#[async_trait::async_trait]
impl KindRecords<Vessel> for VesselViews {
    /// The launches' kinds and those of everything their views join, the convoys among them.
    fn codes(&self) -> Vec<flotilla_resources::engine_records::KindCode> {
        use flotilla_resources::lifecycle_reads::{record_codes, RecordSet};
        let sets = [
            RecordSet::Vessels,
            RecordSet::Environments,
            RecordSet::Terminals,
            RecordSet::Feeders,
            RecordSet::Checkouts,
            RecordSet::Convoys,
        ];
        record_codes(self.reads.as_ref(), &sets)
    }

    /// From the followers of the records it joins, and from a watch of the convoys.
    fn ticks(&self) -> flotilla_resources::engine_records::Ticks {
        flotilla_resources::engine_records::Ticks::Followed
    }

    /// The notes of the convoys the views join.
    fn unlogged_changes(&self) -> Option<u64> {
        Some(self.reads.convoys().map_or(0, |convoys| convoys.memory().changed()))
    }

    fn ownership(&self) -> Ownership {
        OWNERSHIP
    }

    fn home(&self) -> String {
        self.vessels().map(|vessels| vessels.home().to_owned()).unwrap_or_default()
    }

    async fn get(&self, name: &str) -> Result<Option<Record<Vessel>>, String> {
        let here = self.home();
        let Some(source) = self.find(name).await.map_err(|error| error.to_string())? else { return Ok(None) };
        let home = match &source.provenance {
            ResourceProvenance::Local => here,
            ResourceProvenance::Replica { origin_root, .. } => origin_root.as_str().to_owned(),
        };
        let mut view = crate::held_listing::view_record(source.object, home, 0);
        // Read afresh, it is handed out at the listing's version for its launch: a view the
        // listing has not yet read again takes its next.
        let listing = self.listing.lock().await;
        let work = listing.names.get(name).cloned();
        let position = listing.position();
        view.version = match work {
            Some(work) => listing.version(&work, name, &view, position)?,
            None => crate::held_listing::version(None, false, position)?,
        };
        Ok(Some(view))
    }

    /// Each work's newest launch at each home; launch names are unique, so each is listed once.
    async fn list(&self) -> Result<Vec<Record<Vessel>>, String> {
        self.listed().await.map_err(|error| error.to_string())
    }

    async fn sources(&self) -> Result<Vec<Record<Vessel>>, String> {
        self.listed().await.map_err(|error| error.to_string())
    }

    /// The one launch `name` names: launch names are unique across homes.
    /// The one launch `name` names, as launch names are unique across homes.
    async fn copies(&self, name: &str) -> Result<Vec<Record<Vessel>>, String> {
        Ok(self.get(name).await?.into_iter().collect())
    }

    /// The listed launch `name` names: a launch released, or ended once its convoy is over, is
    /// listed no more, though a read by name still finds it.
    async fn sources_named(&self, name: &str) -> Result<Vec<Record<Vessel>>, String> {
        let listed = |listing: &Listing| listing.names.get(name).and_then(|work| listing.works.get(work)?.view.clone());
        Ok(self.passed(listed).await.map_err(|error| error.to_string())?.into_iter().collect())
    }

    async fn positioned(&self) -> Result<(Vec<Record<Vessel>>, LogPosition), String> {
        self.listed_at(Listing::read).await.map_err(|error| error.to_string())
    }

    async fn position(&self) -> Result<LogPosition, String> {
        Ok(self.positioned().await?.1)
    }

    /// Named from the listing's own changes, which take in the convoys' notes: within this run
    /// only.
    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        let since = |listing: &Listing| match listing.changed.since(position.unlogged.as_ref()) {
            Ok(names) => Since::Changed { names, through: listing.read() },
            Err(reason) => Since::Expired(reason),
        };
        Ok(self.listed_at(since).await.map_err(|error| error.to_string())?.1)
    }

    async fn apply(
        &self,
        name: &str,
        _version: Option<u64>,
        _labels: &BTreeMap<String, String>,
        _annotations: &BTreeMap<String, String>,
        _spec: &VesselSpec,
    ) -> Result<Record<Vessel>, WriteError> {
        Err(OWNERSHIP.refusal(name, &[]).into())
    }

    async fn set_status(
        &self,
        name: &str,
        _version: u64,
        _status: &VesselStatus,
    ) -> Result<Record<Vessel>, flotilla_resources::engine_records::WriteError> {
        Err(OWNERSHIP.refusal(name, &[]).into())
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        Err(OWNERSHIP.refusal(name, &[]))
    }

    /// A tick at each change of a launch, or of the convoys, environments, terminal sessions,
    /// feeders and checkouts its view is joined with, at any home. The next pass composes again what each
    /// change touched.
    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        // The convoys' names alone: a pass reads the convoys it composes with itself.
        let convoys = self.convoys.changed_names(&self.namespace).await.map_err(|error| error.to_string())?;
        {
            let mut held = self.dirt.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            held.watching += 1;
            // The convoys' changes before this are unknown.
            held.all = true;
        }
        let dirt = Arc::clone(&self.dirt);
        let unwatched = Unwatched(Arc::clone(&dirt));
        let feeders = self.reads.feeders().ok().map(|feeders| ticks(feeders.changes()));
        let streams = vec![
            ticks(self.vessels()?.changes()),
            ticks(self.reads.environments()?.changes()),
            ticks(self.reads.terminals()?.changes()),
            ticks(self.reads.checkouts()?.changes()),
            convoys
                .map(move |name| {
                    let mut dirt = dirt.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    dirt.told = dirt.told.saturating_add(1);
                    match name {
                        Ok(name) => {
                            dirt.convoys.insert(name);
                        }
                        Err(_) => dirt.all = true,
                    }
                })
                .boxed(),
        ];
        Ok(watched(streams.into_iter().chain(feeders).collect(), unwatched))
    }
}
