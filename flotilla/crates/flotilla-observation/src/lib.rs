//! Provider-neutral resource observation.
pub mod change_request_observer;
pub mod forge_events;
pub mod forge_observation;
pub mod issue_observer;
pub mod observed_resources;
pub mod sources;

pub mod engine_observers;

#[cfg(test)]
mod test_support;
