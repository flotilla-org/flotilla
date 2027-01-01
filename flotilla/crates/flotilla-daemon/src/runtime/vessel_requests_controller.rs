//! Vessel requests (#4412) as their own policy on the engine's shared [`Runner`], not a loop of
//! their own: the runner follows the convoys and vessels at every home, and this home's checkout
//! records, in the store's log.
//!
//! It decides for convoys, each named by its key (its name and home), and passes the convoys a
//! change names together:
//!
//! - every live convoy and the convoy of each live launch here, at the start and at a rescan;
//! - a convoy, at a commit of its record, its own home's or replicated;
//! - a launch's convoy, at a commit of the launch, its own home's or replicated: a work's next launch
//!   here may wait for its last one, at another home, to end;
//! - an ended convoy whose launches wait for its checkouts to go, at a commit of a checkout it holds;
//! - a convoy whose launch a host holds, at a commit of any launch here, of any host's spec, or of
//!   a host's observation here;
//! - a convoy at the time its waiting replacement falls due, and after a failed pass at a backoff
//!   that doubles from a second to a minute.
//!
//! A pass runs on the runner's turn: the changes committed meanwhile are taken together for the
//! next.

use std::{collections::BTreeMap, collections::BTreeSet, ops::ControlFlow, sync::Arc, time::Duration};

use async_trait::async_trait;
use flotilla_admission::reconcilers::vessel_requests::{ConvoyKey, VesselRequests};
use flotilla_engine_store::follow::Followed;
use flotilla_provisioning::engine::controller::{Policy, Runner, Trigger};
use flotilla_provisioning::stored::host::{HostObservation, HostRecord};
use flotilla_resources::{checkout_records::CheckoutHolder, lifecycle_reads::LifecycleReads, unreadable::refused_by};
use flotilla_schema::{Identity, Kind, KindCode, Timestamp};
use tracing::{debug, info_span, warn, Instrument};

pub(super) struct VesselRequestsPolicy {
    requests: VesselRequests,
    reads: Arc<dyn LifecycleReads>,
    here: String,
    vessels: Vec<KindCode>,
    checkouts: Vec<KindCode>,
    /// A host's spec, which holds its cap, and this home's observation of a host, which holds its
    /// free-space judgement.
    hosts: [KindCode; 2],
    /// The ended convoys whose launches wait for their checkouts to go: passed again as those
    /// checkouts change.
    waiting: BTreeSet<ConvoyKey>,
    /// The convoys whose launch a host holds: passed again as a launch here changes, since one
    /// ending frees a slot, and as a host's spec or observation changes.
    held: BTreeSet<ConvoyKey>,
    /// Failed passes in a row.
    failures: u32,
}

impl VesselRequestsPolicy {
    /// The policy for `requests`, reading launches and checkouts through `reads`.
    pub(super) fn new(requests: VesselRequests, reads: Arc<dyn LifecycleReads>) -> Result<Self, String> {
        let vessels = reads.vessels()?;
        let (here, vessel_codes) = (vessels.home().to_owned(), vessels.codes());
        let checkouts = reads.checkouts()?.codes();
        let hosts = [<HostRecord as Kind>::CODE, <HostObservation as Kind>::CODE];
        Ok(Self {
            requests,
            reads,
            here,
            vessels: vessel_codes,
            checkouts,
            hosts,
            waiting: BTreeSet::new(),
            held: BTreeSet::new(),
            failures: 0,
        })
    }

    /// The kinds the runner follows beside the convoys.
    pub(super) fn followed(&self) -> Vec<KindCode> {
        self.vessels.iter().chain(&self.checkouts).chain(&self.hosts).copied().collect()
    }

    pub(super) fn home(&self) -> &str {
        &self.here
    }

    /// The convoy vessel launch `launch`, at any home, was made for.
    fn launch_convoy(&self, launch: &Identity) -> Result<Option<ConvoyKey>, String> {
        Ok(self.reads.vessels()?.get(&launch.name, Some(&launch.home))?.map(|record| (record.convoy, record.convoy_home)))
    }

    /// The waiting convoys checkout `identity` names: the one holding it; every one when it is
    /// held by none any more or cannot be read.
    fn holding(&self, identity: &Identity) -> Vec<ConvoyKey> {
        let holder = self.reads.checkouts().and_then(|checkouts| checkouts.get(&identity.name, Some(&identity.home)));
        match holder {
            Ok(Some(record)) => match record.holder {
                Some(held) => {
                    let holds = |(name, home): &&ConvoyKey| held.may_be(&CheckoutHolder::convoy(name.as_str(), home.as_str()));
                    self.waiting.iter().filter(holds).cloned().collect()
                }
                None => self.waiting.iter().cloned().collect(),
            },
            Ok(None) => self.waiting.iter().cloned().collect(),
            Err(error) => {
                warn!(checkout = %identity.name, %error, "a changed checkout could not be read: every waiting convoy is passed again");
                self.waiting.iter().cloned().collect()
            }
        }
    }
}

