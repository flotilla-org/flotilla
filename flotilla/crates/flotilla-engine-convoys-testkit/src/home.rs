//! Every kind the engine holds at one home (#3108): the decided store's own kinds and lifecycle
//! views ([`EngineReads`]), with its Convoy and Message paths over the same store, served through
//! one read surface as a daemon composes them. Records reach it the ways they reach a daemon:
//! written through the surface, admitted as launches ([`EngineHome::admit`]), or replicated from
//! another home's log ([`EngineHome::replicate_to`], [`EngineReads::receive`]).

use std::sync::Arc;

use flotilla_engine_messages_testkit::EngineMessagesHome;
use flotilla_provisioning_testkit::{EngineReads, ENGINE_NAMESPACE};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    convoy_reads::ConvoyRead,
    convoy_records::{ConvoyNotes, ConvoyRecord},
    lifecycle_reads::LifecycleReads,
    Clock, ConvoySpec, HostSpec, HostStatus, WorkflowSnapshot,
};
use flotilla_schema_sqlite::stream::Service;

use crate::EngineConvoysHome;

/// One home's engine; the decided store lives as long as this value.
pub struct EngineHome {
    pub engine: EngineReads,
    pub convoys: EngineConvoysHome,
    pub messages: EngineMessagesHome,
}

impl EngineHome {
    /// The engine at `home`, serving every kind in [`ENGINE_NAMESPACE`].
    pub fn open(home: &str) -> Self {
        Self::open_in(home, ENGINE_NAMESPACE)
    }

    /// The engine at `home`, serving every kind in `namespace`.
    pub fn open_in(home: &str, namespace: &str) -> Self {
        Self::open_with(home, namespace, Arc::new(flotilla_store_testkit::PausedClock::start()))
    }

    /// The engine at `home`, serving every kind in `namespace`, its records stamped by `clock`.
    pub fn open_with(home: &str, namespace: &str, clock: Arc<dyn Clock>) -> Self {
        let engine = EngineReads::open_with(home, namespace, Arc::clone(&clock));
        let convoys = EngineConvoysHome::over(&engine.service, namespace, &engine.reads, Arc::clone(&clock), engine.lifecycle());
        let messages = EngineMessagesHome::over_with_clock(Arc::clone(&engine.service), namespace, &engine.reads, clock);
        // As the composition root installs them: a seat is read through its convoy and vessel.
        messages.primitives().install_lifecycle_reads(Arc::clone(convoys.reads())).expect("lifecycle reads");
        Self { engine, convoys, messages }
    }

    /// The surface every kind is served through.
    pub fn reads(&self) -> &ResourceReads {
        &self.engine.reads
    }

    /// The decided store: another home's log is replicated into it as a peer's arrives.
    pub fn service(&self) -> &Arc<Service> {
        &self.engine.service
    }

    /// Admits convoy `name` with `spec`, `workflow` frozen, as the next launch of `name`, the way
    /// admission does; returns the launch.
    pub async fn admit(&self, name: &str, spec: ConvoySpec, workflow: WorkflowSnapshot) -> String {
        self.launch(crate::convoy(name, spec, workflow)).await
    }

    /// Admits `convoy` as the next launch of what it is a launch of; returns the launch.
    pub async fn launch(&self, convoy: ConvoyRecord) -> String {
        self.convoys.launch(convoy).await
    }

    /// Resolves once the store's views hold every write its log holds now, by position: a follower
    /// started after this is told of none of them.
    pub async fn views_caught_up(&self) {
        flotilla_engine_store::views::Views::of(&self.service().store()).expect("the store's views").caught_up().await;
    }

    /// Replicates this home's log into `target`, as a peer's arrives: what this home wrote reads
    /// there as another home's.
    pub fn replicate_to(&self, target: &EngineHome) {
        flotilla_provisioning_testkit::replicate_home(self.service(), self.engine.home(), target.service());
    }

    /// Host `name` written at its own home, as its daemon publishes it, and received here.
    pub async fn put_host_at_its_home(&self, name: &str, spec: &HostSpec, status: Option<&HostStatus>) {
        self.engine.put_host_at_its_home(name, spec, status).await;
    }

    /// The lifecycle reads of this home, its convoys included.
    pub fn lifecycle(&self) -> &Arc<dyn LifecycleReads> {
        self.convoys.reads()
    }

    /// Launch `launch` as this home reads it now, with the crew its vessels and sessions show.
    pub fn convoy(&self, launch: &str) -> ConvoyRead {
        self.convoys.convoy(launch)
    }

    /// Changes this home's notes on launch `launch`.
    pub fn note(&self, launch: &str, change: impl FnOnce(&mut ConvoyNotes)) {
        self.convoys.note(launch, change);
    }
}

/// A test reads and writes through the surface; the value keeps its store open.
impl std::ops::Deref for EngineHome {
    type Target = ResourceReads;

    fn deref(&self) -> &ResourceReads {
        &self.engine.reads
    }
}
