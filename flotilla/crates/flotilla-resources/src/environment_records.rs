//! Environments as the engine holds them (#3108): the port every environment reader and
//! requester uses, served over the decided store.
//!
//! An environment is an engine record: what was requested (shown here in the
//! [`EnvironmentSpec`] vocabulary its providers take), who holds it, its lifecycle reading, and
//! the facts fixed when its current launch was realised. Nothing here is stored in this shape.

use crate::lifecycle_reads::RecordChange;
use std::sync::{Arc, Mutex, PoisonError};

use flotilla_protocol::{ConfiguredResourceLimits, EnvironmentRuntimeObservation, LifecycleReading};
use rigging_alloc::held::{Figure, HeapBytes, Table};

use crate::{EnvironmentProviderDescriptor, EnvironmentSpec};

/// One environment as a reader sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentRecord {
    pub name: String,
    /// The home that holds it: the host whose provider realises it.
    pub home: String,
    /// What was requested. Env entries derived at launch (credential grants, skills) are never
    /// stored, so they are absent here.
    pub spec: EnvironmentSpec,
    /// The vessel it is held for, if any.
    pub vessel: Option<String>,
    /// When it was requested.
    pub requested_at: chrono::DateTime<chrono::Utc>,
    pub reading: LifecycleReading,
    /// The facts fixed when its launch was realised; none before.
    pub launch: Option<LaunchFacts>,
    /// Whether its backing runs or is suspended, and since when; none for a launch never suspended.
    pub power: Option<crate::VesselPower>,
    /// Why its provider has no room for it, while it waits for room (#6089).
    pub room_wait: Option<String>,
}

/// What the recorded cause of a try that found no room begins with.
pub const ROOM_WAIT: &str = "waits for room: ";

impl EnvironmentRecord {
    /// The identity it is realised under: its container, cloud backing or host-direct root.
    pub fn identity(&self) -> Option<&str> {
        match &self.reading {
            LifecycleReading::Ready { identity } => Some(identity),
            _ => None,
        }
    }
}

/// What one launch of an environment was given, fixed when it was realised.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchFacts {
    pub image_ref: Option<String>,
    pub local_image_id: Option<String>,
    pub registry_digest: Option<String>,
    pub configured_limits: Option<ConfiguredResourceLimits>,
    pub provider_descriptor: Option<EnvironmentProviderDescriptor>,
}

