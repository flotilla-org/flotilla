//! Each home requests the vessel launches its convoys place on it (#3108).
//!
//! A vessel's home is the single writer of its launches, so the home that serves a work's placed
//! host requests that work's launches, whichever home admitted the convoy. It reads the works that
//! need a vessel through [`ConvoyWorks`], every home's convoys included. A work runs on its
//! placed host, or, unplaced in a convoy homed here, on this home's own host. While the work needs
//! a vessel, its newest launch here is kept live: a lost launch is replaced by the next, after a
//! delay that grows with each launch lost in a row ([`PROVISIONING_RETRY_BACKOFF`]), up to the limit
//! ([`WorkLaunches::spent`]), when its convoy's home tells whoever supervises the crew, and a resume
//! has it tried again. A vessel that could not be made for a cause that may pass is lost, whether it
//! is a work's first or a later one; a failed one is not replaced, since it fails its work. A
//! live launch is released once its convoy has ended, or its home archived it, and the checkouts
//! held for the convoy are gone; what is held for it ends with it. A convoy not read here has not
//! ended: its launches are kept. An ended convoy's launch is released, never failed.
//!
//! A crew is relaunched in place (#4957): its works' launches are read at every home
//! ([`WorkLaunches`]). A launch serving an earlier crew launch than the convoy's relaunches
//! call for is released here, live or not wanted, and the work's next launch requested once it
//! has ended; a failed launch serving the current crew launch waits for the standing role to
//! relaunch it. A standing work whose crew has finished needs a vessel as any other of its
//! convoy's does: the role keeps running, and a roll launches its crew again (#5283).
//!
//! A pass reads only the convoys it is given, each by its key. The daemon runs passes on the
//! engine's controller runner: for the convoys a change of a convoy, of a launch at any home, or
//! of a checkout an ended convoy's launches wait on names, and at the deadline of a replacement it
//! is waiting to request; there is no periodic pass. Every live convoy and every launch here
//! ([`VesselRequests::live`]) is passed at the start and after missed changes alone.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use flotilla_protocol::{CanonicalHostId, LifecycleReading};
use flotilla_resources::{
    lifecycle_reads::LifecycleReads,
    relaunches::WorkLaunches,
    vessel_records::{HostCap, LeaseRealisation, VesselLaunchRequest, VesselRecord, VesselRecords, VesselStep},
    ResourceError, PROVISIONING_RETRY_BACKOFF,
};
use flotilla_store::load_metrics::carry;
use tracing::{debug, info, warn};

mod engine_convoys;
mod lease_terms;

pub use engine_convoys::EngineConvoyWorks;
pub use lease_terms::RecordLeaseTerms;

/// One work a convoy needs a vessel for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkNeedingVessel {
    /// The convoy's record name, as a reference names it.
    pub convoy: String,
    /// The home the convoy is homed at.
    pub convoy_home: String,
    /// The work: its vessel's name in the workflow.
    pub work: String,
    /// The host it is placed on; none for a work not yet placed, which runs on its convoy's home's
    /// own host.
    pub host: Option<CanonicalHostId>,
    /// The fulfilment kind snapshot it is realised from, when its placement froze one.
    pub kind: Option<String>,
    /// The units its vessel holds of what its host has few of, by capability.
    pub units: BTreeMap<String, u32>,
}

/// What a lease on a host here is held to: how its vessel is realised there, and the host's cap.
#[async_trait::async_trait]
pub trait LeaseTerms: Send + Sync {
    /// The terms of a lease on `host` for a work realised from fulfilment kind `kind`.
    async fn terms(&self, kind: Option<&str>, host: &str) -> Result<(Option<LeaseRealisation>, Option<HostCap>), String>;
}

/// Where a convoy stands, for the launches made for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvoyStanding {
    Live,
    /// It has ended, as its record or its home's archive tombstone says: its launches are
    /// released once the checkouts held for it are gone.
    Ended,
    /// No record of it is read here, and no tombstone: its replica is missing or behind. Its
    /// launches are kept, and it is judged again when it is read.
    Unread,
}

