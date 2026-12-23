//! Resource-store query projection and demand-backed issue materialization.
//!
//! The daemon supervises this future. Each invocation subscribes afresh and
//! bootstraps the durable store and this host's discovered checkouts.
// async_trait's generated futures trigger Clippy 1.99's redundant must-use lint.
// Remove when async_trait or Clippy stops producing this warning.
#![allow(clippy::double_must_use)]

use std::sync::Arc;

use crate::aggregator_projection::AggregatorProjectionState;
use flotilla_daemon_api::event_sink::EventSink;
use flotilla_protocol::HostName;
use flotilla_resources::{Convoy, Project, Repository, ResourceError};
use futures::future::BoxFuture;

mod aggregator;
mod issue_materializer;

use aggregator::{Aggregator, AggregatorResolvers};
pub use issue_materializer::{IssueMaterializationResolver, IssuePollingHealth};
pub mod aggregator_projection;
pub mod awareness_projection;
pub mod dispatch_board;
mod dispatch_ready;
pub mod fleet;
pub mod fleet_health;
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
mod standing_roles;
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
        let aggregator = Aggregator::with_events(state, context.host_name, context.event_sink, context.convoy_engine, context.lifecycles)
            .with_discovered_checkouts(context.discovered, namespace)
            .with_agent_sessions(context.agent_sessions)
            .with_standing_roles(context.standing_roles)
            .with_issue_resolver_arc(context.issues)
            .with_issue_polling_health(issue_polling)
            .with_engine_namespace(namespace)
            .with_attentions(context.attentions, namespace)
            .with_clock(context.clock);
        aggregator
            .run(
                AggregatorResolvers::builder()
                    .durable_convoys(Box::new(reads.of::<Convoy>()?.view(namespace)))
                    .durable_convoy_ensures(Box::new(reads.of::<flotilla_resources::ConvoyEnsure>()?.view(namespace)))
                    .durable_fulfilment_kinds(Box::new(reads.of::<flotilla_resources::FulfilmentKind>()?.view(namespace)))
                    .durable_sessions(Box::new(reads.of::<flotilla_resources::TerminalSession>()?.view(namespace)))
                    .durable_projects(Box::new(reads.of::<Project>()?.view(namespace)))
                    .durable_fleet_designation(Box::new(reads.of::<flotilla_resources::FleetDesignation>()?.view(namespace)))
                    .durable_repositories(Box::new(reads.of::<Repository>()?.view(namespace)))
                    .durable_vessels(Box::new(reads.of::<flotilla_resources::Vessel>()?.view(namespace)))
                    .durable_hosts(Box::new(reads.of::<flotilla_resources::Host>()?.view(namespace)))
                    // Clone has no replication contract; remote failures arrive through Checkout status.
                    .build(),
            )
            .await
    })
}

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
    /// The engine's provisioning readings.
    pub lifecycles: Arc<dyn ports::LifecycleReads>,
    /// The engine's Convoys: rows show the engine's promises when it holds a
    /// convoy (#3587 layer 8).
    pub convoy_engine: flotilla_resources::convoy::engine::EngineConvoyPath,
    /// The decided store's AgentSessions, at every home followed (#3108); `NoAgentSessions`
    /// where none is composed.
    pub agent_sessions: Arc<dyn ports::AgentSessions>,
    /// Standing roles as derived from their generations (#3108); `NoStandingRoles` where no
    /// standing role controller is composed.
    pub standing_roles: Arc<dyn ports::StandingRoles>,
    /// The daemon's injected wall clock, which the projection judges times against.
    pub clock: Arc<dyn flotilla_resources::Clock>,
}
