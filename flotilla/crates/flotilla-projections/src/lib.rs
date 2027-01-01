//! Resource-store query projection and demand-backed issue materialization.
//!
//! The daemon supervises this future. Each invocation subscribes afresh and
//! bootstraps the durable store and this host's discovered checkouts.
// async_trait's generated futures trigger Clippy 1.99's redundant must-use lint.
// Remove when async_trait or Clippy stops producing this warning.
#![allow(clippy::double_must_use)]

/// The tests' allocator counts, as flotillad's does.
#[cfg(test)]
#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

use std::sync::Arc;

use crate::aggregator_projection::AggregatorProjectionState;
use flotilla_daemon_api::event_sink::EventSink;
use flotilla_protocol::HostName;
use flotilla_resources::{Project, Repository, ResourceError};
use futures::future::BoxFuture;

mod aggregator;
mod issue_materializer;

use aggregator::{Aggregator, AggregatorResolvers};
pub use issue_materializer::{IssueMaterializationResolver, IssuePollingHealth};
pub mod aggregator_projection;
pub mod awareness_projection;
pub mod convoy_standing;
pub mod fleet;
pub mod host_registry;
pub mod host_summary;
pub mod ports;
mod project_repositories;
pub mod projections_actions;
pub mod query_registry;
pub mod read_projections;
pub mod resource_explain;
pub mod salience;
mod scoped_rows;
mod scoped_store;
pub mod terminal_health;
pub mod verbs;
pub use verbs::register_verbs;

/// Run one aggregator lifetime, including its provider resolvers and watch sources.
/// Dropping the future releases its watches and materialization tasks; the runtime
/// remains responsible for restart policy and reporting a returned store error.
pub fn run(
    context: AggregatorContext,
    namespace: &str,
    state: AggregatorProjectionState,
    issue_polling: IssuePollingHealth,
) -> BoxFuture<'_, Result<(), ResourceError>> {
    Box::pin(async move {
        let reads = context.reads;
        let aggregator = Aggregator::with_events(state, context.host_name, context.event_sink, context.lifecycles)
            .with_discovered_checkouts(context.discovered, namespace)
            .with_agent_sessions(context.agent_sessions)
            .with_issue_resolver_arc(context.issues)
            .with_issue_polling_health(issue_polling)
            .with_engine_namespace(namespace)
            .with_attentions(context.attentions, namespace)
            .with_shown(context.shown, context.names)
            .with_clock(context.clock);
        aggregator
            .run(
                AggregatorResolvers::builder()
                    .durable_fulfilment_kinds(Box::new(reads.of::<flotilla_resources::FulfilmentKind>()?.view(namespace)))
                    .durable_projects(Box::new(reads.of::<Project>()?.view(namespace)))
                    .durable_fleet_designation(Box::new(reads.of::<flotilla_resources::FleetDesignation>()?.view(namespace)))
                    .durable_repositories(Box::new(reads.of::<Repository>()?.view(namespace)))
                    .durable_hosts(Box::new(reads.of::<flotilla_resources::Host>()?.view(namespace)))
                    // Clone has no replication contract; remote failures arrive through Checkout status.
                    .build(),
            )
            .await
    })
}

/// How an address is said to a person.
pub type Shown = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// Runtime inputs for one supervised projection lifetime.
pub struct AggregatorContext {
    /// The open attentions rows and salience read.
    pub attentions: Arc<dyn flotilla_resources::attentions::Attentions>,
    /// The generic read surface the Aggregator keeps its resident copies from.
    pub reads: flotilla_read_surface::ResourceReads,
    /// The checkouts this host's refresh discovered.
    pub discovered: flotilla_resources::discovered_checkouts::DiscoveredCheckouts,
    pub host_name: HostName,
    pub event_sink: Arc<dyn EventSink>,
    pub issues: Arc<dyn IssueMaterializationResolver>,
    /// The engine's records.
    pub lifecycles: Arc<dyn ports::LifecycleReads>,
    /// The decided store's AgentSessions, at every home followed (#3108); `NoAgentSessions`
    /// where none is composed.
    pub agent_sessions: Arc<dyn ports::AgentSessions>,
    /// How to say an address to a person: one of a person by the name they go by (#5370).
    pub shown: Shown,
    /// Counts up as `shown` may say otherwise.
    pub names: tokio::sync::watch::Receiver<u64>,
    /// The daemon's injected wall clock, which the projection judges times against.
    pub clock: Arc<dyn flotilla_resources::Clock>,
}