/// One convoy as its vessels need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvoyWorksRead {
    /// Live or Ended.
    pub standing: ConvoyStanding,
    /// The name of each work its admission froze, needing a vessel now or not.
    pub works: Vec<String>,
    /// The works that run on a vessel now: none once it has ended. A standing convoy's failed work
    /// is among them, waiting on its relaunch, and so is its finished work.
    pub needing: Vec<WorkNeedingVessel>,
    /// Each work's relaunches (#4957).
    pub relaunches: BTreeMap<String, u32>,
    /// Whether it is a standing convoy, whose work's newest launch at any home is the one it keeps.
    pub kept: bool,
}

/// The convoys' side of vessel requests, read at this home from every home's convoys.
#[async_trait::async_trait]
pub trait ConvoyWorks: Send + Sync {
    /// Every live convoy, at every home: read at the start and after missed changes alone.
    fn live(&self) -> Result<Vec<ConvoyKey>, String>;
    /// Convoy `convoy` homed at `convoy_home`, read by its key alone; none when it is not read here.
    async fn convoy(&self, convoy: &str, convoy_home: &str) -> Result<Option<ConvoyWorksRead>, String>;
    /// Where convoy `convoy` homed at `convoy_home` stands.
    async fn standing(&self, convoy: &str, convoy_home: &str) -> Result<ConvoyStanding, String>;
}

/// What one pass did, and when the next must run without any change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VesselRequestPass {
    /// Launches requested.
    pub requested: Vec<String>,
    /// Launches released.
    pub released: Vec<String>,
    /// When a replacement it waited to request falls due.
    pub next: Option<DateTime<Utc>>,
    /// When each convoy's earliest waiting replacement falls due, by convoy and home.
    pub due: BTreeMap<ConvoyKey, DateTime<Utc>>,
    /// The ended convoys whose launches wait for the checkouts held for them to go: passed again
    /// as those checkouts change.
    pub waiting: BTreeSet<ConvoyKey>,
    /// The convoys whose launch its host holds, below its free-space floor or at its cap.
    pub held: BTreeSet<ConvoyKey>,
    /// The convoys whose own pass failed, and why: nothing is known to have been done for them.
    pub refused: BTreeMap<ConvoyKey, String>,
}

impl VesselRequestPass {
    fn extend(&mut self, other: Self) {
        self.requested.extend(other.requested);
        self.released.extend(other.released);
        self.next = self.next.into_iter().chain(other.next).min();
        self.due.extend(other.due);
        self.waiting.extend(other.waiting);
        self.held.extend(other.held);
        self.refused.extend(other.refused);
    }
}

/// A work that needs a vessel launch here.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    request: VesselLaunchRequest,
    kind: Option<String>,
}

/// The hosts a home actuates for beside its own, as they are now.
pub type ServedHosts = Arc<dyn Fn() -> BTreeSet<CanonicalHostId> + Send + Sync>;

/// Requests and releases the vessel launches placed on this home's hosts.
#[derive(Clone)]
pub struct VesselRequests {
    works: Arc<dyn ConvoyWorks>,
    reads: Arc<dyn LifecycleReads>,
    hosts: ServedHosts,
    local_host_ref: CanonicalHostId,
    terms: Option<Arc<dyn LeaseTerms>>,
}

impl VesselRequests {
    /// The requester for this home's own host, `local_host_ref`.
    pub fn new(works: Arc<dyn ConvoyWorks>, reads: Arc<dyn LifecycleReads>, local_host_ref: CanonicalHostId) -> Self {
        Self { works, reads, hosts: Arc::new(BTreeSet::new), local_host_ref, terms: None }
    }

    /// Serves the hosts `hosts` names too, read at each pass: they change as the home runs.
    pub fn actuating_for(mut self, hosts: ServedHosts) -> Self {
        self.hosts = hosts;
        self
    }

    fn served(&self) -> BTreeSet<CanonicalHostId> {
        let mut hosts = (self.hosts)();
        hosts.insert(self.local_host_ref.clone());
        hosts
    }