/// The environment port, served by the engine's [`crate::lifecycle_reads::LifecycleReads`]. Each
/// read is keyed or indexed; [`EnvironmentRecords::request`] is the only write, and only for this
/// home: the Environment controller writes every edge after it.
pub trait EnvironmentRecords: Send + Sync {
    /// The stored kinds these environments are read from: a log entry of any other kind changes none.
    fn codes(&self) -> Vec<flotilla_schema::KindCode>;
    /// `name` held at `home`, or at this home when `None`.
    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<EnvironmentRecord>, String>;
    /// Whether `name` held at `home` is ready: its launch runs, or is being released while it still
    /// does. `false` when no such environment is held. The default reads the whole record.
    fn ready(&self, name: &str, home: &str) -> Result<bool, String> {
        Ok(self.get(name, Some(home))?.is_some_and(|environment| environment.reading.is_ready()))
    }
    /// Whether `name` is held at this home and has ended, however it did. The default reads the whole
    /// record.
    fn ended(&self, name: &str) -> Result<bool, String> {
        Ok(self.get(name, None)?.is_some_and(|environment| environment.reading.ended()))
    }
    /// Whether `backing`, which a provider other homes also use lists under `name`, was made for this
    /// home's environment of that name, held or since archived. Another home's may have the same name
    /// unless the name carries its home ([`crate::checkout_path::environment_carries_home`]): one that
    /// does not is this home's only where this home realised its environment as `backing`. It reads
    /// the store's log, not only its views.
    fn made(&self, name: &str, backing: &str) -> Result<bool, String>;
    /// `name` at whichever home holds it. Environment names are fleet-unique by construction
    /// (`host-direct-<host>`, `env-<vessel>-<home>`), but for those an earlier build named without their
    /// home; when two homes hold one, this home's is preferred.
    fn find(&self, name: &str) -> Result<Option<EnvironmentRecord>, String>;
    /// The vessel the environment [`EnvironmentRecords::find`] finds is held for, read without the
    /// rest of it where the port can.
    fn vessel_of(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.find(name)?.and_then(|environment| environment.vessel))
    }
    /// The host whose provider the environment [`EnvironmentRecords::find`] finds is asked of; none
    /// for an account's. Read without the rest of it where the port can.
    fn provider_host(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.find(name)?.and_then(|environment| environment.spec.host_ref().map(str::to_owned)))
    }
    /// How `name` held at this home reads, and the power its launch settled into; `None` when it is
    /// not held here. Read without the rest of it where the port can.
    fn standing(&self, name: &str) -> Result<Option<(flotilla_protocol::LifecycleReading, Option<crate::VesselPower>)>, String> {
        Ok(self.get(name, None)?.map(|environment| (environment.reading, environment.power)))
    }
    /// This home's environments that have not ended; refused while one of them cannot be read, for
    /// a reader that acts on what is not among them.
    fn live(&self) -> Result<Vec<EnvironmentRecord>, String>;
    /// Those of [`EnvironmentRecords::live`] that can be read, for a reader that looks for one.
    fn live_readable(&self) -> Result<Vec<EnvironmentRecord>, String> {
        self.live()
    }
    /// Every environment at every home this one follows that can be read, ended or not.
    fn every(&self) -> Result<Vec<EnvironmentRecord>, String>;
    /// The environments held for `vessel`, across homes, every one, ended or not.
    fn held(&self, vessel: &str) -> Result<Vec<EnvironmentRecord>, String>;
    /// Requests `name` at this home with `spec`, held for `vessel`. An environment already held
    /// under the name is left as it is: `Ok(false)`.
    fn request(&self, name: &str, spec: &EnvironmentSpec, vessel: Option<&str>) -> Result<bool, String>;
    /// The environments' changes from now on, as their records are written or replicated here.
    /// Where none are followed, the channel is closed.
    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        tokio::sync::broadcast::channel(1).1
    }
    /// A cursor over the environments' changes from now on, read from the log; none where no log is
    /// held, and a reader then reads everything afresh.
    fn cursor(&self) -> Option<Box<dyn crate::lifecycle_reads::ChangeCursor<RecordChange>>> {
        None
    }
    /// What this home observes of its environments' runtimes, in memory.
    fn observations(&self) -> &EnvironmentObservations;
    /// Records that launch `name`, homed here, settled into `power`.
    fn record_power(&self, name: &str, power: &crate::VesselPower) -> Result<(), String> {
        let _ = (name, power);
        Err("this home records no environment's power".into())
    }
}

/// What this home observes of its environments' runtimes (their containers, memory use and
/// termination), by environment name, held in memory: local observations, never replicated
/// (owner's ruling, #3108). An environment's last observation outlives its teardown until the
/// daemon restarts, so an explanation can show what it last used.
#[derive(Debug)]
pub struct EnvironmentObservations {
    held: Mutex<Table<String, EnvironmentRuntimeObservation>>,
    figure: Arc<Figure>,
}

impl Default for EnvironmentObservations {
    fn default() -> Self {
        Self { held: Mutex::default(), figure: Figure::new("environment observations") }
    }
}

impl EnvironmentObservations {
    /// What is observed of environment `name`, if anything.
    pub fn get(&self, name: &str) -> Option<EnvironmentRuntimeObservation> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner).get(name).cloned()
    }

    /// Merges `incoming` into what is held for environment `name`; the merged observation when it
    /// changed. A sample whose container, start and memory use are unchanged keeps the time the
    /// memory use was first observed, so its age shows how long it has held.
    pub fn observe(&self, name: &str, incoming: &EnvironmentRuntimeObservation) -> Option<EnvironmentRuntimeObservation> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let current = held.get(name);
        let mut merged = current.cloned().unwrap_or_default();
        merged.merge(incoming);
        if let Some(current) = current {
            if merged.container_id == current.container_id
                && merged.started_at == current.started_at
                && merged.memory_usage_bytes == current.memory_usage_bytes
            {
                merged.memory_observed_at.clone_from(&current.memory_observed_at);
            }
            if &merged == current {
                return None;
            }
        }
        held.insert(name.to_owned(), merged.clone());
        self.figure.set(held.heap_bytes(), held.len());
        Some(merged)
    }
}
