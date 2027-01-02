// async_trait's generated futures trigger Clippy 1.99's redundant must-use lint.
// Remove when async_trait or Clippy stops producing this warning.
#![allow(clippy::double_must_use)]

/// The tests' allocator counts, as flotillad's does.
#[cfg(test)]
#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

mod account_usage;
mod agent_attention;
mod apply_order;
pub mod artifact;
pub mod blobs;
mod cbor_json;
mod charter_delegation;
pub mod cli;
pub mod dummy_fleet;
mod environment_tools;
mod event_relay;
pub mod fleet_members;
mod fulfilment_probe;
mod image_build;
mod kind_reads;
#[cfg(unix)]
pub mod load_only;
mod notify;
mod resource_limits;
pub mod resource_manifest;
mod restart_history;
pub mod runtime;
pub mod server;
mod sleep_inhibitor;
mod startup;
mod stdlib_image_layers;
#[cfg(unix)]
pub mod stopped_store;
pub mod store_inspection;
pub mod supervisor;
pub mod threads;
mod token_file;
mod web_links;

pub(crate) const DAEMON_SOCKET_DISCOVERY_RELATIVE_PATH: &str = "run/socket-path";

pub use flotilla_credentials::{validate_frozen_vessel_skills, SkillTrees};

#[cfg(test)]
extern crate self as flotilla_daemon;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../flotilla-daemon-testkit/src/lib.rs"]
mod testkits;

/// Compose the default review-bundle byte adapter from host configuration.
pub fn review_bundle_store(
    config: &flotilla_resources::ReviewBundleStoreConfig,
    credential: &flotilla_resources::ReviewBundleWriteCredential,
) -> Result<flotilla_crew::review_bundle::ReviewBundleStore, flotilla_crew::review_bundle::ReviewBundleStoreError> {
    flotilla_review_bundle_object_store::connect_review_bundle(config, credential)
}