    /// Each lease held to the terms `terms` reads; without them a lease is uncapped.
    pub fn with_terms(mut self, terms: Arc<dyn LeaseTerms>) -> Self {
        self.terms = Some(terms);
        self
    }

    /// Every live convoy, and the convoy of each live launch here: what a pass at the start, or
    /// after missed changes, is given. A launch that does not read names no convoy: its entry does,
    /// once it reads.
    pub fn live(&self) -> Result<BTreeSet<ConvoyKey>, String> {
        let mut convoys: BTreeSet<ConvoyKey> = self.works.live()?.into_iter().collect();
        let vessels = self.reads.vessels()?;
        let here = vessels.home().to_owned();
        convoys.extend(
            vessels
                .every()?
                .into_iter()
                .filter(|record| record.home == here && !record.reading.ended())
                .map(|record| (record.convoy, record.convoy_home)),
        );
        Ok(convoys)
    }

    /// One pass over every live convoy and every launch this home holds, at `now`.
    pub async fn sync_once(&self, now: DateTime<Utc>) -> Result<VesselRequestPass, ResourceError> {
        let requests = self.clone();
        let convoys = spawn_blocking(flotilla_schema::reads::carry(move || requests.live())).await?;
        let pass = self.sync_convoys(&convoys, now).await;
        match pass.refused.values().next() {
            Some(refused) => Err(ResourceError::other(refused.clone())),
            None => Ok(pass),
        }
    }

    /// One pass over the works of `convoys` and their launches this home holds, at `now`: each
    /// convoy is read by its key, and its launches by the index of each of its works, whatever
    /// else this home holds.
    ///
    /// A convoy whose pass fails costs the others nothing: it is among the pass's `refused`.
    pub async fn sync_convoys(&self, convoys: &BTreeSet<ConvoyKey>, now: DateTime<Utc>) -> VesselRequestPass {
        if let Ok(pass) = self.sync_together(convoys, now).await {
            return pass;
        }
        let mut every = VesselRequestPass::default();
        for convoy in convoys {
            match self.sync_together(&BTreeSet::from([convoy.clone()]), now).await {
                Ok(pass) => every.extend(pass),
                Err(error) => {
                    every.refused.insert(convoy.clone(), error.to_string());
                }
            }
        }
        every
    }

    async fn sync_together(&self, convoys: &BTreeSet<ConvoyKey>, now: DateTime<Utc>) -> Result<VesselRequestPass, ResourceError> {
        let mut works = Vec::new();
        // Each convoy with what its launches are launches of; none for a convoy no home holds.
        let mut launch_ofs = Vec::new();
        // The relaunches of each convoy whose works' launches are read at every home, by work: a
        // standing one, or one a work of which was relaunched.
        let mut relaunching = Vec::new();
        for (convoy, convoy_home) in convoys {
            let read = self.works.convoy(convoy, convoy_home).await.map_err(ResourceError::other)?;
            let launch_of = flotilla_resources::convoy::launch_of(convoy);
            let of = read.map(|read| {
                works.extend(read.needing);
                if read.kept || read.relaunches.values().any(|relaunches| *relaunches > 0) {
                    relaunching.push(((convoy.clone(), convoy_home.clone()), read.relaunches, read.kept));
                }
                read.works.iter().map(|work| flotilla_resources::vessel_resource_name(launch_of, work)).collect::<Vec<_>>()
            });
            launch_ofs.push(((convoy.clone(), convoy_home.clone()), of));
        }
        let held = move |vessels: &dyn VesselRecords, here: &str| {
            let mut standing = Standing::new();
            for ((convoy, convoy_home), relaunches, kept) in relaunching {
                let every: Vec<VesselRecord> =
                    vessels.of_convoy(&convoy)?.into_iter().filter(|record| record.convoy_home == convoy_home).collect();
                for (work, relaunches) in relaunches {
                    let launch_of = flotilla_resources::vessel_resource_name(flotilla_resources::convoy::launch_of(&convoy), &work);
                    let launches = WorkLaunches::of(&work, &every, relaunches);
                    standing.insert((convoy.clone(), convoy_home.clone(), launch_of), Crew { launches, kept });
                }
            }
            let mut held = Vec::new();
            for ((convoy, convoy_home), of) in launch_ofs {
                match of {
                    Some(of) => {
                        for launch_of in of {
                            held.extend(vessels.launches(&convoy, &convoy_home, &launch_of, None)?);
                        }
                    }
                    // Its works are not read: its launches are found among the convoy's of every
                    // home, once, as the convoy goes.
                    None => {
                        let launches = vessels.of_convoy(&convoy)?.into_iter();
                        held.extend(launches.filter(|record| record.home == here && record.convoy_home == convoy_home));
                    }
                }
            }
            Ok((held, standing))
        };
        self.pass(works, held, now).await
    }

