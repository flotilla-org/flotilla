//! The records the Message path reads about the convoys, crews and declarations its messages name,
//! each read by its key (#3108): a convoy's copies by name, a session, artifact, repository or
//! vessel by name, a declaration by name, a seat's sessions through its convoy's vessel, and the
//! newest launches of a standing role at each home, and this home's live session launches. No read
//! here lists a kind whole.

use std::{
    collections::BTreeSet,
    sync::{Arc, OnceLock},
};

use flotilla_address::{Address, Kind};
use flotilla_engine_store::stream::Service;
use flotilla_resources::{
    artifact_records::ArtifactRecords,
    convoy::engine::convoy_records,
    convoy_reads::{self, ConvoyRead},
    crew_sessions::{self, CrewLaunch},
    forge_records::ForgeRecords,
    lifecycle_reads::LifecycleReads,
    observation_records::ObservationRecords,
    project_records::ProjectRecords,
    repository_records::RepositoryRecords,
    vessel_records::VesselRecord,
    FleetDesignation, Project, ResourceError, ResourceObject,
};
use flotilla_schema::reads::carry;
use flotilla_store::kind_ports::{KindKeyed, KindListed};

use crate::attention::convoy_of;

/// A convoy as this home holds it: its own launch, else the first another home's replica holds.
#[derive(Debug, Clone)]
pub struct HeldConvoy {
    pub convoy: ConvoyRead,
    /// Whether any home's launch of the name is not over.
    pub live: bool,
}

/// What a sentence to a person calls the party at `address`: a convoy's crew as its launch's record
/// says, a standing role with its project, any other by its role.
pub(crate) fn party_called(reads: &dyn LifecycleReads, address: &Address) -> Result<String, String> {
    let name = address.name();
    let Some(at) = convoy_of(address) else {
        return Ok(address.get(Kind::Project).map_or_else(|| name.to_owned(), |project| format!("the {project} {name}")));
    };
    for record in convoy_records(&at) {
        if let Some(convoy) = convoy_reads::one_of_each(convoy_reads::named(reads, &record, None)?.convoys).pop() {
            let launch = &convoy.launch;
            return Ok(if address.kind() == Kind::Convoy { launch.called() } else { launch.crew_called(name) });
        }
    }
    Ok(unread(name))
}

/// What a sentence calls the crew member `role` of a convoy whose record can't be read.
pub(crate) fn unread(role: &str) -> String {
    format!("{role} in a convoy that can't be read here")
}

/// Keyed reads of the records messages name, at one home.
pub struct KeyedReads {
    home: String,
    service: Arc<Service>,
    kinds: MessageKinds,
    /// The engine's convoy, vessel and crew session records; the composition root installs them.
    lifecycle: OnceLock<Arc<dyn LifecycleReads>>,
    /// The engine's definition and artifact records; the composition root installs them.
    records: OnceLock<RecordPorts>,
}

/// The declarations a message's delivery reads, each by its name; the Projects
/// are also read whole, for the person roles they declare.
#[derive(Clone)]
pub struct MessageKinds {
    pub projects: Arc<dyn KindKeyed<Project>>,
    pub project_declarations: Arc<dyn KindListed<Project>>,
    pub designations: Arc<dyn KindKeyed<FleetDesignation>>,
}

/// The engine's ports for the records a message names that are not lifecycle records, each read
/// by its key or through an index.
#[derive(Clone)]
pub struct RecordPorts {
    pub forges: Arc<dyn ForgeRecords>,
    pub repositories: Arc<dyn RepositoryRecords>,
    pub artifacts: Arc<dyn ArtifactRecords>,
    pub projects: Arc<dyn ProjectRecords>,
    pub observations: Arc<dyn ObservationRecords>,
}

impl KeyedReads {
    pub fn new(home: &str, service: Arc<Service>, kinds: MessageKinds) -> Self {
        Self { home: home.to_owned(), service, kinds, lifecycle: OnceLock::new(), records: OnceLock::new() }
    }

    /// Installs the engine's record ports; the composition root owns them.
    pub fn install_records(&self, ports: RecordPorts) -> Result<(), String> {
        self.records.set(ports).map_err(|_| "record ports are already installed".to_owned())
    }

    pub(crate) fn records(&self) -> Result<&RecordPorts, String> {
        self.records.get().ok_or_else(|| "the engine's record ports are not installed".to_owned())
    }

    /// Installs the engine's lifecycle reads; the composition root owns them.
    pub fn install_lifecycle(&self, reads: Arc<dyn LifecycleReads>) -> Result<(), String> {
        self.lifecycle.set(reads).map_err(|_| "lifecycle reads are already installed".to_owned())
    }

    pub fn home(&self) -> &str {
        &self.home
    }

    pub(crate) fn kinds(&self) -> &MessageKinds {
        &self.kinds
    }

    pub(crate) fn lifecycle(&self) -> Result<Arc<dyn LifecycleReads>, String> {
        self.lifecycle.get().cloned().ok_or_else(|| "the engine's lifecycle reads are not installed".to_owned())
    }

