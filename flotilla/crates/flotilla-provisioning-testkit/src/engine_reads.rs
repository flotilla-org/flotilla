//! The engine's records at one home, as a daemon composes them (#3108): a decided store, its own
//! kinds' ports served through a read surface the way the composition root serves them, and the
//! lifecycle readings over its launches. Convoy and Message are served by their own paths, which a
//! test installs over [`EngineReads::service`] (the engine-convoys and engine-messages testkits).

use std::sync::Arc;

use flotilla_engine_store::stream::Service;
use flotilla_observation::forge_observation::{DaemonOwners, SourceOwnership};
use flotilla_provisioning::engine::{
    decided::{open_ports, DecidedPorts},
    repositories::EngineRepositories,
};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{lifecycle_reads::LifecycleReads, Clock, HostSpec, HostStatus};
use flotilla_store::ServesKinds;
use flotilla_store_testkit::PausedClock;
use flotilla_test_support::TestDir;

use crate::{other_home_for, put_host_at_its_home, EngineFixture, OtherHome};

/// The namespace the engine serves its kinds in, as a daemon's provisioning namespace.
pub const ENGINE_NAMESPACE: &str = "flotilla";

/// One home's engine records; its decided store lives as long as this value.
pub struct EngineReads {
    pub reads: ResourceReads,
    pub service: Arc<Service>,
    pub ports: DecidedPorts,
    /// The lifecycle records, which a test drives.
    pub engine: EngineFixture,
    _dir: TestDir,
}

impl EngineReads {
    /// The engine at `home`, serving its kinds in [`ENGINE_NAMESPACE`].
    pub fn open(home: &str) -> Self {
        Self::open_in(home, ENGINE_NAMESPACE)
    }

    /// The engine at `home`, serving its kinds in `namespace`.
    pub fn open_in(home: &str, namespace: &str) -> Self {
        Self::open_with(home, namespace, Arc::new(PausedClock::start()))
    }

    /// The engine at `home`, serving its kinds in `namespace`, its records stamped by `clock`.
    pub fn open_with(home: &str, namespace: &str, clock: Arc<dyn Clock>) -> Self {
        let dir = TestDir::new().expect("decided store directory");
        let registry = flotilla_provisioning::stored::decided_registry().expect("decided store kinds");
        let service = Arc::new(Service::open(&dir.path().join("engine.sqlite"), home, registry).expect("decided store"));
        let surface = ResourceReads::new();
        surface.serve_in(namespace);
        let ports = open_ports(&service, home, clock).expect("decided store ports");
        for records in &ports.records {
            serve(&surface, Arc::clone(records));
        }
        serve(&surface, Arc::clone(&ports.observations) as _);
        // Forge sources are this home's as the daemon judges them: every source no other home's
        // observer holds.
        let ownership = source_ownership(&surface, &ports, home);
        let judged = DaemonOwners::new(ownership, Arc::new(std::sync::RwLock::new(namespace.to_owned())));
        ports.owners.install(Arc::new(judged)).expect("owners installed once");
        let engine = EngineFixture::over_service(&service);
        Self { reads: surface, service, ports, engine, _dir: dir }
    }

    /// What judges which home observes a forge source, as the composition root wires it; its clones
    /// share the elections made.
    pub fn source_ownership(&self) -> SourceOwnership {
        source_ownership(&self.reads, &self.ports, self.home())
    }

    /// The lifecycle readings: vessels, terminal sessions and what the Convoy path composes with.
    pub fn lifecycle(&self) -> Arc<dyn LifecycleReads> {
        self.engine.reads()
    }

    /// This home: the node its records are written at.
    pub fn home(&self) -> &str {
        self.service.home()
    }

    /// Another home, whose records reach this one as its log arrives ([`EngineReads::receive`]).
    pub fn other_home(&self, home: &str) -> Arc<OtherHome> {
        other_home_for(&self.service, home)
    }

    /// Receives `other`'s log, as a peer's arrives: what it wrote reads here as its records.
    pub fn receive(&self, other: &OtherHome) {
        other.replicate_to(&self.service);
    }

    /// Host `name` written at its own home, as its daemon publishes it, and received here.
    pub async fn put_host_at_its_home(&self, name: &str, spec: &HostSpec, status: Option<&HostStatus>) {
        put_host_at_its_home(&self.service, name, spec, status).await;
    }

    /// A second handle on this home's Repository port, for a test that wraps the port it installs.
    pub fn repository_port(&self) -> EngineRepositories {
        EngineRepositories::open(Arc::clone(&self.service), Arc::new(PausedClock::start())).expect("the engine's Repository port")
    }
}

fn source_ownership(surface: &ResourceReads, ports: &DecidedPorts, home: &str) -> SourceOwnership {
    SourceOwnership {
        home: flotilla_protocol::NodeId::new(home),
        forges: surface.listed(),
        projects: surface.listed(),
        repositories: surface.keyed(),
        hosts: Arc::clone(&ports.hosts) as _,
        elections: Arc::default(),
    }
}

/// Serves `port`'s kinds through `surface`, as the composition root does.
pub fn serve(surface: &ResourceReads, port: Arc<dyn ServesKinds>) {
    for kind in port.kind_ports() {
        surface.install_port(&kind).expect("a kind the surface serves");
    }
}

/// A test reads and writes through the surface; the value keeps its store open.
impl std::ops::Deref for EngineReads {
    type Target = ResourceReads;

    fn deref(&self) -> &ResourceReads {
        &self.reads
    }
}