    /// Requests the launches `works` want and releases the live ones no work wants, given the
    /// launches `held` reads here.
    async fn pass(
        &self,
        works: Vec<WorkNeedingVessel>,
        held: impl FnOnce(&dyn VesselRecords, &str) -> Result<(Vec<VesselRecord>, Standing), String> + Send + 'static,
        now: DateTime<Utc>,
    ) -> Result<VesselRequestPass, ResourceError> {
        let here = self.reads.vessels().map_err(ResourceError::other)?.home().to_owned();
        let mut wanted = wanted(works, &here, &self.served(), &self.local_host_ref);
        if let Some(terms) = &self.terms {
            for Wanted { request, kind } in wanted.values_mut() {
                (request.realisation, request.cap) = terms.terms(kind.as_deref(), &request.host).await.map_err(ResourceError::other)?;
            }
        }
        let (mut pass, unwanted) = self
            .blocking(move |vessels| {
                let (held, standing) = held(vessels, &here)?;
                let plan = plan(&wanted, held, &standing, &here, now);
                let mut pass = VesselRequestPass { next: plan.next, due: plan.due, ..Default::default() };
                // A launch serving an earlier crew launch is released, its convoy live; the work's
                // next launch is requested once it has ended.
                for (launch, key) in &plan.stale {
                    match vessels.step(launch, &VesselStep::Replaced) {
                        Ok(record) => {
                            info!(vessel = %launch, convoy = %key.0, ended = record.reading.ended(), "vessel replaced for its crew's relaunch");
                            pass.released.push(launch.clone());
                        }
                        Err(error) => warn!(%launch, %error, "a vessel its crew's relaunch replaces could not be released"),
                    }
                }
                for (launch, realisation) in &plan.realise {
                    vessels.realise(launch, *realisation)?;
                }
                for request in plan.request {
                    match vessels.request(&request)? {
                        Some(launch) => pass.requested.push(launch),
                        None => {
                            debug!(launch_of = %request.launch_of(), host = %request.host, "the host holds the launch");
                            pass.held.insert((request.convoy, request.convoy_home));
                        }
                    }
                }
                Ok((pass, plan.unwanted))
            })
            .await?;
        // A live launch no work wants is kept while its convoy is live (its work is done, or not
        // yet placed again) or not read here, and released once its convoy has ended, by its record
        // or its tombstone; its release waits while the checkouts held for the convoy are live.
        let mut release = Vec::new();
        let mut judged = BTreeMap::<ConvoyKey, bool>::new();
        for (launch, key) in unwanted {
            let ended = match judged.get(&key) {
                Some(ended) => *ended,
                None => {
                    let ended = match self.works.standing(&key.0, &key.1).await.map_err(ResourceError::other)? {
                        ConvoyStanding::Live | ConvoyStanding::Unread => false,
                        ConvoyStanding::Ended => true,
                    };
                    judged.insert(key.clone(), ended);
                    ended
                }
            };
            if ended {
                release.push((launch, key));
            }
        }
        let (released, waiting) = self
            .blocking(move |vessels| {
                let (mut released, mut waiting) = (Vec::new(), BTreeSet::new());
                for (launch, key) in release {
                    match vessels.step(&launch, &VesselStep::Released) {
                        Ok(record) if record.reading.ended() => {
                            info!(vessel = %launch, convoy = %key.0, "vessel released");
                            released.push(launch)
                        }
                        Ok(_) => {
                            waiting.insert(key);
                        }
                        // Another step ended it first: there is nothing left to release.
                        Err(error) => warn!(%launch, %error, "a vessel no convoy needs could not be released"),
                    }
                }
                Ok((released, waiting))
            })
            .await?;
        pass.released.extend(released);
        pass.waiting = waiting;
        if !pass.requested.is_empty() || !pass.released.is_empty() {
            debug!(requested = ?pass.requested, released = ?pass.released, "vessel launches requested and released");
        }
        Ok(pass)
    }

    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn VesselRecords) -> Result<T, String> + Send + 'static,
    ) -> Result<T, ResourceError> {
        let reads = Arc::clone(&self.reads);
        spawn_blocking(flotilla_schema::reads::carry(move || work(reads.vessels()?))).await
    }
}

