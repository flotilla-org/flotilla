//! The records the Message path reads about the convoys, crews and declarations its messages name,
//! each read by its key (#3108): a convoy's copies by name, a session, artifact, repository or
//! vessel by name, a declaration by name, a seat's sessions through its convoy's vessel, and the
//! newest launches of a standing role at each home, and this home's live session launches. No read
//! here lists a kind whole.

use std::{
    collections::BTreeSet,
    sync::{Arc, OnceLock},
};

use flotilla_resources::{
    artifact_records::ArtifactRecords, feeder_records::FeederRecord, forge_records::ForgeRecords, lifecycle_reads::LifecycleReads,
    observation_records::ObservationRecords, project_records::ProjectRecords, repository_records::RepositoryRecords,
    terminal_records::newest_launches, vessel_records::VesselRecord, Convoy, ConvoyEnsure, FleetDesignation, Project, ResourceError,
    ResourceObject, ResourceProvenance,
};
use flotilla_schema::reads::carry;
use flotilla_schema_sqlite::stream::Service;
use flotilla_store::kind_ports::{KindKeyed, KindListed};

use crate::ports::SeatLaunch;

/// A convoy as this home holds it: this home's copy, else the first another home's replica lists.
#[derive(Debug, Clone)]
pub struct HeldConvoy {
    pub object: ResourceObject<Convoy>,
    /// The home whose copy `object` is.
    pub home: String,
    /// Whether any copy has not ended.
    pub live: bool,
}

/// Keyed reads of the records messages name, at one home.
pub struct KeyedReads {
    home: String,
    service: Arc<Service>,
    kinds: MessageKinds,
    /// The engine's convoy, vessel and terminal session records; the composition root installs them.
    lifecycle: OnceLock<Arc<dyn LifecycleReads>>,
    /// The engine's definition and artifact records; the composition root installs them.
    records: OnceLock<RecordPorts>,
}

/// The declarations and convoys a message's delivery reads, each by its name; the Projects and
/// ensures are also read whole, for the person roles and the standing roles they declare.
#[derive(Clone)]
pub struct MessageKinds {
    pub convoys: Arc<dyn KindKeyed<Convoy>>,
    pub projects: Arc<dyn KindKeyed<Project>>,
    pub project_declarations: Arc<dyn KindListed<Project>>,
    pub designations: Arc<dyn KindKeyed<FleetDesignation>>,
    pub ensures: Arc<dyn KindKeyed<ConvoyEnsure>>,
    pub ensure_declarations: Arc<dyn KindListed<ConvoyEnsure>>,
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

    fn lifecycle(&self) -> Result<Arc<dyn LifecycleReads>, String> {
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

    /// Convoy `name`: this home's copy, else the first listed, and whether any copy is live.
    pub async fn convoy(&self, namespace: &str, name: &str) -> Result<Option<HeldConvoy>, ResourceError> {
        let copies = self.convoy_copies(namespace, name).await?;
        let live = copies.iter().any(|copy| !copy.object.status.as_ref().is_some_and(|status| status.phase.is_terminal()));
        let held =
            copies.iter().position(|copy| matches!(copy.provenance, ResourceProvenance::Local)).or((!copies.is_empty()).then_some(0));
        Ok(held.map(|index| {
            let copy = copies[index].clone();
            let home = match &copy.provenance {
                ResourceProvenance::Local => self.home.clone(),
                ResourceProvenance::Replica { origin_root, .. } => origin_root.to_string(),
            };
            HeldConvoy { object: copy.object, home, live }
        }))
    }

    /// Every home's copy of convoy `name`, as replica reads.
    pub async fn convoy_copies(
        &self,
        namespace: &str,
        name: &str,
    ) -> Result<Vec<flotilla_resources::ReadResourceObject<Convoy>>, ResourceError> {
        self.kinds.convoys.get_all(namespace, name).await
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
            Ok(launches.into_iter().map(|launch| launch.session).collect())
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
                    snapshot: Some(record.admission.workflow_snapshot.clone()),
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
            let terminals = reads.terminals()?;
            let record = match terminals.get(&name, None)? {
                Some(record) => Some(record),
                None => terminals.named(&name)?.into_iter().next(),
            };
            let Some(record) = record else { return Ok(None) };
            let convoy = match &record.vessel {
                Some(vessel) => {
                    reads.joins()?.read(reads, |joins| joins.holder(vessel, &record.home).map(|holder| holder.convoy.clone()))?
                }
                None => None,
            };
            Ok(Some(crate::framing::FramedSession { record, convoy }))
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

/// The newest launch of each agent session holding `role` in work `work` of convoy `convoy`
/// homed at `convoy_home`: those of the work's newest vessel launch at each of `homes` and the
/// convoy's home, since a vessel is homed where it was placed, one index read per home; and the
/// newest launch of its feeder here.
pub(crate) fn seat_launches(
    reads: &dyn LifecycleReads,
    homes: &BTreeSet<String>,
    convoy: &str,
    convoy_home: &str,
    work: &str,
    role: &str,
) -> Result<Vec<SeatLaunch>, String> {
    let (vessels, terminals, feeders) = (reads.vessels()?, reads.terminals()?, reads.feeders().ok());
    let launch_of = flotilla_resources::vessel_resource_name(flotilla_resources::convoy::launch_of(convoy), work);
    let mut launches = Vec::new();
    let mut fed = Vec::new();
    for home in homes.iter().map(String::as_str).chain([convoy_home]).collect::<BTreeSet<_>>() {
        let Some(vessel) = vessels.newest(convoy, convoy_home, &launch_of, Some(home))? else { continue };
        launches.extend(terminals.of_vessel(&vessel.name)?.into_iter().filter(|launch| launch.role == role));
        if let Some(feeders) = feeders {
            fed.extend(feeders.of_vessel(&vessel.name)?.into_iter().filter(|launch| launch.role() == Some(role)));
        }
    }
    let terminals = newest_launches(launches).into_values().map(|launch| SeatLaunch {
        session: launch.session_name().to_owned(),
        live: launch.is_agent() && !launch.ended(),
        vessel: launch.vessel.clone().unwrap_or_default(),
        role: launch.role.clone(),
        name: launch.name,
        home: launch.home,
    });
    let mut newest = std::collections::BTreeMap::<String, FeederRecord>::new();
    for launch in fed {
        let process = flotilla_resources::feeder_records::launched(&launch.name).to_owned();
        if newest.get(&process).is_none_or(|held| held.launch_number() < launch.launch_number()) {
            newest.insert(process, launch);
        }
    }
    let feeders = newest.into_iter().map(|(session, launch)| SeatLaunch {
        session,
        live: !launch.has_ended(),
        role: role.to_owned(),
        vessel: launch.vessel,
        name: launch.name,
        home: launch.home,
    });
    Ok(terminals.chain(feeders).collect())
}