    /// `read` over the lifecycle reads, off the async workers: each is a store read.
    pub(crate) async fn blocking<T: Send + 'static>(
        &self,
        read: impl FnOnce(&dyn LifecycleReads) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let reads = self.lifecycle()?;
        tokio::task::spawn_blocking(carry(move || read(reads.as_ref()))).await.map_err(|error| error.to_string())?
    }

    /// Every home this store holds records of, this one among them.
    pub(crate) fn homes(&self) -> BTreeSet<String> {
        self.service.homes().into_iter().chain([self.home.clone()]).collect()
    }

    /// Convoy `name`: this home's launch, else the first another home holds, a retired one with how
    /// it ended, and whether any is live.
    pub async fn convoy(&self, name: &str) -> Result<Option<HeldConvoy>, String> {
        let name = name.to_owned();
        self.blocking(move |reads| {
            let convoys = convoy_reads::named(reads, &name, None)?.convoys;
            let live = convoys.iter().any(|convoy| !convoy.is_over());
            Ok(convoy_reads::one_of_each(convoys).pop().map(|convoy| HeldConvoy { convoy, live }))
        })
        .await
    }

    /// Project `name`'s declaration.
    pub async fn project(&self, namespace: &str, name: &str) -> Result<Option<ResourceObject<Project>>, ResourceError> {
        found(self.kinds.projects.get(namespace, name).await)
    }

    /// The sessions holding `role` in work `work` of `convoy` ([`seat_launches`]).
    pub async fn work_sessions(&self, convoy: &str, convoy_home: &str, work: &str, role: &str) -> Result<Vec<String>, String> {
        let (convoy, convoy_home, work, role) = (convoy.to_owned(), convoy_home.to_owned(), work.to_owned(), role.to_owned());
        let homes = self.homes();
        self.blocking(move |reads| {
            let launches = seat_launches(reads, &homes, &convoy, &convoy_home, &work, &role)?;
            Ok(launches.into_iter().map(|launch| launch.session().to_owned()).collect())
        })
        .await
        .inspect_err(|error| tracing::debug!(%error, "a convoy role's sessions could not be read"))
    }

    /// The newest vessel launch of work `work` of `convoy`: this home's, else the latest requested
    /// at another home.
    pub async fn vessel(&self, convoy: &str, convoy_home: &str, work: &str) -> Result<Option<VesselRecord>, String> {
        let (convoy, convoy_home, work, here) = (convoy.to_owned(), convoy_home.to_owned(), work.to_owned(), self.home.clone());
        let mut homes = self.homes();
        homes.insert(convoy_home.clone());
        self.blocking(move |reads| {
            let vessels = reads.vessels()?;
            let launch_of = flotilla_resources::vessel_resource_name(flotilla_resources::convoy::launch_of(&convoy), &work);
            let mut newest: Option<VesselRecord> = None;
            for home in &homes {
                let Some(vessel) = vessels.newest(&convoy, &convoy_home, &launch_of, Some(home))? else { continue };
                let replaces = newest
                    .as_ref()
                    .is_none_or(|held| held.home != here && (vessel.home == here || vessel.requested_at > held.requested_at));
                if replaces {
                    newest = Some(vessel);
                }
            }
            Ok(newest)
        })
        .await
    }

    /// Convoy launch `name` as framing reads it: this home's record, else the first another home
    /// holds. A launch whose record cannot be read keeps its project and no workflow.
    pub async fn framed_convoy(&self, name: &str) -> Result<Option<crate::framing::FramedConvoy>, String> {
        let (name, here) = (name.to_owned(), self.home.clone());
        self.blocking(move |reads| {
            let listing = reads.convoys()?.named(&name, None)?;
            let held = listing.records.iter().find(|record| record.home == here).or(listing.records.first());
            Ok(match held {
                Some(record) => Some(crate::framing::FramedConvoy {
                    home: record.home.clone(),
                    project: record.project.clone(),
                    snapshot: Some(record.workflow().clone()),
                }),
                None => listing.unreadable.iter().find(|launch| launch.home == here).or(listing.unreadable.first()).map(|launch| {
                    crate::framing::FramedConvoy { home: launch.home.clone(), project: launch.project.clone(), snapshot: None }
                }),
            })
        })
        .await
    }

    /// Session `name`'s newest launch as framing reads it: this home's, else the first another
    /// home holds, with the convoy its vessel serves.
    pub async fn framed_session(&self, name: &str) -> Result<Option<crate::framing::FramedSession>, String> {
        let name = name.to_owned();
        self.blocking(move |reads| {
            let launch = match crew_sessions::launch(reads, &name, None)? {
                Some(launch) => Some(launch),
                None => crew_sessions::launches_named(reads, &name)?.into_iter().next(),
            };
            let Some(launch) = launch else { return Ok(None) };
            let convoy = match launch.vessel() {
                Some(vessel) => {
                    reads.joins()?.read(reads, |joins| joins.holder(vessel, launch.home()).map(|holder| holder.convoy.clone()))?
                }
                None => None,
            };
            Ok(Some(crate::framing::FramedSession { launch, convoy }))
        })
        .await
    }
}

fn found<T>(read: Result<T, ResourceError>) -> Result<Option<T>, ResourceError> {
    match read {
        Ok(read) => Ok(Some(read)),
        Err(ResourceError::NotFound { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The newest launch of each crew session holding `role` in work `work` of convoy `convoy` homed at
/// `convoy_home`: those of the work's newest vessel launch at each of `homes` and the convoy's home,
/// since a vessel is homed where it was placed, one index read per home.
pub(crate) fn seat_launches(
    reads: &dyn LifecycleReads,
    homes: &BTreeSet<String>,
    convoy: &str,
    convoy_home: &str,
    work: &str,
    role: &str,
) -> Result<Vec<CrewLaunch>, String> {
    let vessels = reads.vessels()?;
    let launch_of = flotilla_resources::vessel_resource_name(flotilla_resources::convoy::launch_of(convoy), work);
    let mut launches = Vec::new();
    for home in homes.iter().map(String::as_str).chain([convoy_home]).collect::<BTreeSet<_>>() {
        let Some(vessel) = vessels.newest(convoy, convoy_home, &launch_of, Some(home))? else { continue };
        launches.extend(crew_sessions::launches_aboard(reads, &vessel.name)?.into_iter().filter(|launch| launch.role() == role));
    }
    Ok(crew_sessions::newest_launches(launches).into_values().collect())
}