/// `work` on a blocking thread, its reads counted for the caller current here.
async fn spawn_blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, ResourceError> {
    tokio::task::spawn_blocking(carry(work)).await.map_err(|error| ResourceError::other(error.to_string()))?.map_err(ResourceError::other)
}

/// A convoy's identity: its name and its home.
pub type ConvoyKey = (String, String);

/// The works that need a launch here, keyed by convoy, its home and the work's launch name: those
/// placed on a host this home serves, and those not yet placed in a convoy homed here.
fn wanted(
    works: Vec<WorkNeedingVessel>,
    here: &str,
    hosts: &BTreeSet<CanonicalHostId>,
    local_host_ref: &CanonicalHostId,
) -> BTreeMap<(String, String, String), Wanted> {
    let mut wanted = BTreeMap::new();
    for work in works {
        let host = match work.host {
            Some(host) => host,
            None if work.convoy_home == here => local_host_ref.clone(),
            None => continue,
        };
        if !hosts.contains(&host) {
            continue;
        }
        let request = VesselLaunchRequest {
            convoy: work.convoy,
            convoy_home: work.convoy_home,
            work: work.work,
            host: host.as_str().to_owned(),
            realisation: None,
            cap: None,
            units: work.units,
        };
        wanted.insert((request.convoy.clone(), request.convoy_home.clone(), request.launch_of()), Wanted { request, kind: work.kind });
    }
    wanted
}

/// What a pass writes.
#[derive(Debug, Default, PartialEq, Eq)]
struct Plan {
    request: Vec<VesselLaunchRequest>,
    /// Live launches no work wants, each with its convoy: released once that has ended.
    unwanted: Vec<(String, ConvoyKey)>,
    /// Live launches here serving an earlier crew launch of their convoy: released now.
    stale: Vec<(String, ConvoyKey)>,
    /// Live launches storing no realisation, each with its work's.
    realise: Vec<(String, flotilla_resources::vessel_records::LeaseRealisation)>,
    next: Option<DateTime<Utc>>,
    /// Each convoy's earliest waiting replacement.
    due: BTreeMap<ConvoyKey, DateTime<Utc>>,
}

/// A work's launches at every home, and whether its convoy is a standing one.
struct Crew {
    launches: WorkLaunches,
    kept: bool,
}

/// The launches at every home of the works of standing and relaunched convoys, by convoy, its home
/// and the work's launch name.
type Standing = BTreeMap<(String, String, String), Crew>;

