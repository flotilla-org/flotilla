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
    artifact_records::ArtifactRecords, forge_records::ForgeRecords, lifecycle_reads::LifecycleReads, project_records::ProjectRecords,
    repository_records::RepositoryRecords, terminal_records::TerminalRecord, vessel_records::VesselRecord, Convoy, Resource, ResourceError,
    ResourceObject, ResourceProvenance,
};
use flotilla_schema::reads::carry;
use flotilla_schema_sqlite::stream::Service;
use flotilla_store::{ResourceBackend, WeakResourceBackend};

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
    /// Weak: the backend holds the Message path, which holds these reads.
    backend: WeakResourceBackend,
    /// The engine's convoy, vessel and terminal session records; the composition root installs them.
    lifecycle: OnceLock<Arc<dyn LifecycleReads>>,
    /// The engine's definition and artifact records; the composition root installs them.
    records: OnceLock<RecordPorts>,
}

/// The engine's ports for the records a message names that are not lifecycle records, each read
/// by its key or through an index.
#[derive(Clone)]
pub struct RecordPorts {
    pub forges: Arc<dyn ForgeRecords>,
    pub repositories: Arc<dyn RepositoryRecords>,
    pub artifacts: Arc<dyn ArtifactRecords>,
    pub projects: Arc<dyn ProjectRecords>,
}

impl KeyedReads {
    pub fn new(home: &str, service: Arc<Service>, backend: WeakResourceBackend) -> Self {
        Self { home: home.to_owned(), service, backend, lifecycle: OnceLock::new(), records: OnceLock::new() }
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

    pub(crate) fn backend(&self) -> Result<ResourceBackend, String> {
        crate::ports::upgrade(&self.backend)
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
        let backend = self.backend().map_err(ResourceError::other)?;
        Ok(found(backend.including_replicas::<Convoy>(namespace).get_all(name).await)?.map(|copies| copies.items).unwrap_or_default())
    }

    /// Record `name` of a replicated kind, this home's copy first.
    pub async fn record<K: Resource>(&self, namespace: &str, name: &str) -> Result<Option<ResourceObject<K>>, ResourceError> {
        Ok(self.read::<K>(namespace, name).await?.map(|read| read.object))
    }

    /// Record `name` of a replicated kind with where it is read from.
    pub async fn read<K: Resource>(
        &self,
        namespace: &str,
        name: &str,
    ) -> Result<Option<flotilla_resources::ReadResourceObject<K>>, ResourceError> {
        let backend = self.backend().map_err(ResourceError::other)?;
        found(backend.including_replicas::<K>(namespace).get(name).await)
    }

    /// Declaration `name` of a definition kind (a project, a standing role's ensure).
    pub async fn declared<K: Resource>(&self, namespace: &str, name: &str) -> Result<Option<ResourceObject<K>>, ResourceError> {
        let backend = self.backend().map_err(ResourceError::other)?;
        found(backend.definitions::<K>(namespace).get(name).await)
    }

    /// The sessions of the vessel launched for the work holding `role` in `convoy`, through the
    /// convoy's snapshot; see [`Self::work_sessions`]. None when the snapshot names no work for the
    /// role.
    pub async fn seat_sessions(
        &self,
        convoy: &ResourceObject<Convoy>,
        convoy_home: &str,
        role: &str,
    ) -> Result<Vec<String>, ResourceError> {
        let Some(work) = snapshot_work(convoy, role) else { return Ok(Vec::new()) };
        self.work_sessions(&convoy.metadata.name, convoy_home, &work, role).await.map_err(ResourceError::other)
    }

    /// The sessions holding `role` in work `work` of `convoy`: those of the work's newest vessel
    /// launch at each home this store holds, since the vessel is homed where it was placed, one
    /// index read per home.
    pub async fn work_sessions(&self, convoy: &str, convoy_home: &str, work: &str, role: &str) -> Result<Vec<String>, String> {
        let (convoy, convoy_home, work, role) = (convoy.to_owned(), convoy_home.to_owned(), work.to_owned(), role.to_owned());
        let mut homes = self.homes();
        homes.insert(convoy_home.clone());
        self.blocking(move |reads| {
            let (vessels, terminals) = (reads.vessels()?, reads.terminals()?);
            let launch_of = flotilla_resources::vessel_resource_name(flotilla_resources::convoy::launch_of(&convoy), &work);
            let mut sessions = Vec::new();
            for home in &homes {
                let Some(vessel) = vessels.newest(&convoy, &convoy_home, &launch_of, Some(home))? else { continue };
                sessions.extend(
                    terminals
                        .of_vessel(&vessel.name)?
                        .into_iter()
                        .filter(|launch| launch.role == role)
                        .map(|launch| launch.session_name().to_owned()),
                );
            }
            Ok(sessions)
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

    /// The newest launch of `of` in `project` at each home this store holds, by name.
    pub async fn newest_launches(&self, of: &str, project: &str) -> Result<Vec<String>, String> {
        let (of, project) = (of.to_owned(), project.to_owned());
        let homes = self.homes();
        self.blocking(move |reads| {
            let convoys = reads.convoys()?;
            let mut launches = Vec::new();
            for home in &homes {
                launches.extend(convoys.newest(&of, &project, Some(home))?.map(|launch| launch.name));
            }
            Ok(launches)
        })
        .await
    }

    /// Convoy launch `name` as framing reads it: this home's record, else the first another home
    /// holds, and whether any home's has not ended. A launch whose record cannot be read keeps its
    /// project and no workflow.
    pub async fn framed_convoy(&self, name: &str) -> Result<Option<crate::framing::FramedConvoy>, String> {
        let (name, here) = (name.to_owned(), self.home.clone());
        self.blocking(move |reads| {
            let listing = reads.convoys()?.named(&name, None)?;
            let live = listing.records.iter().any(|record| record.ended.is_none()) || !listing.unreadable.is_empty();
            let held = listing.records.iter().find(|record| record.home == here).or(listing.records.first());
            Ok(match held {
                Some(record) => Some(crate::framing::FramedConvoy {
                    home: record.home.clone(),
                    project: record.project.clone(),
                    snapshot: Some(record.admission.workflow_snapshot.clone()),
                    live,
                }),
                None => listing.unreadable.iter().find(|launch| launch.home == here).or(listing.unreadable.first()).map(|launch| {
                    crate::framing::FramedConvoy { home: launch.home.clone(), project: launch.project.clone(), snapshot: None, live }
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

    /// This home's running agent session launches, read by key from the launches that have not
    /// ended: the read follows the live launches, not the ended ones retained beside them.
    pub async fn running_here(&self) -> Result<Vec<TerminalRecord>, String> {
        let here = self.home.clone();
        self.blocking(move |reads| {
            let terminals = reads.terminals()?;
            if terminals.home() != here {
                return Err(format!("the terminal sessions are read at {}, not at this home {here}", terminals.home()));
            }
            Ok(terminals.live()?.into_iter().filter(|launch| launch.is_agent() && launch.is_running()).collect())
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

/// The work holding `role` in `convoy`'s workflow snapshot.
pub fn snapshot_work(convoy: &ResourceObject<Convoy>, role: &str) -> Option<String> {
    let status = convoy.status.as_ref()?;
    status
        .workflow_snapshot
        .as_ref()?
        .vessels
        .iter()
        .find(|vessel| vessel.crew.iter().any(|crew| crew.role == role))
        .map(|vessel| vessel.name.clone())
}