/// The wait before passing again after `failures` failed passes in a row.
fn backoff(failures: u32) -> Duration {
    Duration::from_secs(1).saturating_mul(1_u32 << failures.saturating_sub(1).min(6)).min(Duration::from_secs(60))
}

#[async_trait]
impl Policy for VesselRequestsPolicy {
    type Done = ();
    /// A host this home serves was taken up: every convoy is passed again, for the works placed there.
    type Wake = ();
    type Name = ConvoyKey;

    fn kind(&self) -> &'static str {
        "VesselRequests"
    }

    fn live(&self) -> Result<Vec<ConvoyKey>, String> {
        Ok(self.requests.live()?.into_iter().collect())
    }

    /// Every home's convoys are followed: a convoy homed elsewhere may place a work here.
    fn own(&self, identity: &Identity, _home: &str) -> Option<ConvoyKey> {
        Some((identity.name.clone(), identity.home.clone()))
    }

    fn touches(&self, followed: &Followed) -> Vec<ConvoyKey> {
        match followed {
            Followed::Changed(identity) if self.vessels.contains(&identity.kind) => {
                // Only a launch here holds a slot here.
                let held = self.held.iter().filter(|_| identity.home == self.here);
                let mut convoys: Vec<ConvoyKey> = held.cloned().collect();
                match self.launch_convoy(identity) {
                    Ok(convoy) => convoys.extend(convoy),
                    Err(error) => warn!(launch = %identity.name, %error, "a changed launch could not be read"),
                }
                convoys
            }
            Followed::Changed(identity) if self.checkouts.contains(&identity.kind) && !self.waiting.is_empty() => self.holding(identity),
            Followed::Changed(identity) if self.hosts[0] == identity.kind => self.held.iter().cloned().collect(),
            Followed::Changed(identity) if self.hosts[1] == identity.kind && identity.home == self.here => {
                self.held.iter().cloned().collect()
            }
            Followed::Changed(_) => Vec::new(),
            // Another home's convoys moved unseen; this home's rescan reads what is live already.
            Followed::Rescan(home) if *home != self.here => self.live().unwrap_or_else(|error| {
                warn!(%error, "the live convoys could not be read at a rescan");
                Vec::new()
            }),
            Followed::Rescan(_) => Vec::new(),
        }
    }

    async fn evaluate(&mut self, runner: &mut Runner<(), ConvoyKey>, touched: BTreeMap<ConvoyKey, Trigger>) {
        let convoys: BTreeSet<ConvoyKey> = touched.into_keys().collect();
        for convoy in &convoys {
            runner.unschedule(convoy);
        }
        let span = info_span!("vessel_requests.pass", convoys = convoys.len());
        let pass = self.requests.sync_convoys(&convoys, runner.clock().now()).instrument(span).await;
        let passed = |convoy: &ConvoyKey| convoys.contains(convoy) && !pass.refused.contains_key(convoy);
        self.waiting.retain(|convoy| !passed(convoy));
        self.held.retain(|convoy| !passed(convoy));
        self.waiting.extend(pass.waiting);
        self.held.extend(pass.held);
        for (convoy, due) in pass.due {
            runner.retry_at(&convoy, Timestamp::from_datetime(&due));
        }
        // One refused for an unreadable record waits for that record's next entry.
        let kinds: Vec<KindCode> =
            self.reads.convoys().map(|convoys| convoys.codes()).unwrap_or_default().into_iter().chain(self.followed()).collect();
        let mut failed = Vec::new();
        for (convoy, error) in pass.refused {
            match refused_by(self.reads.as_ref(), &kinds, &error) {
                Some(unreadable) => {
                    debug!(convoy = %convoy.0, %error, "a vessel request pass waits for a record this build cannot read");
                    runner.when_record_changes(&convoy, unreadable);
                }
                None => failed.push((convoy, error)),
            }
        }
        if failed.is_empty() {
            self.failures = 0;
            return;
        }
        self.failures += 1;
        let after = chrono::Duration::from_std(backoff(self.failures)).unwrap_or(chrono::Duration::MAX);
        let at = Timestamp::from_datetime(&(runner.clock().now() + after));
        for (convoy, error) in failed {
            warn!(convoy = %convoy.0, failures = self.failures, %error, "a vessel request pass failed");
            runner.retry_at(&convoy, at);
        }
    }

    /// It runs no flights.
    async fn landed(&mut self, _runner: &mut Runner<(), ConvoyKey>, _convoy: ConvoyKey, (): ()) {}

    async fn woken(&mut self, runner: &mut Runner<(), ConvoyKey>, (): ()) -> ControlFlow<()> {
        let now = Timestamp::from_datetime(&runner.clock().now());
        match self.live() {
            Ok(convoys) => convoys.iter().for_each(|convoy| runner.retry_at(convoy, now)),
            Err(error) => warn!(%error, "the live convoys could not be read as a host was taken up"),
        }
        ControlFlow::Continue(())
    }
}