/// The launches to request, the live ones no work wants and the stale ones to release, given the
/// works `wanted` here, the launches `held` here, the works' launches at every home in `standing`,
/// and this home `here`, at `now`.
fn plan(
    wanted: &BTreeMap<(String, String, String), Wanted>,
    held: Vec<VesselRecord>,
    standing: &Standing,
    here: &str,
    now: DateTime<Utc>,
) -> Plan {
    let mut launches = BTreeMap::<(String, String, String), Vec<VesselRecord>>::new();
    for record in held {
        launches.entry((record.convoy.clone(), record.convoy_home.clone(), record.launch_of.clone())).or_default().push(record);
    }
    let mut plan = Plan::default();
    // A live launch here serving an earlier crew launch is released, wanted here
    // or not (its work may be placed elsewhere now).
    for (key, Crew { launches: work, .. }) in standing {
        let Some(newest) = work.newest.as_ref().filter(|newest| work.stale() && newest.home == here && !newest.reading.ended()) else {
            continue;
        };
        plan.stale.push((newest.name.clone(), (key.0.clone(), key.1.clone())));
        if let Some(held) = launches.get_mut(key) {
            held.retain(|record| record.name != newest.name);
        }
    }
    for (key, wanted) in wanted {
        let mut work = launches.remove(key).unwrap_or_default();
        work.sort_by_key(VesselRecord::launch_number);
        // A standing work's newest launch is its newest at any home (#4957); any other work's is
        // its newest here, which is judged by the launches here where a later one is elsewhere.
        let everywhere = standing.get(key);
        let here_alone;
        let launches = match everywhere {
            Some(crew) if crew.kept || crew.launches.newest.as_ref() == work.last() => &crew.launches,
            _ => {
                here_alone = WorkLaunches::of(&wanted.request.work, &work, 0);
                &here_alone
            }
        };
        let newest = launches.newest.as_ref();
        if launches.stale() {
            // Released where it is live (here, by the stale pass above); once ended, the work's
            // next launch serves its current crew launch.
            if newest.is_some_and(|newest| newest.reading.ended()) {
                plan.request.push(wanted.request.clone());
            }
            continue;
        }
        match newest {
            None => plan.request.push(wanted.request.clone()),
            Some(newest) if !newest.reading.ended() => {
                // Shim `vessel-unstored-realisation`: a lease placed before its realisation was
                // stored takes its work's, so its host's cap counts it. Only a launch held here is
                // written; a standing work's current launch at another home serves it there.
                if let (None, Some(realisation)) = (newest.realisation, wanted.request.realisation) {
                    if work.iter().any(|record| record.name == newest.name) {
                        plan.realise.push((newest.name.clone(), realisation));
                    }
                }
            }
            // A failed vessel fails its work; it is not replaced. A standing work's waits for its
            // standing role to relaunch it.
            Some(newest) if matches!(newest.reading, LifecycleReading::Failed { .. } | LifecycleReading::GaveUp { .. }) => {}
            Some(newest) if newest.reading == LifecycleReading::Released => plan.request.push(wanted.request.clone()),
            Some(newest) => {
                // Lost: replaced once the delay for the launches lost in a row has passed, until the
                // limit, which its convoy's home tells of.
                if launches.spent() {
                    debug!(launch_of = %key.2, lost = launches.lost, "no further launch is requested until its crew is relaunched");
                    continue;
                }
                let delay = PROVISIONING_RETRY_BACKOFF.delay(launches.lost);
                let delay = chrono::Duration::from_std(delay).unwrap_or(chrono::Duration::MAX);
                let due = newest.since.checked_add_signed(delay).unwrap_or(DateTime::<Utc>::MAX_UTC);
                if due <= now {
                    plan.request.push(wanted.request.clone());
                } else {
                    plan.next = Some(plan.next.map_or(due, |next| next.min(due)));
                    let convoy = plan.due.entry((key.0.clone(), key.1.clone())).or_insert(due);
                    *convoy = (*convoy).min(due);
                }
            }
        }
    }
    for record in launches.into_values().flatten().filter(|record| !record.reading.ended()) {
        let key = (record.convoy.clone(), record.convoy_home.clone());
        plan.unwanted.push((record.name, key));
    }
    plan
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use flotilla_resources::relaunches::LOST_LAUNCH_LIMIT;

    use super::*;

    fn at(seconds: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(seconds, 0).single().expect("time")
    }

    fn request(work: &str) -> VesselLaunchRequest {
        VesselLaunchRequest {
            convoy: "c".into(),
            convoy_home: "kiwi".into(),
            work: work.into(),
            host: "feta-host".into(),
            realisation: None,
            cap: None,
            units: Default::default(),
        }
    }

    fn wanted(works: &[&str]) -> BTreeMap<(String, String, String), Wanted> {
        works
            .iter()
            .map(|work| {
                let request = request(work);
                (("c".into(), "kiwi".into(), request.launch_of()), Wanted { request, kind: None })
            })
            .collect()
    }

    fn launch(work: &str, n: u64, since: i64, reading: LifecycleReading) -> VesselRecord {
        VesselRecord {
            name: format!("c-{work}#{n}"),
            home: "feta".into(),
            convoy: "c".into(),
            convoy_home: "kiwi".into(),
            launch_of: format!("c-{work}"),
            host: "feta-host".into(),
            requested_at: at(since),
            since: at(since),
            reading,
            realisation: None,
            units: Default::default(),
        }
    }

    fn lost() -> LifecycleReading {
        LifecycleReading::Lost { reason: None }
    }

    // A wanted work with no launch, or whose launch was released, is requested; a live launch is
    // kept, and a failed one is not replaced.
    #[test]
    fn a_wanted_work_is_kept_live_and_a_failed_one_is_not_replaced() {
        let held = vec![
            launch("live", 1, 0, LifecycleReading::InProgress),
            launch("released", 1, 0, LifecycleReading::Released),
            launch("failed", 1, 0, LifecycleReading::Failed { reason: "boom".into() }),
        ];
        let plan = plan(&wanted(&["new", "live", "released", "failed"]), held, &Standing::new(), "feta", at(100));
        assert_eq!(plan.request, vec![request("new"), request("released")]);
        assert!(plan.unwanted.is_empty());
        assert_eq!(plan.next, None);
    }

    /// Standing work `w`'s launches `held` here, with its convoy's `relaunches`.
    fn standing(held: &[VesselRecord], relaunches: u32) -> Standing {
        crew(held, relaunches, true)
    }

    fn crew(held: &[VesselRecord], relaunches: u32, kept: bool) -> Standing {
        let crew = Crew { launches: WorkLaunches::of("w", held, relaunches), kept };
        Standing::from([(("c".into(), "kiwi".into(), "c-w".into()), crew)])
    }

    // Behaviour (#4957): a standing work's launch serving an earlier crew launch than its convoy's
    // relaunches call for is released here while live, wanted here or not, and the next launch is
    // requested once it has ended. A failed launch serving the current crew launch waits for the
    // standing role's relaunch; a lost one is replaced after its delay as any work's is.
    #[test]
    fn a_standing_work_is_relaunched_in_place() {
        let live = vec![launch("w", 1, 0, LifecycleReading::InProgress)];
        let rolled = plan(&wanted(&["w"]), live.clone(), &standing(&live, 1), "feta", at(100));
        assert_eq!((rolled.stale, rolled.request), (vec![("c-w#1".to_owned(), ("c".to_owned(), "kiwi".to_owned()))], Vec::new()));
        assert!(rolled.unwanted.is_empty());
        let moved = plan(&BTreeMap::new(), live.clone(), &standing(&live, 1), "feta", at(100));
        assert_eq!(moved.stale.len(), 1, "a stale launch no work here wants is released too");
        let kept = plan(&wanted(&["w"]), live.clone(), &standing(&live, 0), "feta", at(100));
        assert!(kept.stale.is_empty() && kept.request.is_empty(), "a current live launch is kept");

        let released = vec![launch("w", 1, 0, LifecycleReading::Released)];
        assert_eq!(plan(&wanted(&["w"]), released.clone(), &standing(&released, 1), "feta", at(100)).request, vec![request("w")]);

        let failed = vec![launch("w", 1, 0, LifecycleReading::Failed { reason: "boom".into() })];
        assert!(plan(&wanted(&["w"]), failed.clone(), &standing(&failed, 0), "feta", at(100)).request.is_empty(), "it waits");
        assert_eq!(plan(&wanted(&["w"]), failed.clone(), &standing(&failed, 1), "feta", at(100)).request, vec![request("w")]);

        let lost = vec![launch("w", 1, 0, lost())];
        let early = plan(&wanted(&["w"]), lost.clone(), &standing(&lost, 0), "feta", at(29));
        assert_eq!((early.request.len(), early.next), (0, Some(at(30))));
        assert_eq!(plan(&wanted(&["w"]), lost.clone(), &standing(&lost, 0), "feta", at(30)).request, vec![request("w")]);

        let elsewhere = vec![VesselRecord { home: "brie".into(), ..launch("w", 1, 0, LifecycleReading::InProgress) }];
        let waits = plan(&wanted(&["w"]), Vec::new(), &standing(&elsewhere, 1), "feta", at(100));
        assert!(waits.stale.is_empty() && waits.request.is_empty(), "another home releases its own stale launch first");
    }

    // A lost launch is replaced once the delay for the launches lost in a row has passed: 30 s
    // after one, 60 s after two; until then the pass says when to look again.
    #[test]
    fn a_lost_launch_is_replaced_after_its_delay() {
        let one = vec![launch("w", 1, 0, lost())];
        let early = plan(&wanted(&["w"]), one.clone(), &Standing::new(), "feta", at(29));
        assert!(early.request.is_empty());
        assert_eq!(early.next, Some(at(30)));
        assert_eq!(plan(&wanted(&["w"]), one, &Standing::new(), "feta", at(30)).request, vec![request("w")]);

        let two = vec![launch("w", 1, 0, lost()), launch("w", 2, 40, lost())];
        assert_eq!(plan(&wanted(&["w"]), two.clone(), &Standing::new(), "feta", at(99)).next, Some(at(100)));
        assert_eq!(plan(&wanted(&["w"]), two, &Standing::new(), "feta", at(100)).request, vec![request("w")]);

        // A launch that ran between two losses resets nothing: only the trailing run counts.
        let reset = vec![launch("w", 1, 0, lost()), launch("w", 2, 10, LifecycleReading::Released), launch("w", 3, 40, lost())];
        assert_eq!(plan(&wanted(&["w"]), reset, &Standing::new(), "feta", at(70)).request, vec![request("w")]);
    }

    // Launches are not chased for ever: once the limit of launches lost in a row is reached, no
    // further one is requested and no pass waits to, until the crew is relaunched, when the count
    // starts afresh.
    #[test]
    fn lost_launches_stop_at_their_limit() {
        let held: Vec<_> = (1..=LOST_LAUNCH_LIMIT as u64).map(|n| launch("w", n, 0, lost())).collect();
        for kept in [true, false] {
            let plan = |held: &[VesselRecord], relaunches, now| {
                plan(&wanted(&["w"]), held.to_vec(), &crew(held, relaunches, kept), "feta", at(now))
            };
            let spent = plan(&held, 0, 1_000_000);
            assert!(spent.request.is_empty());
            assert_eq!(spent.next, None);
            assert_eq!(plan(&held, 1, 0).request, vec![request("w")]);
            let again: Vec<_> = held.iter().cloned().chain([launch("w", LOST_LAUNCH_LIMIT as u64 + 1, 0, lost())]).collect();
            assert_eq!(plan(&again, 1, 29).next, Some(at(30)));
        }
    }

    // A live launch no work wants is handed back with its convoy, to be judged by where that
    // convoy stands; an ended launch is left as it is.
    #[test]
    fn an_unwanted_live_launch_is_judged_by_its_convoy() {
        let held = vec![launch("w", 1, 0, LifecycleReading::Ready { identity: "env".into() }), launch("lost", 1, 0, lost())];
        let plan = plan(&BTreeMap::new(), held, &Standing::new(), "feta", at(0));
        assert_eq!(plan.unwanted, vec![("c-w#1".to_owned(), ("c".to_owned(), "kiwi".to_owned()))]);
        assert!(plan.request.is_empty());
    }
}
