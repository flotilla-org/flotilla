//! [`ConvoyWorks`] read from the engine's convoy launches, this home's and those replicated here
//! (#3108, #4412): each launch is read by its key.

use std::sync::Arc;

use flotilla_protocol::CanonicalHostId;
use flotilla_resources::{
    capabilities::CapabilityDeclarations,
    convoy_reads::{self, ConvoyRead, ConvoyReads},
    convoy_records::{ListedConvoy, Over},
    lifecycle_reads::LifecycleReads,
    WorkPhase,
};
use flotilla_store::load_metrics::carry;

use super::{ConvoyKey, ConvoyStanding, ConvoyWorks, ConvoyWorksRead, WorkNeedingVessel};

/// The engine's convoy launches, read through `reads`.
#[derive(Clone)]
pub struct EngineConvoyWorks {
    reads: Arc<dyn LifecycleReads>,
    declared: Arc<CapabilityDeclarations>,
}

impl EngineConvoyWorks {
    /// The works, each vessel holding the units `declared` says its needs take.
    pub fn new(reads: Arc<dyn LifecycleReads>, declared: Arc<CapabilityDeclarations>) -> Self {
        Self { reads, declared }
    }

    /// `work` over the readings, on a blocking thread: the engine's reads are synchronous.
    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn LifecycleReads) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let reads = Arc::clone(&self.reads);
        tokio::task::spawn_blocking(carry(move || work(reads.as_ref()))).await.map_err(|error| error.to_string())?
    }

    /// Launch `convoy` held at `convoy_home`, read by its key.
    async fn read(&self, convoy: &str, convoy_home: &str) -> Result<Held, String> {
        let (convoy, convoy_home) = (convoy.to_owned(), convoy_home.to_owned());
        self.blocking(move |reads| {
            let ConvoyReads { mut convoys, unreadable } = convoy_reads::named(reads, &convoy, Some(&convoy_home))?;
            Ok(match convoys.pop() {
                Some(convoy) => Held::Read(Box::new(convoy)),
                None if unreadable.is_empty() => Held::Absent,
                None => Held::Unreadable,
            })
        })
        .await
    }
}

/// What a store holds under a launch's name and home.
enum Held {
    Read(Box<ConvoyRead>),
    /// A launch that cannot be read: it is live, and no work of it is told.
    Unreadable,
    Absent,
}

fn standing(convoy: &ConvoyRead) -> ConvoyStanding {
    if convoy.is_over() {
        ConvoyStanding::Ended
    } else {
        ConvoyStanding::Live
    }
}

/// The works of `convoy` that run on a vessel now. A
/// standing convoy keeps its crew running, so its failed work is among them, waiting on its
/// relaunch in place (#4957), and so is its finished work, whose crew a roll relaunches too (#5283).
fn works(convoy: &ConvoyRead, declared: &CapabilityDeclarations) -> Vec<WorkNeedingVessel> {
    if convoy.is_over() {
        return Vec::new();
    }
    let standing = convoy.launch.standing();
    convoy
        .workflow()
        .vessels
        .iter()
        .filter(|requirement| {
            convoy
                .work
                .get(&requirement.name)
                .is_some_and(|work| needs_vessel(work.phase) || (standing && matches!(work.phase, WorkPhase::Failed | WorkPhase::Complete)))
        })
        .filter_map(|requirement| {
            let (host, kind) = placed_host(convoy, &requirement.name)?;
            Some(WorkNeedingVessel {
                convoy: convoy.name().to_owned(),
                convoy_home: convoy.launch.home.clone(),
                work: requirement.name.clone(),
                host,
                kind: Some(kind),
                units: declared.units(requirement.every_need()),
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
fn placed_host(convoy: &ConvoyRead, work: &str) -> Option<(Option<CanonicalHostId>, String)> {
    if let Some(pin) = flotilla_resources::vessel_placement_pin(convoy, work) {
        return Some((Some(pin.decision.target_host.reference.clone()), pin.kind_ref.clone()));
    }
    let kind = flotilla_resources::pinned_placement_ref(convoy)?.to_owned();
    let host = convoy.launch.placement().map(|decision| decision.target_host.reference.clone());
    Some((host, kind))
}

#[async_trait::async_trait]
impl ConvoyWorks for EngineConvoyWorks {
    /// Every live launch at every home: read at the start and after missed changes alone.
    fn live(&self) -> Result<Vec<ConvoyKey>, String> {
        let convoys = self.reads.convoys()?;
        let open = |convoy: &ListedConvoy| convoy.read.as_ref().is_some_and(|record| record.open);
        Ok(convoys.unretired()?.into_iter().filter(open).map(|convoy| (convoy.name, convoy.home)).collect())
    }

    async fn convoy(&self, convoy: &str, convoy_home: &str) -> Result<Option<ConvoyWorksRead>, String> {
        let convoy = match self.read(convoy, convoy_home).await? {
            Held::Read(convoy) => convoy,
            Held::Unreadable => {
                return Ok(Some(ConvoyWorksRead {
                    standing: ConvoyStanding::Live,
                    works: Default::default(),
                    needing: Vec::new(),
                    relaunches: None,
                }));
            }
            Held::Absent => return Ok(None),
        };
        // A standing convoy's relaunches, by work, from its record's seats.
        let relaunches = convoy
            .launch
            .standing()
            .then(|| convoy.launch.seats.keys().map(|work| (work.clone(), convoy.launch.relaunches(work))).collect());
        Ok(Some(ConvoyWorksRead {
            relaunches,
            standing: standing(&convoy),
            works: convoy.workflow().vessels.iter().map(|requirement| requirement.name.clone()).collect(),
            needing: works(&convoy, &self.declared),
        }))
    }

    async fn standing(&self, convoy: &str, convoy_home: &str) -> Result<ConvoyStanding, String> {
        let named = convoy.to_owned();
        match self.blocking(move |reads| Ok(reads.convoys()?.over(&named).ok().flatten())).await? {
            Some((home, Over::Open)) if home == convoy_home => return Ok(ConvoyStanding::Live),
            Some((home, Over::Ended)) if home == convoy_home => return Ok(ConvoyStanding::Ended),
            // Its works decide it, the copy read is another home's, or it does not read.
            _ => {}
        }
        match self.read(convoy, convoy_home).await? {
            Held::Read(convoy) => return Ok(standing(&convoy)),
            Held::Unreadable => return Ok(ConvoyStanding::Live),
            Held::Absent => {}
        }
        let (convoy, convoy_home) = (convoy.to_owned(), convoy_home.to_owned());
        let archived = self.blocking(move |reads| reads.convoys()?.archived(&convoy, &convoy_home)).await?;
        Ok(if archived { ConvoyStanding::Ended } else { ConvoyStanding::Unread })
    }
}
