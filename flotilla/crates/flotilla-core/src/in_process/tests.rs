//! Composition-root scenarios, grouped by the transaction or projection they exercise.
//! Shared test support keeps cross-area credential staging and forge observations reusable.

mod support;
pub(super) use support::{admit, admit_snapshot, complete_work, convoy_engine, discover_checkout, test_engine, TestEngine};
mod admission;
mod branch_discovery;
mod checkout_providers;
mod credential_admission;
mod credential_handoff;
mod crew_lifecycle;
mod dispatch_board;
mod host_admission;
mod host_events;
mod image_admission;
mod messages;
mod observation_completion;
mod observation_cooldown;
mod observation_ownership;
mod observation_pagination;
mod observation_support;
mod placement;
mod repository_queries;
mod resume;
mod supervision;
mod turn_delivery;

// A configured SSH host keeps this id until its own is read, so its spelling is fixed (#5270).
#[test]
fn a_static_ssh_environment_id_is_its_config_key_in_hex() {
    assert_eq!(super::static_ssh_environment_id("a.é").as_str(), "static-ssh-612ec3a9");
    assert_eq!(super::static_ssh_environment_id("").as_str(), "static-ssh-empty");
}
