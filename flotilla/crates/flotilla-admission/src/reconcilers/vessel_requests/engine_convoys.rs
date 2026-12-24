//! [`ConvoyWorks`] read from the engine's convoy launches, this home's and those replicated here
//! (#3108, #4412): each launch is composed by its key.

use std::sync::Arc;

use flotilla_protocol::CanonicalHostId;
use flotilla_resources::{convoy_compose::compose, lifecycle_reads::LifecycleReads, Convoy, ResourceObject, WorkPhase};
use flotilla_store::load_metrics::carry;

use super::{ConvoyKey, ConvoyStanding, ConvoyWorks, ConvoyWorksRead, WorkNeedingVessel};

/// The engine's convoy launches in one namespace, read through `reads`.
#[derive(Clone)]
pub struct EngineConvoyWorks {
    reads: Arc<dyn LifecycleReads>,
    namespace: String,
}

impl EngineConvoyWorks {
    pub fn new(reads: Arc<dyn LifecycleReads>, namespace: impl Into<String>) -> Self {
        Self { reads, namespace: namespace.into() }
    }

    /// `work` over the readings, on a blocking thread: the engine's reads are synchronous.
    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn LifecycleReads, &str) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let (reads, namespace) = (Arc::clone(&self.reads), self.namespace.clone());
        tokio::task::spawn_blocking(carry(move || work(reads.as_ref(), &namespace))).await.map_err(|error| error.to_string())?
    }

    /// Launch `convoy` held at `convoy_home`, composed by its key.
    async fn read(&self, convoy: &str, convoy_home: &str) -> Result<Option<ResourceObject<Convoy>>, String> {
        let (convoy, convoy_home) = (convoy.to_owned(), convoy_home.to_owned());
        self.blocking(move |reads, namespace| Ok(compose(reads, namespace, &convoy, Some(&convoy_home))?.map(|view| view.object))).await
    }
}

fn standing(convoy: &ResourceObject<Convoy>) -> ConvoyStanding {
    if convoy.status.as_ref().is_some_and(|status| status.phase.is_terminal()) {
        ConvoyStanding::Ended
    } else {
        ConvoyStanding::Live
    }
}

/// The works of `convoy`, named `name` and homed at `convoy_home`, that run on a vessel now. A
/// standing convoy keeps its crew running, so its failed work is among them, waiting on its
/// relaunch in place (#4957), and so is its finished work, whose crew a roll relaunches too (#5283).
fn works(name: &str, convoy_home: &str, convoy: &ResourceObject<Convoy>) -> Vec<WorkNeedingVessel> {
    let Some(status) = convoy.status.as_ref().filter(|status| !status.phase.is_terminal()) else { return Vec::new() };
    let Some(snapshot) = status.workflow_snapshot.as_ref() else { return Vec::new() };
    let standing = flotilla_resources::convoy::reconcile::is_ensured(convoy);
    snapshot
        .vessels
        .iter()
        .filter(|requirement| {
            status
                .work
                .get(&requirement.name)
                .is_some_and(|work| needs_vessel(work.phase) || (standing && matches!(work.phase, WorkPhase::Failed | WorkPhase::Complete)))
        })
        .filter_map(|requirement| {
            let (host, kind) = placed_host(convoy, &requirement.name)?;
            Some(WorkNeedingVessel {
                convoy: name.to_owned(),
                convoy_home: convoy_home.to_owned(),
                work: requirement.name.clone(),
                host,
                kind: Some(kind),
            })
        })
        .collect()
}

/// Whether a work in `phase` runs on a vessel.
fn needs_vessel(phase: WorkPhase) -> bool {
    matches!(phase, WorkPhase::Ready | WorkPhase::Launching | WorkPhase::Running | WorkPhase::Stalled | WorkPhase::Interrupted)
}

/// Where `work` of `convoy` is placed, with the fulfilment kind it is realised from: on its
/// vessel's pin, else on its convoy's placement; a host of `None` is not yet placed. `None` when
/// no fulfilment kind is pinned, so it runs on no vessel.
fn placed_host(convoy: &ResourceObject<Convoy>, work: &str) -> Option<(Option<CanonicalHostId>, String)> {
    if let Some(pin) = flotilla_resources::vessel_placement_pin(convoy, work) {
        return Some((Some(pin.decision.target_host.reference), pin.kind_ref));
    }
    let kind = flotilla_resources::pinned_placement_ref(convoy)?.to_owned();
    let host =
        convoy.status.as_ref().and_then(|status| status.placement_decision.as_ref()).map(|decision| decision.target_host.reference.clone());
    Some((host, kind))
}

#[async_trait::async_trait]
impl ConvoyWorks for EngineConvoyWorks {
    /// Every live launch at every home: read at the start and after missed changes alone.
    fn live(&self) -> Result<Vec<ConvoyKey>, String> {
        let convoys = self.reads.convoys()?;
        Ok(convoys.every()?.records.into_iter().filter(|record| record.ended.is_none()).map(|record| (record.name, record.home)).collect())
    }

    async fn convoy(&self, convoy: &str, convoy_home: &str) -> Result<Option<ConvoyWorksRead>, String> {
        let Some(object) = self.read(convoy, convoy_home).await? else { return Ok(None) };
        // A standing convoy's relaunches, by work, from its record's seats.
        let relaunches = if flotilla_resources::convoy::reconcile::is_ensured(&object) {
            let (name, home) = (convoy.to_owned(), convoy_home.to_owned());
            let record = self.blocking(move |reads, _| reads.convoys()?.get(&name, Some(&home))).await?;
            record.map(|record| record.seats.keys().map(|work| (work.clone(), record.relaunches(work))).collect())
        } else {
            None
        };
        Ok(Some(ConvoyWorksRead {
            relaunches,
            standing: standing(&object),
            works: object
                .status
                .iter()
                .filter_map(|status| status.workflow_snapshot.as_ref())
                .flat_map(|snapshot| snapshot.vessels.iter().map(|requirement| requirement.name.clone()))
                .collect(),
            needing: works(convoy, convoy_home, &object),
        }))
    }

    async fn standing(&self, convoy: &str, convoy_home: &str) -> Result<ConvoyStanding, String> {
        if let Some(object) = self.read(convoy, convoy_home).await? {
            return Ok(standing(&object));
        }
        let (convoy, convoy_home) = (convoy.to_owned(), convoy_home.to_owned());
        let archived = self.blocking(move |reads, _| reads.convoys()?.archived(&convoy, &convoy_home)).await?;
        Ok(if archived { ConvoyStanding::Ended } else { ConvoyStanding::Unread })
    }
}
